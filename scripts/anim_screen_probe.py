#!/usr/bin/env python3
"""On-screen frame probe for Lumen Dock animations.

Captures the screen region covering the test window and taskbar as fast as GDI
BitBlt allows (~50-70 Hz on a 1250x950 region), classifies what is actually
visible on screen (real window / ghost / blank), measures the minimize blank
gap and restore first-motion latency, tracks the changed-region bounding box,
saves representative PNG frames, and writes screen_probe.json.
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
from PIL import Image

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
user32.GetSystemMetrics.argtypes = [ctypes.c_int]
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.IsWindowVisible.restype = wintypes.BOOL
user32.IsIconic.argtypes = [wintypes.HWND]
user32.IsIconic.restype = wintypes.BOOL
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

qpc_freq = ctypes.c_longlong()
kernel32.QueryPerformanceFrequency(ctypes.byref(qpc_freq))
QPC_FREQ = qpc_freq.value or 10_000_000


def qpc():
    t = ctypes.c_longlong()
    kernel32.QueryPerformanceCounter(ctypes.byref(t))
    return t.value


class BITMAPINFOHEADER(ctypes.Structure):
    _fields_ = [("biSize", wintypes.DWORD), ("biWidth", ctypes.c_long), ("biHeight", ctypes.c_long),
                ("biPlanes", wintypes.WORD), ("biBitCount", wintypes.WORD), ("biCompression", wintypes.DWORD),
                ("biSizeImage", wintypes.DWORD), ("biXPelsPerMeter", ctypes.c_long), ("biYPelsPerMeter", ctypes.c_long),
                ("biClrUsed", wintypes.DWORD), ("biClrImportant", wintypes.DWORD)]


class BITMAPINFO(ctypes.Structure):
    _fields_ = [("bmiHeader", BITMAPINFOHEADER), ("bmiColors", wintypes.DWORD * 3)]


gdi32.CreateDIBSection.argtypes = [wintypes.HDC, ctypes.POINTER(BITMAPINFO), wintypes.UINT,
                                   ctypes.POINTER(ctypes.c_void_p), wintypes.HANDLE, wintypes.DWORD]
gdi32.CreateDIBSection.restype = wintypes.HBITMAP


class ScreenGrabber:
    def __init__(self, x, y, w, h):
        self.x, self.y, self.w, self.h = x, y, w, h
        self.sdc = user32.GetDC(None)
        self.mdc = gdi32.CreateCompatibleDC(self.sdc)
        bmi = BITMAPINFO()
        bmi.bmiHeader.biSize = ctypes.sizeof(BITMAPINFOHEADER)
        bmi.bmiHeader.biWidth = w
        bmi.bmiHeader.biHeight = -h
        bmi.bmiHeader.biPlanes = 1
        bmi.bmiHeader.biBitCount = 32
        bmi.bmiHeader.biCompression = 0
        bits = ctypes.c_void_p()
        self.hbm = gdi32.CreateDIBSection(self.sdc, ctypes.byref(bmi), 0, ctypes.byref(bits), None, 0)
        old = gdi32.SelectObject(self.mdc, self.hbm)
        self.old = old
        self.bits = bits
        self.nbytes = w * h * 4

    def grab(self):
        gdi32.BitBlt(self.mdc, 0, 0, self.w, self.h, self.sdc, self.x, self.y, SRCCOPY)
        gdi32.GdiFlush()
        raw = ctypes.string_at(self.bits.value, self.nbytes)
        return np.frombuffer(raw, dtype=np.uint8).reshape(self.h, self.w, 4)

    def close(self):
        gdi32.SelectObject(self.mdc, self.old)
        gdi32.DeleteObject(self.hbm)
        gdi32.DeleteDC(self.mdc)
        user32.ReleaseDC(None, self.sdc)


def rect_of(hwnd):
    r = wintypes.RECT()
    if user32.GetWindowRect(hwnd, ctypes.byref(r)):
        return [r.left, r.top, r.right, r.bottom]
    return None


class DiffBase:
    """Downsampled uint8 reference for fast screen-state diffs."""
    STEP = 3
    # Test-app band colors in BGRA raw order (12 bands + yellow stripes + white text).
    PALETTE = np.array(
        [(200 - (i * 140 // 12), 60 + (i * 120 // 12), 20 + (i * 180 // 12)) for i in range(12)]
        + [(40, 220, 250), (255, 255, 255)],
        dtype=np.int16,
    )

    def __init__(self, arr4):
        # Use BGR every 3rd pixel in x/y; uint8 max-min avoids int16 casts.
        self.sub = np.ascontiguousarray(arr4[::self.STEP, ::self.STEP, :3])

    def diff(self, sub4, threshold=14):
        cur = np.ascontiguousarray(sub4)
        hi = np.maximum(cur, self.sub)
        lo = np.minimum(cur, self.sub)
        d = hi - lo
        m = d.max(axis=2) > threshold
        cnt = int(np.count_nonzero(m))
        if cnt == 0:
            return 0, None
        cols = np.flatnonzero(m.any(axis=0))
        rows = np.flatnonzero(m.any(axis=1))
        s = self.STEP
        return cnt, [int(cols[0]) * s, int(rows[0]) * s, int(cols[-1]) * s + 1, int(rows[-1]) * s + 1]


_PALETTE_LUT = None


def palette_fraction(sub_rgb):
    """Fraction of downsampled pixels matching the test-app's distinctive band palette.

    Uses a precomputed 4-bit-per-channel LUT so per-sample cost stays low; stable against
    animated desktop wallpapers (which invalidated static pixel baselines on this host).
    """
    global _PALETTE_LUT
    if _PALETTE_LUT is None:
        vals = np.arange(16, dtype=np.int16) * 16 + 8
        bb, gg, rr = np.meshgrid(vals, vals, vals, indexing="ij")
        colors = np.stack([bb, gg, rr], axis=-1).reshape(-1, 3)
        d = np.abs(colors[:, None, :] - DiffBase.PALETTE[None, :, :]).max(axis=2)
        _PALETTE_LUT = (d.min(axis=1) <= 18).reshape(16, 16, 16)
    cur = np.ascontiguousarray(sub_rgb)
    idx = (
        (cur[:, :, 0].astype(np.int32) >> 4) * 256
        + (cur[:, :, 1].astype(np.int32) >> 4) * 16
        + (cur[:, :, 2].astype(np.int32) >> 4)
    )
    return float(_PALETTE_LUT.reshape(-1)[idx].mean())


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
    ap.add_argument("--warmup", type=int, default=1)
    ap.add_argument("--settle-ms", type=int, default=450)
    ap.add_argument("--min-start-delay-ms", type=float, default=42.0)
    args = ap.parse_args()

    os.makedirs(os.path.join(args.out, "frames"), exist_ok=True)
    bin_dir = args.bin_dir or os.path.join(args.root, "target", "release")
    daemon_exe = os.path.join(bin_dir, "lumendockd.exe")
    app_exe = os.path.join(bin_dir, "lumen-test-app.exe")
    dll = os.path.join(bin_dir, "lumen_hook.dll")

    trace_path = os.path.join(args.out, "trace.log")
    if os.path.exists(trace_path):
        os.remove(trace_path)
    env = os.environ.copy()
    env["LUMEN_TRACE_FILE"] = trace_path
    app = subprocess.Popen([app_exe, "Lumen Screen Probe"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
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

    daemon_cmd = [daemon_exe, "daemon", "--duration-ms", str(args.duration_ms), "--tiles", str(args.tiles),
                  "--inject-pid", str(pid), "--hook-dll", dll]
    daemon = subprocess.Popen(daemon_cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1, env=env)
    lines = []

    def rd():
        with open(os.path.join(args.out, "daemon.log"), "w", encoding="utf-8", buffering=1) as f:
            for l in iter(daemon.stdout.readline, ""):
                f.write(l)
                lines.append(l.rstrip())

    t = threading.Thread(target=rd, daemon=True)
    t.start()
    t0 = time.time()
    while time.time() - t0 < 5 and not any("DAEMON_READY" in l for l in lines):
        time.sleep(0.05)
    time.sleep(0.9)
    user32.SetCursorPos(400, 300)
    time.sleep(0.15)

    for _ in range(args.warmup):
        user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
        time.sleep(args.duration_ms / 1000.0 + 0.35)
        user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
        time.sleep(args.duration_ms / 1000.0 + 0.35)

    win_rect = rect_of(hwnd)
    tb = user32.FindWindowW("Shell_TrayWnd", None)
    tb_rect = rect_of(tb) if tb else None
    sw = user32.GetSystemMetrics(0)
    sh = user32.GetSystemMetrics(1)
    # The warp canvas stays around the window and its taskbar target column (which is
    # inside the window x-range for the test window); do not include the whole taskbar
    # width (clock/start button repaint noise and slower BitBlt).
    x0 = max(0, win_rect[0] - 96)
    x1 = min(sw, win_rect[2] + 112)
    y0 = max(0, win_rect[1] - 20)
    y1 = min(sh, max(win_rect[3], (tb_rect[3] if tb_rect else win_rect[3])) + 8)
    grab = ScreenGrabber(x0, y0, x1 - x0, y1 - y0)
    print("ROI:", x0, y0, x1 - x0, y1 - y0, "win:", win_rect, "taskbar:", tb_rect)

    def save_png(arr4, name):
        # PNG encoding takes ~100ms at this size: never block the capture loop.
        save_png.q.put((arr4[:, :, :3][:, :, ::-1].copy(), name))

    import queue as _q
    save_png.q = _q.Queue()
    def png_worker():
        while True:
            item = save_png.q.get()
            if item is None:
                break
            rgb, name = item
            Image.fromarray(rgb).save(os.path.join(args.out, "frames", name))
    png_thread = threading.Thread(target=png_worker, daemon=True)
    png_thread.start()

    # Baseline reference frames.
    time.sleep(args.settle_ms / 1000.0)
    base_vis_arr = grab.grab()
    save_png(base_vis_arr, "ref_visible.png")
    user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
    time.sleep(args.duration_ms / 1000.0 + 0.4)
    base_min_arr = grab.grab()
    save_png(base_min_arr, "ref_minimized.png")
    user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
    time.sleep(args.duration_ms / 1000.0 + 0.4)
    base_vis2_arr = grab.grab()
    save_png(base_vis2_arr, "ref_visible2.png")

    base_vis = DiffBase(base_vis_arr)
    base_min = DiffBase(base_min_arr)
    bg_sig = palette_fraction(base_min.sub)
    vis_sig = palette_fraction(base_vis.sub)
    sig_denom = max(1.0e-4, vis_sig - bg_sig)

    def record_phase(trigger, total_ms, prefix, milestones_ms, initial_delay_ms=0.0):
        samples = []
        saved = []
        milestone_idx = 0
        last_saved_state = None
        last_saved_t = -1e9
        last_saved_ms = -1e9
        t_trigger = qpc()
        user32.PostMessageW(hwnd, trigger, 0, 0)
        if initial_delay_ms > 0.0:
            # Let Hook PrintWindow + first-frame DwmFlush finish before starting heavy screen
            # BitBlt sampling; otherwise this probe itself steals DWM/GDI time and triggers a
            # legitimate capture-budget fallback. Early blank gaps are covered by blank_probe
            # (which samples from t=0); sample t_ms still stays relative to the trigger.
            time.sleep(initial_delay_ms / 1000.0)
        start = t_trigger
        deadline = start + int(total_ms * QPC_FREQ / 1000.0)
        while True:
            t_before = qpc()
            now = t_before
            if now >= deadline:
                break
            cur = grab.grab()
            t_after = qpc()
            t_ms = round((t_after - start) * 1000.0 / QPC_FREQ, 2)
            sub = cur[::DiffBase.STEP, ::DiffBase.STEP, :3]
            cnt_min, bbox_min = base_min.diff(sub)
            cnt_vis, bbox_vis = base_vis.diff(sub)
            # Subsampled pixel counts (1 subpixel = STEP^2 full pixels).
            cell = DiffBase.STEP * DiffBase.STEP
            full_min = cnt_min * cell
            full_vis = cnt_vis * cell
            win_px = (win_rect[2] - win_rect[0]) * (win_rect[3] - win_rect[1])
            sig = palette_fraction(sub)
            rel_sig = (sig - bg_sig) / sig_denom
            if rel_sig <= 0.08:
                state = "minimized"
            elif rel_sig >= 0.88:
                state = "window"
            elif rel_sig >= 0.45:
                state = "ghost"
            else:
                state = "ghost_small"
            sample = {
                "t_ms": t_ms,
                "state": state,
                "sig_frac": round(sig, 4),
                "rel_sig": round(rel_sig, 4),
                "changed_vs_min": full_min,
                "changed_vs_vis": full_vis,
                "bbox_vs_min": bbox_min,
                "bbox_vs_vis": bbox_vis,
                "bitblt_ms": round((t_after - t_before) * 1000.0 / QPC_FREQ, 2),
            }
            samples.append(sample)
            want = False
            if not saved:
                want = True
            elif state != last_saved_state and t_ms - last_saved_t > 20.0:
                want = True
            elif milestone_idx < len(milestones_ms) and t_ms >= milestones_ms[milestone_idx]:
                want = True
                while milestone_idx < len(milestones_ms) and t_ms >= milestones_ms[milestone_idx]:
                    milestone_idx += 1
            if want and t_ms - last_saved_ms > 18.0 and len(saved) < 12:
                name = f"{prefix}_{len(saved):02d}_{state}_{int(round(t_ms)):04d}ms.png"
                save_png(cur, name)
                saved.append({"t_ms": t_ms, "name": name, "state": state,
                              "changed_vs_min": full_min, "changed_vs_vis": full_vis,
                              "bbox_vs_min": bbox_min})
                last_saved_state = state
                last_saved_t = t_ms
                last_saved_ms = t_ms
        return {"samples": samples, "saved_frames": saved}

    def analyze_min(phase, duration_ms):
        win_px = (win_rect[2] - win_rect[0]) * (win_rect[3] - win_rect[1])
        samples = phase["samples"]
        # Visible window initially: far from minimized baseline.
        # Blank = screen matches minimized baseline (empty desktop) in the early part of
        # the animation before the ghost is on screen, while far from the visible reference.
        blank = []
        for s in samples:
            if s["t_ms"] > min(duration_ms * 0.75, 220.0):
                break
            if s.get("rel_sig", 1.0) <= 0.05:
                blank.append(s)
        # First time the screen departs from the visible-window baseline (real window hides
        # or ghost starts moving).
        first_depart = next((s for s in samples if s.get("rel_sig", 1.0) < 0.88), None)
        # First time the screen departs from minimized baseline after the window became
        # invisible (ghost appears after a blank interval).
        first_ghost = None
        if blank:
            for s in samples:
                if s["t_ms"] > blank[0]["t_ms"] and s.get("rel_sig", 0.0) > 0.08:
                    first_ghost = s
                    break
        # Last time screen matches minimized baseline (for diagnostics).
        return {
            "sample_count": len(samples),
            "sample_dt_mean_ms": round(sum(b["t_ms"] - a["t_ms"] for a, b in zip(samples, samples[1:])) / max(1, len(samples) - 1), 2),
            "sample_dt_max_ms": round(max((b["t_ms"] - a["t_ms"] for a, b in zip(samples, samples[1:])), default=0.0), 2),
            "blank_samples": len(blank),
            "blank_first_ms": blank[0]["t_ms"] if blank else None,
            "blank_last_ms": blank[-1]["t_ms"] if blank else None,
            "blank_span_ms": round(blank[-1]["t_ms"] - blank[0]["t_ms"], 2) if len(blank) > 1 else 0.0,
            "first_depart_from_window_ms": first_depart["t_ms"] if first_depart else None,
            "first_ghost_after_blank_ms": first_ghost["t_ms"] if first_ghost else None,
            "ghost_gap_ms": round(first_ghost["t_ms"] - first_depart["t_ms"], 2) if (blank and first_depart and first_ghost) else 0.0,
        }

    def analyze_rest(phase):
        win_px = (win_rect[2] - win_rect[0]) * (win_rect[3] - win_rect[1])
        samples = phase["samples"]
        first_motion = next((s for s in samples if s.get("rel_sig", 0.0) > 0.08), None)
        # Settled: back to visible baseline (within tolerance) after first motion.
        settled = None
        seen = False
        for s in samples:
            if s.get("rel_sig", 0.0) > 0.08:
                seen = True
            if seen and s.get("rel_sig", 0.0) >= 0.88:
                settled = s
                break
        return {
            "sample_count": len(samples),
            "sample_dt_mean_ms": round(sum(b["t_ms"] - a["t_ms"] for a, b in zip(samples, samples[1:])) / max(1, len(samples) - 1), 2),
            "sample_dt_max_ms": round(max((b["t_ms"] - a["t_ms"] for a, b in zip(samples, samples[1:])), default=0.0), 2),
            "first_motion_ms": first_motion["t_ms"] if first_motion else None,
            "settled_ms": settled["t_ms"] if settled else None,
        }

    dur = args.duration_ms
    milestones = [dur * f for f in (0.25, 0.5, 0.75, 0.95)]
    min_phase = record_phase(WM_APP_MINIMIZE, dur + 180.0, "min", milestones, args.min_start_delay_ms)
    time.sleep(0.40)
    rest_phase = record_phase(WM_APP_RESTORE, dur + 180.0, "rest", milestones)
    time.sleep(0.35)

    min_summary = analyze_min(min_phase, dur)
    rest_summary = analyze_rest(rest_phase)
    result = {
        "meta": {
            "duration_ms": dur, "tiles": args.tiles, "win_rect": win_rect, "taskbar_rect": tb_rect,
            "roi": [x0, y0, x1 - x0, y1 - y0], "qpc_freq": QPC_FREQ,
            "min_start_delay_ms": args.min_start_delay_ms,
            "palette_bg_fraction": round(bg_sig, 4),
            "palette_vis_fraction": round(vis_sig, 4),
        },
        "minimize": {"summary": min_summary, "samples": min_phase["samples"], "saved_frames": min_phase["saved_frames"]},
        "restore": {"summary": rest_summary, "samples": rest_phase["samples"], "saved_frames": rest_phase["saved_frames"]},
    }
    with open(os.path.join(args.out, "screen_probe.json"), "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)

    # Cleanup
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
    grab.close()
    save_png.q.put(None)
    png_thread.join(timeout=5)

    print("MIN_SUMMARY", json.dumps(min_summary))
    print("REST_SUMMARY", json.dumps(rest_summary))
    print("SAVED_MIN", [s["name"] for s in min_phase["saved_frames"]])
    print("SAVED_REST", [s["name"] for s in rest_phase["saved_frames"]])


if __name__ == "__main__":
    main()
