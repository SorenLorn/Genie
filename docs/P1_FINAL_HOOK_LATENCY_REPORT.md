# Lumen Dock — P1 最终 Hook 延迟与有界安全路径报告（F-03 / F-04）

- 日期：2026-12-27
- 仓库：`G:\Github-Warehouse\Lumen Dock`
- 基线：`main @ ce7389280d058c34311cac5ed3e2f88bb469937a`（未 commit / 未 push；保留全部既有未提交改动）
- 对应独立审查：`docs/P1_INDEPENDENT_FINAL_REVIEW.md` 中 F-03（T_hold 计量口径）与 F-04（有界安全路径）
- 最终 Release 二进制（`target/p1_final_remediation_evidence/build_checks.txt` 记录）：
  - `lumendockd.exe` 587,776 B，`2026-12-27T20:42:46+0800`，SHA256 `c966f87be50b84e8650ff8bd196a3945fd6424de5083257a65523732d935fc4c`
  - `lumen_hook.dll` 257,024 B，`2026-12-27T20:59:34+0800`，SHA256 `33d913dc585c3088fb9b52e5532c1799170737ecd7efcc5d0c8a0942a7c89c50`
  - `lumen-uia-helper.exe` 236,544 B，`2026-12-27T20:42:43+0800`，SHA256 `be9dcdf12d0044f152ed3c117234da4bcbcf52e068528c23b2cc1f7db50c0b25`
  - `lumen-test-app.exe` 150,016 B，`2026-12-27T16:16:55+0800`，SHA256 `b1b4664cd09cabf2d6f8631e586e78dd4a9085229f0761999dc6c6fc8ed456b9`
  - `lumen-launch.exe` 233,472 B，`2026-12-27T02:11:37+0800`，SHA256 `5c9bb32fbc1da6d6c0d79d4f698f68bcf84d939b55876ed9e2264bdf5772237b`

---

## 1. 结论摘要

| 项目 | 结论 |
|---|---|
| F-03 Hook 延迟计量口径 | **PASS**（按 T_HOOK_RETURN - T0 计量，不再仅统计原始 API 返回前） |
| F-04 有界安全路径 | **CONDITIONAL PASS**（Hook 自身同步部分有界并已实测；Windows 原始 `ShowWindow` 与 `PrintWindow` 内部耗时无法抢占，单独计量并如实披露） |
| P0 50 ms 硬上限（最终 20-cycle 样本） | **40/40 次 ≤ 50 ms**（Minimize max 47.535 ms；Restore max 22.681 ms；`>50ms count = 0`） |
| P0 Explorer ≤5 ms（>10 ms 回退） | 外部异步调用路径 p95：Minimize 1.854 ms / Restore 2.918 ms（≤5 ms）；**真实 Explorer 任务栏路径 NOT VERIFIED**（本宿主无法安全自动化真实任务栏） |
| 首帧确认先于放行真实窗口 | **20/20 Minimize 样本均满足**：`first_frame` 仅在 `DwmFlush()==S_OK` 之后置位，且 `t_first_sig <= api_enter <= api_return`（见 `docs/P1_FINAL_VISUAL_PRESENTATION_REPORT.md`） |

**解释（不虚报）**：P0 的 50 ms 硬上限按 `T_HOOK_RETURN - T0`（含原始 Windows API）检查。本次最终 20-cycle 正式样本全部满足；但宿主噪声下附加对照运行中，Windows 原始 `ShowWindow` 本身出现了 20.97–23.05 ms，甚至 248.9 ms 的 OS 级停顿（`external_latency_attempt1_os_spike` 与 `external_latency` 的辅助 app cycle 均保留为原始证据）。原始 Windows API 的执行时间不受 Hook 控制，不可承诺任何条件下的绝对 50 ms 上界；Hook 自身额外同步部分（capture 预算 + gate deadline + IPC/cleanup）均有明确上界，且已与本项目不可控的 OS API 时间分开记录。

---

## 2. F-03：T_HOOK_RETURN - T0 计量口径

### 2.1 定义与实现

在 `crates/hook/src/lib.rs` 中：

- `T0`：Hook 入口（`HookEntry::capture()`，`hook:61-72`；`dispatch_show_call:2508` 等入口写入 `TRACE_T0`）。
- `T_API_ENTER`：调用原始 Windows API 前（`api_enter`）。
- `T_API_RETURN`：原始 Windows API 返回时（`api_return` / `t9`）。
- `T_HOOK_RETURN`：Hook 完成全部同步前置/后置工作（事件/Section 创建、IPC、`finish_restore_event`、`start_cleanup` 等）并即将返回调用方前的最后时刻（`dispatch_show_call:2544-2556` 等；cleanup 线程通过 `Arc<AtomicI64>` 接收该时刻后写 trace）。
- 正式阻塞指标：`total_hold_ms = (T_HOOK_RETURN - T0) / QPC_freq * 1000`（`trace_hook_cleanup:1601-1750`；解析脚本 `scripts/latency_analysis.py` 直接由原始 QPC 重算，`field_vs_raw_max_abs_diff_ms = 0.005 ms`）。
- 分段字段：
  - `pre_api_ms = T_API_ENTER - T0`
  - `orig_ms = T_API_RETURN - T_API_ENTER`（Windows API 耗时，单独计量）
  - `post_api_ms = T_HOOK_RETURN - T_API_RETURN`（Hook 后置同步工作）
  - `hook_added_ms = total_hold_ms - orig_ms`
  - `pw_ms`（PrintWindow 内部耗时）、`capture_ms`（capture 段）、`capture_total_ms`、`post_ms`（Hook→daemon 早期 prepare IPC + token 写入）、`gate_wait_ms`（gate 等待）、`setup_t1_t0_ms`（事件/Section 创建阶段）。
- `HOOKTRACE` 同步写入 `decision`、`reason`、`presented`、`animate_requested/animate_started/animate_presented/state`、`cancel_*`、`cloak_*`、`uncloak_*`、`retry_count`、`fallback_reason`（F-11/F-02 诊断）。

### 2.2 两阶段准备与 capture 与 daemon 重叠（F-04）

`crates/hook/src/lib.rs:begin_animation`（1875 起）在 `PrintWindow` 之前就发出 Hook 事件（`PostMessageW`），`crates/daemon/src/daemon.rs:handle_event` 422 处提前创建 Ghost/GDI/画布；`crates/daemon/src/render.rs:wait_for_capture_ready`（266）在读取共享像素与渲染前，用高精度定时器有界等待 `capture_ready_event`（最大 40 ms）并由 `crates/daemon/src/render.rs:render_genie` 在收到 `capture_ready` 后才提交首帧。Hook 只有完成 `PrintWindow` 且通过预算检查后才 `SetEvent(capture_ready_event)`（`hook:2093-2110`）。该重叠把 daemon Ghost 创建/GDI 准备（约 4–6 ms）移出关键路径，显著降低 T_HOOK_RETURN 与 gate 超时概率。

### 2.3 正式 20-cycle App 延迟分布（最终 Release）

命令：
`python scripts/anim_timeline_test.py --out target/p1_final_remediation_evidence/latency_final_20cycles --cycles 20 --dwell 0.8 --duration-ms 350 --tiles 24 --trigger appmsg --cursor 536,1040 --warmup 0`

原始数据：`target/p1_final_remediation_evidence/latency_final_20cycles/{trace.log,timeline.json,latency_analysis.json}`。
20/20 Minimize 与 20/20 Restore 全部 `decision=animate`、`presented=1`，`DTAIL ok=true` 40/40，`RTRACE` 40/40，`states_ok=true`。

统计口径：QPC 原始时间戳；分位数为 nearest-rank（`ceil(p*n)`）。单位 ms。

| 路径 | n | 决策 | `total_hold_ms` p50 / p95 / max (min) | `pre_api_ms` p50 / p95 / max | `orig_ms` p50 / p95 / max | `post_api_ms` p50 / p95 / max | `hook_added_ms` p50 / p95 / max |
|---|---:|---|---|---|---|---|---|
| App Minimize | 20 | 20 animate/first_frame_presented | **38.247 / 44.096 / 47.535** (35.288) | 26.486 / 30.331 / 30.954 | 11.306 / 17.482 / 17.839 | 0.087 / 0.127 / 0.136 | 26.570 / 30.411 / 31.035 |
| App Restore | 20 | 20 animate/cloaked_restore | **17.765 / 21.352 / 22.681** (15.347) | 0.281 / 0.464 / 0.730 | 16.301 / 19.789 / 20.858 | 1.171 / 1.392 / 1.489 | 1.483 / 1.823 / 2.067 |

App Minimize 分段明细（p50 / p95 / max ms）：

| 字段 | p50 | p95 | max |
|---|---:|---:|---:|
| `setup_t1_t0_ms` | 0.244 | 0.564 | 0.940 |
| `pw_ms`（PrintWindow） | 11.280 | 14.930 | 15.710 |
| `capture_ms` | 13.080 | 16.640 | 17.230 |
| `post_ms`（Hook→daemon prepare IPC） | 0.030 | 0.090 | 0.190 |
| `gate_wait_ms` | 12.580 | 13.740 | 13.800 |

> `total_hold_ms > 50` 计数：**0/40**。App Minimize 全部 20 次 `first_frame` 在 `DwmFlush` 确认后发出，`t_first_sig - t0` p50 26.452 / p95 30.299 / max 30.928 ms；`T_API_ENTER` 在首帧信号后 0.026–0.061 ms 进入。

### 2.4 各路径汇总

| 路径 | n | 决策 | `total_hold_ms` p50 / p95 / max | `orig_ms` p50 / p95 / max | `hook_added_ms` p50 / p95 / max | >50 ms |
|---|---:|---|---|---|---|---:|
| 普通 App Minimize | 20 | 20 animate | 38.247 / 44.096 / 47.535 | 11.306 / 17.482 / 17.839 | 26.570 / 30.411 / 31.035 | 0 |
| 普通 App Restore | 20 | 20 animate | 17.765 / 21.352 / 22.681 | 16.301 / 19.789 / 20.858 | 1.483 / 1.823 / 2.067 | 0 |
| Explorer Minimize | — | **NOT VERIFIED** | — | — | — | — |
| Explorer Restore | — | **NOT VERIFIED** | — | — | — | — |
| 外部进程 Minimize（`ShowWindowAsync`，helper） | 10 | 10 native/cross_process_minimize_native | **1.213 / 1.854 / 1.854** | 0.024 / 0.086 / 0.086 | 1.158 / 1.768 / 1.768 | 0 |
| 外部进程 Restore（`ShowWindowAsync`，helper） | 10 | 10 native/cross_process_restore_native | **1.283 / 2.918 / 2.918** | 0.018 / 0.035 / 0.035 | 1.260 / 2.887 / 2.887 | 0 |

外部路径原始数据：`target/p1_final_remediation_evidence/external_latency/trace.log`、`external_path_latency.json`、`latency_analysis.json`（10/10 外部 Minimize/Restore 成功；含 `xproc_caller.py` 每次 `call_ms` 记录；`--sync-show` 仅作辅助，未把非 iconic 状态的 ShowWindow 误算入 Hook 计数）。

**Explorer 路径说明**：本宿主无法安全自动操作真实 Explorer 任务栏；外部 helper 仅覆盖相同 `caller_pid != target_pid` 分支，绝不冒充真实 Explorer。真实 Explorer 使用异步还是同步 `ShowWindow` 尚未验证（如为同步 `ShowWindow`，其回调内原始 OS API 时间应单独看 `orig_ms`，Hook 额外开销仅约 1.2–2.9 ms）。

### 2.5 辅助/对照运行中保留的 OS API 抖动证据（不隐藏）

1. `target/p1_final_remediation_evidence/external_latency` 的 trace 同时包含该脚本用于准备窗口的 App Minimize/Restore 辅助调用（11 组）。其中：
   - 1 次 Minimize `gate_timeout`：`orig_ms=23.047`、`pre_api=34.749`、`total_hold=57.927`（OS `ShowWindow` 自身 23 ms + gate 34 ms）；
   - 1 次 Minimize `animate`：`orig_ms=20.973`、`total_hold=54.328`（Hook 额外 33.355 ms，其余为 OS API）；
   - 该 11 组中 9/11 Minimize 与 11/11 Restore 正常动画，Restore `hook_added` p50 1.904 / max 3.318 ms，无 >50 ms。
2. `target/p1_final_remediation_evidence/external_latency_attempt1_os_spike`（已保留）：一次宿主级停顿导致 App Minimize `orig_ms=248.901`、`total_hold=343.943`（同次运行 `hook_added` 95.042 含被 OS 停顿影响的等待），外部 Restore 也出现 `orig_ms=50.989`、`total_hold=54.584`。该文件用于证明存在 OS API 不可控停顿；不作为正常延迟分布。
3. 最终 20-cycle 正式样本（2.3）无任何 >50 ms 样本。

### 2.6 关键修复点（F-03 / F-04 代码位置）

| 项目 | 文件:行 | 行为 |
|---|---|---|
| T0 / 入口 | `crates/hook/src/lib.rs:61-72`, `2508-2513` | `HookEntry::capture`，所有 Hook 入口统一记录 |
| T_HOOK_RETURN 回传 | `crates/hook/src/lib.rs:2546-2593`, `2667-2714`, `2754-2763` | cleanup 线程通过 `Arc<AtomicI64>` 接收最终返回时刻；fallback trace 在返回前使用同一时刻 |
| 分段 trace | `crates/hook/src/lib.rs:1601-1750` | 输出 `t0/t1/t2/t3/t9/api_enter/api_return/t_hook_return` 与 `pre_api_ms/orig_ms/post_api_ms/total_hold_ms/hook_added_ms/pw_ms/capture_ms/post_ms/gate_wait_ms` |
| 预 capture 预算 | `crates/hook/src/lib.rs:109-115`, `2011-2038` | `CAPTURE_PRE_BUDGET_MS=6ms`；超预算立即 `capture_budget_before_printwindow` 原生回退（不调用 PrintWindow） |
| capture 超预算 | `crates/hook/src/lib.rs:2095-2110` | `CAPTURE_BUDGET_MS=18ms`；超预算取消动画并原生回退；`LUMEN_TEST_CAPTURE_POST_DELAY_MS` 故障注入实测 |
| 高精度 timer gate | `crates/hook/src/lib.rs:523-625` | `CreateWaitableTimerExW(HIGH_RESOLUTION)` + `SetWaitableTimer`；创建/设置失败不再回退普通 timeout，直接 `gate_timer_unavailable`；无忙等/Sleep 轮询 |
| gate 失败取消/通知 | `crates/hook/src/lib.rs:2266-2299`, `666-704` | 超时/失败置 `cancel` event 并向 daemon UI 线程发 `CANCEL_GHOST_MSG_NAME`（不记录 pending cancel/cache invalidation），立即 DWM-cloak 已显示 Ghost |
| 有界 cleanup | `crates/hook/src/lib.rs:1455-1567` | mapped 2s / uncloak 5s / done 5s，均同时监视事件目标 daemon 进程句柄；无无限等待 |
| daemon capture 等待 | `crates/daemon/src/render.rs:266-341` | 有界 `wait_for_capture_ready`（高精度 timer；失败仍有有界 Wait）；取消/超时销毁预创建 Ghost，不显示空白帧 |
| 主轮询相关 | `crates/hook/src/lib.rs:2943-3028` | `init_thread` 改为事件驱动 + `WaitForSingleObject(DAEMON_PROC)`；去 300ms 轮询，退出时关闭旧 Process HANDLE |

### 2.7 F-04 边界说明与补救验证

- **原始 Windows API 不可抢占**：`ShowWindow` 回调内的系统耗时（`orig_ms`）和 `PrintWindow` 内部耗时（`pw_ms`）不受 Hook 控制。
- **为何不把 PrintWindow 丢到 worker 线程**：已实测（`target/p1_final_remediation_evidence/notes/printwindow_worker_block_probe.{txt,py}`）：当目标窗口 UI 线程位于 Hook 回调内且不泵消息时，从另一线程调用 `PrintWindow(PW_RENDERFULLCONTENT)` 在 1.0 s 内不返回（跨线程 SendMessage 等待目标 UI 线程），会死锁；因此保持同步 PrintWindow + 前后预算/超预算取消 + 单独计量 `pw_ms`。
- **故障注入实测**（`target/p1_final_remediation_evidence/remediation_regression/remediation_regression.json`，最终 Release）：
  - `gate_timer_unavailable_fallback`（`LUMEN_TEST_FAULT=gate_timer_fail`）：`decision=native_fallback reason=gate_timer_unavailable`，立即回退，总时长 ≤50 ms；
  - `capture_prebudget_fallback`（`LUMEN_TEST_PRE_CAPTURE_DELAY_MS=7`）：`decision=native reason=capture_budget_before_printwindow`，`pw_ms=0 capture_ms=0`（未进入 PrintWindow），总时长 ≤50 ms；
  - `capture_postbudget_fallback`（`LUMEN_TEST_CAPTURE_POST_DELAY_MS=10`）：`decision=native reason=capture_over_budget`，`pw_ms>0 capture_ms>0`（捕获后取消），总时长 ≤50 ms。
- **实测限制**：若 Windows 内部阻塞在 `PrintWindow` / 原始 `ShowWindow` 本身（例如 2.5 节保留的 OS 抖动），Hook 无法在同步 API 内中断它；此时 Harness 记录为 OS API 时间超预算，50 ms 被突破，应视为 Windows API 不可控延迟而非 Hook 额外工作。正式 20-cycle 样本中未出现。

---

## 3. 原始证据索引

- `target/p1_final_remediation_evidence/latency_final_20cycles/trace.log`
- `target/p1_final_remediation_evidence/latency_final_20cycles/timeline.json`
- `target/p1_final_remediation_evidence/latency_final_20cycles/latency_analysis.json`
- `target/p1_final_remediation_evidence/external_latency/`（trace.log, external_path_latency.json, latency_analysis.json）
- `target/p1_final_remediation_evidence/external_latency_attempt1_os_spike/`（保留的 OS 停顿对照）
- `target/p1_final_remediation_evidence/latency_combined_analysis.json`
- `target/p1_final_remediation_evidence/remediation_regression/`（含 `gate_timer_unavailable_fallback` / `capture_prebudget_fallback` / `capture_postbudget_fallback`）
- `target/p1_final_remediation_evidence/notes/printwindow_worker_block_probe.txt`
