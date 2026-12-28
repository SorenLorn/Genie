#!/usr/bin/env python3
"""Formal P1-4 resource / handle test using the real `lumen-launch.exe` defaults.

By default `lumen-launch.exe` starts:
    lumendockd.exe daemon --inject-explorer --auto-inject
with no window and stdio to NUL. This script starts the launcher with no arguments and
captures the daemon's optional diagnostic file (`LUMEN_DIAG_FILE`) to directly verify
`DAEMON_READY`, `TRAY_ICON_OK`, `INJECTED_EXPLORER ok=1`, `AUTO_INJECT_READY ok=1` and
automatic injection of the test app. It then follows the P0 measurement protocol:

  1. Wait the full `--idle-wait-s` (default 600 s) after tray/Explorer Hook readiness.
  2. Idle phase: sample every `--sample-interval-s` (1 s) for `--sample-window-s` (60 s),
     recording Private Working Set / Working Set / Private Bytes / CPU (GetProcessTimes
     single-core %) / GPU Engine / disk IO / threads / handles / GDI / USER.
  3. Animation phase: warm-up + type-probe cycles (unrecorded), then `--cycles` recorded
     real minimize/restore cycles through the auto-injected Hook, with a fast handle/memory
     peak sampler and per-cycle trace verification.
  4. Post phase: wait `--post-wait-s` (10 s) settle, then another 60 s x 1 s window and final
     paired handle-type classification.

Outputs (in `--out`): resource_formal.json, samples_idle.csv, samples_post.csv,
samples.csv, animation_peak_series.json, daemon_diag.log, trace.log, testapp.log.
"""
import argparse
import csv
import ctypes
import json
import math
import os
import re
import statistics
import subprocess
import sys
import threading
import time
import traceback
from ctypes import wintypes

import psutil

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import handle_attribution as ha

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
pdh = ctypes.WinDLL("pdh")
try:
    user32.SetProcessDpiAwarenessContext.argtypes = [ctypes.c_void_p]
    user32.SetProcessDpiAwarenessContext(ctypes.c_void_p((-4) & 0xFFFFFFFFFFFFFFFF))
except Exception:
    pass

WM_CLOSE = 0x0010
WM_APP_MINIMIZE = 0x8001
WM_APP_RESTORE = 0x8002
SW_SHOW = 5
DWMWA_CLOAKED = 14
PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
GR_GDIOBJECTS = 0
GR_USEROBJECTS = 1

user32.PostMessageW.argtypes = [wintypes.HWND, wintypes.UINT, wintypes.WPARAM, wintypes.LPARAM]
user32.PostMessageW.restype = wintypes.BOOL
user32.FindWindowW.argtypes = [wintypes.LPCWSTR, wintypes.LPCWSTR]
user32.FindWindowW.restype = wintypes.HWND
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowThreadProcessId.restype = wintypes.DWORD
user32.IsIconic.argtypes = [wintypes.HWND]
user32.IsIconic.restype = wintypes.BOOL
user32.IsWindowVisible.argtypes = [wintypes.HWND]
user32.IsWindowVisible.restype = wintypes.BOOL
user32.IsWindow.argtypes = [wintypes.HWND]
user32.IsWindow.restype = wintypes.BOOL
user32.SetForegroundWindow.argtypes = [wintypes.HWND]
user32.SetForegroundWindow.restype = wintypes.BOOL
user32.BringWindowToTop.argtypes = [wintypes.HWND]
user32.BringWindowToTop.restype = wintypes.BOOL
user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
user32.ShowWindow.restype = wintypes.BOOL
user32.GetForegroundWindow.restype = wintypes.HWND
user32.AttachThreadInput.argtypes = [wintypes.DWORD, wintypes.DWORD, wintypes.BOOL]
user32.AttachThreadInput.restype = wintypes.BOOL
user32.SetFocus.argtypes = [wintypes.HWND]
user32.SetFocus.restype = wintypes.HWND
user32.SwitchToThisWindow.argtypes = [wintypes.HWND, wintypes.BOOL]
user32.GetGuiResources.argtypes = [wintypes.HANDLE, wintypes.DWORD]
user32.GetGuiResources.restype = wintypes.DWORD
user32.SetCursorPos.argtypes = [ctypes.c_int, ctypes.c_int]
user32.SetCursorPos.restype = wintypes.BOOL
user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.RECT)]
user32.GetWindowRect.restype = wintypes.BOOL
kernel32.GetCurrentThreadId.restype = wintypes.DWORD
kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.GetProcessHandleCount.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
kernel32.GetProcessHandleCount.restype = wintypes.BOOL
kernel32.GetProcessTimes.argtypes = [
    wintypes.HANDLE,
    ctypes.POINTER(wintypes.FILETIME),
    ctypes.POINTER(wintypes.FILETIME),
    ctypes.POINTER(wintypes.FILETIME),
    ctypes.POINTER(wintypes.FILETIME),
]
kernel32.GetProcessTimes.restype = wintypes.BOOL

# ----------------------------------------------------------------- PDH (locale-independent English counters)
PDH_FMT_DOUBLE = 0x00000200
PDH_FMT_NOCAP100 = 0x00008000
PDH_MORE_DATA = 0x800007D2

pdh.PdhOpenQueryW.argtypes = [wintypes.LPCWSTR, ctypes.c_void_p, ctypes.POINTER(ctypes.c_void_p)]
pdh.PdhOpenQueryW.restype = ctypes.c_ulong
pdh.PdhAddEnglishCounterW.argtypes = [
    ctypes.c_void_p,
    wintypes.LPCWSTR,
    ctypes.c_void_p,
    ctypes.POINTER(ctypes.c_void_p),
]
pdh.PdhAddEnglishCounterW.restype = ctypes.c_ulong
pdh.PdhCollectQueryData.argtypes = [ctypes.c_void_p]
pdh.PdhCollectQueryData.restype = ctypes.c_ulong
pdh.PdhGetFormattedCounterValue.argtypes = [
    ctypes.c_void_p,
    wintypes.DWORD,
    ctypes.POINTER(wintypes.DWORD),
    ctypes.c_void_p,
]
pdh.PdhGetFormattedCounterValue.restype = ctypes.c_ulong
pdh.PdhGetFormattedCounterArrayW.argtypes = [
    ctypes.c_void_p,
    wintypes.DWORD,
    ctypes.POINTER(wintypes.DWORD),
    ctypes.POINTER(wintypes.DWORD),
    ctypes.c_void_p,
]
pdh.PdhGetFormattedCounterArrayW.restype = ctypes.c_ulong
pdh.PdhCloseQuery.argtypes = [ctypes.c_void_p]
pdh.PdhCloseQuery.restype = ctypes.c_ulong


class PdhFmtValue(ctypes.Structure):
    class _U(ctypes.Union):
        _fields_ = [
            ("longValue", ctypes.c_long),
            ("doubleValue", ctypes.c_double),
            ("largeValue", ctypes.c_longlong),
        ]

    _anonymous_ = ("u",)
    _fields_ = [("CStatus", wintypes.DWORD), ("u", _U)]


class PdhFmtItemW(ctypes.Structure):
    _fields_ = [("szName", wintypes.LPWSTR), ("FmtValue", PdhFmtValue)]


def pdh_read_array(counter, fmt=PDH_FMT_DOUBLE):
    if not counter:
        return []
    size = wintypes.DWORD(0)
    count = wintypes.DWORD(0)
    hr = pdh.PdhGetFormattedCounterArrayW(counter, fmt, ctypes.byref(size), ctypes.byref(count), None)
    if hr & 0xFFFFFFFF not in (0, PDH_MORE_DATA):
        return []
    alloc = max(int(size.value) + 256, 4096)
    buf = ctypes.create_string_buffer(alloc)
    for _ in range(3):
        size2 = wintypes.DWORD(alloc)
        count2 = wintypes.DWORD(0)
        hr2 = pdh.PdhGetFormattedCounterArrayW(
            counter, fmt, ctypes.byref(size2), ctypes.byref(count2), ctypes.cast(buf, ctypes.c_void_p)
        )
        if hr2 & 0xFFFFFFFF == PDH_MORE_DATA:
            alloc = max(alloc * 2, int(size2.value) + 256)
            buf = ctypes.create_string_buffer(alloc)
            continue
        if hr2 & 0xFFFFFFFF != 0 or count2.value == 0:
            return []
        arr = (PdhFmtItemW * count2.value).from_buffer(buf)
        out = []
        for i in range(count2.value):
            try:
                out.append((arr[i].szName, arr[i].FmtValue.doubleValue, arr[i].FmtValue.CStatus))
            except Exception:
                pass
        return out
    return []


class PdhProcessSession:
    """Per-process PDH query for the P0 English counters + GPU Engine wildcard."""

    def __init__(self, pid, name_hint=None):
        self.pid = int(pid)
        self.name_hint = name_hint
        self.query = ctypes.c_void_p()
        self.counters = {}
        self.gpu_counter = None
        self.instance = None
        self.errors = []
        hr = pdh.PdhOpenQueryW(None, None, ctypes.byref(self.query))
        if hr != 0:
            self.errors.append(f"PdhOpenQueryW hr=0x{hr:08X}")
            self.query = None
            return
        self.instance = self._resolve_instance()
        if not self.instance:
            self.errors.append(f"process instance not found for pid {pid}")
        paths = {}
        if self.instance:
            paths = {
                "working_set_private_bytes": rf"\Process({self.instance})\Working Set - Private",
                "working_set_bytes": rf"\Process({self.instance})\Working Set",
                "private_bytes": rf"\Process({self.instance})\Private Bytes",
                "pdh_cpu_pct": rf"\Process({self.instance})\% Processor Time",
                "pdh_threads": rf"\Process({self.instance})\Thread Count",
                "pdh_handles": rf"\Process({self.instance})\Handle Count",
                "io_write_bytes_sec": rf"\Process({self.instance})\IO Write Bytes/sec",
                "io_read_bytes_sec": rf"\Process({self.instance})\IO Read Bytes/sec",
                "io_data_bytes_sec": rf"\Process({self.instance})\IO Data Bytes/sec",
            }
        for key, path in paths.items():
            c = ctypes.c_void_p()
            hr = pdh.PdhAddEnglishCounterW(self.query, path, None, ctypes.byref(c))
            if hr == 0:
                self.counters[key] = c
            else:
                self.errors.append(f"add {path} hr=0x{hr:08X}")
        c = ctypes.c_void_p()
        hr = pdh.PdhAddEnglishCounterW(self.query, r"\GPU Engine(*)\Utilization Percentage", None, ctypes.byref(c))
        if hr == 0:
            self.gpu_counter = c
        else:
            self.errors.append(f"add GPU Engine hr=0x{hr:08X}")

    def _resolve_instance(self):
        q = ctypes.c_void_p()
        if pdh.PdhOpenQueryW(None, None, ctypes.byref(q)) != 0:
            return None
        try:
            c = ctypes.c_void_p()
            if pdh.PdhAddEnglishCounterW(q, r"\Process(*)\ID Process", None, ctypes.byref(c)) != 0:
                return None
            pdh.PdhCollectQueryData(q)
            items = pdh_read_array(c)
            for name, val, status in items:
                if name and abs(val - self.pid) < 0.5:
                    return name
            return None
        finally:
            pdh.PdhCloseQuery(q)

    def collect(self):
        if not self.query:
            return False
        return pdh.PdhCollectQueryData(self.query) == 0

    def read(self):
        def value(key):
            c = self.counters.get(key)
            if not c:
                return None
            v = PdhFmtValue()
            hr = pdh.PdhGetFormattedCounterValue(c, PDH_FMT_DOUBLE | PDH_FMT_NOCAP100, None, ctypes.byref(v))
            if hr != 0 or v.CStatus not in (0, 1):
                return None
            return float(v.doubleValue)

        out = {k: value(k) for k in (
            "working_set_private_bytes",
            "working_set_bytes",
            "private_bytes",
            "pdh_cpu_pct",
            "pdh_threads",
            "pdh_handles",
            "io_write_bytes_sec",
            "io_read_bytes_sec",
            "io_data_bytes_sec",
        )}
        gpu_total = 0.0
        gpu_engines = 0
        if self.gpu_counter:
            needle = f"pid_{self.pid}_"
            for name, val, status in pdh_read_array(self.gpu_counter):
                if name and needle in name.lower():
                    gpu_total += max(0.0, float(val))
                    gpu_engines += 1
        out["gpu_util_pct"] = round(gpu_total, 4)
        out["gpu_engines"] = gpu_engines
        return out

    def close(self):
        if self.query:
            try:
                pdh.PdhCloseQuery(self.query)
            except Exception:
                pass
            self.query = None


# ----------------------------------------------------------------- helpers
def find_daemon_hwnd(suffix=""):
    return user32.FindWindowW("LumenDockDaemonWnd" + suffix, "LumenDockDaemon" + suffix)


def hwnd_pid(hwnd):
    p = wintypes.DWORD(0)
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
    return p.value


def is_cloaked(hwnd):
    v = wintypes.DWORD(0)
    dwm = ctypes.WinDLL("dwmapi")
    dwm.DwmGetWindowAttribute.argtypes = [wintypes.HWND, wintypes.DWORD, ctypes.c_void_p, wintypes.DWORD]
    dwm.DwmGetWindowAttribute.restype = ctypes.c_long
    hr = dwm.DwmGetWindowAttribute(hwnd, DWMWA_CLOAKED, ctypes.byref(v), ctypes.sizeof(v))
    return v.value if hr == 0 else None


def state(hwnd):
    return {
        "alive": bool(user32.IsWindow(hwnd)),
        "iconic": bool(user32.IsIconic(hwnd)),
        "visible": bool(user32.IsWindowVisible(hwnd)),
        "cloak": is_cloaked(hwnd),
    }


def visible_restored(st):
    return st["alive"] and (not st["iconic"]) and st["visible"] and st["cloak"] == 0


def iconic_ok(st):
    return st["alive"] and st["iconic"] and st["cloak"] == 0


def wait_until(pred, timeout=1.5, step=0.02):
    t0 = time.time()
    while time.time() - t0 < timeout:
        if pred():
            return True
        time.sleep(step)
    return False


def bring_foreground(hwnd):
    try:
        user32.ShowWindow(hwnd, SW_SHOW)
        fg = user32.GetForegroundWindow()
        cur = kernel32.GetCurrentThreadId()
        fg_pid = wintypes.DWORD(0)
        fg_tid = user32.GetWindowThreadProcessId(fg, ctypes.byref(fg_pid)) if fg else 0
        tgt_pid = wintypes.DWORD(0)
        tgt_tid = user32.GetWindowThreadProcessId(hwnd, ctypes.byref(tgt_pid))
        if fg_tid:
            user32.AttachThreadInput(cur, fg_tid, True)
        if tgt_tid:
            user32.AttachThreadInput(cur, tgt_tid, True)
        user32.BringWindowToTop(hwnd)
        user32.SetForegroundWindow(hwnd)
        user32.SetFocus(hwnd)
        if fg_tid:
            user32.AttachThreadInput(cur, fg_tid, False)
        if tgt_tid:
            user32.AttachThreadInput(cur, tgt_tid, False)
        if user32.GetForegroundWindow() != hwnd:
            user32.SwitchToThisWindow(hwnd, True)
        # A real click inside the test window unlocks foreground even when the harness
        # itself was launched from a background process (SetForegroundWindow is otherwise
        # ignored/reverted by Windows and auto-inject receives the wrong foreground hwnd).
        try:
            rc = wintypes.RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rc))
            cx = (rc.left + rc.right) // 2
            cy = (rc.top + rc.bottom) // 2
            user32.SetCursorPos(cx, cy)
            time.sleep(0.03)
            user32.mouse_event(0x0002, 0, 0, 0, 0)
            user32.mouse_event(0x0004, 0, 0, 0, 0)
            time.sleep(0.08)
        except Exception:
            pass
        time.sleep(0.08)
        return user32.GetForegroundWindow() == hwnd
    except Exception:
        return False


def app_has_hook_module(pid):
    try:
        p = psutil.Process(pid)
        for m in p.memory_maps():
            if "lumen_hook.dll" in (m.path or "").lower():
                return True
    except Exception:
        pass
    return False


def process_hook_modules(pid):
    out = []
    try:
        p = psutil.Process(pid)
        for m in p.memory_maps():
            if "lumen_hook.dll" in (m.path or "").lower():
                out.append(m.path)
    except Exception as e:
        return {"error": str(e), "paths": []}
    return {"paths": sorted(set(out))}


def handle_count(pid):
    h = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, int(pid))
    if not h:
        return None
    try:
        c = wintypes.DWORD(0)
        kernel32.GetProcessHandleCount(h, ctypes.byref(c))
        return int(c.value)
    finally:
        kernel32.CloseHandle(h)


def cpu_seconds(pid):
    h = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, int(pid))
    if not h:
        return None
    try:
        creation = wintypes.FILETIME()
        exit_t = wintypes.FILETIME()
        kernel = wintypes.FILETIME()
        user = wintypes.FILETIME()
        if not kernel32.GetProcessTimes(
            h, ctypes.byref(creation), ctypes.byref(exit_t), ctypes.byref(kernel), ctypes.byref(user)
        ):
            return None
        k = (kernel.dwHighDateTime << 32) | kernel.dwLowDateTime
        u = (user.dwHighDateTime << 32) | user.dwLowDateTime
        return (k + u) / 10_000_000.0
    finally:
        kernel32.CloseHandle(h)


def gdi_user(pid):
    h = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, int(pid))
    if not h:
        return None, None
    try:
        return int(user32.GetGuiResources(h, GR_GDIOBJECTS)), int(user32.GetGuiResources(h, GR_USEROBJECTS))
    finally:
        kernel32.CloseHandle(h)


def proc_memory(pid):
    try:
        p = psutil.Process(pid)
        mi = p.memory_info()
        return {
            "psutil_rss_bytes": int(getattr(mi, "rss", 0) or 0),
            "psutil_private_bytes": int(getattr(mi, "private", 0) or 0),
            "psutil_vms_bytes": int(getattr(mi, "vms", 0) or 0),
        }
    except Exception as e:
        return {"error": str(e)}


def proc_basic(pid):
    try:
        p = psutil.Process(pid)
        mi = p.memory_info()
        ct = p.cpu_times()
        return {
            "name": p.name(),
            "threads": p.num_threads(),
            "ws_mb": round(mi.rss / 1048576.0, 3),
            "private_mb": round(getattr(mi, "private", 0) / 1048576.0, 3),
            "cpu_s": round(ct.user + ct.system, 4),
            "handles_fast": handle_count(pid),
            "ppid": p.ppid() if hasattr(p, "ppid") else None,
        }
    except Exception as e:
        return {"error": str(e)}


def helper_pids(start_time):
    out = []
    for p in psutil.process_iter(["pid", "name", "create_time"]):
        try:
            nm = (p.info.get("name") or "").lower()
            if "uia-helper" in nm and (p.info.get("create_time") or 0) >= start_time - 2:
                out.append(p.info["pid"])
        except Exception:
            pass
    return sorted(set(out))


def classify_safe(pid, with_types=True):
    try:
        info = proc_basic(pid)
        if with_types:
            c = ha.classify_process(pid)
            info.update(
                {
                    "handles_before": c.get("handle_count"),
                    "handles_after": c.get("handle_count_after_enum"),
                    "enumerated": c.get("enumerated"),
                    "classify_elapsed_ms": c.get("classify_elapsed_ms"),
                    "types": c.get("types", {}),
                    "categories": c.get("categories", {}),
                    "gdi_objects": c.get("gdi_objects"),
                    "user_objects": c.get("user_objects"),
                    "top_level_windows": c.get("top_level_windows", []),
                }
            )
            hb = info.get("handles_before")
            he = info.get("handles_after")
            en = info.get("enumerated")
            info["handles_classified"] = hb
            info["snapshot_drift_explanation"] = (
                "GetProcessHandleCount (handles_before) and NtQuerySystemInformation(SystemExtendedHandleInformation) "
                f"(enumerated) are two separate OS snapshots ({c.get('classify_elapsed_ms')} ms apart); "
                f"handles_before={hb}, enumerated={en}, handles_after={he}. "
                "Transient per-operation handles (e.g. ETW/IoCompletion/Event) can appear or disappear between "
                "the samples, so handles_before vs enumerated/types_sum may differ by a few entries."
            )
        else:
            info["handles_classified"] = handle_count(pid)
        return info
    except Exception as e:
        return {"pid": pid, "error": str(e), "handles_fast": handle_count(pid)}


def classify_paired(pid):
    info = classify_safe(pid, with_types=True)
    info["types_sum"] = sum((info.get("types") or {}).values())
    types = info.get("types") or {}
    info["non_etw_handles_reference_only"] = sum(v for k, v in types.items() if k != "EtwRegistration")
    return info


def stats(values):
    vals = [float(v) for v in values if v is not None]
    if not vals:
        return None
    s = sorted(vals)

    def pct(p):
        # nearest-rank percentile
        if not s:
            return None
        rank = max(1, math.ceil(p * len(s)))
        return s[min(len(s) - 1, rank - 1)]

    return {
        "n": len(vals),
        "min": round(s[0], 6),
        "mean": round(statistics.fmean(vals), 6),
        "p50": round(pct(0.50), 6),
        "p95": round(pct(0.95), 6),
        "max": round(s[-1], 6),
    }


def parse_trace_slice(path, offset):
    hook = []
    dev = []
    errs = []
    rtrace = []
    dtail = []
    rframe_lines = 0
    if not os.path.exists(path):
        return {"hook": hook, "dev": dev, "errs": errs, "rtrace": rtrace, "dtail": dtail, "rframe": 0}
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            lines = f.readlines()
        for raw in lines[offset:]:
            line = raw.strip()
            if line.startswith("HOOKTRACE "):
                hook.append({m.group(1): m.group(2) for m in re.finditer(r"(\w+)=(\{[^}]*\}|\S+)", line)})
            elif line.startswith("DEVENT "):
                dev.append({m.group(1): m.group(2) for m in re.finditer(r"(\w+)=(\{[^}]*\}|\S+)", line)})
            elif line.startswith("DRENDER_ERR "):
                errs.append(line)
            elif line.startswith("RTRACE "):
                rtrace.append({m.group(1): m.group(2) for m in re.finditer(r"(\w+)=(\{[^}]*\}|\S+)", line)})
            elif line.startswith("DTAIL "):
                dtail.append({m.group(1): m.group(2) for m in re.finditer(r"(\w+)=(\{[^}]*\}|\S+)", line)})
            elif line.startswith("RFRAME "):
                rframe_lines += 1
    except Exception as e:
        errs.append(f"trace read error: {e}")
    return {"hook": hook, "dev": dev, "errs": errs, "rtrace": rtrace, "dtail": dtail, "rframe": rframe_lines}


def trace_line_count(path):
    if not os.path.exists(path):
        return 0
    try:
        with open(path, encoding="utf-8", errors="replace") as f:
            return sum(1 for _ in f)
    except Exception:
        return 0


class AppReader(threading.Thread):
    def __init__(self, pipe, log_path):
        super().__init__(daemon=True)
        self.pipe = pipe
        self.lines = []
        self.f = open(log_path, "w", encoding="utf-8", buffering=1)
        self.start()

    def run(self):
        try:
            for line in iter(self.pipe.readline, ""):
                self.f.write(line)
                self.lines.append(line.rstrip("\r\n"))
        except Exception:
            pass
        finally:
            try:
                self.f.close()
            except Exception:
                pass


class PeakSampler(threading.Thread):
    """Fast handle/memory peak sampler across the animation phase."""

    def __init__(self, daemon_pid, app_pid, start_time, interval=0.012):
        super().__init__(daemon=True)
        self.daemon_pid = daemon_pid
        self.app_pid = app_pid
        self.start_time = start_time
        self.interval = interval
        self.stop_ev = threading.Event()
        self.lock = threading.Lock()
        self.series = []
        self.peak = {
            daemon_pid: {"handles": 0, "t": None, "private_bytes": 0, "ws": 0},
            app_pid: {"handles": 0, "t": None, "private_bytes": 0, "ws": 0},
        }
        self.helper_peak = {}
        self.helper_seen = {}
        self.start()

    def run(self):
        n = 0
        while not self.stop_ev.is_set():
            t = round(time.time() - self.start_time, 3)
            row = {"t": t}
            for name, pid in (("daemon", self.daemon_pid), ("app", self.app_pid)):
                hc = handle_count(pid)
                mem = proc_memory(pid)
                row[name] = hc
                row[name + "_private"] = mem.get("psutil_private_bytes")
                row[name + "_ws"] = mem.get("psutil_rss_bytes")
                with self.lock:
                    pk = self.peak.setdefault(pid, {"handles": 0, "t": None, "private_bytes": 0, "ws": 0})
                    if hc is not None and hc > pk["handles"]:
                        pk["handles"] = hc
                        pk["t"] = t
                    if (mem.get("psutil_private_bytes") or 0) > pk["private_bytes"]:
                        pk["private_bytes"] = mem.get("psutil_private_bytes")
                    if (mem.get("psutil_rss_bytes") or 0) > pk["ws"]:
                        pk["ws"] = mem.get("psutil_rss_bytes")
            n += 1
            if n % 8 == 0:
                for pid in helper_pids(self.start_time):
                    hc = handle_count(pid)
                    with self.lock:
                        if pid not in self.helper_seen:
                            self.helper_seen[pid] = {"first_t": t, "name": "lumen-uia-helper.exe", "first_handles": hc}
                        prev = self.helper_peak.get(pid, {"handles": 0, "t": None})
                        if hc is not None and hc > prev["handles"]:
                            self.helper_peak[pid] = {"handles": hc, "t": t}
            with self.lock:
                self.series.append(row)
            time.sleep(self.interval)

    def stop(self):
        self.stop_ev.set()
        self.join(timeout=1.5)
        with self.lock:
            return {
                "daemon_peak": self.peak.get(self.daemon_pid),
                "app_peak": self.peak.get(self.app_pid),
                "helper_peak": self.helper_peak,
                "helper_seen": self.helper_seen,
                "samples": len(self.series),
                "series": self.series,
            }


# ----------------------------------------------------------------- 1s x 60s sampling
def run_sampling_window(phase_name, pid, sample_window_s, interval_s, start_wall):
    n = max(1, int(round(sample_window_s / interval_s)))
    sess = PdhProcessSession(pid, phase_name)
    rows = []
    sess.collect()
    prev_cpu = cpu_seconds(pid)
    prev_wall = time.monotonic()
    t_window = time.monotonic()
    for i in range(n):
        target = t_window + (i + 1) * interval_s
        while True:
            rem = target - time.monotonic()
            if rem <= 0:
                break
            time.sleep(min(rem, 0.25))
        now_wall = time.monotonic()
        now_cpu = cpu_seconds(pid)
        ok = sess.collect()
        vals = sess.read() if ok else {}
        cpu_pct = None
        if now_cpu is not None and prev_cpu is not None and now_wall > prev_wall:
            cpu_pct = round((now_cpu - prev_cpu) / (now_wall - prev_wall) * 100.0, 6)
        prev_cpu = now_cpu
        prev_wall = now_wall
        mem = proc_memory(pid)
        gdi, user = gdi_user(pid)
        hc = handle_count(pid)

        def mb(key):
            v = vals.get(key)
            return round(v / 1048576.0, 4) if v is not None else None

        row = {
            "phase": phase_name,
            "i": i + 1,
            "elapsed_s": round(time.time() - start_wall, 3),
            "wall_time": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
            "handles": hc,
            "pdh_handles": vals.get("pdh_handles"),
            "working_set_private_mb": mb("working_set_private_bytes"),
            "working_set_mb": mb("working_set_bytes"),
            "private_bytes_mb": mb("private_bytes"),
            "pdh_cpu_pct": round(vals["pdh_cpu_pct"], 4) if vals.get("pdh_cpu_pct") is not None else None,
            "cpu_pct_single_core": cpu_pct,
            "gpu_util_pct": vals.get("gpu_util_pct"),
            "gpu_engines": vals.get("gpu_engines"),
            "io_write_bytes_sec": vals.get("io_write_bytes_sec"),
            "io_read_bytes_sec": vals.get("io_read_bytes_sec"),
            "io_data_bytes_sec": vals.get("io_data_bytes_sec"),
            "threads": vals.get("pdh_threads"),
            "gdi": gdi,
            "user": user,
            "psutil_rss_mb": round(mem.get("psutil_rss_bytes", 0) / 1048576.0, 4) if "psutil_rss_bytes" in mem else None,
            "psutil_private_mb": round(mem.get("psutil_private_bytes", 0) / 1048576.0, 4) if "psutil_private_bytes" in mem else None,
        }
        rows.append(row)
        if not ok:
            break
    sess.close()
    keys = [
        "handles", "working_set_private_mb", "working_set_mb", "private_bytes_mb",
        "cpu_pct_single_core", "pdh_cpu_pct", "gpu_util_pct", "io_write_bytes_sec",
        "io_read_bytes_sec", "io_data_bytes_sec", "threads", "gdi", "user",
        "psutil_rss_mb", "psutil_private_mb",
    ]
    summary = {"samples_expected": n, "samples_collected": len(rows), "stats": {}}
    for k in keys:
        summary["stats"][k] = stats([r.get(k) for r in rows])
    summary["pdh_errors"] = sess.errors
    return rows, summary


def write_csv(path, rows):
    if not rows:
        with open(path, "w", encoding="utf-8", newline="") as f:
            f.write("")
        return
    cols = list(rows[0].keys())
    with open(path, "w", encoding="utf-8", newline="") as f:
        w = csv.DictWriter(f, fieldnames=cols)
        w.writeheader()
        for r in rows:
            w.writerow(r)


def parse_diag_file(path):
    lines = []
    if os.path.exists(path):
        try:
            with open(path, encoding="utf-8", errors="replace") as f:
                lines = [l.strip() for l in f if l.strip()]
        except Exception:
            pass
    return lines


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--bin-dir", default=None)
    ap.add_argument("--out", required=True)
    ap.add_argument("--idle-wait-s", "--idle-s", dest="idle_wait_s", type=float, default=600.0)
    ap.add_argument("--sample-window-s", "--sample-s", dest="sample_window_s", type=float, default=60.0)
    ap.add_argument("--sample-interval-s", type=float, default=1.0)
    ap.add_argument("--post-wait-s", type=float, default=10.0)
    ap.add_argument("--post-window-s", type=float, default=60.0)
    ap.add_argument("--cycles", type=int, default=6)
    ap.add_argument("--tiles", type=int, default=24)
    ap.add_argument("--duration-ms", type=float, default=350.0)
    ap.add_argument("--launcher", default=None)
    args = ap.parse_args()

    root = args.root
    bin_dir = args.bin_dir or os.path.join(root, "target", "release")
    launcher = args.launcher or os.path.join(bin_dir, "lumen-launch.exe")
    daemon_exe = os.path.join(bin_dir, "lumendockd.exe")
    hook_dll = os.path.join(bin_dir, "lumen_hook.dll")
    app_exe = os.path.join(bin_dir, "lumen-test-app.exe")
    for p in (launcher, daemon_exe, hook_dll, app_exe):
        if not os.path.exists(p):
            print("MISSING", p)
            sys.exit(2)
    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)
    trace_path = os.path.join(out, "trace.log")
    diag_path = os.path.join(out, "daemon_diag.log")
    for p in (trace_path, diag_path):
        if os.path.exists(p):
            try:
                os.remove(p)
            except Exception:
                pass
    suffix = f"_formal_{os.getpid()}"
    if find_daemon_hwnd(suffix):
        print("ERROR: another LumenDockDaemonWnd already exists for this suffix")
        sys.exit(3)

    env = os.environ.copy()
    env["LUMEN_TRACE_FILE"] = trace_path
    env["LUMEN_TEST_DAEMON_SUFFIX"] = suffix
    env["LUMEN_DIAG_FILE"] = diag_path
    start_wall = time.time()
    report = {
        "args": vars(args),
        "started_at": time.strftime("%Y-%m-%dT%H:%M:%S%z", time.localtime(start_wall)),
        "launcher": launcher,
        "launcher_default_args": ["daemon", "--inject-explorer", "--auto-inject"],
        "binaries": {},
        "trace_file": trace_path,
        "diag_file": diag_path,
        "errors": [],
        "budget_protocol": {
            "p0_limit_handles": 120,
            "idle_wait_s": args.idle_wait_s,
            "sample_window_s": args.sample_window_s,
            "sample_interval_s": args.sample_interval_s,
            "post_wait_s": args.post_wait_s,
            "post_window_s": args.post_window_s,
            "note": "Original P0: wait 10 min after tray+Explorer Hook ready, then 60s x 1s sample "
                    "for Private Working Set, Private Bytes, CPU, GPU, threads, handles, disk. "
                    "ETW handles are included in the total; no exclusion is applied to the budget.",
        },
    }
    try:
        report["os"] = {
            "platform": sys.platform,
            "windows_build": sys.getwindowsversion().build,
            "python": sys.version.split()[0],
            "psutil": psutil.__version__,
        }
        report["cpu_count"] = psutil.cpu_count()
    except Exception:
        pass
    try:
        import hashlib
        for name, p in (("launcher", launcher), ("daemon", daemon_exe), ("hook_dll", hook_dll), ("test_app", app_exe)):
            with open(p, "rb") as f:
                h = hashlib.sha256(f.read()).hexdigest()
            st = os.stat(p)
            report["binaries"][name] = {"path": p, "size": st.st_size, "mtime": st.st_mtime, "sha256": h}
    except Exception as e:
        report["errors"].append(f"binary hash error: {e}")

    app = None
    app_reader = None
    lp = None
    daemon_pid = None
    daemon_hwnd = None
    app_pid = app_hwnd = None
    seen_helpers = set()
    peak = None
    try:
        # 1) Test app first, then the real default launcher (no arguments).
        app = subprocess.Popen(
            [app_exe, "Lumen Formal Resource"],
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            text=True,
            bufsize=1,
            env=env,
        )
        app_reader = AppReader(app.stdout, os.path.join(out, "testapp.log"))
        t0 = time.time()
        while time.time() - t0 < 4.0 and not app_reader.lines:
            time.sleep(0.03)
        if not app_reader.lines:
            raise RuntimeError("test-app did not print READY")
        ready = app_reader.lines[0]
        kv = dict(tok.split("=", 1) for tok in ready.split()[1:] if "=" in tok)
        app_hwnd = int(kv["hwnd"], 16)
        app_pid = int(kv["pid"])
        report["app"] = {"pid": app_pid, "hwnd": app_hwnd, "ready": ready}

        t_launch = time.time()
        lp = subprocess.Popen([launcher], cwd=bin_dir, env=env)
        report["launcher_pid"] = lp.pid
        t0 = time.time()
        while time.time() - t0 < 8.0:
            daemon_hwnd = find_daemon_hwnd(suffix)
            if daemon_hwnd:
                break
            time.sleep(0.05)
        if not daemon_hwnd:
            raise RuntimeError("daemon window did not appear after lumen-launch.exe")
        daemon_pid = hwnd_pid(daemon_hwnd)
        lp.wait(timeout=5)
        report["launcher_exit_code"] = lp.returncode
        report["daemon"] = {"pid": daemon_pid, "hwnd": daemon_hwnd}

        # 2) Wait for daemon startup diagnostics: tray + explorer injection + auto-inject ready.
        t0 = time.time()
        while time.time() - t0 < 12.0:
            lines = parse_diag_file(diag_path)
            has = lambda needle: any(needle in l for l in lines)
            tray_done = has("TRAY_ICON_OK") or has("TRAY_ICON_FAIL")
            exp_done = has("INJECTED_EXPLORER")
            auto_done = has("AUTO_INJECT_READY")
            if has("DAEMON_READY") and tray_done and exp_done and auto_done:
                break
            time.sleep(0.1)
        time.sleep(0.4)
        diag_lines = parse_diag_file(diag_path)
        has = lambda needle: any(needle in l for l in diag_lines)
        explorer_pid = None
        for l in diag_lines:
            if l.startswith("INJECTED_EXPLORER ok=1 pid="):
                try:
                    explorer_pid = int(l.split("pid=", 1)[1].split()[0])
                except Exception:
                    pass
        startup_diag = {
            "daemon_ready": has("DAEMON_READY"),
            "tray_icon_ok": has("TRAY_ICON_OK"),
            "tray_icon_fail": any("TRAY_ICON_FAIL" in l for l in diag_lines),
            "explorer_injected_ok": any(l.startswith("INJECTED_EXPLORER ok=1 ") for l in diag_lines),
            "explorer_injected_fail": any(l.startswith("INJECTED_EXPLORER ok=0") for l in diag_lines),
            "explorer_pid": explorer_pid,
            "auto_inject_ready": has("AUTO_INJECT_READY ok=1"),
            "raw_startup_lines": diag_lines,
        }
        if explorer_pid:
            startup_diag["explorer_modules"] = process_hook_modules(explorer_pid)
            try:
                startup_diag["explorer_alive"] = psutil.pid_exists(explorer_pid) and psutil.Process(explorer_pid).is_running()
            except Exception:
                startup_diag["explorer_alive"] = psutil.pid_exists(explorer_pid)
        report["startup_diagnostics"] = startup_diag

        # 3) Bring app to foreground so --auto-inject hooks it; wait for module + diag line.
        fg_ok = False
        for _ in range(6):
            fg_ok = bring_foreground(app_hwnd)
            time.sleep(0.45)
            if app_has_hook_module(app_pid):
                break
        injected_ok = app_has_hook_module(app_pid)
        app_modules = process_hook_modules(app_pid)
        auto_injected_line = []
        t0 = time.time()
        while time.time() - t0 < 2.0:
            diag_lines = parse_diag_file(diag_path)
            auto_injected_line = [l for l in diag_lines if l.startswith("AUTO_INJECTED") and f"pid={app_pid}" in l]
            if auto_injected_line or not injected_ok:
                break
            time.sleep(0.05)
        report["foreground_ok"] = fg_ok
        report["hook_module_in_app_before_idle"] = injected_ok
        report["app_hook_modules"] = app_modules
        report["auto_injected_diag_lines"] = auto_injected_line
        if not injected_ok:
            raise RuntimeError("lumen_hook.dll was not auto-injected into the foreground test app")
        try:
            user32.SetCursorPos(536, 1040)
        except Exception:
            pass

        # 4) P0: wait full 10 minutes after ready (tray + Explorer Hook + app injection).
        t_ready = time.time()
        report["ready_wall"] = time.strftime("%Y-%m-%dT%H:%M:%S%z", time.localtime(t_ready))
        wait_start = time.time()
        while True:
            rem = args.idle_wait_s - (time.time() - wait_start)
            if rem <= 0:
                break
            print(f"WAIT idle readiness remaining={rem:.0f}s", flush=True)
            time.sleep(min(rem, 60.0))
        report["idle_wait_elapsed_s"] = round(time.time() - wait_start, 3)

        # 5) Idle window: 60s x 1s, plus paired handle classification before/after window.
        report["idle_phase"] = {}
        report["idle_phase"]["start_classification"] = {
            "daemon": classify_paired(daemon_pid),
            "test_app": classify_paired(app_pid),
        }
        idle_start_wall = time.time()
        idle_rows, idle_summary = run_sampling_window(
            "idle", daemon_pid, args.sample_window_s, args.sample_interval_s, start_wall
        )
        report["idle_phase"]["window"] = idle_summary
        report["idle_phase"]["end_classification"] = {
            "daemon": classify_paired(daemon_pid),
            "test_app": classify_paired(app_pid),
        }
        write_csv(os.path.join(out, "samples_idle.csv"), idle_rows)

        # 6) Animation phase.
        animation = {
            "cycles": [],
            "warmups": [],
            "mid_animation_types_probe": None,
        }
        peak = PeakSampler(daemon_pid, app_pid, start_wall)
        anim_start = time.time()

        def one_cycle(tag, capture_types=False):
            off = trace_line_count(trace_path)
            st0 = state(app_hwnd)
            user32.PostMessageW(app_hwnd, WM_APP_MINIMIZE, 0, 0)
            wait_until(lambda: iconic_ok(state(app_hwnd)), 1.5)
            time.sleep(0.5)
            stm = state(app_hwnd)
            mid_types = None
            if capture_types:
                mid_types = {"daemon": classify_paired(daemon_pid), "test_app": classify_paired(app_pid)}
            user32.PostMessageW(app_hwnd, WM_APP_RESTORE, 0, 0)
            wait_until(lambda: visible_restored(state(app_hwnd)), 1.5)
            wait_until(lambda: len(visible_windows_of_pid_local(daemon_pid)) == 0, 1.0)
            time.sleep(0.25)
            str_ = state(app_hwnd)
            sl = parse_trace_slice(trace_path, off)
            return {
                "tag": tag,
                "before": st0,
                "after_min": stm,
                "after_restore": str_,
                "states_ok": iconic_ok(stm) and visible_restored(str_),
                "trace": sl,
                "mid_types": mid_types,
            }

        # Warm-up until we observe one complete real animated cycle (unrecorded).
        for wi in range(3):
            c = one_cycle(f"warmup_{wi + 1}")
            animation["warmups"].append(c)
            if cycle_has_real_anim(c, app_pid, app_hwnd):
                break
        # One extra unrecorded type-probe cycle (mid-animation classification) so
        # classification overhead never disturbs the recorded measurement cycles.
        probe = one_cycle("type_probe", capture_types=True)
        animation["mid_animation_types_probe"] = {
            "cycle": probe,
            "mid_types": probe["mid_types"],
        }

        # Recorded cycles (no retries; all included in verification denominator).
        for i in range(args.cycles):
            c = one_cycle(f"cycle_{i + 1}")
            animation["cycles"].append(c)
            print(f"ANIM_CYCLE {i + 1} states_ok={c['states_ok']} "
                  f"hook={[(h.get('dir'), h.get('decision'), h.get('reason')) for h in c['trace']['hook']]}",
                  flush=True)
        time.sleep(0.6)
        peak_summary = peak.stop()
        animation["elapsed_s"] = round(time.time() - anim_start, 2)
        animation["peak"] = {k: v for k, v in peak_summary.items() if k != "series"}
        animation["peak"]["daemon_pid"] = daemon_pid
        animation["peak"]["app_pid"] = app_pid
        report["animation_phase"] = animation
        with open(os.path.join(out, "animation_peak_series.json"), "w", encoding="utf-8") as f:
            json.dump(peak_summary["series"], f, ensure_ascii=False)

        # 7) Post phase: settle then 60s x 1s window + final classification.
        t_post_wait = time.time()
        while time.time() - t_post_wait < args.post_wait_s:
            time.sleep(min(0.5, args.post_wait_s - (time.time() - t_post_wait)))
        post_start_wall = time.time()
        post_rows, post_summary = run_sampling_window(
            "post", daemon_pid, args.post_window_s, args.sample_interval_s, start_wall
        )
        report["post_phase"] = {
            "settle_s": args.post_wait_s,
            "window": post_summary,
            "final_classification": {
                "daemon": classify_paired(daemon_pid),
                "test_app": classify_paired(app_pid),
            },
        }
        write_csv(os.path.join(out, "samples_post.csv"), post_rows)
        write_csv(os.path.join(out, "samples.csv"), idle_rows + post_rows)
        report["diag_lines_final"] = parse_diag_file(diag_path)

    except Exception as e:
        report["errors"].append(f"{e!r}\n{traceback.format_exc()}")
        print("ERROR", e, flush=True)
        traceback.print_exc()
    finally:
        try:
            if peak is not None and peak.is_alive():
                peak.stop()
        except Exception:
            pass
        try:
            if app_hwnd:
                user32.PostMessageW(app_hwnd, WM_CLOSE, 0, 0)
        except Exception:
            pass
        time.sleep(0.25)
        if app and app.poll() is None:
            try:
                app.wait(timeout=1.2)
            except Exception:
                pass
        if app and app.poll() is None:
            try:
                app.kill()
            except Exception:
                pass
        if daemon_hwnd:
            try:
                user32.PostMessageW(daemon_hwnd, WM_CLOSE, 0, 0)
            except Exception:
                pass
        time.sleep(0.5)
        if daemon_pid:
            try:
                p = psutil.Process(daemon_pid)
                if p.is_running():
                    p.terminate()
                    p.wait(timeout=2)
            except Exception:
                pass
        for hp in list(seen_helpers) + helper_pids(start_wall):
            try:
                p = psutil.Process(hp)
                if p.is_running():
                    p.terminate()
            except Exception:
                pass

    # ---------------- Summaries / verification / budget ----------------
    daemon_pid_local = daemon_pid
    app_pid_local = app_pid

    def finalize_section(name):
        sec = report.get(name, {})
        if not sec:
            return None
        win = sec.get("window", {})
        return {
            "samples_expected": win.get("samples_expected"),
            "samples_collected": win.get("samples_collected"),
            "stats": win.get("stats"),
            "pdh_errors": win.get("pdh_errors"),
            "start_classification": sec.get("start_classification"),
            "end_classification": sec.get("end_classification"),
            "final_classification": sec.get("final_classification"),
        }

    idle_sum = finalize_section("idle_phase")
    post_sum = finalize_section("post_phase")
    anim_phase = report.get("animation_phase", {})
    # Animation verification: only the recorded cycles count.
    min_hook_anim = []
    rest_hook_anim = []
    min_hook_bad = []
    rest_hook_bad = []
    rtrace_min = rtrace_rest = 0
    dtail_ok = dtail_bad = 0
    states_ok_all = True
    for c in anim_phase.get("cycles", []):
        states_ok_all = states_ok_all and bool(c.get("states_ok"))
        for h in c.get("trace", {}).get("hook", []):
            d = h.get("dir")
            if d == "minimize":
                if h.get("decision") == "animate" and h.get("presented") == "1":
                    min_hook_anim.append(h)
                else:
                    min_hook_bad.append(h)
            elif d == "restore":
                if h.get("decision") == "animate" and h.get("presented") == "1":
                    rest_hook_anim.append(h)
                else:
                    rest_hook_bad.append(h)
        for r in c.get("trace", {}).get("rtrace", []):
            if r.get("dir") == "minimize":
                rtrace_min += 1
            elif r.get("dir") == "restore":
                rtrace_rest += 1
        for d in c.get("trace", {}).get("dtail", []):
            if str(d.get("ok")).lower() == "true":
                dtail_ok += 1
            else:
                dtail_bad += 1
    cycles = args.cycles
    anim_verification = {
        "cycles_requested": cycles,
        "cycles_recorded": len(anim_phase.get("cycles", [])),
        "states_ok_all": states_ok_all,
        "hook_minimize_animate_presented": len(min_hook_anim),
        "hook_restore_animate_presented": len(rest_hook_anim),
        "hook_minimize_non_animate": len(min_hook_bad),
        "hook_restore_non_animate": len(rest_hook_bad),
        "rtrace_minimize": rtrace_min,
        "rtrace_restore": rtrace_rest,
        "dtail_ok": dtail_ok,
        "dtail_fail": dtail_bad,
        "warmup_cycles": len(anim_phase.get("warmups", [])),
        "warmup_real_anim_cycles": sum(1 for c in anim_phase.get("warmups", []) if cycle_has_real_anim(c, app_pid, app_hwnd)),
    }
    report["animation_verification"] = anim_verification

    # Budget evaluation on idle phase (original P0).
    def stat_mean(sec, key):
        if not sec:
            return None
        st = (sec.get("stats") or {}).get(key)
        return st.get("mean") if st else None

    def stat_max(sec, key):
        if not sec:
            return None
        st = (sec.get("stats") or {}).get(key)
        return st.get("max") if st else None

    def stat_p95(sec, key):
        if not sec:
            return None
        st = (sec.get("stats") or {}).get(key)
        return st.get("p95") if st else None

    daemon_final = ((post_sum or {}).get("final_classification") or {}).get("daemon") or {}
    idle_end = ((idle_sum or {}).get("end_classification") or {}).get("daemon") or {}
    peak_h = ((anim_phase.get("peak") or {}).get("daemon_peak") or {}).get("handles")
    peak_priv = ((anim_phase.get("peak") or {}).get("daemon_peak") or {}).get("private_bytes")
    peak_ws = ((anim_phase.get("peak") or {}).get("daemon_peak") or {}).get("ws")
    final_handles_raw = daemon_final.get("handles_before")
    idle_handles_max = stat_max(idle_sum, "handles")
    checks = {
        "idle_pws_mean_le_15mb": {"value": stat_mean(idle_sum, "working_set_private_mb"), "threshold": 15.0, "met": (stat_mean(idle_sum, "working_set_private_mb") or 999) <= 15.0},
        "idle_pws_p95_le_15mb": {"value": stat_p95(idle_sum, "working_set_private_mb"), "threshold": 15.0, "met": (stat_p95(idle_sum, "working_set_private_mb") or 999) <= 15.0},
        "idle_private_bytes_mean_le_20mb": {"value": stat_mean(idle_sum, "private_bytes_mb"), "threshold": 20.0, "met": (stat_mean(idle_sum, "private_bytes_mb") or 999) <= 20.0},
        "idle_working_set_mean_ref_le_40mb": {"value": stat_mean(idle_sum, "working_set_mb"), "threshold": 40.0, "met": (stat_mean(idle_sum, "working_set_mb") or 999) <= 40.0},
        "idle_cpu_mean_le_0p1pct_single_core": {"value": stat_mean(idle_sum, "cpu_pct_single_core"), "threshold": 0.1, "met": (stat_mean(idle_sum, "cpu_pct_single_core") if stat_mean(idle_sum, "cpu_pct_single_core") is not None else 999) <= 0.1},
        "idle_cpu_1s_peak_le_0p5pct": {"value": stat_max(idle_sum, "cpu_pct_single_core"), "threshold": 0.5, "met": (stat_max(idle_sum, "cpu_pct_single_core") if stat_max(idle_sum, "cpu_pct_single_core") is not None else 999) <= 0.5},
        "idle_gpu_mean_lt_0p5pct": {"value": stat_mean(idle_sum, "gpu_util_pct"), "threshold": 0.5, "met": (stat_mean(idle_sum, "gpu_util_pct") if stat_mean(idle_sum, "gpu_util_pct") is not None else 999) < 0.5},
        "idle_threads_max_le_6": {"value": stat_max(idle_sum, "threads"), "threshold": 6, "met": (stat_max(idle_sum, "threads") if stat_max(idle_sum, "threads") is not None else 999) <= 6},
        "idle_disk_write_mean_effectively_zero": {"value": stat_mean(idle_sum, "io_write_bytes_sec"), "threshold": 1024.0, "met": (abs(stat_mean(idle_sum, "io_write_bytes_sec") or 0.0) <= 1024.0)},
        "original_p0_handles_idle_window_max_le_120": {"value": idle_handles_max, "threshold": 120, "met": idle_handles_max is not None and idle_handles_max <= 120},
        "original_p0_handles_idle_end_classified_le_120": {"value": idle_end.get("handles_before"), "threshold": 120, "met": idle_end.get("handles_before") is not None and idle_end.get("handles_before") <= 120},
        "original_p0_handles_animation_peak_le_120": {"value": peak_h, "threshold": 120, "met": peak_h is not None and peak_h <= 120},
        "original_p0_handles_post_final_le_120": {"value": final_handles_raw, "threshold": 120, "met": final_handles_raw is not None and final_handles_raw <= 120},
    }
    report["budget"] = {
        "p0_limit_handles": 120,
        "etw_excluded": False,
        "note": "budget.met uses the original P0 Windows handles <= 120 criterion without excluding ETW; "
                "ETW/non-ETW split is reported for information only and does not change budget.met.",
        "checks": checks,
        "met": all(v["met"] for v in checks.values()),
        "daemon_idle_handles_max": idle_handles_max,
        "daemon_idle_end_handles": idle_end.get("handles_before"),
        "daemon_animation_peak_handles": peak_h,
        "daemon_final_handles": final_handles_raw,
    }
    # Non-ETW reference (information only)
    try:
        idle_types = idle_end.get("types", {})
        final_types = daemon_final.get("types", {})
        report["budget"]["reference_only"] = {
            "idle_etw": idle_types.get("EtwRegistration", 0),
            "idle_non_etw": sum(v for k, v in idle_types.items() if k != "EtwRegistration"),
            "final_etw": final_types.get("EtwRegistration", 0),
            "final_non_etw": sum(v for k, v in final_types.items() if k != "EtwRegistration"),
        }
    except Exception:
        pass

    # Handle attribution drift / consistency report.
    drift_rows = []
    for label, info in (
        ("idle_start_daemon", ((report.get("idle_phase") or {}).get("start_classification") or {}).get("daemon")),
        ("idle_end_daemon", idle_end),
        ("mid_animation_daemon", (((report.get("animation_phase") or {}).get("mid_animation_types_probe") or {}).get("mid_types") or {}).get("daemon")),
        ("post_final_daemon", daemon_final),
    ):
        if not info:
            continue
        drift_rows.append({
            "label": label,
            "handles_before": info.get("handles_before"),
            "enumerated": info.get("enumerated"),
            "types_sum": info.get("types_sum") if info.get("types_sum") is not None else sum((info.get("types") or {}).values()),
            "handles_after": info.get("handles_after"),
            "classify_elapsed_ms": info.get("classify_elapsed_ms"),
            "explanation": info.get("snapshot_drift_explanation"),
        })
    report["handle_classification"] = {
        "idle_end": idle_end,
        "final": daemon_final,
        "drift_rows": drift_rows,
        "explanation": "classify_process calls GetProcessHandleCount, then NtQuerySystemInformation(SystemExtendedHandleInformation), "
                       "then GetProcessHandleCount again. These are distinct OS snapshots; a few transient handles "
                       "(ETW/IoCompletion/Event) can appear or close in between, so enumerated/types_sum may differ "
                       "from handles_before by a small amount. Both the bracketing raw counts and the individual samples are recorded.",
    }
    report["summary"] = {
        "idle": idle_sum,
        "post": post_sum,
        "animation": {
            "elapsed_s": anim_phase.get("elapsed_s"),
            "peak": anim_phase.get("peak"),
            "cycle_states_ok": states_ok_all,
        },
        "daemon": {
            "pid": daemon_pid_local,
            "idle_handles_max": idle_handles_max,
            "idle_end_handles": idle_end.get("handles_before"),
            "animation_peak_handles": peak_h,
            "final_handles": final_handles_raw,
            "animation_peak_private_bytes_mb": round(peak_priv / 1048576.0, 3) if peak_priv else None,
            "animation_peak_ws_mb": round(peak_ws / 1048576.0, 3) if peak_ws else None,
        },
    }

    startup = report.get("startup_diagnostics") or {}
    report["completed_ok"] = (
        len(report["errors"]) == 0
        and bool(startup.get("daemon_ready"))
        and bool(startup.get("tray_icon_ok"))
        and bool(startup.get("explorer_injected_ok"))
        and bool(startup.get("auto_inject_ready"))
        and bool(report.get("foreground_ok"))
        and bool(report.get("hook_module_in_app_before_idle"))
        and bool(report.get("auto_injected_diag_lines"))
        and idle_sum is not None
        and idle_sum.get("samples_collected", 0) >= max(1, int(round(args.sample_window_s / args.sample_interval_s)) - 1)
        and post_sum is not None
        and post_sum.get("samples_collected", 0) >= max(1, int(round(args.post_window_s / args.sample_interval_s)) - 1)
        and anim_verification["hook_minimize_animate_presented"] == cycles
        and anim_verification["hook_restore_animate_presented"] == cycles
        and anim_verification["hook_minimize_non_animate"] == 0
        and anim_verification["hook_restore_non_animate"] == 0
        and anim_verification["rtrace_minimize"] == cycles
        and anim_verification["rtrace_restore"] == cycles
        and anim_verification["dtail_ok"] == 2 * cycles
        and anim_verification["dtail_fail"] == 0
        and bool(anim_verification["states_ok_all"])
    )

    with open(os.path.join(out, "resource_formal.json"), "w", encoding="utf-8") as f:
        json.dump(report, f, ensure_ascii=False, indent=2)
    with open(os.path.join(out, "daemon_handle_types_final.json"), "w", encoding="utf-8") as f:
        json.dump(
            {
                "summary": report["summary"].get("daemon"),
                "idle_end_classification": idle_end,
                "final_classification": daemon_final,
                "mid_animation_types_probe": ((report.get("animation_phase") or {}).get("mid_animation_types_probe")),
                "handle_classification": report.get("handle_classification"),
            },
            f,
            ensure_ascii=False,
            indent=2,
        )
    print(
        "SUMMARY",
        json.dumps(
            {
                "completed_ok": report["completed_ok"],
                "errors": report["errors"][:3],
                "budget_met": report["budget"]["met"],
                "daemon": report["summary"].get("daemon"),
                "animation_verification": anim_verification,
                "startup": {k: startup.get(k) for k in ("daemon_ready", "tray_icon_ok", "explorer_injected_ok", "auto_inject_ready")},
            },
            ensure_ascii=False,
        ),
        flush=True,
    )
    sys.exit(0 if report["completed_ok"] else 1)


def visible_windows_of_pid_local(pid):
    out = []

    def cb(hwnd, _lparam):
        p = wintypes.DWORD(0)
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
        if p.value == pid and user32.IsWindowVisible(hwnd):
            out.append(int(hwnd))
        return True

    EnumProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user32.EnumWindows.argtypes = [EnumProc, wintypes.LPARAM]
    user32.EnumWindows(EnumProc(cb), 0)
    return out


def cycle_has_real_anim(cycle, app_pid, app_hwnd):
    trace = cycle.get("trace", {})
    hmin = [h for h in trace.get("hook", []) if h.get("dir") == "minimize" and h.get("decision") == "animate" and h.get("presented") == "1"]
    hrest = [h for h in trace.get("hook", []) if h.get("dir") == "restore" and h.get("decision") == "animate" and h.get("presented") == "1"]
    rmin = [r for r in trace.get("rtrace", []) if r.get("dir") == "minimize"]
    rrest = [r for r in trace.get("rtrace", []) if r.get("dir") == "restore"]
    return bool(hmin and hrest and rmin and rrest)


if __name__ == "__main__":
    main()
