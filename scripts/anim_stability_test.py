#!/usr/bin/env python3
"""Stability, race, multi-window and fault-injection verification for Lumen Dock.

Modes:
  rapid   - >=100 rapid consecutive operations (minimize/restore during animations)
  multi   - 20 multi-window scenarios (3 windows, simultaneous/staggered/bursty)
  faults  - opt-in fault injection: snapshot failure, ghost create failure, UIA helper
            timeout, UIA helper abnormal exit (daemon crash is covered by scripts/crash_test.py)
  all     - rapid + multi + faults

Every scenario uses the real release binaries in --bin-dir, verifies final window state,
DWM cloak == 0, zero visible Ghost windows after settle, daemon/app liveness, and samples
daemon handle/thread/memory counts. Results are written to <out>/stability.json.
"""
import argparse
import ctypes
import json
import os
import random
import re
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
user32.PostMessageW.restype = wintypes.BOOL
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


def win_state(hwnd):
    return {
        "iconic": bool(user32.IsIconic(hwnd)),
        "visible": bool(user32.IsWindowVisible(hwnd)),
        "cloak": is_cloaked(hwnd),
        "alive": bool(user32.IsWindow(hwnd)),
    }


def visible_windows_of_pid(pid):
    out = []

    def cb(hwnd, lparam):
        p = wintypes.DWORD(0)
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
        if p.value == pid and user32.IsWindowVisible(hwnd):
            buf = ctypes.create_unicode_buffer(256)
            user32.GetClassNameW(hwnd, buf, 256)
            out.append({"hwnd": int(hwnd), "class": buf.value})
        return True

    user32.EnumWindows(EnumProc(cb), 0)
    return out


def sample_stats(proc):
    try:
        p = psutil.Process(proc.pid)
        mi = p.memory_info()
        return {
            "handles": p.num_handles() if hasattr(p, "num_handles") else None,
            "threads": p.num_threads(),
            "private_mb": round(getattr(mi, "private", 0) / 1048576.0, 2),
            "rss_mb": round(mi.rss / 1048576.0, 2),
        }
    except Exception as e:
        return {"error": str(e)}


class ProcLog:
    def __init__(self, proc, path):
        self.proc = proc
        self.lines = []
        self.path = path
        self.thread = threading.Thread(target=self._run, daemon=True)
        self.thread.start()

    def _run(self):
        with open(self.path, "w", encoding="utf-8", buffering=1) as f:
            for line in iter(self.proc.stdout.readline, ""):
                f.write(line)
                self.lines.append(line.rstrip("\n"))

    def close(self):
        try:
            self.thread.join(timeout=1.5)
        except Exception:
            pass


class Session:
    def __init__(self, root, bin_dir, out, duration_ms=350.0, app_env=None, daemon_env=None, titles=None, trace=True):
        self.root = root
        self.bin_dir = bin_dir
        self.out = out
        os.makedirs(out, exist_ok=True)
        self.daemon_exe = os.path.join(bin_dir, "lumendockd.exe")
        self.app_exe = os.path.join(bin_dir, "lumen-test-app.exe")
        self.dll = os.path.join(bin_dir, "lumen_hook.dll")
        self.duration_ms = duration_ms
        self.trace_path = os.path.join(out, "trace.log") if trace else None
        if self.trace_path and os.path.exists(self.trace_path):
            os.remove(self.trace_path)
        base_env = os.environ.copy()
        if self.trace_path:
            base_env["LUMEN_TRACE_FILE"] = self.trace_path
        self.apps = []
        for i, title in enumerate(titles or ["Lumen Stability"]):
            env = base_env.copy()
            if app_env:
                env.update(app_env)
            p = subprocess.Popen([self.app_exe, title], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1, env=env)
            ready = p.stdout.readline().strip()
            hwnd = pid = None
            for tok in ready.split():
                if tok.startswith("hwnd="):
                    hwnd = int(tok.split("=")[1], 16)
                if tok.startswith("pid="):
                    pid = int(tok.split("=")[1])
            if not hwnd or not pid:
                p.kill()
                raise RuntimeError(f"test-app failed to start: {ready!r}")
            self.apps.append({"proc": p, "hwnd": hwnd, "pid": pid, "title": title, "ready": ready})
        denv = base_env.copy()
        if daemon_env:
            denv.update(daemon_env)
        cmd = [self.daemon_exe, "daemon", "--duration-ms", str(duration_ms), "--tiles", "24", "--inject-pid", str(self.apps[0]["pid"]),
               "--hook-dll", self.dll]
        for a in self.apps[1:]:
            cmd += ["--inject-pid", str(a["pid"])]
        self.daemon = subprocess.Popen(cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1, env=denv)
        self.log = ProcLog(self.daemon, os.path.join(out, "daemon.log"))
        t0 = time.time()
        while time.time() - t0 < 5.0 and not any("DAEMON_READY" in l for l in self.log.lines):
            time.sleep(0.03)
        if not any("DAEMON_READY" in l for l in self.log.lines):
            raise RuntimeError("daemon did not become ready")
        time.sleep(0.9)
        user32.SetCursorPos(400, 300)
        time.sleep(0.1)

    def post_min(self, idx=0):
        return bool(user32.PostMessageW(self.apps[idx]["hwnd"], WM_APP_MINIMIZE, 0, 0))

    def post_rest(self, idx=0):
        return bool(user32.PostMessageW(self.apps[idx]["hwnd"], WM_APP_RESTORE, 0, 0))

    def states(self):
        return [win_state(a["hwnd"]) for a in self.apps]

    def ghost_count(self):
        return len(visible_windows_of_pid(self.daemon.pid))

    def wait_until(self, pred, timeout=1.5, step=0.02):
        t0 = time.time()
        while time.time() - t0 < timeout:
            if pred():
                return True
            time.sleep(step)
        return False

    def cleanup(self):
        self.log.close()
        for a in self.apps:
            try:
                user32.PostMessageW(a["hwnd"], WM_CLOSE, 0, 0)
            except Exception:
                pass
        time.sleep(0.25)
        for a in self.apps:
            if a["proc"].poll() is None:
                a["proc"].terminate()
        dw = user32.FindWindowW("LumenDockDaemonWnd", "LumenDockDaemon")
        if dw:
            user32.PostMessageW(dw, WM_CLOSE, 0, 0)
        time.sleep(0.35)
        if self.daemon.poll() is None:
            self.daemon.terminate()
        try:
            self.daemon.wait(timeout=2)
        except Exception:
            self.daemon.kill()
        for a in self.apps:
            try:
                a["proc"].wait(timeout=2)
            except Exception:
                a["proc"].kill()


def mod_ok(st, want_iconic):
    if want_iconic:
        return st["alive"] and st["iconic"] and st["cloak"] == 0
    return st["alive"] and (not st["iconic"]) and st["visible"] and st["cloak"] == 0


def run_rapid(root, bin_dir, out, duration_ms):
    s = Session(root, bin_dir, out, duration_ms=duration_ms, titles=["Lumen Rapid"])
    res = {"mode": "rapid", "ok": True, "steps": [], "errors": []}
    try:
        # Warm target cache and exercise a normal cycle.
        s.post_min(); time.sleep(0.55)
        s.post_rest(); time.sleep(0.55)
        assert mod_ok(win_state(s.apps[0]["hwnd"]), False), "warmup restore failed"
        stats0 = sample_stats(s.daemon)
        res["stats_before"] = stats0
        ops = 0
        # Phase A: restore during minimize animation (30 rounds).
        for i in range(30):
            s.post_min(0); ops += 1
            time.sleep(random.uniform(0.015, 0.07))
            s.post_rest(0); ops += 1
            if not s.wait_until(lambda: mod_ok(win_state(s.apps[0]["hwnd"]), False), timeout=1.2):
                res["errors"].append(f"restore_during_min_round_{i}: {win_state(s.apps[0]['hwnd'])}")
            time.sleep(0.05)
        # Phase B: minimize during restore animation (30 rounds).
        for i in range(30):
            s.post_min(0); ops += 1
            time.sleep(0.55)
            s.post_rest(0); ops += 1
            time.sleep(random.uniform(0.015, 0.07))
            s.post_min(0); ops += 1
            if not s.wait_until(lambda: mod_ok(win_state(s.apps[0]["hwnd"]), True), timeout=1.2):
                res["errors"].append(f"min_during_rest_round_{i}: {win_state(s.apps[0]['hwnd'])}")
        # Phase C: rapid alternating spam (60 additional operations), then normalize.
        for i in range(60):
            if i % 2 == 0:
                s.post_min(0)
            else:
                s.post_rest(0)
            ops += 1
            time.sleep(random.uniform(0.004, 0.03))
        time.sleep(1.1)
        # Final recovery to a known restored state.
        s.post_rest(0)
        if not s.wait_until(lambda: mod_ok(win_state(s.apps[0]["hwnd"]), False), timeout=1.6):
            res["errors"].append(f"final_restore_failed: {win_state(s.apps[0]['hwnd'])}")
        time.sleep(0.25)
        s.post_min(0)
        if not s.wait_until(lambda: mod_ok(win_state(s.apps[0]["hwnd"]), True), timeout=1.6):
            res["errors"].append(f"final_minimize_failed: {win_state(s.apps[0]['hwnd'])}")
        time.sleep(0.25)
        s.post_rest(0)
        if not s.wait_until(lambda: mod_ok(win_state(s.apps[0]["hwnd"]), False), timeout=1.6):
            res["errors"].append(f"final_restore2_failed: {win_state(s.apps[0]['hwnd'])}")
        time.sleep(0.35)
        ghosts = s.ghost_count()
        if ghosts != 0:
            res["errors"].append(f"ghost_visible_after_settle={ghosts}")
        if s.daemon.poll() is not None:
            res["errors"].append("daemon_exited")
        if s.apps[0]["proc"].poll() is not None:
            res["errors"].append("app_exited")
        lines = list(s.log.lines)
        cancel_count = sum(1 for l in lines if "cancelled=1" in l)
        skip_count = sum(1 for l in lines if l.startswith("SKIP "))
        anim_count = sum(1 for l in lines if l.startswith("ANIM "))
        res.update({
            "ops": ops,
            "anim_count": anim_count,
            "cancel_count": cancel_count,
            "skip_count": skip_count,
            "ghosts_after": ghosts,
            "final_state": win_state(s.apps[0]["hwnd"]),
            "stats_after": sample_stats(s.daemon),
            "stats_before": stats0,
        })
        res["ok"] = len(res["errors"]) == 0
    except Exception as e:
        res["ok"] = False
        res["errors"].append(f"exception: {e}")
    finally:
        s.cleanup()
    return res


def run_multi(root, bin_dir, out, duration_ms):
    titles = ["Lumen Multi 1", "Lumen Multi 2", "Lumen Multi 3"]
    s = Session(root, bin_dir, out, duration_ms=duration_ms, titles=titles)
    res = {"mode": "multi", "ok": True, "scenarios": [], "errors": []}
    n = len(s.apps)
    try:
        # Warm target cache for all windows.
        for i in range(n):
            s.post_min(i); time.sleep(0.55)
            s.post_rest(i); time.sleep(0.55)
        time.sleep(0.3)
        for i in range(n):
            if not mod_ok(win_state(s.apps[i]["hwnd"]), False):
                res["errors"].append(f"warmup_state_{i}: {win_state(s.apps[i]['hwnd'])}")
        stats0 = sample_stats(s.daemon)
        scenarios = []
        # 1-5: all three minimized simultaneously, then all restored simultaneously.
        for k in range(5):
            for i in range(n):
                s.post_min(i)
            time.sleep(0.95)
            st_m = s.states()
            for i in range(n):
                s.post_rest(i)
            time.sleep(1.05)
            st_r = s.states()
            ghosts = s.ghost_count()
            scenarios.append({"kind": "all_simultaneous", "iter": k, "min_states": st_m, "rest_states": st_r, "ghosts": ghosts})
        # 6-10: staggered min/rest (20-60ms offsets).
        for k in range(5):
            for i in range(n):
                s.post_min(i)
                time.sleep(random.uniform(0.012, 0.045))
            time.sleep(0.9)
            st_m = s.states()
            for i in range(n):
                s.post_rest(i)
                time.sleep(random.uniform(0.012, 0.045))
            time.sleep(1.0)
            st_r = s.states()
            scenarios.append({"kind": "staggered", "iter": k, "min_states": st_m, "rest_states": st_r, "ghosts": s.ghost_count()})
        # 11-15: cancellation cascade across windows (min A, restore A during anim, min B ...).
        for k in range(5):
            for i in range(n):
                s.post_min(i); time.sleep(0.02)
                s.post_rest(i); time.sleep(0.02)
            time.sleep(1.2)
            st_r = s.states()
            scenarios.append({"kind": "cancel_cascade", "iter": k, "rest_states": st_r, "ghosts": s.ghost_count()})
            # normalize minimized then restore for next scenario
            for i in range(n):
                s.post_min(i)
            time.sleep(0.75)
            for i in range(n):
                s.post_rest(i)
            time.sleep(0.9)
        # 16-20: bursty mixed window operations.
        for k in range(5):
            for j in range(12):
                i = random.randrange(n)
                if random.random() < 0.5:
                    s.post_min(i)
                else:
                    s.post_rest(i)
                time.sleep(random.uniform(0.004, 0.03))
            time.sleep(1.25)
            for i in range(n):
                s.post_rest(i)
            time.sleep(0.85)
            scenarios.append({"kind": "bursty", "iter": k, "final_states": s.states(), "ghosts": s.ghost_count()})
        # Validate final states all restored, cloak=0, ghosts=0.
        for i, sc in enumerate(scenarios):
            for key in ("min_states", "rest_states", "final_states"):
                if key in sc:
                    sts = sc[key]
                    want_iconic = key == "min_states"
                    for wi, st in enumerate(sts):
                        if not mod_ok(st, want_iconic):
                            res["errors"].append(f"scenario_{i}_{key}_w{wi}: {st}")
            if sc.get("ghosts", 0) != 0:
                res["errors"].append(f"scenario_{i}_ghosts={sc['ghosts']}")
        time.sleep(0.3)
        lines = list(s.log.lines)
        res.update({
            "scenario_count": len(scenarios),
            "scenarios_summary": [{k: v for k, v in sc.items() if k != "min_states" and k != "rest_states" and k != "final_states"} for sc in scenarios],
            "anim_count": sum(1 for l in lines if l.startswith("ANIM ")),
            "skip_count": sum(1 for l in lines if l.startswith("SKIP ")),
            "cancel_count": sum(1 for l in lines if "cancelled=1" in l),
            "ghosts_final": s.ghost_count(),
            "stats_before": stats0,
            "stats_after": sample_stats(s.daemon),
            "daemon_alive": s.daemon.poll() is None,
            "apps_alive": [a["proc"].poll() is None for a in s.apps],
        })
        if res["ghosts_final"] != 0:
            res["errors"].append(f"final_ghosts={res['ghosts_final']}")
        if not res["daemon_alive"] or not all(res["apps_alive"]):
            res["errors"].append("process_died")
        res["ok"] = len(res["errors"]) == 0
    except Exception as e:
        res["ok"] = False
        res["errors"].append(f"exception: {e}")
    finally:
        s.cleanup()
    return res


def fault_scenario(root, bin_dir, out_dir, name, app_env, daemon_env, steps, duration_ms=350.0):
    res = {"name": name, "ok": True, "steps": [], "errors": []}
    try:
        s = Session(root, bin_dir, out_dir, duration_ms=duration_ms, titles=[f"Lumen Fault {name}"],
                    app_env=app_env, daemon_env=daemon_env)
        try:
            steps(s, res)
            lines = list(s.log.lines)
            res["daemon_log_tail"] = lines[-25:]
            res["daemon_alive"] = s.daemon.poll() is None
            res["ghosts"] = s.ghost_count()
            if res["ghosts"] != 0:
                res["errors"].append(f"ghosts_visible={res['ghosts']}")
            if not res["daemon_alive"]:
                res["errors"].append("daemon_exited")
        finally:
            s.cleanup()
    except Exception as e:
        res["errors"].append(f"exception: {e}")
    res["ok"] = len(res["errors"]) == 0
    return res


def run_faults(root, bin_dir, out, duration_ms):
    results = []

    def trace_lines(s):
        try:
            if s.trace_path and os.path.exists(s.trace_path):
                return open(s.trace_path, encoding="utf-8", errors="replace").read().splitlines()
        except Exception:
            pass
        return []

    def hook_lines(s, direction):
        return [
            l
            for l in trace_lines(s)
            if l.startswith("HOOKTRACE ") and f" dir={direction} " in l
        ]

    def non_animate_trace(lines):
        """A fault fallback may stop earlier at the capture budget under host noise; both outcomes
        are non-animated and must never be logged as animate/presented."""
        if any("decision=animate" in l or "presented=1" in l for l in lines):
            return False
        return any(
            ("decision=failed" in l or "decision=native" in l)
            and "presented=0" in l
            and ("state=failed" in l or "state=native_fallback" in l)
            for l in lines
        )

    def s_min_snapshot_fail(s, res):
        user32.SetCursorPos(536, 1040)
        time.sleep(0.05)
        s.post_min(0); time.sleep(0.7)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_min": st})
        if not mod_ok(st, True):
            res["errors"].append(f"min_state {st}")
        hl = hook_lines(s, "minimize")
        if not any("decision=native" in l and "reason=capture_failed" in l for l in hl):
            res["errors"].append("snapshot_fail fault not reflected as native/capture_failed in HOOKTRACE")
        s.post_rest(0); time.sleep(0.8)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_rest": st})
        if not mod_ok(st, False):
            res["errors"].append(f"rest_state {st}")

    def s_restore_snapshot_fail(s, res):
        user32.SetCursorPos(536, 1040)
        time.sleep(0.05)
        s.post_min(0); time.sleep(0.7)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_min": st})
        if not mod_ok(st, True):
            res["errors"].append(f"min_state {st}")
        s.post_rest(0); time.sleep(0.9)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_rest_fail": st})
        if not mod_ok(st, False):
            res["errors"].append(f"rest_after_capture_fail {st}")
        if not any("restore capture error" in l and "injected snapshot_fail" in l for l in list(s.log.lines)):
            res["errors"].append("restore snapshot_fail fault not observed in daemon log")
        hl = hook_lines(s, "restore")
        if not any(
            "decision=failed" in l
            and "reason=first_frame_failed" in l
            and "state=failed" in l
            and "uncloak_succeeded=1" in l
            for l in hl
        ):
            res["errors"].append("restore snapshot_fail not reflected as failed/first_frame_failed/uncloak_ok in HOOKTRACE")
        # Window must remain usable: native min/rest cycles still work.
        s.post_min(0); time.sleep(0.7)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"re_min": st})
        if not mod_ok(st, True):
            res["errors"].append(f"re_min_state {st}")
        s.post_rest(0); time.sleep(0.9)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"re_rest": st})
        if not mod_ok(st, False):
            res["errors"].append(f"re_rest_state {st}")

    def s_ghost_fail(s, res):
        user32.SetCursorPos(536, 1040)
        time.sleep(0.05)
        s.post_min(0); time.sleep(0.7)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_min": st})
        if not mod_ok(st, True):
            res["errors"].append(f"min_state {st}")
        if not any("ghost_create_fail" in l or "render error" in l for l in list(s.log.lines)):
            res["errors"].append("ghost_create_fail not observed in daemon log")
        hl = hook_lines(s, "minimize")
        if not non_animate_trace(hl):
            res["errors"].append("ghost_create_fail minimize not reflected as non-animate/failed in HOOKTRACE")
        s.post_rest(0); time.sleep(0.8)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_rest": st})
        if not mod_ok(st, False):
            res["errors"].append(f"rest_state {st}")
        if not any("ghost_create_fail" in l or "render error" in l for l in list(s.log.lines)):
            res["errors"].append("ghost_create_fail not observed after restore")
        hr = hook_lines(s, "restore")
        if not non_animate_trace(hr):
            res["errors"].append("ghost_create_fail restore not reflected as non-animate/failed in HOOKTRACE")

    def s_uia_timeout(s, res):
        s.post_min(0); time.sleep(2.1)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_min": st})
        if not mod_ok(st, True):
            res["errors"].append(f"min_state {st}")
        s.post_rest(0); time.sleep(2.1)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_rest": st})
        if not mod_ok(st, False):
            res["errors"].append(f"rest_state {st}")
        lines = list(s.log.lines)
        if not any("UIA_HELPER_FAIL" in l and "reason=timeout" in l for l in lines):
            res["errors"].append("uia_timeout fault not observed (no UIA_HELPER_FAIL reason=timeout)")
        for d in ("minimize", "restore"):
            if not non_animate_trace(hook_lines(s, d)):
                res["errors"].append(f"uia_timeout {d} not reflected as non-animate/failed")

    def s_helper_exit(s, res):
        s.post_min(0); time.sleep(0.9)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_min": st})
        if not mod_ok(st, True):
            res["errors"].append(f"min_state {st}")
        s.post_rest(0); time.sleep(0.9)
        st = win_state(s.apps[0]["hwnd"]); res["steps"].append({"after_rest": st})
        if not mod_ok(st, False):
            res["errors"].append(f"rest_state {st}")
        lines = list(s.log.lines)
        if not any("UIA_HELPER_FAIL" in l and "reason=exit_nonzero" in l for l in lines):
            res["errors"].append("helper_exit fault not observed (no UIA_HELPER_FAIL reason=exit_nonzero)")
        for d in ("minimize", "restore"):
            if not non_animate_trace(hook_lines(s, d)):
                res["errors"].append(f"helper_exit {d} not reflected as non-animate/failed")

    results.append(fault_scenario(root, bin_dir, os.path.join(out, "min_snapshot_fail"),
                                  "min_snapshot_fail", {"LUMEN_TEST_FAULT": "snapshot_fail"}, None, s_min_snapshot_fail, duration_ms))
    results.append(fault_scenario(root, bin_dir, os.path.join(out, "restore_snapshot_fail"),
                                  "restore_snapshot_fail", {"LUMEN_TEST_FAULT": "snapshot_fail"},
                                  {"LUMEN_TEST_FAULT": "snapshot_fail"}, s_restore_snapshot_fail, duration_ms))
    results.append(fault_scenario(root, bin_dir, os.path.join(out, "ghost_create_fail"),
                                  "ghost_create_fail", None, {"LUMEN_TEST_FAULT": "ghost_create_fail"}, s_ghost_fail, duration_ms))
    results.append(fault_scenario(root, bin_dir, os.path.join(out, "uia_timeout"),
                                  "uia_timeout", None, {"LUMEN_UIA_HELPER_HANG_MS": "3000"}, s_uia_timeout, duration_ms))
    results.append(fault_scenario(root, bin_dir, os.path.join(out, "helper_exit"),
                                  "helper_exit", None, {"LUMEN_UIA_HELPER_EXIT": "1"}, s_helper_exit, duration_ms))
    return {"mode": "faults", "ok": all(r["ok"] for r in results), "scenarios": results}


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--bin-dir", default=None)
    ap.add_argument("--out", required=True)
    ap.add_argument("--mode", choices=["rapid", "multi", "faults", "all"], default="all")
    ap.add_argument("--duration-ms", type=float, default=350.0)
    args = ap.parse_args()
    bin_dir = args.bin_dir or os.path.join(args.root, "target", "release")
    os.makedirs(args.out, exist_ok=True)
    out = {"duration_ms": args.duration_ms, "bin_dir": bin_dir, "results": {}}
    if args.mode in ("rapid", "all"):
        r = run_rapid(args.root, bin_dir, os.path.join(args.out, "rapid"), args.duration_ms)
        out["results"]["rapid"] = r
        print("RAPID", json.dumps({k: v for k, v in r.items() if k != "steps"}))
    if args.mode in ("multi", "all"):
        r = run_multi(args.root, bin_dir, os.path.join(args.out, "multi"), args.duration_ms)
        out["results"]["multi"] = r
        print("MULTI", json.dumps({k: v for k, v in r.items() if k != "scenarios"}))
    if args.mode in ("faults", "all"):
        r = run_faults(args.root, bin_dir, os.path.join(args.out, "faults"), args.duration_ms)
        out["results"]["faults"] = r
        for sc in r["scenarios"]:
            print("FAULT", sc["name"], "ok=", sc["ok"], "errors=", sc["errors"],
                  "log_hits=", [l for l in sc.get("daemon_log_tail", []) if "fail" in l.lower() or "error" in l.lower() or "inject" in l.lower()][:3])
    out["ok"] = all(v.get("ok") for v in out["results"].values())
    with open(os.path.join(args.out, "stability.json"), "w", encoding="utf-8") as f:
        json.dump(out, f, ensure_ascii=False, indent=2)
    print("OVERALL", json.dumps({"ok": out["ok"], "modes": {k: v.get("ok") for k, v in out["results"].items()}}))
    sys.exit(0 if out["ok"] else 1)


if __name__ == "__main__":
    main()
