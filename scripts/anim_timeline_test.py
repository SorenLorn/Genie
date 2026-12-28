#!/usr/bin/env python3
"""Animation timeline / stutter harness for Lumen Dock.

Starts lumen-test-app.exe and lumendockd.exe (injecting the hook into the test
app), runs minimize/restore cycles, collects the env-gated timeline trace
(`LUMEN_TRACE_FILE`), the existing `ANIM` log lines and the metrics CSV, and
prints per-animation QPC timelines (T0..T14) plus per-frame statistics.

Usage example:
  python scripts/anim_timeline_test.py --out target/p2_animation_final_evidence/runs/baseline --cycles 10
"""
import argparse
import csv
import ctypes
import json
import os
import re
import subprocess
import sys
import threading
import time
from ctypes import wintypes

user32 = ctypes.WinDLL("user32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

WM_CLOSE = 0x0010
WM_SYSCOMMAND = 0x0112
SC_MINIMIZE = 0xF020
SC_RESTORE = 0xF120
WM_APP_MINIMIZE = 0x8001
WM_APP_RESTORE = 0x8002
DWMWA_CLOAKED = 14

user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.PostMessageW.restype = wintypes.BOOL
user32.SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
user32.SetCursorPos.restype = wintypes.BOOL
user32.IsIconic.argtypes = [wintypes.HWND]
user32.IsIconic.restype = wintypes.BOOL
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.IsWindowVisible.restype = wintypes.BOOL
user32.IsWindow.argtypes = [wintypes.HWND]
user32.IsWindow.restype = wintypes.BOOL
user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.FindWindowW.restype = wintypes.HWND
user32.MoveWindow.argtypes = [wintypes.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wintypes.BOOL]
user32.MoveWindow.restype = wintypes.BOOL
dwmapi.DwmGetWindowAttribute.argtypes = [wintypes.HWND, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]
dwmapi.DwmGetWindowAttribute.restype = ctypes.c_long

qpf = ctypes.c_longlong()
kernel32.QueryPerformanceFrequency(ctypes.byref(qpf))
QPC_FREQ = qpf.value or 10_000_000


def is_cloaked(hwnd):
    v = wintypes.DWORD(0)
    hr = dwmapi.DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, ctypes.byref(v), ctypes.sizeof(v))
    return v.value if hr == 0 else None


class LineReader(threading.Thread):
    def __init__(self, pipe, logf):
        super().__init__(daemon=True)
        self.pipe = pipe
        self.logf = logf
        self.lines = []

    def run(self):
        with open(self.logf, "w", encoding="utf-8", buffering=1) as f:
            for line in iter(self.pipe.readline, ""):
                f.write(line)
                self.lines.append(line.rstrip("\n"))


def parse_kv(line):
    """Parse `KEY=value` pairs from a trace line (values may contain spaces? no)."""
    out = {}
    for tok in line.strip().split()[1:]:
        if "=" in tok:
            k, v = tok.split("=", 1)
            out[k] = v
    return out


def to_f(v, default=0.0):
    try:
        return float(v)
    except Exception:
        return default


def to_i(v, default=0):
    try:
        return int(v)
    except Exception:
        return default


def parse_trace(path):
    hook = {}
    dev = {}
    tail = {}
    rtr = {}
    rframes = {}
    if not os.path.exists(path):
        return hook, dev, tail, rtr, rframes
    with open(path, encoding="utf-8", errors="replace") as f:
        for raw in f:
            line = raw.strip()
            if not line:
                continue
            try:
                if line.startswith("HOOKTRACE "):
                    kv = parse_kv(line)
                    key = (to_i(kv.get("seq")), kv.get("dir"))
                    hook[key] = kv
                elif line.startswith("DEVENT "):
                    kv = parse_kv(line)
                    seq = to_i(kv.get("seq"))
                    if seq:
                        dev[seq] = kv
                elif line.startswith("DTAIL "):
                    kv = parse_kv(line)
                    tail[to_i(kv.get("seq"))] = kv
                elif line.startswith("RTRACE "):
                    kv = parse_kv(line)
                    key = (to_i(kv.get("seq")), kv.get("dir"))
                    rtr[key] = kv
                elif line.startswith("RFRAME "):
                    kv = parse_kv(line)
                    key = (to_i(kv.get("seq")), kv.get("dir"))
                    rframes.setdefault(key, []).append(kv)
            except Exception:
                continue
    return hook, dev, tail, rtr, rframes


def build_animations(trace_path):
    hook, dev, tail, rtr, rframes = parse_trace(trace_path)
    freq = float(QPC_FREQ)
    keys = sorted(set(hook.keys()) | set(rtr.keys()), key=lambda k: (k[0], k[1]))
    anims = []
    for key in keys:
        seq, direction = key
        h = hook.get(key, {})
        r = rtr.get(key)
        d = dev.get(seq, {})
        t = tail.get(seq, {})
        rec = {"seq": seq, "dir": direction, "animated": r is not None}
        if h:
            t0 = to_i(h.get("t0"))
            rec["hook"] = {
                "t0": t0,
                "t1": to_i(h.get("t1")),
                "t2": to_i(h.get("t2")),
                "t3": to_i(h.get("t3")),
                "t9": to_i(h.get("t9")),
                "gate": to_i(h.get("gate")),
                "capture_ms": to_f(h.get("capture_ms")),
                "post_ms": to_f(h.get("post_ms")),
            }
            base = t0
        elif r:
            base = to_i(r.get("t_entry"))
        else:
            base = 0
        if d:
            rec["daemon_event"] = {
                "t4": to_i(d.get("t4")),
                "t4b": to_i(d.get("t4b")),
                "t_cap0": to_i(d.get("t_cap0")),
                "t_cap1": to_i(d.get("t_cap1")),
                "t_tgt": to_i(d.get("t_tgt")),
                "t_rcall": to_i(d.get("t_rcall")),
                "cache_hit": bool(d.get("cache_hit", False)),
                "err": d.get("err"),
            }
        if t:
            rec["daemon_tail"] = {"t_render_return": to_i(t.get("t_render_return")), "ok": t.get("ok")}
        if r:
            t_first_raster = to_i(r.get("t_first_raster_end"))
            t_first_submit = to_i(r.get("t_first_submit_end"))
            t_first_show = to_i(r.get("t_first_show"))
            t_first_dwm = to_i(r.get("t_first_dwmflush_end"))
            t_first_sig = to_i(r.get("t_first_sig"))
            t9 = rec.get("hook", {}).get("t9", 0)
            rec["render"] = {
                "t_entry": to_i(r.get("t_entry")),
                "t_ghost_created": to_i(r.get("t_ghost_created")),
                "t_setup_done": to_i(r.get("t_setup_done")),
                "t_first_raster_end": t_first_raster,
                "t_first_submit_end": t_first_submit,
                "t_first_show": t_first_show,
                "t_first_dwmflush_end": t_first_dwm,
                "t_first_sig": t_first_sig,
                "t_loop_end": to_i(r.get("t_loop_end")),
                "t_ghost_destroyed": to_i(r.get("t_ghost_destroyed")),
                "t_teardown_done": to_i(r.get("t_teardown_done")),
                "t_done_sig": to_i(r.get("t_done_sig")),
                "refresh_hz": to_f(r.get("refresh_hz")),
                "period_ms": to_f(r.get("period_ms")),
                "refresh_k": to_i(r.get("k")),
                "interval_ms": to_f(r.get("interval_ms")),
                "frames_planned": to_i(r.get("frames_planned")),
                "cancelled": to_i(r.get("cancelled")),
                "gap_t9_to_ghost_composed_ms": (t_first_dwm - t9) * 1000.0 / freq if t9 else None,
                "gap_t9_to_first_show_ms": (t_first_show - t9) * 1000.0 / freq if t9 else None,
            }
            fr = []
            prev_submit = None
            prev_display = None
            for row in rframes.get(key, []):
                f_rec = {
                    "idx": to_i(row.get("idx")),
                    "presented": row.get("presented") == "true",
                    "degenerate": row.get("degenerate") == "true",
                    "frame_start": to_i(row.get("frame_start")),
                    "raster_start": to_i(row.get("raster_start")),
                    "raster_end": to_i(row.get("raster_end")),
                    "submit_start": to_i(row.get("submit_start")),
                    "submit_end": to_i(row.get("submit_end")),
                    "display_target": to_i(row.get("display_target")),
                    "frame_end": to_i(row.get("frame_end")),
                    "elapsed_ms": to_f(row.get("elapsed_ms")),
                    "raw": to_f(row.get("raw")),
                    "p": to_f(row.get("p")),
                }
                if not f_rec["submit_start"]:
                    f_rec["submit_start"] = f_rec["raster_end"]
                if not f_rec["display_target"]:
                    f_rec["display_target"] = f_rec["submit_end"]
                f_rec["raster_ms"] = (f_rec["raster_end"] - f_rec["raster_start"]) * 1000.0 / freq
                f_rec["submit_ms"] = (f_rec["submit_end"] - f_rec["submit_start"]) * 1000.0 / freq
                f_rec["commit_wait_ms"] = (f_rec["submit_start"] - f_rec["raster_end"]) * 1000.0 / freq
                f_rec["frame_ms"] = (f_rec["frame_end"] - f_rec["frame_start"]) * 1000.0 / freq
                if f_rec["presented"] and prev_submit is not None:
                    f_rec["interval_since_prev_submit_ms"] = (f_rec["submit_end"] - prev_submit) * 1000.0 / freq
                if f_rec["presented"] and prev_display is not None:
                    f_rec["interval_since_prev_display_ms"] = (f_rec["display_target"] - prev_display) * 1000.0 / freq
                if f_rec["presented"]:
                    prev_submit = f_rec["submit_end"]
                    prev_display = f_rec["display_target"]
                fr.append(f_rec)
            rec["frames"] = fr
            presented = [x for x in fr if x["presented"]]
            rec["frame_stats"] = {
                "n_frames": len(fr),
                "n_presented": len(presented),
                "n_degenerate": sum(1 for x in fr if x["degenerate"]),
                "steady_raster_ms": [round(x["raster_ms"], 3) for x in presented],
                "steady_submit_ms": [round(x["submit_ms"], 3) for x in presented],
                "intervals_ms": [round(x.get("interval_since_prev_display_ms", 0.0), 3) for x in presented[1:]],
                "submit_intervals_ms": [round(x.get("interval_since_prev_submit_ms", 0.0), 3) for x in presented[1:]],
            }
        anims.append(rec)
    return anims


def pct(vals, q):
    if not vals:
        return None
    s = sorted(vals)
    i = min(len(s) - 1, max(0, int(round((len(s) - 1) * q))))
    return s[i]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--bin-dir", default=None, help="dir containing lumendockd.exe/lumen_hook.dll/lumen-test-app.exe (default <root>/target/release)")
    ap.add_argument("--out", required=True)
    ap.add_argument("--cycles", type=int, default=10)
    ap.add_argument("--dwell", type=float, default=0.8)
    ap.add_argument("--tiles", type=int, default=24)
    ap.add_argument("--duration-ms", type=float, default=350.0)
    ap.add_argument("--trigger", choices=["appmsg", "syscommand"], default="appmsg")
    ap.add_argument("--cursor", default="400,300")
    ap.add_argument("--move", default=None, help="x,y,w,h to MoveWindow the test app")
    ap.add_argument("--warmup", type=int, default=0, help="extra unrecorded cycles before recording")
    ap.add_argument("--app-title", default="Lumen Anim Test")
    ap.add_argument("--app-dpi-aware", action="store_true", help="launch test app per-monitor-v2 aware (default unaware)")
    args = ap.parse_args()

    os.makedirs(args.out, exist_ok=True)
    bin_dir = args.bin_dir or os.path.join(args.root, "target", "release")
    daemon_exe = os.path.join(bin_dir, "lumendockd.exe")
    app_exe = os.path.join(bin_dir, "lumen-test-app.exe")
    dll = os.path.join(bin_dir, "lumen_hook.dll")
    for p in (daemon_exe, app_exe, dll):
        if not os.path.exists(p):
            print("MISSING", p)
            sys.exit(2)

    metrics = os.path.join(args.out, "e2_metrics.csv")
    trace_path = os.path.join(args.out, "trace.log")
    daemon_log = os.path.join(args.out, "daemon.log")
    app_log = os.path.join(args.out, "testapp.log")
    for p in (metrics, trace_path):
        if os.path.exists(p):
            os.remove(p)

    env = os.environ.copy()
    env["LUMEN_TRACE_FILE"] = trace_path
    app_env = env.copy()
    if args.app_dpi_aware:
        app_env["LUMEN_TEST_APP_DPI_AWARE"] = "1"
        app_env["LUMEN_TEST_APP_W"] = "1225"
        app_env["LUMEN_TEST_APP_H"] = "850"
    app = subprocess.Popen([app_exe, args.app_title], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1, env=app_env)
    ready = app.stdout.readline().strip()
    print("APP:", ready)
    with open(app_log, "w", encoding="utf-8") as f:
        f.write(ready + "\n")
    hwnd = None; pid = None
    for tok in ready.split():
        if tok.startswith("hwnd="):
            hwnd = int(tok.split("=")[1], 16)
        if tok.startswith("pid="):
            pid = int(tok.split("=")[1])
    if not hwnd or not pid:
        print("failed to parse app READY")
        app.kill()
        sys.exit(2)
    if args.move:
        try:
            x, y, w, h = [int(v) for v in args.move.split(",")]
            user32.MoveWindow(hwnd, x, y, w, h, True)
            time.sleep(0.3)
        except Exception as e:
            print("move failed:", e)

    daemon_cmd = [daemon_exe, "daemon", "--duration-ms", str(args.duration_ms), "--tiles", str(args.tiles),
                  "--metrics", metrics, "--inject-pid", str(pid), "--hook-dll", dll]
    daemon = subprocess.Popen(daemon_cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1, env=env)
    reader = LineReader(daemon.stdout, daemon_log)
    reader.start()
    t0 = time.time()
    while time.time() - t0 < 5.0:
        if any("DAEMON_READY" in l for l in list(reader.lines)):
            break
        time.sleep(0.05)
    time.sleep(0.8)

    if args.cursor and args.cursor != "taskbar":
        cx, cy = [int(v) for v in args.cursor.split(",")]
        user32.SetCursorPos(cx, cy)
        time.sleep(0.1)

    def send_min():
        if args.trigger == "syscommand":
            return user32.PostMessageW(hwnd, WM_SYSCOMMAND, SC_MINIMIZE, 0)
        return user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)

    def send_rest():
        if args.trigger == "syscommand":
            return user32.PostMessageW(hwnd, WM_SYSCOMMAND, SC_RESTORE, 0)
        return user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)

    def run_cycles(n, record):
        rows = []
        for i in range(n):
            ok = send_min()
            time.sleep(args.dwell)
            iconic_min = bool(user32.IsIconic(hwnd))
            vis_min = bool(user32.IsWindowVisible(hwnd))
            cloak_min = is_cloaked(hwnd)
            ok2 = send_rest()
            time.sleep(args.dwell)
            iconic_rest = bool(user32.IsIconic(hwnd))
            vis_rest = bool(user32.IsWindowVisible(hwnd))
            cloak_rest = is_cloaked(hwnd)
            alive_app = user32.IsWindow(hwnd) != 0 and app.poll() is None
            alive_daemon = daemon.poll() is None
            row = dict(i=i, post_min=bool(ok), iconic_min=iconic_min, vis_min=vis_min, cloak_min=cloak_min,
                       post_rest=bool(ok2), iconic_rest=iconic_rest, vis_rest=vis_rest, cloak_rest=cloak_rest,
                       app_alive=alive_app, daemon_alive=alive_daemon)
            if record:
                rows.append(row)
                print("CYCLE", json.dumps(row))
            if not alive_app or not alive_daemon:
                print("PROCESS DIED")
                break
        return rows

    if args.warmup > 0:
        run_cycles(args.warmup, False)
    results = run_cycles(args.cycles, True)

    # shutdown
    user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
    time.sleep(0.4)
    if app.poll() is None:
        app.terminate()
    dw = user32.FindWindowW("LumenDockDaemonWnd", "LumenDockDaemon")
    if dw:
        user32.PostMessageW(dw, WM_CLOSE, 0, 0)
    time.sleep(0.7)
    if daemon.poll() is None:
        daemon.terminate()
    try:
        daemon.wait(timeout=3)
    except Exception:
        daemon.kill()
    try:
        app.wait(timeout=3)
    except Exception:
        app.kill()
    reader.join(timeout=1)
    time.sleep(0.4)

    log_lines = []
    if os.path.exists(daemon_log):
        log_lines = open(daemon_log, encoding="utf-8", errors="replace").read().splitlines()
    anim_lines = [l for l in log_lines if l.startswith("ANIM ")]
    resolved = [l for l in log_lines if l.startswith("UIA_RESOLVED ")]
    target_fails = [l for l in log_lines if "target_for failed" in l]
    helper_fails = [l for l in log_lines if "UIA_HELPER_FAIL" in l]

    anims = build_animations(trace_path)
    # compact timeline per animation
    timeline_rows = []
    freq = float(QPC_FREQ)
    for a in anims:
        h = a.get("hook", {})
        d = a.get("daemon_event", {})
        r = a.get("render", {})
        base = h.get("t0", 0) or (r.get("t_entry", 0) if r else 0)
        def ms(v):
            return round((v - base) * 1000.0 / freq, 2) if v and base else None
        row = {
            "seq": a["seq"], "dir": a["dir"], "animated": a["animated"],
            "T0_hook_entry": 0.0 if base else None,
            "T1_capture_start": ms(h.get("t1")),
            "T2_capture_done": ms(h.get("t2")),
            "T3_post_done": ms(h.get("t3")),
            "Tgate_end": ms(h.get("gate")),
            "T4_daemon_event": ms(d.get("t4")),
            "T4b_snapshot_done": ms(d.get("t4b")),
            "Tcap0": ms(d.get("t_cap0")),
            "Tcap1": ms(d.get("t_cap1")),
            "Ttgt": ms(d.get("t_tgt")),
            "T5_render_entry": ms(r.get("t_entry")),
            "T6_ghost_created": ms(r.get("t_ghost_created")),
            "T5b_setup_done": ms(r.get("t_setup_done")),
            "T7_first_raster_end": ms(r.get("t_first_raster_end")),
            "T8_first_submit_end": ms(r.get("t_first_submit_end")),
            "Tghost_show": ms(r.get("t_first_show")),
            "T10_first_dwmflush_end": ms(r.get("t_first_dwmflush_end")),
            "T10b_first_sig": ms(r.get("t_first_sig")),
            "T9_hook_orig_done": ms(h.get("t9")),
            "T13_loop_end": ms(r.get("t_loop_end")),
            "Tghost_destroyed": ms(r.get("t_ghost_destroyed")),
            "T14_teardown_done": ms(r.get("t_teardown_done")),
            "gap_T9_to_T10_ms": round((r.get("t_first_dwmflush_end", 0) - h.get("t9", 0)) * 1000.0 / freq, 2)
            if h.get("t9") and r else None,
            "gap_T9_to_T10b_ms": round((r.get("t_first_sig", 0) - h.get("t9", 0)) * 1000.0 / freq, 2)
            if h.get("t9") and r else None,
            "gate_wait_ms": round(to_f(h.get("gate_wait_ms")), 2)
            if h.get("gate_wait_ms") is not None else None,
            "cache_hit": bool(d.get("cache_hit", False)),
            "cancelled": bool(r.get("cancelled")) if r else False,
            "capture_ms": round(h.get("capture_ms", 0.0), 2) if h else None,
            "daemon_capture_ms": round((d.get("t_cap1", 0) - d.get("t_cap0", 0)) * 1000.0 / freq, 2) if d.get("t_cap1") else 0.0,
            "err": d.get("err"),
        }
        if r:
            fr = a.get("frames", [])
            presented = [x for x in fr if x["presented"]]
            steady_r = [x["raster_ms"] for x in presented[1:]]
            steady_s = [x["submit_ms"] for x in presented[1:]]
            ints = [x["interval_since_prev_display_ms"] for x in presented[1:] if "interval_since_prev_display_ms" in x]
            sub_ints = [x["interval_since_prev_submit_ms"] for x in presented[1:] if "interval_since_prev_submit_ms" in x]
            row.update({
                "refresh_hz": r.get("refresh_hz"),
                "refresh_k": r.get("refresh_k"),
                "interval_target_ms": r.get("interval_ms"),
                "n_frames": len(fr),
                "n_presented": len(presented),
                "n_degenerate": sum(1 for x in fr if x["degenerate"]),
                "first_frame_raster_ms": round(fr[0]["raster_ms"], 2) if fr else None,
                "first_frame_submit_ms": round(fr[0]["submit_ms"], 2) if fr else None,
                "first_frame_commit_wait_ms": round(fr[0]["commit_wait_ms"], 2) if fr else None,
                "first_raster_ms": round((r["t_first_raster_end"] - d.get("t_rcall", 0)) * 1000.0 / freq, 2) if d.get("t_rcall") else None,
                "steady_raster_p50": round(pct(steady_r, 0.5) or 0, 2) if steady_r else None,
                "steady_raster_p95": round(pct(steady_r, 0.95) or 0, 2) if steady_r else None,
                "steady_raster_max": round(max(steady_r), 2) if steady_r else None,
                "steady_submit_p95": round(pct(steady_s, 0.95) or 0, 2) if steady_s else None,
                "interval_p50": round(pct(ints, 0.5) or 0, 2) if ints else None,
                "interval_p95": round(pct(ints, 0.95) or 0, 2) if ints else None,
                "interval_max": round(max(ints), 2) if ints else None,
                "submit_interval_p50": round(pct(sub_ints, 0.5) or 0, 2) if sub_ints else None,
                "submit_interval_max": round(max(sub_ints), 2) if sub_ints else None,
            })
        timeline_rows.append(row)
        print("TL", json.dumps(row, ensure_ascii=False))

    summary = {
        "args": vars(args),
        "QPC_FREQ": QPC_FREQ,
        "cycles": len(results),
        "states": results,
        "anim_count_log": len(anim_lines),
        "uia_resolved": len(resolved),
        "target_fail_count": len(target_fails),
        "helper_fail_count": len(helper_fails),
        "timeline": timeline_rows,
        "animations": anims,
    }
    with open(os.path.join(args.out, "timeline.json"), "w", encoding="utf-8") as f:
        json.dump(summary, f, ensure_ascii=False, indent=2)
    ok_states = all(r["iconic_min"] and not r["iconic_rest"] and r["vis_rest"] and r["cloak_rest"] == 0 and r["app_alive"] and r["daemon_alive"] for r in results)
    print("SUMMARY", json.dumps({
        "cycles": len(results),
        "states_ok": ok_states,
        "anim_count_log": len(anim_lines),
        "uia_resolved": len(resolved),
        "target_fail_count": len(target_fails),
        "helper_fail_count": len(helper_fails),
        "animated_min": sum(1 for r in timeline_rows if r["animated"] and r["dir"] == "minimize"),
        "animated_rest": sum(1 for r in timeline_rows if r["animated"] and r["dir"] == "restore"),
    }))
    if not ok_states or len(helper_fails) > 0:
        sys.exit(1)


if __name__ == "__main__":
    main()
