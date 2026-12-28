#!/usr/bin/env python3
"""Real-screen update-cadence probe for Lumen Dock animations.

Samples a very narrow vertical strip (24 px wide at the taskbar target X, spanning the
window and taskbar target) via GDI BitBlt at ~130-150 Hz (tiny ROI keeps BitBlt near its
~6-7 ms floor). Every visible ghost frame changes pixels in this strip; timestamps of
consecutive visual changes give on-screen update intervals, independent of internal trace
timestamps. Sampling resolution (~7 ms) is recorded with the results.

Usage:
  python scripts/anim_cadence_probe.py --bin-dir target/release --out target/p2_animation_final_evidence/runs/cadence_opt
"""
import argparse
import ctypes
import json
import os
import re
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
gdi32.DeleteDC.argtypes = [wintypes.HDC]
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


class Grabber:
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
        return np.frombuffer(raw, dtype=np.uint8).reshape(self.h, self.w, 4)[:, :, :3].copy()

    def close(self):
        gdi32.SelectObject(self.mdc, self.old)
        gdi32.DeleteObject(self.hbm)
        gdi32.DeleteDC(self.mdc)
        user32.ReleaseDC(None, self.sdc)


def pct(vals, q):
    if not vals:
        return None
    s = sorted(vals)
    return round(s[min(len(s) - 1, max(0, int(round((len(s) - 1) * q))))], 2)


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--bin-dir", default=None)
    ap.add_argument("--out", required=True)
    ap.add_argument("--duration-ms", type=float, default=350.0)
    ap.add_argument("--tiles", type=int, default=24)
    ap.add_argument("--cycles", type=int, default=3)
    ap.add_argument("--warmup", type=int, default=1)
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
    app = subprocess.Popen([app_exe, "Lumen Cadence Probe"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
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
    target = None
    for l in reversed(lines):
        m = re.search(r"target=RectI32 \{ left: (-?\d+), top: (-?\d+), right: (-?\d+), bottom: (-?\d+) \}", l)
        if m:
            target = [int(m.group(1)), int(m.group(2)), int(m.group(3)), int(m.group(4))]
            break
    if target is None:
        cx = (win[0] + win[2]) // 2
        target = [cx - 14, win[3] + 45, cx + 14, win[3] + 86]
    # Narrow vertical strip at target centre X inside the window client area (below the
    # title bar, above the taskbar) so focus changes and taskbar button repaints do not
    # register as animation frame changes.
    sx = target[0] - 8
    sw = 24
    sy = min(win[1] + 72, win[3] - 64)
    sh = max(32, win[3] - 1 - sy)
    grab = Grabber(sx, sy, sw, sh)
    print("STRIP:", sx, sy, sw, sh, "target:", target)

    def count_changed(a, b):
        return int(np.count_nonzero(np.abs(a.astype(np.int16) - b.astype(np.int16)).max(axis=2) > 12))

    cycles_out = []
    for cyc in range(args.cycles):
        time.sleep(0.35)
        ref = grab.grab()
        samples = []
        change_times = []
        prev = ref
        t_trig = qpc()
        user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
        # Do not run GDI BitBlt screen readback inside the 34ms Hook gate/DwmFlush confirmation
        # window; otherwise the probe's own synchronous screen capture can stretch DwmFlush and
        # cause a legitimate native fallback. Sampling starts right after that window.
        time.sleep(0.040)
        deadline = t_trig + int((args.duration_ms + 120.0) * QPC_FREQ / 1000.0)
        while qpc() < deadline:
            t_before = qpc()
            cur = grab.grab()
            t_after = qpc()
            t_ms = (t_after - t_trig) * 1000.0 / QPC_FREQ
            changed = count_changed(cur, prev)
            samples.append(round(t_ms, 2))
            if changed > 30:
                change_times.append(round(t_ms, 2))
                prev = cur
        # Restore phase follows.
        time.sleep(0.35)
        ref2 = grab.grab()
        prev = ref2
        rest_changes = []
        t_trig2 = qpc()
        user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
        deadline = t_trig2 + int((args.duration_ms + 160.0) * QPC_FREQ / 1000.0)
        while qpc() < deadline:
            cur = grab.grab()
            t_after = qpc()
            t_ms = (t_after - t_trig2) * 1000.0 / QPC_FREQ
            if count_changed(cur, prev) > 30:
                rest_changes.append(round(t_ms, 2))
                prev = cur

        def summarize(times, samples_t):
            if len(times) < 2:
                return {"changes": len(times), "first_ms": times[0] if times else None,
                        "mean_interval_ms": None, "p50": None, "p95": None, "max": None,
                        "sample_dt_mean_ms": round(sum(b - a for a, b in zip(samples_t, samples_t[1:])) / max(1, len(samples_t) - 1), 2)}
            ints = [round(b - a, 2) for a, b in zip(times, times[1:])]
            return {
                "changes": len(times),
                "first_ms": times[0],
                "last_ms": times[-1],
                "mean_interval_ms": round((times[-1] - times[0]) / (len(times) - 1), 2),
                "p50": pct(ints, 0.5), "p95": pct(ints, 0.95), "max": max(ints),
                "intervals_ms": ints,
                "sample_dt_mean_ms": round(sum(b - a for a, b in zip(samples_t, samples_t[1:])) / max(1, len(samples_t) - 1), 2),
            }

        rec = {
            "cycle": cyc,
            "minimize": summarize(change_times, samples),
            "restore": summarize(rest_changes, [0.0]),
        }
        cycles_out.append(rec)
        print("CYCLE", json.dumps({"cycle": cyc, "min": {k: v for k, v in rec["minimize"].items() if k != "intervals_ms"},
                                   "rest": {k: v for k, v in rec["restore"].items() if k != "intervals_ms"}}))
    grab.close()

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

    summary = {
        "cycles": args.cycles,
        "minimize_changes_median": sorted([c["minimize"]["changes"] for c in cycles_out])[len(cycles_out) // 2],
        "minimize_mean_interval_ms_median": sorted([c["minimize"]["mean_interval_ms"] for c in cycles_out if c["minimize"]["mean_interval_ms"]])[len(cycles_out) // 2] if all(c["minimize"]["mean_interval_ms"] for c in cycles_out) else None,
        "sample_dt_mean_ms": sorted([c["minimize"]["sample_dt_mean_ms"] for c in cycles_out])[len(cycles_out) // 2],
        "restore_changes_median": sorted([c["restore"]["changes"] for c in cycles_out])[len(cycles_out) // 2],
        "restore_first_ms_median": sorted([c["restore"]["first_ms"] for c in cycles_out])[len(cycles_out) // 2],
    }
    with open(os.path.join(args.out, "cadence.json"), "w", encoding="utf-8") as f:
        json.dump({"strip": [sx, sy, sw, sh], "target": target, "summary": summary, "cycles": cycles_out}, f, ensure_ascii=False, indent=2)
    print("SUMMARY", json.dumps(summary))


if __name__ == "__main__":
    main()
