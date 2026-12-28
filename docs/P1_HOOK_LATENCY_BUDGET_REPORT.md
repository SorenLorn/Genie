# P1 Hook 延迟预算修复报告

> 对应独立审查 P1-3；硬限制依据 `docs/P0_PERFORMANCE_BUDGET.md`：普通 Hook 阻塞（`T_hold`）硬上限 **≤50ms**、设计目标 **20ms**；Explorer/外部跨进程路径 Hook 自身开销 **≤5ms**，超过 10ms 必须回退。
> 本轮未修改 `docs/P0_PERFORMANCE_BUDGET.md`，未放宽或改写时间口径。

## 1. 环境与采样口径

- 环境：Windows 11 build 26300 x64，12 逻辑核，1920×1080@180Hz，96 DPI（`target/p1_cross_process_final_evidence/env_info.json`）；宿主环境测试，不是 VM 验收。
- 计时：`QueryPerformanceCounter`（QPC），统一使用 QPC 差值换算毫秒；不混用系统毫秒定时器打点。
- 定义：
  - **T0**：Hook 入口进入 `do_minimize_before_original()` / `do_restore_before_original()` 的 QPC（`trace_qpc`，早于窗口资格检查）。
  - **T9**：Hook 调用原始 Win32 API 返回到调用方的 QPC。Minimize 在原始 `ShowWindow` 返回后由 `start_cleanup` 处记录 `trace[4]`；Restore 在 `show_window_hook` 等处直接记录原始调用结束 `t_orig1` 并写入 `trace[4]`。清理线程的后续等待不算入 UI 线程阻塞 `T_hold`。
  - **T_hold** = `T9 - T0`（`HOOKTRACE total_hold_ms`）。
  - 分段字段（`HOOKTRACE`）：`pw_ms`（PrintWindow 耗时，来自 `lumen_capture::CaptureInfo.printwindow_ms`）、`capture_ms`（T1→T2，含 PrintWindow + 像素后处理，来自共享内存申请完成后到捕获完成）、`post_ms`（T2→T3，PostMessage daemon）、`gate_wait_ms`（首帧 gate 等待）、`orig_ms`（原始 ShowWindow 调用耗时）、`total_hold_ms`（T0→T9）。`gate` 字段记录 gate 结束 QPC；`orig_start` 记录原始调用开始 QPC。
- 最终二进制（SHA256 见验收报告第 7 节与 `manifest.json`）：`lumen_hook.dll` `e04421a5…`（237056 bytes，17:04:17）、`lumendockd.exe` `0bf9a04f…`（572416 bytes，16:42:29）。
- 采样脚本：`scripts/anim_timeline_test.py`（20 cycles，350ms 动画，cursor 536,1040，真实 release 二进制）；跨进程测试：`scripts/anim_cross_process_test.py`；原始数据：`target/p1_cross_process_final_evidence/latency_final_20cycles/timeline.json`、`trace.log`、`cross_process/cross_process.json`。所有自动化运行使用测试专用 `LUMEN_TEST_DAEMON_SUFFIX` 隔离宿主旧 Hook（生产默认窗口名不变）。

## 2. 修复前问题与根因

独立审查已证实上一版本 `T0→T9` 为 p50/p95/max = **43.43 / 54.50 / 64.25 ms**（超过 50ms 硬上限），原因包括：

1. 首帧 gate 死线为 38ms，且 daemon 只有在 `DwmFlush` 返回后才 `SetEvent(first_frame)`；`DwmFlush` 会阻塞最多一个刷新周期（180Hz 下实测约 5–12ms），把 gate 结束时间额外推后。
2. gate 超时上限未给原始 `ShowWindow` 留足时间：旧 38ms deadline + 原始 minimize 10–17ms，最坏会达到 50–55ms 以上。
3. gate 等待未计入取消预算与剩余时间截断，等在途动画/daemon 响应异常时可能叠加阻塞；普通 `WaitForMultipleObjects(timeout)` 超时还受系统时钟粒度放大（请求 18ms 实际约 27.5ms），超时回退路径实测 51.56ms。
4. 旧版本在跨进程 `ShowWindowAsync` 调用方线程也执行捕获/首帧 gate，Explorer 路径违反 ≤5ms/≤10ms。

## 3. 实施的修复

| 修改 | 位置 | 说明 |
|---|---|---|
| 首帧 gate 信号提前 | `crates/daemon/src/render.rs:1136-1165` | `ShowWindow(ghost, SW_SHOWNOACTIVATE)` 成功后立即进入 BusyGuard 并 `SetEvent(first_frame)`，再执行 `DwmFlush`；gate 只等待“Ghost 已显示”，不再等待刷新周期提交。`DwmFlush` 仍照常执行以保持帧节拍与首帧提交统计。 |
| gate 硬死线收紧到 28ms | `crates/hook/src/lib.rs:69` | `GATE_DEADLINE_MS = 28.0`；以 T0 绝对截止时间（`started + 28ms`，`hook/src/lib.rs:1541`）传入 gate，给原始 minimize（实测 p50 9.55ms / max 11.64ms）和定时器延迟留出硬上限 ≤50ms 的余量。超时/首帧失败/daemon 退出/忙时回退原生，由 cleanup 线程回收事件/共享内存/取消渲染。 |
| gate 高精度超时 | `crates/hook/src/lib.rs:470` `wait_first_frame_or_busy(ev, deadline: Instant)` | 使用 `CreateWaitableTimerExW(CREATE_WAITABLE_TIMER_HIGH_RESOLUTION)` + `SetWaitableTimer` 作为等待句柄，并在所有句柄/定时器创建完成后再按绝对 `Instant` 截止时间计算剩余时长，避免 setup 开销或系统时钟粒度延后 deadline；不支持高精度定时器时退回普通 `WaitForMultipleObjects` timeout。 |
| 取消等待预算化 | `crates/hook/src/lib.rs:72,1507-1508,1618-1619` | `CANCEL_WAIT_BUDGET_MS = 12`，同 HWND 在途动画取消等待受剩余 gate 预算截断；超时直接原生化，不无限等待。 |
| 跨进程不进入 gate/捕获 | `crates/hook/src/lib.rs:1457,1573,1803` | `target_pid != caller_pid` 时 Minimize/Restore 立即返回原生 Fallback，Hook 自身增加开销实测 0.07–0.43ms，不执行 PrintWindow、不等待首帧 gate。 |
| 首帧栅格化加速 | `crates/daemon/src/render.rs:810` `render_identity_frame` | Minimize 首帧 p=0 使用直接行拷贝替代完整单元网格栅格化，降低首帧延迟；后续帧仍走原 Genie 栅格化路径。 |
| 定时器失败退避 | `crates/daemon/src/render.rs:213-238` `wait_ms_or_cancel` | `SetWaitableTimer` 失败时使用 0.05–1ms 退避 sleep，避免忙等烧 CPU；取消事件可打断。 |
| 取消检查加强 | `crates/daemon/src/render.rs:995-1023,1130-1135,1170-1172,1279` | 渲染入口、首帧提交前后、首帧展示后、循环顶部检查 cancel；gate 超时后 daemon 不会显示取消的 Ghost。 |
| 耗时诊断拆分 | `crates/capture/src/lib.rs:42-44,476,512`；`crates/hook/src/lib.rs:1128,1183`（`trace_hook_cleanup`/`trace_hook_fallback`） | PrintWindow/后处理/总捕获/PostMessage/gate/original/总阻塞全部记录 QPC 毫秒；原生回退写独立 HOOKTRACE。 |
| gate 超时测试注入 | `crates/daemon/src/daemon.rs:411,1132` `LUMEN_TEST_DAEMON_DELAY_MS` | 仅测试用 daemon worker 延迟（在 stale 校验后、渲染前），用于验证 gate timeout 回退与取消清理，生产默认 0。 |

## 4. 修复前后对比与本轮实测

> 以下最终数据来自最终 Release 构建（`lumen_hook.dll` `e04421a5…`、`lumendockd.exe` `0bf9a04f…`），`latency_final_20cycles/timeline.json` 与 `trace.log`；`scripts/summarize_final_latency.py` 可复算分位数。

### 4.1 同环境内修复过程对比（180Hz，20 cycles，App 内部 Minimize）

| 版本 | T0→T9 p50 | p95 | max | 说明 |
|---|---:|---:|---:|---|
| 上一轮独立审查（144Hz/125% 环境，不同宿主配置） | 43.43ms | 54.50ms | 64.25ms | 超过 50ms 硬上限 |
| 本轮初版（deadline 38ms，DwmFlush 后 signal；`latency_20cycles`） | 36.20ms | 47.10ms | 55.26ms | 仍有 max 超 50ms；首帧 show 后还被 DwmFlush 延迟 |
| 本轮中间版（deadline 30ms，ShowWindow 后 signal + 高精度定时器；`latency_20cycles_v2`） | 36.73ms | 43.21ms | 43.27ms | 硬上限满足；部分样本达 ~43ms，超时回退路径仍有 39–41ms |
| **本轮最终（deadline 28ms 绝对截止，ShowWindow 后 signal，高精度定时器；`latency_final_20cycles`）** | **29.94ms** | **33.61ms** | **34.10ms** | **全部 20 次为动画（animated=20/20，cancelled=0，fallback=0），states_ok=true，40 条 ANIM 日志；全部 ≤50ms** |

> 注：上一轮独立审查数字来自另一宿主配置（历史证据 144Hz、125% DPI），不能当作同环境严格 A/B；本表同时给出本轮初版/中间版与最终版同环境（180Hz/96DPI）前后数据。

### 4.2 最终版分段耗时（20 cycles，Minimize，ms）

| 指标 | p50 | p95 | max |
|---|---:|---:|---:|
| PrintWindow (`pw_ms`, n=20) | 9.34 | 13.10 | 13.16 |
| 捕获总计 (`capture_ms`, T1→T2, n=20) | 11.02 | 14.64 | 14.86 |
| 捕获模块内部总计 (`capture_total_ms`, n=20) | 10.83 | 14.46 | 14.68 |
| PostMessage (`post_ms`, n=20) | 0.03 | 0.03 | 0.04 |
| gate 等待 (`gate_wait_ms`, n=20) | 8.68 | 9.78 | 9.78 |
| 原始 ShowWindow (`orig_ms`, n=20) | 9.55 | 10.92 | 11.64 |
| **总 Hook 阻塞 (`total_hold_ms`, 20 次 T0→T9)** | **29.94** | **33.61** | **34.10** |
| 首帧 Ghost ShowWindow 时刻（相对 T0, n=20） | 20.62 | 23.94 | 24.88 |
| 首帧 gate 信号时刻（相对 T0, n=20） | 20.63 | 23.95 | 24.89 |
| 首帧 DwmFlush 完成（相对 T0, n=20） | 28.13 | 33.72 | 34.15 |

- 校验说明：最终运行 20/20 次 Minimize 全部动画首帧命中（`animated=true`），无 cancelled/fallback，所有窗口状态断言通过；`gate_wait_ms` 最大 9.78ms，gate 在 Ghost ShowWindow 后约 0.01–0.05ms 内发出（`first_sig - ghost_show`），不再等待 DwmFlush；DwmFlush 在后台完成首帧提交统计。输出可在 `latency_final_20cycles/timeline.json` 与 `trace.log` 复算。
- 分段合计：`capture_ms`（11.02）+ `post_ms`（0.03）+ `gate_wait_ms`（8.68）+ `orig_ms`（9.55）≈ 29.3ms，与 `total_hold_ms` p50 29.94ms 一致（另含 ~0.6ms 共享内存/事件准备及函数调用开销）。
- 冷启动说明：在本轮更早的中间构建/调试运行中，首次 Minimize 曾因冷启动捕获/首帧超过 gate 死线而触发 `gate_timeout` 原生回退（合法安全行为，`total_hold` 仍 ≤36.9ms）；最终构建的 20 cycles 报告中未出现回退。

### 4.3 同进程 Restore（20 cycles）

| 指标 | p50 | p95 | max |
|---|---:|---:|---:|
| Restore T0→T9 (`total_hold_ms`) | 13.62 | 15.00 | 15.08 |
| 其中原始 ShowWindow Restore (`orig_ms`) | 13.36 | 14.72 | 14.83 |
| Restore `post_ms` | 0.18 | 0.37 | 0.57 |

说明：Restore 无首帧 gate；Hook 自身增加开销（`total_hold_ms - orig_ms`，含 transitions 设置、cloak 写入与回读验证、事件对象创建/清理）实测 min/p50/max = 0.18 / 0.27 / 0.45ms，绝大部分时间来自原始 `ShowWindow(SW_RESTORE)` 系统调用。20 次 Restore 全部为同进程动画，cache_hit=20/20，T0→T9 全部 ≤15.08ms（满足 20ms 目标与 50ms 硬上限）。

### 4.4 跨进程 / Explorer 路径

| 场景 | Hook 增加开销 (`total_hold_ms - orig_ms`) | API 调用总耗时（external helper，QPC `call_ms`） | Ghost / 结果 |
|---|---:|---:|---|
| 外部进程 `ShowWindowAsync(SW_RESTORE)` | 0.43 ms | 0.815 ms | 0 Ghost，原生恢复，visible/cloak=0 |
| 外部进程 `ShowWindow(SW_RESTORE)` | 0.42 ms | 21.171 ms（原始同步调用阻塞，Hook 自身仅增加 0.42ms） | 0 Ghost，原生恢复，visible/cloak=0 |
| 外部进程 `ShowWindowAsync(SW_MINIMIZE)` | 0.07 ms | 1.142 ms | 0 Ghost，iconic/cloak=0 |
| 外部进程 `ShowWindow(SW_MINIMIZE)` | 0.13 ms | 6.871 ms | 0 Ghost，iconic/cloak=0 |
| **真实 Explorer 任务栏** | **NOT VERIFIED** | **NOT VERIFIED** | 人工步骤见验收报告；外部辅助进程只验证同一 `caller_pid != target_pid` 代码分支，不冒充真实 Explorer |

### 4.5 Gate 超时与失败回退

- `gate_timeout_fallback`（daemon 注入 `LUMEN_TEST_DAEMON_DELAY_MS=220`）：Minimize 在 28ms 硬死线超时后 `SetEvent(cancel)` 原生最小化，`HOOKTRACE decision=native_fallback reason=gate_timeout`，`total_hold_ms = 36.9 ms`（≤50ms）；daemon 延迟后观察到 cancel，`ANIM ... cancelled=1`，未显示任何 Ghost、无残留；后续 Restore 正常。
- 注：普通 `WaitForMultipleObjects(timeout)` 超时受系统时钟粒度影响（本轮曾实测请求约 18ms 却等待 27.5ms，导致超时回退路径 total_hold=51.56ms）；引入高精度可等待定时器并改为基于 T0 绝对截止时间计算定时器 due 后，超时回退路径同场景修正为 36.9ms；若系统不支持高精度定时器则退回普通 timeout 等待。
- `daemon_unavailable`：daemon 停止后 Minimize/Restore 直接原生回退（`decision=native reason=daemon_unavailable`），无 gate 长时间等待，窗口最终状态正确。
- `dwm_cloak_fail`：Restore cloak 失败立即原生回退，无 Ghost，窗口最终可见且 cloak=0。
- 既有 `snapshot_fail` / `ghost_create_fail` / `uia_timeout` / `helper_exit`：见验收报告 stability faults 结果。

## 5. P0 预算判定

- **普通 App Minimize 硬上限 ≤50ms**：**满足**（p50/p95/max = 29.94 / 33.61 / 34.10ms，全部 20 次 ≤50ms；超时回退场景 36.9ms）。
- **目标 20ms**：Minimize **未达成**（p50 约 29.9ms）。主要构成为同步 PrintWindow ~9.3ms + 原始 ShowWindow ~9.6ms + gate 等待 ~8.7ms（+ 捕获后处理/事件准备约 1.7ms）。本轮选择不把 PrintWindow 移出 Hook 同步路径：捕获必须在原生最小化前完成才能保证快照内容与几何正确；若改为异步抓图会出现最小化后画面不可用或旧帧/闪烁，违反“窗口正确性优先”。后续若必须追 20ms，需要改变捕获架构（例如目标进程预缓存/DWM 缩略图），不能在预算口径上做假。
- **Restore**：**满足** 20ms 目标与 50ms 硬上限（p50/p95/max = 13.62 / 15.00 / 15.08ms，全部 20 次；cache_hit=20/20）。
- **Explorer/跨进程**：外部进程 Hook 增加开销实测 0.07–0.43ms（满足 ≤5ms/≤10ms 回退要求）；`ShowWindowAsync` 调用总耗时为 0.815ms（restore）/1.142ms（minimize）；外部 `ShowWindow` 同步调用总耗时 21.171ms（restore）/6.871ms（minimize）属于原始系统阻塞而非 Hook 新增。**真实 Explorer 路径未自动化 → NOT VERIFIED**。
- **结论建议：CONDITIONAL PASS**（App Minimize 硬上限满足、Restore 达标、跨进程/外部路径 Hook 开销达标；Minimize 目标 20ms 未达成；真实 Explorer 未人工验证）。

## 6. 未完成与 NOT VERIFIED

- Minimize 目标 20ms 未达成（只满足 50ms 硬上限）；`T_hold` 仍受同步 PrintWindow + 原始 ShowWindow 限制。
- 真实 Explorer 任务栏点击/恢复路径：NOT VERIFIED；需 VM/真实桌面人工验收（可设置用户环境变量 `LUMEN_TRACE_FILE` 并重启 Explorer 后注入获取 `caller_role=explorer` trace）。
- 多显示器/不同刷新率/高 DPI VM 未在本轮重新测试；本轮环境为 1920×1080@180Hz、96 DPI。

## 7. 修改文件（延迟相关）

- `crates/hook/src/lib.rs`（gate 参数/绝对截止、取消预算、高精度等待定时器、耗时诊断、跨进程回退）
- `crates/daemon/src/render.rs`（首帧提前 signal、首帧快速栅格化、取消检查、定时器退避）
- `crates/capture/src/lib.rs`（CaptureInfo 时间拆分）
- `crates/daemon/src/daemon.rs`（测试延迟注入 `LUMEN_TEST_DAEMON_DELAY_MS`）
- `scripts/anim_cross_process_test.py`（gate timeout、跨进程开销断言、测试后缀隔离）
- 原始数据：`target/p1_cross_process_final_evidence/latency_final_20cycles/`、`cross_process/gate_timeout_fallback/`、`cross_process/external_*`、`latency_20cycles/` 与 `latency_20cycles_v2/`（初版/中间版对照）
