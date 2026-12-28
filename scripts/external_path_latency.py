#!/usr/bin/env python3
"""Measure external-process (caller_pid != target_pid) minimize/restore Hook latency.

Uses the same isolated Rig/helper primitives as anim_cross_process_test.py. This is an
external helper process, NOT real Explorer taskbar automation (real Explorer remains
NOT VERIFIED in this host).
"""
import argparse
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import anim_cross_process_test as B


def main():
    ap = argparse.ArgumentParser()
    ap.add_argument("--root", default=r"G:\Github-Warehouse\Lumen Dock")
    ap.add_argument("--bin-dir", default=None)
    ap.add_argument("--out", required=True)
    ap.add_argument("--cycles", type=int, default=10)
    ap.add_argument("--sync-show", action="store_true", help="also exercise synchronous ShowWindow once")
    args = ap.parse_args()
    root = args.root
    bin_dir = args.bin_dir or os.path.join(root, "target", "release")
    out = os.path.abspath(args.out)
    os.makedirs(out, exist_ok=True)
    rig = B.Rig(root, bin_dir, out, "external_path_latency")
    summary = {"cycles": args.cycles, "external_restore": 0, "external_minimize": 0, "sync_show": 0, "errors": []}
    try:
        a = rig.add_app("Lumen XP Latency")
        h = rig.start_helper(a.hwnd)
        d = rig.start_daemon(helper_pid=h.pid)
        B.warmup_cycle(rig, a)
        B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)) and B.ghost_count(d.pid) == 0, 1.5)
        for i in range(args.cycles):
            # 1) App minimize animation through the Hook, let it complete.
            B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
            okm = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5)
            time.sleep(0.55)
            # 2) External ShowWindowAsync(SW_RESTORE) while no animation is active.
            res_r = h.send("showasync 9")
            okr = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5)
            B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.0)
            time.sleep(0.28)
            # 3) External ShowWindowAsync(SW_MINIMIZE); the window minimizes natively.
            res_m = h.send("showasync 6")
            okmi = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5)
            time.sleep(0.25)
            # 4) App restore through the Hook so the window is ready for the next cycle.
            B.post_msg(a.hwnd, B.WM_APP_RESTORE)
            okrr = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5)
            B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.0)
            time.sleep(0.25)
            if okr:
                summary["external_restore"] += 1
            if okmi:
                summary["external_minimize"] += 1
            if not (okm and okr and okmi and okrr):
                summary["errors"].append({"i": i, "okm": okm, "okr": okr, "okmi": okmi, "okrr": okrr,
                                          "res_m": res_m, "res_r": res_r})
            print(f"CYCLE {i + 1} min={okm} ext_restore={okr} ext_min={okmi} app_restore={okrr}", flush=True)
        if args.sync_show:
            # One synchronous ShowWindow(SW_RESTORE) from outside after a native external minimize.
            res = h.send("show 9")
            ok = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5)
            summary["sync_show"] = 1 if ok else 0
            summary["sync_show_result"] = res
            time.sleep(0.3)
    finally:
        rig.cleanup()
    with open(os.path.join(out, "external_path_latency.json"), "w", encoding="utf-8") as f:
        json.dump(summary, f, ensure_ascii=False, indent=2)
    print("SUMMARY", json.dumps(summary, ensure_ascii=False))
    return 0 if not summary["errors"] and summary["external_restore"] == args.cycles and summary["external_minimize"] == args.cycles else 1


if __name__ == "__main__":
    sys.exit(main())
