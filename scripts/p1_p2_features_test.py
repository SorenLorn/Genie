#!/usr/bin/env python3
"""P1/P2 lightweight feature regression: duration, direction switches, exclusion list, dynamic scenes.

Uses isolated LOCALAPPDATA per scenario and the same WM_COMMAND command ids as the tray menu.
"""
import argparse
import ctypes
import json
import os
import sys
import time
from ctypes import wintypes

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import anim_cross_process_test as B

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
try:
    user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
except Exception:
    pass
user32.GetSystemMetrics.argtypes = [ctypes.c_int]
user32.GetSystemMetrics.restype = ctypes.c_int
user32.GetForegroundWindow.restype = wintypes.HWND
user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
user32.GetWindowRect.restype = wintypes.BOOL
user32.SetWindowPos.argtypes = [wintypes.HWND, wintypes.HWND, ctypes.c_int, ctypes.c_int, ctypes.c_int, ctypes.c_int, wintypes.UINT]
user32.SetWindowPos.restype = wintypes.BOOL
user32.SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
user32.SetCursorPos.restype = wintypes.BOOL
user32.mouse_event.argtypes = [wintypes.DWORD, wintypes.DWORD, wintypes.DWORD, wintypes.DWORD, ctypes.c_void_p]
user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
user32.ShowWindow.restype = wintypes.BOOL
user32.IsZoomed.argtypes = [wintypes.HWND]
user32.IsZoomed.restype = wintypes.BOOL
user32.SetForegroundWindow.argtypes = [wintypes.HWND]
user32.SetForegroundWindow.restype = wintypes.BOOL
user32.BringWindowToTop.argtypes = [wintypes.HWND]
user32.BringWindowToTop.restype = wintypes.BOOL
user32.AttachThreadInput.argtypes = [wintypes.DWORD, wintypes.DWORD, wintypes.BOOL]
user32.AttachThreadInput.restype = wintypes.BOOL
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowThreadProcessId.restype = wintypes.DWORD
kernel32.GetCurrentThreadId.restype = wintypes.DWORD

WM_COMMAND = 0x0111
TRAY_CMD_TOGGLE_MINIMIZE = 5
TRAY_CMD_TOGGLE_RESTORE = 6
TRAY_CMD_TOGGLE_EXCLUDE_CURRENT = 7
TRAY_CMD_CLEAR_EXCLUDE = 8
TRAY_CMD_DURATION_BASE = 20
TRAY_CMD_SCENE_BASE = 30
SW_SHOW = 5
SW_MAXIMIZE = 3
SW_RESTORE = 9
SWP_NOZORDER = 0x0004
SWP_NOACTIVATE = 0x0010


def _setup_rig(root, bin_dir, out, name):
    rig = B.Rig(root, bin_dir, out, name)
    rig.env["LOCALAPPDATA"] = os.path.join(rig.out, "localappdata")
    return rig


def _suffix(rig):
    return rig.env["LUMEN_TEST_DAEMON_SUFFIX"]


def _config_path(rig):
    return os.path.join(rig.out, "localappdata", "Lumen Dock", f"config-{_suffix(rig)}.ini")


def _config_text(rig):
    try:
        with open(_config_path(rig), encoding="utf-8") as f:
            return f.read()
    except Exception:
        return ""


def _wait_config(rig, key, value, timeout=2.0):
    def ok():
        return f"{key}={value}" in [ln.strip() for ln in _config_text(rig).splitlines()]

    return B.wait_until(ok, timeout)


def _wait_log(rig, text, timeout=2.0):
    return B.wait_until(lambda: any(text in ln for ln in rig.daemon.log.snapshot()), timeout)


def _cmd(rig, cmd):
    return B.post_msg(rig.daemon.hwnd, WM_COMMAND, cmd, 0)


def _trace_offset(rig):
    try:
        if rig.trace_path and os.path.exists(rig.trace_path):
            with open(rig.trace_path, encoding="utf-8", errors="replace") as f:
                return len(f.readlines())
    except Exception:
        pass
    return 0


def _wait_hook_trace(rig, pred, since=0, timeout=1.5):
    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            if rig.trace_path and os.path.exists(rig.trace_path):
                with open(rig.trace_path, encoding="utf-8", errors="replace") as f:
                    lines = f.read().splitlines()[since:]
                for raw in lines:
                    if raw.startswith("HOOKTRACE "):
                        h = B.parse_kv(raw)
                        if pred(h):
                            last = h
                if last is not None:
                    return last
        except Exception:
            pass
        time.sleep(0.03)
    return last


def _restore_clean(rig, a, timeout=2.0):
    B.post_msg(a.hwnd, B.WM_APP_RESTORE)
    ok = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), timeout, step=0.01)
    B.wait_until(lambda: B.ghost_count(rig.daemon.pid) == 0, 1.2)
    time.sleep(0.25)
    return ok and B.visible_restored(B.win_state(a.hwnd))


def _warm_animate(rig, a, attempts=16):
    h, st = B.minimize_to_animation(rig, a, attempts=attempts)
    ok = B.is_animate(h) and B.iconic_ok(st)
    restored = _restore_clean(rig, a)
    return ok, restored, h, st


def _bring_foreground(hwnd):
    try:
        user32.ShowWindow(hwnd, SW_SHOW)
        fg = user32.GetForegroundWindow()
        cur = kernel32.GetCurrentThreadId()
        fg_pid = wintypes.DWORD(0)
        fg_tid = user32.GetWindowThreadProcessId(fg, ctypes.byref(fg_pid)) if fg else 0
        tgt_pid = wintypes.DWORD(0)
        tgt_tid = user32.GetWindowThreadProcessId(hwnd, ctypes.byref(tgt_pid))
        if fg_tid and fg_tid != cur:
            user32.AttachThreadInput(cur, fg_tid, True)
        if tgt_tid and tgt_tid != cur:
            user32.AttachThreadInput(cur, tgt_tid, True)
        user32.BringWindowToTop(hwnd)
        user32.SetForegroundWindow(hwnd)
        if fg_tid:
            user32.AttachThreadInput(cur, fg_tid, False)
        if tgt_tid:
            user32.AttachThreadInput(cur, tgt_tid, False)
        if user32.GetForegroundWindow() != hwnd:
            try:
                user32.SwitchToThisWindow(hwnd, True)
            except Exception:
                pass
        try:
            rc = wintypes.RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rc))
            cx = (rc.left + rc.right) // 2
            cy = (rc.top + rc.bottom) // 2
            user32.SetCursorPos(cx, cy)
            time.sleep(0.03)
            user32.mouse_event(0x0002, 0, 0, 0, None)
            user32.mouse_event(0x0004, 0, 0, 0, None)
            time.sleep(0.08)
        except Exception:
            pass
        time.sleep(0.08)
        return user32.GetForegroundWindow() == hwnd
    except Exception:
        return False


def _native_cycle(rig, a, expected_reason):
    off = _trace_offset(rig)
    anim_before = len(rig.anims("minimize"))
    B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
    iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
    h_min = _wait_hook_trace(
        rig,
        lambda x: x.get("dir") == "minimize"
        and B.to_i(x.get("hwnd"), 0) == a.hwnd
        and x.get("reason") == expected_reason,
        since=off,
    )
    time.sleep(0.25)
    ghost_min = B.ghost_count(rig.daemon.pid)
    anim_delta = len(rig.anims("minimize")) - anim_before
    off_r = _trace_offset(rig)
    B.post_msg(a.hwnd, B.WM_APP_RESTORE)
    restored = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5, step=0.01)
    h_res = _wait_hook_trace(
        rig,
        lambda x: x.get("dir") == "restore"
        and B.to_i(x.get("hwnd"), 0) == a.hwnd
        and x.get("reason") == expected_reason,
        since=off_r,
    )
    time.sleep(0.25)
    ghost_res = B.ghost_count(rig.daemon.pid)
    return {
        "min_iconic": iconic,
        "min_hook": h_min,
        "min_ghost": ghost_min,
        "min_anim_delta": anim_delta,
        "restore_ok": restored,
        "restore_hook": h_res,
        "restore_ghost": ghost_res,
    }


def sc_duration_and_directions(root, bin_dir, out):
    sc = B.Scenario("duration_and_directions")
    rig = _setup_rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen P1 Duration")
        rig.start_daemon()
        warm_ok, restored, wh, _ = _warm_animate(rig, a)
        sc.check("warm_animate", warm_ok and restored, wh)

        # Duration 500 ms (index 3 in [200,300,350,500,700]).
        off = _trace_offset(rig)
        _cmd(rig, TRAY_CMD_DURATION_BASE + 3)
        sc.check("config_duration_500", _wait_config(rig, "duration_ms", "500"))
        sc.check("log_duration_500", _wait_log(rig, "DURATION_MS ms=500"))
        hd, std = B.minimize_to_animation(rig, a, attempts=16)
        sc.check("duration_500_animate", B.is_animate(hd) and B.iconic_ok(std), hd)
        rtr = None
        if rig.trace_path and os.path.exists(rig.trace_path):
            with open(rig.trace_path, encoding="utf-8", errors="replace") as f:
                for raw in f.read().splitlines()[off:]:
                    if raw.startswith("RTRACE ") and "dir=minimize" in raw:
                        rtr = B.parse_kv(raw)
        fp = B.to_i((rtr or {}).get("frames_planned"))
        sc.data["duration_rtr"] = {"frames_planned": fp}
        sc.check("duration_500_used", fp >= 30, fp)
        sc.check("duration_500_restore", _restore_clean(rig, a))

        # Minimize disabled -> native minimize with reason minimize_disabled.
        _cmd(rig, TRAY_CMD_TOGGLE_MINIMIZE)
        sc.check("config_min_off", _wait_config(rig, "minimize_enabled", "0"))
        sc.check("log_min_off", _wait_log(rig, "MINIMIZE_ENABLED enabled=0"))
        off = _trace_offset(rig)
        anim_before = len(rig.anims("minimize"))
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
        iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
        h_min = _wait_hook_trace(
            rig,
            lambda x: x.get("dir") == "minimize"
            and B.to_i(x.get("hwnd"), 0) == a.hwnd
            and x.get("reason") == "minimize_disabled",
            since=off,
        )
        time.sleep(0.25)
        sc.check("minimize_disabled_native", iconic and bool(h_min) and len(rig.anims("minimize")) == anim_before, h_min)
        sc.check("minimize_disabled_no_ghost", B.ghost_count(rig.daemon.pid) == 0)
        restored = _restore_clean(rig, a)
        sc.check("restore_while_min_disabled", restored)

        _cmd(rig, TRAY_CMD_TOGGLE_MINIMIZE)
        sc.check("config_min_on", _wait_config(rig, "minimize_enabled", "1"))
        warm_ok2, restored2, wh2, _ = _warm_animate(rig, a)
        sc.check("minimize_reenabled_animate", warm_ok2 and restored2, wh2)

        # Restore disabled -> native restore with reason restore_disabled.
        _cmd(rig, TRAY_CMD_TOGGLE_RESTORE)
        sc.check("config_restore_off", _wait_config(rig, "restore_enabled", "0"))
        sc.check("log_restore_off", _wait_log(rig, "RESTORE_ENABLED enabled=0"))
        hmin, stmin = B.minimize_to_animation(rig, a, attempts=16)
        sc.check("minimize_anim_before_restore_disable", B.is_animate(hmin) and B.iconic_ok(stmin), hmin)
        off = _trace_offset(rig)
        B.post_msg(a.hwnd, B.WM_APP_RESTORE)
        restored3 = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5, step=0.01)
        h_res = _wait_hook_trace(
            rig,
            lambda x: x.get("dir") == "restore"
            and B.to_i(x.get("hwnd"), 0) == a.hwnd
            and x.get("reason") == "restore_disabled",
            since=off,
        )
        time.sleep(0.3)
        sc.check("restore_disabled_native", restored3 and bool(h_res), h_res)
        sc.check("restore_disabled_no_ghost", B.ghost_count(rig.daemon.pid) == 0)
        _cmd(rig, TRAY_CMD_TOGGLE_RESTORE)
        sc.check("config_restore_on", _wait_config(rig, "restore_enabled", "1"))
        warm_ok3, restored4, wh3, _ = _warm_animate(rig, a)
        sc.check("restore_reenabled_animate", warm_ok3 and restored4, wh3)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_exclude_list(root, bin_dir, out):
    sc = B.Scenario("exclude_list")
    rig = _setup_rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen P1 Exclude", env_extra={"LUMEN_TEST_APP_DPI_AWARE": "1"})
        rig.start_daemon()
        warm_ok, restored, wh, _ = _warm_animate(rig, a)
        sc.check("warm_animate", warm_ok and restored, wh)

        fg_ok = _bring_foreground(a.hwnd)
        sc.data["foreground_ok"] = fg_ok
        time.sleep(0.2)
        _cmd(rig, TRAY_CMD_TOGGLE_EXCLUDE_CURRENT)
        sc.check(
            "config_exclude_current",
            B.wait_until(lambda: "exclude=lumen-test-app.exe" in _config_text(rig), 2.0),
            _config_text(rig),
        )
        sc.check("log_exclude_current", _wait_log(rig, "EXCLUDE exe=lumen-test-app.exe excluded=1"))

        off = _trace_offset(rig)
        anim_before = len(rig.anims("minimize"))
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
        iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
        h_min = _wait_hook_trace(
            rig,
            lambda x: x.get("dir") == "minimize"
            and B.to_i(x.get("hwnd"), 0) == a.hwnd
            and x.get("reason") == "app_excluded",
            since=off,
        )
        time.sleep(0.25)
        sc.check("excluded_minimize_native", iconic and bool(h_min) and len(rig.anims("minimize")) == anim_before, h_min)
        sc.check("excluded_no_ghost", B.ghost_count(rig.daemon.pid) == 0)
        off_r = _trace_offset(rig)
        B.post_msg(a.hwnd, B.WM_APP_RESTORE)
        restored2 = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5, step=0.01)
        h_res = _wait_hook_trace(
            rig,
            lambda x: x.get("dir") == "restore"
            and B.to_i(x.get("hwnd"), 0) == a.hwnd
            and x.get("reason") == "app_excluded",
            since=off_r,
        )
        sc.check("excluded_restore_native", restored2 and bool(h_res), h_res)

        _cmd(rig, TRAY_CMD_CLEAR_EXCLUDE)
        sc.check("config_exclude_cleared", B.wait_until(lambda: "exclude=\n" in _config_text(rig) or _config_text(rig).rstrip().endswith("exclude="), 2.0), _config_text(rig))
        sc.check("log_exclude_cleared", _wait_log(rig, "EXCLUDE_CLEARED"))
        time.sleep(0.25)
        warm_ok2, restored3, wh2, _ = _warm_animate(rig, a)
        sc.check("exclude_cleared_animate", warm_ok2 and restored3, wh2)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_scene_auto_pause(root, bin_dir, out):
    sc = B.Scenario("scene_auto_pause_env")
    cases = [
        ("battery", {"LUMEN_TEST_SCENE_BATTERY": "1"}, 1, "battery"),
        ("remote", {"LUMEN_TEST_SCENE_REMOTE": "1"}, 2, "remote"),
        ("shell_ui", {"LUMEN_TEST_SCENE_SHELL_UI": "1"}, 3, "shell_ui"),
    ]
    for label, extra_env, idx, key in cases:
        rig = _setup_rig(root, bin_dir, out, f"{sc.name}_{label}")
        try:
            a = rig.add_app(f"Lumen P2 Scene {label}")
            rig.start_daemon(extra_env=extra_env)
            auto_on = _wait_log(rig, "SCENE_AUTO_PAUSE active=1", 2.5)
            sc.check(f"{label}_auto_pause_on", auto_on)
            off = _trace_offset(rig)
            anim_before = len(rig.anims("minimize"))
            B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
            iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
            h_min = _wait_hook_trace(
                rig,
                lambda x: x.get("dir") == "minimize"
                and B.to_i(x.get("hwnd"), 0) == a.hwnd
                and x.get("reason") == "scene_auto_paused",
                since=off,
            )
            time.sleep(0.25)
            sc.check(
                f"{label}_minimize_auto_paused",
                iconic and bool(h_min) and len(rig.anims("minimize")) == anim_before,
                h_min,
            )
            sc.check(f"{label}_no_ghost", B.ghost_count(rig.daemon.pid) == 0)
            restored = _restore_clean(rig, a)
            sc.check(f"{label}_restore_native_ok", restored)

            _cmd(rig, TRAY_CMD_SCENE_BASE + idx)
            sc.check(f"{label}_config_off", _wait_config(rig, f"scene_{key}", "0"))
            sc.check(f"{label}_log_off", _wait_log(rig, f"SCENE_{key} enabled=0"))
            sc.check(f"{label}_auto_pause_off", _wait_log(rig, "SCENE_AUTO_PAUSE active=0"))
            time.sleep(0.25)
            warm_ok, restored2, wh, _ = _warm_animate(rig, a)
            sc.check(f"{label}_animate_after_off", warm_ok and restored2, wh)
        finally:
            rig.cleanup()
    return sc.finish()


def sc_fullscreen_and_maximized(root, bin_dir, out):
    sc = B.Scenario("scene_fullscreen_and_maximized")
    rig = _setup_rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen P2 Fullscreen", env_extra={"LUMEN_TEST_APP_DPI_AWARE": "1"})
        rig.start_daemon()
        warm_ok, restored, wh, _ = _warm_animate(rig, a)
        sc.check("warm_animate", warm_ok and restored, wh)

        rc = wintypes.RECT()
        user32.GetWindowRect(a.hwnd, ctypes.byref(rc))
        normal = [rc.left, rc.top, rc.right - rc.left, rc.bottom - rc.top]
        sw = user32.GetSystemMetrics(0)
        sh = user32.GetSystemMetrics(1)
        sc.data["monitor"] = [sw, sh]
        sc.data["normal_rect"] = normal
        user32.SetWindowPos(a.hwnd, None, 0, 0, sw, sh, SWP_NOZORDER | SWP_NOACTIVATE)
        time.sleep(0.3)

        anim_before = len(rig.anims("minimize"))
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
        iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
        skip_ok = _wait_log(rig, "reason=scene_pause_fullscreen", 2.0)
        time.sleep(0.25)
        sc.check("fullscreen_minimize_native", iconic and skip_ok and len(rig.anims("minimize")) == anim_before, B.win_state(a.hwnd))
        sc.check("fullscreen_no_ghost", B.ghost_count(rig.daemon.pid) == 0)
        restored_fs = _restore_clean(rig, a)
        sc.check("fullscreen_restore_ok", restored_fs)

        user32.SetWindowPos(a.hwnd, None, normal[0], normal[1], normal[2], normal[3], SWP_NOZORDER | SWP_NOACTIVATE)
        time.sleep(0.35)
        warm_ok2, restored2, wh2, _ = _warm_animate(rig, a)
        sc.check("normal_size_animate_again", warm_ok2 and restored2, wh2)

        # Maximized scene rule (default off -> enable via tray command).
        _cmd(rig, TRAY_CMD_SCENE_BASE + 4)
        sc.check("config_scene_max_on", _wait_config(rig, "scene_maximized", "1"))
        sc.check("log_scene_max_on", _wait_log(rig, "SCENE_maximized enabled=1"))
        user32.ShowWindow(a.hwnd, SW_MAXIMIZE)
        time.sleep(0.35)
        anim_before = len(rig.anims("minimize"))
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
        iconic2 = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
        skip_ok2 = _wait_log(rig, "reason=scene_pause_maximized", 2.0)
        time.sleep(0.25)
        sc.check("maximized_minimize_native", iconic2 and skip_ok2 and len(rig.anims("minimize")) == anim_before, B.win_state(a.hwnd))
        sc.check("maximized_no_ghost", B.ghost_count(rig.daemon.pid) == 0)
        restored_max = _restore_clean(rig, a)
        sc.check("maximized_restore_ok", restored_max)

        _cmd(rig, TRAY_CMD_SCENE_BASE + 4)
        sc.check("config_scene_max_off", _wait_config(rig, "scene_maximized", "0"))
        user32.ShowWindow(a.hwnd, SW_RESTORE)
        time.sleep(0.35)
        warm_ok3, restored3, wh3, _ = _warm_animate(rig, a)
        sc.check("animate_after_scene_max_off", warm_ok3 and restored3, wh3)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_maximize_native(root, bin_dir, out):
    sc = B.Scenario("maximize_native_minimize_from_maximized")
    rig = _setup_rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen P2 Zoom", env_extra={"LUMEN_TEST_APP_DPI_AWARE": "1"})
        rig.start_daemon()
        warm_ok, restored, wh, _ = _warm_animate(rig, a)
        sc.check("warm_animate", warm_ok and restored, wh)

        anim_before = len(rig.anims())
        min_before = len(rig.anims("minimize"))
        off = _trace_offset(rig)
        B.post_msg(a.hwnd, 0x0112, 0xF030, 0)  # WM_SYSCOMMAND / SC_MAXIMIZE
        zoomed = B.wait_until(lambda: bool(user32.IsZoomed(a.hwnd)), 1.2)
        time.sleep(0.45)
        st = B.win_state(a.hwnd)
        hmax = _wait_hook_trace(
            rig,
            lambda x: x.get("dir") in ("maximize", "unmaximize") and B.to_i(x.get("hwnd"), 0) == a.hwnd,
            since=off,
            timeout=0.3,
        )
        sc.check("maximize_window_zoomed", zoomed)
        sc.check("maximize_native_no_animation", len(rig.anims()) == anim_before and hmax is None, {"anims": len(rig.anims()), "hook": hmax})
        sc.check("maximize_final_visible_uncloaked", st["alive"] and st["visible"] and st["cloak"] == 0 and st["iconic"] == 0, st)
        sc.check("maximize_no_ghost", B.ghost_count(rig.daemon.pid) == 0)

        anim_before = len(rig.anims())
        off = _trace_offset(rig)
        B.post_msg(a.hwnd, 0x0112, 0xF120, 0)  # WM_SYSCOMMAND / SC_RESTORE (unmaximize)
        unzoomed = B.wait_until(lambda: not bool(user32.IsZoomed(a.hwnd)), 1.2)
        time.sleep(0.45)
        st2 = B.win_state(a.hwnd)
        hun = _wait_hook_trace(
            rig,
            lambda x: x.get("dir") in ("maximize", "unmaximize") and B.to_i(x.get("hwnd"), 0) == a.hwnd,
            since=off,
            timeout=0.3,
        )
        sc.check("unmaximize_window_restored", unzoomed)
        sc.check("unmaximize_native_no_animation", len(rig.anims()) == anim_before and hun is None, {"anims": len(rig.anims()), "hook": hun})
        sc.check("unmaximize_final_visible_uncloaked", st2["alive"] and st2["visible"] and st2["cloak"] == 0 and st2["iconic"] == 0, st2)
        sc.check("unmaximize_no_ghost", B.ghost_count(rig.daemon.pid) == 0)

        # Minimizing a maximized window must still play the minimize Genie animation
        # (maximized windows must not be mistaken for fullscreen apps).
        B.post_msg(a.hwnd, 0x0112, 0xF030, 0)
        B.wait_until(lambda: bool(user32.IsZoomed(a.hwnd)), 1.2)
        time.sleep(0.3)
        min_anim_ok = False
        hmin = None
        for _ in range(8):
            off = _trace_offset(rig)
            B.post_msg(a.hwnd, 0x0112, 0xF020, 0)  # SC_MINIMIZE
            B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
            time.sleep(0.55)
            hmin = _wait_hook_trace(
                rig,
                lambda x: x.get("dir") == "minimize" and B.to_i(x.get("hwnd"), 0) == a.hwnd,
                since=off,
                timeout=0.8,
            )
            if hmin and hmin.get("decision") == "animate" and str(hmin.get("presented")) == "1":
                min_anim_ok = True
                break
            B.post_msg(a.hwnd, 0x0112, 0xF120, 0)
            B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5, step=0.01)
            B.wait_until(lambda: B.ghost_count(rig.daemon.pid) == 0, 1.2)
            time.sleep(0.4)
        sc.check("maximized_minimize_animates", min_anim_ok, hmin)
        sc.check("maximized_minimize_anim_logged", any("kind=minimize" in ln and "cancelled=0" in ln for ln in rig.daemon.log.snapshot()))
        sc.check("maximized_minimize_ghost_cleaned", B.wait_until(lambda: B.ghost_count(rig.daemon.pid) == 0, 1.5))
        _restore_clean(rig, a)
    finally:
        rig.cleanup()
    return sc.finish()


SCENARIOS = [
    ("duration_and_directions", sc_duration_and_directions),
    ("exclude_list", sc_exclude_list),
    ("scene_auto_pause_env", sc_scene_auto_pause),
    ("scene_fullscreen_and_maximized", sc_fullscreen_and_maximized),
    ("maximize_native_minimize_from_maximized", sc_maximize_native),
]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--bin-dir", default=None)
    ap.add_argument("--out", required=True)
    ap.add_argument("--only", default=None)
    args = ap.parse_args()
    root = args.root
    bin_dir = args.bin_dir or os.path.join(root, "target", "release")
    os.makedirs(args.out, exist_ok=True)
    only = set(s.strip() for s in args.only.split(",")) if args.only else None
    results = []
    for name, fn in SCENARIOS:
        if only and name not in only:
            continue
        t0 = time.time()
        try:
            r = fn(root, bin_dir, args.out)
        except Exception as e:
            r = {"name": name, "status": "FAIL", "ok": False, "checks": [], "errors": [f"exception: {e!r}"], "data": {}}
        r["elapsed_s"] = round(time.time() - t0, 2)
        results.append(r)
        print(f"SCENARIO {name} status={r['status']} elapsed={r['elapsed_s']}s errors={len(r['errors'])}", flush=True)
        for e in r["errors"][:8]:
            print("  ERR", e, flush=True)
    overall = all(r["ok"] for r in results)
    summary = {
        "root": root,
        "bin_dir": bin_dir,
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "overall_ok": overall,
        "scenarios_total": len(results),
        "scenarios_passed": sum(1 for r in results if r["ok"]),
        "results": results,
    }
    with open(os.path.join(args.out, "p1_p2_features.json"), "w", encoding="utf-8") as f:
        json.dump(summary, f, ensure_ascii=False, indent=2)
    print("SUMMARY", json.dumps({k: summary[k] for k in ("overall_ok", "scenarios_total", "scenarios_passed")}), flush=True)
    sys.exit(0 if overall else 1)


if __name__ == "__main__":
    main()
