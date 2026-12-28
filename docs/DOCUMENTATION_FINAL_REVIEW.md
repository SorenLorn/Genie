# Documentation Final Review

Date: 2026-12-28
Scope: Documentation-only audit and professionalization of `https://github.com/SorenLorn/Genie` (local `G:\Github-Warehouse\Lumen Dock`). No Rust source, Cargo manifest/lockfile, installer, test script, CI workflow or historical report content was modified; only Markdown files were edited or added.

## 1. Audit Baseline and Git Status

- Branch: `main`; HEAD: `84fdfb7` (`feat: P1/P2 controls, dynamic scenes, maximize zoom and stability fixes`).
- Remotes: `genie` = `https://github.com/SorenLorn/Genie.git`; `origin` = legacy `https://github.com/SorenLorn/win-genie-lab.git`.
- Remote check before doc changes: both `genie/main` and `origin/main` at `84fdfb7`; tag `v0.1.1` → `54cc23a`; GitHub Release `v0.1.1` published with `LumenDock-Setup-0.1.1-x64.exe`, its `.sha256`, `LumenDock-v0.1.1-windows-x64.zip` and its `.sha256`.
- Working tree before doc changes: clean (no uncommitted changes). Version in `Cargo.toml` / `installer/LumenDock.iss` is `0.1.1`.
- Audit inputs: `README.md`, `docs/README.md`, all 60+ Markdown files under `docs/`, `LICENSE` (MIT), `Cargo.toml`, `installer/LumenDock.iss`, `.github/workflows/release.yml`, `crates/` source for fact-checking, and the latest reports:
  - `docs/P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md` (2026-12-27, F-01 – F-12)
  - `docs/P1_FINAL_HOOK_LATENCY_REPORT.md` (2026-12-27)
  - `docs/P1_FINAL_VISUAL_PRESENTATION_REPORT.md` (2026-12-27)
  - `docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md` (2026-12-28, P1-4)
  - `docs/FALLBACK_CONTROLS_AND_LIGHTWEIGHT_SETTINGS_REPORT.md` (2026-12-28)
  - `docs/P1_P2_FEATURES_AND_DYNAMIC_SCENES_REPORT.md` (2026-12-28)
  - historical `docs/P2_C_FINAL_ACCEPTANCE_AND_DELIVERY_REPORT.md` (2026-12-26, superseded resource numbers)

Documentation edits from this audit were initially uncommitted; they were committed together with the post-fix changes and published in `v0.1.2`. The `v0.1.1` release assets remain historical and are referenced only as an older published release.

## 2. Modified and Added Files

Modified:
- `README.md` — full professional rewrite (English primary with concise Chinese intro; accurate badges, architecture, install, build, performance, status, docs, contributing, license).
- `docs/README.md` — reader-oriented navigation replacing the phase-only index; adds current status snapshot and clearly marks historical/superseded reports.
- Link-only fixes (73 `file:///G:/...` links across 9 files → repository-relative paths; no prose, numbers or verdicts changed): `docs/P1_E1_DWM_TIMING_REPORT.md`, `docs/P1_E3_CAPTURE_DECISION.md`, `docs/P1_E3_CAPTURE_RELIABILITY_REPORT.md`, `docs/P1_E4_1_ENVIRONMENT_AND_ARCHITECTURE_REPORT.md`, `docs/P1_E4_1_UIA_LIFECYCLE_ARCHITECTURE_ADR.md`, `docs/P1_E4_TASKBAR_DECISION.md`, `docs/P1_E4_TASKBAR_LOCALIZATION_REPORT.md`, `docs/P1_E4_TASKBAR_TARGET_DISCOVERY_REPORT.md`, `docs/P2_C1_FREEZE_REVIEW.md`.

Added:
- `CONTRIBUTING.md`
- `docs/INSTALLATION.md`
- `docs/TROUBLESHOOTING.md`
- `docs/DEVELOPMENT.md`
- `docs/ARCHITECTURE.md`
- `docs/PERFORMANCE.md`
- `docs/SECURITY.md`
- `docs/DOCUMENTATION_FINAL_REVIEW.md` (this report)

No historical report was deleted, overwritten or renumbered. No Rust/Cargo/installer/script/CI file was touched.

## 3. README Refactor Summary

The previous README was stale and partly contradictory: it advertised a `P2-C CONDITIONAL PASS` badge and `109 handles ≤ 120` resource result from 2026-12-26, did not mention the actual v0.1.1 release, and omitted the newer P1-4 FAIL result, P1 remediation reports, tray/settings features, dynamic scenes and maximize zoom.

The new README contains:

1. **Hero:** existing `genie-lockup.png` / `genie-logo-white.svg`, title, one-line English and Chinese description, and only real badges (Platform, Rust edition, MIT License, Release v0.1.1).
2. **Introduction:** what Lumen Dock is, why Rust/Windows-native, and how it differs from a generic animation tool; explicitly excludes taskbar translucency and GPU rendering.
3. **Demo:** honest placeholder — no GIF/screenshot exists in the repository; lists the exact clips to record, with no fabricated media.
4. **Features:** table with implemented state and explicit "not implemented by design / out of scope" items (cross-process minimize/restore/maximize, taskbar appearance). UIA helper protocol corrected from stale "LDUH v1" to pipe protocol **v2** (56-byte request / 136-byte response), verified against `crates/uia-helper-protocol`.
5. **Architecture:** Mermaid diagram matched to source (five MinHook detours, shared memory/events, control block, CPU rasterizer, layered Ghost window, UIA scheduler/helper/Job Object/taskbar, launcher, installer) plus process table and safety mechanisms.
6. **Tech Stack / Requirements / Installation:** real stack; Windows 10/11 x64 MinVersion 10.0, MSVC, `rc.exe`, Python 3.10+ for scripts, Inno Setup 6, per-user install, UIPI caveat; v0.1.1 Release download links, installer/portable steps, trigger rules, tray menu, uninstall.
7. **Build From Source:** verified `cargo fmt/clippy/test/build --release`, `ISCC.exe installer\LumenDock.iss`, CI behavior (tag-triggered zip only; installer uploaded separately).
8. **Performance & Resource Usage:** separate tables for (a) formal 10-minute P1-4 run with date/env/method/object/result/budget (handles 145 / 165 / 152 → **FAIL**), (b) short non-formal v0.1.1-code sample (141/156/148), (c) Hook latency with `total_hold_ms` definitions and caveats, (d) first-frame DWM confirmation and visual probes, (e) historical P2-C rendering numbers marked historical, (f) local TranslucentTB comparison clearly marked non-formal and one-off.
9. **Limitations & Project Status:** implemented/verified, CONDITIONAL PASS (F-04, historical P2-C frame p95, P2-B residuals), FAIL (P1-4 handle budget), NO-GO (GPU D3D11+DComp, minimize zero-copy), NOT VERIFIED (VM/Explorer, display/DPI matrix, app matrix, soaks, formal 10-min on v0.1.1), known limitations.
10. **Documentation / Contributing / License:** links to the reader-oriented docs index; new `CONTRIBUTING.md` with real commands and protected boundaries; MIT matches `LICENSE`.

## 4. docs Navigation Summary

`docs/README.md` now opens with a dated status snapshot and a "Find What You Need" matrix for users, developers, technical readers, maintainers, security reviewers and auditors. It then lists the seven current guides and archives every historical report by phase group:

- Current remediation/features/acceptance (2026-12-27 – 2026-12-28)
- P0 research/architecture/budget
- P1 experiments/cross-process/Hook budget
- P2 animation/rendering/UIA helper and historical final acceptance

It explicitly warns that older reports (e.g. the 2026-12-26 P2-C report's 109-handle pass) are snapshots superseded by the 2026-12-28 P1-4 resource report and v0.1.1 feature report. Historical report files remain in place, so previously shared links are not broken.

## 5. Markdown Quality Checks

Automated scan across all 67 Markdown files (excluding `target/`, `.git/`):

- **Relative links and images:** 0 broken (after converting 73 historical absolute `file:///` links in 9 doc files to relative paths that resolve to existing repository files). HTML `<picture>` logo sources (`assets/logo/genie-lockup.png`, `assets/logo/genie-logo-white.svg`) exist.
- **Anchor links:** 0 invalid internal anchors across all files.
- **Headings:** every Markdown file has an H1; duplicate headings in rewritten files were removed.
- **Code fences:** balanced in all files.
- **Stale names/claims:** no `win-genie-lab` or `P2-C CONDITIONAL PASS` branding in README/docs index/current guides (remaining `win-genie-lab` mentions are inside frozen historical reports and are noted as legacy remote in this review). Outdated `LDUH v1` corrected to v2. `60Hz` claim replaced with actual refresh-divisor pacing (45–80 Hz band, `target_refresh_multiple`).
- **Terminology:** "Lumen Dock" consistent; "LDUH v2", "PROTOCOL_VERSION = 4", "CONTROL_VERSION = 2", "event kind 1–4", "5 MinHook detours" match source constants.
- **Commands:** `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`, `cargo test --workspace` (57 passed / 2 ignored), `cargo build --release --workspace`, `ISCC.exe installer\LumenDock.iss`, launcher defaults, CLI flags and script names verified against source/scripts.
- **Tables:** kept compact; long tables limited to architecture, feature status, performance evidence.
- **Mermaid:** quoted labels, no unsupported node syntax; `<br/>` only for line breaks; special backslashes/HTML entities removed from labels.
- **Historical reports:** preserved; links only rewritten. Historical reports still reflect their own baseline/verdicts and are labeled as archive.
- **Temporary notes:** none placed in README; dev/audit scratch remains outside the repository (artifact scratch dir).

## 6. Architecture vs Source Consistency

Verified against current code:

- Five detours (`ShowWindow`, `ShowWindowAsync`, `SetWindowPlacement`, `DefWindowProcW`, `CloseWindow`) in `crates/hook/src/lib.rs`.
- Event kinds `MINIMIZE_BEGIN=1`, `RESTORE_BEGIN=2`, `MAXIMIZE_BEGIN=3`, `UNMAXIMIZE_BEGIN=4`; `PROTOCOL_VERSION=4`; `CONTROL_VERSION=2` in `crates/protocol/src/lib.rs`.
- Control flags (pause, diagnostics, minimize/restore/maximize disabled, auto-paused, exclude-active) and ~1 KB seqlock exclude list.
- Budgets: `CAPTURE_PRE_BUDGET_MS=6`, `CAPTURE_BUDGET_MS=18`, `GATE_DEADLINE_MS=34`, `FIRST_FRAME_WAIT_MS=110`; first frame signaled after `DwmFlush()==S_OK`; uncloak verified with `DWMWA_CLOAKED` readback.
- UIA helper: Job Object + pipe protocol v2, 56/136 bytes, 2 s hard timeout, AppId/title/process-stem matching, no `InvokePattern`.
- Launcher: no-arg default `daemon --inject-explorer --auto-inject`; daemon process image path and installer `MinVersion=10.0`, `PrivilegesRequired=lowest`.
- Refresh pacing: `DwmGetCompositionTimingInfo` divisor in 45–80 Hz band (unit test asserted 60→1, 120→2, 144→2).
- Cross-process minimize/restore/maximize remain native + cancel in-flight animation, as documented.

## 7. Performance and Project Status Verification

- P1-4 formal 10-minute result (2026-12-28): handles idle 145 / peak 165 / post 152 vs P0 ≤120 → **FAIL**; PWS 0.578 MB, Private Bytes 1.621 MB, CPU 0%, GPU 0%, threads 5, disk 0 B/s → PASS. ETW/non-ETW split (78/74) reference only. Documented without hiding.
- Short v0.1.1-code sample: idle 141 / peak 156 / post 148, Private 1.56 MB, CPU 0%, active peak WS 24.5 MB — labeled non-formal.
- Hook latency (2026-12-27, 20-cycle): minimize p50/p95/max 38.247/44.096/47.535 ms; restore 17.765/21.352/22.681 ms; 0/40 > 50 ms; external helper p95 1.854/2.918 ms; Explorer NOT VERIFIED; OS API spike up to ~249 ms disclosed.
- First frame: 20/20 after `DwmFlush`; blank probe 0/3; screen probe 0/14.
- P2-C 109-handle result retained only as historical/superseded context.
- Verdicts in README/docs index/guides: PASS, CONDITIONAL PASS (F-04, historical P2-C, P2-B residuals), FAIL (P1-4), NO-GO (GPU DComp, minimize zero-copy), NOT VERIFIED (VM/Explorer/display/app matrix/soaks/formal 10-min on v0.1.1) match the latest reports.

## 8. Unresolved Issues and Notes

1. **Product (not documentation) issues intentionally reported, not hidden:** P1-4 handle budget FAIL awaits a human decision; real VM acceptance and long-soak tests remain NOT VERIFIED; CPU R0 steady-frame p95 remains a historical CONDITIONAL PASS item.
2. **Historical archive content:** older reports retain their original baselines/verdicts (including 109 handles PASS on 2026-12-26 and mentions of the legacy `win-genie-lab` remote). `docs/README.md` marks them as historical/superseded; their text was not rewritten to preserve audit evidence.
3. **No demo media:** repository has only logo assets. README explicitly states placeholder capture list instead of inventing media.
4. **Rendering/visual verification:** Mermaid diagrams were checked for syntax and content consistency, not rendered in a live GitHub browser from this offline audit; markdown link/anchor checks were performed by script.
5. **Commit state:** documentation changes were initially local during this audit, then committed and published in `v0.1.2` together with the post-fix changes in section 10; README/guides distinguish v0.1.1 historical assets from v0.1.2.

## 9. Independent Review Verdict

**PASS** for the documentation set.

Rationale: all relative links, anchors and image paths resolve; commands and architecture match the current source; performance data carries dates, environments, methods and verdicts without exaggeration; FAIL/CONDITIONAL PASS/NO-GO/NOT VERIFIED states are explicit and consistent across README and docs navigation; no historical report was deleted or overwritten; no Rust/Cargo/installer/test/CI files changed. Non-blocking notes in section 8 are documented transparency items (product status, archived history, missing demo media) rather than documentation defects.

## 10. Post-Fix Code Change Addendum (released in v0.1.2, 2026-12-28)

This addendum records a follow-up round that went beyond the documentation-only scope above. The user reported three real-machine issues: minimize animation rarely appeared, maximize animation was added without request, and the animation visibly stuttered. Code, test scripts, installer script and docs were updated, committed, and published in `v0.1.2`; `v0.1.1` release assets remain historical.

### 10.1 Code and script changes

- `crates/hook/src/lib.rs`, `crates/protocol/src/lib.rs`, `crates/daemon/src/daemon.rs`: removed all maximize/un-maximize animation (`ZoomAnimate`, `MAXIMIZE_BEGIN`, `UNMAXIMIZE_BEGIN`, `maximize_enabled`, tray toggle); unsupported event kinds are ignored with rollback. `is_fullscreen_window()` now returns false for `IsZoomed` windows and uses an 8 px tolerance so maximized windows are not misclassified as fullscreen. Hook budgets raised to `CAPTURE_PRE_BUDGET_MS = 10`, `CAPTURE_BUDGET_MS = 45`, `GATE_DEADLINE_MS = 70`.
- `crates/daemon/src/render.rs`: triangle scanline span clipping (±2 px conservative, byte-identical oracle tests), AVX2 lane-extract pixel copies, persistent band-worker pool for canvases ≥ 1.5 M pixels (up to 4 threads, created lazily after the first frame, joined before teardown), time-critical priority guard restored on drop, high-resolution wait with a short spin tail, `lead = 1.2 ms`, `phase = 0.15 ms`.
- `installer/LumenDock.iss`: `UsePreviousLanguage=no` and localized task/shortcut custom messages so the wizard follows Windows UI language instead of a previously stored choice.
- `scripts/p1_p2_features_test.py`, `scripts/remediation_regression_test.py`, `scripts/anim_cross_process_test.py`: maximize test now asserts native maximize/un-maximize and animated minimize from a maximized window; budget fault-injection delays/assertions updated to 10/45/70 ms.

### 10.2 Verification results (v0.1.2 build)

- Static/unit: `cargo fmt --all -- --check` PASS; `cargo clippy --workspace --all-targets -- -D warnings` PASS; `cargo test --workspace` 58 passed / 3 ignored; `cargo build --release --workspace` PASS.
- Functional suites: `p1_p2_features_test.py` **5/5**, `fallback_controls_test.py` **4/4**, `anim_cross_process_test.py` **18/18**, `remediation_regression_test.py` **12/12** (after updating the fault assertion to read `pre_api_ms`; see rerun evidence under `target/fix_evidence_20261228/remediation_rerun/`).
- Clean isolated diag (Windows 11 build 26300, Ryzen 5 4600H, 1920×1080 @ 180 Hz, 96 DPI, test app 1225×850): normal 18/18 and maximized 18/18 animations, 0 skips, 0 dropped frames, all intervals 16.67 ms. Minimize `total_hold_ms`: normal 38.14–46.72 ms; maximized 45.56–82.83 ms (final run 82.83 ms = orig 20.29 + capture 37.89 + gate wait 22.68 ms). Steady raster p95: normal 5.74–9.17 ms; maximized 3.25–5.30 ms. Steady frame max: normal 11.78–15.07 ms; maximized 8.22–8.28 ms.
- 1080p benchmark (`bench_1080p_render_frame`, 1920×1065, 28 tiles, 22 frames, 5 reps): serial p95 13.372 ms / max 14.057 ms; persistent pool p95 4.950 ms / max 5.497 ms.
- Installer rebuilt locally with the language fix and new binaries; GUI language wizard was not clicked through in this audit (configuration verified in `.iss`; `installer/ChineseSimplified.isl` has `LanguageID=$0804`).

### 10.3 Remaining issues and verdict

- The raised 10/45/70 ms Hook budgets exceed the old P0 ≤ 50 ms hold cap; this is disclosed as a tradeoff/FAIL, not hidden. P1-4 handle budget ≤ 120 remains FAIL (145/165/152).
- Cold UIA target cache can still make the very first minimize fall back natively if triggered before prewarm (~150–300 ms).
- Changes are committed on `main` and published in v0.1.2; the historical v0.1.1 release assets still contain the old maximize animation and old budgets. Real Explorer/display/DPI/soak matrix remains NOT VERIFIED.
- Markdown audit after these edits: 68 Markdown files, 0 broken links, 0 bad anchors, 0 duplicate headings, 0 unbalanced fences, all docs indexed from `docs/README.md`.
- **Verdict: PASS** for documentation accuracy and consistency with v0.1.2, with the product tradeoffs and unverified items explicitly disclosed above.

## 11. v0.1.2 Release Record (2026-12-28)

- **Tag:** `v0.1.2` on `genie/main` (`https://github.com/SorenLorn/Genie/releases/tag/v0.1.2`).
- **Code baseline:** `1632d82` (fix + docs refactor) plus the version bump and v0.1.2 doc updates committed immediately before the tag.
- **Version:** `Cargo.toml` workspace version `0.1.2`; `installer/LumenDock.iss` `AppVersion=0.1.2`.
- **Installer (local, uploaded to the GitHub Release):** `LumenDock-Setup-0.1.2-x64.exe`, 2,476,343 bytes, SHA256 `51e7123c1dd95e852a6a6f6f63a9e91e9b6edeba143364d055485aa1fc31e871`; checksum file `LumenDock-Setup-0.1.2-x64.exe.sha256`.
- **Portable zip:** built by `.github/workflows/release.yml` triggered by tag `v0.1.2`; `LumenDock-v0.1.2-windows-x64.zip` + `.sha256` uploaded by CI.
- **Release assets:** installer + `.sha256` uploaded manually from the local release build; portable zip + `.sha256` from GitHub Actions. All assets target Windows x64 only.
- **Static checks before tagging:** `cargo fmt --all -- --check` PASS; `cargo clippy --workspace --all-targets -- -D warnings` PASS; `cargo test --workspace` 58 passed / 3 ignored; `cargo build --release --workspace` PASS; `ISCC.exe installer\LumenDock.iss` PASS.
- **Historical v0.1.1 assets:** retained unchanged on the `v0.1.1` release; they still contain the old maximize animation and 6/18/34 ms budgets. Users should install v0.1.2.
