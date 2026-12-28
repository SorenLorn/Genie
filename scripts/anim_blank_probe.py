#!/usr/bin/env python3
"""Fast small-ROI on-screen probe for the minimize handoff gap.

Samples a small rectangle at the center of the test window at >100 Hz via GDI
BitBlt (GDI screen readback has a fixed ~6-8 ms cost, independent of small size).
Detects:
  - the minimize blank interval: screen matches the minimized/empty reference
    while differing from the visible-window reference (real window already hidden
    but no ghost frame on screen yet)
  - the minimize handoff latency: first departure from visible window -> first
    ghost presence after it
  - restore first-motion latency: first screen change after the restore request

Usage:
  python scripts/anim_blank_probe.py --bin-dir target/release --out target/p2_animation_final_evidence/runs/blank_v1
"""
import argparse
import ctypes
import json
import os
import subprocess
import sys
import threading
import time
from ctypes import wintypes

import numpy as np

user32 = ctypes.WinDLL("user32", use_last_error=True)
gdi32 = ctypes.WinDLL("gdi32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
try:
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p((-4) & 0xFFFFFFFFFFFFFFFF))
except Exception:
    pass

WM_CLOSE = 0x0010
WM_APP_MINIMIZE = 0x8001
WM_APP_RESTORE = 0x8002
SRCCOPY = 0x00CC0020

user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.GetDC.argtypes = [wintypes.HWND]
user32.GetDC.restype = wintypes.HDC
user32.ReleaseDC.argtypes = [wintypes.HWND, wintypes.HDC]
user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.FindWindowW.restype = wintypes.HWND
user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
gdi32.CreateCompatibleDC.argtypes = [wintypes.HDC]
gdi32.CreateCompatibleDC.restype = wintypes.HDC
gdi32.SelectObject.argtypes = [wintypes.HDC, wintypes.HGDIOBJ]
gdi32.SelectObject.restype = wintypes.HGDIOBJ
gdi32.BitBlt.argtypes = [wintypes.HDC, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int,
                         wintypes.HDC, ctypes.c_int, ctypes.c_int, wintypes.DWORD]
gdi32.BitBlt.restype = wintypes.BOOL
gdi32.GdiFlush.restype = wintypes.BOOL
gdi32.DeleteObject.argtypes = [wintypes.HGDIOBJ]
gdi32.DeleteObject.restype = wintypes.BOOL
gdi32.DeleteDC.argtypes = [wintypes.HDC]
gdi32.DeleteDC.restype = wintypes.BOOL

qf = ctypes.c_longlong()
kernel32.QueryPerformanceFrequency(ctypes.byref(qf))
QPC_FREQ = qf.value or 10_000_000


def qpc():
    t = ctypes.c_longlong()
    kernel32.QueryPerformanceCounter(ctypes.byref(t))
    return t.value


class BMIH(ctypes.Structure):
    _fields_ = [("biSize", wintypes.DWORD), ("biWidth", ctypes.c_long), ("biHeight", ctypes.c_long),
                ("biPlanes", wintypes.WORD), ("biBitCount", wintypes.WORD), ("biCompression", wintypes.DWORD),
                ("biSizeImage", wintypes.DWORD), ("biXPelsPerMeter", ctypes.c_long), ("biYPelsPerMeter", ctypes.c_long),
                ("biClrUsed", wintypes.DWORD), ("biClrImportant", wintypes.DWORD)]


class BMI(ctypes.Structure):
    _fields_ = [("bmiHeader", BMIH), ("bmiColors", wintypes.DWORD * 3)]


gdi32.CreateDIBSection.argtypes = [wintypes.HDC, ctypes.POINTER(BMI), wintypes.UINT,
                                   ctypes.POINTER(ctypes.c_void_p), wintypes.HANDLE, wintypes.DWORD]
gdi32.CreateDIBSection.restype = wintypes.HBITMAP


class SmallGrabber:
    def __init__(self, x, y, w, h):
        self.x, self.y, self.w, self.h = x, y, w, h
        self.sdc = user32.GetDC(None)
        self.mdc = gdi32.CreateCompatibleDC(self.sdc)
        bmi = BMI()
        bmi.bmiHeader.biSize = ctypes.sizeof(BMIH)
        bmi.bmiHeader.biWidth = w
        bmi.bmiHeader.biHeight = -h
        bmi.bmiHeader.biPlanes = 1
        bmi.bmiHeader.biBitCount = 32
        bits = ctypes.c_void_p()
        self.hbm = gdi32.CreateDIBSection(self.sdc, ctypes.byref(bmi), 0, ctypes.byref(bits), None, 0)
        self.old = gdi32.SelectObject(self.mdc, self.hbm)
        self.bits = bits
        self.nbytes = w * h * 4

    def grab(self):
        gdi32.BitBlt(self.mdc, 0, 0, self.w, self.h, self.sdc, self.x, self.y, SRCCOPY)
        gdi32.GdiFlush()
        raw = ctypes.string_at(self.bits.value, self.nbytes)
        return np.frombuffer(raw, dtype=np.uint8).reshape(self.h, self.w, 4)[:, :, :3].astype(np.int16)

    def close(self):
        gdi32.SelectObject(self.mdc, self.old)
        gdi32.DeleteObject(self.hbm)
        gdi32.DeleteDC(self.mdc)
        user32.ReleaseDC(None, self.sdc)


def diff_count(cur, ref, threshold=14):
    return int(np.count_nonzero(np.abs(cur - ref).max(axis=2) > threshold))


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--bin-dir", default=None)
    ap.add_argument("--out", required=True)
    ap.add_argument("--duration-ms", type=float, default=350.0)
    ap.add_argument("--tiles", type=int, default=24)
    ap.add_argument("--warmup", type=int, default=1)
    ap.add_argument("--cycles", type=int, default=3, help="recorded minimize/restore probe cycles")
    args = ap.parse_args()

    os.makedirs(args.out, exist_ok=True)
    bin_dir = args.bin_dir or os.path.join(args.root, "target", "release")
    daemon_exe = os.path.join(bin_dir, "lumendockd.exe")
    app_exe = os.path.join(bin_dir, "lumen-test-app.exe")
    dll = os.path.join(bin_dir, "lumen_hook.dll")

    trace_path = os.path.join(args.out, "trace.log")
    if os.path.exists(trace_path):
        os.remove(trace_path)
    env = os.environ.copy()
    env["LUMEN_TRACE_FILE"] = trace_path
    app = subprocess.Popen([app_exe, "Lumen Blank Probe"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           text=True, bufsize=1, env=env)
    ready = app.stdout.readline().strip()
    print("APP:", ready)
    hwnd = pid = None
    for tok in ready.split():
        if tok.startswith("hwnd="):
            hwnd = int(tok.split("=")[1], 16)
        if tok.startswith("pid="):
            pid = int(tok.split("=")[1])
    if not hwnd or not pid:
        app.kill()
        sys.exit(2)

    daemon = subprocess.Popen([daemon_exe, "daemon", "--duration-ms", str(args.duration_ms), "--tiles", str(args.tiles),
                               "--inject-pid", str(pid), "--hook-dll", dll],
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1, env=env)
    lines = []

    def rd():
        with open(os.path.join(args.out, "daemon.log"), "w", encoding="utf-8", buffering=1) as f:
            for l in iter(daemon.stdout.readline, ""):
                f.write(l)
                lines.append(l.rstrip())

    th = threading.Thread(target=rd, daemon=True)
    th.start()
    t0 = time.time()
    while time.time() - t0 < 5 and not any("DAEMON_READY" in l for l in lines):
        time.sleep(0.05)
    time.sleep(0.9)
    user32.SetCursorPos(400, 300)
    time.sleep(0.12)

    for _ in range(args.warmup):
        user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
        time.sleep(args.duration_ms / 1000.0 + 0.35)
        user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
        time.sleep(args.duration_ms / 1000.0 + 0.35)

    r = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    win = [r.left, r.top, r.right, r.bottom]
    # Center of the window: stays inside the window while the ghost starts shrinking,
    # and is replaced by wallpaper when the real window is gone and no ghost is visible.
    rw, rh = 140, 140
    cx = (win[0] + win[2]) // 2 - rw // 2
    cy = (win[1] + win[3]) // 2 - rh // 2
    grab = SmallGrabber(cx, cy, rw, rh)
    px = rw * rh
    # Taskbar target region: restore starts as a small bar at the top edge of the
    # taskbar icon and grows upward; sample this tiny strip at >100 Hz to measure
    # restore first-motion latency on screen.
    import re
    target = None
    for l in reversed(lines):
        m = re.search(r"target=RectI32 \{ left: (-?\d+), top: (-?\d+), right: (-?\d+), bottom: (-?\d+) \}", l)
        if m:
            target = [int(m.group(1)), int(m.group(2)), int(m.group(3)), int(m.group(4))]
            break
    if target is None:
        tb = user32.FindWindowW("Shell_TrayWnd", None)
        tr = wintypes.RECT()
        user32.GetWindowRect(tb, ctypes.byref(tr))
        target = [(win[0] + win[2]) // 2 - 20, tr.top, (win[0] + win[2]) // 2 + 20, tr.top + 41]
    # Sample the strip ABOVE the taskbar top edge: the restore ghost's first frame is a
    # ~4 px tall bar at y in [target.top-4, target.top) that grows upward. Taskbar button
    # state changes happen below target.top and are excluded from this ROI.
    tx0 = target[0] - 20
    ty0 = target[1] - 32
    tx1 = target[2] + 20
    ty1 = target[1]
    tgrab = SmallGrabber(tx0, ty0, tx1 - tx0, ty1 - ty0)
    tpx = (tx1 - tx0) * (ty1 - ty0)

    def capture_refs():
        time.sleep(0.30)
        vis = grab.grab()
        user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
        time.sleep(args.duration_ms / 1000.0 + 0.35)
        minim = grab.grab()
        user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
        time.sleep(args.duration_ms / 1000.0 + 0.35)
        vis2 = grab.grab()
        return vis, minim, vis2

    # Fresh references right before each measured cycle reduce desktop/wallpaper drift.
    cycles_out = []
    for cyc in range(args.cycles):
        vis, minim, vis2 = capture_refs()
        # Minimize probe.
        samples = []
        t_trig = qpc()
        user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
        deadline = t_trig + int((args.duration_ms + 160.0) * QPC_FREQ / 1000.0)
        while qpc() < deadline:
            t_before = qpc()
            cur = grab.grab()
            t_after = qpc()
            dmin = diff_count(cur, minim)
            dvis = diff_count(cur, vis)
            samples.append({
                "t_ms": round((t_after - t_trig) * 1000.0 / QPC_FREQ, 2),
                "dt_call_ms": round((t_after - t_before) * 1000.0 / QPC_FREQ, 2),
                "d_min": dmin, "d_vis": dvis,
            })
        blank = [s for s in samples if s["d_min"] < 0.05 * px and s["d_vis"] > 0.30 * px]
        # Ignore the tail after the ghost has collapsed near the taskbar: blank handoff can
        # only occur before the first ghost frame appears at the window center.
        early_cut = min(args.duration_ms * 0.60, 200.0)
        first_depart = next((s for s in samples if s["d_vis"] > 0.10 * px), None)
        first_ghost_after = None
        first_blank = None
        if first_depart is not None:
            for s in samples:
                if s["t_ms"] < first_depart["t_ms"] or s["t_ms"] > early_cut:
                    continue
                if s["d_min"] < 0.05 * px and s["d_vis"] > 0.30 * px and first_blank is None:
                    first_blank = s
                elif first_blank is not None and s["d_min"] > 0.08 * px:
                    first_ghost_after = s
                    break
        blank_early = []
        if first_blank is not None:
            t_end = first_ghost_after["t_ms"] if first_ghost_after else samples[-1]["t_ms"]
            blank_early = [s for s in samples if first_blank["t_ms"] <= s["t_ms"] < t_end]
        # Restore probe (screen is minimized now).
        time.sleep(0.35)
        t_min_ref = tgrab.grab()
        rest_samples = []
        t_r = qpc()
        user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
        deadline = t_r + int((args.duration_ms + 160.0) * QPC_FREQ / 1000.0)
        first_motion = None
        while qpc() < deadline:
            cur = tgrab.grab()
            t_after = qpc()
            dm = diff_count(cur, t_min_ref)
            rest_samples.append({"t_ms": round((t_after - t_r) * 1000.0 / QPC_FREQ, 2), "d_min": dm})
            if first_motion is None and dm > max(12, int(0.005 * tpx)):
                first_motion = rest_samples[-1]["t_ms"]
        time.sleep(0.20)
        dt_mean = round(sum(b["t_ms"] - a["t_ms"] for a, b in zip(samples, samples[1:])) / max(1, len(samples) - 1), 2)
        dt_max = round(max((b["t_ms"] - a["t_ms"] for a, b in zip(samples, samples[1:])), default=0.0), 2)
        rec = {
            "cycle": cyc,
            "t_trig_qpc": t_trig,
            "minimize": {
                "sample_count": len(samples),
                "dt_mean_ms": dt_mean,
                "dt_max_ms": dt_max,
                "first_depart_from_visible_ms": first_depart["t_ms"] if first_depart else None,
                "first_blank_ms": first_blank["t_ms"] if first_blank else None,
                "first_ghost_after_blank_ms": first_ghost_after["t_ms"] if first_ghost_after else None,
                "blank_sample_count": len(blank_early),
                "blank_span_ms": round(blank_early[-1]["t_ms"] - blank_early[0]["t_ms"], 2) if len(blank_early) > 1 else 0.0,
                "ghost_gap_from_depart_ms": round(first_ghost_after["t_ms"] - first_depart["t_ms"], 2)
                if (first_ghost_after and first_depart) else None,
            },
            "restore": {
                "sample_count": len(rest_samples),
                "first_motion_ms": first_motion,
            },
            "min_samples": samples,
            "rest_samples": rest_samples,
        }
        cycles_out.append(rec)
        print("CYCLE", json.dumps({k: rec[k] for k in ("cycle", "minimize", "restore")}))
    grab.close()
    tgrab.close()

    # Correlate each measured cycle with the Hook's actual decision for that minimize call
    # (a bounded-gate / capture-budget native fallback intentionally has no Ghost, which would
    # otherwise be miscounted as a 'blank handoff' by the raw screen probe).
    hook_min = []
    try:
        with open(trace_path, encoding="utf-8", errors="replace") as f:
            for line in f:
                if line.startswith("HOOKTRACE ") and " dir=minimize " in line:
                    kv = {p.split("=", 1)[0]: p.split("=", 1)[1] for p in line.strip().split()[1:] if "=" in p}
                    if kv.get("caller_role") == "app":
                        hook_min.append(kv)
    except Exception:
        pass
    for rec in cycles_out:
        tq = rec.get("t_trig_qpc")
        best = None
        if hook_min and tq:
            best = min(hook_min, key=lambda h: abs(int(h.get("t0", 0)) - tq))
            if abs(int(best.get("t0", 0)) - tq) > int(QPC_FREQ * 0.25):
                best = None
        if best:
            rec["hook_decision"] = best.get("decision")
            rec["hook_reason"] = best.get("reason")
            rec["hook_presented"] = best.get("presented")
            rec["hook_total_hold_ms"] = float(best.get("total_hold_ms", 0))

    # cleanup
    user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
    time.sleep(0.3)
    if app.poll() is None:
        app.terminate()
    dw = user32.FindWindowW("LumenDockDaemonWnd", "LumenDockDaemon")
    if dw:
        user32.PostMessageW(dw, WM_CLOSE, 0, 0)
    time.sleep(0.5)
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

    def summarize():
        def med(vals):
            vals = [v for v in vals if v is not None]
            if not vals:
                return None
            s = sorted(vals)
            return round(s[len(s) // 2], 2)
        return {
            "cycles": args.cycles,
            "dt_mean_ms": med([c["minimize"]["dt_mean_ms"] for c in cycles_out]),
            "dt_max_ms": max(c["minimize"]["dt_max_ms"] for c in cycles_out),
            "blank_detected_cycles": sum(1 for c in cycles_out if c["minimize"]["blank_sample_count"] > 0),
            "animated_cycles_checked": sum(
                1 for c in cycles_out if c.get("hook_decision") == "animate" and c.get("hook_presented") == "1"
            ),
            "blank_detected_on_animated_cycles": sum(
                1
                for c in cycles_out
                if c.get("hook_decision") == "animate"
                and c.get("hook_presented") == "1"
                and c["minimize"]["blank_sample_count"] > 0
            ),
            "native_fallback_cycles": sum(
                1 for c in cycles_out if c.get("hook_decision") is not None and c.get("hook_decision") != "animate"
            ),
            "cycle_hook_decisions": [
                {
                    "cycle": c["cycle"],
                    "decision": c.get("hook_decision"),
                    "reason": c.get("hook_reason"),
                    "presented": c.get("hook_presented"),
                    "total_hold_ms": c.get("hook_total_hold_ms"),
                }
                for c in cycles_out
            ],
            "first_blank_ms": med([c["minimize"]["first_blank_ms"] for c in cycles_out]),
            "first_ghost_after_blank_ms": med([c["minimize"]["first_ghost_after_blank_ms"] for c in cycles_out]),
            "blank_span_ms": med([c["minimize"]["blank_span_ms"] for c in cycles_out if c["minimize"]["blank_sample_count"] > 0]),
            "ghost_gap_from_depart_ms": med([c["minimize"]["ghost_gap_from_depart_ms"] for c in cycles_out if c["minimize"]["ghost_gap_from_depart_ms"] is not None]),
            "restore_first_motion_ms": med([c["restore"]["first_motion_ms"] for c in cycles_out]),
        }

    summary = summarize()
    with open(os.path.join(args.out, "blank_probe.json"), "w", encoding="utf-8") as f:
        json.dump({"roi": [cx, cy, rw, rh], "target_roi": [tx0, ty0, tx1 - tx0, ty1 - ty0],
                   "win": win, "target": target, "duration_ms": args.duration_ms,
                   "summary": summary, "cycles": cycles_out}, f, ensure_ascii=False, indent=2)
    print("SUMMARY", json.dumps(summary))


if __name__ == "__main__":
    main()
