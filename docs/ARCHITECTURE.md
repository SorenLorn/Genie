# Architecture

This document describes the current implementation (`main` after v0.1.1; published v0.1.1 release assets still include the old maximize animation and 6/18/34 ms budgets) and the boundaries that keep window behavior safe. Deeper historical derivations are linked at the end.

## Process and Module Map

```mermaid
flowchart LR
    App["Target application<br/>(hooked process)"]
    Hook["lumen_hook.dll"]
    SM["Shared memory section<br/>Local LumenDock.Snap.pid.seq<br/>+ named events"]
    CB["Control section<br/>Local LumenDockControl"]
    DM["lumendockd.exe<br/>UI thread + single worker"]
    Raster["CPU rasterizer<br/>(crates/daemon/src/render.rs)"]
    Ghost["WS_EX_LAYERED Ghost window"]
    Sched["uia_scheduler"]
    Helper["lumen-uia-helper.exe"]
    Taskbar["Shell_TrayWnd"]
    Launch["lumen-launch.exe"]
    Inst["LumenDock-Setup-*.exe"]

    App -->|"ShowWindow / ShowWindowAsync /<br/>SetWindowPlacement / DefWindowProcW / CloseWindow"| Hook
    Hook -->|"DwmSetWindowAttribute cloak/uncloak"| App
    Hook <-->|"snapshot + events"| SM
    SM <--> DM
    DM -->|"flags, duration, exclude list"| CB
    Hook -->|"read flags / exe name"| CB
    DM --> Raster --> Ghost
    DM --> Sched -->|"named pipe, Job Object, timeout"| Helper
    Helper -->|"read-only UIA"| Taskbar
    Launch -->|"daemon --inject-explorer --auto-inject"| DM
    Inst -.->|"copies binaries"| Launch
```

### Crates

| Crate | Output | Role |
| :--- | :--- | :--- |
| `crates/protocol` | library | `PROTOCOL_VERSION = 4`, `SnapshotHeader`, `ControlBlock` v2, shared memory/event/message names, event kinds. |
| `crates/capture` | library | Shared `PrintWindow(PW_RENDERFULLCONTENT)` capture helper (DPI-unaware scaling to physical rect), used by Hook and daemon. |
| `crates/hook` | `lumen_hook.dll` | MinHook detours, snapshot write, cloak/uncloak handshake, first-frame gate, cancellation, cleanup thread. |
| `crates/daemon` | `lumendockd.exe` | Message window, tray/settings, worker queue, snapshot cache, CPU rasterizer, UIA scheduler, control block writer. |
| `crates/geometry` | library | Genie mesh geometry math. |
| `crates/uia-helper-protocol` | library | Fixed-layout LDUH v2 framing (56-byte request, 136-byte response). |
| `crates/uia-helper` | `lumen-uia-helper.exe` | One-shot UIA lookup process; never clicks or invokes buttons. |
| `crates/launcher` | `lumen-launch.exe` | GUI-subsystem launcher using `CREATE_NO_WINDOW`. |
| `crates/test-app` | `lumen-test-app.exe` | Standard Win32 test window for automated suites. |

## IPC Objects

| Object | Type | Purpose |
| :--- | :--- | :--- |
| `Local\LumenDock.Snap.<pid>.<seq>` | shared memory | `SnapshotHeader` + BGRA8 pixels for minimize (written by Hook) and event metadata for restore. |
| `Local\LumenDock.Mapped.<pid>.<seq>` | event | Daemon mapped the section. |
| `Local\LumenDock.CaptureReady.<pid>.<seq>` | event | Minimize pixels fully written and budget checked. |
| `Local\LumenDock.FirstFrame.<pid>.<seq>` | event | Daemon presented the first frame (`DwmFlush()==S_OK`). |
| `Local\LumenDock.Done.<pid>.<seq>` | event | Animation finished or cancelled; cleanup may release resources. |
| `Local\LumenDock.Uncloak*.<pid>.<seq>` | events | Uncloak request, verified success, explicit failure. |
| `Local\LumenDock.Cancel.<pid>.<seq>` | event | Cancels a specific animation. |
| `Local\LumenDock.CancelAck.<hwnd>` | event | Cross-process cancel acknowledged by daemon. |
| `Local\LumenDock.AnimBusy` / `WorkerBusy` | events | Multi-window isolation flags read by Hook. |
| `Local\LumenDockControl` | shared memory | ~1 KB `ControlBlock` (version 2): pause/diagnostics/direction/auto-pause/exclude-active flags, duration, seqlock-protected UTF-16 exclude list. |
| `LumenDockHookEvent` | registered message | Hook → daemon event notification (`wParam=seq`, `lParam=pid`). |
| `LumenDockCancelAnimation` / `LumenDockCancelActiveGhost` | registered messages | Cross-process cancel requests (`wParam=hwnd`, `lParam=pid \| generation<<32`). |
| `Local\LumenDockDaemonReady<suffix>` | event | Hook reconnect notification when a daemon window is created. |
| Named pipe | pipe | Daemon `uia_scheduler` ↔ `lumen-uia-helper.exe` (LDUH v2, one request/response per process). |

## Detours and Event Kinds

`lumen_hook.dll` detours five `user32.dll` functions with MinHook: `ShowWindow`, `ShowWindowAsync`, `SetWindowPlacement`, `DefWindowProcW`, `CloseWindow`.

| Event kind | Trigger | Snapshot source | Teardown |
| :--- | :--- | :--- | :--- |
| `MINIMIZE_BEGIN (1)` | `SW_MINIMIZE`/`SW_SHOWMINIMIZED`/`SW_SHOWMINNOACTIVE`, `SC_MINIMIZE`, `CloseWindow` | Hook captures in-process into shared memory | No cloak; daemon caches snapshot, destroys Ghost, signals `done` |
| `RESTORE_BEGIN (2)` | `SW_RESTORE`/`SW_SHOWNORMAL` when iconic, `SC_RESTORE` when iconic | Daemon reuses minimize snapshot cache or `PrintWindow` capture | Hook cloaks before original API; verified uncloak before Ghost destroy |

Maximize and un-maximize are intentionally not intercepted: `SW_MAXIMIZE` / `SC_MAXIMIZE` and maximized `SW_RESTORE` / `SC_RESTORE` run natively with no Ghost or Hook animation. An earlier v0.1.1 working build added maximize zoom animation; it was removed on 2026-12-28. Only process-local minimize/restore calls animate. If `target_pid != caller_pid` (Explorer taskbar, external helper, `ShowWindowAsync` from another process), the Hook cancels any active animation for that window and returns to native behavior without blocking the caller.

## Minimize Sequence

1. Hook checks daemon binding, control flags (pause, scenes, direction, exclusions), eligibility (top-level, visible, non-tool, non-blocked class, size ≥ 40×40), worker busy, and in-flight slot.
2. Hook disables DWM transitions, creates events/section, posts `LumenDockHookEvent` to the daemon, and captures the window into the shared section.
3. After capture, Hook checks the capture budget (`CAPTURE_BUDGET_MS = 45 ms`; pre-`PrintWindow` budget `10 ms`) and signals `capture_ready`. The daemon may create Ghost/GDI/DC in parallel but reads no pixels until `capture_ready`. These budgets were raised on 2026-12-28 from 18/6 ms because real windows commonly take 12–40 ms in `PrintWindow`; the tradeoff is that the old 50 ms P0 hold cap is no longer guaranteed under host noise.
4. Hook waits for `first_frame` with a hard `GATE_DEADLINE_MS = 70 ms` (high-resolution waitable timer, also watching the daemon process handle; raised from 34 ms on 2026-12-28). The daemon rasterizes frame 0, shows Ghost, calls `DwmFlush()`, and only if `S_OK` signals `first_frame`.
5. If the gate succeeds, Hook calls the original `ShowWindow` and hands cleanup to a background thread. If it fails or times out, Hook signals cancel, asks the daemon to cloak the Ghost, and calls the original API natively.
6. Ghost animates from the window rect to the resolved taskbar target for `duration_ms` (default 350 ms). Frame pacing picks an integer divisor of the display refresh rate in the 45–80 Hz band (`target_refresh_multiple`).

The taskbar target comes from the cursor position when the minimize originated on the taskbar, otherwise from a 60 s UIA cache keyed by HWND + owner PID + process creation time + taskbar HWND/rect, populated asynchronously by `lumen-uia-helper.exe`.

## Restore and Cloak Handshake

1. Hook acquires the in-flight slot, disables DWM transitions, records geometry, and cloaks the window with readback verification (`DWMWA_CLOAKED`). Cloak failure rolls back and falls back natively.
2. Hook calls the original API while the window is cloaked, then notifies the daemon.
3. Daemon resolves the taskbar target from the UIA cache, builds the source snapshot (cached minimize snapshot or `PrintWindow` capture), and rasterizes Ghost frames over the real window.
4. At teardown, daemon signals `uncloak_event` while Ghost still covers the window. Hook uncloaks with bounded retries and readback; only then does daemon destroy Ghost, restore transitions, and signal `done`.
5. If uncloak cannot be verified, Hook signals `uncloak_failed`; daemon records the failure instead of assuming success, and cleanup still makes a final bounded uncloak attempt.

## Cancellation and Concurrency

- The daemon runs one animation worker. Another window's Hook sees `WorkerBusy`/`AnimBusy` and falls back natively; the same HWND can cancel-and-replace its own animation.
- Cross-process operations send `LumenDockCancelAnimation` with `(hwnd, target_pid, generation)`; the daemon UI thread cancels the active render, cloaks an already-shown Ghost, records a pending cancel scoped to the exact sequence, invalidates the restore cache for that generation, and acknowledges via `CancelAck`.
- The Hook also maintains a direct cancel event and done-event duplicate per HWND, so same-process cancellation does not depend on message delivery.
- Cache identity is bound to the target window (HWND, owner PID, process creation time, per-window generation), never to the caller PID. Restore consumes the cached snapshot regardless of outcome.

## CPU Rasterization

- Each frame clears only the union of the previous and current grid bounding boxes, then rasterizes the `tiles × tiles` mesh into a BGRA8 DIB using exact barycentric edge tests.
- Triangle scanlines are clipped to a conservative row span (±2 px) to avoid scanning both tile bounding boxes; output stays byte-identical to the reference rasterizer (verified by oracle tests).
- On x86-64 with AVX2, eight pixels are tested per vector and source pixels are copied via lane extraction; non-AVX2 and partial-mask paths remain scalar.
- Canvases of at least 1.5 M pixels are split into horizontal row bands across a persistent pool of up to 4 worker threads created lazily after the first frame and torn down before teardown; smaller canvases render serially. The pool avoids per-frame thread-spawn latency while keeping first-frame latency and idle threads unchanged.
- During `render_genie` the worker thread runs at `THREAD_PRIORITY_TIME_CRITICAL` and restores its previous priority on exit.

## Fallback, Resource Lifecycle and Limits

- **No persistent GPU device or WebView2.** The daemon holds a few core handles (message window, tray icon, busy events, control mapping); GDI DC/DIB, Ghost window and temporary sections are created per animation and released at teardown.
- **UIA helper sandboxing:** each helper runs in its own `KILL_ON_JOB_CLOSE` Job Object with `ActiveProcessLimit=1`, a hard 2 s timeout, rate limiting and failure backoff. Results are cached only after request-ID, helper-PID and target-identity validation.
- **Bounded waits:** mapped 2 s, uncloak 5 s, done 5 s; all monitor the daemon process handle so a dead daemon unblocks the Hook. `init_thread` is event-driven and closes the daemon process handle on disconnect.
- **Explicit failure semantics:** `HOOKTRACE` records `decision` (`animate` / `native` / `native_fallback` / `failed`), `reason`, and `presented`. Only a DWM-confirmed first frame is reported as animated.

## Sources

- [P1_FINAL_HOOK_LATENCY_REPORT.md](P1_FINAL_HOOK_LATENCY_REPORT.md) — latency definitions, budgets, code locations.
- [P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md](P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md) — cancellation, uncloak and diagnostics state machines.
- [P1_P2_FEATURES_AND_DYNAMIC_SCENES_REPORT.md](P1_P2_FEATURES_AND_DYNAMIC_SCENES_REPORT.md) — historical control block v2, scenes, exclusion list and maximize zoom (maximize animation was removed on 2026-12-28).
- [P2_C_P0_3_UIA_HELPER_IMPLEMENTATION_REPORT.md](P2_C_P0_3_UIA_HELPER_IMPLEMENTATION_REPORT.md) — UIA helper protocol and isolation.
- [WINDHAWK_INTERACTION_AND_ANIMATION_RESEARCH.md](WINDHAWK_INTERACTION_AND_ANIMATION_RESEARCH.md) — interaction research and Windhawk comparison.
