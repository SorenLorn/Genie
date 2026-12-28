# Contributing to Lumen Dock

Thanks for your interest in improving Lumen Dock. Issues and Pull Requests are welcome.

## Before You Start

- Read [README.md](README.md) and [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) to understand the current status (including known limitations such as the handle budget FAIL and unverified VM scenarios).
- Search existing Issues before opening a new one.
- For larger changes (protocol changes, new animation modes, resource-affecting features), open an Issue first to agree on the design.

## Development Setup

Prerequisites: Windows 10/11 x64, stable Rust (`x86_64-pc-windows-msvc`), Windows SDK `rc.exe`, Python 3.10+ with `psutil`, and optionally Inno Setup 6.

```powershell
cargo fmt --all -- --check
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
cargo build --release --workspace
```

See [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) for the full CLI, test suite list and installer build.

## Pull Request Checklist

1. Static checks and unit tests pass (`fmt`, `clippy -D warnings`, `cargo test --workspace`).
2. Functional changes include or update automated checks in `scripts/` where practical, and the PR description states which suites were run.
3. Protected invariants remain intact:
   - Protocol versioning and `SnapshotHeader` layout discipline.
   - DWM cloak/uncloak readback verification and bounded waits.
   - Byte-exact CPU rasterizer tests.
   - Bounded Hook work on the application UI thread (no COM/UIA/rendering/blocking waits in the Hook path).
   - Native fallback on every failure path; maximize / un-maximize stay native (do not reintroduce maximize animation without an explicit product decision).
4. Do not silently relax performance or handle budgets; report measurements and trade-offs explicitly.
5. Do not reintroduce persistent GPU devices, WebView2 or other heavy runtimes without an approved design decision.
6. Documentation is updated for user-visible behavior changes (README, docs/INSTALLATION.md, docs/ARCHITECTURE.md or docs/PERFORMANCE.md as appropriate).

## Reporting Bugs

Include:

- Lumen Dock version (see tray → About / Status or the release tag) and Windows build.
- Display setup: resolution, refresh rate, DPI scaling, multi-monitor.
- Target application and architecture (x64 / x86; elevated or not).
- Trigger type: title-bar button, taskbar click, keyboard shortcut, external call.
- Diagnostic log (`%LOCALAPPDATA%\Lumen Dock\trace.log`) lines around the event, especially `HOOKTRACE` and `DEVENT`.
- Whether the issue reproduces with `lumen-test-app.exe`.

## Code Style and License

- Use `cargo fmt`; keep Clippy clean with `-D warnings`.
- Comments should explain safety and concurrency invariants, not restate code.
- By contributing, you agree that your contributions are licensed under the [MIT License](LICENSE).
