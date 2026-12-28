# Development Guide

## Prerequisites

- Windows 10/11 x64 with an interactive desktop session (automated tests drive real windows and capture).
- Stable Rust toolchain for `x86_64-pc-windows-msvc` (edition 2021).
- Windows SDK `rc.exe` on `PATH` or discoverable by `crates/daemon/build.rs` (embeds `assets/logo/genie.ico` and `assets/logo/genie-tray.ico`).
- Python 3.10+ with `psutil` for the scripts under `scripts/`.
- Inno Setup 6 (`ISCC.exe`) only for building the installer.

## Workspace Layout

```text
crates/
  protocol/              shared snapshot/control/event definitions
  capture/               shared PrintWindow capture helper
  geometry/              Genie mesh geometry
  hook/                  lumen_hook.dll (MinHook detours, cloak/gate/cleanup)
  daemon/                lumendockd.exe (worker, rasterizer, tray, UIA scheduler)
  uia-helper-protocol/   LDUH v2 request/response framing
  uia-helper/            lumen-uia-helper.exe
  launcher/              lumen-launch.exe
  test-app/              lumen-test-app.exe
installer/LumenDock.iss  Inno Setup 6 script
scripts/                 E2E, regression, latency, visual and resource suites
experiments/             Historical spike projects (E1–E4, etc.)
docs/                    Guides + archived phase reports
.github/workflows/       release.yml (tag-triggered zip release)
```

## Build and Static Checks

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace              # 58 passed / 3 ignored on 2026-12-28 main after v0.1.1
cargo build --release --workspace
```

Dev build: `cargo build --workspace` (outputs to `target/debug/`).

Installer:

```powershell
ISCC.exe installer\LumenDock.iss
# target\installer\output\LumenDock-Setup-0.1.1-x64.exe
```

CI: `.github/workflows/release.yml` triggers on `v*` tags, verifies `x86_64-pc-windows-msvc`, runs `cargo build --release`, zips the five binaries with `README.md` and `LICENSE`, writes a `.sha256`, and creates a GitHub Release. The Inno Setup installer is currently built and uploaded outside CI.

## CLI Reference

`lumendockd.exe` subcommands (`--help` for usage):

```text
probe
capture-test --hwnd 0x... | --title <title> | --class <class> [--iters N] [--out file.bmp]
uia-test     --hwnd 0x... | --title <title> | --class <class>
inject       --pid <pid> | --explorer | --foreground --dll <path>
daemon       [--inject-explorer] [--inject-pid <pid>]... [--auto-inject] [--hook-dll <path>]
             [--duration-ms N] [--tiles N] [--metrics <csv>] [--g2]
```

- `lumen-launch.exe` with no arguments starts `daemon --inject-explorer --auto-inject` hidden; with arguments it forwards them to `lumendockd.exe`.
- `lumen-uia-helper.exe` normally runs in pipe mode (reads one 56-byte request, writes one 136-byte response); `uia-test` invokes it for diagnostics.

## Test Suites

All script suites need an interactive desktop. Most use `--root`, `--bin-dir` (default `target/release`), `--out` (required) and optionally `--only`.

| Suite | Command | Coverage |
| :--- | :--- | :--- |
| P1/P2 features | `python scripts\p1_p2_features_test.py --out target\evidence\p1p2` | Duration/direction switches, exclude list, dynamic scenes (battery/remote/Shell UI/fullscreen/maximized), maximize/unmaximize stay native, minimize of maximized window animates |
| Fallback controls | `python scripts\fallback_controls_test.py --out target\evidence\fallback` | Pause/resume, restart (including mid-animation), diagnostics toggle, persistence across daemon restart |
| P1 remediation regression | `python scripts\remediation_regression_test.py --out target\evidence\remediation` | 12 scenarios: external restore cancels minimize, timer/capture budget faults, cancel message loss, two-window identity, restart, cache invalidation, uncloak retry/failure, daemon exit handle cleanup |
| Cross-process | `python scripts\anim_cross_process_test.py --out target\evidence\cross` | 18 scenarios: same-process cycles, external ShowWindow(Async), cloak failure, daemon unavailable/restart, rapid restore, window destroy, multi-window, HWND reuse, TTL, gate timeout, UIA timeout/exit |
| Stability | `python scripts\anim_stability_test.py --mode all --out target\evidence\stability` | Rapid (210 ops), multi-window (20 scenarios), fault injection (5 faults) |
| Timeline/latency | `python scripts\anim_timeline_test.py --cycles 20 --out target\evidence\timeline` | App minimize/restore latency, first-frame trace (`HOOKTRACE`/`RTRACE`/`RFRAME`) |
| External latency | `python scripts\external_path_latency.py --cycles 10 --out target\evidence\external` | External helper cross-process path |
| Visual probes | `anim_blank_probe.py`, `anim_screen_probe.py`, `anim_keyframes.py`, `anim_cadence_probe.py` | Blank/overlap checks, screen state sequence, keyframes, frame cadence |
| Crash recovery | `python scripts\crash_test.py --mode minimize --out target\evidence\crash` (also `restore`) | Daemon killed mid-animation; window recovers |
| Short resource sample | `python scripts\resource_test.py --out target\evidence\res` | Idle/animation/post handles, memory, CPU |
| Formal 10-min resource | `python scripts\resource_formal_test.py --out target\evidence\res10m` | 600 s idle wait, 60×1 s idle/post, 6 recorded cycles, peak sampling, launcher defaults |
| UIA layout | `python scripts\check_uia_helper_layout.py` | Protocol struct sizes/offsets in debug and release builds |
| Evidence manifest | `python scripts\make_remediation_manifest.py` | Hash manifest helper for the P1 remediation evidence tree |

Notes:

- The daemon honors `--duration-ms` unless `config.ini` overrides `duration_ms`; tests isolate state by setting `LOCALAPPDATA` or `LUMEN_TEST_DAEMON_SUFFIX`.
- Host noise (GDI/DWM contention, animated desktop wallpaper, system DPI scaling) can trigger legitimate `capture_over_budget` / `gate_timeout` fallbacks. The current `main` branch uses 10 ms pre-capture / 45 ms capture / 70 ms gate budgets (raised from 6 / 18 / 34 ms on 2026-12-28). Failed attempts are kept separate from clean evidence.
- On a 125% DPI host, DPI-unaware test windows are inflated; `LUMEN_TEST_APP_DPI_AWARE=1` keeps the physical test window at 980×680.

## Working on the Code

- **Hook (`crates/hook`) must stay bounded.** Do not add blocking waits, COM, UIA, allocations proportional to pixels, or rendering to the Hook's UI-thread path. `PrintWindow` must remain synchronous inside the Hook (cross-thread `PrintWindow` deadlocks when the UI thread is inside the callback — see `docs/P1_FINAL_HOOK_LATENCY_REPORT.md` §2.7).
- **Protocol compatibility:** bump `PROTOCOL_VERSION` / `CONTROL_VERSION` for layout or semantic changes; the daemon rejects mismatched snapshot headers and Hook instances validate magic/version before reading the control block.
- **Cloak safety:** never assume a cloak succeeded without `DWMWA_CLOAKED` readback; never uncloak without verification; never treat timeout as success.
- **Rasterizer invariants:** `crates/daemon/src/render.rs` has byte-exact oracle tests for grids and frame rendering; keep them passing.
- **Resource budget:** idle handles are currently above the original P0 `≤120` limit (see [PERFORMANCE.md](PERFORMANCE.md)). Do not add threads, persistent handles or COM runtimes without measuring. The rasterizer currently uses up to 4 scoped per-frame worker threads only for canvases ≥ 1.5 M pixels; they exit before submit and do not persist when idle.
- **No new runtime dependencies** such as WebView2, persistent D3D11/DirectComposition or heavy crates without an explicit design decision (GPU and minimize zero-copy are NO-GO; see `docs/P2_C_GPU_FEASIBILITY_REVIEW.md`, `docs/P2_C_CPU_3_MINIMIZE_SNAPSHOT_OWNERSHIP_REPORT.md`).

## Release Checklist

1. Update version in `Cargo.toml` (`workspace.package.version`) and `installer/LumenDock.iss` (`AppVersion`).
2. Run `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace`, `cargo build --release --workspace`.
3. Run the regression and feature suites against the final release binaries; keep raw evidence under `target/`.
4. Build the installer with `ISCC.exe installer\LumenDock.iss`.
5. Commit, tag `vX.Y.Z`, push to the release remote (`genie` → `SorenLorn/Genie`), wait for the `Windows x64 Release` workflow, and attach the installer and its `.sha256` to the GitHub Release.
