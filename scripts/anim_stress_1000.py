#!/usr/bin/env python3
"""1000-cycle Minimize/Restore lifecycle stress for Lumen Dock.

Each cycle waits for the daemon to finish the minimize animation (`ANIM` line observed),
checks the window state and DWM cloak, then waits for the restore animation and checks the
restored state. Samples daemon handles / threads / memory and visible Ghost window count
periodically. Writes stress_1000.json. Uses a shorter animation duration to make 2000
sequential animations practical; every animation still runs the full Hook -> shared memory
-> daemon -> render -> DWM handoff -> teardown pipeline.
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

import psutil

user32 = ctypes.WinDLL("user32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)
user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
try:
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p((-4) & 0xFFFFFFFFFFFFFFFF))
except Exception:
    pass
WM_CLOSE = 0x0010
WM_APP_MINIMIZE = 0x8001
WM_APP_RESTORE = 0x8002
DWMWA_CLOAKED = 14
user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.IsIconic.argtypes = [wintypes.HWND]
user32.IsIconic.restype = wintypes.BOOL
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.IsWindowVisible.restype = wintypes.BOOL
user32.IsWindow.argtypes = [wintypes.HWND]
user32.IsWindow.restype = wintypes.BOOL
user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.FindWindowW.restype = wintypes.HWND
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
EnumProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user32.EnumWindows.argtypes = [EnumProc, wintypes.LPARAM]
dwmapi.DwmGetWindowAttribute.argtypes = [wintypes.HWND, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]
dwmapi.DwmGetWindowAttribute.restype = ctypes.c_long


def is_cloaked(hwnd):
    v = wintypes.DWORD(0)
    hr = dwmapi.DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, ctypes.byref(v), ctypes.sizeof(v))
    return v.value if hr == 0 else None


def visible_windows_of_pid(pid):
    out = []

    def cb(hwnd, lparam):
        p = wintypes.DWORD(0)
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
        if p.value == pid and user32.IsWindowVisible(hwnd):
            out.append(int(hwnd))
        return True

    user32.EnumWindows(EnumProc(cb), 0)
    return out


def sample(proc):
    p = psutil.Process(proc.pid)
    mi = p.memory_info()
    return {
        "handles": p.num_handles() if hasattr(p, "num_handles") else None,
        "threads": p.num_threads(),
        "private_mb": round(getattr(mi, "private", 0) / 1048576.0, 2),
        "rss_mb": round(mi.rss / 1048576.0, 2),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--bin-dir", default=r"G:\Github-Warehouse\Lumen Dock\target\release")
    ap.add_argument("--out", required=True)
    ap.add_argument("--cycles", type=int, default=1000)
    ap.add_argument("--duration-ms", type=float, default=50.0)
    ap.add_argument("--tiles", type=int, default=24)
    ap.add_argument("--cursor", default="536,1040", help="cursor position; over taskbar uses the cursor fast path so cache TTL refresh does not skip animations during lifecycle stress")
    args = ap.parse_args()
    os.makedirs(args.out, exist_ok=True)
    app_exe = os.path.join(args.bin_dir, "lumen-test-app.exe")
    daemon_exe = os.path.join(args.bin_dir, "lumendockd.exe")
    dll = os.path.join(args.bin_dir, "lumen_hook.dll")

    app = subprocess.Popen([app_exe, "Lumen 1000 Stress"], stdout=subprocess.PIPE, stderr=subprocess.STDOUT,
                           text=True, bufsize=1)
    ready = app.stdout.readline().strip()
    hwnd = pid = None
    for tok in ready.split():
        if tok.startswith("hwnd="):
            hwnd = int(tok.split("=")[1], 16)
        if tok.startswith("pid="):
            pid = int(tok.split("=")[1])
    if not hwnd or not pid:
        print("app ready parse failed:", ready)
        app.kill()
        sys.exit(2)
    print("APP:", ready)

    daemon = subprocess.Popen([daemon_exe, "daemon", "--duration-ms", str(args.duration_ms), "--tiles", str(args.tiles),
                               "--inject-pid", str(pid), "--hook-dll", dll],
                              stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1)
    lines = []
    lock = threading.Lock()
    count = {"anim": 0, "skip": 0, "ready": False}

    def drain():
        with open(os.path.join(args.out, "daemon_tail.log"), "w", encoding="utf-8") as tail:
            for l in iter(daemon.stdout.readline, ""):
                s = l.rstrip("\n")
                if s.startswith("ANIM "):
                    with lock:
                        count["anim"] += 1
                elif s.startswith("SKIP "):
                    with lock:
                        count["skip"] += 1
                if "DAEMON_READY" in s:
                    count["ready"] = True
                if len(lines) < 40:
                    lines.append(s)
                # Keep a small rolling tail file of recent lines.
                if count["anim"] % 100 == 0 and s.startswith("ANIM "):
                    tail.write(s + "\n")
                    tail.flush()

    th = threading.Thread(target=drain, daemon=True)
    th.start()
    t0 = time.time()
    while time.time() - t0 < 5 and not count["ready"]:
        time.sleep(0.03)
    user32.SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
    user32.SetCursorPos.restype = wintypes.BOOL
    time.sleep(0.9)
    cursor_xy = (536, 1040)
    try:
        cursor_xy = tuple(int(v) for v in args.cursor.split(","))
    except Exception:
        pass
    user32.SetCursorPos(*cursor_xy)
    time.sleep(0.1)

    def get_anim_and_wait(target_count, timeout=2.0):
        t = time.time()
        while time.time() - t < timeout:
            with lock:
                if count["anim"] >= target_count:
                    return True
            time.sleep(0.002)
        return False

    # Warm target cache and verify one normal cycle.
    c0 = count["anim"]
    user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
    if not get_anim_and_wait(c0 + 1, 3.0):
        print("warmup minimize did not animate")
    time.sleep(0.05)
    c1 = count["anim"]
    user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
    if not get_anim_and_wait(c1 + 1, 3.0):
        print("warmup restore did not animate")
    time.sleep(0.1)

    stats = [{"cycle": 0, **sample(daemon)}]
    errors = []
    cycles_done = 0
    t_start = time.time()
    for i in range(args.cycles):
        # Re-assert the cursor position each cycle: other desktop activity (or the user
        # moving the mouse) must not turn this lifecycle stress into a UIA cache-TTL test.
        user32.SetCursorPos(cursor_xy[0], cursor_xy[1])
        c_before = count["anim"]
        ok_post = user32.PostMessageW(hwnd, WM_APP_MINIMIZE, 0, 0)
        if not ok_post or not get_anim_and_wait(c_before + 1, 2.5):
            errors.append(f"cycle {i} minimize anim timeout")
            break
        st_min = {
            "iconic": bool(user32.IsIconic(hwnd)),
            "visible": bool(user32.IsWindowVisible(hwnd)),
            "cloak": is_cloaked(hwnd),
            "alive": bool(user32.IsWindow(hwnd)),
        }
        if not (st_min["alive"] and st_min["iconic"] and st_min["cloak"] == 0):
            errors.append(f"cycle {i} minimize state {st_min}")
            break
        c_before = count["anim"]
        ok_post = user32.PostMessageW(hwnd, WM_APP_RESTORE, 0, 0)
        if not ok_post or not get_anim_and_wait(c_before + 1, 2.5):
            errors.append(f"cycle {i} restore anim timeout")
            break
        st_rest = {
            "iconic": bool(user32.IsIconic(hwnd)),
            "visible": bool(user32.IsWindowVisible(hwnd)),
            "cloak": is_cloaked(hwnd),
            "alive": bool(user32.IsWindow(hwnd)),
        }
        if not (st_rest["alive"] and not st_rest["iconic"] and st_rest["visible"] and st_rest["cloak"] == 0):
            errors.append(f"cycle {i} restore state {st_rest}")
            break
        cycles_done = i + 1
        if cycles_done % 100 == 0:
            ghosts = visible_windows_of_pid(daemon.pid)
            s = {"cycle": cycles_done, **sample(daemon), "ghosts": len(ghosts),
                 "anim_total": count["anim"], "elapsed_s": round(time.time() - t_start, 1)}
            stats.append(s)
            print("PROGRESS", json.dumps(s), flush=True)
            if ghosts:
                errors.append(f"cycle {cycles_done} ghosts visible {ghosts}")
                break
        if app.poll() is not None or daemon.poll() is not None:
            errors.append(f"process died at cycle {i}")
            break

    time.sleep(0.15)
    final_ghosts = len(visible_windows_of_pid(daemon.pid))
    result = {
        "cycles_requested": args.cycles,
        "cycles_completed": cycles_done,
        "duration_ms": args.duration_ms,
        "tiles": args.tiles,
        "elapsed_s": round(time.time() - t_start, 1),
        "anim_total": count["anim"],
        "skip_total": count["skip"],
        "errors": errors,
        "stats": stats,
        "final_state": {
            "iconic": bool(user32.IsIconic(hwnd)),
            "visible": bool(user32.IsWindowVisible(hwnd)),
            "cloak": is_cloaked(hwnd),
            "alive": bool(user32.IsWindow(hwnd)),
        },
        "final_ghosts": final_ghosts,
        "app_alive": app.poll() is None,
        "daemon_alive": daemon.poll() is None,
        "ok": len(errors) == 0 and cycles_done == args.cycles and final_ghosts == 0
        and app.poll() is None and daemon.poll() is None,
    }
    # cleanup
    user32.PostMessageW(hwnd, WM_CLOSE, 0, 0)
    time.sleep(0.2)
    if app.poll() is None:
        app.terminate()
    dw = user32.FindWindowW("LumenDockDaemonWnd", "LumenDockDaemon")
    if dw:
        user32.PostMessageW(dw, WM_CLOSE, 0, 0)
    time.sleep(0.4)
    if daemon.poll() is None:
        daemon.terminate()
    try:
        daemon.wait(timeout=2)
    except Exception:
        daemon.kill()
    try:
        app.wait(timeout=2)
    except Exception:
        app.kill()
    with open(os.path.join(args.out, "stress_1000.json"), "w", encoding="utf-8") as f:
        json.dump(result, f, ensure_ascii=False, indent=2)
    print("SUMMARY", json.dumps({k: v for k, v in result.items() if k not in ("stats", "errors")}))
    if result["errors"]:
        print("ERRORS", result["errors"][:5])
    sys.exit(0 if result["ok"] else 1)


if __name__ == "__main__":
    main()
