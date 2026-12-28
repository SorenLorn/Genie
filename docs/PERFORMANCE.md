# Performance and Resource Usage

All numbers below come from specific runs on the development host. They are **not guarantees** across hardware, DPI, refresh rates or Windows builds. Raw evidence lives under `target/` on the test machine and is not committed; each linked report records commands, binary hashes and full tables.

## Budget Reference

The normative budgets live in [P0_PERFORMANCE_BUDGET.md](P0_PERFORMANCE_BUDGET.md). Summary of the thresholds referenced below:

| Metric | P0 threshold |
| :--- | :--- |
| Idle handles (`GetProcessHandleCount`) | ≤ 120 |
| Idle threads | ≤ 6 |
| Idle Private Bytes | ≤ 20 MB |
| Idle Private Working Set | ≤ 15 MB |
| Idle CPU (one core) | mean ≤ 0.1%, 1 s peak ≤ 0.5% |
| Idle GPU utilization | mean < 0.5% |
| Idle disk I/O | ≈ 0 |
| Hook synchronous hold (app paths) | ≤ 50 ms hard cap |
| Explorer cross-process call path | ≤ 5 ms (10 ms fallback threshold) |

> **Current `main` tradeoff (2026-12-28, after v0.1.1):** to make minimize animation reliable on real windows, `crates/hook/src/lib.rs` now uses `CAPTURE_PRE_BUDGET_MS = 10 ms`, `CAPTURE_BUDGET_MS = 45 ms`, and `GATE_DEADLINE_MS = 70 ms` (previously 6 / 18 / 34 ms). This knowingly exceeds the P0 ≤ 50 ms hard cap on noisy hosts; clean runs measured minimize `total_hold_ms` up to 82.83 ms (orig `ShowWindow` 20.29 ms + capture 37.89 ms + gate wait 22.68 ms). The 50 ms P0 target is therefore **not met** by the current `main` branch and must not be reported as PASS.

## Resource Evidence Matrix

| Run | Date | Baseline / binaries | Method | Key result | Verdict |
| :--- | :--- | :--- | :--- | :--- | :--- |
| P2-C final acceptance | 2026-12-26 | `7b3fda9` working tree, pre-tray 60s idle | 600 s wait + 60×1 s | 109 handles, 4 threads, Private Bytes 1.402 MB, PWS 0.449 MB, CPU 0%, GDI/USER 0/4 | Historical PASS at that snapshot; **superseded** by P1-4 below |
| P1-4 formal 10-minute | 2026-12-28 | `ce73892` working tree (`lumendockd.exe` `c966f87b…`, `lumen_hook.dll` `33d913dc…`), default launcher (`--inject-explorer --auto-inject`) | 600 s idle wait + 60×1 s idle + 6 recorded min/restore cycles + 10 s settle + 60×1 s post; ETW not excluded | Idle handles **145**, peak **165**, post/final **152**; PWS 0.578 MB; Private Bytes 1.621 MB; CPU 0%; GPU 0%; threads 5; disk 0 B/s | Execution PASS; **handle budget FAIL** (`budget.met=false`) |
| Short sample on v0.1.1 code | 2026-12-28 | Release binaries immediately before the version-only 0.1.1 bump | `resource_test.py --idle-s 3 --post-s 2 --cycles 2` (2 cycles, non-formal) | Idle handles **141**, peak **156**, post **148**; Private Bytes 1.56 MB; CPU 0%; active peak WS 24.5 MB | Non-formal; consistent with handle FAIL |
| Faulty intermediate runs | 2026-12-27 – 2026-12-28 | Earlier attempts | Preserved under `target/.../_dev/` | e.g. failed auto-inject attempt, cycle-1 capture spike | Excluded from clean evidence |

### P1-4 formal run details (2026-12-28)

- **Environment:** Windows 11 build 26300, 12 logical cores, Python 3.12.10 / psutil 7.2.2, 125% system scaling. The test app was launched DPI-aware (`LUMEN_TEST_APP_DPI_AWARE=1`) so the physical window stayed 980×680; the product budget and features were not changed.
- **Launch:** parameterless `lumen-launch.exe` (`daemon --inject-explorer --auto-inject`); foreground was established with a real click so auto-inject genuinely injected the test app.
- **Idle breakdown (n=60):** handles 145 (p50 145, p95 145, max 145); PWS 0.5781 MB; Private Bytes 1.6211 MB; Working Set 10.0938 MB; CPU 0.0%; GPU 0.0%; threads 5; I/O 0 B/s; GDI/USER 10/7.
- **Post/final (n=60):** handles mean 152.1 (max 154); PWS 0.9865 MB; Private Bytes 1.9902 MB; threads mean 4.85 (max 7); CPU/GPU 0%.
- **Handle attribution (final 152):** `EtwRegistration` 78, `Event` 19, `Key` 15, `File` 8, `WaitCompletionPacket` 6, `IoCompletion` 5, `IRTimer` 4, `Semaphore` 4, `ALPC Port` 3, `Directory` 2, `TpWorkerFactory` 2, `WindowStation` 2, `Desktop` 1, `Mutant` 1, `SchedulerSharedData` 1, `Section` 1. ETW 78 / non-ETW 74 is reference only; the budget check uses 152.
- **Drift:** idle 145 is flat across 60–600 s; post 152 is flat across 60 s; the +7 delta after the first animation is one-time lazy initialization (ETW +4, Event +1, IoCompletion +1, ALPC +1), not growth per cycle.
- **Artifacts:** `target/p1_final_remediation_evidence/resource_formal_10min_clean/` (`resource_formal.json`, `samples_idle.csv`, `samples_post.csv`, `animation_peak_series.json`, `daemon_handle_types_final.json`).
- **Pending decision:** whether to revise the P0 handle budget scope (e.g. separate ETW provider registrations) or change features to stay under 120. No budget was modified and no feature was removed.

## Hook Latency

Report: [P1_FINAL_HOOK_LATENCY_REPORT.md](P1_FINAL_HOOK_LATENCY_REPORT.md) · Date: 2026-12-27 · Baseline: `ce73892` working tree (`lumendockd.exe` `c966f87b…`, `lumen_hook.dll` `33d913dc…`) · Host: Windows 11, 12 cores, 1920×1080 @ 180 Hz.

Metric: `total_hold_ms = T_HOOK_RETURN − T0` (includes the original Windows API call); nearest-rank percentiles.

| Path | n | Decision | total_hold p50 / p95 / max (ms) | orig_ms p50 / p95 / max | hook_added p50 / p95 / max | > 50 ms |
| :--- | ---: | :--- | :--- | :--- | :--- | ---: |
| App minimize | 20 | 20 animate | 38.247 / 44.096 / 47.535 | 11.306 / 17.482 / 17.839 | 26.570 / 30.411 / 31.035 | 0 |
| App restore | 20 | 20 animate | 17.765 / 21.352 / 22.681 | 16.301 / 19.789 / 20.858 | 1.483 / 1.823 / 2.067 | 0 |
| External helper minimize (`ShowWindowAsync`) | 10 | 10 native | 1.213 / 1.854 / 1.854 | 0.024 / 0.086 / 0.086 | 1.158 / 1.768 / 1.768 | 0 |
| External helper restore (`ShowWindowAsync`) | 10 | 10 native | 1.283 / 2.918 / 2.918 | 0.018 / 0.035 / 0.035 | 1.260 / 2.887 / 2.887 | 0 |
| Explorer taskbar paths | — | — | **NOT VERIFIED** | — | — | — |

Caveats disclosed in the report:

- Windows `ShowWindow` and `PrintWindow` internal time is not preemptible. Auxiliary runs recorded OS spikes up to `orig_ms = 248.901 ms` (`external_latency_attempt1_os_spike`, preserved). The Hook's own synchronous work is bounded by the budgets current at that run (pre-capture 6 ms, post-capture 18 ms, 34 ms gate deadline, bounded cleanup); the 2026-12-28 commits on `main` after v0.1.1 raise these to 10 / 45 / 70 ms as noted above.
- Hook-added cost during minimize is dominated by synchronous `PrintWindow` + first-frame gate; restore is ~1.5–2.1 ms of Hook overhead.

## First-Frame Presentation and Visual Checks

Report: [P1_FINAL_VISUAL_PRESENTATION_REPORT.md](P1_FINAL_VISUAL_PRESENTATION_REPORT.md) · Date: 2026-12-27.

- **DWM confirmation:** 20/20 minimize samples; `t_first_sig − t_first_dwmflush_end` p50 0.016 / p95 0.031 / max 0.035 ms; `first_frame` signaled strictly after `DwmFlush() == S_OK` and 0.026–0.061 ms before entering the original API.
- **Blank probe:** 3/3 animated cycles, 0 blank detected.
- **Screen probe:** 14 minimize samples, 0 blank; observed state sequence window → ghost → ghost_small → minimized; restore minimized → ghost_small → ghost → window. (Host desktop uses an animated wallpaper, so classification uses the test-app palette signature.)
- **Cadence probe:** 3/3 animate; minimize visual change interval mean ≈ 16.3–16.9 ms, restore ≈ 16.6–16.7 ms on 180 Hz (target 16.67 ms at 3× refresh divisor = 60 fps).
- **Overlap / residue:** remediation 12/12, cross-process 18/18, rapid restore 210 ops, multi-window 20 scenarios — all 0 double-visible samples and 0 Ghost residue.

## Post-Fix Validation (2026-12-28, main after v0.1.1 — not in v0.1.1 release assets)

- **Environment:** Windows 11 build 26300, AMD Ryzen 5 4600H (6C/12T), 1920×1080 @ 180 Hz, 96 DPI; isolated test daemon (suffix), test app 1225×850; 8 minimize/restore cycles per case plus a warm cycle.
- **Method:** `anim_cross_process_test.py` rig primitives, `HOOKTRACE`/`ANIM`/`RTRACE` local traces; release benchmark `cargo test --release -p lumendockd bench_1080p_render_frame -- --ignored --nocapture`.
- **Object:** `target/release` binaries built from `main` after v0.1.1 (not included in the published v0.1.1 assets).

| Case | Animated | Dropped | Minimize `total_hold_ms` | Steady raster p95 | Steady frame max | Interval max |
| :--- | :---: | :---: | :---: | :---: | :---: | :---: |
| Normal 1225×850 (canvas 1431×965) | 18/18 | 0 | 38.14–46.72 ms | 5.74–9.17 ms | 11.78–15.07 ms | 16.67 ms |
| Maximized 1920×1032 (canvas 1920×1065) | 18/18 | 0 | 45.56–82.83 ms | 3.25–5.30 ms | 8.22–8.28 ms | 16.67 ms |

- 1080p benchmark (1920×1065 canvas, 1920×1032 source, 28 tiles, 22 frames, 5 reps): serial p50 6.074 / p95 13.372 / max 14.057 ms; persistent 4-thread band pool p50 3.099 / p95 4.950 / max 5.497 ms.
- Tradeoffs: 10/45/70 ms Hook budgets exceed the old P0 50 ms hold cap (maximized minimize up to 82.83 ms in the final clean run); cold UIA target cache can still make the first minimize fall back natively. P1-4 handle budget remains **FAIL**.

## Rendering Cost (Historical P2-C)

From [P2_C_FINAL_ACCEPTANCE_AND_DELIVERY_REPORT.md](P2_C_FINAL_ACCEPTANCE_AND_DELIVERY_REPORT.md) (2026-12-26, 60 Hz target, 24 tiles, 350 ms):

- Steady raster p50 ≈ 6.0–6.4 ms; steady frame p50 ≈ 7.1 ms; interval p50 ≈ 17.0 ms (≈ 59 fps).
- CPU R0 steady-frame p95 **did not meet** the original P0 R1/R2 frame targets; this remains a disclosed CONDITIONAL PASS item requiring a product decision.
- CPU rasterization accounts for most steady-frame cost; capture, Hook `PrintWindow`, first-frame `DwmFlush` and the 350 ms duration dominate end-to-end latency.
- GPU device route (D3D11 + DirectComposition) and minimize zero-copy were evaluated and marked **NO-GO**.

## Supplementary Local Comparison: TranslucentTB (2026-12-28, non-formal)

A one-off 30-second idle comparison on the same host (12 logical cores, Windows 11) between the installed TranslucentTB `2026.4.0.0` (Microsoft Store, desktop clear) and `lumendockd.exe daemon` v0.1.1 idle (no Explorer injection to avoid altering the host desktop). Data: local `target/performance_comparison/translucenttb_vs_lumen_dock.json` (not committed). This is not a controlled benchmark and the tools do different work: TranslucentTB continuously maintains taskbar appearance, while Lumen Dock animates on demand.

| Metric (30 s idle sample) | TranslucentTB 2026.4.0.0 | Lumen Dock v0.1.1 (idle) |
| :--- | ---: | ---: |
| CPU, one core | 1.36% | 0.0% |
| CPU, share of 12 cores | 0.11% | 0.0% |
| Working Set (RSS) average | 19.64 MB | 9.74 MB |
| Private Bytes average | 58.35 MB | 1.57 MB |
| Handles | 612 | 141 |
| Threads | 15 | 5 |

Additional notes: TranslucentTB's process excludes its injected `ExplorerHooks.dll` / `ExplorerTAP.dll` in Explorer; Lumen Dock's `lumen_hook.dll` (~285 KB) is also counted in injected processes, not in the daemon figures. TranslucentTB had been running ~7.7 h with lifetime average 0.744% one core. During Lumen Dock animation the short sample showed 16.3% one-core average over 2.98 s (four 350 ms animations), active peak WS 24.5 MB and peak handles 156.

## Not Verified

- Current 2026-12-28 bugfix commits on `main` after v0.1.1 (budget changes, maximize animation removal, parallel rasterizer) are not in the v0.1.1 release assets and are not yet covered by the formal 10-minute resource test.
- Formal 10-minute resource test on v0.1.1 binaries (only a 3 s/2 s/2-cycle short sample exists).
- Real Explorer taskbar latency and clean-Explorer Hook version.
- Refresh rates 60/120/144 Hz, 4K, multi-display, high/mixed DPI.
- 8 h idle soak, 10,000-animation soak, Explorer restart ×20, UWP/WinUI/Electron, elevated/protected windows.
- Stress-under-load frame pacing and frame-drop behavior beyond the ad-hoc cadence probe.
