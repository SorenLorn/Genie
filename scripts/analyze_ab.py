#!/usr/bin/env python3
"""Aggregate A/B timeline comparison from two anim_timeline_test.py outputs.

Usage:
  python scripts/analyze_ab.py --baseline runs/final_baseline --optimized runs/final_opt --out runs/ab_summary.json
"""
import argparse
import json
import os
import statistics


def pct(vals, q):
    if not vals:
        return None
    s = sorted(vals)
    i = min(len(s) - 1, max(0, int(round((len(s) - 1) * q))))
    return round(s[i], 2)


def stats(vals):
    vals = [v for v in vals if v is not None]
    if not vals:
        return None
    return {
        "n": len(vals),
        "mean": round(sum(vals) / len(vals), 2),
        "p50": pct(vals, 0.50),
        "p95": pct(vals, 0.95),
        "max": round(max(vals), 2),
        "min": round(min(vals), 2),
    }


def analyze_run(run_dir):
    d = json.load(open(os.path.join(run_dir, "timeline.json"), encoding="utf-8"))
    tls = d["timeline"]
    out = {}
    frame_rows = []
    for direction in ("minimize", "restore"):
        rows = [r for r in tls if r.get("dir") == direction and r.get("animated") and not r.get("cancelled")]
        m = {}
        m["count"] = len(rows)
        m["hook_capture_ms"] = stats([r.get("capture_ms") for r in rows])
        m["gate_wait_ms"] = stats([r.get("gate_wait_ms") for r in rows])
        m["t0_to_first_sig_ms"] = stats(
            [r["T10b_first_sig"] for r in rows if r.get("T10b_first_sig") is not None]
        )
        m["t0_to_ghost_show_ms"] = stats(
            [r["Tghost_show"] for r in rows if r.get("Tghost_show") is not None]
        )
        m["ghost_show_to_sig_ms"] = stats(
            [(r["T10b_first_sig"] - r["Tghost_show"]) for r in rows
             if r.get("T10b_first_sig") is not None and r.get("Tghost_show") is not None]
        )
        m["t9_orig_done_to_first_sig_ms"] = stats([r.get("gap_T9_to_T10b_ms") for r in rows])
        m["daemon_open_snapshot_ms"] = stats(
            [(r["T4b_snapshot_done"] - r["T4_daemon_event"]) for r in rows
             if r.get("T4b_snapshot_done") is not None and r.get("T4_daemon_event") is not None]
        )
        m["daemon_capture_ms"] = stats([r.get("daemon_capture_ms") for r in rows if not r.get("cache_hit")])
        m["daemon_t4b_to_render_ms"] = stats(
            [(r["T5_render_entry"] - r["T4b_snapshot_done"]) for r in rows
             if r.get("T5_render_entry") is not None and r.get("T4b_snapshot_done") is not None]
        )
        m["cache_hit_pct"] = round(100.0 * sum(1 for r in rows if r.get("cache_hit")) / max(1, len(rows)), 1)
        m["ghost_create_ms"] = stats(
            [(r["T6_ghost_created"] - r["T5_render_entry"]) for r in rows
             if r.get("T6_ghost_created") is not None and r.get("T5_render_entry") is not None]
        )
        m["first_raster_ms"] = stats([r.get("first_frame_raster_ms") for r in rows])
        m["first_submit_ms"] = stats([r.get("first_frame_submit_ms") for r in rows])
        m["steady_raster_p50"] = stats([r.get("steady_raster_p50") for r in rows])
        m["steady_raster_p95"] = stats([r.get("steady_raster_p95") for r in rows])
        m["steady_raster_max"] = stats([r.get("steady_raster_max") for r in rows])
        m["steady_submit_p95"] = stats([r.get("steady_submit_p95") for r in rows])
        m["interval_p50"] = stats([r.get("interval_p50") for r in rows])
        m["interval_p95"] = stats([r.get("interval_p95") for r in rows])
        m["interval_max"] = stats([r.get("interval_max") for r in rows])
        m["n_frames"] = stats([r.get("n_presented") for r in rows])
        m["n_degenerate"] = stats([r.get("n_degenerate") for r in rows])
        m["refresh_hz"] = stats([r.get("refresh_hz") for r in rows])
        m["refresh_k"] = stats([r.get("refresh_k") for r in rows])
        m["interval_target_ms"] = stats([r.get("interval_target_ms") for r in rows])
        # Per-animation start-to-teardown: loop_end is 5ms? T13 loop end; first_sig -> loop_end
        m["duration_first_sig_to_loop_end_ms"] = stats(
            [(r["T13_loop_end"] - r["T10b_first_sig"]) for r in rows
             if r.get("T13_loop_end") is not None and r.get("T10b_first_sig") is not None]
        )
        m["teardown_ms"] = stats(
            [(r["T14_teardown_done"] - r["T13_loop_end"]) for r in rows
             if r.get("T14_teardown_done") is not None and r.get("T13_loop_end") is not None]
        )
        out[direction] = m
    for a in d.get("animations", []):
        key = (a.get("seq"), a.get("dir"))
        for idx, f in enumerate(a.get("frames", [])):
            frame_rows.append({
                "run": os.path.basename(run_dir.rstrip("\\/")),
                "seq": a.get("seq"),
                "dir": a.get("dir"),
                "idx": f.get("idx"),
                "presented": f.get("presented"),
                "degenerate": f.get("degenerate"),
                "raw": f.get("raw"),
                "p": f.get("p"),
                "raster_ms": round(f.get("raster_ms", 0.0), 3),
                "submit_ms": round(f.get("submit_ms", 0.0), 3),
                "commit_wait_ms": round(f.get("commit_wait_ms", 0.0), 3),
                "frame_ms": round(f.get("frame_ms", 0.0), 3),
                "interval_ms": round(f.get("interval_since_prev_display_ms", 0.0), 3),
            })
    return {"summary": out, "frame_rows": frame_rows}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--baseline", required=True)
    ap.add_argument("--optimized", required=True)
    ap.add_argument("--out", required=True)
    args = ap.parse_args()
    base = analyze_run(args.baseline)
    opt = analyze_run(args.optimized)
    result = {"baseline": base["summary"], "optimized": opt["summary"]}
    os.makedirs(os.path.dirname(os.path.abspath(args.out)), exist_ok=True)
    with open(args.out, "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
    # Frame-level CSV for evidence (both runs).
    import csv
    csv_path = os.path.splitext(args.out)[0] + "_frames.csv"
    rows = base["frame_rows"] + opt["frame_rows"]
    fields = ["run", "seq", "dir", "idx", "presented", "degenerate", "raw", "p", "raster_ms",
              "submit_ms", "commit_wait_ms", "frame_ms", "interval_ms"]
    with open(csv_path, "w", newline="", encoding="utf-8") as f:
        w = csv.DictWriter(f, fieldnames=fields)
        w.writeheader()
        for r in rows:
            w.writerow(r)
    print(json.dumps(result, ensure_ascii=False, indent=2))
    print("CSV", csv_path, "rows", len(rows))


if __name__ == "__main__":
    main()
