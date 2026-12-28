<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="assets/logo/genie-logo-white.svg">
    <img src="assets/logo/genie-lockup.png" alt="Lumen Dock" height="72">
  </picture>
</p>

<h1 align="center">Lumen Dock</h1>

<p align="center">
  A lightweight Rust-native Genie-style minimize / restore animation engine for Windows 10/11 x64.
  <br>
  纯 Rust 原生的 Windows 桌面窗口 Genie 动画引擎：CPU 软件光栅、无 WebView2、无常驻 GPU 设备、按需捕获与释放。
</p>

<p align="center">
  <a href="#requirements"><img alt="Platform" src="https://img.shields.io/badge/platform-Windows%2010%2F11%20x64-0078D6?logo=windows&logoColor=white"></a>
  <a href="https://www.rust-lang.org/"><img alt="Rust" src="https://img.shields.io/badge/Rust-2021%20edition-orange?logo=rust&logoColor=white"></a>
  <a href="LICENSE"><img alt="License" src="https://img.shields.io/badge/license-MIT-green"></a>
  <a href="https://github.com/SorenLorn/Genie/releases/tag/v0.1.1"><img alt="Release" src="https://img.shields.io/badge/release-v0.1.1-blue"></a>
</p>

**Repository:** [SorenLorn/Genie](https://github.com/SorenLorn/Genie) · **Latest release:** [v0.1.1](https://github.com/SorenLorn/Genie/releases/tag/v0.1.1) · **Documentation:** [docs/README.md](docs/README.md)

---

## Contents

- [Introduction](#introduction)
- [Demo](#demo)
- [Features](#features)
- [Architecture](#architecture)
- [Tech Stack](#tech-stack)
- [Requirements](#requirements)
- [Installation](#installation)
- [Build From Source](#build-from-source)
- [Performance & Resource Usage](#performance--resource-usage)
- [Limitations & Project Status](#limitations--project-status)
- [Documentation](#documentation)
- [Contributing](#contributing)
- [License](#license)

## Introduction

Lumen Dock brings a macOS-like **Genie** window transition to Windows: when a window owned by a hooked process is minimized or restored, the window content contracts into or grows out of its taskbar button using a warped layered "Ghost" window. Maximize and un-maximize are intentionally left native (no animation).

What makes it different from a generic window-animation utility:

- **Rust-native, no heavy runtime.** No WebView2, no XAML, no persistent D3D11/DirectComposition device. All rendering is a small CPU software rasterizer that uses AVX2 when available.
- **Process isolation by design.** The injected Hook DLL does only bounded work on the window UI thread (snapshot capture, DWM cloak handshake, first-frame gate, cleanup). Rendering, scheduling and UIA lookups live in `lumendockd.exe`.
- **Fail-safe by default.** Every animated path has a bounded budget and an explicit native fallback. If the daemon is missing, the budget is exhausted, or DWM cloak cannot be verified, the original `ShowWindow` / `SetWindowPlacement` / `DefWindowProcW` call proceeds unchanged.
- **Out of scope by design.** Taskbar translucency / acrylic (TranslucentTB territory) and GPU rendering are intentionally not part of this project.

## Demo

No GIF or screen recording is committed to the repository yet. Brand assets only exist under [`assets/logo/`](assets/logo/).

Recommended captures to add here once recorded on a clean VM (do not use mocked frames):

1. Title-bar minimize and restore of a normal Win32 / WinUI / Electron app (60 fps, 1080p).
2. Tray menu overview (pause/resume, animation settings, dynamic scenes).
3. Duration / direction switches and exclusion list in action.

## Features

| Feature | State | Notes |
| :--- | :--- | :--- |
| Genie-style minimize / restore animation | Implemented | Uses in-process Hook snapshot for minimize; daemon `PrintWindow` capture for restore cache misses. Default 350 ms. Maximize / un-maximize stay native (no animation). |
| Rust-native Windows integration | Implemented | MinHook detours on `ShowWindow`, `ShowWindowAsync`, `SetWindowPlacement`, `DefWindowProcW`, `CloseWindow`. |
| CPU software rasterizer + layered Ghost window | Implemented | Edge-equation Genie mesh with scanline span clipping, aligned `u32`/AVX2 pixel copies, bbox clearing, horizontal-band parallel rendering for large canvases, `UpdateLayeredWindow`; no GPU device or WebView2. |
| Hook / daemon separation with shared memory IPC | Implemented | Named shared-memory snapshot + named events + registered window messages; protocol version checked. |
| Isolated UI Automation helper | Implemented | `lumen-uia-helper.exe` one-shot process with Job Object, named-pipe protocol v2 (56-byte request / 136-byte response), 2 s hard timeout, AppId-first unique taskbar matching; no `InvokePattern`. |
| Automatic injection and UIA pre-warm | Implemented | `--auto-inject` uses `SetWinEventHook(EVENT_SYSTEM_FOREGROUND)` to inject foreground apps and pre-warm the taskbar target cache. |
| Tray controls and persistent settings | Implemented (v0.1.1) | Pause/resume, restart dynamic interaction, animation duration (200/300/350/500/700 ms), minimize/restore switches, exclude app list, dynamic scene auto-pause, diagnostic log, autostart, tips, about/status. Stored in `%LOCALAPPDATA%\Lumen Dock\config.ini`. |
| Dynamic scene auto-pause | Implemented (v0.1.1) | Fullscreen app, battery saver, remote session, Start/Search/Task View open, optional maximized-window pause. |
| Launcher, installer, bilingual UI | Implemented | `lumen-launch.exe` starts the daemon without a console window; Inno Setup 6 installer auto-selects Simplified Chinese or English from the Windows UI language. |
| Cross-process minimize / restore animation | Not implemented by design | Taskbar clicks, `Win+D` / `Win+M` and external-process calls fall back to native to avoid blocking Explorer; cross-process Restore also cancels an in-flight Ghost. Maximize / un-maximize are native in all cases. |
| Taskbar appearance (clear / acrylic / blur) | Out of scope | Deliberately excluded to keep the project focused and lightweight. |

## Architecture

```mermaid
flowchart LR
    App["Target application process"]
    Hook["lumen_hook.dll<br/>(MinHook detours)"]
    DM["lumendockd.exe<br/>UI thread + animation worker"]
    SM["Shared memory snapshot<br/>+ named events + messages"]
    CB["Local LumenDockControl<br/>(runtime switches)"]
    Raster["CPU Genie rasterizer"]
    Ghost["Layered Ghost window<br/>(UpdateLayeredWindow)"]
    UiaSch["uia_scheduler"]
    Helper["lumen-uia-helper.exe<br/>(one-shot, Job Object)"]
    Tray["Shell_TrayWnd<br/>(taskbar)"]
    Launch["lumen-launch.exe"]
    Setup["LumenDock-Setup-*.exe<br/>(Inno Setup)"]

    App -->|"ShowWindow / SetWindowPlacement / DefWindowProcW"| Hook
    Hook -->|"DWM cloak / uncloak handshake"| App
    Hook <-->|"snapshot, capture_ready, first_frame, done"| SM
    SM <--> DM
    DM -->|"runtime flags, duration, exclude list"| CB
    Hook -->|"read-only flags"| CB
    DM --> Raster
    Raster --> Ghost
    Ghost -->|"DWM composition"| App
    DM --> UiaSch
    UiaSch -->|"pipe IPC + Job Object, 2 s timeout"| Helper
    Helper -->|"read-only UIA lookup"| Tray
    Launch -->|"daemon --inject-explorer --auto-inject"| DM
    Setup -.->|"installs binaries"| Launch
```

**Processes and modules**

| Component | Responsibility |
| :--- | :--- |
| `lumendockd.exe` | Daemon: hidden message window, tray icon and settings, event queue, single animation worker, snapshot cache, CPU rasterizer, taskbar target cache, UIA scheduler, cleanup and rollback. |
| `lumen_hook.dll` | Injected into target apps (and Explorer): intercepts show/placement/message/close APIs, captures minimize snapshots directly into shared memory, performs DWM cloak/uncloak with readback verification, gates the minimize handoff until the first frame is presented, and cancels stale animations on cross-process operations. |
| `lumen-uia-helper.exe` | Short-lived UIA query process: locates the matching taskbar button by AppId → title → process stem; never invokes buttons. |
| `lumen-launch.exe` | GUI-subsystem launcher: spawns `lumendockd.exe daemon --inject-explorer --auto-inject` with `CREATE_NO_WINDOW`. Used by shortcuts, installer post-install and autostart. |
| `lumen-test-app.exe` | Standard Win32 test window used by the automated suites. |

**Key safety mechanisms**

- **Minimize gate:** the Hook waits up to 70 ms from entry for `first_frame_event`, which the daemon signals only after `DwmFlush() == S_OK`. On timeout it cancels the Ghost (cloaking it immediately) and falls back to native minimize. This deadline was raised from 34 ms on 2026-12-28 to stop real windows from frequently falling back; see [Performance & Resource Usage](#performance--resource-usage) for the P0 50 ms tradeoff.
- **Capture budgets:** `CAPTURE_PRE_BUDGET_MS = 10 ms` before `PrintWindow` and `CAPTURE_BUDGET_MS = 45 ms` overall (raised from 6 / 18 ms on 2026-12-28); over-budget captures are cancelled and fall back natively.
- **Cloak/uncloak handshake:** restore cloaks the real window before calling the original API; teardown uncloaks only after readback confirms `DWMWA_CLOAKED == 0`, with bounded retries and an explicit failure signal.
- **Cancellation identity:** cross-process operations identify the target by HWND, owner PID, process creation time and per-window generation, then cancel both the direct cancel event and the daemon Ghost.
- **Bounded cleanup:** the cleanup thread waits on events while also watching the daemon process handle, so a dead daemon cannot leave the UI thread blocked.

For a deeper walkthrough see [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## Tech Stack

- **Language:** Rust (edition 2021, Windows MSVC target)
- **Windows APIs:** `windows-sys` 0.101, `minhook`
- **Inter-process communication:** named shared memory, Win32 events, `PostMessage` / registered window messages, named pipe (UIA helper)
- **Rendering:** CPU software rasterizer (scalar + AVX2) into GDI DIB, presented via `UpdateLayeredWindow`
- **Automation:** UI Automation (isolated helper only), WinEvent hooks
- **Packaging:** Inno Setup 6 (`installer/LumenDock.iss`), GitHub Actions `release.yml` (tag-triggered zip), Python 3 scripts for E2E/latency/resource verification

## Requirements

- **OS:** Windows 10 / 11 x64 (`MinVersion=10.0` in the installer). Automated verification was done on Windows 11 build 26300, single 1920×1080 display; the latest host ran at 180 Hz and 125% system scaling for some tests (see [Performance](#performance--resource-usage)).
- **Architecture:** x86-64 (the Hook is a 64-bit DLL; 32-bit applications are not supported).
- **Rust toolchain:** stable Rust with the `x86_64-pc-windows-msvc` target, plus Windows SDK `rc.exe` for embedding the app icon during the build.
- **Python:** 3.10+ (`psutil` for the resource scripts) — only needed for automated tests and sampling, not at runtime.
- **Inno Setup 6** — only needed to build the installer.
- **Privileges:** the installer defaults to per-user installation (`PrivilegesRequired=lowest`); admin is optional. Elevated or protected windows are not verified and are expected to be limited by Windows UIPI.
- **Runtime:** requires an interactive desktop session (not a service); no WebView2 or GPU device is required.

## Installation

Prebuilt binaries are published on GitHub Releases:

- [v0.1.1 Release](https://github.com/SorenLorn/Genie/releases/tag/v0.1.1)
  - `LumenDock-Setup-0.1.1-x64.exe` — installer (recommended)
  - `LumenDock-Setup-0.1.1-x64.exe.sha256`
  - `LumenDock-v0.1.1-windows-x64.zip` — portable binaries + README/LICENSE
  - `LumenDock-v0.1.1-windows-x64.zip.sha256`

### Installer

1. If an older Lumen Dock is running, right-click its tray icon and choose **Exit Lumen Dock** (an old injected `lumen_hook.dll` can stay loaded in Explorer until Explorer restarts).
2. Run `LumenDock-Setup-0.1.1-x64.exe`. The wizard selects Simplified Chinese or English from the Windows UI language.
3. Optional installer tasks: create a desktop shortcut; start with Windows (writes `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\Lumen Dock` pointing to `lumen-launch.exe`).
4. Leave "Launch Lumen Dock" checked, or start it later from the Start Menu. `lumen-launch.exe` runs `lumendockd.exe daemon --inject-explorer --auto-inject` without a console window.

### How animation is triggered

- Click the **title-bar minimize button** on a hooked app (normal Win32 / WinUI / Electron top-level windows) for the Genie minimize animation; click the taskbar button or restore to play the restore animation.
- **Maximize / un-maximize is native:** `SW_MAXIMIZE` / `SC_MAXIMIZE` and maximized `SW_RESTORE` / `SC_RESTORE` do not animate.
- **Not animated by design:** clicking the taskbar icon to minimize, `Win+D` / `Win+M`, and other cross-process calls stay native (see [Limitations](#limitations--project-status)).
- The first time an app becomes foreground after launch, the Hook is injected and its taskbar target is pre-warmed (typically 150–300 ms).

### Tray menu

Right-click the Genie tray icon:

- **Enable animations** — pause/resume all animations; when paused the Hook returns to native window operations immediately.
- **Restart animations** — cancels in-flight animation, clears caches, re-injects Explorer and the foreground app, and re-enables animations.
- **Animation settings** — minimize / restore animation toggles, duration (200/300/350/500/700 ms), exclude current app, clear excluded apps.
- **Dynamic scenes** — pause for fullscreen apps, battery saver, remote desktop, Start/Search/Task View, maximized windows (off by default).
- **Diagnostic log** — writes `%LOCALAPPDATA%\Lumen Dock\trace.log` from daemon and Hook.
- **Start with Windows**, **Tips & tricks**, **About / Status**, **Exit Lumen Dock**.

Settings are stored in `%LOCALAPPDATA%\Lumen Dock\config.ini`; CLI overrides `LUMEN_CONFIG_FILE`, `LUMEN_TRACE_FILE` and `LUMEN_DIAG_FILE` are supported for testing.

### Exit and uninstall

- Exit: tray menu → **Exit Lumen Dock** (removes the tray icon and closes the daemon; injected processes keep the DLL loaded until they exit).
- Uninstall: Windows Settings → Apps → Lumen Dock, or the Start Menu uninstall shortcut. Remove the `%LOCALAPPDATA%\Lumen Dock` folder if you also want to delete settings and logs.

See [docs/INSTALLATION.md](docs/INSTALLATION.md) for the full guide and [docs/TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) if animations do not appear.

## Build From Source

All commands are PowerShell from the repository root unless noted. Verified with stable Rust on Windows 11 x64.

```powershell
# Static checks and unit tests
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace

# Release build (all workspace binaries)
cargo build --release --workspace
```

Release outputs in `target/release/`:

| Artifact | Crate |
| :--- | :--- |
| `lumendockd.exe` | `crates/daemon` |
| `lumen_hook.dll` | `crates/hook` |
| `lumen-uia-helper.exe` | `crates/uia-helper` |
| `lumen-launch.exe` | `crates/launcher` |
| `lumen-test-app.exe` | `crates/test-app` |

The build invokes Windows SDK `rc.exe` from `crates/daemon/build.rs` to embed `assets/logo/genie.ico` (resource ID 1) and `assets/logo/genie-tray.ico` (resource ID 2).

### Building the installer

```powershell
# Requires Inno Setup 6 (https://jrsoftware.org/isdl.php)
ISCC.exe installer\LumenDock.iss
# Output: target\installer\output\LumenDock-Setup-0.1.1-x64.exe
```

The GitHub Actions workflow `.github/workflows/release.yml` runs on `v*` tags, builds the release binaries and attaches `LumenDock-<tag>-windows-x64.zip` plus its `.sha256` to the GitHub Release. The Inno Setup installer is built locally and uploaded separately (as done for v0.1.1).

### Running locally and tests

```powershell
# Environment probe
.\target\release\lumendockd.exe probe

# Taskbar target lookup through the isolated UIA helper
.\target\release\lumendockd.exe uia-test --class Shell_TrayWnd

# Start daemon with Explorer injection and foreground auto-inject
.\target\release\lumendockd.exe daemon --inject-explorer --auto-inject --hook-dll .\target\release\lumen_hook.dll

# Hidden launcher (same defaults as shortcuts)
.\target\release\lumen-launch.exe
```

Automated suites require an interactive desktop session; see [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) for the full list (`scripts/p1_p2_features_test.py`, `scripts/fallback_controls_test.py`, `scripts/remediation_regression_test.py`, `scripts/anim_cross_process_test.py`, `scripts/resource_formal_test.py`, `scripts/anim_timeline_test.py`, visual probes, etc.).

## Performance & Resource Usage

The data below is a **sample from specific test runs**, not a universal guarantee. Raw evidence lives under `target/` on the test machine and is not committed; the linked reports contain the full tables, commands and binary hashes.

### Formal 10-minute resource test (P1-4, 2026-12-28)

- **Environment:** Windows 11 build 26300, 12 logical cores, 125% system scaling (test app launched DPI-aware to keep physical 980×680), `lumen-launch.exe` default `--inject-explorer --auto-inject`.
- **Method:** 600 s idle wait, then 60×1 s idle samples, 6 recorded minimize/restore cycles, 10 s settle, 60×1 s post samples; PDH + `GetProcessHandleCount`; ETW handles **not** excluded.
- **Object:** `lumendockd.exe` (v0.1.0-era binary from commit `ce73892` working tree; **predates** v0.1.1 tray/control-block features).
- **Source:** [docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md](docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md).

| Metric | Result | P0 budget | Verdict |
| :--- | :---: | :---: | :---: |
| Handles, idle | 145 | ≤ 120 | **FAIL** |
| Handles, post/final | 152 | ≤ 120 | **FAIL** |
| Handles, animation peak | 165 | ≤ 120 | **FAIL** |
| Private Bytes, idle | 1.621 MB | ≤ 20 MB | PASS |
| Private Working Set, idle | 0.578 MB | ≤ 15 MB | PASS |
| CPU (one core), idle | 0.0% | ≤ 0.1% | PASS |
| GPU utilization, idle | 0.0% | < 0.5% | PASS |
| Threads, idle | 5 | ≤ 6 | PASS |
| Disk I/O, idle | 0 B/s | ≈ 0 | PASS |

Handle breakdown at final idle: 152 total, including 78 `EtwRegistration` (ETW) and 74 non-ETW; budget verdict uses the unmodified P0 `≤120` threshold.

### Short resource sample on v0.1.1 code (2026-12-28, non-formal)

`scripts/resource_test.py --idle-s 3 --post-s 2 --cycles 2` on the release binaries built just before the version-only 0.1.1 bump (12 cores):

| Metric | Result |
| :--- | :---: |
| Idle handles | 141 |
| Animation peak handles | 156 |
| Post handles | 148 |
| Idle Private Bytes | 1.56 MB |
| Idle CPU | 0.0% |
| Active peak Working Set | 24.5 MB |

The formal 10-minute test has **not** been rerun on v0.1.1; the short sample is consistent with the P1-4 FAIL verdict (handles > 120).

### Post-fix validation (2026-12-28, main after v0.1.1 — not in v0.1.1 release assets)

- **Environment:** Windows 11 build 26300, AMD Ryzen 5 4600H (6 cores / 12 threads), 1920×1080 @ 180 Hz, 96 DPI; isolated test daemon (suffix-isolated), test app 1225×850; 8 minimize/restore cycles per case plus a warm cycle.
- **Method:** `scripts/anim_cross_process_test.py` rig primitives; `HOOKTRACE`/`ANIM`/`RTRACE` from the post-v0.1.1 build; separate `bench_1080p_render_frame` release microbenchmark.
- **Object:** `target/release` binaries built from `main` after v0.1.1 (not included in the published v0.1.1 release assets).

| Case | Animated | Dropped frames | Minimize `total_hold_ms` range | Steady raster p95 range | Steady frame max | Interval max |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| Normal 1225×850 window (canvas 1431×965) | 18/18 | 0 | 38.14–46.72 ms | 5.74–9.17 ms | 11.78–15.07 ms | 16.67 ms |
| Maximized 1920×1032 window (canvas 1920×1065) | 18/18 | 0 | 45.56–82.83 ms | 3.25–5.30 ms | 8.22–8.28 ms | 16.67 ms |

- **1080p raster benchmark** (1920×1065 canvas, 1920×1032 source, 28 tiles, 22 frames, 5 reps): serial p50 6.074 / p95 13.372 / max 14.057 ms; persistent 4-thread band pool p50 3.099 / p95 4.950 / max 5.497 ms.
- **Disclosed tradeoffs:** the raised 10/45/70 ms budgets exceed the old P0 ≤ 50 ms hold cap; maximized minimize reached 82.83 ms in the final clean run (orig `ShowWindow` 20.29 ms + capture 37.89 ms + gate wait 22.68 ms). A cold UIA target cache can still make the very first minimize fall back natively if invoked before prewarm (~150–300 ms). These results are from `main` after v0.1.1, not from the published v0.1.1 release binaries, and do not change the P1-4 handle-budget FAIL.

### Hook latency and first-frame presentation (2026-12-27)

- **Environment:** Windows 11, 12 logical cores, 1920×1080 @ 180 Hz, `anim_timeline_test.py --cycles 20 --duration-ms 350 --tiles 24`.
- **Metric:** `total_hold_ms = T_HOOK_RETURN − T0`, including the original Windows API call; nearest-rank percentiles.
- **Source:** [docs/P1_FINAL_HOOK_LATENCY_REPORT.md](docs/P1_FINAL_HOOK_LATENCY_REPORT.md), [docs/P1_FINAL_VISUAL_PRESENTATION_REPORT.md](docs/P1_FINAL_VISUAL_PRESENTATION_REPORT.md).

| Path | n | p50 / p95 / max (ms) | Hook-added p50 / p95 / max (ms) | > 50 ms |
| :--- | ---: | :--- | :--- | ---: |
| App minimize (`ShowWindow`) | 20 | 38.247 / 44.096 / 47.535 | 26.570 / 30.411 / 31.035 | 0 |
| App restore (cloaked) | 20 | 17.765 / 21.352 / 22.681 | 1.483 / 1.823 / 2.067 | 0 |
| External helper minimize (`ShowWindowAsync`, native fallback) | 10 | 1.213 / 1.854 / 1.854 | 1.158 / 1.768 / 1.768 | 0 |
| External helper restore (`ShowWindowAsync`, native fallback) | 10 | 1.283 / 2.918 / 2.918 | 1.260 / 2.887 / 2.887 | 0 |

- Real Explorer taskbar path latency: **NOT VERIFIED**; the external helper exercises the same cross-process branch only.
- First-frame confirmation: 20/20 minimize samples satisfied `first_frame` signaled after `DwmFlush() == S_OK` and before the original `ShowWindow`.
- The Hook's own synchronous budget is bounded, but the time spent inside Windows `ShowWindow` / `PrintWindow` cannot be preempted; host OS spikes up to ~249 ms were observed in auxiliary runs and are disclosed in the latency report.
- Rendering (historical P2-C, 2026-12-26, 60 Hz target): steady raster p50 ≈ 6.0–6.4 ms, steady frame p50 ≈ 7.1 ms, interval p50 ≈ 17.0 ms. The CPU R0 steady-frame p95 did **not** meet the P0 R1/R2 frame targets (see [Project Status](#limitations--project-status)).

See [docs/PERFORMANCE.md](docs/PERFORMANCE.md) for the full evidence matrix and a local reference comparison with TranslucentTB.

## Limitations & Project Status

**Current version:** v0.1.1 (commit `84fdfb7`, 2026-12-28). Tagged and published as a GitHub Release; the Inno Setup installer was built locally and attached to the release. The published v0.1.1 binaries predate the 2026-12-28 bugfixes below (maximize animation removal, 10/45/70 ms budgets, scanline-span/parallel-pool rasterizer, pacing changes); those fixes are committed on `main` after v0.1.1 and are not part of the v0.1.1 release assets (no newer release has been published yet).

### Implemented and verified by automated tests

- Minimize / restore animation in process-local Hook paths (maximize / un-maximize stay native); DWM cloak + verified uncloak; first-frame `DwmFlush` confirmation.
- Cross-process restore/minimize cancellation of in-flight Ghosts, cache invalidation, daemon restart recovery, multi-window isolation, TTL expiry, UIA helper timeout/exit faults, rapid restore and multi-window stability.
- Tray pause/resume, restart, diagnostics, duration/direction switches, exclusion list, dynamic scenes, config persistence across daemon restarts (v0.1.1).
- Full regression suites on the 2026-12-28 post-v0.1.1 `main` commits: `p1_p2_features_test.py` 5/5 (maximize/unmaximize native, minimize from maximized animates), `fallback_controls_test.py` 4/4, `remediation_regression_test.py` 12/12 (rerun after updating the fault-injection assertion to the new 45 ms budget), `anim_cross_process_test.py` 18/18. Historical P1/P2 evidence (2026-12-27/28, v0.1.1-era binaries): fault scenarios 5/5, crash recovery 2/2, rapid 210 ops, multi-window 20 scenarios, blank probe 0/3, screen probe 0/14 blank samples.

### CONDITIONAL PASS

- **F-04 bounded safe path:** Hook-added work is bounded, but Windows `ShowWindow` / `PrintWindow` internal time is not preemptible; observed OS spikes are disclosed.
- **P2-C overall acceptance (historical, 2026-12-26):** core features and safety passed; CPU R0 steady-frame p95 does not meet the original P0 R1/R2 target and needs a product decision; current P0 handle budget is FAIL (below).
- **P2-B taskbar targeting:** residual risks F-1 (stem substring matching) and F-2 (async lookup overwrite) are documented, not fully eliminated.

### FAIL

- **P1-4 handle budget ≤ 120:** formal 10-minute run gave idle 145 / peak 165 / post 152 handles (budget.met = false). ETW/non-ETW split is reference only; the budget was not relaxed and the tray / auto-inject features were not removed. Awaiting a human decision on budget scope or feature trade-offs.

### NO-GO routes (not implemented)

- GPU rendering via D3D11 + DirectComposition.
- Minimize zero-copy snapshot ownership (CPU-3).

### NOT VERIFIED

- Real VM acceptance: real Explorer taskbar clicks, clean Explorer loading of the current `lumen_hook.dll`, tray mouse clicks, autostart toggle, Tips / About dialogs.
- Display matrix: 60/120/144 Hz (host tests ran at 180 Hz), 4K, multi-display, high/mixed DPI (125% DPI-unaware windows trigger more `capture_over_budget` fallbacks).
- Application matrix: UWP / WinUI / Electron, elevated or protected windows.
- Long-running tests: 8-hour idle soak, 10,000-animation soak, Explorer restart ×20.
- Formal 10-minute resource test has not been rerun on v0.1.1.

### Known limitations

- Taskbar-icon click, `Win+D` / `Win+M`, and external-process minimize/restore remain native by design; maximize / un-maximize are native in all cases.
- The Hook must be present in the window's owning process; already-running apps need to be re-activated (or Explorer restarted) after installing or updating.
- Windows API stalls can exceed the old 50 ms soft target: the 2026-12-28 commits after v0.1.1 raise the minimize gate to 70 ms and capture budget to 45 ms (pre-budget 10 ms), and local runs measured minimize `total_hold_ms` up to 82.83 ms including the original `ShowWindow` (20.29 ms) and capture (37.89 ms).

See [docs/README.md](docs/README.md) for all reports and [docs/DOCUMENTATION_FINAL_REVIEW.md](docs/DOCUMENTATION_FINAL_REVIEW.md) for the documentation audit.

## Documentation

Start at **[docs/README.md](docs/README.md)** — organized by audience (users, developers, architecture readers, maintainers, reviewers).

| Audience | Start here |
| :--- | :--- |
| Users | [INSTALLATION.md](docs/INSTALLATION.md) · [TROUBLESHOOTING.md](docs/TROUBLESHOOTING.md) |
| Developers | [DEVELOPMENT.md](docs/DEVELOPMENT.md) · [ARCHITECTURE.md](docs/ARCHITECTURE.md) |
| Maintainers / reviewers | [PERFORMANCE.md](docs/PERFORMANCE.md) · [SECURITY.md](docs/SECURITY.md) · [reports index](docs/README.md#reports-and-historical-records) |

Key historical reports:

- [P1 review findings remediation (F-01 – F-12)](docs/P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md)
- [P1 final resource budget (P1-4)](docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md)
- [P1/P2 features and dynamic scenes](docs/P1_P2_FEATURES_AND_DYNAMIC_SCENES_REPORT.md)
- [P2-C final acceptance and delivery (2026-12-26)](docs/P2_C_FINAL_ACCEPTANCE_AND_DELIVERY_REPORT.md)
- [P0 performance budget](docs/P0_PERFORMANCE_BUDGET.md)

## Contributing

Contributions are welcome via Issues and Pull Requests. Please read [CONTRIBUTING.md](CONTRIBUTING.md) first. In short:

1. Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`.
2. Keep protected boundaries intact: protocol versioning, `SnapshotHeader`, cloak/uncloak handshakes, byte-identical rasterizer tests, bounded Hook paths.
3. Do not reintroduce a persistent GPU device or WebView2; do not weaken fallback guarantees or silently relax performance budgets.

## License

[MIT License](LICENSE) © 2026 SorenLorn
