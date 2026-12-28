#!/usr/bin/env python3
"""Capture real-screen keyframes at approximate 0/25/50/75/100% progress of a Lumen Dock
minimize and restore animation, and annotate with the nearest trace frame progress (QPC).

Usage:
  python scripts/anim_keyframes.py --bin-dir target/release --out target/p2_animation_final_evidence/runs/keyframes_opt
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
from PIL import Image, ImageDraw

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
        return np.frombuffer(raw, dtype=np.uint8).reshape(self.h, self.w, 4).copy()

    def close(self):
        gdi32.SelectObject(self.mdc, self.old)
        gdi32.DeleteObject(self.hbm)
        gdi32.DeleteDC(self.mdc)
        user32.ReleaseDC(None, self.sdc)


def parse_frames(trace_path):
    frames = []
    if not os.path.exists(trace_path):
        return frames
    with open(trace_path, encoding="utf-8", errors="replace") as f:
        for line in f:
            if not line.startswith("RFRAME "):
                continue
            kv = dict(t.split("=", 1) for t in line.strip().split()[1:] if "=" in t)
            if kv.get("presented") == "true":
                frames.append({
                    "seq": int(kv.get("seq", 0)),
                    "dir": kv.get("dir"),
                    "idx": int(kv.get("idx", 0)),
                    "raw": float(kv.get("raw", 0)),
                    "p": float(kv.get("p", 0)),
                    "display_target": int(kv.get("display_target", 0)),
                })
    return frames


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=r"G:\Github-Warehouse\Lumen Dock\target\release")
    ap.add_argument("--out", required=True)
    ap.add_argument("--duration-ms", type=float, default=350.0)
    ap.add_argument("--tiles", type=int, default=24)
    args = ap.parse_args()
    os.makedirs(os.path.join(args.out, "frames"), exist_ok=True)
    app_exe = os.path.join(args.bin_dir, "lumen-test-app.exe")
    daemon_exe = os.path.join(args.bin_dir, "lumendockd.exe")
    dll = os.path.join(args.bin_dir, "lumen_hook.dll")
    trace_path = os.path.join(args.out, "trace.log")
    if os.path.exists(trace_path):
        os.remove(trace_path)
    env = os.environ.copy()
    env["LUMEN_TRACE_FILE"] = trace_path
    app = subprocess.Popen([app_exe, "Lumen Keyframes"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           text=True, bufsize=1, env=env)
    ready = app.stdout.readline().strip()
    print("APP:", ready)
    hwnd = pid = None
    for tok in ready.split():
        if tok.startswith("hwnd="):
            hwnd = int(tok.split("=")[1], 16)
        if tok.startswith("pid="):
            pid = int(tok.split("=")[1])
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
    time.sleep(0.1)
    for _ in range(2):
        user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
        time.sleep(args.duration_ms / 1000.0 + 0.35)
        user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
        time.sleep(args.duration_ms / 1000.0 + 0.35)
    r = wintypes.RECT()
    user32.GetWindowRect(hwnd, ctypes.byref(r))
    win = [r.left, r.top, r.right, r.bottom]
    x0, y0 = max(0, win[0] - 60), max(0, win[1] - 40)
    x1, y1 = min(1920, win[2] + 60), min(1080, win[3] + 110)
    grab = Grabber(x0, y0, x1 - x0, y1 - y0)

    def save_key(arr, name):
        rgb = arr[:, :, :3][:, :, ::-1]
        Image.fromarray(rgb).save(os.path.join(args.out, "frames", name))

    records = []
    # Target 0/25/50/75/100% presentation moments; start BitBlt early enough to compensate
    # the ~25-30ms GDI screen readback. The minimize first grab starts ~40ms after the trigger
    # (after the 34ms Hook DWM-confirmation gate window) so the probe's synchronous screen
    # readback does not stall DwmFlush and force a legitimate native fallback.
    for direction, trigger, v0_guess in (("minimize", WM_APP_MINIMIZE, 55.0), ("restore", WM_APP_RESTORE, 23.0)):
        mids_ms = [v0_guess + f * 347.0 for f in (0.0, 0.25, 0.50, 0.75, 1.0)]
        starts_ms = [max(1.0, m - 15.0) for m in mids_ms]
        t_trig = qpc()
        user32.PostMessageW(hwnd, trigger, 0, 0)
        for k, d in enumerate(starts_ms):
            target_tick = t_trig + int(d * QPC_FREQ / 1000.0)
            while qpc() < target_tick:
                time.sleep(0.001)
            t_before = qpc()
            arr = grab.grab()
            t_after = qpc()
            t_mid = (t_before + t_after) // 2
            name = f"{direction}_{k}_at_{int(round(mids_ms[k]))}ms.png"
            save_key(arr, name)
            records.append({"direction": direction, "slot": k, "target_mid_ms": round(mids_ms[k], 1),
                            "delay_ms": d, "qpc": t_mid,
                            "grab_start_ms": round((t_before - t_trig) * 1000.0 / QPC_FREQ, 2),
                            "grab_mid_ms": round((t_mid - t_trig) * 1000.0 / QPC_FREQ, 2),
                            "grab_end_ms": round((t_after - t_trig) * 1000.0 / QPC_FREQ, 2),
                            "name": name})
        time.sleep(0.45)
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
    time.sleep(0.2)
    frames = parse_frames(trace_path)
    # Annotate each screenshot with nearest traced displayed frame of the same direction
    # (only consider frames after the first displayed frame of the last matching animation).
    for rec in records:
        cands = [f for f in frames if f["dir"] == rec["direction"]]
        if cands:
            best = min(cands, key=lambda f: abs(f["display_target"] - rec["qpc"]))
            rec["nearest_frame_idx"] = best["idx"]
            rec["nearest_raw"] = best["raw"]
            rec["nearest_p"] = round(best["p"], 4)
            rec["delta_to_display_ms"] = round((rec["qpc"] - best["display_target"]) * 1000.0 / QPC_FREQ, 2)
    # Build a montage with labels.
    imgs = []
    for rec in records:
        pth = os.path.join(args.out, "frames", rec["name"])
        im = Image.open(pth).convert("RGB")
        # crop to window + taskbar area (approx) to keep montage readable
        im = im.resize((im.width // 3, im.height // 3))
        lab = f"{rec['direction']} t={rec['grab_mid_ms']}ms"
        if "nearest_frame_idx" in rec:
            lab += f" frame={rec['nearest_frame_idx']} raw={rec['nearest_raw']:.2f}"
        canvas = Image.new("RGB", (im.width, im.height + 22), (20, 20, 20))
        canvas.paste(im, (0, 22))
        ImageDraw.Draw(canvas).text((4, 4), lab, fill=(255, 255, 255))
        imgs.append(canvas)
    if imgs:
        cols = 5
        rows = (len(imgs) + cols - 1) // cols
        cw = max(i.width for i in imgs)
        ch = max(i.height for i in imgs)
        mont = Image.new("RGB", (cols * cw, rows * ch), (0, 0, 0))
        for idx, im in enumerate(imgs):
            mont.paste(im, ((idx % cols) * cw, (idx // cols) * ch))
        mont.save(os.path.join(args.out, "keyframes_montage.png"))
    with open(os.path.join(args.out, "keyframes.json"), "w", encoding="utf-8") as f:
        json.dump(records, f, ensure_ascii=False, indent=2)
    print(json.dumps(records, ensure_ascii=False, indent=1))


if __name__ == "__main__":
    main()
