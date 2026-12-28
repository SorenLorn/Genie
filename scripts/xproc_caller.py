#!/usr/bin/env python3
"""Injected external-process caller for Lumen Dock cross-process regression tests.

The parent starts this script BEFORE the daemon, then passes its PID via `--inject-pid` so
the Hook DLL is loaded into this process. Commands arrive on stdin:
    showasync <SW_*>      e.g. `showasync 9` (SW_RESTORE) or `showasync 6` (SW_MINIMIZE)
    show <SW_*>
    quit
Each call prints one `RESULT pid=<this pid> target_pid=<window pid> ...` line with QPC call
latency. The script itself owns no target window, so caller_pid != target_pid is guaranteed.
"""
import ctypes
import os
import sys
import time
from ctypes import wintypes

user32 = ctypes.WinDLL("user32", use_last_error=True)
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
user32.ShowWindow.argtypes = [wintypes.HWND, ctypes.c_int]
user32.ShowWindow.restype = wintypes.BOOL
user32.ShowWindowAsync.argtypes = [wintypes.HWND, ctypes.c_int]
user32.ShowWindowAsync.restype = wintypes.BOOL
user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
user32.GetWindowThreadProcessId.restype = wintypes.DWORD
qpf = ctypes.c_longlong()
kernel32.QueryPerformanceFrequency(ctypes.byref(qpf))
FREQ = qpf.value or 10_000_000


def qpc():
    v = ctypes.c_longlong()
    kernel32.QueryPerformanceCounter(ctypes.byref(v))
    return v.value


def main():
    hwnd = int(sys.argv[1], 0)
    target_pid = wintypes.DWORD(0)
    user32.GetWindowThreadProcessId(hwnd, ctypes.byref(target_pid))
    my_pid = os.getpid()
    print(f"READY pid={my_pid} target_pid={target_pid.value} hwnd=0x{hwnd:X}", flush=True)
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        if line == "quit":
            break
        parts = line.split()
        if len(parts) != 2 or parts[0] not in ("showasync", "show"):
            print(f"RESULT error=bad_command cmd={line!r}", flush=True)
            continue
        action, cmd_s = parts
        try:
            cmd = int(cmd_s, 0)
            ctypes.set_last_error(0)
            t0 = qpc()
            if action == "showasync":
                ok = user32.ShowWindowAsync(hwnd, cmd)
            else:
                ok = user32.ShowWindow(hwnd, cmd)
            t1 = qpc()
            err = ctypes.get_last_error()
            print(
                f"RESULT pid={my_pid} target_pid={target_pid.value} "
                f"hwnd=0x{hwnd:X} action={action} cmd={cmd} ok={int(bool(ok))} "
                f"call_ms={(t1 - t0) * 1000.0 / FREQ:.3f} lasterr={err}",
                flush=True,
            )
        except Exception as e:
            print(f"RESULT error={e!r}", flush=True)


if __name__ == "__main__":
    main()
