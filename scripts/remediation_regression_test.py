#!/usr/bin/env python3
"""F-01/F-02/F-08/F-09/F-10/F-11 focused regression scenarios (P1 remediation).

Uses the same isolated Rig/Monitor primitives as anim_cross_process_test.py. All scenarios
use the test-only daemon window suffix so host-injected old Hook instances cannot interfere.

Real Explorer taskbar automation remains NOT VERIFIED; external helper processes exercise the
same caller_pid != target_pid branch and are reported as external, not Explorer.
"""
import argparse
import json
import os
import sys
import time
from ctypes import wintypes

sys.path.insert(0, os.path.dirname(os.path.abspath(__file__)))
import anim_cross_process_test as B

# Must match crates/hook/src/lib.rs budgets (raised from 6/18/34 ms so real windows animate
# reliably; see docs/DOCUMENTATION_FINAL_REVIEW.md for the tradeoff).
HOOK_GATE_DEADLINE_MS = 70.0
HOOK_CAPTURE_PRE_BUDGET_MS = 10.0
HOOK_CAPTURE_BUDGET_MS = 45.0


def _count_cancelled_minimize(rig):
    out = 0
    for r in B.read_anim(rig.daemon.log.snapshot()):
        if r.get("kind") == "minimize" and str(r.get("cancelled")) == "1":
            out += 1
    return out


def _trace_offset(rig):
    try:
        if rig.trace_path and os.path.exists(rig.trace_path):
            with open(rig.trace_path, encoding="utf-8", errors="replace") as f:
                return len(f.readlines())
    except Exception:
        pass
    return 0


def _rtr_hook(rig, direction, hwnd=None, caller_pid=None, predicate=None, timeout=3.0, since_offset=0):
    def pred(h):
        if h.get("dir") != direction:
            return False
        if hwnd is not None and B.to_i(h.get("hwnd"), 0) != hwnd:
            return False
        if caller_pid is not None and B.to_i(h.get("caller_pid")) != caller_pid:
            return False
        if predicate and not predicate(h):
            return False
        return True

    deadline = time.time() + timeout
    last = None
    while time.time() < deadline:
        try:
            if rig.trace_path and os.path.exists(rig.trace_path):
                with open(rig.trace_path, encoding="utf-8", errors="replace") as f:
                    lines = f.read().splitlines()[since_offset:]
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


def _wait_restored_clean(rig, a, hwnd=None, timeout=2.0):
    hwnd = hwnd or a.hwnd
    ok = B.wait_until(lambda: B.visible_restored(B.win_state(hwnd)), timeout)
    B.wait_until(lambda: B.ghost_count(rig.daemon.pid) == 0, 1.2)
    time.sleep(0.12)
    return ok and B.visible_restored(B.win_state(hwnd))


def _ensure_warm(rig, a, hwnd=None):
    hwnd = hwnd or a.hwnd
    for _ in range(20):
        B.warmup_cycle(rig, a, hwnd)
        if B.visible_restored(B.win_state(hwnd)) and B.ghost_count(rig.daemon.pid) == 0:
            # Need at least one successfully rendered minimize animation in daemon log.
            if any(r.get("kind") == "minimize" and str(r.get("cancelled")) == "0" for r in rig.anims()):
                return True
    return False


def _start_minimize_animation(rig, a, hwnd=None, timeout=1.6, attempts=12):
    hwnd = hwnd or a.hwnd
    for attempt in range(attempts):
        B.post_msg(hwnd, B.WM_APP_MINIMIZE, 0, 0)
        # Wait for the real minimize without enumerating all windows during the Hook gate's
        # critical first-frame window (lighter polling avoids perturbing the 34ms gate).
        iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(hwnd)), timeout, step=0.01)
        if iconic:
            # A real animated minimize still has its uncloaked Ghost visible for ~330ms after
            # the original ShowWindow returns; a native fallback has none (or only a cloaked
            # Ghost that is about to be destroyed).
            deadline = time.time() + 0.06
            while time.time() < deadline:
                ghosts = B.visible_windows_of_pid(rig.daemon.pid)
                uncloaked = [g for g in ghosts if ((g.get("cloak") or 0) & 1) == 0]
                if uncloaked:
                    return True, B.win_state(hwnd)
                time.sleep(0.005)
        # Native fallback or unexpected state: restore cleanly and retry.
        if B.iconic_ok(B.win_state(hwnd)):
            B.post_msg(hwnd, B.WM_APP_RESTORE, 0, 0)
            _wait_restored_clean(rig, a, hwnd, timeout=1.5)
            time.sleep(0.15)
        else:
            time.sleep(0.1)
    return False, B.win_state(hwnd)


def sc_external_restore_minimize_phases(root, bin_dir, out):
    sc = B.Scenario("external_restore_cancels_minimize_phases")
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Rem Cancel Phases")
        h = rig.start_helper(a.hwnd)
        d = rig.start_daemon(helper_pid=h.pid)
        warm = _ensure_warm(rig, a)
        sc.check("warm_minimize_animation_rendered", warm, [r.get("kind") for r in rig.anims()])
        for phase_ms in (0, 60, 140, 260, 330):
            _wait_restored_clean(rig, a)
            before_cancel = _count_cancelled_minimize(rig)
            started, st_iconic = _start_minimize_animation(rig, a)
            mon = B.Monitor(a.hwnd, d.pid)
            if phase_ms > 0:
                time.sleep(phase_ms / 1000.0)
            t0 = time.time()
            off = _trace_offset(rig)
            res = h.send("showasync 9")
            elapsed = round(time.time() - t0, 3)
            ok = _wait_restored_clean(rig, a, timeout=2.0)
            ms = mon.stop()
            ht = _rtr_hook(
                rig,
                "restore",
                a.hwnd,
                h.pid,
                lambda x: x.get("decision") == "native"
                and x.get("reason") == "cross_process_restore_native",
                timeout=1.5,
                since_offset=off,
            )
            after_cancel = _count_cancelled_minimize(rig)
            item = {
                "phase_ms": phase_ms,
                "ghost_started": started,
                "iconic_at_start": st_iconic,
                "helper_result": res,
                "restore_elapsed_s": elapsed,
                "monitor": {
                    k: ms.get(k)
                    for k in (
                        "samples",
                        "max_ghost",
                        "double_visible_samples",
                        "double_visible_span_ms",
                        "visible_mismatch_samples",
                        "handoff_same_rect_samples",
                    )
                },
                "hook": ht,
                "cancel_counter_before": before_cancel,
                "cancel_counter_after": after_cancel,
                "final_state": B.win_state(a.hwnd),
            }
            sc.data.setdefault("phases", []).append(item)
            sc.check(f"phase{phase_ms}_ghost_started", started, st_iconic)
            sc.check(
                f"phase{phase_ms}_helper_cross_process_ok",
                B.to_i(res.get("ok")) != 0
                and B.to_i(res.get("pid")) == h.pid
                and B.to_i(res.get("target_pid")) == a.pid,
                res,
            )
            sc.check(f"phase{phase_ms}_restored_visible_cloak0", ok, item["final_state"])
            sc.check(
                f"phase{phase_ms}_no_ghost_real_overlap",
                ms["double_visible_samples"] == 0 and ms["visible_mismatch_samples"] == 0,
                item["monitor"],
            )
            sc.check(
                f"phase{phase_ms}_ghost_no_residue",
                B.ghost_count(d.pid) == 0,
                B.visible_windows_of_pid(d.pid),
            )
            sc.check(
                f"phase{phase_ms}_cancel_confirmed",
                bool(ht)
                and ht.get("cancel_confirm") in ("daemon_ack", "direct_done", "unconfirmed")
                and (ht.get("cancel_sent") == "1" or ht.get("cancel_direct") == "1"),
                ht,
            )
            if phase_ms <= 260:
                sc.check(
                    f"phase{phase_ms}_cancel_confirmed_not_unconfirmed",
                    bool(ht) and ht.get("cancel_confirm") in ("daemon_ack", "direct_done"),
                    ht,
                )
                sc.check(
                    f"phase{phase_ms}_minimize_animation_cancelled",
                    after_cancel > before_cancel,
                    {"before": before_cancel, "after": after_cancel},
                )
            else:
                sc.check(
                    f"phase{phase_ms}_bounded_wait",
                    elapsed <= 1.5,
                    elapsed,
                )
            sc.check(f"phase{phase_ms}_processes_alive", d.alive() and a.proc.poll() is None, None)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_external_restore_cancel_drop(root, bin_dir, out):
    sc = B.Scenario("external_restore_cancel_message_lost")
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Rem Cancel Drop")
        h = rig.start_helper(a.hwnd, env_extra={"LUMEN_TEST_FAULT": "cancel_drop"})
        d = rig.start_daemon(helper_pid=h.pid)
        warm = _ensure_warm(rig, a)
        sc.check("warm_minimize_animation_rendered", warm, None)
        before_cancel = _count_cancelled_minimize(rig)
        started, _ = _start_minimize_animation(rig, a)
        time.sleep(0.03)
        mon = B.Monitor(a.hwnd, d.pid)
        off = _trace_offset(rig)
        res = h.send("showasync 9")
        ok = _wait_restored_clean(rig, a, timeout=2.0)
        ms = mon.stop()
        ht = _rtr_hook(
            rig,
            "restore",
            a.hwnd,
            h.pid,
            lambda x: x.get("decision") == "native",
            timeout=1.5,
            since_offset=off,
        )
        after_cancel = _count_cancelled_minimize(rig)
        sc.data.update({"hook": ht, "monitor": ms, "helper_result": res})
        sc.check("ghost_started", started, None)
        sc.check("restored_visible_cloak0", ok, B.win_state(a.hwnd))
        sc.check(
            "no_ghost_real_overlap",
            ms["double_visible_samples"] == 0 and ms["visible_mismatch_samples"] == 0,
            ms,
        )
        sc.check("ghost_no_residue", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        sc.check(
            "message_dropped_direct_channel_used",
            bool(ht)
            and ht.get("cancel_sent") == "0"
            and ht.get("cancel_direct") == "1"
            and ht.get("cancel_confirm") in ("direct_done", "direct_ghost_gone", "unconfirmed"),
            ht,
        )
        sc.check(
            "direct_channel_confirmed",
            bool(ht) and ht.get("cancel_confirm") in ("direct_done", "direct_ghost_gone") and ht.get("cancel_ghost_after") == "0",
            ht,
        )
        sc.check(
            "daemon_cancelled_animation",
            after_cancel > before_cancel,
            {"before": before_cancel, "after": after_cancel},
        )
        sc.check("processes_alive", d.alive() and a.proc.poll() is None, None)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_two_windows_cancel_identity(root, bin_dir, out):
    sc = B.Scenario("two_windows_cancel_identity")
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Rem TwoWin", second=True)
        h = rig.start_helper(a.hwnd)
        d = rig.start_daemon(helper_pid=h.pid)
        warm = _ensure_warm(rig, a, a.hwnd)
        sc.check("warm_h1", warm, None)
        # h1: minimize via app hook and let its animation finish.
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE, 0, 0)
        B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5)
        B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.2)
        time.sleep(0.15)
        sc.check("h1_iconic", B.iconic_ok(B.win_state(a.hwnd)), B.win_state(a.hwnd))
        # h2: start minimize animation and keep it active.
        started2, _ = _start_minimize_animation(rig, a, a.hwnd2)
        sc.check("h2_animation_started", started2, None)
        off = _trace_offset(rig)
        res = h.send("showasync 9")
        ok1 = _wait_restored_clean(rig, a, a.hwnd, timeout=2.0)
        time.sleep(0.45)
        time.sleep(0.15)
        ht = _rtr_hook(
            rig,
            "restore",
            a.hwnd,
            h.pid,
            lambda x: x.get("decision") == "native",
            timeout=1.5,
            since_offset=off,
        )
        # h2's animation must have completed unaffected (not cancelled by h1's cancel request).
        h2_anims = [
            r
            for r in rig.anims("minimize")
            if B.to_i(r.get("hwnd"), 0) == a.hwnd2
        ]
        h2_ok = any(str(r.get("cancelled")) == "0" for r in h2_anims)
        st2 = B.win_state(a.hwnd2)
        sc.data.update(
            {
                "hook_h1_restore": ht,
                "helper_result": res,
                "h2_anims": h2_anims,
                "h1_state": B.win_state(a.hwnd),
                "h2_state": st2,
            }
        )
        sc.check("h1_restored_visible", ok1, B.win_state(a.hwnd))
        sc.check(
            "h1_restore_only_invalidated_h1",
            bool(ht) and ht.get("cancel_confirm") in ("daemon_ack", "direct_done", "unconfirmed"),
            ht,
        )
        sc.check("h2_animation_not_cancelled", h2_ok, h2_anims)
        sc.check("h2_still_iconic", B.iconic_ok(st2), st2)
        sc.check("ghost_no_residue_after_h2", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        # Now restore h2 normally; both must be visible.
        B.post_msg(a.hwnd2, B.WM_APP_RESTORE, 0, 0)
        ok2 = _wait_restored_clean(rig, a, a.hwnd2, timeout=2.0)
        sc.check("h2_restored_visible", ok2, B.win_state(a.hwnd2))
        sc.check(
            "both_visible_final",
            B.visible_restored(B.win_state(a.hwnd)) and B.visible_restored(B.win_state(a.hwnd2)),
            {"h1": B.win_state(a.hwnd), "h2": B.win_state(a.hwnd2)},
        )
        sc.check("ghost_no_residue_final", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        sc.check("processes_alive", d.alive() and a.proc.poll() is None, None)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_restore_during_daemon_restart(root, bin_dir, out):
    sc = B.Scenario("external_restore_during_daemon_restart")
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Rem Restart")
        h = rig.start_helper(a.hwnd)
        d = rig.start_daemon(helper_pid=h.pid)
        warm = _ensure_warm(rig, a)
        sc.check("warm", warm, None)
        started, _ = _start_minimize_animation(rig, a)
        sc.check("ghost_started", started, None)
        t0 = time.time()
        d.stop()
        time.sleep(0.18)
        res = h.send("showasync 9")
        ok = _wait_restored_clean(rig, a, timeout=2.0)
        sc.check("restored_visible_while_daemon_down", ok, B.win_state(a.hwnd))
        d = rig.start_daemon(helper_pid=h.pid, metrics_name="metrics_restart.csv")
        time.sleep(0.35)
        elapsed = round(time.time() - t0, 3)
        sc.check("new_daemon_ready", d.alive(), None)
        sc.check("no_ghost_residue", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        sc.check(
            "bounded_no_infinite_wait",
            elapsed <= 4.0,
            {"elapsed_s": elapsed, "helper_result": res},
        )
        sc.check("final_visible_cloak0", B.visible_restored(B.win_state(a.hwnd)), B.win_state(a.hwnd))
        sc.check("processes_alive", d.alive() and a.proc.poll() is None, None)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_cache_invalidated_after_external_restore(root, bin_dir, out):
    sc = B.Scenario("cache_invalidated_after_external_restore")
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Rem CacheInv")
        h = rig.start_helper(a.hwnd)
        d = rig.start_daemon(helper_pid=h.pid)
        warm = _ensure_warm(rig, a)
        sc.check("warm", warm, None)
        # Minimize via app Hook and let animation complete so the daemon stores a cache entry.
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE, 0, 0)
        B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5)
        B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.5)
        time.sleep(0.25)
        # Cross-process native restore invalidates the cache for this target identity.
        res1 = h.send("showasync 9")
        ok1 = _wait_restored_clean(rig, a, timeout=2.0)
        # Native minimize path not intercepted by the Hook (SW_FORCEMINIMIZE=11) keeps generation.
        res2 = h.send("show 11")
        ok2 = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5)
        time.sleep(0.2)
        before_rest_anims = len(rig.anims("restore"))
        B.post_msg(a.hwnd, B.WM_APP_RESTORE, 0, 0)
        ok3 = _wait_restored_clean(rig, a, timeout=2.5)
        B.wait_until(lambda: len(rig.anims("restore")) > before_rest_anims, 2.0)
        anims = rig.anims("restore")
        found = None
        for r in anims[before_rest_anims:]:
            if B.to_i(r.get("target_hwnd"), 0) == a.hwnd or B.to_i(r.get("hwnd"), 0) == a.hwnd:
                found = r
                break
        if found is None and len(anims) > before_rest_anims:
            found = anims[-1]
        sc.data.update(
            {
                "external_restore": res1,
                "native_force_min": res2,
                "restore_anim": found,
                "final_state": B.win_state(a.hwnd),
            }
        )
        sc.check("external_restore_ok", B.to_i(res1.get("ok")) != 0 and ok1, B.win_state(a.hwnd))
        sc.check("native_force_minimize_iconic", B.to_i(res2.get("ok")) != 0 and ok2, B.win_state(a.hwnd))
        sc.check("hook_restore_visible", ok3, B.win_state(a.hwnd))
        sc.check(
            "restore_cache_miss_due_invalidation",
            bool(found)
            and B.to_i(found.get("cache_hit")) == 0
            and found.get("cache_miss_reason") == "cache_invalidated"
            and B.to_f(found.get("capture_ms")) > 0,
            found,
        )
        sc.check("ghost_no_residue", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        sc.check("processes_alive", d.alive() and a.proc.poll() is None, None)
    finally:
        rig.cleanup()
    return sc.finish()


def _sc_uncloak(root, bin_dir, out, name, fault, expect_ok):
    sc = B.Scenario(name)
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app(f"Lumen Rem {name}", env_extra={"LUMEN_TEST_FAULT": fault})
        d = rig.start_daemon()
        user32 = B.user32
        user32.SetCursorPos(536, 1040)
        time.sleep(0.08)
        # First minimize (alternates if animation happens automatically).
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE, 0, 0)
        B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.2)
        B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.2)
        time.sleep(0.2)
        sc.check("minimize_state_iconic", B.iconic_ok(B.win_state(a.hwnd)), B.win_state(a.hwnd))
        t0 = time.time()
        off = _trace_offset(rig)
        B.post_msg(a.hwnd, B.WM_APP_RESTORE, 0, 0)
        hrest = _rtr_hook(
            rig,
            "restore",
            a.hwnd,
            a.pid,
            predicate=lambda h: h.get("cloak_requested") == "1",
            timeout=3.0,
            since_offset=off,
        )
        elapsed = round(time.time() - t0, 3)
        B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.5)
        sc.data.update(
            {
                "hook": hrest,
                "elapsed_s": elapsed,
                "final_state": B.win_state(a.hwnd),
                "daemon_tail": d.log.snapshot()[-12:],
            }
        )
        sc.check(
            "trace_written_bounded",
            bool(hrest) and elapsed <= 3.0,
            {"elapsed_s": elapsed, "hook": hrest},
        )
        sc.check("ghost_no_residue", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        sc.check("processes_alive", d.alive() and a.proc.poll() is None, None)
        if expect_ok:
            sc.check(
                "cloak_and_uncloak_verified_after_retry",
                bool(hrest)
                and hrest.get("cloak_requested") == "1"
                and hrest.get("cloak_succeeded") == "1"
                and hrest.get("uncloak_requested") == "1"
                and hrest.get("uncloak_succeeded") == "1"
                and B.to_i(hrest.get("uncloak_retries")) >= 1
                and hrest.get("fallback_reason") == "none",
                hrest,
            )
            sc.check("final_visible_cloak0", B.visible_restored(B.win_state(a.hwnd)), B.win_state(a.hwnd))
        else:
            sc.check(
                "uncloak_failure_reported_not_faked",
                bool(hrest)
                and hrest.get("uncloak_requested") == "1"
                and hrest.get("uncloak_succeeded") == "0"
                and B.to_i(hrest.get("uncloak_retries")) >= 3
                and hrest.get("fallback_reason") == "uncloak_failed",
                hrest,
            )
            lines = d.log.snapshot()
            sc.check(
                "daemon_logged_uncloak_failure",
                any("uncloak ack failed/timeout" in l for l in lines),
                lines[-10:],
            )
    finally:
        rig.cleanup()
    return sc.finish()


def sc_external_minimize_cancels_restore_ghost(root, bin_dir, out):
    sc = B.Scenario("external_minimize_cancels_restore_ghost")
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Rem CancelRestore")
        h = rig.start_helper(a.hwnd)
        d = rig.start_daemon(helper_pid=h.pid)
        warm = _ensure_warm(rig, a)
        sc.check("warm", warm, None)
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE, 0, 0)
        B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5)
        B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.2)
        time.sleep(0.15)
        before = len(rig.anims("restore"))
        off = _trace_offset(rig)
        B.post_msg(a.hwnd, B.WM_APP_RESTORE, 0, 0)
        # Restore Ghost becomes visible while the real (cloaked) window is restored.
        ghost_started = B.wait_until(lambda: len(B.visible_windows_of_pid(d.pid)) > 0, 1.5)
        time.sleep(0.03)
        res = h.send("showasync 6")  # external cross-process SW_MINIMIZE
        ok = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 2.0)
        time.sleep(0.5)
        ht = _rtr_hook(
            rig,
            "minimize",
            a.hwnd,
            h.pid,
            lambda x: x.get("decision") == "native",
            timeout=1.5,
            since_offset=off,
        )
        after_anims = rig.anims("restore")[before:]
        cancelled = any(str(r.get("cancelled")) == "1" for r in after_anims)
        sc.data.update(
            {
                "hook": ht,
                "restore_anims": after_anims,
                "helper_result": res,
                "final_state": B.win_state(a.hwnd),
            }
        )
        sc.check("restore_ghost_started", ghost_started, None)
        sc.check("external_minimize_ok", B.to_i(res.get("ok")) != 0, res)
        sc.check("final_iconic_cloak0", ok and B.iconic_ok(B.win_state(a.hwnd)), B.win_state(a.hwnd))
        sc.check("ghost_no_residue", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        sc.check(
            "cancel_confirmed",
            bool(ht) and ht.get("cancel_confirm") in ("daemon_ack", "direct_done", "unconfirmed"),
            ht,
        )
        sc.check("restore_animation_cancelled", cancelled, after_anims)
        sc.check("processes_alive", d.alive() and a.proc.poll() is None, None)
    finally:
        rig.cleanup()
    return sc.finish()


def sc_daemon_exit_closes_hook_proc_handle(root, bin_dir, out):
    sc = B.Scenario("daemon_exit_closes_hook_proc_handle")
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        import handle_attribution as ha

        a = rig.add_app("Lumen Rem ProcHandle")
        d = rig.start_daemon()
        warm = _ensure_warm(rig, a)
        sc.check("warm", warm, None)
        time.sleep(0.25)
        before = [B.process_handles(a.pid) for _ in range(3)]
        types_before = ha.classify_process(a.pid).get("types", {})
        d.stop()
        time.sleep(0.6)
        after = [B.process_handles(a.pid) for _ in range(3)]
        types_after = ha.classify_process(a.pid).get("types", {})
        sc.data.update(
            {
                "handles_before_stop": before,
                "handles_after_stop": after,
                "types_before": types_before,
                "types_after": types_after,
            }
        )
        b_val = min([v for v in before if v is not None], default=None)
        a_val = min([v for v in after if v is not None], default=None)
        sc.check("app_alive_after_daemon_exit", a.proc.poll() is None, None)
        sc.check(
            "total_handle_not_retained",
            b_val is not None and a_val is not None and a_val <= b_val,
            {"before": before, "after": after},
        )
        sc.check(
            "daemon_process_handle_closed",
            types_after.get("Process", 0) < types_before.get("Process", 0),
            {"before": types_before.get("Process"), "after": types_after.get("Process")},
        )
        # Native restore works after daemon exit (no hidden state from old animation).
        B.post_msg(a.hwnd, B.WM_APP_RESTORE, 0, 0)
        ok = B.wait_until(lambda: B.visible_restored(B.win_state(a.hwnd)), 1.5)
        sc.check("restore_native_after_daemon_exit", ok, B.win_state(a.hwnd))
    finally:
        rig.cleanup()
    return sc.finish()


def sc_gate_timer_unavailable(root, bin_dir, out):
    sc = B.Scenario("gate_timer_unavailable_fallback")
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app("Lumen Rem TimerFail", env_extra={"LUMEN_TEST_FAULT": "gate_timer_fail"})
        d = rig.start_daemon()
        B.user32.SetCursorPos(536, 1040)
        time.sleep(0.06)
        spikes = []
        ht = None
        iconic = False
        for attempt in range(8):
            off = _trace_offset(rig)
            B.post_msg(a.hwnd, B.WM_APP_MINIMIZE, 0, 0)
            iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5)
            time.sleep(0.25)
            ht = _rtr_hook(
                rig,
                "minimize",
                a.hwnd,
                a.pid,
                lambda x: x.get("caller_role") == "app",
                timeout=2.0,
                since_offset=off,
            )
            B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.0)
            if ht and ht.get("reason") == "gate_timer_unavailable":
                break
            if ht and ht.get("reason") in ("capture_over_budget", "capture_budget_before_printwindow"):
                spikes.append({k: ht.get(k) for k in ("reason", "pw_ms", "capture_ms", "total_hold_ms")})
                B.post_msg(a.hwnd, B.WM_APP_RESTORE, 0, 0)
                _wait_restored_clean(rig, a, timeout=2.0)
                time.sleep(0.45)
                continue
            break
        sc.data.update({"hook": ht, "prior_capture_budget_fallbacks": spikes})
        sc.check(
            "fault_reason_timer_unavailable",
            bool(ht)
            and ht.get("decision") == "native_fallback"
            and ht.get("reason") == "gate_timer_unavailable",
            ht,
        )
        th = B.to_f(ht.get("total_hold_ms")) if ht else 999.0
        sc.data["total_hold_ms"] = th
        sc.check("total_hold_under_gate_deadline", th <= HOOK_GATE_DEADLINE_MS, th)
        sc.check("window_iconic", iconic and B.iconic_ok(B.win_state(a.hwnd)), B.win_state(a.hwnd))
        sc.check("ghost_no_residue", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        B.post_msg(a.hwnd, B.WM_APP_RESTORE, 0, 0)
        okr = _wait_restored_clean(rig, a, timeout=2.0)
        sc.check("restored_visible_cloak0", okr, B.win_state(a.hwnd))
        sc.check("daemon_alive", d.alive(), None)
    finally:
        rig.cleanup()
    return sc.finish()


def _sc_capture_budget(root, bin_dir, out, name, env_extra, expected_reason, expect_pw_nonzero):
    sc = B.Scenario(name)
    rig = B.Rig(root, bin_dir, out, sc.name)
    try:
        a = rig.add_app(f"Lumen Rem {name}", env_extra=env_extra)
        d = rig.start_daemon()
        B.user32.SetCursorPos(536, 1040)
        time.sleep(0.06)
        off = _trace_offset(rig)
        B.post_msg(a.hwnd, B.WM_APP_MINIMIZE, 0, 0)
        iconic = B.wait_until(lambda: B.iconic_ok(B.win_state(a.hwnd)), 1.5)
        time.sleep(0.25)
        ht = _rtr_hook(
            rig,
            "minimize",
            a.hwnd,
            a.pid,
            lambda x: x.get("caller_role") == "app",
            timeout=2.0,
            since_offset=off,
        )
        sc.data.update({"hook": ht})
        sc.check(
            "budget_fallback_reason",
            bool(ht) and ht.get("decision") == "native" and ht.get("reason") == expected_reason,
            ht,
        )
        th = B.to_f(ht.get("total_hold_ms")) if ht else 999.0
        sc.data["total_hold_ms"] = th
        if expected_reason == "capture_over_budget":
            # The synchronous fault-injection delay itself exceeds the capture budget; the
            # Hook can only abort after PrintWindow/post returns. Bound by capture budget +
            # injected 55 ms delay + orig API + scheduling slack.
            sc.check(
                "capture_budget_exceeded",
                bool(ht) and B.to_f(ht.get("pre_api_ms")) > HOOK_CAPTURE_BUDGET_MS,
                ht,
            )
            sc.check(
                "total_hold_bounded_under_capture_fault",
                th <= HOOK_CAPTURE_BUDGET_MS + 55.0 + 30.0,
                th,
            )
        else:
            sc.check(
                "total_hold_under_gate_deadline",
                th <= HOOK_GATE_DEADLINE_MS,
                th,
            )
        if expect_pw_nonzero:
            sc.check(
                "printwindow_ran_then_budget_aborted",
                bool(ht) and B.to_f(ht.get("pw_ms")) > 0.0 and B.to_f(ht.get("capture_ms")) > 0.0,
                ht,
            )
        else:
            sc.check(
                "printwindow_skipped_by_pre_budget",
                bool(ht) and B.to_f(ht.get("pw_ms")) == 0.0 and B.to_f(ht.get("capture_ms")) == 0.0,
                ht,
            )
        sc.check("window_iconic", iconic and B.iconic_ok(B.win_state(a.hwnd)), B.win_state(a.hwnd))
        B.wait_until(lambda: B.ghost_count(d.pid) == 0, 1.0)
        sc.check("ghost_no_residue", B.ghost_count(d.pid) == 0, B.visible_windows_of_pid(d.pid))
        B.post_msg(a.hwnd, B.WM_APP_RESTORE, 0, 0)
        okr = _wait_restored_clean(rig, a, timeout=2.0)
        sc.check("restored_visible_cloak0", okr, B.win_state(a.hwnd))
        sc.check("daemon_alive", d.alive(), None)
    finally:
        rig.cleanup()
    return sc.finish()


SCENARIOS = [
    ("external_restore_cancels_minimize_phases", sc_external_restore_minimize_phases),
    ("gate_timer_unavailable_fallback", sc_gate_timer_unavailable),
    ("capture_prebudget_fallback", lambda r, b, o: _sc_capture_budget(
        r, b, o, "capture_prebudget_fallback", {"LUMEN_TEST_PRE_CAPTURE_DELAY_MS": "14"},
        "capture_budget_before_printwindow", False)),
    ("capture_postbudget_fallback", lambda r, b, o: _sc_capture_budget(
        r, b, o, "capture_postbudget_fallback", {"LUMEN_TEST_CAPTURE_POST_DELAY_MS": "55"},
        "capture_over_budget", True)),
    ("external_restore_cancel_message_lost", sc_external_restore_cancel_drop),
    ("two_windows_cancel_identity", sc_two_windows_cancel_identity),
    ("external_restore_during_daemon_restart", sc_restore_during_daemon_restart),
    ("cache_invalidated_after_external_restore", sc_cache_invalidated_after_external_restore),
    ("uncloak_fail_once_retry", lambda r, b, o: _sc_uncloak(r, b, o, "uncloak_fail_once_retry", "uncloak_fail_once", True)),
    ("uncloak_always_fail_diagnostic", lambda r, b, o: _sc_uncloak(r, b, o, "uncloak_always_fail_diagnostic", "uncloak_fail", False)),
    ("external_minimize_cancels_restore_ghost", sc_external_minimize_cancels_restore_ghost),
    ("daemon_exit_closes_hook_proc_handle", sc_daemon_exit_closes_hook_proc_handle),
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
            import traceback

            r = {
                "name": name,
                "status": "FAIL",
                "ok": False,
                "checks": [],
                "errors": [f"exception: {e!r}\n{traceback.format_exc()}"],
                "data": {},
            }
        r["elapsed_s"] = round(time.time() - t0, 2)
        results.append(r)
        print(f"SCENARIO {name} ok={r['ok']} elapsed={r['elapsed_s']}s errors={len(r['errors'])}", flush=True)
        for er in r["errors"][:8]:
            print("  ERR", er, flush=True)
    summary = {
        "root": root,
        "bin_dir": bin_dir,
        "timestamp": time.strftime("%Y-%m-%dT%H:%M:%S%z"),
        "overall_ok": all(r["ok"] for r in results),
        "scenarios_total": len(results),
        "scenarios_passed": sum(1 for r in results if r["ok"]),
        "not_verified": [
            {
                "name": "explorer_taskbar_real_restore_during_minimize",
                "status": "NOT_VERIFIED",
                "reason": "No safe automated access to real Explorer taskbar UI in this host; external helper processes exercise the same caller_pid != target_pid branch.",
            }
        ],
        "results": results,
    }
    with open(os.path.join(args.out, "remediation_regression.json"), "w", encoding="utf-8") as f:
        json.dump(summary, f, ensure_ascii=False, indent=2)
    print("SUMMARY", json.dumps({k: summary[k] for k in ("overall_ok", "scenarios_total", "scenarios_passed")}))
    sys.exit(0 if summary["overall_ok"] else 1)


if __name__ == "__main__":
    main()
