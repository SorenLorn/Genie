#!/usr/bin/env python3
"""Handle attribution for Lumen Dock processes.

Enumerates a process's kernel handle table via NtQuerySystemInformation(SystemExtendedHandleInformation),
maps every ObjectTypeIndex to the real Windows object type name via NtQueryObject(ObjectTypesInformation),
and also reports GUI/USER/GDI resources plus top-level windows (which are not kernel HANDLEs).

Usage:
  python scripts/handle_attribution.py --pid 1234
  python scripts/handle_attribution.py --exe target/release/lumendockd.exe --args daemon
  python scripts/handle_attribution.py --self-test

The same classify_process() helper is imported by scripts/resource_formal_test.py.
"""
import argparse
import ctypes
import json
import os
import struct
import subprocess
import sys
import time
from ctypes import wintypes

ntdll = ctypes.WinDLL("ntdll")
kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
user32 = ctypes.WinDLL("user32", use_last_error=True)

kernel32.GetCurrentProcess.restype = wintypes.HANDLE
kernel32.OpenProcess.argtypes = [wintypes.DWORD, wintypes.BOOL, wintypes.DWORD]
kernel32.OpenProcess.restype = wintypes.HANDLE
kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
kernel32.CloseHandle.restype = wintypes.BOOL
kernel32.GetProcessHandleCount.argtypes = [wintypes.HANDLE, ctypes.POINTER(wintypes.DWORD)]
kernel32.GetProcessHandleCount.restype = wintypes.BOOL
user32.GetGuiResources.argtypes = [wintypes.HANDLE, wintypes.DWORD]
user32.GetGuiResources.restype = wintypes.DWORD

PROCESS_QUERY_LIMITED_INFORMATION = 0x1000
SYSTEM_EXTENDED_HANDLE_INFORMATION = 64
OBJECT_TYPES_INFORMATION = 3
GR_GDIOBJECTS = 0
GR_USEROBJECTS = 1

CATEGORY_OF_TYPE = {
    "Event": "Event",
    "Mutant": "SyncOther",
    "Semaphore": "SyncOther",
    "Timer": "Timer",
    "IRTimer": "Timer",
    "WaitCompletionPacket": "Timer",
    "Section": "Section/FileMapping",
    "Process": "Process",
    "Thread": "Thread",
    "File": "File",
    "Key": "Registry",
    "ALPC Port": "ALPC",
    "Directory": "Directory",
    "EtwRegistration": "ETW",
    "WindowStation": "WindowStation/Desktop",
    "Desktop": "WindowStation/Desktop",
    "IoCompletion": "IoCompletion",
    "TpWorkerFactory": "ThreadPool",
    "Token": "OtherHandle",
    "Session": "OtherHandle",
}

HandleEntry = type(
    "HANDLE_ENTRY",
    (ctypes.Structure,),
    {
        "_fields_": [
            ("Object", ctypes.c_void_p),
            ("UniqueProcessId", ctypes.c_void_p),
            ("HandleValue", ctypes.c_void_p),
            ("GrantedAccess", wintypes.ULONG),
            ("CreatorBackTraceIndex", wintypes.USHORT),
            ("ObjectTypeIndex", wintypes.USHORT),
            ("HandleAttributes", wintypes.ULONG),
            ("Reserved", wintypes.ULONG),
        ]
    },
)
HandleInfoEx = type(
    "HANDLE_INFO_EX",
    (ctypes.Structure,),
    {
        "_fields_": [
            ("NumberOfHandles", ctypes.c_size_t),
            ("Reserved", ctypes.c_size_t),
            ("Handles", HandleEntry * 1),
        ]
    },
)


def _type_index_map():
    """Returns {object_type_index: object_type_name} via NtQueryObject(ObjectTypesInformation)."""
    size = 1 << 20
    buf = ctypes.create_string_buffer(size)
    base = ctypes.addressof(buf)
    ret = wintypes.ULONG(0)
    st = ntdll.NtQueryObject(wintypes.HANDLE(0), OBJECT_TYPES_INFORMATION, buf, size, ctypes.byref(ret))
    if st != 0 or ret.value < 16:
        return {}
    raw = bytes(buf[: ret.value])
    types = []
    for off in range(8, len(raw) - 16, 8):
        ln, mx = struct.unpack_from("<HH", raw, off)
        ptr = struct.unpack_from("<Q", raw, off + 8)[0]
        if not (2 <= ln <= 64 and ln % 2 == 0 and ln <= mx <= 128):
            continue
        if not (base < ptr < base + len(raw) and ptr + ln <= base + len(raw)):
            continue
        try:
            name = ctypes.wstring_at(ptr, ln // 2)
        except Exception:
            continue
        if all(32 <= ord(c) < 127 for c in name):
            type_idx = struct.unpack_from("<H", raw, off + 0x5A)[0]
            types.append((name, type_idx))
    out = {}
    for name, idx in types:
        # Prefer the canonical object type name; aliases (if any) still map to their index.
        out.setdefault(idx, name)
    return out


def _query_handles(pid):
    size = 1 << 20
    for _ in range(10):
        buf = ctypes.create_string_buffer(size)
        ret = wintypes.ULONG(0)
        st = ntdll.NtQuerySystemInformation(SYSTEM_EXTENDED_HANDLE_INFORMATION, buf, size, ctypes.byref(ret))
        if st == 0:
            info = ctypes.cast(buf, ctypes.POINTER(HandleInfoEx)).contents
            n = info.NumberOfHandles
            arr = ctypes.cast(ctypes.byref(info.Handles), ctypes.POINTER(HandleEntry * n)).contents
            return [h for h in arr if h.UniqueProcessId == pid]
        size *= 2
    raise RuntimeError("NtQuerySystemInformation(SystemExtendedHandleInformation) failed")


def top_level_windows(pid):
    out = []

    class RECT(ctypes.Structure):
        _fields_ = [("left", ctypes.c_long), ("top", ctypes.c_long), ("right", ctypes.c_long), ("bottom", ctypes.c_long)]

    EnumProc = ctypes.WINFUNCTYPE(wintypes.BOOL, wintypes.HWND, wintypes.LPARAM)
    user32.GetWindowThreadProcessId.argtypes = [wintypes.HWND, ctypes.POINTER(wintypes.DWORD)]
    user32.GetClassNameW.argtypes = [wintypes.HWND, wintypes.LPWSTR, ctypes.c_int]
    user32.GetWindowRect.argtypes = [wintypes.HWND, ctypes.POINTER(RECT)]
    user32.IsWindowVisible.argtypes = [wintypes.HWND]
    user32.EnumWindows.argtypes = [EnumProc, wintypes.LPARAM]

    def cb(hwnd, _lparam):
        p = wintypes.DWORD(0)
        user32.GetWindowThreadProcessId(hwnd, ctypes.byref(p))
        if p.value == pid:
            name = ctypes.create_unicode_buffer(256)
            user32.GetClassNameW(hwnd, name, 256)
            rc = RECT()
            user32.GetWindowRect(hwnd, ctypes.byref(rc))
            out.append(
                {
                    "hwnd": int(hwnd),
                    "class": name.value,
                    "visible": bool(user32.IsWindowVisible(hwnd)),
                    "rect": [rc.left, rc.top, rc.right, rc.bottom],
                }
            )
        return True

    user32.EnumWindows(EnumProc(cb), 0)
    return out


def classify_process(pid):
    t0 = time.time()
    h = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, int(pid))
    if not h:
        return {"pid": int(pid), "error": f"OpenProcess failed: {ctypes.get_last_error()}"}
    try:
        hc = wintypes.DWORD(0)
        kernel32.GetProcessHandleCount(h, ctypes.byref(hc))
        gdi = int(user32.GetGuiResources(h, GR_GDIOBJECTS))
        user = int(user32.GetGuiResources(h, GR_USEROBJECTS))
    finally:
        kernel32.CloseHandle(h)

    tmap = _type_index_map()
    entries = _query_handles(int(pid))
    # Re-read the total handle count immediately after enumeration to bracket the
    # NtQuerySystemInformation snapshot (GetProcessHandleCount and the handle-table
    # enumeration are two separate OS snapshots and can differ by transient handles).
    h = kernel32.OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, False, int(pid))
    hc_after = None
    if h:
        try:
            ca = wintypes.DWORD(0)
            if kernel32.GetProcessHandleCount(h, ctypes.byref(ca)):
                hc_after = int(ca.value)
        finally:
            kernel32.CloseHandle(h)
    types = {}
    for e in entries:
        idx = e.ObjectTypeIndex
        name = tmap.get(idx, f"idx{idx}")
        types[name] = types.get(name, 0) + 1
    categories = {}
    for name, cnt in types.items():
        cat = CATEGORY_OF_TYPE.get(name, "OtherHandle")
        categories[cat] = categories.get(cat, 0) + cnt
    return {
        "pid": int(pid),
        "handle_count": int(hc.value),
        "handle_count_after_enum": hc_after,
        "enumerated": len(entries),
        "classify_elapsed_ms": round((time.time() - t0) * 1000.0, 2),
        "types": dict(sorted(types.items(), key=lambda kv: (-kv[1], kv[0]))),
        "categories": dict(sorted(categories.items(), key=lambda kv: (-kv[1], kv[0]))),
        "gdi_objects": gdi,
        "user_objects": user,
        "top_level_windows": top_level_windows(int(pid)),
    }


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--pid", type=int)
    ap.add_argument("--exe")
    ap.add_argument("--args", nargs=argparse.REMAINDER, default=[])
    ap.add_argument("--settle", type=float, default=1.2)
    args = ap.parse_args()
    proc = None
    pid = args.pid
    try:
        if args.exe:
            proc = subprocess.Popen([args.exe] + args.args, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
            pid = proc.pid
            time.sleep(args.settle)
        if not pid:
            ap.error("--pid or --exe is required")
        res = classify_process(pid)
        print(json.dumps(res, ensure_ascii=False, indent=2))
    finally:
        if proc is not None and proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=3)
            except subprocess.TimeoutExpired:
                proc.kill()


if __name__ == "__main__":
    main()
