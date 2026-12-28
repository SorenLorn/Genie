#!/usr/bin/env python3
"""Cross-process, cache-identity, lifecycle and fault regression tests for Lumen Dock P1.

Covers:
  same_process_cycle              App-internal Minimize -> Restore (same-process animation + cache hit)
  external_showwindowasync_*      External process ShowWindowAsync(SW_RESTORE/SW_MINIMIZE) native fallback
  external_showwindow_*           External process ShowWindow(SW_RESTORE/SW_MINIMIZE) native fallback
  dwm_cloak_fail                  Injected DWM cloak failure -> native fallback, no permanent hide
  daemon_unavailable              Daemon stopped -> native restore/minimize, no cloak left behind
  rapid_restore                   Fast alternating restore/minimize -> final visible, no residue
  window_destroy_during_restore   Target window destroyed mid-animation -> no Ghost residue
  multi_window_same_pid           Two windows in one process, interleaved cache miss/hit
  multi_window_two_pids           Two processes, interleaved minimize/restore
  same_pid_hwnd_reuse             Destroy + recreate window (same PID) -> cache identity miss/fallback
  ttl_expired                     LUMEN_TEST_SNAPSHOT_TTL_MS expiry -> cache miss + fresh capture
  pre_minimized_no_cache          Window minimized before daemon starts -> no_cache + fresh capture
  daemon_restart                  Daemon restarted repeatedly -> Hook reconnects, handles do not leak
  uia_helper_unavailable          UIA helper hang/exit -> bounded state recovery, no residue

Real Explorer taskbar click automation is NOT VERIFIED here; the external-process helper covers the
same cross-process caller branch (caller_pid != target_pid) but is NOT a real Explorer taskbar test.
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

try:
    import psutil
except Exception:
    psutil = None

user32 = ctypes.WinDLL("user32", use_last_error=True)
dwmapi = ctypes.WinDLL("dwmapi", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)

WM_CLOSE = 0x0010
WM_APP_MINIMIZE = 0x8001
WM_APP_RESTORE = 0x8002
WM_APP_RECREATE = 0x8003
DWMWA_CLOAKED = 14
SW_MINIMIZE = 6
SW_RESTORE = 9

user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.PostMessageW.restype = wintypes.BOOL
user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
user32.ShowWindow.restype = wintypes.BOOL
user32.SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
user32.IsIconic.argtypes = [wintypes.HWND]
user32.IsIconic.restype = wintypes.BOOL
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.IsWindowVisible.restype = wintypes.BOOL
user32.IsWindow.argtypes = [wintypes.HWND]
user32.IsWindow.restype = wintypes.BOOL
user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.FindWindowW.restype = wintypes.HWND
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowThreadProcessId.restype = wintypes.DWORD
user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
user32.GetClassNameW.restype = ctypes.c_int
EnumProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
user32.EnumWindows.argtypes = [EnumProc, wintypes.LPARAM]
dwmapi.DwmGetWindowAttribute.argtypes = [wintypes.HWND, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]
dwmapi.DwmGetWindowAttribute.restype = ctypes.c_long


class RECT(ctypes.Structure):
    _fields_ = [("left", ctypes.c_long), ("top", ctypes.c_long), ("right", ctypes.c_long), ("bottom", ctypes.c_long)]


user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(RECT)]
user32.GetWindowRect.restype = wintypes.BOOL

QPC = ctypes.c_longlong()
if kernel32.QueryPerformanceFrequency(ctypes.byref(QPC)) == 0:
    QPC.value = 10_000_000
QPC_FREQ = float(QPC.value or 10_000_000)


def is_cloaked(hwnd):
    v = wintypes.DWORD(0)
    hr = dwmapi.DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, ctypes.byref(v), ctypes.sizeof(v))
    return v.value if hr == 0 else None


def win_state(hwnd):
    return {
        "alive": bool(user32.IsWindow(hwnd)),
        "iconic": bool(user32.IsIconic(hwnd)),
        "visible": bool(user32.IsWindowVisible(hwnd)),
        "cloak": is_cloaked(hwnd),
    }


def visible_windows_of_pid(pid):
    out = []

    def cb(hwnd, _lparam):
        p = wintypes.DWORD(0)
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
        if p.value == pid and user32.IsWindowVisible(hwnd):
            buf = ctypes.create_unicode_buffer(256)
            user32.GetClassNameW(hwnd, buf, 256)
            rc = RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rc))
            out.append({
                "hwnd": int(hwnd),
                "class": buf.value,
                "rect": [rc.left, rc.top, rc.right, rc.bottom],
                "cloak": is_cloaked(hwnd),
            })
        return True

    user32.EnumWindows(EnumProc(cb), 0)
    return out


def ghost_count(pid):
    return len(visible_windows_of_pid(pid))


def process_handles(pid):
    if psutil is None:
        return None
    try:
        return psutil.Process(pid).num_handles()
    except Exception:
        return None


KV_RE = re.compile(r"([A-Za-z_][A-Za-z0-9_]*)=(\{[^}]*\}|[^\s]+)")


def parse_kv(line):
    return {m.group(1): m.group(2) for m in KV_RE.finditer(line)}


def to_f(v, default=0.0):
    try:
        return float(v)
    except Exception:
        return default


def to_i(v, default=0):
    try:
        return int(str(v), 0) if isinstance(v, str) and (str(v).startswith("0x") or str(v).startswith("0X")) else int(v)
    except Exception:
        return default


def read_trace(path):
    hook = []
    dev = []
    errs = []
    if not os.path.exists(path):
        return hook, dev, errs
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            for raw in f:
                line = raw.strip()
                if line.startswith("HOOKTRACE "):
                    hook.append(parse_kv(line))
                elif line.startswith("DEVENT "):
                    dev.append(parse_kv(line))
                elif line.startswith("DRENDER_ERR "):
                    errs.append(parse_kv(line))
    except Exception:
        pass
    return hook, dev, errs


def read_anim(lines):
    out = []
    for raw in list(lines):
        line = raw.strip()
        if line.startswith("ANIM "):
            d = parse_kv(line)
            d["_line"] = line
            out.append(d)
    return out


class LineCollector(threading.Thread):
    def __init__(self, pipe, log_path=None):
        super().__init__(daemon=True)
        self.pipe = pipe
        self.log_path = log_path
        self.lines = []
        self.lock = threading.Lock()
        self.f = open(log_path, "w", encoding="utf-8", buffering=1) if log_path else None
        self.start()

    def run(self):
        try:
            for line in iter(self.pipe.readline, ""):
                line = line.rstrip("\r\n")
                with self.lock:
                    self.lines.append(line)
                if self.f:
                    self.f.write(line + "\n")
        except Exception:
            pass
        finally:
            if self.f:
                try:
                    self.f.close()
                except Exception:
                    pass

    def snapshot(self):
        with self.lock:
            return list(self.lines)

    def wait_contains(self, needle, timeout=5.0, start=0):
        t0 = time.time()
        while time.time() - t0 < timeout:
            lines = self.snapshot()
            for ln in lines[start:]:
                if needle in ln:
                    return ln
            time.sleep(0.03)
        return None

    def wait_count(self, needle, count, timeout=4.0):
        t0 = time.time()
        while time.time() - t0 < timeout:
            lines = self.snapshot()
            n = sum(1 for ln in lines if needle in ln)
            if n >= count:
                return True
            time.sleep(0.02)
        return False


class TestApp:
    def __init__(self, exe, title, out_dir, env, second=False):
        self.exe = exe
        self.title = title
        self.out_dir = out_dir
        self.second = second
        self.env = env.copy()
        if second:
            self.env["LUMEN_TEST_APP_SECOND"] = "1"
        self.proc = subprocess.Popen(
            [exe, title], stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1, env=self.env
        )
        self.log = LineCollector(self.proc.stdout, os.path.join(out_dir, f"testapp_{self.proc.pid}.log"))
        ready = self.log.wait_contains("READY ", timeout=4.0)
        if not ready:
            self.proc.kill()
            raise RuntimeError(f"test-app failed to start title={title}")
        kv = parse_kv(ready)
        self.hwnd = int(kv["hwnd"], 16)
        self.pid = int(kv["pid"])
        self.hwnds = [self.hwnd]
        if second:
            ready2 = self.log.wait_contains("READY2 ", timeout=4.0)
            if not ready2:
                self.proc.kill()
                raise RuntimeError("test-app second window did not start")
            kv2 = parse_kv(ready2)
            self.hwnd2 = int(kv2["hwnd"], 16)
            self.hwnds.append(self.hwnd2)
        else:
            self.hwnd2 = None

    def wait_recreated(self, start_idx, timeout=3.0):
        t0 = time.time()
        while time.time() - t0 < timeout:
            lines = self.log.snapshot()
            for ln in lines[start_idx:]:
                if ln.startswith("RECREATED "):
                    kv = parse_kv(ln)
                    return int(kv["hwnd"], 16)
            time.sleep(0.02)
        return None

    def log_len(self):
        return len(self.log.snapshot())


class Helper:
    def __init__(self, script, hwnd, out_dir, env, env_extra=None):
        henv = env.copy()
        if env_extra:
            henv.update(env_extra)
        self.proc = subprocess.Popen(
            [sys.executable, script, hex(hwnd)],
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
            env=henv,
        )
        self.log = LineCollector(self.proc.stdout, os.path.join(out_dir, f"xproc_caller_{self.proc.pid}.log"))
        ready = self.log.wait_contains("READY ", timeout=4.0)
        if not ready:
            self.proc.kill()
            raise RuntimeError("xproc caller failed to start")
        kv = parse_kv(ready)
        self.pid = int(kv["pid"])
        self.results = []

    def send(self, cmd, timeout=4.0):
        before = len([l for l in self.log.snapshot() if l.startswith("RESULT ")])
        self.proc.stdin.write(cmd + "\n")
        self.proc.stdin.flush()
        t0 = time.time()
        while time.time() - t0 < timeout:
            lines = self.log.snapshot()
            res = [l for l in lines if l.startswith("RESULT ")]
            if len(res) > before:
                d = parse_kv(res[-1])
                self.results.append(d)
                return d
            time.sleep(0.01)
        return {"error": "timeout", "cmd": cmd}

    def close(self):
        try:
            if self.proc.poll() is None:
                self.proc.stdin.write("quit\n")
                self.proc.stdin.flush()
                self.proc.stdin.close()
            self.proc.wait(timeout=1.5)
        except Exception:
            try:
                self.proc.kill()
            except Exception:
                pass


class DaemonProc:
    def __init__(self, root, bin_dir, out_dir, apps, env, extra_env=None, helper_pid=None, metrics_name="metrics.csv"):
        self.exe = os.path.join(bin_dir, "lumendockd.exe")
        self.dll = os.path.join(bin_dir, "lumen_hook.dll")
        self.out_dir = out_dir
        self.metrics = os.path.join(out_dir, metrics_name)
        denv = env.copy()
        if extra_env:
            denv.update(extra_env)
        cmd = [
            self.exe, "daemon", "--duration-ms", "350", "--tiles", "24",
            "--metrics", self.metrics, "--hook-dll", self.dll,
        ]
        for pid in [a.pid for a in apps] + ([helper_pid] if helper_pid else []):
            cmd += ["--inject-pid", str(pid)]
        self.proc = subprocess.Popen(
            cmd, stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, bufsize=1, env=denv
        )
        self.pid = self.proc.pid
        self.log = LineCollector(self.proc.stdout, os.path.join(out_dir, f"daemon_{self.pid}.log"))
        ready = self.log.wait_contains("DAEMON_READY", timeout=5.0)
        if not ready:
            self.stop()
            raise RuntimeError("daemon did not become ready")
        kv = parse_kv(ready)
        self.hwnd = int(kv["hwnd"], 16)
        time.sleep(0.85)
        user32.SetCursorPos(536, 1040)
        time.sleep(0.08)

    def alive(self):
        return self.proc.poll() is None

    def stop(self):
        if self.proc.poll() is None:
            try:
                user32.PostMessageW(self.hwnd, WM_CLOSE, 0, 0)
            except Exception:
                pass
            try:
                self.proc.wait(timeout=1.2)
            except Exception:
                pass
        if self.proc.poll() is None:
            try:
                self.proc.terminate()
                self.proc.wait(timeout=1.5)
            except Exception:
                try:
                    self.proc.kill()
                except Exception:
                    pass


class Monitor(threading.Thread):
    """Samples real-window state + visible Ghost windows while an operation runs."""

    def __init__(self, hwnd, daemon_pid, interval=0.010):
        super().__init__(daemon=True)
        self.hwnd = hwnd
        self.daemon_pid = daemon_pid
        self.interval = interval
        self.stop_ev = threading.Event()
        self.samples = []
        self.start()

    def run(self):
        while not self.stop_ev.is_set():
            st = win_state(self.hwnd)
            rc = RECT()
            user32.GetWindowRect(self.hwnd, ctypes.byref(rc))
            ghosts = visible_windows_of_pid(self.daemon_pid)
            uncloaked = [g for g in ghosts if ((g.get("cloak") or 0) & 1) == 0]
            st["ghost"] = len(ghosts)
            st["ghost_uncloaked"] = len(uncloaked)
            st["ghost_cloaked"] = len(ghosts) - len(uncloaked)
            st["ghost_rects"] = [g.get("rect") for g in uncloaked]
            st["raw_ghost_rects"] = [g.get("rect") for g in ghosts]
            st["target_rect"] = [rc.left, rc.top, rc.right, rc.bottom]
            st["t"] = time.time()
            self.samples.append(st)
            time.sleep(self.interval)

    def stop(self):
        self.stop_ev.set()
        self.join(timeout=1.0)
        return self.summary()

    @staticmethod
    def _same_rect(a, b, tol=12):
        if not a or not b:
            return False
        return all(abs(int(x) - int(y)) <= tol for x, y in zip(a, b))

    def summary(self):
        s = self.samples
        ghost = [x for x in s if x["ghost"] > 0]
        doubles = [
            x for x in s
            if x.get("ghost_uncloaked", x["ghost"]) > 0
            and x["visible"] and (not x["iconic"]) and x["cloak"] == 0
        ]
        mismatch = [
            x for x in doubles
            if not any(self._same_rect(gr, x.get("target_rect")) for gr in x.get("ghost_rects", []))
        ]
        handoff = [x for x in doubles if x not in mismatch]

        def span_ms(rows):
            return round((rows[-1]["t"] - rows[0]["t"]) * 1000.0, 2) if rows else 0.0

        return {
            "samples": len(s),
            "max_ghost": max((x["ghost"] for x in s), default=0),
            "max_ghost_uncloaked": max((x.get("ghost_uncloaked", x["ghost"]) for x in s), default=0),
            "cloaked_ghost_samples": sum(1 for x in s if x.get("ghost_cloaked", 0) > 0),
            "ghost_seen": bool(ghost),
            "double_visible_samples": len(doubles),
            "double_visible_span_ms": span_ms(doubles),
            "visible_mismatch_samples": len(mismatch),
            "visible_mismatch_span_ms": span_ms(mismatch),
            "handoff_same_rect_samples": len(handoff),
            "handoff_same_rect_span_ms": span_ms(handoff),
            "final": s[-1] if s else None,
        }


class Rig:
    def __init__(self, root, bin_dir, out_root, name):
        self.root = root
        self.bin_dir = bin_dir
        self.name = name
        self.out = os.path.join(out_root, name)
        os.makedirs(self.out, exist_ok=True)
        self.trace_path = os.path.join(self.out, "trace.log")
        if os.path.exists(self.trace_path):
            os.remove(self.trace_path)
        self.env = os.environ.copy()
        self.env["LUMEN_TRACE_FILE"] = self.trace_path
        self.env["LUMEN_TEST_DAEMON_SUFFIX"] = f"_{os.getpid()}_{int(time.time() * 1000)}_{abs(hash(name)) % 10000}"
        self.apps = []
        self.daemon = None
        self.helper = None
        self.app_exe = os.path.join(bin_dir, "lumen-test-app.exe")
        if not os.path.exists(self.app_exe):
            raise RuntimeError(f"missing {self.app_exe}")
        # Keep the cursor in the taskbar rect so target_for uses its deterministic cursor fast
        # path (scenarios that need the UIA path move the cursor deliberately, e.g. uia_timeout).
        try:
            user32.SetCursorPos(536, 1040)
        except Exception:
            pass

    def add_app(self, title, env_extra=None, second=False):
        env = self.env.copy()
        if env_extra:
            env.update(env_extra)
        a = TestApp(self.app_exe, title, self.out, env, second=second)
        self.apps.append(a)
        return a

    def start_daemon(self, extra_env=None, helper_pid=None, metrics_name="metrics.csv"):
        self.daemon = DaemonProc(
            self.root, self.bin_dir, self.out, self.apps, self.env,
            extra_env=extra_env, helper_pid=helper_pid, metrics_name=metrics_name,
        )
        return self.daemon

    def start_helper(self, hwnd, env_extra=None):
        script = os.path.join(self.root, "scripts", "xproc_caller.py")
        self.helper = Helper(script, hwnd, self.out, self.env, env_extra=env_extra)
        return self.helper

    def hook_traces(self, direction=None, caller_pid=None, target_pid=None):
        hook, _, _ = read_trace(self.trace_path)
        out = []
        for h in hook:
            if direction and h.get("dir") != direction:
                continue
            if caller_pid is not None and to_i(h.get("caller_pid")) != caller_pid:
                continue
            if target_pid is not None and to_i(h.get("target_pid")) != target_pid:
                continue
            out.append(h)
        return out

    def anims(self, kind=None):
        if not self.daemon:
            return []
        rows = read_anim(self.daemon.log.snapshot())
        if kind:
            rows = [r for r in rows if r.get("kind") == kind]
        return rows

    def wait_trace(self, pred, timeout=2.0):
        t0 = time.time()
        while time.time() - t0 < timeout:
            hook, _, _ = read_trace(self.trace_path)
            for h in hook:
                if pred(h):
                    return h
            time.sleep(0.03)
        return None

    def last_trace(self, direction, hwnd):
        hs = [h for h in self.hook_traces(direction=direction) if to_i(h.get("hwnd"), 0) == hwnd]
        return hs[-1] if hs else None

    def wait_anim(self, pred, timeout=2.0):
        t0 = time.time()
        while time.time() - t0 < timeout:
            for a in self.anims():
                if pred(a):
                    return a
            time.sleep(0.03)
        return None

    def cleanup(self):
        if self.helper:
            self.helper.close()
        for a in self.apps:
            try:
                if a.proc.poll() is None:
                    user32.PostMessageW(a.hwnd, WM_CLOSE, 0, 0)
            except Exception:
                pass
        time.sleep(0.15)
        for a in self.apps:
            if a.proc.poll() is None:
                try:
                    a.proc.wait(timeout=0.8)
                except Exception:
                    pass
            if a.proc.poll() is None:
                try:
                    a.proc.kill()
                except Exception:
                    pass
        if self.daemon:
            self.daemon.stop()
        time.sleep(0.15)


class Scenario:
    def __init__(self, name):
        self.name = name
        self.checks = []
        self.errors = []
        self.data = {}

    def check(self, name, cond, detail=""):
        self.checks.append({"name": name, "ok": bool(cond), "detail": str(detail)})
        if not cond:
            self.errors.append(f"{name}: {detail}")

    def finish(self, status=None):
        ok = len(self.errors) == 0
        return {
            "name": self.name,
            "status": status or ("PASS" if ok else "FAIL"),
            "ok": ok,
            "checks": self.checks,
            "errors": self.errors,
            "data": self.data,
        }


def post_msg(hwnd, msg, wparam=0, lparam=0):
    return bool(user32.PostMessageW(hwnd, msg, wparam, lparam))


def wait_until(pred, timeout=1.5, step=0.02):
    t0 = time.time()
    while time.time() - t0 < timeout:
        if pred():
            return True
        time.sleep(step)
    return False


def visible_restored(st):
    return st["alive"] and (not st["iconic"]) and st["visible"] and st["cloak"] == 0


def iconic_ok(st):
    return st["alive"] and st["iconic"] and st["visible"] and st["cloak"] == 0


def is_animate(h):
    return h and h.get("decision") == "animate"


def native_restore_fallback(h, reason):
    return (
        h
        and h.get("decision") == "native"
        and h.get("reason") == reason
        and h.get("caller_role") in ("external", "explorer")
    )


def hook_overhead_ms(h):
    return round(to_f(h.get("total_hold_ms")) - to_f(h.get("orig_ms")), 3)


def warmup_cycle(rig, a, hwnd=None):
    """One unrecorded cycle to warm the daemon's first-frame path and cache."""
    hwnd = hwnd or a.hwnd
    post_msg(hwnd, WM_APP_MINIMIZE)
    wait_until(lambda: iconic_ok(win_state(hwnd)), 1.2)
    time.sleep(0.55)
    post_msg(hwnd, WM_APP_RESTORE)
    wait_until(lambda: visible_restored(win_state(hwnd)), 1.3)
    time.sleep(0.5)
    wait_until(lambda: ghost_count(rig.daemon.pid) == 0, 0.8)


def minimize_to_animation(rig, a, hwnd=None, attempts=20):
    """Minimize until the bounded gate produces an animated cycle (cold cycles may legitimately
    fall back to native when the 34ms gate deadline cannot be met). Returns the last HOOKTRACE
    and window state, leaving the window minimized when an animated cycle is found."""
    hwnd = hwnd or a.hwnd
    h = None
    st = None
    for _ in range(attempts):
        post_msg(hwnd, WM_APP_MINIMIZE)
        time.sleep(0.72)
        st = win_state(hwnd)
        h = rig.last_trace("minimize", hwnd)
        if is_animate(h) and iconic_ok(st):
            return h, st
        if st.get("iconic"):
            post_msg(hwnd, WM_APP_RESTORE)
        wait_until(lambda: visible_restored(win_state(hwnd)), 1.3)
        # Let the previous restore Ghost finish and tear down before retrying; capturing while
        # it is still rendering slows PrintWindow and cascades capture_over_budget fallbacks.
        wait_until(lambda: ghost_count(rig.daemon.pid) == 0, 1.2)
        time.sleep(0.5)
    return h, st


def wait_anim_for_trace(rig, kind, hook_trace, timeout=2.5):
    if not hook_trace:
        return None
    seq = to_i(hook_trace.get("seq"))
    return rig.wait_anim(lambda r: r.get("kind") == kind and to_i(r.get("seq")) == seq, timeout=timeout)


# --------------------------------------------------------------------------- scenarios


def sc_same_process(root, bin_dir, out):
    sc = Scenario("same_process_cycle")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP Same")
        d = rig.start_daemon()
        sc.check("app_and_daemon_alive", a.proc.poll() is None and d.alive())
        warmup_cycle(rig, a)
        hmin, st_min = minimize_to_animation(rig, a)
        sc.data["after_min"] = st_min
        sc.check("minimize_state_iconic_cloak0", iconic_ok(st_min), st_min)
        sc.check("hook_minimize_hit_animate", is_animate(hmin) and hmin.get("caller_role") == "app", hmin)
        sc.check(
            "minimize_pid_identity",
            hmin and to_i(hmin.get("caller_pid")) == a.pid and to_i(hmin.get("target_pid")) == a.pid,
            hmin,
        )
        amin = wait_anim_for_trace(rig, "minimize", hmin)
        sc.check("daemon_anim_minimize_identity", amin and to_i(amin.get("target_pid")) == a.pid and to_i(amin.get("caller_pid")) == a.pid, amin)
        mon = Monitor(a.hwnd, d.pid)
        post_msg(a.hwnd, WM_APP_RESTORE)
        ok = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.5)
        time.sleep(0.65)
        ms = mon.stop()
        sc.data["restore_monitor"] = ms
        sc.check("restore_visible_cloak0", ok, win_state(a.hwnd))
        hrest = rig.last_trace("restore", a.hwnd)
        sc.check(
            "hook_restore_hit_animate_cloaked",
            is_animate(hrest) and hrest.get("reason") in ("cloaked_restore", "already_cloaked_restore")
            and hrest.get("caller_role") == "app",
            hrest,
        )
        arose = wait_anim_for_trace(rig, "restore", hrest)
        sc.check(
            "daemon_restore_cache_hit_identity",
            arose and to_i(arose.get("cache_hit")) == 1 and arose.get("cache_miss_reason") == "none"
            and to_i(arose.get("caller_pid")) == a.pid and to_i(arose.get("target_pid")) == a.pid
            and to_i(arose.get("target_hwnd")) == a.hwnd,
            arose,
        )
        sc.check("monitor_no_sustained_double_visible", ms["double_visible_span_ms"] <= 20.0, ms)
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("daemon_alive_end", d.alive())
    finally:
        rig.cleanup()
    return sc.finish()


def _sc_external(root, bin_dir, out, action, sw_cmd, direction):
    name = f"external_{action}_{'restore' if direction == 'restore' else 'minimize'}"
    sc = Scenario(name)
    rig = Rig(root, bin_dir, out, name)
    try:
        a = rig.add_app(f"Lumen XP {name}")
        h = rig.start_helper(a.hwnd)
        d = rig.start_daemon(helper_pid=h.pid)
        sc.check("caller_is_external_pid", h.pid != a.pid and h.pid != d.pid, {"helper": h.pid, "app": a.pid, "daemon": d.pid})
        if direction == "restore":
            post_msg(a.hwnd, WM_APP_MINIMIZE)
            time.sleep(0.72)
            sc.check("pre_min_state", iconic_ok(win_state(a.hwnd)), win_state(a.hwnd))
            # Wait for the minimize animation to finish so no Ghost is active when the external restore starts.
            wait_until(lambda: ghost_count(d.pid) == 0, 1.2)
        mon = Monitor(a.hwnd, d.pid)
        res = h.send(f"{action} {sw_cmd}")
        sc.data["helper_result"] = res
        if direction == "restore":
            ok = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.6)
            time.sleep(0.55)
        else:
            ok = wait_until(lambda: iconic_ok(win_state(a.hwnd)), 1.6)
            time.sleep(0.35)
        ms = mon.stop()
        sc.data["monitor"] = ms
        sc.check("native_call_ok", to_i(res.get("ok")) != 0, res)
        sc.check("caller_pid_in_result", to_i(res.get("pid")) == h.pid and to_i(res.get("target_pid")) == a.pid, res)
        sc.check("final_state_correct", ok and (visible_restored(win_state(a.hwnd)) if direction == "restore" else iconic_ok(win_state(a.hwnd))), win_state(a.hwnd))
        reason = "cross_process_restore_native" if direction == "restore" else "cross_process_minimize_native"
        ht = rig.wait_trace(
            lambda x: x.get("dir") == direction and to_i(x.get("caller_pid")) == h.pid and to_i(x.get("target_pid")) == a.pid
        )
        sc.check("hook_hit_cross_process_native_fallback", native_restore_fallback(ht, reason), ht)
        sc.check("hook_target_hwnd_identity", ht and to_i(ht.get("hwnd"), 0) == a.hwnd, ht)
        overhead = hook_overhead_ms(ht) if ht else None
        sc.data["hook_overhead_ms"] = overhead
        sc.check("hook_added_overhead_under_5ms", overhead is not None and overhead <= 5.0, overhead)
        if direction == "restore":
            an = rig.anims("restore")
            sc.check("no_ghost_restore_animation", len(an) == 0, [x.get("seq") for x in an])
        sc.check("monitor_no_ghost_at_all", ms["max_ghost"] == 0 and ms["double_visible_samples"] == 0, ms)
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("daemon_alive_end", d.alive())
    finally:
        rig.cleanup()
    return sc.finish()


def sc_dwm_cloak_fail(root, bin_dir, out):
    sc = Scenario("dwm_cloak_fail")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP CloakFail", env_extra={"LUMEN_TEST_FAULT": "cloak_fail"})
        d = rig.start_daemon()
        warmup_cycle(rig, a)
        hmin, st_min = minimize_to_animation(rig, a)
        sc.check("minimize_state", iconic_ok(st_min), st_min)
        sc.check("hook_minimize_hit", is_animate(hmin), hmin)
        n_rest_before = len(rig.anims("restore"))
        mon = Monitor(a.hwnd, d.pid)
        post_msg(a.hwnd, WM_APP_RESTORE)
        ok = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.5)
        time.sleep(0.55)
        ms = mon.stop()
        sc.data["monitor"] = ms
        sc.check("restore_visible_not_hidden", ok, win_state(a.hwnd))
        hrest = rig.wait_trace(
            lambda h: h.get("dir") == "restore" and to_i(h.get("hwnd"), 0) == a.hwnd and h.get("reason") == "cloak_set_failed"
        )
        sc.check(
            "cloak_failure_native_fallback",
            hrest and hrest.get("decision") == "native" and to_i(hrest.get("caller_pid")) == a.pid,
            hrest,
        )
        sc.check("no_restore_anim_after_cloak_fail", len(rig.anims("restore")) == n_rest_before, [x.get("seq") for x in rig.anims("restore")])
        sc.check("no_ghost_visible", ms["max_ghost"] == 0, ms)
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("daemon_alive_end", d.alive())
    finally:
        rig.cleanup()
    return sc.finish()


def sc_daemon_unavailable(root, bin_dir, out):
    sc = Scenario("daemon_unavailable")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP NoDaemon")
        d = rig.start_daemon()
        post_msg(a.hwnd, WM_APP_MINIMIZE)
        time.sleep(0.72)
        sc.check("minimize_state", iconic_ok(win_state(a.hwnd)), win_state(a.hwnd))
        d.stop()
        time.sleep(0.75)  # let Hook init_thread observe the daemon is gone
        sc.check("daemon_stopped", not d.alive())
        mon = Monitor(a.hwnd, d.pid)
        post_msg(a.hwnd, WM_APP_RESTORE)
        ok = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.5)
        time.sleep(0.5)
        ms = mon.stop()
        sc.data["restore_monitor"] = ms
        sc.check("restore_visible_not_permanently_hidden", ok, win_state(a.hwnd))
        hrest = rig.wait_trace(
            lambda h: h.get("dir") == "restore" and to_i(h.get("hwnd"), 0) == a.hwnd
            and h.get("decision") == "native"
        )
        sc.check("hook_restore_native_daemon_unavailable", hrest and hrest.get("reason") in ("daemon_unavailable", "begin_animation_failed"), hrest)
        # Now minimize while the daemon is unavailable: must also be native and leave no residue.
        post_msg(a.hwnd, WM_APP_MINIMIZE)
        ok2 = wait_until(lambda: iconic_ok(win_state(a.hwnd)), 1.5)
        time.sleep(0.4)
        sc.check("minimize_visible_iconic_native", ok2, win_state(a.hwnd))
        hmin2 = rig.wait_trace(
            lambda h: h.get("dir") == "minimize" and to_i(h.get("hwnd"), 0) == a.hwnd
            and h.get("decision") == "native"
            and h.get("reason") in ("daemon_unavailable", "begin_animation_failed")
        )
        sc.check("hook_minimize_native_daemon_unavailable", hmin2 and hmin2.get("reason") in ("daemon_unavailable", "begin_animation_failed"), hmin2)
        sc.check("no_ghost_after_native_paths", ms["max_ghost"] == 0 and ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("app_alive_end", a.proc.poll() is None)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_rapid_restore(root, bin_dir, out):
    sc = Scenario("rapid_restore")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP Rapid")
        d = rig.start_daemon()
        post_msg(a.hwnd, WM_APP_MINIMIZE); time.sleep(0.72)
        post_msg(a.hwnd, WM_APP_RESTORE); wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.3)
        time.sleep(0.2)
        for i in range(10):
            post_msg(a.hwnd, WM_APP_MINIMIZE)
            time.sleep(0.035)
            post_msg(a.hwnd, WM_APP_RESTORE)
            time.sleep(0.035)
        # Finish on a restore and wait for settle.
        if win_state(a.hwnd)["iconic"]:
            post_msg(a.hwnd, WM_APP_RESTORE)
        mon = Monitor(a.hwnd, d.pid)
        time.sleep(0.25)
        post_msg(a.hwnd, WM_APP_RESTORE)
        ok = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.8)
        time.sleep(0.75)
        ms = mon.stop()
        sc.data["monitor"] = ms
        sc.check("final_visible_cloak0", ok, win_state(a.hwnd))
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("daemon_alive", d.alive())
        sc.check("app_alive", a.proc.poll() is None)
        sc.check("monitor_no_sustained_double", ms["double_visible_span_ms"] <= 20.0, ms)
        hook = rig.hook_traces()
        sc.check("hook_hits_recorded", len(hook) >= 6, [h.get("dir") + ":" + str(h.get("decision")) for h in hook])
        sc.check("no_render_errors", len(read_trace(rig.trace_path)[2]) == 0, read_trace(rig.trace_path)[2])
    finally:
        rig.cleanup()
    return sc.finish()


def sc_window_destroy_during_restore(root, bin_dir, out):
    sc = Scenario("window_destroy_during_restore")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP Destroy")
        d = rig.start_daemon()
        post_msg(a.hwnd, WM_APP_MINIMIZE)
        time.sleep(0.72)
        sc.check("minimize_state", iconic_ok(win_state(a.hwnd)), win_state(a.hwnd))
        mon = Monitor(a.hwnd, d.pid)
        post_msg(a.hwnd, WM_APP_RESTORE)
        # Wait until the daemon has actually presented a visible Ghost (animation started),
        # then destroy the target window mid-animation. HOOKTRACE is written at cleanup end,
        # so the app process may die before that trace line is emitted; verify the daemon-side
        # DEVENT/RTRACE instead.
        started = wait_until(lambda: len(visible_windows_of_pid(d.pid)) > 0, 1.0)
        time.sleep(0.035)
        post_msg(a.hwnd, WM_CLOSE)
        try:
            a.proc.wait(timeout=2.0)
        except Exception:
            pass
        sc.check("app_exited", a.proc.poll() is not None)
        time.sleep(1.0)
        ms = mon.stop()
        sc.data["monitor"] = ms
        sc.check("restore_ghost_started_before_destroy", started, ms)
        sc.check("window_gone", not win_state(a.hwnd)["alive"], win_state(a.hwnd))
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("daemon_alive_after_target_destroyed", d.alive())
        sc.check("no_sustained_double", ms["double_visible_span_ms"] <= 20.0, ms)
        trace_text = open(rig.trace_path, encoding="utf-8", errors="replace").read() if os.path.exists(rig.trace_path) else ""
        sc.check(
            "restore_event_reached_daemon_before_destroy",
            f"dir=restore" in trace_text and f"pid={a.pid}" in trace_text,
            trace_text[-800:],
        )
        sc.data["anims"] = rig.anims()
    finally:
        rig.cleanup()
    return sc.finish()


def sc_multi_window_same_pid(root, bin_dir, out):
    sc = Scenario("multi_window_same_pid")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP MultiPid", second=True)
        h1, h2 = a.hwnd, a.hwnd2
        sc.check("same_pid_two_hwnds", a.pid > 0 and h1 and h2 and h1 != h2, {"pid": a.pid, "h1": h1, "h2": h2})
        d = rig.start_daemon()
        warmup_cycle(rig, a, h1)
        hmin1, st1 = minimize_to_animation(rig, a, h1)
        sc.check("win1_min_hook_hit", is_animate(hmin1) and to_i(hmin1.get("caller_pid")) == a.pid and to_i(hmin1.get("target_pid")) == a.pid, hmin1)
        sc.check("win1_min_state", iconic_ok(st1) and visible_restored(win_state(h2)), {"h1": st1, "h2": win_state(h2)})
        hmin2, st2 = minimize_to_animation(rig, a, h2)
        sc.check("win2_min_hook_hit", is_animate(hmin2) and to_i(hmin2.get("caller_pid")) == a.pid and to_i(hmin2.get("target_pid")) == a.pid, hmin2)
        sc.check("win2_min_state", iconic_ok(st2), st2)
        # Restore hwnd1 while the single cache entry holds hwnd2: must miss by identity and recapture.
        mon1 = Monitor(h1, d.pid)
        post_msg(h1, WM_APP_RESTORE)
        ok1 = wait_until(lambda: visible_restored(win_state(h1)), 1.5)
        time.sleep(0.5)
        ms1 = mon1.stop()
        sc.data["win1_restore_monitor"] = ms1
        sc.check("win1_restore_visible", ok1, win_state(h1))
        hrest1 = rig.last_trace("restore", h1)
        arose1 = wait_anim_for_trace(rig, "restore", hrest1)
        sc.check(
            "win1_restore_cache_miss_hwnd_mismatch",
            arose1 and to_i(arose1.get("cache_hit")) == 0 and arose1.get("cache_miss_reason") == "hwnd_mismatch"
            and to_i(arose1.get("target_pid")) == a.pid and to_f(arose1.get("capture_ms")) > 0,
            arose1,
        )
        sc.check("win1_restore_hook_identity", is_animate(hrest1) and to_i(hrest1.get("caller_pid")) == a.pid and to_i(hrest1.get("target_pid")) == a.pid, hrest1)
        # Restore hwnd2: cache was still hwnd2 (restore does not overwrite cache and hwnd1 restore miss dropped it?).
        mon2 = Monitor(h2, d.pid)
        post_msg(h2, WM_APP_RESTORE)
        ok2 = wait_until(lambda: visible_restored(win_state(h2)), 1.5)
        time.sleep(0.5)
        ms2 = mon2.stop()
        sc.data["win2_restore_monitor"] = ms2
        sc.check("win2_restore_visible", ok2, win_state(h2))
        hrest2 = rig.last_trace("restore", h2)
        arose2 = wait_anim_for_trace(rig, "restore", hrest2)
        sc.data["win2_restore_anim"] = arose2
        sc.check(
            "win2_restore_cache_miss_recorded",
            arose2 and to_i(arose2.get("cache_hit")) == 0
            and arose2.get("cache_miss_reason") in ("no_cache", "hwnd_mismatch", "window_generation_mismatch")
            and to_i(arose2.get("target_pid")) == a.pid,
            arose2,
        )
        sc.check("final_both_visible_cloak0", visible_restored(win_state(h1)) and visible_restored(win_state(h2)), {"h1": win_state(h1), "h2": win_state(h2)})
        sc.check("no_sustained_double", max(ms1["double_visible_span_ms"], ms2["double_visible_span_ms"]) <= 20.0, {"m1": ms1, "m2": ms2})
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
    finally:
        rig.cleanup()
    return sc.finish()


def sc_multi_window_two_pids(root, bin_dir, out):
    sc = Scenario("multi_window_two_pids")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a1 = rig.add_app("Lumen XP TwoA")
        a2 = rig.add_app("Lumen XP TwoB")
        d = rig.start_daemon()
        post_msg(a1.hwnd, WM_APP_MINIMIZE); time.sleep(0.72)
        post_msg(a2.hwnd, WM_APP_MINIMIZE); time.sleep(0.72)
        sc.check("both_iconic", iconic_ok(win_state(a1.hwnd)) and iconic_ok(win_state(a2.hwnd)))
        mon1 = Monitor(a1.hwnd, d.pid)
        post_msg(a1.hwnd, WM_APP_RESTORE)
        ok1 = wait_until(lambda: visible_restored(win_state(a1.hwnd)), 1.5); time.sleep(0.5)
        ms1 = mon1.stop()
        ar1 = rig.wait_anim(lambda r: r.get("kind") == "restore" and to_i(r.get("target_hwnd")) == a1.hwnd)
        sc.check(
            "winA_restore_identity_and_cache_miss",
            ok1 and ar1 and to_i(ar1.get("caller_pid")) == a1.pid and to_i(ar1.get("target_pid")) == a1.pid
            and to_i(ar1.get("cache_hit")) == 0 and ar1.get("cache_miss_reason") == "hwnd_mismatch"
            and to_f(ar1.get("capture_ms")) > 0,
            ar1,
        )
        mon2 = Monitor(a2.hwnd, d.pid)
        post_msg(a2.hwnd, WM_APP_RESTORE)
        ok2 = wait_until(lambda: visible_restored(win_state(a2.hwnd)), 1.5); time.sleep(0.5)
        ms2 = mon2.stop()
        ar2 = rig.wait_anim(lambda r: r.get("kind") == "restore" and to_i(r.get("target_hwnd")) == a2.hwnd)
        sc.check(
            "winB_restore_identity_and_cache_miss_recapture",
            ok2 and ar2 and to_i(ar2.get("caller_pid")) == a2.pid and to_i(ar2.get("target_pid")) == a2.pid
            and to_i(ar2.get("cache_hit")) == 0 and ar2.get("cache_miss_reason") == "no_cache"
            and to_f(ar2.get("capture_ms")) > 0,
            ar2,
        )
        sc.check("both_final_visible", visible_restored(win_state(a1.hwnd)) and visible_restored(win_state(a2.hwnd)))
        sc.check("no_sustained_double", max(ms1["double_visible_span_ms"], ms2["double_visible_span_ms"]) <= 20.0, {"m1": ms1, "m2": ms2})
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("daemon_alive", d.alive())
    finally:
        rig.cleanup()
    return sc.finish()


def sc_same_pid_hwnd_reuse(root, bin_dir, out):
    sc = Scenario("same_pid_hwnd_reuse")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP Reuse")
        d = rig.start_daemon()
        old = a.hwnd
        warmup_cycle(rig, a, old)
        hmin, st_min = minimize_to_animation(rig, a, old)
        sc.check("old_min_state", iconic_ok(st_min), st_min)
        amin = wait_anim_for_trace(rig, "minimize", hmin)
        sc.check("old_min_anim", amin and to_i(amin.get("target_pid")) == a.pid, amin)
        mark = a.log_len()
        post_msg(old, WM_APP_RECREATE)
        new = a.wait_recreated(mark, timeout=2.0)
        sc.check("window_recreated", bool(new), new)
        if not new:
            return sc.finish()
        time.sleep(0.15)
        reuse = new == old
        sc.data["old_hwnd"] = old
        sc.data["new_hwnd"] = new
        sc.data["hwnd_reused"] = reuse
        pid_check = wintypes.DWORD(0)
        user32.GetWindowThreadProcessId(new, ctypes.byref(pid_check))
        sc.check("recreated_same_pid", pid_check.value == a.pid, {"got": pid_check.value, "want": a.pid})
        st_new = win_state(new)
        sc.data["recreated_state"] = st_new
        sc.check("recreated_window_alive", st_new["alive"], st_new)
        if not st_new["iconic"]:
            # WS_MINIMIZE creation did not make it iconic on this OS build; record honestly.
            sc.check("recreated_window_initially_iconic", False, st_new)
            return sc.finish()
        # Restore the new window WITHOUT minimizing it first: the daemon still holds old window's cache.
        mon = Monitor(new, d.pid)
        post_msg(new, WM_APP_RESTORE)
        ok = wait_until(lambda: visible_restored(win_state(new)), 1.6)
        time.sleep(0.5)
        ms = mon.stop()
        sc.data["monitor"] = ms
        sc.check("recreated_window_restored_visible", ok, win_state(new))
        hrest = rig.last_trace("restore", new)
        ar = wait_anim_for_trace(rig, "restore", hrest)
        expected = {"hwnd_mismatch", "window_generation_unavailable"} if reuse else {"hwnd_mismatch"}
        sc.check(
            "reuse_cache_identity_miss_and_recapture",
            ar and to_i(ar.get("cache_hit")) == 0 and ar.get("cache_miss_reason") in expected
            and to_i(ar.get("target_pid")) == a.pid and to_i(ar.get("target_hwnd")) == new
            and to_f(ar.get("capture_ms")) > 0,
            {"anim": ar, "reused": reuse, "expected": sorted(expected)},
        )
        ht = rig.wait_trace(lambda h: h.get("dir") == "restore" and to_i(h.get("hwnd"), 0) == new)
        sc.check("restore_hook_hit_new_hwnd", is_animate(ht) and to_i(ht.get("caller_pid")) == a.pid, ht)
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("daemon_alive", d.alive())
    finally:
        rig.cleanup()
    return sc.finish()


def sc_ttl_expired(root, bin_dir, out):
    sc = Scenario("ttl_expired")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP TTL")
        d = rig.start_daemon(extra_env={"LUMEN_TEST_SNAPSHOT_TTL_MS": "120"})
        post_msg(a.hwnd, WM_APP_MINIMIZE); time.sleep(0.72)
        sc.check("min_state", iconic_ok(win_state(a.hwnd)))
        mon = Monitor(a.hwnd, d.pid)
        post_msg(a.hwnd, WM_APP_RESTORE)
        ok = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.6); time.sleep(0.5)
        ms = mon.stop()
        sc.check("restore_visible", ok, win_state(a.hwnd))
        ar = rig.wait_anim(lambda r: r.get("kind") == "restore")
        sc.check(
            "ttl_cache_miss_and_recapture",
            ar and to_i(ar.get("cache_hit")) == 0 and ar.get("cache_miss_reason") == "ttl_expired"
            and to_i(ar.get("target_pid")) == a.pid and to_f(ar.get("capture_ms")) > 0,
            ar,
        )
        ht = rig.wait_trace(lambda h: h.get("dir") == "restore" and to_i(h.get("hwnd"), 0) == a.hwnd)
        sc.check("restore_hook_hit_animate", is_animate(ht) and to_i(ht.get("caller_pid")) == a.pid, ht)
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("no_sustained_double", ms["double_visible_span_ms"] <= 20.0, ms)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_pre_minimized_no_cache(root, bin_dir, out):
    sc = Scenario("pre_minimized_no_cache")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP PreMin")
        # Minimize before any daemon/Hook exists: native minimize with no minimize snapshot cache.
        post_msg(a.hwnd, WM_APP_MINIMIZE)
        okm = wait_until(lambda: iconic_ok(win_state(a.hwnd)), 1.2)
        sc.check("native_pre_minimize", okm, win_state(a.hwnd))
        d = rig.start_daemon()
        mon = Monitor(a.hwnd, d.pid)
        post_msg(a.hwnd, WM_APP_RESTORE)
        ok = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.6); time.sleep(0.5)
        ms = mon.stop()
        sc.check("restore_visible", ok, win_state(a.hwnd))
        ar = rig.wait_anim(lambda r: r.get("kind") == "restore")
        sc.check(
            "no_cache_fallback_recapture",
            ar and to_i(ar.get("cache_hit")) == 0 and ar.get("cache_miss_reason") == "no_cache"
            and to_i(ar.get("target_pid")) == a.pid and to_f(ar.get("capture_ms")) > 0,
            ar,
        )
        ht = rig.wait_trace(lambda h: h.get("dir") == "restore" and to_i(h.get("hwnd"), 0) == a.hwnd)
        sc.check("hook_restore_hit", is_animate(ht) and to_i(ht.get("caller_pid")) == a.pid, ht)
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
        sc.check("no_sustained_double", ms["double_visible_span_ms"] <= 20.0, ms)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_daemon_restart(root, bin_dir, out):
    sc = Scenario("daemon_restart")
    rig = Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen XP Restart")
        d = rig.start_daemon()
        post_msg(a.hwnd, WM_APP_MINIMIZE); time.sleep(0.72)
        post_msg(a.hwnd, WM_APP_RESTORE); wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.5); time.sleep(0.25)
        handles0 = process_handles(a.pid)
        sc.data["app_handles_before"] = handles0
        sc.data["restarts"] = []
        for i in range(3):
            d.stop()
            time.sleep(0.45)
            d = rig.start_daemon(metrics_name=f"metrics_restart_{i+1}.csv")
            time.sleep(0.55)  # allow Hook init_thread (300 ms loop) to bind to new daemon
            # Verify animation still works after reconnection.
            post_msg(a.hwnd, WM_APP_MINIMIZE); time.sleep(0.72)
            stm = win_state(a.hwnd)
            post_msg(a.hwnd, WM_APP_RESTORE); okr = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.5); time.sleep(0.4)
            an = rig.anims("restore")
            sc.data["restarts"].append({"i": i + 1, "daemon_pid": d.pid, "min": stm, "restore_ok": okr, "restore_anims": len(an)})
            sc.check(f"restart_{i+1}_cycle_ok", iconic_ok(stm) and okr and len(an) >= 1, {"min": stm, "restore_ok": okr, "anims": an[-1:]})
        handles1 = process_handles(a.pid)
        sc.data["app_handles_after"] = handles1
        if handles0 is not None and handles1 is not None:
            sc.check("app_handle_no_growth_across_daemon_restarts", handles1 - handles0 <= 2, {"before": handles0, "after": handles1})
        sc.check("current_daemon_alive", d.alive())
        sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
    finally:
        rig.cleanup()
    return sc.finish()


def sc_uia_helper_unavailable(root, bin_dir, out):
    results = []
    for name, env, expect in [
        ("uia_timeout", {"LUMEN_UIA_HELPER_HANG_MS": "3000"}, "reason=timeout"),
        ("helper_exit", {"LUMEN_UIA_HELPER_EXIT": "1"}, "reason=exit_nonzero"),
    ]:
        sc = Scenario(name)
        rig = Rig(root, bin_dir, out, sc.name)
        try:
            a = rig.add_app(f"Lumen XP {name}")
            d = rig.start_daemon(extra_env=env)
            # Move the cursor OUT of the taskbar so target_for must ask the UIA helper
            # (with the cursor inside the taskbar, target_for uses the cursor fast path and
            # never exercises the UIA failure being claimed by this scenario).
            user32.SetCursorPos(960, 300)
            time.sleep(0.08)
            post_msg(a.hwnd, WM_APP_MINIMIZE)
            wait_until(lambda: iconic_ok(win_state(a.hwnd)), 0.8)
            time.sleep(0.3)
            fail_line = d.log.wait_contains("UIA_HELPER_FAIL", timeout=6.0)
            st_m = win_state(a.hwnd)
            post_msg(a.hwnd, WM_APP_RESTORE)
            ok = wait_until(lambda: visible_restored(win_state(a.hwnd)), 3.0)
            time.sleep(0.5)
            ms = Monitor(a.hwnd, d.pid); time.sleep(0.1); msum = ms.stop()
            sc.data["after_min"] = st_m
            sc.data["after_restore"] = win_state(a.hwnd)
            sc.data["uia_fail_line"] = fail_line
            sc.check("uia_helper_fail_triggered", bool(fail_line) and expect in fail_line, fail_line)
            sc.check("minimize_state_valid", iconic_ok(st_m), st_m)
            sc.check("restore_visible_cloak0", ok and visible_restored(win_state(a.hwnd)), win_state(a.hwnd))
            hmin = rig.wait_trace(lambda h: h.get("dir") == "minimize" and to_i(h.get("caller_pid")) == a.pid, timeout=2.0)
            hrest = rig.wait_trace(lambda h: h.get("dir") == "restore" and to_i(h.get("caller_pid")) == a.pid, timeout=2.0)
            sc.check("hook_hits_min_and_restore", bool(hmin and hrest), {"min": hmin, "rest": hrest})
            sc.check(
                "no_false_animate_on_uia_failure",
                bool(hmin and hrest)
                and hmin.get("decision") in ("failed", "native")
                and hrest.get("decision") in ("failed", "native")
                and hmin.get("presented") == "0"
                and hrest.get("presented") == "0"
                and hmin.get("state") in ("failed", "native_fallback")
                and hrest.get("state") in ("failed", "native_fallback"),
                {"min": hmin, "rest": hrest},
            )
            sc.check("daemon_alive", d.alive())
            sc.check("ghost_no_residue", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
            sc.check("no_sustained_double", msum["double_visible_span_ms"] <= 20.0, msum)
        finally:
            rig.cleanup()
        results.append(sc.finish())
    return results


def sc_gate_timeout_fallback(root, bin_dir, out):
    prior_spikes = []
    for attempt in range(4):
        sc = Scenario("gate_timeout_fallback")
        rig = Rig(root, bin_dir, out, sc.name)
        retry = False
        try:
            a = rig.add_app("Lumen XP GateTimeout")
            d = rig.start_daemon(extra_env={"LUMEN_TEST_DAEMON_DELAY_MS": "220"})
            mon = Monitor(a.hwnd, d.pid)
            post_msg(a.hwnd, WM_APP_MINIMIZE)
            okm = wait_until(lambda: iconic_ok(win_state(a.hwnd)), 0.5)
            time.sleep(0.4)
            ms = mon.stop()
            sc.data["minimize_monitor"] = ms
            ht = rig.wait_trace(lambda h: h.get("dir") == "minimize" and to_i(h.get("hwnd"), 0) == a.hwnd)
            # Under host GDI noise the capture-budget fallback can fire before the gate
            # deadline. It is a valid safe fallback, but this scenario specifically needs to
            # exercise the gate-timeout path, so retry on a fresh isolated attempt.
            if (
                attempt < 3
                and ht
                and ht.get("reason") in ("capture_over_budget", "capture_budget_before_printwindow")
            ):
                prior_spikes.append(
                    {k: ht.get(k) for k in ("reason", "capture_ms", "pw_ms", "total_hold_ms")}
                )
                retry = True
            else:
                sc.data["prior_capture_budget_fallbacks"] = prior_spikes
                sc.check("minimize_native_state_after_gate_timeout", okm and iconic_ok(win_state(a.hwnd)), win_state(a.hwnd))
                sc.check(
                    "hook_gate_timeout_native_fallback",
                    ht and ht.get("decision") == "native_fallback" and ht.get("reason") == "gate_timeout"
                    and to_i(ht.get("caller_pid")) == a.pid and to_i(ht.get("target_pid")) == a.pid,
                    ht,
                )
                th = to_f(ht.get("total_hold_ms")) if ht else 999.0
                sc.data["total_hold_ms"] = th
                # Gate deadline is 70 ms (raised from 34 ms); allow orig minimize + slack.
                sc.check("gate_timeout_total_hold_bounded", th <= 100.0, th)
                an = rig.wait_anim(lambda r: r.get("kind") == "minimize" and to_i(r.get("cancelled")) == 1, timeout=1.5)
                sc.check("daemon_cancelled_after_gate_timeout", an is not None, rig.anims("minimize")[-1:] if rig.anims("minimize") else [])
                sc.check("no_ghost_during_cancelled_animation", ms["max_ghost"] == 0, ms)
                sc.check("ghost_no_residue_after_cancel", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
                # After the cancelled attempt the daemon must remain healthy for a normal restore.
                time.sleep(0.35)
                mon2 = Monitor(a.hwnd, d.pid)
                post_msg(a.hwnd, WM_APP_RESTORE)
                okr = wait_until(lambda: visible_restored(win_state(a.hwnd)), 1.8)
                time.sleep(0.55)
                ms2 = mon2.stop()
                sc.data["restore_monitor"] = ms2
                sc.check("restore_after_cancel_visible_cloak0", okr, win_state(a.hwnd))
                hr = rig.wait_trace(lambda h: h.get("dir") == "restore" and to_i(h.get("hwnd"), 0) == a.hwnd)
                sc.check("restore_hook_hit", bool(hr) and to_i(hr.get("caller_pid")) == a.pid, hr)
                sc.check("restore_no_sustained_double", ms2["double_visible_span_ms"] <= 20.0, ms2)
                sc.check("ghost_no_residue_end", ghost_count(d.pid) == 0, visible_windows_of_pid(d.pid))
                sc.check("daemon_alive_end", d.alive())
        finally:
            rig.cleanup()
        if not retry:
            return sc.finish()
    sc.check("gate_timeout_exercised_after_capture_spikes", False, prior_spikes)
    return sc.finish()


SCENARIOS = [
    ("same_process_cycle", sc_same_process),
    ("external_showwindowasync_restore", lambda r, b, o: _sc_external(r, b, o, "showasync", SW_RESTORE, "restore")),
    ("external_showwindow_restore", lambda r, b, o: _sc_external(r, b, o, "show", SW_RESTORE, "restore")),
    ("external_showwindowasync_minimize", lambda r, b, o: _sc_external(r, b, o, "showasync", SW_MINIMIZE, "minimize")),
    ("external_showwindow_minimize", lambda r, b, o: _sc_external(r, b, o, "show", SW_MINIMIZE, "minimize")),
    ("dwm_cloak_fail", sc_dwm_cloak_fail),
    ("daemon_unavailable", sc_daemon_unavailable),
    ("rapid_restore", sc_rapid_restore),
    ("window_destroy_during_restore", sc_window_destroy_during_restore),
    ("multi_window_same_pid", sc_multi_window_same_pid),
    ("multi_window_two_pids", sc_multi_window_two_pids),
    ("same_pid_hwnd_reuse", sc_same_pid_hwnd_reuse),
    ("ttl_expired", sc_ttl_expired),
    ("pre_minimized_no_cache", sc_pre_minimized_no_cache),
    ("daemon_restart", sc_daemon_restart),
    ("gate_timeout_fallback", sc_gate_timeout_fallback),
]


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--bin-dir", default=None)
    ap.add_argument("--out", required=True)
    ap.add_argument("--only", default=None, help="comma-separated scenario names")
    args = ap.parse_args()
    root = args.root
    bin_dir = args.bin_dir or os.path.join(root, "target", "release")
    os.makedirs(args.out, exist_ok=True)
    only = set(s.strip() for s in args.only.split(",")) if args.only else None
    results = []
    try:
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
        if not only or "uia_helper_unavailable" in only:
            t0 = time.time()
            try:
                rs = sc_uia_helper_unavailable(root, bin_dir, args.out)
            except Exception as e:
                rs = [{"name": "uia_helper_unavailable", "status": "FAIL", "ok": False, "checks": [], "errors": [f"exception: {e!r}"], "data": {}}]
            for r in rs:
                r["elapsed_s"] = round(time.time() - t0, 2)
                results.append(r)
                print(f"SCENARIO {r['name']} status={r['status']} elapsed={r['elapsed_s']}s errors={len(r['errors'])}", flush=True)
                for e in r["errors"][:8]:
                    print("  ERR", e, flush=True)
    finally:
        pass
    not_verified = {
        "name": "explorer_taskbar_real_click",
        "status": "NOT_VERIFIED",
        "reason": "No safe automated access to the real Explorer taskbar UI in this host session; the external-process helper only validates the same cross-process caller branch, not a real taskbar click.",
        "manual_steps": [
            "Run `lumen-launch.exe` (defaults: daemon --inject-explorer --auto-inject) or `lumendockd.exe daemon --inject-explorer --auto-inject`.",
            "Open a normal window (e.g. Notepad), click its minimize button and confirm the window minimizes without a long UI freeze.",
            "Click the window's taskbar button to restore from Explorer: confirm the window is visible once, not stuck hidden/cloaked, and no duplicate Ghost+window is visible.",
            "Repeat with rapid minimize/restore clicks and after killing/restarting the daemon; confirm no permanent hidden window or leftover Ghost.",
            "Optional trace: set LUMEN_TRACE_FILE in the user environment and restart explorer.exe before injecting, then inspect HOOKTRACE caller_role=explorer decision=native reason=cross_process_restore_native.",
        ],
    }
    automated = [r for r in results]
    overall = all(r["ok"] for r in automated)
    summary = {
        "root": root,
        "bin_dir": bin_dir,
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "overall_ok": overall,
        "scenarios_total": len(automated),
        "scenarios_passed": sum(1 for r in automated if r["ok"]),
        "not_verified": [not_verified],
        "results": automated,
    }
    with open(os.path.join(args.out, "cross_process.json"), "w", encoding="utf-8") as f:
        json.dump(summary, f, ensure_ascii=False, indent=2)
    print("SUMMARY", json.dumps({k: summary[k] for k in ("overall_ok", "scenarios_total", "scenarios_passed")}, ensure_ascii=False), flush=True)
    sys.exit(0 if overall else 1)


if __name__ == "__main__":
    main()
