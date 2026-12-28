# Lumen Dock — P1 独立复审缺陷集中修复报告（F-01 至 F-12）

- 日期：2026-12-27（证据生成延续至 2026-12-28 凌晨）
- 仓库：`G:\Github-Warehouse\Lumen Dock`
- 分支 / HEAD：`main @ ce7389280d058c34311cac5ed3e2f88bb469937a`（**未 commit、未 push**；保留全部既有未提交改动）
- 依据：`docs/P1_INDEPENDENT_FINAL_REVIEW.md`（未修改该历史审查报告）与任务要求
- 证据根目录：`target/p1_final_remediation_evidence/`
- 配套报告：
  - `docs/P1_FINAL_HOOK_LATENCY_REPORT.md`
  - `docs/P1_FINAL_VISUAL_PRESENTATION_REPORT.md`
  - `docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md`
- 最终 Release 二进制（完整哈希见 `target/p1_final_remediation_evidence/build_checks.txt` 与 `manifest.json`）：
  - `lumendockd.exe` 587,776 B，SHA256 `c966f87be50b84e8650ff8bd196a3945fd6424de5083257a65523732d935fc4c`
  - `lumen_hook.dll` 257,024 B，SHA256 `33d913dc585c3088fb9b52e5532c1799170737ecd7efcc5d0c8a0942a7c89c50`
  - `lumen-uia-helper.exe` 236,544 B，SHA256 `be9dcdf12d0044f152ed3c117234da4bcbcf52e068528c23b2cc1f7db50c0b25`
  - `lumen-test-app.exe` 150,016 B，SHA256 `b1b4664cd09cabf2d6f8631e586e78dd4a9085229f0761999dc6c6fc8ed456b9`
  - `lumen-launch.exe` 233,472 B，SHA256 `5c9bb32fbc1da6d6c0d79d4f698f68bcf84d939b55876ed9e2264bdf5772237b`
- 构建检查：`cargo fmt --all -- --check`、`cargo clippy --workspace --all-targets -- -D warnings`、`cargo test --workspace`（57 passed / 2 ignored）、`cargo build --release --workspace` 均 exit 0；构建后未再修改任何 Rust 源码。之后仅修改/新增 Python 测量与测试夹具脚本及报告。

> 工作区保护：本轮未执行 `git reset/checkout/restore/clean/stash`，未删除历史报告或历史证据，未修改 `docs/P0_PERFORMANCE_BUDGET.md`，未排除 ETW 句柄，未删除托盘、自动注入或其他现有功能。所有失败/被宿主抖动干扰的测试尝试均移入 `target/p1_final_remediation_evidence/_dev/` 保留（不冒充最终证据）。`_dev/` 在 manifest 中按 scratch 目录跳过，与历史审查规则一致。

---

## 1. F-01 至 F-12 逐项结论

| ID | 项目 | 状态 | 关键证据 |
|---|---|---|---|
| F-01 | 跨进程 Restore 取消在途 Minimize Ghost 动画 | **PASS（自动化 helper）/ 真实 Explorer 路径 NOT VERIFIED** | `remediation_regression/` 12/12、`cross_process/` 18/18、`visual/rapid_restore/` 210 ops、`visual/multi_window/` 20 场景 |
| F-02 | Uncloak 失败状态机与诊断 | **PASS（可恢复失败）/ 持久失败按限制如实报告** | `uncloak_fail_once_retry`、`uncloak_always_fail_diagnostic`、`dwm_cloak_fail`、`crash/` 2/2 |
| F-03 | Hook 延迟按 `T_HOOK_RETURN - T0` 计量 | **PASS** | `latency_final_20cycles/latency_analysis.json`（40/40 样本，字段与原始 QPC 重算最大差 0.005 ms） |
| F-04 | 有界安全路径（定时器/捕获预算/OS API 区分） | **CONDITIONAL PASS** | `remediation_regression/` 的 timer/pre/post budget 故障注入、`notes/printwindow_worker_block_probe.txt`、OS 抖动对照保留 |
| F-05 | 首帧 `DwmFlush` 确认先于放行真实窗口 | **PASS** | 20/20 Minimize `signal_after_dwmflush=true && signal_before_orig_api=true`；视觉探针见视觉报告 |
| F-06 | 正式资源测试符合 P0 口径 | **PASS（测试过程）/ P1-4 句柄预算 FAIL** | `resource_formal_10min_clean/`（completed_ok=true；handles idle 145 / peak 165 / post-final 152，`budget.met=false`）、`docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md` |
| F-07 | manifest/源码覆盖/句柄分类漂移/微探针归档 | **PASS** | `manifest.json`、`scripts/handle_attribution.py`、`resource_formal_10min_clean/daemon_handle_types_final.json`、`notes/printwindow_worker_block_probe.{py,txt}` |
| F-08 | 跨进程 native Restore 后缓存失效 | **PASS** | `remediation_regression/cache_invalidated_after_external_restore`（`cache_miss_reason=cache_invalidated`） |
| F-09 | daemon 重启与 cleanup 目标进程句柄 | **PASS** | `begin_animation` 复制 `daemon_proc` 随 `DoneHandles` 传递；`external_restore_during_daemon_restart` 通过 |
| F-10 | daemon 消失关闭 `DAEMON_PROC`，去除 300ms 轮询 | **PASS** | `init_thread` 事件驱动；`daemon_exit_closes_hook_proc_handle`（app 句柄 123→123，Process handle 1→None） |
| F-11 | 动画决策日志准确区分真实结果 | **PASS** | `HOOKTRACE` 的 `decision/reason/presented/state`；`stability_faults/` 5/5 故障断言 |
| F-12 | 故障测试真实触发与历史报告措辞勘误 | **PASS** | `stability_faults/` 注入日志命中；跨进程 UIA 场景移出光标强制 UIA 路径并断言 `UIA_HELPER_FAIL`；历史报告不改，勘误见本报告第 3 节 |

**原始 P0 句柄预算（`≤120`）结论：FAIL —— 未满足。** 详见 `docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md` 与 `resource_formal_10min_clean/resource_formal.json`。不擅自改预算、不排除 ETW，仅提交待人工批准建议。

---

## 2. 代码修改与修复前后行为

### F-01 跨进程 Restore 取消协调（最高优先级）

修改文件：

- `crates/protocol/src/lib.rs`
  - `PROTOCOL_VERSION` 3→4（`:4`），防止新旧协议共享内存字段错配。
  - 新增 `CANCEL_GHOST_MSG_NAME = "LumenDockCancelActiveGhost"`（`:11`）：仅取消活跃动画，不写入 pending-cancel / cache-invalidation（用于 gate 自取消回滚）。
  - 新增 `ACTIVE_ANIM_PROP = "LumenDock.ActiveAnimation"`（`:13`）：HWND 属性记录 `(generation, seq)`，供无本地 active_map 的跨进程调用方读取动画身份。
  - 新增 `capture_ready_event_name(pid, seq)`（两阶段 prepare 与 capture 同步）。
- `crates/daemon/src/daemon.rs`
  - `cancel_active_render`（`:257`）：仅匹配 `hwnd + target_pid + generation + target_create_time`；置 `cancel_requested`、`SetEvent(cancel)`；若 Ghost 已存在则用验证式 `win::set_cloak` 立即 DWM cloak，返回 `(had_active, had_ghost, cloaked, ghost_raw, active_seq)`。
  - `handle_cancel_request`（`:301`）：外部取消 = 取消活跃渲染 + 按 `(hwnd,target_pid,gen,seq)` 记录 pending cancel + 缓存失效；若 UI 线程尚未接管 active，则从 HWND `ACTIVE_ANIM_PROP` 读取 seq。
  - `daemon_wndproc` 同时处理 `CANCEL_MSG_NAME` 与 `CANCEL_GHOST_MSG_NAME`（更新日志 `CANCEL_REQ`/`CANCEL_ACTIVE`，带 `ghost=... ghost_cloaked=... ack=...`）；只有 `!had_active || !had_ghost || cloaked` 才回 ack，避免在 Ghost 仍可见时提前确认。
  - `consume_pending_cancel`（`:187`）/ `record_pending_cancel` 以 generation + seq 精确匹配：外部 Restore 取消不会误压制之后新的 Restore 动画。
  - `record_cache_invalidation`（`:212`）为跨进程 native Restore 建立缓存失效记录（F-08）。
- `crates/daemon/src/win.rs`
  - `set_cloak`（`:272`）检查 `DwmSetWindowAttribute` HRESULT 并回读 `DWMWA_CLOAKED` 验证（最多 3 次），不再只信写入返回值。
- `crates/daemon/src/render.rs`
  - `render_genie`（`:994`）：取消/失败/超时清理路径统一在 `DestroyWindow` **之后**才 `clear_active_ghost(seq, ghost)`（`:962`, `1541-1564` 等），使并发 cancel 不会在旧 Ghost 仍存在时错误 ack。
  - `finish_without_ghost`（`:962`）在取消/预创建失败时将 restore uncloak 握手与 done 事件正确收尾。
- `crates/hook/src/lib.rs`
  - `cancel_target_animation`（`:748`）：跨进程 Restore 前按 `(target_pid, seq, hwnd, generation)` 构造 cancel/ack/done 事件名：
    1. 直接打开并置位目标窗口 animation 的 cancel 事件（不依赖原 Minimize Hook 调用线程存活）；
    2. 向 daemon UI 线程 Post `CANCEL_MSG_NAME`；
    3. 高精度定时器有界等待（4 ms + 2 ms 容差，用于 Explorer ≤5 ms 目标）ack / done，记录 `cancel_requested/sent/ack/direct/confirm/wait_ms/ghost_before/ghost_after`；
    4. 若直接通道已生效且等待后可见 Ghost 数为 0，记录 `direct_ghost_gone`；否则如实记录 `unconfirmed`，不伪造确认。
  - `do_restore_before_original`（`:2320`）与交叉进程 Minimize 路径均在原生 API 前调用取消协调；`post_daemon_cancel_msg`（`:666`）供 gate 失败时主动 cloak Ghost。
- 修复前行为：外部 `ShowWindowAsync(SW_RESTORE)` 直接 native restore，不通知目标 App 的 Minimize Ghost，约 300 ms 出现真实窗口 + Ghost 重复显示。
- 修复后行为：先按窗口身份取消动画并 cloak/销毁 Ghost，再 native restore；外部 helper 与内部测试 Monitor 对未 cloak Ghost 采样 `double_visible_samples=0`、`handoff_same_rect_samples=0`、`ghost_count=0`。

### F-02 Uncloak 失败处理与有限重试

- `crates/hook/src/lib.rs`
  - `set_cloak_checked_stats`（`:945`）/ `set_cloak_checked`（`:995`）：每次写 DWM cloak 都检查 HRESULT + `DWMWA_CLOAKED` 回读，最多 3 次；`CloakAttempt { ok, hr, attempts }`。
  - `uncloak_verified`（`:1005`）：额外 rounds（cleanup 3 轮 × 每轮 3 次，上限 18 次总尝试），不无限重试。
  - `cleanup_impl`（`:1455`）：Restore 卸载时只有 `uncloak_verified` 成功才 `SetEvent(uncloaked_event)`；失败则 `uncloak_succeeded=0`、`fallback_reason="uncloak_failed"`，发 `uncloak_failed_event` 并写 stderr，不伪造成功。
  - `cleanup_impl` 末尾（`:1523-1531`）：若 `we_cloaked` 且 daemon 已退出或未确认 uncloak，执行最后一次有界 `uncloak_verified(hwnd, 3)` 恢复；`log_cloak_fallback`（`:1573`）累计 retries 并在后续成功时清除 fallback_reason。
  - `do_restore_before_original` cloak 失败回滚（`:2396-2417`）使用 `uncloak_verified`，不再忽略 raw `DwmSetWindowAttribute(0)` 结果。
  - `HOOKTRACE`（`:1605`）显式输出 `cloak_requested/succeeded/retries`、`uncloak_requested/succeeded/retries`、`retry_count`、`fallback_reason`；另新增测试故障 `cloak_fail` / `uncloak_fail` / `uncloak_fail_once`。
- 修复前：uncloak 写入失败被忽略且仍通知 daemon 成功，可能留下永久 cloaked 窗口。
- 修复后：一次性失败可自动重试恢复（`uncloak_fail_once_retry` retry_count=1 成功）；持续被系统拒绝时不再虚报成功，按限制显式报告 `uncloak_succeeded=0`、`fallback_reason=uncloak_failed`（`uncloak_always_fail_diagnostic`），无无限等待。

### F-03 完整 Hook 阻塞时间计量

- `HookEntry::capture` / 入口（`:61-72`, `2508` 起）定义 `T0`；`begin_animation` 返回 `api_enter/ora_return` 打点；`dispatch_show_call` 在所有同步后置工作（事件/Section 创建、IPC、`finish_restore_event`、`start_cleanup`）完成后记录 `T_HOOK_RETURN` 并经 `Arc<AtomicI64>` 传给 cleanup 线程写 trace。
- `trace_hook_cleanup`（`:1605`）与 fallback trace（`:1709`）计算：
  - `total_hold_ms = T_HOOK_RETURN - T0`
  - `pre_api_ms = T_API_ENTER - T0`
  - `orig_ms = T_API_RETURN - T_API_ENTER`
  - `post_api_ms = T_HOOK_RETURN - T_API_RETURN`
  - `hook_added_ms = total_hold_ms - orig_ms`
  - 另保留 `pw_ms`、`capture_ms`、`capture_total_ms`、`post_ms`、`gate_wait_ms`、`setup_t1_t0`。
- 修复前：`T9` 停在原始 API 返回，漏计后续同步事件创建/清理；本轮所有延迟报告改用 `T_HOOK_RETURN - T0`，正式分布见 `docs/P1_FINAL_HOOK_LATENCY_REPORT.md`。

### F-04 有界安全路径

- `crates/hook/src/lib.rs`
  - 常量（`:109-117`）：`GATE_DEADLINE_MS=34.0`（相对 Hook T0）、`CAPTURE_PRE_BUDGET_MS=6.0`、`CAPTURE_BUDGET_MS=18.0`、`CANCEL_CONFIRM_WAIT_MS=4`。
  - `wait_first_frame_or_busy`（`:523`）：必须创建并成功设置高精度可等待定时器；若定时器不可用或设置失败，返回 `GateWaitResult::TimerUnavailable` 并立即回退原生（不退回普通 timeout、不 Sleep 轮询）。故障注入 `LUMEN_TEST_FAULT=gate_timer_fail` 使 `gate_timer_unavailable_fallback` 实测通过。
  - `begin_animation`（`:1879`）：
    - 先发 Hook prepare 事件让 daemon 并行创建 Ghost/GDI/画布；`capture_ready` 事件在 PrintWindow 预算检查通过后才置位，daemon 在像素就绪前不提交任何帧。
    - 入口 setup 超过 `CAPTURE_PRE_BUDGET_MS=6ms` 时跳过 PrintWindow，返回 `capture_budget_before_printwindow`；
    - PrintWindow 后若从入口计时超过 `CAPTURE_BUDGET_MS=18ms`，立即取消（`SetEvent(cancel/done)`、清理事件/Section）并原生回退，返回 `capture_over_budget`。
  - 不能把 PrintWindow 移到 worker 线程：`notes/printwindow_worker_block_probe.txt` 实测目标 UI 线程阻塞在 Hook 回调内时，另一线程 `PrintWindow(PW_RENDERFULLCONTENT)` 1.0 s 不返回（跨线程 SendMessage 等目标 UI 线程），会死锁；因此采用同步 PrintWindow + 前后预算 + 超预算取消 + 独立计量 `pw_ms`。
  - Windows 原始 `ShowWindow` 本身耗时无法从同步回调内抢占，单列 `orig_ms`，不伪装成 Hook 开销；P0 50 ms 硬上限不修改，OS 抖动证据保存于 `external_latency/`、`external_latency_attempt1_os_spike/`。
- `crates/daemon/src/render.rs`
  - `wait_for_capture_ready`（`:266`）：高精度 timer + 有界等待（40 ms）；取消/超时清理已创建 Ghost/GDI，绝不留下空白 Ghost。
  - 首帧前不读未写完毕的共享内存；`finish_without_ghost` 统一收尾。

### F-05 首帧 `DwmFlush` 呈现确认

- `crates/daemon/src/render.rs`：
  1. Ghost 创建（`:1047`）并注册 active（`:1070`）；
  2. `wait_for_capture_ready` 后首帧渲染/`UpdateLayeredWindow`；
  3. `ShowWindow(ghost, SW_SHOWNOACTIVATE)`（`:1351` 前）；
  4. `DwmFlush()`（`:1360`）检查 `flush_hr == 0` 且未取消；
  5. **仅此时**才 `SetEvent(first_frame_event)`（`:1379-1385`）并推进 `metrics.first_frame_presented=true`（`:1391-1393`）；
  6. 取消或 `DwmFlush` 失败直接 `break 'anim` 不发首帧信号，经 `finish_without_ghost`/cleanup 销毁 Ghost、恢复 transitions、发 done。
- `crates/hook/src/lib.rs` `do_minimize_before_original`（`:2181`）仅当 gate 收到 first_frame 才放行原始 ShowWindow；超时/失败则置 cancel + 通知 daemon cloak，并走原生回退。
- 结果：`latency_final_20cycles/latency_analysis.json` 中 20/20 Minimize `signal_after_dwmflush=true` 且 `signal_before_orig_api=true`；视觉探针结果与旧版对比见 `docs/P1_FINAL_VISUAL_PRESENTATION_REPORT.md`。

### F-06 / P1-4 资源测试重做

- `scripts/resource_formal_test.py` 重写：
  - 通过真实 `lumen-launch.exe` 无参数默认启动（`daemon --inject-explorer --auto-inject`）；
  - 用 `LUMEN_DIAG_FILE` 直接验证 `DAEMON_READY`、`TRAY_ICON_OK`、`INJECTED_EXPLORER ok=1`、`AUTO_INJECT_READY ok=1`、`AUTO_INJECTED pid=<app>`；
  - 完整等待 10 分钟（`--idle-wait-s 600`），随后 60 次×1s 采样（Private Working Set / Working Set / Private Bytes / CPU [PDH + GetProcessTimes 单核%] / GPU Engine / IO / Threads / Handles / GDI / USER），动画阶段后等待 10s 再采样 60×1s；
  - `completed_ok` 严格校验所有启动诊断、样本数、6/6 Minimize+Restore `HOOKTRACE animate/presented`、6/6+6/6 RTRACE、12/12 DTAIL ok、状态正确；
  - `budget.met` 保持原始 P0 `handles ≤120`（ETW 不排除），ETW/non-ETW 仅作参考；同时检查 PWS/PB/CPU/GPU/线程/磁盘等门槛；
  - **本次正式结果**：`completed_ok=true`、`errors=[]`；idle 60/60 + post 60/60；minimize 6/6 + restore 6/6 animate、RTRACE 6+6、DTAIL 12/12；idle PWS 0.5781 MB、Private Bytes 1.6211 MB、CPU/GPU/IO 0、threads 5 均达标；**句柄 idle 145 / post-final 152 / 动画峰值 165，原始 P0 ≤120 未满足（`budget.met=false`）**；完整结论见 `docs/P1_FINAL_RESOURCE_BUDGET_REPORT.md`。

### F-07 manifest / 归属 / 漂移解释

- `scripts/handle_attribution.py`：`classify_process` 在枚举头文件前/后各取一次 `GetProcessHandleCount`，输出 `handle_count`、`handle_count_after_enum`、`classify_elapsed_ms`、`enumerated`、`types`。资源脚本记录 `handles_before`/`handles_after`/`enumerated`/`types_sum` 及漂移解释，避免把不同时刻 OS 快照误当同一时刻。
- `scripts/make_remediation_manifest.py`：覆盖全部 `crates/`、`scripts/`、`docs/`、`assets/`、根 Cargo 配置、`installer/`（排除 build output）与 5 个 Release 二进制；`env_info` 为 UTF-8 JSON；`git_status` 保留原文本（含前导空格）。
- 历史微探针数据仍在 `target/p1_cross_process_final_evidence/handle_attribution/` 保留；本轮新增的 `notes/printwindow_worker_block_probe.{py,txt}` 归档入证据目录并在本报告引用。

### F-08 跨进程 native Restore 后缓存失效

- `daemon::handle_cancel_request` 在跨进程 restore/minimize 取消请求时调用 `record_cache_invalidation(hwnd, target_pid, generation)`（`:212`, `:318`），带 TTL。
- `daemon` 在 restore 事件路径先 `cache.take()`，若缓存存在但 `cache_invalidated()` 命中，记录 `cache_miss_reason=cache_invalidated` 并重新抓图。
- 自动化场景 `cache_invalidated_after_external_restore`：app Hook 最小化建立缓存 → 外部 helper native restore（不经过 daemon restore 事件）→ helper `ShowWindow(SW_FORCEMINIMIZE=11)`（未 Hook 的最小化，generation 保持不变）→ app Hook restore：实测 `cache_hit=0`、`cache_miss_reason=cache_invalidated`、`capture_ms>0`，**PASS**。

### F-09 daemon 重启与 uncloak 握手

- `begin_animation`（`:1890`）在发事件前通过 `duplicate_daemon_proc()` 复制目标 daemon 进程句柄并放入 `DoneHandles`；`start_cleanup` 随 `CleanupData` 传递该句柄，不再在原始 API 返回后才读取当前 `DAEMON_PROC`。
- `cleanup_impl` 等待 uncloak/done 时同时监视 `data.daemon_proc`（事件目标 daemon）+ 有界超时（`uncloak`/`done` 最长 5s，mapped 2s），新 daemon 接管不会把旧动画握手长期挂起。
- 场景 `external_restore_during_daemon_restart`：minimize 动画进行中停掉 daemon，外部 helper restore，随后重启 daemon；窗口及时 native restore/cloak=0、无 Ghost 残留、有界完成，**PASS**。

### F-10 `DAEMON_PROC` 生命周期与事件驱动 init

- `init_thread`（`:2943`）不再每 300 ms `FindWindowW` 轮询：
  - daemon 存在时绑定后 `WaitForSingleObject(DAEMON_PROC, INFINITE)` 阻塞；
  - daemon 消失后 `unbind_daemon()` 在锁内清空并 `CloseHandle` 旧 handle；未绑定时等待 daemon 就绪命名事件 `LumenDockDaemonReady*`（事件创建/置位、重新检查窗口；
  - 重绑定/退出均关闭被替换的旧 Process HANDLE。
- 场景 `daemon_exit_closes_hook_proc_handle`：daemon 退出后 app 总句柄 before `[123,123,123]` / after `[123,123,123]`，Process 类型句柄 `1→None`，`restore_native_after_daemon_exit` 可见/cloak=0，**PASS**。
- 残余：`open_snapshot` 仍只检查 header 与 `MAX_SNAPSHOT_PIXELS`/stride/像素计数，未用 `VirtualQuery` 校验实际映射视图总长度（旧 P3-3）；本轮未改共享内存 ABI，列为剩余风险。

### F-11 动画决策日志真实性

- `trace_hook_cleanup`（`:1647-1657`）根据真实 `presented`/`decision`/`gate_cancelled` 生成：
  - `animate_presented`（仅首帧成功呈现）
  - `failed`（含 `reason=first_frame_failed`、ghost 创建失败、UIA/目标定位失败、cleanup 失败等）
  - `cancelled`（gate 取消）
  - `native_fallback`
- `HOOKTRACE` 同时输出 `animate_requested/animate_started/animate_presented/presented/state/reason/retry_count/fallback_reason`。daemon render 失败时不伪造 `first_frame_event`（`release_hook_events_on_failure` 只发 uncloak/done，不发 first_frame；`render_genie` 只在真实呈现后发 first_frame）。
- 验证：`stability_faults/faults/` 五个故障（`min_snapshot_fail`、`restore_snapshot_fail`、`ghost_create_fail`、`uia_timeout`、`helper_exit`）全部 **PASS**；失败路径从未记录 `decision=animate`/`presented=1`，且 `min_snapshot_fail` 为 `native/capture_failed`，`restore_snapshot_fail` 为 `failed/first_frame_failed` 且 `uncloak_succeeded=1`。

### F-12 故障测试真实触发与措辞

- `scripts/anim_cross_process_test.py`：UIA timeout/helper_exit 场景将光标移出任务栏（960,300）强制 `target_for` 走 UIA Helper；断言 daemon 日志出现真实 `UIA_HELPER_FAIL reason=timeout` / `reason=exit_nonzero`，并断言 Hook 非动画（`decision in failed/native`, `presented=0`, `state in failed/native_fallback`），不再允许 cursor fast path 空转。
- `scripts/anim_stability_test.py`：5 个故障均检查 daemon 注入日志命中（`snapshot_fail`、`ghost_create_fail`、`UIA_HELPER_FAIL`）与 Hook 非动画结果；宿主抖动导致更早的 `capture_over_budget` 安全回退时接受该真实非动画结果，但仍禁止 `animate/presented=1`。
- 历史报告（`P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md`、`P1_HANDLE_BUDGET_REMEDIATION_REPORT.md` 等）按工作区保护要求未覆盖；在此勘误：
  1. 旧报告中的 handoff/重叠调试样本仅来自 scratch 调试，不应作为最终证据；最终重叠指标以本轮 `remediation_regression`/`cross_process` 的 Monitor 字段为准；
  2. P1-4 早期 7 个瞬态 UIA helper 均已退出、无残留，并非都“接近退出”；本轮资源正式证据重新采集并单独记录 helper；
  3. `daemon_restart` 断言真实覆盖为 Min/Rest 状态与 Restore ANIM 数量（`len(restore_anims)>=1`/cycle_ok），不宣称旧断言覆盖全部最小化动画；本轮新增 `daemon_exit_closes_hook_proc_handle` 等补充；
  4. `crates/daemon/src/daemon.rs` 托盘资源注释已更正为 resource ID 2（`assets/logo/genie-tray.ico`）。

---

## 3. 重点回归与证据汇总

| 套件 | 结果 | 证据目录 |
|---|---|---|
| `scripts/remediation_regression_test.py`（12 场景） | **12/12 PASS** | `target/p1_final_remediation_evidence/remediation_regression/` |
| `scripts/anim_cross_process_test.py`（18 场景） | **18/18 PASS**（最终清洁运行；失败/抖动尝试保留于 `_dev/`） | `target/p1_final_remediation_evidence/cross_process/` |
| `scripts/anim_stability_test.py --mode faults`（5 故障） | **5/5 PASS** | `target/p1_final_remediation_evidence/stability_faults/` |
| `scripts/crash_test.py --mode minimize/restore` | **2/2 PASS**（恢复 0.127 s / 0.181 s） | `target/p1_final_remediation_evidence/crash/` |
| `scripts/anim_stability_test.py --mode rapid` | **PASS**（210 ops，ghosts 0） | `target/p1_final_remediation_evidence/visual/rapid_restore/` |
| `scripts/anim_stability_test.py --mode multi` | **PASS**（20 场景，ghosts 0） | `target/p1_final_remediation_evidence/visual/multi_window/` |
| `scripts/anim_timeline_test.py --cycles 20` | **20/20 Min + 20/20 Rest animate**，states_ok | `target/p1_final_remediation_evidence/latency_final_20cycles/` |
| `scripts/external_path_latency.py --cycles 10 --sync-show` | 10/10 Ext Min + 10/10 Ext Rest | `target/p1_final_remediation_evidence/external_latency/` |
| 视觉探针 | blank/screen/keyframes/cadence 见视觉报告 | `target/p1_final_remediation_evidence/visual/` |
| 正式资源测试（10 min + 60s×1s） | 见资源报告；P1-4 句柄预算 **FAIL** | `target/p1_final_remediation_evidence/resource_formal_10min_clean/` |

### 关键原始数据速览

- **F-01 取消阶段**（`remediation_regression/external_restore_cancels_minimize_phases`）：phase 0/60/140/260/330 ms 全部 `decision=native reason=cross_process_restore_native`、`cancel_confirm=daemon_ack`、`cancel_sent=1`、`cancel_direct=1`，Monitor `double_visible_samples=0`、`visible_mismatch_samples=0`、最终 `ghost_count=0`。
- **取消消息丢失**（`external_restore_cancel_message_lost`）：`cancel_sent=0`、`cancel_direct=1`、`cancel_confirm=direct_ghost_gone`、`cancel_ghost_before=1`、`cancel_ghost_after=0`、`total_hold_ms=6.87`（该场景为测试故障注入，不用于 Explorer 5ms 性能声明）；最终窗口 restored、无残留、daemon 存活。
- **两窗口身份隔离**（`two_windows_cancel_identity`）：仅目标 h1 被取消，h2 动画完成；**PASS**。
- **daemon 重启期间外部 Restore**（`external_restore_during_daemon_restart`）：及时恢复、无 Ghost、有界；**PASS**。
- **反向取消**（`external_minimize_cancels_restore_ghost`）：外部 minimize 取消 Restore Ghost，**PASS**。
- **Uncloak**（`uncloak_fail_once_retry`）：`uncloak_succeeded=1`, `uncloak_retries=1`, `retry_count=1`, `fallback_reason=none`；`uncloak_always_fail_diagnostic`：`uncloak_succeeded=0`, `uncloak_retries=18`（有限上限）, `fallback_reason=uncloak_failed`, daemon 日志打印 `uncloak ack failed/timeout`；**PASS（如实诊断）**。
- **预算故障注入**：
  - `gate_timer_unavailable_fallback`：`native_fallback/gate_timer_unavailable`，总 22.64 ms（含 Prepare 捕获 15.29 ms、PW 10.50 ms；此前一次 capture spike 保留在 `data.prior_capture_budget_fallbacks`）。
  - `capture_prebudget_fallback`：`native/capture_budget_before_printwindow`，`pw_ms=0`、`capture_ms=0`，总 11.81 ms。
  - `capture_postbudget_fallback`：`native/capture_over_budget`，`pw_ms=17.90`、`capture_ms=25.42`，总 44.41 ms（≤50）。
- **Hook 完整延迟**（最终 20-cycle）：App Minimize `total_hold_ms` p50 38.247 / p95 44.096 / max 47.535 ms；App Restore p50 17.765 / p95 21.352 / max 22.681 ms；`>50ms=0`；`hook_added_ms` Minimize p95 30.411 / max 31.035 ms、Restore p95 1.823 / max 2.067 ms。详细分布与外部路径见 `docs/P1_FINAL_HOOK_LATENCY_REPORT.md`。
- **首帧确认**：20/20 Minimize `t_first_sig ≥ t_first_dwmflush_end` 且 `t_first_sig < api_enter`；`t_first_sig - T0` p50 26.452 / p95 30.299 / max 30.928 ms；详见 `docs/P1_FINAL_VISUAL_PRESENTATION_REPORT.md`。

---

## 4. NOT VERIFIED 清单

1. **真实 Explorer 任务栏点击 Restore/Minimize**：本宿主无法安全自动化真实任务栏 UIA/点击；helper 仅覆盖 `caller_pid != target_pid` 分支，**不得**冒充真实 Explorer。VM 中需人工复测并观察 HOOKTRACE `caller_role=explorer`。
2. **Ghost 正在创建瞬间 / `DestroyWindow` 瞬间的精确调度窗口**：已通过协议/生命周期顺序（`clear_active_ghost` 在 DestroyWindow 之后、直接 cancel 事件、generation+seq 匹配、phase0/phase330 近端点、cancel_drop 消息丢失）提供保护，但未在构造/destroy 微观瞬间注入同步点做确定性命中；列为待 VM/后续故障注入验证项。
3. **持久性 DWM uncloak 失败后的物理恢复**：`uncloak_always_fail_diagnostic` 验证了不伪造成功、有限重试与显式错误诊断；若 Windows 长期拒绝所有 `DwmSetWindowAttribute(0)`，应用层无法强制取消 cloak，窗口可能保持隐藏。此为操作系统 API 限制，需结合系统恢复/重启；不宣称该极端场景已自动恢复。
4. **数值 HWND 重用端到端**：本机窗口分配器未复用同一 HWND 值（`same_pid_hwnd_reuse` 中 `hwnd_reused=false`），仅验证了销毁后新 HWND 的 `hwnd_mismatch`/重抓图路径；数值重用由 generation/PID/ctime 设计防误命中，仍需 VM/特定压力验证。
5. **真实 Explorer 跨进程缓存命中性能**：跨进程 Restore 按安全策略 native 降级，不启用 daemon 动画缓存；缓存命中仅在同进程 Restore 端到端验证。
6. **其他刷新率（60/120/144Hz）、4K/高 DPI/多显示器、UWP/WinUI/Electron、受保护/管理员窗口、RDP/WARP**：延迟/视觉主证据在 1920×1080@180Hz、96 DPI 时采集；后续回归/资源测试期间宿主机系统缩放变为 125%，测试应用使用其内建 `LUMEN_TEST_APP_DPI_AWARE=1` 保持 980×680 物理测试窗口（并在 125% DPI 下观察到 DPI-unaware 窗口放大至 1225×850 时 capture 预算会频繁回退，见 `_dev`）。60/120/144Hz、4K、多显示器、高 DPI/混合 DPI、UWP/WinUI/Electron、受保护/管理员窗口、RDP/WARP 在本次宿主尚未完整验证；VM 验收需补测。
7. **Windows API 自身不可控延迟下的 50 ms 绝对上界**：`orig_ms`（原始 ShowWindow）与 `PrintWindow` 内部耗时无法从同步 Hook 内抢占；20-cycle 正式样本 0 次超 50ms，宿主抖动对照保留了 `external_latency` 的 54–58 ms 辅助样本与 `external_latency_attempt1_os_spike` 的 343.9 ms OS 级停顿，不能承诺任何负载下绝对 ≤50ms；Hook 自身添加部分与 OS API 分开统计并披露。
8. **旧版本 Hook 与 PROTOCOL_VERSION=4 daemon 的混合版本运行自动化**：协议版本不匹配会安全拒绝（已有代码路径），未单独构建旧版 Hook 做自动化混合版本矩阵；宿主 explorer 仍加载历史旧 Hook（本轮未清宿主进程）。
9. **8h idle / 10,000 次动画 soak、Explorer 20 次重启**：本轮按任务要求聚焦修复验证，未重复长跑 soak；正式资源测试为 10min idle + 60s×1s + 6 轮动画 + post 10s/60s。

---

## 5. 剩余风险与处理建议

1. **P1-4 句柄预算 FAIL**：daemon 空闲/动画峰值句柄仍超过原始 P0 `≤120`（详见资源报告）。建议人工审查 ETW 句柄口径（约 60–80 个 `EtwRegistration`）或调整预算；本轮未改预算/未删功能、未剔除 ETW。
2. **PowerShell 宿主噪声导致捕获预算回退**：宿主偶发 15–20s 期间 `PrintWindow + GDI` 超过 18 ms 时，Hook 按 F-04 安全回退 native，表现为该次最小化无动画；这属于设计内降级，但频繁出现会影响用户体验。VM 干净环境需评估典型捕获耗时；若需提升动画成功率，可在后续单独评审放宽预算与 50ms/33ms 的权衡。
3. **DWM/cloak 与 `DestroyWindow` 极端延迟**：取消时依赖系统 DWM 响应；`cancel_drop` 故障注入下 4 ms 有界等待可能返回 `unconfirmed`（安全回退且最终 Ghost 清零），但极端持续阻塞时需 VM 观察。
4. **真实 Explorer 路径与 VM**：无法在宿主安全确认，需按 NOT VERIFIED 清单在虚拟机验收；验收前建议修复旧 Hook 残留/清理 Explorer 注入环境。
5. **映射总长校验（旧 P3-3）**：`open_snapshot` 未校验视图实际总长；`MapViewOfFile` 后读取依据 header 计数限制，推荐在后续版本用 `VirtualQuery` 校验 `RegionSize >= SNAPSHOT_HEADER_SIZE + stride*height`。

---

## 6. 最终停止条件检查

- 未 commit / 未 push / 未 reset / 未修改 P0 预算 / 未排除 ETW / 未删除历史证据。
- 未宣称 VM 验收通过；真实 Explorer、VM、多刷新率等保持 NOT VERIFIED。
- 未开启下一轮优化；等待独立只读复审。
