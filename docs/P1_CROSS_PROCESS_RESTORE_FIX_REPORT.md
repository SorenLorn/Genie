# P1 跨进程 Restore、Cloak 与 Restore 缓存身份修复报告

> 对应独立审查：[P2_ANIMATION_INDEPENDENT_REVIEW.md](P2_ANIMATION_INDEPENDENT_REVIEW.md) 的 **P1-1** 与 **P1-2**。
> 本报告只记录本轮真实修改与真实测试结果；未 commit、未 push、未修改 `docs/P0_PERFORMANCE_BUDGET.md`。

## 1. 基线与工作区

| 项目 | 值 |
|---|---|
| 分支 | `main` |
| HEAD | `ce7389280d058c34311cac5ed3e2f88bb469937a` |
| 工作区 | 保留上一轮动画优化的未提交改动；本轮在其上继续修改，未 reset/checkout/stash/clean |
| 测试环境 | Windows 11 10.0.26300，x64，12 逻辑核，1920×1080@180Hz，96 DPI，底部任务栏 `[0,1032,1920,1080]`（`target/p1_cross_process_final_evidence/env_info.json`） |
| 说明 | 本报告是宿主环境测试，不是 Windows 虚拟机验收；真实 Explorer 任务栏点击无法在当前会话安全自动化，明确列为 NOT VERIFIED |

## 2. P1-1：跨进程 Restore 的 DWM Cloak 失败与双重显示

### 2.1 问题根因

1. `DwmSetWindowAttribute(hwnd, DWMWA_CLOAK, ...)` 只能由窗口所属进程可靠执行；Explorer 或外部进程调用 `ShowWindowAsync(SW_RESTORE)` / `ShowWindow(SW_RESTORE)` 时，Hook 运行在调用方进程，跨进程设置 cloak 返回 `0x80070005 E_ACCESSDENIED`。
2. 旧实现忽略 HRESULT 并继续把 `we_cloaked=true`，随后 Ghost 动画开始播放，而真实窗口从未被隐藏，导致真实窗口与 Ghost 同时可见。
3. 旧 Hook 在 `ShowWindowAsync` 等跨进程入口仍执行 PrintWindow 捕获/首帧 gate，阻塞 Explorer/外部调用方 UI 线程，并且不能保证恢复协调的正确所有权。

### 2.2 修复设计

- **所有 DWM 属性写入检查 HRESULT**：`set_attr_u32()` 返回 `Result<(), i32>`（`crates/hook/src/lib.rs:596`）；新增 `set_cloak_checked()`（`crates/hook/src/lib.rs:619`），写入 `DWMWA_CLOAK` 后回读 `DWMWA_CLOAKED` 验证真实状态，最多重试 3 次；只有验证成功才允许更新 `we_cloaked` 状态。
- **显式区分四类身份**：
  - Hook caller PID：`GetCurrentProcessId()`；
  - target window PID/TID：`GetWindowThreadProcessId(hwnd, ...)`（`target_pid_tid`, `crates/hook/src/lib.rs:386`）；
  - target HWND：`hwnd as usize as u64` 写入 `SnapshotHeader.hwnd`/`target_hwnd` 诊断字段；
  - daemon 进程：`DAEMON_PROC` 句柄（旧句柄在 `init_thread` 中通过 `PROC_LOCK` 安全关闭，见 `crates/hook/src/lib.rs:353,2148+`）。
- **角色分类**：`CallerRole::App/Explorer/External` 与 `caller_role()`（`crates/hook/src/lib.rs:402` 附近）；`caller_role` 写入 `HOOKTRACE`，并且 `--auto-inject` 注入的目标仍按目标 HWND 归属判断，不假设调用方就是窗口所有者。
- **跨进程调用明确走原生回退**：`do_minimize_before_original()`（`crates/hook/src/lib.rs:1457`）与 `do_restore_before_original()`（`crates/hook/src/lib.rs:1573`）在 `target_pid != caller_pid` 时立即返回 `Fallback`，不执行 PrintWindow、不等待首帧 gate、不设置 cloak、不创建 Ghost、不发送 daemon 事件；随后直接调用原始 `ShowWindow`/`ShowWindowAsync`。`ShowWindowAsync` Hook（`crates/hook/src/lib.rs:1803`）因此不再在跨进程调用方线程做任何重工作。
- **同进程 cloak 失败安全回退**：同进程 Restore 设置 cloak 失败（`Err`）时清除 cloak/transitions、移除 in-flight 标记、返回 `Fallback`（`decision=native`, `reason=cloak_set_failed` 或 `cloak_not_verified`）；`begin_animation` 失败、`finish_restore_event`（`:1670`）失败、`abort_restore_before_original()`（`:1707`）、`cleanup_impl()`（`:1054`）与 daemon 死亡路径都会尽量清除 cloak 与 transitions，避免真实窗口永久隐藏。
- **诊断字段**：`HOOKTRACE` 增加 `caller_pid target_pid caller_role t0 t1 t2 t3 t9 gate orig_start pw_ms capture_ms capture_total_ms post_ms gate_wait_ms orig_ms total_hold_ms decision reason`；原生回退单独写 `HOOKTRACE ... decision=native reason=...`（`trace_hook_fallback`, `crates/hook/src/lib.rs:1183`）。
- **测试故障注入**：仅在环境变量 `LUMEN_TEST_FAULT=cloak_fail` 时让 `set_cloak_checked` 返回 `E_ACCESSDENIED`（`crates/hook/src/lib.rs:614`），用于验证 cloak 失败回退，不影响生产路径。
- **捕获耗时拆分**：`lumen-capture` 的 `CaptureInfo` 增加 `printwindow_ms` / `postprocess_ms` / `total_ms`（`crates/capture/src/lib.rs:42-44,476,512`），供 Hook 延迟归因使用。

### 2.3 修改文件与代码位置

| 文件 | 关键位置 | 修改 |
|---|---|---|
| `crates/hook/src/lib.rs` | `daemon_window_names:84`, `wait_first_frame_or_busy:470`, `set_attr_u32:596`, `set_cloak_checked:619`, `caller_role:402`, `read_generation/write_generation:439/448`, `cleanup_impl:1054`, `trace_hook_cleanup:1128`, `trace_hook_fallback:1183`, `begin_animation:1271`, `do_minimize_before_original:1457`, `do_restore_before_original:1573`, `finish_restore_event:1670`, `abort_restore_before_original:1707`, `show_window_hook:1725`, `show_window_async_hook:1803`, 其余 Hook 入口（SetWindowPlacement/CloseWindow/DefWindowProc 紧随其后）, `init_thread:2148` | HRESULT/回读验证、高精度 gate 定时器、跨进程原生降级、角色身份、失败清理、诊断 trace、旧 DAEMON_PROC 句柄关闭、测试窗口后缀 |
| `crates/protocol/src/lib.rs` | `SnapshotHeader` 新增 `target_pid/target_tid/target_create_time/window_generation`（约 :74-80），`PROTOCOL_VERSION = 2` | 目标窗口身份与缓存代际跨进程传递 |
| `crates/capture/src/lib.rs` | `CaptureInfo` 时间拆分（:42-44,476,512） | Hook 延迟归因 |
| `crates/daemon/src/daemon.rs` | `daemon_window_names:48`, `TRAY_ICON_RESOURCE_ID:85`, `snapshot_cache_ttl:398`, `test_daemon_delay_ms:411`, `SnapshotCache:447`, `cache_match_reason:482`, `store_minimize_cache:520`, `target_for:882`, `handle_event:1037` | 缓存身份/诊断、目标校验、测试窗口后缀、托盘 BMP 资源与测试注入 |
| `crates/daemon/src/render.rs` | 取消检查、teardown uncloak 握手（:1310-1352 原有逻辑保持）、首帧信号提前到 ghost ShowWindow 之后（`SetEvent` 在 :1149-1153，`DwmFlush` 在 :1159-1161） | 失败可取消、清理与延迟优化 |
| `crates/test-app/src/main.rs` | `WM_APP_RECREATE:116`, `LUMEN_TEST_APP_SECOND:253` | 仅测试用窗口重建/同 PID 双窗口能力 |
| `scripts/xproc_caller.py` | 新增 | 外部进程调用方辅助脚本（`ShowWindowAsync` / `ShowWindow`） |
| `scripts/anim_cross_process_test.py` | 新增 | 跨进程/缓存/lifecycle/故障回归测试（18 个场景 + NOT VERIFIED 记录） |

### 2.4 验证方法与结果（P1-1）

测试脚本：`scripts/anim_cross_process_test.py`；原始结果：`target/p1_cross_process_final_evidence/cross_process/cross_process.json`（每个场景在 `cross_process/<name>/` 下有 `trace.log`、`daemon_*.log`、`*/log`）。

自动化场景全部通过（18/18）；下表为 P1-1 要求覆盖项及对应证据。真实 Explorer 任务栏点击 **NOT VERIFIED**（无法安全自动化，人工步骤见第 5 节）；外部进程辅助脚本测试的是同一 `caller_pid != target_pid` 分支，不冒充真实 Explorer。

| 场景 | 结果 | 关键断言/证据 |
|---|---|---|
| 同进程 Restore | PASS（`same_process_cycle`） | `HOOKTRACE caller_pid==target_pid==app_pid caller_role=app decision=animate reason=cloaked_restore`；最终窗口 `alive=true iconic=false visible=true cloak=0`；daemon ANIM `cache_hit=1`；监控期间 Ghost 可见但无持续双重显示（overlap span ≤20ms），结束后 Ghost 残留=0；daemon 存活 |
| Explorer 发起 Restore | **NOT VERIFIED** | 环境无法安全自动点击真实任务栏；人工复现步骤见第 5 节 |
| 外部进程 `ShowWindowAsync(SW_RESTORE)` | PASS（`external_showasync_restore`） | 辅助进程 PID ≠ 目标窗口 PID；`HOOKTRACE caller_role=external decision=native reason=cross_process_restore_native`；`hook_added_overhead < 1ms`；无 restore ANIM；监控 `max_ghost=0`；最终 visible/iconic=false/cloak=0；无窗口丢失 |
| 外部进程 `ShowWindow(SW_RESTORE)` | PASS（`external_show_restore`） | 同上原生降级；`ShowWindow` 同步调用本身的耗时来自原始系统调用（`call_ms=21.171`），Hook 自身增加开销实测 0.42ms；无 Ghost、最终可见/cloak=0 |
| 外部进程最小化（补充） | PASS（`external_showasync_minimize`、`external_show_minimize`） | `reason=cross_process_minimize_native`，最终 `iconic=true visible=true cloak=0`，无 Ghost、无阻塞等待 gate；Hook 增加开销 0.07/0.13ms，调用耗时 1.142/6.871ms |
| DWM cloak 成功 | PASS（`same_process_cycle`） | `set_cloak_checked` 回读验证通过；Restore 动画期间真实窗口被 cloak，结束后恢复 `cloak=0`；最终状态正确 |
| DWM cloak 失败 | PASS（`dwm_cloak_fail`） | App 注入 `LUMEN_TEST_FAULT=cloak_fail`；Restore `HOOKTRACE decision=native reason=cloak_set_failed`；无 restore ANIM；无 Ghost；最终 `visible=true iconic=false cloak=0`，无永久隐藏 |
| daemon 不可用 | PASS（`daemon_unavailable`） | 停止 daemon 后 Restore `decision=native reason=daemon_unavailable`、Minimize 同样原生；监控无 Ghost；最终窗口可见且 cloak=0，app/窗口存活 |
| 快速连续 Restore/Minimize | PASS（`rapid_restore`） | 连续快速交替操作后最终 `visible=true iconic=false cloak=0`，Ghost 残留=0，daemon/app 存活，无渲染错误；无持续双重显示 |
| Restore 中窗口销毁 | PASS（`window_destroy_during_restore`） | Restore 动画开始后关闭目标窗口；app 退出、窗口消失、daemon 仍存活、Ghost 残留=0、无卡死或残留 widget |

命中与身份断言在每个跨进程场景都验证了 `hook_hit_cross_process_native_fallback`、`caller_pid`/`target_pid`、`target_hwnd`（详见 JSON 中的 `checks`）。监控约 6ms 采样一次，记录真实窗口与 daemon 可见 Ghost 的并发可见时长；由于 Render Ghost 是覆盖整个 canvas 的分层窗口（其窗口矩形通常大于真实窗口的可见像素矩形），`visible_mismatch_samples` 仅作辅助观测，不作为失败判据；断言采用“真实窗口可见且未 cloak 时与 Ghost 的并发可见持续 span ≤20ms（约一个 60Hz 刷新周期以内）+ 动画结束后 Ghost 残留=0 + 最终状态正确”，可区分瞬时同帧 handoff 与持续双重显示（若未隔离宿主残留 Hook 而让其他应用事件进入同一测试 daemon，曾捕获到 76ms 的持续重叠；使用测试专用 daemon 窗口后缀隔离后不再出现；正式测试 daemon 默认名不受影响）。

### 2.5 P1-1 未解决/限制与结论建议

- 真实 Explorer 任务栏恢复：**NOT VERIFIED**（需人工按第 5 节执行）。
- 跨进程路径按安全优先原则**明确降级为原生恢复**，不播放 Ghost 动画；这是任务允许的安全降级，不是“假定 cloak 成功继续动画”。
- 同进程 Restore 在动画结束卸载 Ghost 的握手瞬间，真实窗口清除 cloak 与 Ghost 销毁是跨进程先后操作；监控可能捕获到 1 个约 6ms 采样点的同帧 handoff 重叠（此时 Ghost 已是 p=0 的最终完整帧，视觉上无第二份窗口），超过 20ms 的持续并发可见才判失败。若独立复审要求绝对零瞬时窗口重叠，需要进一步引入目标进程与 daemon 的同一合成帧原子切换设计（本轮未做，按要求优先保证窗口正确性与不闪烁）。
- **建议判定：CONDITIONAL PASS**（同进程与外部进程安全路径已验证；真实 Explorer 任务栏人工验收未完成）。

## 3. P1-2：Restore 缓存身份修复

### 3.1 问题根因

旧 `SnapshotCache` 以 `header.source_pid`（Hook 调用方 PID）作为缓存身份，而跨进程调用时调用方是 Explorer/外部进程、不是目标窗口所属 PID；并且仅比较 HWND/PID/create_time/rect 不足以区分同 PID 多窗口、HWND 重用和窗口销毁重建。

### 3.2 修复设计

- **统一身份字段**（`SnapshotHeader`，`crates/protocol/src/lib.rs:74-80`）：
  - `target_pid` / `target_tid`：由目标 HWND 调用 `GetWindowThreadProcessId` 得到；
  - `target_create_time`：目标进程创建时间（owner-process Hook 缓存当前进程创建时间；跨进程不进入动画路径）；
  - `window_generation`：per-HWND 代际 token，由 Hook 使用 `SetPropW/GetPropW` 写入/读取（`crates/hook/src/lib.rs:416-432`，属性 `LumenDock.SnapshotGeneration`）；Minimize 写入本序列号，Restore 读取同一属性；
  - `source_pid` 仅保留为 caller/诊断字段，**daemon 缓存匹配完全不使用它**。
- **缓存匹配**：`cache_match_reason()`（`crates/daemon/src/daemon.rs:482`）依次返回明确原因：`hwnd_mismatch`, `ttl_expired`, `target_pid_mismatch`, `process_identity_changed`, `window_generation_unavailable`, `window_generation_mismatch`, `window_gone`, `window_pid_changed`, `process_identity_unavailable`, `dpi_mismatch`, `rect_mismatch`, `hit`。
- **写入校验**：`store_minimize_cache()`（`crates/daemon/src/daemon.rs:520`）拒绝 target_pid/target_create_time/window_generation 为 0、窗口不存在、目标 PID/创建时间不匹配的快照；缓存容量仍为单条、TTL 默认 120s（`snapshot_cache_ttl()` `:398`，测试可用 `LUMEN_TEST_SNAPSHOT_TTL_MS` 缩短以验证过期）。
- **目标一致性**：`target_for()`（`crates/daemon/src/daemon.rs:882`）校验 `header.target_pid != 0` 且与 `GetWindowThreadProcessId(header.hwnd)`、创建时间一致，防止串窗口。
- **失效回退**：缓存未命中（含 TTL 过期、目标身份变化、窗口销毁/重建、`window_generation` 缺失）时 daemon 丢弃旧缓存并重新 `capture_window_auto()`；若重新抓图失败则回滚事件并恢复原生窗口状态。
- **诊断字段**：daemon `DEVENT`/`ANIM` 输出 `caller_pid target_pid target_hwnd snapshot_sequence cache_hit cache_miss_reason capture_ms`；Hook `HOOKTRACE` 同步输出目标身份与 caller 角色。
- **单元测试**：新增 `crates/daemon/src/daemon.rs` 的 `snapshot_cache_identity_uses_target_pid_and_generation`（`:2078`），使用真实 HWND 验证：
  - 即使 `header.source_pid` 改变，只要目标 PID/创建时间/generation 一致仍返回 `hit`（证明不使用 caller PID）；
  - `hwnd_mismatch` / `target_pid_mismatch` / `process_identity_changed` / `window_generation_unavailable` / `window_generation_mismatch` / `dpi_mismatch` / `rect_mismatch` / `ttl_expired` / `window_gone` 各原因精确返回。

### 3.3 P1-2 验证结果

| 要求场景 | 结果 | 断言/证据（`cross_process.json` 与 `trace.log`） |
|---|---|---|
| 同进程 Minimize → Restore | PASS (`same_process_cycle`) | ANIM minimize `cache_hit=0`；restore `cache_hit=1 cache_miss_reason=none caller_pid==target_pid==app_pid target_hwnd` 匹配，`capture_ms=0` |
| Explorer → Restore | **NOT VERIFIED**（真实任务栏）；外部进程分支 PASS | 外部进程 `caller_pid != target_pid` 已确认；该分支安全降级原生，不进入缓存查询 |
| 外部进程 → Restore | PASS (`external_showasync_restore`, `external_show_restore`) | 辅助进程 PID ≠ 目标 PID；`reason=cross_process_restore_native`，无 restore ANIM，无 Ghost |
| 两个不同窗口交错 Minimize/Restore | PASS (`multi_window_two_pids`) | winA restore：目标 A 身份正确、缓存未命中 `hwnd_mismatch` 并重新抓图（`capture_ms>0`）；winB restore：`no_cache` 重新抓图并播放动画；最终两窗口均 visible/cloak=0 |
| 同 PID 多窗口 | PASS (`multi_window_same_pid`) | 同 PID 两个 HWND 交错最小化；win1 restore miss `hwnd_mismatch` 且重新抓图；win2 restore 因单条缓存被 miss 清空而 `no_cache` 重新抓图；两个目标 `target_pid` 均为同一 PID、`target_hwnd` 各自正确；最终两窗口均可见 |
| 窗口销毁后 HWND 重用 | 部分验证：`same_pid_hwnd_reuse` PASS（同 PID 销毁重建，HWND 值变化 → `hwnd_mismatch`）；**本机 Windows HWND 分配器单调递增，无法强制数值重用为 NOT VERIFIED**；同 HWND 值 + generation 0 的路径已由 Rust 单元测试覆盖（`window_generation_unavailable`） | 见 `same_pid_hwnd_reuse` 数据 `hwnd_reused=false`；单元测试 `snapshot_cache_identity_uses_target_pid_and_generation` 通过 |
| PID/HWND 身份变化 | PASS（单元测试 + 多进程/多窗口集成） | 单元测试覆盖 `target_pid_mismatch`、`process_identity_changed`、`hwnd_mismatch`、`window_gone`；集成覆盖不同 PID/不同 HWND |
| 缓存 TTL 过期 | PASS (`ttl_expired`) | daemon `LUMEN_TEST_SNAPSHOT_TTL_MS=120`；restore ANIM `cache_hit=0 cache_miss_reason=ttl_expired capture_ms>0`，重新抓图后动画正常、最终 visible/cloak=0 |
| daemon 重启 | PASS (`daemon_restart`) | daemon 连续停止/重启 3 次，Hook 通过 `init_thread` 重连；每次重启后 Minimize/Restore 动画恢复（ANIM restore 各≥1）；app 句柄数 151 → 151（无 DAEMON_PROC 句柄泄漏）；无 Ghost 残留 |
| 快照失效 | PASS (`pre_minimized_no_cache` + `ttl_expired` + 既有 stability faults) | daemon 启动前已最小化：restore `cache_hit=0 cache_miss_reason=no_cache capture_ms>0`，重新抓图后窗口正常恢复；`LUMEN_TEST_FAULT=snapshot_fail` 等既有故障场景在 stability faults 中复测 |

补充：`multi_window_same_pid` / `multi_window_two_pids` 的 restore 目标身份断言均确认 `caller_pid == target_pid == 对应 app PID`，且 `target_hwnd` 对应被恢复窗口；跨进程场景（外部辅助进程）均记录 `caller_pid != target_pid`，没有用同进程测试冒充跨进程。

### 3.4 P1-2 未解决/限制与结论建议

- 真实 Explorer 任务栏恢复无法自动点击 → **NOT VERIFIED**。
- 由于 P1-1 选择跨进程 Restore 原生降级，**跨进程 Restore 端到端不会实际消费快照缓存**；缓存身份修复的价值在于同进程及未来 owner-process IPC 动画路径，且单元测试已证明 caller PID 不参与命中判断。不能把这一点表述为“跨进程缓存命中已端到端实测”；因此 **建议判定：CONDITIONAL PASS**（修复真实且同进程/多窗口/失效场景通过；跨进程缓存命中端到端未启用，真实 Explorer 未验证）。

## 4. 构建与测试记录（P1-1/P1-2 范围）

- `cargo fmt --all -- --check`：通过。
- `cargo clippy --workspace --all-targets -- -D warnings`：通过（无警告）。
- `cargo test --workspace`：通过（57 passed / 2 ignored 基准；daemon 22 passed / 2 ignored，capture 6、geometry 7、uia-helper 10、uia-helper 集成 8、uia-helper-protocol 4 等；日志 `build_checks.txt`）。
- `cargo build --release --workspace`：通过。
- Release 二进制哈希（完整清单见 `manifest.json`）：
  - `lumendockd.exe` `0bf9a04facd901070c177f47676a77996e5112daeb1ade96fa345ebe826a0290`（572416 bytes，16:42:29 构建）
  - `lumen_hook.dll` `e04421a5eb4c9c828a27d3870ff9e9dba4c3da930b7229ffbe797c3084696e80`（237056 bytes，17:04:17 构建）
  - `lumen-uia-helper.exe` `6ff2b815f8a8a2e9ad0bb1f7e4d3085e210351eaca30d5c19f6ed1b49d19e3ba`（236544 bytes，16:03:13）
  - `lumen-test-app.exe` `b1b4664cd09cabf2d6f8631e586e78dd4a9085229f0761999dc6c6fc8ed456b9`（150016 bytes，16:16:55）
  - `lumen-launch.exe` `5c9bb32fbc1da6d6c0d79d4f698f68bcf84d939b55876ed9e2264bdf5772237b`（233472 bytes，02:11:37）
- 源码与二进制构建时间顺序：`crates/hook/src/lib.rs` 最后修改 17:03:49 → `lumen_hook.dll` 构建 17:04:17；`crates/daemon/src/daemon.rs` 最后修改 16:42:08 → `lumendockd.exe` 构建 16:42:29；`render.rs` 16:09:28、`protocol` 15:55:30、`capture` 15:55:44、`test-app` 16:16:50 均早于对应二进制构建时间。Release 构建之后只改测试脚本与文档，未再修改 Rust 源码（17:09 的 `build_checks.txt` 在最终源码上复跑 fmt/clippy/test/release build，全部 exit 0）。

## 5. NOT VERIFIED 与人工验证步骤

1. **真实 Explorer 任务栏恢复/最小化**
   - 启动 `lumen-launch.exe`（默认 `daemon --inject-explorer --auto-inject`）。
   - 打开普通窗口（记事本或测试 App），点击最小化按钮，确认应用 UI 无长时间冻结；
   - 点击任务栏对应按钮恢复该窗口，确认窗口最终可见一次、没有卡在隐藏/cloak、没有 Ghost 与真实窗口叠加；
   - 快速重复点击，以及杀死/重启 daemon 后再试，确认无永久隐藏与 Ghost 残留；
   - 可选：在用户环境变量设置 `LUMEN_TRACE_FILE` 并重启 `explorer.exe` 后重新注入，检查 `HOOKTRACE caller_role=explorer decision=native reason=cross_process_restore_native`。
2. **数值 HWND 重用**
   - 本机同 PID 销毁重建后 HWND 值未重用（Windows 分配器行为）；需在真实 VM 上尝试用 `WM_APP_RECREATE` 或系统场景获取同值 HWND，验证 `window_generation_unavailable`/`window_generation_mismatch` 与重新抓图回退。逻辑已由单元测试覆盖。

## 6. 完整修改文件（本轮 P1 全部）

- `crates/protocol/src/lib.rs`
- `crates/capture/src/lib.rs`
- `crates/hook/src/lib.rs`
- `crates/daemon/src/daemon.rs`
- `crates/daemon/src/render.rs`
- `crates/daemon/icon.rc`、`crates/daemon/build.rs`、`assets/logo/genie-tray.ico`（P1-4 托盘句柄）
- `crates/test-app/src/main.rs`（仅测试辅助能力）
- `scripts/anim_cross_process_test.py`、`scripts/xproc_caller.py`、`scripts/handle_attribution.py`、`scripts/resource_formal_test.py`（新增测试）
- `docs/P1_*.md`（本组报告）
