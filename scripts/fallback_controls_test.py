#!/usr/bin/env python3
"""Runtime fallback controls regression: tray pause/resume, restart, diagnostics, persistence.

Exercises the lightweight daemon->Hook control block and the tray command paths through
`WM_COMMAND` on the daemon's hidden window (the same command ids the tray menu sends).
Uses an isolated LOCALAPPDATA per scenario so config/trace files never touch the host profile.
"""
import argparse
import json
import os
import sys
import time

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import anim_cross_process_test as B

WM_COMMAND = 0x0111
TRAY_CMD_TOGGLE_ANIMATION = 2
TRAY_CMD_RESTART = 3
TRAY_CMD_TOGGLE_DIAG = 4


def _setup_rig(root, bin_dir, out, name, keep_trace=True):
    rig = B.Rig(root, bin_dir, out, name)
    rig.env["LOCALAPPDATA"] = os.path.join(rig.out, "localappdata")
    if not keep_trace:
        rig.env.pop("LUMEN_TRACE_FILE", None)
        rig.trace_path = None
    return rig


def _suffix(rig):
    return rig.env["LUMEN_TEST_DAEMON_SUFFIX"]


def _config_path(rig):
    return os.path.join(rig.out, "localappdata", "Lumen Dock", f"config-{_suffix(rig)}.ini")


def _diag_trace_path(rig):
    return os.path.join(rig.out, "localappdata", "Lumen Dock", f"trace-{_suffix(rig)}.log")


def _tray_cmd(rig, cmd):
    return B.post_msg(rig.daemon.hwnd, WM_COMMAND, cmd, 0)


def _wait_config(rig, key, value, timeout=2.0):
    path = _config_path(rig)

    def ok():
        try:
            with open(path, encoding="utf-8") as f:
                return f"{key}={value}" in [ln.strip() for ln in f]
        except Exception:
            return False

    return B.wait_until(ok, timeout)


def _wait_log(rig, text, timeout=2.0):
    return B.wait_until(lambda: any(text in ln for ln in rig.daemon.log.snapshot()), timeout)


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


def _paused_native_cycle(rig, a):
    off = _trace_offset(rig)
    anim_before = len(rig.anims("minimize"))
    B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
    iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
    h_min = _wait_hook_trace(
        rig,
        lambda x: x.get("dir") == "minimize"
        and B.to_i(x.get("hwnd"), 0) == a.hwnd
        and x.get("reason") == "animation_paused",
        since=off,
    )
    time.sleep(0.25)
    ghost_min = B.ghost_count(rig.daemon.pid)
    anim_after = len(rig.anims("minimize"))
    off_r = _trace_offset(rig)
    B.post_msg(a.hwnd, B.WM_APP_RESTORE)
    restored = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5, step=0.01)
    h_res = _wait_hook_trace(
        rig,
        lambda x: x.get("dir") == "restore"
        and B.to_i(x.get("hwnd"), 0) == a.hwnd
        and x.get("reason") == "animation_paused",
        since=off_r,
    )
    time.sleep(0.25)
    ghost_res = B.ghost_count(rig.daemon.pid)
    return {
        "min_iconic": iconic,
        "min_hook": h_min,
        "min_ghost": ghost_min,
        "min_anim_delta": anim_after - anim_before,
        "restore_ok": restored,
        "restore_hook": h_res,
        "restore_ghost": ghost_res,
    }


def sc_pause_resume(root, bin_dir, out):
    sc = B.Scenario("pause_resume_toggle")
    rig = _setup_rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Fallback Pause")
        rig.start_daemon()
        warm_ok, restored, wh, _ = _warm_animate(rig, a)
        sc.check("warm_animate", warm_ok and restored, wh)

        off = _trace_offset(rig)
        sc.check("toggle_pause_posted", _tray_cmd(rig, TRAY_CMD_TOGGLE_ANIMATION))
        sc.check("config_paused_persisted", _wait_config(rig, "animation_enabled", "0"))
        sc.check("log_paused", _wait_log(rig, "ANIMATION_ENABLED enabled=0"))

        paused = _paused_native_cycle(rig, a)
        sc.data["paused_cycle"] = paused
        sc.check("paused_minimize_native", paused["min_iconic"] and paused["min_anim_delta"] == 0, paused)
        sc.check("paused_minimize_hook_reason", bool(paused["min_hook"]) and paused["min_hook"].get("decision") == "native", paused["min_hook"])
        sc.check("paused_minimize_no_ghost", paused["min_ghost"] == 0, paused["min_ghost"])
        sc.check("paused_restore_native", paused["restore_ok"], paused)
        sc.check("paused_restore_hook_reason", bool(paused["restore_hook"]) and paused["restore_hook"].get("decision") == "native", paused["restore_hook"])
        sc.check("paused_restore_no_ghost", paused["restore_ghost"] == 0, paused["restore_ghost"])

        sc.check("toggle_resume_posted", _tray_cmd(rig, TRAY_CMD_TOGGLE_ANIMATION))
        sc.check("config_resumed_persisted", _wait_config(rig, "animation_enabled", "1"))
        sc.check("log_resumed", _wait_log(rig, "ANIMATION_ENABLED enabled=1"))
        time.sleep(0.25)
        resume_ok, restored2, rh, _ = _warm_animate(rig, a)
        sc.data["resume_hook"] = rh
        sc.check("resumed_animate", resume_ok and restored2, rh)
        sc.check("ghost_no_residue", B.ghost_count(rig.daemon.pid) == 0, B.visible_windows_of_pid(rig.daemon.pid))
        _ = off
    finally:
        rig.cleanup()
    return sc.finish()


def sc_restart(root, bin_dir, out):
    sc = B.Scenario("restart_dynamic_interaction")
    rig = _setup_rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Fallback Restart")
        rig.start_daemon()
        warm_ok, restored, wh, _ = _warm_animate(rig, a)
        sc.check("warm_animate", warm_ok and restored, wh)

        _tray_cmd(rig, TRAY_CMD_TOGGLE_ANIMATION)
        sc.check("paused_before_restart", _wait_config(rig, "animation_enabled", "0"))
        _tray_cmd(rig, TRAY_CMD_RESTART)
        sc.check("restart_logged", _wait_log(rig, "RESTART_ANIMATION ok=1"))
        sc.check("rearm_logged", _wait_log(rig, "REARM reason=restart"))
        sc.check("restart_reenables_config", _wait_config(rig, "animation_enabled", "1"))
        time.sleep(0.35)
        after_ok, restored2, rh, _ = _warm_animate(rig, a)
        sc.check("animate_after_restart", after_ok and restored2, rh)

        # Restart while a minimize animation is actively rendering: must cancel + clean up.
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
        ghost_seen = B.wait_until(
            lambda: any(((g.get("cloak") or 0) & 1) == 0 for g in B.visible_windows_of_pid(rig.daemon.pid)),
            0.45,
            step=0.005,
        )
        restarted_mid = _tray_cmd(rig, TRAY_CMD_RESTART)
        gone = B.wait_until(lambda: B.ghost_count(rig.daemon.pid) == 0, 1.5, step=0.01)
        time.sleep(0.2)
        st = B.win_state(a.hwnd)
        sc.data["mid_restart"] = {
            "ghost_seen": ghost_seen,
            "restart_posted": restarted_mid,
            "ghost_gone": gone,
            "state": st,
        }
        sc.check("mid_animation_restart_posted", restarted_mid)
        sc.check("mid_animation_ghost_cleaned", gone, st)
        sc.check("mid_animation_window_state_valid", B.iconic_ok(st) or B.visible_restored(st), st)
        restored3 = _restore_clean(rig, a)
        sc.check("restore_after_mid_restart", restored3)
        after2_ok, restored4, rh2, _ = _warm_animate(rig, a)
        sc.check("animate_after_mid_restart", after2_ok and restored4, rh2)
        sc.check("daemon_alive", rig.daemon.alive())
        sc.check("ghost_no_residue", B.ghost_count(rig.daemon.pid) == 0, B.visible_windows_of_pid(rig.daemon.pid))
    finally:
        rig.cleanup()
    return sc.finish()


def sc_diagnostics(root, bin_dir, out):
    sc = B.Scenario("diagnostics_toggle")
    rig = _setup_rig(root, bin_dir, out, sc.name, keep_trace=False)
    try:
        a = rig.add_app("Lumen Fallback Diag")
        rig.start_daemon()
        diag_path = _diag_trace_path(rig)
        sc.check("diag_file_absent_by_default", not os.path.exists(diag_path), diag_path)

        _tray_cmd(rig, TRAY_CMD_TOGGLE_DIAG)
        sc.check("config_diag_on", _wait_config(rig, "diagnostics", "1"))
        sc.check("log_diag_on", _wait_log(rig, "DIAGNOSTICS_ENABLED enabled=1"))
        sc.check("diag_file_created", B.wait_until(lambda: os.path.exists(diag_path), 2.0), diag_path)

        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
        B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
        time.sleep(0.72)
        B.post_msg(a.hwnd, B.WM_APP_RESTORE)
        B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5, step=0.01)
        B.wait_until(lambda: B.ghost_count(rig.daemon.pid) == 0, 1.2)
        time.sleep(0.5)

        def diag_text():
            try:
                with open(diag_path, encoding="utf-8", errors="replace") as f:
                    return f.read()
            except Exception:
                return ""

        B.wait_until(lambda: "HOOKTRACE " in diag_text() and "DEVENT " in diag_text(), 2.5)
        txt = diag_text()
        sc.check("diag_has_hooktrace", "HOOKTRACE " in txt, txt[:300])
        sc.check("diag_has_devent", "DEVENT " in txt, txt[:300])
        sc.check("diag_has_dtail", "DTAIL " in txt, txt[:300])

        _tray_cmd(rig, TRAY_CMD_TOGGLE_DIAG)
        sc.check("config_diag_off", _wait_config(rig, "diagnostics", "0"))
        sc.check("log_diag_off", _wait_log(rig, "DIAGNOSTICS_ENABLED enabled=0"))
        time.sleep(0.9)
        lines_before = len(diag_text().splitlines())
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE)
        B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5, step=0.01)
        time.sleep(0.72)
        B.post_msg(a.hwnd, B.WM_APP_RESTORE)
        restored = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5, step=0.01)
        B.wait_until(lambda: B.ghost_count(rig.daemon.pid) == 0, 1.2)
        time.sleep(0.9)
        lines_after = len(diag_text().splitlines())
        sc.data["diag_lines"] = {"before_off_cycle": lines_before, "after_off_cycle": lines_after}
        sc.check("diag_off_stops_writing", lines_after == lines_before, sc.data["diag_lines"])
        sc.check("animation_still_works_without_diag", restored)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_pause_persists(root, bin_dir, out):
    sc = B.Scenario("pause_persists_across_daemon_restart")
    rig = _setup_rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Fallback Persist")
        rig.start_daemon()
        warm_ok, restored, wh, _ = _warm_animate(rig, a)
        sc.check("warm_animate", warm_ok and restored, wh)

        _tray_cmd(rig, TRAY_CMD_TOGGLE_ANIMATION)
        sc.check("config_paused", _wait_config(rig, "animation_enabled", "0"))
        rig.daemon.stop()
        time.sleep(0.45)
        rig.start_daemon(metrics_name="metrics_restart.csv")
        time.sleep(1.0)  # Hook event-driven reconnect to the new daemon window

        paused = _paused_native_cycle(rig, a)
        sc.data["paused_after_restart"] = paused
        sc.check("paused_survives_restart_minimize", paused["min_iconic"] and paused["min_anim_delta"] == 0, paused)
        sc.check("paused_survives_restart_hook_reason", bool(paused["min_hook"]) and paused["min_hook"].get("reason") == "animation_paused", paused["min_hook"])
        sc.check("paused_survives_restart_restore", paused["restore_ok"], paused)

        _tray_cmd(rig, TRAY_CMD_TOGGLE_ANIMATION)
        sc.check("resumed_after_restart_config", _wait_config(rig, "animation_enabled", "1"))
        time.sleep(0.3)
        resume_ok, restored2, rh, _ = _warm_animate(rig, a)
        sc.check("resumed_after_restart_animate", resume_ok and restored2, rh)
    finally:
        rig.cleanup()
    return sc.finish()


SCENARIOS = [
    ("pause_resume_toggle", sc_pause_resume),
    ("restart_dynamic_interaction", sc_restart),
    ("diagnostics_toggle", sc_diagnostics),
    ("pause_persists_across_daemon_restart", sc_pause_persists),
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
    with open(os.path.join(args.out, "fallback_controls.json"), "w", encoding="utf-8") as f:
        json.dump(summary, f, ensure_ascii=False, indent=2)
    print("SUMMARY", json.dumps({k: summary[k] for k in ("overall_ok", "scenarios_total", "scenarios_passed")}), flush=True)
    sys.exit(0 if overall else 1)


if __name__ == "__main__":
    main()
