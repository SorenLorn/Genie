# Lumen Dock Documentation

This directory is the entry point for all Lumen Dock documentation. User guides, developer guides and architecture notes describe the current implementation; the historical phase reports are preserved unchanged as an audit trail.

> Project home: [README.md](../README.md) · Latest release: [v0.1.1](https://github.com/SorenLorn/Genie/releases/tag/v0.1.1) · Documentation review: [DOCUMENTATION_FINAL_REVIEW.md](DOCUMENTATION_FINAL_REVIEW.md)

## Status Snapshot (2026-12-28)

| Area | Status | Evidence |
| :--- | :--- | :--- |
| Build / unit tests / static checks | PASS | `cargo fmt`, `cargo clippy -D warnings`, `cargo test --workspace`, `cargo build --release --workspace` |
| P1 remediation F-01 – F-12 | PASS, except F-04 CONDITIONAL PASS; F-06 process PASS with handle budget FAIL | [P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md](P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md) |
| Hook latency (app paths) | PASS in historical 20-cycle sample (0/40 > 50 ms, old 6/18/34 ms budgets); current `main` after v0.1.1 uses 10/45/70 ms and exceeds the 50 ms cap on noisy hosts | [P1_FINAL_HOOK_LATENCY_REPORT.md](P1_FINAL_HOOK_LATENCY_REPORT.md), [PERFORMANCE.md](PERFORMANCE.md) |
| First-frame presentation | PASS (20/20 after `DwmFlush`) | [P1_FINAL_VISUAL_PRESENTATION_REPORT.md](P1_FINAL_VISUAL_PRESENTATION_REPORT.md) |
| Formal resource test (P1-4) | Execution PASS; handle budget **FAIL** (145 / 165 / 152 > 120) | [P1_FINAL_RESOURCE_BUDGET_REPORT.md](P1_FINAL_RESOURCE_BUDGET_REPORT.md) |
| v0.1.1 features (tray, settings, scenes) | PASS in automated suites; real VM tray interaction NOT VERIFIED | [P1_P2_FEATURES_AND_DYNAMIC_SCENES_REPORT.md](P1_P2_FEATURES_AND_DYNAMIC_SCENES_REPORT.md) |
| 2026-12-28 bugfixes on `main` after v0.1.1 | Clean diag: normal 18/18 + maximized 18/18 animations, 0 skips, 0 dropped; maximize animation removed; persistent pool p95 4.95 ms at 1920×1065. Suites: p1_p2 5/5, fallback 4/4, remediation 12/12, cross 18/18. **Not in v0.1.1 release assets.** | Local evidence under `target/fix_evidence_20261228/` + [DOCUMENTATION_FINAL_REVIEW.md](DOCUMENTATION_FINAL_REVIEW.md) |
| Real VM acceptance (Explorer, DPI, refresh rates, soak) | NOT VERIFIED | [P1_FINAL_RESOURCE_BUDGET_REPORT.md](P1_FINAL_RESOURCE_BUDGET_REPORT.md), [README.md](../README.md#limitations--project-status) |

## Find What You Need

| You are… | Start here |
| :--- | :--- |
| **A user** installing, using the tray menu, or troubleshooting animations | [INSTALLATION.md](INSTALLATION.md) · [TROUBLESHOOTING.md](TROUBLESHOOTING.md) |
| **A developer** building, running or testing the workspace | [DEVELOPMENT.md](DEVELOPMENT.md) · [CONTRIBUTING.md](../CONTRIBUTING.md) |
| **A technical reader** understanding the design and safety mechanisms | [ARCHITECTURE.md](ARCHITECTURE.md) · [WINDHAWK_INTERACTION_AND_ANIMATION_RESEARCH.md](WINDHAWK_INTERACTION_AND_ANIMATION_RESEARCH.md) |
| **A maintainer** checking performance, resources or current status | [PERFORMANCE.md](PERFORMANCE.md) · [P0_PERFORMANCE_BUDGET.md](P0_PERFORMANCE_BUDGET.md) |
| **A security reviewer** assessing injection, IPC and trust boundaries | [SECURITY.md](SECURITY.md) |
| **A reviewer / auditor** tracing decisions, reviews and final acceptance | [Current status](#status-snapshot-2026-12-28) · [Reports and historical records](#reports-and-historical-records) |

## Current Guides

| Document | Contents |
| :--- | :--- |
| [INSTALLATION.md](INSTALLATION.md) | Release downloads, installer steps, first run, tray menu, config file, usage rules, uninstall. |
| [TROUBLESHOOTING.md](TROUBLESHOOTING.md) | Why an animation may not play, safe fallback reasons, diagnostic logging, restart, clean reinstall. |
| [DEVELOPMENT.md](DEVELOPMENT.md) | Workspace layout, build commands, CLI usage, automated test suites, installer and CI workflows. |
| [ARCHITECTURE.md](ARCHITECTURE.md) | Components, IPC objects, state machines, budgets, cancellation, cleanup and resource ownership. |
| [PERFORMANCE.md](PERFORMANCE.md) | Budgets, measured results with dates and environments, hook latency, first-frame verification, known gaps. |
| [SECURITY.md](SECURITY.md) | Threat model, protected resources, process isolation, reporting guidance. |
| [DOCUMENTATION_FINAL_REVIEW.md](DOCUMENTATION_FINAL_REVIEW.md) | Independent audit of this documentation set and its verdict. |

## Reports and Historical Records

Reports below are archived snapshots from their stated dates and baselines. Verdicts inside older reports (for example the 2026-12-26 P2-C report showing 109 handles within budget) reflect the binaries tested then and are **superseded** by the 2026-12-28 P1-4 resource report and the current v0.1.1 feature report. Relative links are maintained; some historical reports also contain original absolute local evidence paths.

### Current Remediation, Features and Acceptance (2026-12-27 – 2026-12-28)

| Document | Topic |
| :--- | :--- |
| [P1_INDEPENDENT_FINAL_REVIEW.md](P1_INDEPENDENT_FINAL_REVIEW.md) | Independent review that identified F-01 – F-12 (baseline `ce73892`, historical). |
| [P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md](P1_REVIEW_FINDINGS_REMEDIATION_REPORT.md) | Per-item remediation of F-01 – F-12 with test evidence. |
| [P1_FINAL_HOOK_LATENCY_REPORT.md](P1_FINAL_HOOK_LATENCY_REPORT.md) | Final Hook latency measurement using `T_HOOK_RETURN − T0`, bounded paths, OS spike disclosure. |
| [P1_FINAL_VISUAL_PRESENTATION_REPORT.md](P1_FINAL_VISUAL_PRESENTATION_REPORT.md) | First-frame `DwmFlush` confirmation, blank/screen/keyframe/cadence probes, overlap checks. |
| [P1_FINAL_RESOURCE_BUDGET_REPORT.md](P1_FINAL_RESOURCE_BUDGET_REPORT.md) | Formal 10-minute launcher resource test; P1-4 handle budget FAIL and handle breakdown. |
| [P1_HANDLE_BUDGET_REMEDIATION_REPORT.md](P1_HANDLE_BUDGET_REMEDIATION_REPORT.md) | Handle attribution, historical baselines and budget revision options. |
| [FALLBACK_CONTROLS_AND_LIGHTWEIGHT_SETTINGS_REPORT.md](FALLBACK_CONTROLS_AND_LIGHTWEIGHT_SETTINGS_REPORT.md) | First fallback controls: pause/resume, restart, diagnostics, config persistence. |
| [P1_P2_FEATURES_AND_DYNAMIC_SCENES_REPORT.md](P1_P2_FEATURES_AND_DYNAMIC_SCENES_REPORT.md) | P1/P2 features (v0.1.1): duration/direction switches, exclusion list, dynamic scenes, maximize zoom (historical; maximize animation removed 2026-12-28). |

### P0 — Research, Architecture and Budgets (2026-12-25 – 2026-12-26)

| Document | Topic |
| :--- | :--- |
| [P0_TECHNICAL_RESEARCH.md](P0_TECHNICAL_RESEARCH.md) | Win32 / DWM / D3D feasibility research. |
| [P0_ARCHITECTURE_PROPOSAL.md](P0_ARCHITECTURE_PROPOSAL.md) | Overall architecture proposal. |
| [P0_PERFORMANCE_BUDGET.md](P0_PERFORMANCE_BUDGET.md) | Performance budgets, measurement definitions and acceptance thresholds (normative). |
| [P0_RISK_REGISTER.md](P0_RISK_REGISTER.md) | Risk register. |

### P1 — Prototype Experiments and Cross-Process Restore (2026-12-26 – 2026-12-27)

| Document | Topic |
| :--- | :--- |
| [P1_E1_DWM_TIMING_REPORT.md](P1_E1_DWM_TIMING_REPORT.md) | DWM timing and flicker-free verification. |
| [P1_E1_FINAL_REVIEW.md](P1_E1_FINAL_REVIEW.md) / [P1_E1_INDEPENDENT_REVIEW.md](P1_E1_INDEPENDENT_REVIEW.md) | P1-E1 review and independent review. |
| [P1_E2_HOOK_STABILITY_REPORT.md](P1_E2_HOOK_STABILITY_REPORT.md) | Hook coverage and Explorer stability. |
| [P1_E3_CAPTURE_RELIABILITY_REPORT.md](P1_E3_CAPTURE_RELIABILITY_REPORT.md) / [P1_E3_CAPTURE_DECISION.md](P1_E3_CAPTURE_DECISION.md) | PrintWindow / WGC capture reliability and route decision. |
| [P1_E4_DESIGN_AND_RISK.md](P1_E4_DESIGN_AND_RISK.md) | Taskbar target discovery design and risks. |
| [P1_E4_TASKBAR_DECISION.md](P1_E4_TASKBAR_DECISION.md) | Taskbar targeting route decision. |
| [P1_E4_TASKBAR_LOCALIZATION_REPORT.md](P1_E4_TASKBAR_LOCALIZATION_REPORT.md) | Localized names and AppId targeting experiments. |
| [P1_E4_TASKBAR_TARGET_DISCOVERY_REPORT.md](P1_E4_TASKBAR_TARGET_DISCOVERY_REPORT.md) | Taskbar target discovery report. |
| [P1_E4_1_UIA_LIFECYCLE_ARCHITECTURE_ADR.md](P1_E4_1_UIA_LIFECYCLE_ARCHITECTURE_ADR.md) | UIA lifecycle architecture decision record. |
| [P1_E4_1_ENVIRONMENT_AND_ARCHITECTURE_REPORT.md](P1_E4_1_ENVIRONMENT_AND_ARCHITECTURE_REPORT.md) | Multi-environment and architecture validation. |
| [P1_EXPERIMENTS.md](P1_EXPERIMENTS.md) | Consolidated P1 experiment log. |
| [P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md](P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md) | Cross-process restore cloak fix and PID/gate/handle work. |
| [P1_CROSS_PROCESS_ACCEPTANCE_REPORT.md](P1_CROSS_PROCESS_ACCEPTANCE_REPORT.md) | Cross-process acceptance report. |
| [P1_HOOK_LATENCY_BUDGET_REPORT.md](P1_HOOK_LATENCY_BUDGET_REPORT.md) | Open-loop T0→T9 Hook latency budget report. |

### P2 — Animation Quality, Rendering and UIA Helper (2026-12-26 – 2026-12-27)

| Document | Topic |
| :--- | :--- |
| [WINDHAWK_INTERACTION_AND_ANIMATION_RESEARCH.md](WINDHAWK_INTERACTION_AND_ANIMATION_RESEARCH.md) | Windhawk-style Genie interaction research and code mapping. |
| [P2_ANIMATION_STUTTER_ROOT_CAUSE_REPORT.md](P2_ANIMATION_STUTTER_ROOT_CAUSE_REPORT.md) | Animation stutter root-cause analysis. |
| [P2_ANIMATION_VISUAL_QUALITY_REPORT.md](P2_ANIMATION_VISUAL_QUALITY_REPORT.md) | Visual quality and frame-cadence verification. |
| [P2_ANIMATION_STABILITY_AND_FALLBACK_REPORT.md](P2_ANIMATION_STABILITY_AND_FALLBACK_REPORT.md) | Stability and fallback paths. |
| [P2_ANIMATION_INDEPENDENT_REVIEW.md](P2_ANIMATION_INDEPENDENT_REVIEW.md) | Independent review of the P2 animation round. |
| [P2_ANIMATION_FINAL_ACCEPTANCE_REPORT.md](P2_ANIMATION_FINAL_ACCEPTANCE_REPORT.md) | P2 animation final acceptance report. |
| [P2_A_MINIMIZE_LATENCY_REPORT.md](P2_A_MINIMIZE_LATENCY_REPORT.md) | Hook minimize latency, shared-memory direct write and async cleanup. |
| [P2_B_TASKBAR_TARGETING_REPORT.md](P2_B_TASKBAR_TARGETING_REPORT.md) | AppId-first unique taskbar targeting and cache strategy. |
| [P2_C1_RENDER_BASELINE_AND_DCOMP_SPIKE.md](P2_C1_RENDER_BASELINE_AND_DCOMP_SPIKE.md) | Render baseline and DirectComposition spike. |
| [P2_C1_B1_FAIR_BENCHMARK_AND_RESOURCE_REVIEW.md](P2_C1_B1_FAIR_BENCHMARK_AND_RESOURCE_REVIEW.md) | Fair CPU vs DComp benchmark and resource review. |
| [P2_C1_B2_RESOURCE_ROOT_CAUSE_AND_ROUTE_DECISION.md](P2_C1_B2_RESOURCE_ROOT_CAUSE_AND_ROUTE_DECISION.md) | GPU resource root cause and route decision. |
| [P2_C1_FREEZE_REVIEW.md](P2_C1_FREEZE_REVIEW.md) | P2-C1 freeze review. |
| [P2_C_GPU_RENDER_DIAGNOSIS.md](P2_C_GPU_RENDER_DIAGNOSIS.md) / [P2_C_GPU_FEASIBILITY_REVIEW.md](P2_C_GPU_FEASIBILITY_REVIEW.md) | GPU render diagnosis and feasibility review (**NO-GO**). |
| [P2_C_CPU_1_RASTER_OPTIMIZATION_REPORT.md](P2_C_CPU_1_RASTER_OPTIMIZATION_REPORT.md) | CPU-1 raster optimization (byte-identical). |
| [P2_C_CPU_2_SNAPSHOT_OWNERSHIP_REPORT.md](P2_C_CPU_2_SNAPSHOT_OWNERSHIP_REPORT.md) | CPU-2 snapshot ownership move (no memcpy). |
| [P2_C_CPU_3_MINIMIZE_SNAPSHOT_OWNERSHIP_REPORT.md](P2_C_CPU_3_MINIMIZE_SNAPSHOT_OWNERSHIP_REPORT.md) | CPU-3 minimize zero-copy evaluation (**NO-GO**). |
| [P2_C_CPU_FINAL_PERFORMANCE_AND_ACCEPTANCE_REPORT.md](P2_C_CPU_FINAL_PERFORMANCE_AND_ACCEPTANCE_REPORT.md) | CPU route final performance and P0 accounting. |
| [P2_C_P0_1_UIA_IDLE_RESOURCE_REMEDIATION.md](P2_C_P0_1_UIA_IDLE_RESOURCE_REMEDIATION.md) | UIA handle growth root cause and remediation. |
| [P2_C_P0_1_UIA_HELPER_V2_REMEDIATION.md](P2_C_P0_1_UIA_HELPER_V2_REMEDIATION.md) | UIA Helper v2 remediation. |
| [P2_C_P0_1_UIA_HELPER_FINAL_ACCEPTANCE.md](P2_C_P0_1_UIA_HELPER_FINAL_ACCEPTANCE.md) | P0-1 final acceptance. |
| [P2_C_P0_2_UIA_HELPER_ARCHITECTURE_AND_SPIKE.md](P2_C_P0_2_UIA_HELPER_ARCHITECTURE_AND_SPIKE.md) | Isolated UIA helper architecture and spike. |
| [P2_C_P0_2_UIA_HELPER_ARCHITECTURE_DESIGN.md](P2_C_P0_2_UIA_HELPER_ARCHITECTURE_DESIGN.md) | UIA helper architecture design. |
| [P2_C_P0_2_UIA_HELPER_FINAL_ACCEPTANCE_CHECKLIST.md](P2_C_P0_2_UIA_HELPER_FINAL_ACCEPTANCE_CHECKLIST.md) | P0-2 acceptance checklist. |
| [P2_C_P0_2_1_WORKSPACE_DRIFT_AND_ARCHITECTURE_RECONCILIATION.md](P2_C_P0_2_1_WORKSPACE_DRIFT_AND_ARCHITECTURE_RECONCILIATION.md) | Workspace drift evidence and architecture reconciliation. |
| [P2_C_P0_3_UIA_HELPER_IMPLEMENTATION_REPORT.md](P2_C_P0_3_UIA_HELPER_IMPLEMENTATION_REPORT.md) | P0-3 implementation report. |
| [P2_C_P0_3_UIA_HELPER_FINAL_REVIEW.md](P2_C_P0_3_UIA_HELPER_FINAL_REVIEW.md) | P0-3 independent final review. |
| [P2_C_P0_3_FINAL_DELIVERY_REPORT.md](P2_C_P0_3_FINAL_DELIVERY_REPORT.md) | P0-3 final delivery. |
| [P2_C_FINAL_ACCEPTANCE_AND_DELIVERY_REPORT.md](P2_C_FINAL_ACCEPTANCE_AND_DELIVERY_REPORT.md) | Historical P2-C overall acceptance and delivery (2026-12-26). |
| [RUST_REFACTOR_DELIVERY_REPORT.md](RUST_REFACTOR_DELIVERY_REPORT.md) | Documentation/behavior-preserving Rust refactor delivery report. |
