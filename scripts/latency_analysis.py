#!/usr/bin/env python3
"""Parse Lumen Dock trace logs and compute formal latency statistics.

Primary metric (F-03): T_HOOK_RETURN - T0 from raw QPC timestamps
  t0: Hook entry; api_enter: before original Windows API; api_return: after original API;
  t_hook_return: last timestamp before the Hook callback returns to the caller.
Components: pre_api (capture + gate + event/section/post), orig (OS API, reported
separately), post_api (cleanup setup / thread start / restore handoff), hook_added = total - orig.
Also pairs app minimize HOOKTRACE rows with RTRACE rows to verify the first-frame gate
signal happened only after DwmFlush confirmation and before the original minimize call.
"""
import argparse
import ctypes
import json
import math
import os
import re
import statistics
import sys

QPF = ctypes.c_longlong()
ctypes.WinDLL("kernel32").QueryPerformanceFrequency(ctypes.byref(QPF))
FREQ = float(QPF.value or 10_000_000)


def parse_kv(line):
    return {m.group(1): m.group(2) for m in re.finditer(r"(\w+)=(\{[^}]*\}|\S+)", line)}


def stats(vals):
    vals = [float(v) for v in vals if v is not None and not (isinstance(v, float) and math.isnan(v))]
    if not vals:
        return None
    s = sorted(vals)

    def pct(p):
        rank = max(1, math.ceil(p * len(s)))
        return s[min(len(s) - 1, rank - 1)]

    return {
        "n": len(vals),
        "min": round(s[0], 3),
        "p50": round(pct(0.50), 3),
        "p95": round(pct(0.95), 3),
        "max": round(s[-1], 3),
        "mean": round(statistics.fmean(vals), 3),
    }


def ms(a, b):
    return (float(b) - float(a)) * 1000.0 / FREQ


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--trace", action="append", required=True, help="trace.log path (repeatable)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--include-minimize-limit-ms", type=float, default=50.0)
    args = ap.parse_args()

    hook_rows = []
    rtrace = {}
    rframes = {}
    devents = []
    dtail = []
    for path in args.trace:
        if not os.path.exists(path):
            continue
        with open(path, encoding="utf-8", errors="replace") as f:
            for line in f:
                line = line.strip()
                if line.startswith("HOOKTRACE "):
                    d = parse_kv(line)
                    d["_trace"] = path
                    hook_rows.append(d)
                elif line.startswith("RTRACE "):
                    d = parse_kv(line)
                    d["_trace"] = path
                    rtrace[(path, str(d.get("seq")))] = d
                elif line.startswith("RFRAME "):
                    d = parse_kv(line)
                    rframes[(path, str(d.get("seq")))] = rframes.get((path, str(d.get("seq"))), 0) + 1
                elif line.startswith("DEVENT "):
                    d = parse_kv(line)
                    d["_trace"] = path
                    devents.append(d)
                elif line.startswith("DTAIL "):
                    d = parse_kv(line)
                    d["_trace"] = path
                    dtail.append(d)

    records = []
    confirm_rows = []
    for h in hook_rows:
        t0 = float(h.get("t0", 0) or 0)
        api_enter = float(h.get("api_enter", 0) or 0)
        api_return = float(h.get("api_return", 0) or 0)
        t_hr = float(h.get("t_hook_return", 0) or 0)
        total = ms(t0, t_hr) if (t0 and t_hr) else None
        pre = ms(t0, api_enter) if (t0 and api_enter) else None
        orig = ms(api_enter, api_return) if (api_enter and api_return) else None
        post = ms(api_return, t_hr) if (api_return and t_hr) else None
        added = (total - orig) if (total is not None and orig is not None) else None
        rec = {
            "source": h.get("_trace"),
            "seq": h.get("seq"),
            "dir": h.get("dir"),
            "op": h.get("op"),
            "pid": h.get("pid"),
            "caller_pid": h.get("caller_pid"),
            "target_pid": h.get("target_pid"),
            "caller_role": h.get("caller_role"),
            "role": h.get("caller_role"),
            "decision": h.get("decision"),
            "reason": h.get("reason"),
            "state": h.get("state"),
            "presented": h.get("presented"),
            "total_hold_ms": round(total, 3) if total is not None else None,
            "field_total_hold_ms": float(h.get("total_hold_ms", 0) or 0),
            "pre_api_ms": round(pre, 3) if pre is not None else None,
            "orig_ms": round(orig, 3) if orig is not None else None,
            "post_api_ms": round(post, 3) if post is not None else None,
            "hook_added_ms": round(added, 3) if added is not None else None,
            "pw_ms": float(h.get("pw_ms", 0) or 0),
            "capture_ms": float(h.get("capture_ms", 0) or 0),
            "capture_total_ms": float(h.get("capture_total_ms", 0) or 0),
            "post_ms": float(h.get("post_ms", 0) or 0),
            "gate_wait_ms": float(h.get("gate_wait_ms", 0) or 0),
            "setup_t1_t0_ms": round(ms(t0, h.get("t1", 0)), 3) if t0 and float(h.get("t1", 0) or 0) else None,
            "ipc_post_ms": float(h.get("post_ms", 0) or 0),
            "cancel_confirm": h.get("cancel_confirm"),
            "cancel_wait_ms": float(h.get("cancel_wait_ms", 0) or 0),
            "cloak_requested": h.get("cloak_requested"),
            "cloak_succeeded": h.get("cloak_succeeded"),
            "cloak_retries": h.get("cloak_retries"),
            "uncloak_requested": h.get("uncloak_requested"),
            "uncloak_succeeded": h.get("uncloak_succeeded"),
            "uncloak_retries": h.get("uncloak_retries"),
            "fallback_reason": h.get("fallback_reason"),
            "raw": h,
        }
        records.append(rec)
        # first-frame confirmation pairing for app minimize
        if h.get("dir") == "minimize" and h.get("caller_role") == "app" and h.get("decision") == "animate" and h.get("presented") == "1":
            key = (h.get("_trace"), str(h.get("seq")))
            r = rtrace.get(key)
            # Some traces have repeated seq=0; fallback: match by time
            if r is None:
                for (tp, sq), cand in rtrace.items():
                    if tp == h.get("_trace") and cand.get("dir") == "minimize":
                        if int(cand.get("t_entry", 0) or 0) >= int(t0) - 200000 and abs(int(cand.get("t_entry", 0) or 0) - int(t0)) < 100_000_000:
                            r = cand
                            break
            if r is not None:
                t_entry = float(r.get("t_entry", 0) or 0)
                t_show = float(r.get("t_first_show", 0) or 0)
                t_flush = float(r.get("t_first_dwmflush_end", 0) or 0)
                t_sig = float(r.get("t_first_sig", 0) or 0)
                confirm_rows.append({
                    "source": h.get("_trace"),
                    "seq": h.get("seq"),
                    "hwnd": h.get("hwnd"),
                    "t0": t0,
                    "t_entry_minus_t0_ms": round(ms(t0, t_entry), 3) if t_entry else None,
                    "t_show_minus_t0_ms": round(ms(t0, t_show), 3) if t_show else None,
                    "t_dwmflush_end_minus_t0_ms": round(ms(t0, t_flush), 3) if t_flush else None,
                    "t_sig_minus_t0_ms": round(ms(t0, t_sig), 3) if t_sig else None,
                    "t_api_enter_minus_t0_ms": round(ms(t0, api_enter), 3) if api_enter else None,
                    "t_orig_return_minus_t0_ms": round(ms(t0, api_return), 3) if api_return else None,
                    "signal_after_dwmflush": bool(t_sig and t_flush and t_sig >= t_flush),
                    "signal_before_orig_api": bool(t_sig and api_enter and t_sig <= api_enter),
                    "orig_return_minus_signal_ms": round(ms(t_sig, api_return), 3) if (t_sig and api_return) else None,
                    "signal_minus_dwmflush_ms": round(ms(t_flush, t_sig), 3) if (t_sig and t_flush) else None,
                    "r_frames": rframes.get(key, 0),
                    "r_cancelled": r.get("cancelled"),
                })

    def group_key(r):
        if r["caller_role"] == "explorer":
            return "explorer"
        if r["caller_role"] == "external":
            return "external"
        return "app"

    groups = {}
    order = [("app", "minimize"), ("app", "restore"), ("explorer", "minimize"), ("explorer", "restore"), ("external", "minimize"), ("external", "restore")]
    for role, direction in order:
        rows = [r for r in records if group_key(r) == role and r["dir"] == direction]
        if not rows and role == "explorer":
            groups[f"{role}_{direction}"] = {"count": 0, "status": "NOT_VERIFIED", "note": "No real Explorer taskbar automation in this host; not substituted with external helpers."}
            continue
        if not rows:
            groups[f"{role}_{direction}"] = {"count": 0}
            continue
        g = {"count": len(rows), "decisions": {}}
        for r in rows:
            g["decisions"][r["decision"] + "/" + str(r["reason"])] = g["decisions"].get(r["decision"] + "/" + str(r["reason"]), 0) + 1
        for field in ("total_hold_ms", "pre_api_ms", "orig_ms", "post_api_ms", "hook_added_ms", "pw_ms", "capture_ms", "post_ms", "gate_wait_ms", "setup_t1_t0_ms"):
            g[field] = stats([r.get(field) for r in rows if r.get(field) is not None])
        anim_rows = [r for r in rows if r.get("decision") == "animate"]
        g["animate_only"] = {"count": len(anim_rows)}
        for field in ("total_hold_ms", "pre_api_ms", "orig_ms", "post_api_ms", "hook_added_ms", "gate_wait_ms"):
            g["animate_only"][field] = stats([r.get(field) for r in anim_rows if r.get(field) is not None])
        g["above_50ms_count"] = sum(1 for r in rows if r.get("total_hold_ms") is not None and r["total_hold_ms"] > 50.0)
        g["above_50ms_samples"] = [
            {"seq": r["seq"], "role": r["role"], "dir": r["dir"], "total_hold_ms": r["total_hold_ms"],
             "orig_ms": r["orig_ms"], "pre_api_ms": r["pre_api_ms"], "hook_added_ms": r["hook_added_ms"], "decision": r["decision"], "reason": r["reason"]}
            for r in rows if r.get("total_hold_ms") is not None and r["total_hold_ms"] > 50.0
        ]
        groups[f"{role}_{direction}"] = g

    # field-vs-raw consistency check
    consistency = []
    for r in records:
        if r["total_hold_ms"] is not None and r["field_total_hold_ms"]:
            consistency.append(abs(r["total_hold_ms"] - r["field_total_hold_ms"]))
    out = {
        "freq_hz": FREQ,
        "trace_files": args.trace,
        "hooktrace_count": len(records),
        "groups": groups,
        "all_minimize_total_hold_ms": stats([r["total_hold_ms"] for r in records if r["dir"] == "minimize"]),
        "all_restore_total_hold_ms": stats([r["total_hold_ms"] for r in records if r["dir"] == "restore"]),
        "field_vs_raw_max_abs_diff_ms": round(max(consistency), 4) if consistency else None,
        "first_frame_confirmation": {
            "count": len(confirm_rows),
            "all_signal_after_dwmflush": all(c["signal_after_dwmflush"] for c in confirm_rows) if confirm_rows else None,
            "all_signal_before_orig_api": all(c["signal_before_orig_api"] for c in confirm_rows) if confirm_rows else None,
            "gate_release_minus_signal_ms": stats([c["t_api_enter_minus_t0_ms"] - c["t_sig_minus_t0_ms"] for c in confirm_rows if c["t_sig_minus_t0_ms"] is not None and c["t_api_enter_minus_t0_ms"] is not None]),
            "orig_return_minus_signal_ms": stats([c["orig_return_minus_signal_ms"] for c in confirm_rows]),
            "t_first_sig_minus_t0_ms": stats([c["t_sig_minus_t0_ms"] for c in confirm_rows]),
            "t_first_dwmflush_minus_t0_ms": stats([c["t_dwmflush_end_minus_t0_ms"] for c in confirm_rows]),
            "rows": confirm_rows,
        },
        "records": records,
        "rtrace_count": len(rtrace),
        "dtail_ok": sum(1 for d in dtail if str(d.get("ok")).lower() == "true"),
        "dtail_fail": sum(1 for d in dtail if str(d.get("ok")).lower() != "true"),
        "drender_err_count": sum(1 for d in devents if d.get("err")),
    }
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False, indent=2)
    for k, g in groups.items():
        if g.get("status") == "NOT_VERIFIED":
            print(k, "NOT_VERIFIED")
            continue
        if not g.get("count"):
            print(k, "count=0")
            continue
        th = g["total_hold_ms"]
        ha = g["hook_added_ms"]
        o = g["orig_ms"]
        print(f"{k} n={g['count']} total(p50/p95/max)={th['p50']}/{th['p95']}/{th['max']} "
              f"orig={o['p50'] if o else None}/{o['p95'] if o else None}/{o['max'] if o else None} "
              f"hook_added={ha['p50'] if ha else None}/{ha['p95'] if ha else None}/{ha['max'] if ha else None} "
              f">50ms={g['above_50ms_count']} decisions={g['decisions']}")
    ff = out["first_frame_confirmation"]
    print(f"first_frame_confirmation n={ff['count']} after_dwmflush={ff['all_signal_after_dwmflush']} "
          f"before_orig={ff['all_signal_before_orig_api']} gate_release_minus_sig={ff['gate_release_minus_signal_ms']}")
    return 0


if __name__ == "__main__":
    sys.exit(main())
