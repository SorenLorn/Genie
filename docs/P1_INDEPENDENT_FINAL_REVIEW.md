# Lumen Dock P1 集中修复后的独立最终审查报告

- 审查日期：2026-12-27
- 审查身份：独立只读审查者（未参与本轮 P1 修复实现，未修改任何源码、测试、配置、既有报告、证据或 manifest）
- 仓库：`G:\Github-Warehouse\Lumen Dock`
- 审查对象：`docs/P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md`、`docs/P1_HOOK_LATENCY_BUDGET_REPORT.md`、`docs/P1_HANDLE_BUDGET_REMEDIATION_REPORT.md`、`docs/P1_CROSS_PROCESS_ACCEPTANCE_REPORT.md`、`docs/P2_ANIMATION_INDEPENDENT_REVIEW.md`、`docs/P0_PERFORMANCE_BUDGET.md`、`target/p1_cross_process_final_evidence/`
- 审查方式：只读静态源码审查 + 原始 JSON/trace/log 复算 + 哈希/时间戳审计；未启动构建/测试，未生成/修改仓库内其他文件；**仅新增本报告**。临时分析脚本写在会话 scratch 目录，未写入仓库。
- 最终总览见第 10 节表格。

---

## 1. 基线和工作区状态

| 项目 | 实测 | 结论 |
|---|---|---|
| 分支 / HEAD | `main` / `ce7389280d058c34311cac5ed3e2f88bb469937a` | 与任务声明一致 |
| 工作区 | 15 个 tracked 修改（`Cargo.toml/lock`、`crates/daemon/{Cargo.toml,build.rs,icon.rc,src/capture.rs,src/daemon.rs,src/render.rs}`、`crates/geometry/src/lib.rs`、`crates/hook/{Cargo.toml,src/lib.rs}`、`crates/protocol/src/lib.rs`、`crates/test-app/{Cargo.toml,src/main.rs}`、`crates/uia-helper/src/main.rs`）+ 未跟踪新 crate/脚本/11 份文档；`git diff --stat` 为 15 文件 `+3033/-766`（含上一轮未提交改动） | 与 manifest `git_status` 39 行对应；审查期间未发生工作区变化 |
| 无并发写入者/残留进程 | 审查开始时无 `lumendockd` / `lumen-test-app` / `lumen-uia-helper` 进程 | 通过 |
| 宿主旧 Hook 残留 | `tasklist /m lumen_hook.dll` 仍显示 `explorer.exe`（2 条模块记录）、`BongoCat`、`magpie-windows-amd64.exe`、`clash-verge.exe` 加载了旧 `lumen_hook.dll`；`target/` 下保留 `lumen_hook_prev_2110b335.dll`、`lumen_hook_prev_2110b335_locked.dll`、`lumen_hook_prev_f9faa6b9_locked.dll` | 这是宿主历史污染，未清进程（只读）；与 P1 报告披露一致。新 daemon 用测试后缀隔离，生产默认名不变 |
| 最终 Release 二进制 | `lumendockd.exe` 572416 B `0bf9a04f…` 16:42:29；`lumen_hook.dll` 237056 B `e04421a5…` 17:04:17；`lumen-uia-helper.exe` 236544 B `6ff2b815…` 16:03:13；`lumen-test-app.exe` 150016 B `b1b4664c…` 16:16:55；`lumen-launch.exe` 233472 B `5c9bb32f…` 02:11:37 | 5 个哈希与 `manifest.json`、4 份 P1 报告第 7 节/第 4 节完全一致 |
| 源码时间顺序 | `hook/src/lib.rs` 17:03:49 → `lumen_hook.dll` 17:04:17；`daemon.rs` 16:42:08 → `lumendockd.exe` 16:42:29；`render.rs` 16:09:28、`protocol` 15:55:30、`capture` 15:55:44、`test-app` 16:16:50 均早于对应二进制 | 时间顺序正确；`build_checks.txt` 17:09:05 在最终源码上复跑 fmt/clippy/test/release build（release build 0.06s 增量无重编译，未修改 Rust 源码） |
| 证据新鲜度 | 主证据均晚于最终二进制：`cross_process` 17:06:48–17:08:07；`latency_final_20cycles` 17:08:13–17:08:48；`resource_formal_10min_clean` 17:09:20–17:21:38；`stability_faults` 17:22:16–17:22:42；`crash_*` 17:22:43–17:22:48；`manifest.json` 17:24:01 | 主证据与最终构建对应，无“最终报告引用旧构建测试”的时限问题（历史对照目录如实保留并标明） |
| manifest 哈希审计 | 133 个 evidence 文件：0 缺失、0 哈希不符、0 未登记（`_scratch` 等 `_` 前缀目录按设计跳过）；4 份 P1 报告哈希与当前文件一致；12 个 `source_files` 哈希一致；5 个 binary 哈希一致 | 归档完整性通过；覆盖/口径缺口见第 7 节 |

---

## 2. P1-1 独立结论：跨进程 Restore 安全性

**结论：CONDITIONAL PASS（安全主路径修复有效，但发现 1 项跨进程快速恢复竞态和 1 项 uncloak 失败兜底缺口，且真实 Explorer 未验证；因此不得给完整 PASS，正式放行前需处理/豁免 F-01、F-02）。**

逐项回答任务问题：

| 问题 | 独立结论 | 依据 |
|---|---|---|
| 1. DWM cloak 失败时是否绝对不会继续显示 Ghost？ | **单次操作路径：是**（同进程 set-true 失败立即返回 native，不创建事件/不显示 Ghost；跨进程在 cloak 前即回退）。**异常清理路径：有缺口**（见 F-02） | `crates/hook/src/lib.rs:619-638` `set_cloak_checked` 写后回读 `DWMWA_CLOAKED & 1`，最多 3 次；`do_restore_before_original` `:1635-1654` 失败时清 cloak/transitions、`remove_in_flight`、返回 `Fallback`，调用方 `:1775-1782` 直接调用原始 API；`dwm_cloak_fail` 场景 `HOOKTRACE decision=native reason=cloak_set_failed`，`max_ghost=0`，最终 `visible/iconic=false/cloak=0` |
| 2. 是否存在内部状态显示 cloak 成功、实际窗口仍可见？ | **未发现**（`we_cloaked` 仅在 `set_cloak_checked` 回读成功后才置 true：`:1637-1653`；已 cloaked 时 `we_cloaked=false` 不重复设置。`DWMWA_CLOAKED` 回读是内核 DWM 状态）；但恢复结束时 **uncloak 失败被忽略**，可反向形成“认为已恢复、窗口仍 cloaked”（F-02） | `:619-638`，`:1063-1070`，`:1095-1100`，`:1637-1641` |
| 3. 原生 Restore 回退是否可能被后续 Hook 再次拦截？ | **单次调用内不会**：回退路径通过 MinHook trampoline 原函数指针 `orig()` 直接调用，且 `IN_HOOK` thread-local 阻止 `orig()` 重入 Hook；`external_*` trace 只有单条 `seq=0` fallback，`rig.anims("restore") == []`（`external_showasync_restore` / `external_show_restore`）。跨进程 fallback 后，目标进程若自行再次调用 Hook API 属于新的 Hook 调用，不在此次回退链内（本机外部测试未触发） | `crates/hook/src/lib.rs:1725-1797`、`:1803-1875`；`cross_process/cross_process.json` `external_*` 检查与 `no_ghost_restore_animation` |
| 4. 快速连续 Restore 是否可能产生竞态？ | **同进程快速交替：已验证通过**（`rapid_restore` 最终状态正确、无残留、无渲染错误；`acquire_in_flight` 以 cancel event + done 等待 + 12ms 预算截断处理，`:247-313`、`:1507-1509`、`:1618-1620`）。**跨进程快速 Restore 存在未覆盖竞态：是（F-01）**：外部/Explorer 在途 Minimize Ghost 未结束时调用 Restore，因跨进程路径在 `:1603-1608` 直接 native 回退、且 Hook `in_flight`/`active_map` 是进程本地状态（`:173-313`），无法取消目标进程正在播放的 Minimize Ghost；`external_*` 测试在恢复前专门等待 `ghost_count == 0`（`scripts/anim_cross_process_test.py:727-732`），`rapid_restore` 只用同进程 `WM_APP_*`（`:843-877`） | 见 F-01 |
| 5. daemon 崩溃或 IPC 失败是否可能留下隐藏窗口？ | **常规路径：不会**（`crash_restore`：0.179s 内 `cloak 1→0`、`visible=true iconic=false`；crash_minimize 0.128s；`daemon_unavailable` native fallback；`begin_animation` 失败清理 `:1524-1536`、`:1672-1684`；cleanup 线程 2s mapped + 5s done 上界后 `!daemon_alive` 再次尝试 uncloak `:1088-1100`）。**残余风险：uncloak 写入失败被忽略；cleanup 使用当前 `DAEMON_PROC` 而非事件目标 daemon（F-02/F-09）** | `crash_restore/crash_restore.json`、`crash_minimize/crash_minimize.json`、`cross_process/daemon_unavailable/`、`hook:1054-1112` |
| 6. 是否存在永久 cloak、Ghost 残留或重复显示？ | 自动化场景无 Ghost 残留（`ghost_count=0`、visible windows 为空/仅隐藏 daemon 窗口）；无观测到持续双重显示（所有 Monitor `double_visible_samples=0`）。但 **F-01 可产生跨进程快速恢复期间短暂真实窗口 + Minimize Ghost 叠加**，**F-02 在 uncloak 失败时可能永久 cloak** | 见 F-01/F-02；`cross_process.json` monitor 全为 0 需结合测试时序理解 |
| 7. 目标窗口销毁时资源是否正确清理？ | **已测路径通过**：`window_destroy_during_restore` 中 app 退出、window gone、daemon 存活、Ghost 残留 0；`cleanup_impl` 在 `IsWindow` 为假时跳过 DWM、仍关闭事件/section/handle 并移除 in_flight/active（`:1095-1110`）。但测试未断言 Window 销毁前动画确已开始（只断言存在 `HOOKTRACE`，F-11） | `cross_process/window_destroy_during_restore/`；`hook:1054-1112` |

**已确认有效的安全改进**：
- `set_attr_u32()` 检查 HRESULT（`:596-609`）；`set_cloak_checked` 回读校验（`:619-638`）；`we_cloaked` 仅在验证后为 true（`:1637-1653`）。
- 跨进程 Minimize/Restore 在 `target_pid != caller_pid` 时不做 PrintWindow/gate/cloak/Ghost/event（`:1489-1495`、`:1603-1609`）；4 个外部场景（ShowWindowAsync / ShowWindow × Restore / Minimize）实测 `caller_pid != target_pid`、`caller_role=external`、`decision=native`、`reason=cross_process_*_native`、Hook 增加开销 0.07–0.43ms、无 Ghost、最终状态正确。
- `daemon_unavailable` 下 Restore/Minimize 均 native，无 gate 长等；`dwm_cloak_fail` 下 Restore native 回退且窗口可见；`crash_restore` 可恢复 cloak。
- `PROTOCOL_VERSION=2`：`open_snapshot` 校验 `magic/version`（`daemon.rs:644`），旧 v1 Hook 到新 daemon 会被拒绝并由 `release_hook_events_on_failure` 释放等待事件（`:1057-1059`），不会串用新结构。

---

## 3. P1-2 独立结论：Restore 缓存身份正确性

**结论：CONDITIONAL PASS（目标窗口身份绑定修复正确、单元与同进程/多窗口/TTL 测试通过；但跨进程 Restore 按 P1-1 决策原生降级，跨进程缓存命中未端到端启用；数值 HWND 重用 NOT VERIFIED；另发现原生恢复后缓存可残留的边缘路径 F-08）。**

| 要求问题 | 独立结论 | 依据 |
|---|---|---|
| 1. Minimize 与 Restore 是否使用一致的目标窗口身份？ | **是**：`SnapshotHeader` 写入 `hwnd/target_pid/target_tid/target_create_time/window_generation`（`protocol:62-80`；Hook `begin_animation:1282-1344`）；minimize 写 generation（`write_generation`/`SetPropW`，`hook:439-455,1306-1311`），restore 读同一 HWND 属性；daemon 将缓存与目标头字段逐项比较（`daemon:482-518`）；`store_minimize_cache` 校验非零 target_pid/create_time/generation 及 HWND/PID/ctime（`:520-561`）；`target_for` 再校验当前 HWND 的 PID/ctime（`:882-906`） | 代码 + `same_process_cycle`/`multi_window_*` 证据 |
| 2. caller PID 是否彻底退出缓存身份判定？ | **是**：`cache_match_reason` 不读取 `source_pid`（`:482-518`）；`SnapshotCache` 无 source_pid 字段（`:447-460`）；`store_minimize_cache` 不存 source_pid；单元测试显式把 `header.source_pid` 改为 `0x0BADF00D` 与 `0x11112222` 仍返回 `hit`（`daemon.rs:2103-2121`） | 单元测试 22 passed；`same_process_cycle` restore `cache_hit=1` |
| 3. PID 重用是否会误命中？ | **代码上不会**：比较 `target_create_time`（进程创建 FILETIME，`current_process_ctime:417-437`），新进程即使复用 PID，`target_create_time` 不同 → `process_identity_changed`（`:492-494`）；若当前进程创建时间不可得，`store` 拒绝（`:533`），`target_for` 拒绝（`:899-905`） | 单元测试覆盖 `target_pid_mismatch`、`process_identity_changed`；PID 重用端到端未实测（NOT VERIFIED） |
| 4. HWND 重用是否会误命中？ | **设计上不会**：窗口销毁时属性随之消失，新窗口 restore 读 generation=0 → `window_generation_unavailable`；若新窗口先被 Hook minimize，则全局单调 `SEQ`（`hook:118,1284,1310`）赋新值，旧缓存 generation 不同 → `window_generation_mismatch`；另比较 PID/ctime/DPI/rect。**本机无法让分配器复用同值 HWND**（`same_pid_hwnd_reuse`：old 17109418 / new 17174954，`hwnd_reused=false`），端到端数值重用 NOT VERIFIED；单元测试只覆盖同 HWND+generation=0 路径 | `same_pid_hwnd_reuse`、`daemon.rs:495-500,2078-2170` |
| 5. 窗口销毁、重建、代次变化是否失效？ | **验证通过**：`window_gone`（`is_window`，`:501-503`）；销毁重建产生新 HWND → `hwnd_mismatch`（`:483-485`）并重抓图；代次 0/不匹配原因精确；`same_pid_hwnd_reuse` PASS | `cross_process/same_pid_hwnd_reuse` checks + data |
| 6. 多窗口交错是否可能串用快照？ | **未发现串用**：单条缓存 `cache.take()` 在任何 restore 时先取出；`multi_window_same_pid`、`multi_window_two_pids` 中第二窗口/不匹配窗口均 miss（`hwnd_mismatch` 或 `no_cache`）并重新 `capture_window_auto`；各场景 `target_pid`/`target_hwnd` 断言均为各自 app；最终两窗口可见/cloak=0。代价是单条缓存被 miss 清空（性能影响，不是正确性问题） | `daemon.rs:1088,1216-1268`；`cross_process/multi_window_*` |
| 7. daemon 重启后是否误用旧快照？ | **不会**：缓存只存在于 worker 线程局部变量（`daemon.rs:1500-1513`），重启后为空 → `no_cache`，按需重抓；`daemon_restart` 3 次重启后每次 restore 仍动画且 `app` 句柄 151→151（`DAEMON_PROC` 旧句柄在 swap 时关闭） | `cross_process/daemon_restart` |
| 8. 缓存失效时是否安全回退？ | **是**：miss 时丢弃缓存、`capture::capture_window_auto(hwnd)` 重抓；抓图失败/空源/无效尺寸走 `rollback_event` 并退出（`daemon:1232-1268,1273-1299,1450-1466`）；`ttl_expired`/`pre_minimized_no_cache`/`restore_snapshot_fail` PASS。**但**跨进程原生 restore 不通知 daemon，缓存可能保留至 120s TTL（F-08） | `cross_process/ttl_expired`、`pre_minimized_no_cache`；`stability_faults/faults/restore_snapshot_fail` |

补充：`restore_cache = if is_restore { cache.take() } else { None }`（`daemon.rs:1088`）导致任何 restore（即使 miss）都会消费旧缓存——行为保守正确（宁可重抓不串用），`multi_window_same_pid` 的 win2 `no_cache` 正来自此；报告已如实描述。跨进程缓存命中未端到端启用，本项不能给完整 PASS（同报告自评）。

---

## 4. P1-3 独立结论：Hook 延迟预算

**结论：CONDITIONAL PASS（最终版 20/20 次 Minimize/Restore 观测值满足 50ms 硬上限且 Restore 满足 20ms 目标；但 Minimize 20ms 目标未达成，T_hold 测量遗漏 Hook 返回前的同步工作，50ms 不是代码强制界，gate 提前到 DwmFlush 前带来未做视觉验证的空白/呈现顺序风险；真实 Explorer 未验证）。**

原始数据复核（`latency_final_20cycles/timeline.json`、`trace.log`、`daemon.log`）：
- `args`: `cycles=20, dwell=0.8, duration_ms=350, tiles=24, trigger=appmsg, cursor=536,1040, warmup=0`；`states` 20/20 状态正确；`anim_count_log=40`；`HOOKTRACE` 40 条：minimize 20 条全部 `decision=animate reason=first_frame_ready`，restore 20 条全部 `animate/cloaked_restore`；`RTRACE` 40 条（script 不计 pids 但 trace 类型/pids 仅 test-app `29248`，未见其他宿主 pid 混入）。
- 重新计算 `T9-T0`（`total_hold_ms`，与 trace 字段误差 <0.01ms）：
  - Minimize n=20：真中位数 **29.94ms**（最近秩法 30.31），p95（第 19 个）**33.61ms**，max **34.10ms**，min 26.40ms；全部 ≤50ms。
  - Restore n=20：真中位数 **13.62ms**，p95 **15.00ms**，max **15.08ms**；全部 ≤20ms 目标。
  - 分段复核与报告一致：Minimize `pw_ms` p50 9.34 / p95 13.10 / max 13.16；`capture_ms` 11.02 / 14.64 / 14.86；`post_ms` 0.03 / 0.03 / 0.04；`gate_wait_ms` 8.68 / 9.78 / 9.78；`orig_ms` 9.55 / 10.92 / 11.64；Ghost ShowWindow 时刻 20.62 / 23.94 / 24.88；DwmFlush 完成 28.13 / 33.72 / 34.15。
- **T0/T9 定义与遗漏（F-03）**：报告明确 T9 取“原始 API 返回时刻”（`docs/P1_HOOK_LATENCY_BUDGET_REPORT.md:12`；代码 `hook:1688-1700,1748-1754,1787-1794`），不是 Hook 回调返回调用方的时刻。Restore 的 `begin_animation`（6 个 CreateEvent、section、PostMessage、register_active）在 `orig` 返回后、Hook 返回前同步执行；Minimize/Restore 的 `start_cleanup`（Box + duplicate_daemon_proc + CreateThread）也在 `orig` 返回后 Hook 线程同步执行。实测 Restore `t3 - t9`（PostMessage 完成）min/median/max = **0.32 / 0.49 / 1.10 ms**（20/20 >0），`finish_restore_event` 剩余与 `start_cleanup` 尚未计入；`restore_snapshot_fail` trace 中 `t9=…410502` vs `t3=…418280`（0.78ms）而 `total_hold_ms=13.14`。报告第 84 行称 Restore 预算包含“事件对象创建/清理”与实际计量不符。修正后观测值仍 ≤20/50ms，但当前“总 Hook 阻塞”低估。
- **50ms 并非结构性强制界（F-04）**：`GATE_DEADLINE_MS=28ms` 只约束 gate 等首帧（`hook:1540-1547`）；此前同步捕获 `PrintWindow`（`capture:442-448,486-489` 无超时）未受 28ms 截止约束，若 PrintWindow 很慢，到达 gate 时即使直接 Timeout 回退，T_hold 仍可能已超 50ms；原始 `ShowWindow` 同样无界。高精度定时器创建或 `SetWaitableTimer` 失败时回退普通 `WaitForMultipleObjects(timeout)`（`hook:483-540`），报告第 24/99 行自证普通 timeout 曾使 18ms 请求变 27.5ms、回退路径 51.56ms——该故障路径未被本轮最终测试覆盖。20 cycles 仅代表 1920×1080@180Hz/96DPI、简单 test-app 的样本，不能把“硬上限满足”写成普遍保证。
- **视觉/呈现顺序（F-05）**：`render.rs:1136-1165` 在 `ShowWindow(ghost)` 后、`DwmFlush` 前即 `SetEvent(first_frame)`；原始配对的 20 cycles 中 `T9 < first_dwmflush_end` 的有 **7/20**（最大 -2.27ms，中位 T9−flush=+1.63ms），即 Hook 已返回/原始最小化可先完成而首帧 DwmFlush 尚未返回；最终构建没有重跑 blank/screen/keyframes/cadence 视觉探针（证据目录只有 latency/cross/resource/stability/crash）。这是“以可能的首帧空白换更低 Hook 延迟”的未验证风险，必须 VM/录制验证。
- 跨进程：`external_showasync_restore` Hook 自身开销 0.43ms、调用总耗时 0.815ms（<5ms）；`external_show_restore` Hook 开销 0.42ms，但 Hook callback 总 `total_hold=20.81ms`（其中原始同步 ShowWindow 20.39ms，外部 helper `call_ms=21.171ms`）。报告第 109 行已说明原始阻塞非 Hook 新增，但若真实 Explorer 走同步 `ShowWindow` 路径，按 P0“Hook 阻塞 Explorer UI 线程 T_hold ≤5ms”字面整个 Hook 回调仍会 >5ms；Explorer 实际走哪条 API 尚未验证。`external_showasync_minimize`/`ShowWindow` 开销 0.07/0.13ms。
- Gate timeout：`gate_timeout_fallback` 的 `HOOKTRACE total_hold_ms=36.9`，`decision=native_fallback reason=gate_timeout`，daemon `ANIM ... cancelled=1`，`max_ghost=0`，后续 Restore 正常（`cross_process.json` checks + raw trace）。
- 20 cycles 代表性：对单一工作量足够给出观测分布，但 p95 是第 19/20 顺序统计，且未覆盖慢窗口/同进程非 UI 线程调用/4K/高 DPI/多显示器/不同刷新率/高负载；结论只限当前宿主配置。

---

## 5. P1-4 独立结论：句柄预算审计

**结论：P1-4 = FAIL，原始 P0 预算未满足。**

- 原始 P0：`docs/P0_PERFORMANCE_BUDGET.md:31,66` 明确“稳定空闲（启动 10 分钟后）60s 平均……句柄 ≤120”，H1 验收项同文（`:243`）；未定义“排除 ETW”。标准口径为 OS 进程句柄总数（`GetProcessHandleCount` / `Get-Process.HandleCount`）。
- 独立复核正式 clean 原始数据（`resource_formal_10min_clean/resource_formal.json`、`samples.csv`、`daemon_handle_types_final.json`、`trace.log`）：
  - launcher：`lumen-launch.exe` 无参数（脚本 `:363`），源码 `crates/launcher/src/main.rs:32-35` 默认传 `daemon --inject-explorer --auto-inject`，`stdout/stderr → NUL`（`:40-43`）；资源 JSON 记录 launcher pid 30004 exit code 0、daemon pid 6612、test-app pid 40652、foreground_ok=true、`hook_module_in_app_before_idle=true`。
  - 句柄序列：idle_start(t=0) **147**（Event/IoCompletion 启动瞬态）→ idle 60/120/180/240/300/360/420/480/540/600 全部 **145**；post 60/120 **152**；final_idle(125.2s) **152**。60–600s 均值 145.0，idle_growth=-2；动画 ~12ms 采样 779 点峰值 daemon **170**、test-app **162**。
  - 最终类型（`daemon_handle_types_final.json`）：EtwRegistration 78、Event 19、Key 15、File 8、WaitCompletionPacket 6、IoCompletion 5、IRTimer 4、Semaphore 4、ALPC Port 3、Directory 2、TpWorkerFactory 2、WindowStation 2、Desktop 1、Mutant 1、SchedulerSharedData 1、Section 1，**合计 152 = GetProcessHandleCount**；ETW 78、非 ETW 74。GUI：GDI 10 / USER 8；顶层窗仅隐藏的 `LumenDockDaemonWnd_formal_27764` 与 `IME`。
  - idle 60s 145 → post 60s 152 增量：EtwRegistration +4、Event +1、IoCompletion +1、ALPC Port +1（一次性懒初始化，post 60/120/final 稳定 152，无逐动画增长）。
  - 驱动脚本：真实 Minimize/Restore 7 次（1 次未计分 warm-up + 6 次记录循环），`HOOKTRACE` animate 7/7 + 7/7、fallback 0；`trace.log` 361 行（`DEVENT`14、`HOOKTRACE`14、`RTRACE`14（7+7，seq 1..14，cancelled=0，无丢行）、`RFRAME`305、`DTAIL`14），所有 trace 行 pid 均为 40652（test-app），0 未知/畸形；`DEVENT` 显示最小化 `n/a_minimize`、恢复 `cache_hit=1 none capture_ms=0`。
  - 7 个一次性 `lumen-uia-helper.exe`（pid 12584/6440/10348/11824/20588/28760/29576；峰值 169/183/185/183/83/183/183）在动画期间出现并退出，post/final 与周期采样无 helper、`summary.helpers={}`；无残留进程（审查时 `Get-Process` 无 lumendockd/test-app/helper）。
- **预算判定**：无论 145（idle 60–600s）还是 152（post/final）和 170（峰值）均 >120；`resource_formal.json` 自身 `budget.met=false`。因此 **P1-4 = FAIL，原始 P0 预算未满足**。本审查不批准“排除 ETW 后 74≤120”、“预算改 160/180”、“删除托盘或移除 auto-inject 功能”等变更——这些只能作为待人工批准的建议；且本审查不修改 P0 文档。
- 归属/历史对照复核：`handle_attribution/*.json` 实测 `no_tray_893638` 90（ETW34/GDI0/USER3）、`tray_e3b79c` 143（ETW76/GDI10/USER5）、`baseline_b4fe70` 143、`current_simple_daemon` 140（ETW73/GDI10/USER5，窗口类带 `_attr` 测试后缀），与报告表格一致；`P2_C_P0_3_FINAL_DELIVERY_REPORT.md:162` 确有 109（无托盘旧二进制）。`assets/logo/genie-tray.ico` 实测 3 个 **BMP/DIB** 图像（16/32/64，32bpp），`genie.ico` 为 7 个 PNG，BMP-only 改法属实；`icon.rc` 保留资源 1（exe 图标）与资源 2（tray/window class），`daemon.rs:85,93-95,1527` 使用资源 2。简单 daemon 143→140 与历史 90→143 的端点差可由 JSON 支持；**但 +36/+32/+29 等微探针结果未归档（F-07）**。
- `DAEMON_PROC` 修复复核：`init_thread` 在 `PROC_LOCK` 下 swap 并 `CloseHandle(old)`（`hook:2188-2200`）；`duplicate_daemon_proc`（`:353-368`）为 gate/cleanup 提供独立副本；`cleanup_impl` 关闭 `daemon_proc`（`:1103-1105`）。`daemon_restart` 3 次重启后 app 句柄 151→151，支持 swap 时无累积泄漏。但 daemon 消失时（`init_thread:2162-2167`）不关闭 `DAEMON_PROC`，保留 1 个已退出进程 handle 直到新 daemon 出现/进程退出（F-10，非累积）。
- 方法/断言缺口（F-06/F-07）：正式脚本未捕获 daemon 日志（launcher 将 stdio 设 NUL），无法从证据确认 `TRAY_ICON_OK`、`INJECTED explorer`、`AUTO_INJECT_READY`（只确认 test-app 注入了 Hook）；P0 要求“等待 10 分钟 + 60s×1s 均值”，脚本只是 t=0 起每 60s 瞬时采样至 600s 后立即动画，未测 Private Working Set（psutil `private` 是 PrivateUsage/commit，`ws_mb` 为含共享页 Working Set；因完整 WS ≤10.25MB≤15MB 可上界推知，但非口径指定计数器）、CPU/GPU/磁盘/线程完整门槛也未纳入 `budget.met`。`completed_ok` 只要 `hook_minimize >= max(1, cycles-1)`（cycles=6 → ≥5）且 restore 同，未要求 fallback=0/RTRACE 匹配，容忍最多 2 次失败（实际运行数据 7/7 真实完整，不影响本次 FAIL 结论，但回归门槛弱）。
- 中途分类不一致（F-07）：`animation_phase.mid_animation_types.daemon`：`handles_classified=163`，但 `enumerated=160`、列出的类型合计 **160**（报告第 72 行直接称“中途分类 163”并列出合计 160 的列表，未说明 GetProcessHandleCount 与 NtQuerySystemInformation 采样时刻漂移）；最终 idle 152 的类型合计与 `GetProcessHandleCount` 完全一致。

---

## 6. 代码回归风险

审查范围：P1 涉及协议/缓存/首帧 gate/渲染信号时机/托盘资源/DAEMON_PROC/测试辅助代码，以及既有动画渲染路径。

**通过/未发现问题的部分**：
- `PROTOCOL_VERSION=2` 与 `SnapshotHeader` 新字段（`protocol:4,52-83`）由 Hook/daemon 共用同一 crate，`open_snapshot` 校验 `magic/version`（`daemon.rs:644-650`）；旧 v1 头被拒绝并释放 Hook 事件（`:1057-1059`）。**但无旧协议版本拒绝的自动化测试，也未做混合版本集成测试**（测试只验证同版本）。
- `CaptureInfo` 时间拆分（`capture:41-46,432-514`）仅增加计时，不改变像素路径；`capture` 单元 6 项通过；`GdiFlush` 与 `pw_ms` 计入一致。
- `render_identity_frame`（`render:810-847`）边界与零填充正确（`dst.fill(0)`；`src` 在 `:873` 已校验 `pixels.len() >= stride*height`）；AVX2/标量回退与循环结构未改（`render` 其余 tests 原样通过）。
- `HiResTimer::wait_ms_or_cancel` 在 `SetWaitableTimer` 失败时改为 0.05–1ms sleep（`:213-235`），修复了旧 P3-1 热循环；`wait_until_qpc` 循环检查 cancel（`:243-268`）。
- `daemon_worker_busy`/`BusyGuard`/`WorkerGuard` 使用 RAII 释放；取消检查在循环顶、提交前、首帧展示后、`wait_until` 中；正常取消路径不遗留 Ghost（`gate_timeout_fallback`、`rapid_restore` 状态证据）。
- `SharedSection`/`MappedSnapshot`/`EventGuard`/`ActiveAnim` 的关闭与 unmapped 语义清晰；`begin_animation` 失败路径逐项关闭 6 个事件/section；`cleanup_impl` 对 `mapped_event` 仅等 2s 且等待线程非 UI；未见重复 CloseHandle（`close_handles` 只对非空句柄一次）。
- `icon.rc`/`build.rs`/`genie-tray.ico`/`daemon.rs` 托盘资源 2：格式验证为 BMP-only 3 个 DIB；`build.rs` 对两个资源加了 `rerun-if-changed`；`daemon.rs:1526` 注释仍写“resource ID 1”属陈旧注释（不影响行为）。
- `clippy -D warnings`、`cargo test --workspace`（57 passed/2 ignored）、fmt、release build 日志均 exit 0；代码与二进制时间顺序一致（但未重新执行构建/测试，只读审查）。

**主要回归/残留风险**：
- **F-05 视觉时序**：首帧信号提前到 DwmFlush 前改变了 P2 已验证的首帧呈现顺序；最终二进制的真实屏幕空白/关键帧/帧节奏探针未重跑。
- **F-01 跨进程快速恢复竞态**、**F-02 uncloak 失败忽略**、**F-03 T_hold 计量漏项**、**F-04 硬上限非强制**。
- **F-08 缓存失效边缘**：跨进程 native restore 不进入 daemon 事件流，缓存保留至 TTL；后续经未 Hook 的 minimize（如 `SW_FORCEMINIMIZE`，`hook:1737,1815,1897` 未覆盖）再由同进程 Hook restore，可能命中旧内容快照。未在自动化测试覆盖。
- **F-09 cleanup 目标 daemon 句柄时序**：`start_cleanup` 在 orig 返回后才 `duplicate_daemon_proc()`，若 30–300ms 窗口内 daemon 重启且新窗口已绑定，cleanup 监视新 daemon 而非接收事件的旧 daemon；restore 时 `uncloak_event` 可能永远不被旧 daemon 信号，需等 `DONE_WAIT_MS=5000` 才 uncloak（窗口可能隐藏 5s）。
- **F-10 继承风险**：`init_thread` 每 300ms `FindWindowW` 永久轮询（`hook:2161-2208`）与 P0“无周期 <1s 轮询”长期约束张力；daemon 消失不关 `DAEMON_PROC`（F-10）；`open_snapshot` 未校验映射实际大小（旧审查 P3-3 仍在）。
- `LUMEN_TEST_DAEMON_SUFFIX`/`LUMEN_TEST_FAULT`/`LUMEN_TEST_DAEMON_DELAY_MS`/`LUMEN_TEST_SNAPSHOT_TTL_MS`/`LUMEN_UIA_HELPER_*` 仅测试变量，默认空/0 时生产行为不变（已核对默认分支）；但 `ANIM_BUSY_EVENT_NAME`/`WORKER_BUSY_EVENT_NAME` 未带测试后缀（全局 `Local\LumenDock.AnimBusy`/`WorkerBusy`），并行运行多个测试 daemon 时可能互相影响；本轮单 daemon 顺序测试不受影响。
- 宿主仍有多进程加载旧 `lumen_hook.dll`；旧 v1 Hook 对新 v2 daemon 会因版本校验被拒（安全），但未做混合版本回归；正式验收需干净 VM/重启宿主进程。

---

## 7. 证据完整性

**通过项**：
- `manifest.json`（17:24:01，HEAD `ce738928…`，branch `main`）列出 133 个 evidence 文件，逐文件 SHA256/大小校验：**0 缺失、0 不符、0 非 scratch 未登记**（`_scratch` 39 个文件按规则跳过）；4 份 P1 报告当前哈希与 manifest 一致；5 个 release binary 哈希与 manifest/报告一致；12 个 source_files 哈希一致。
- 所有最终主证据文件时间晚于最终 binary 构建（见第 1 节）；`latency_final_20cycles` 5 文件全新（17:08:13–48）；`cross_process` 18 场景 82 文件均 17:06:48–17:08:07 新鲜，无旧轮混入；`stability_faults`/`crash_*` 17:22 重跑后再生成 manifest。
- 原始 JSON 支持报告主体数值：latency p50/p95/max、分段、状态 20/20；resource idle 145/post-final 152/peak 170/final types 152、trace pid 40652/14 RTRACE/305 RFRAME；cross 18/18 checks；stability 5/5（UIA logs 真实 `UIA_HELPER_FAIL reason=timeout/exit_nonzero`，ghost/restore snapshot fail 真实 `injected` 日志，min snapshot fail Hook `begin_animation_failed`）；crash 0.128s/0.179s 状态 JSON 一致。
- 失败/未纳入证据如实保留在 `_scratch`、`resource_formal_10min_host_noisy_trial`、`resource_formal_10min_prev_hook_f9faa`、`latency_20cycles`/`v2`，报告标注为对照/调试而非冒充最终数据。

**缺口与不一致（F-06/F-07/F-11）**：
1. **正式 launcher 运行缺少 daemon 日志**：launcher `Stdio::null()`，`resource_formal_10min_clean` 只有 `testapp.log`/`trace.log`/JSON，无法直接确认 `TRAY_ICON_OK`、`INJECTED explorer`、`AUTO_INJECT_READY`；只能由启动参数源码、handle 结构（ETW/托盘相关）间接推断。P0 前置条件“托盘就绪 + Explorer Hook 完成”未被证据直接验证。
2. **P0 采样方法偏离**：未做启动后等待 10 分钟再 60s×1s；没有 60s 均值统计（只有每 60s 瞬时值）；未测 CPU/GPU/磁盘/Private Working Set 指定计数器。
3. **断言强度不足**：`resource_formal_test.py:619-622` `completed_ok` 阈值过宽（含 warmup 仅需 ≥cycles-1）；`ghost_create_fail`/`uia_timeout`/`helper_exit` trace 显示 rendered 失败但 `HOOKTRACE decision=animate reason=first_frame_ready` 仍会计入 `hook_minimize/hook_restore`（F-11）——本轮实际 `RTRACE` 14 行和 `DTAIL ok=true` 证明 7 组确已渲染，结果可信，但脚本未来会漏报回归。
4. **cross_process 场景空转/未覆盖**：`uia_timeout`、`helper_exit` 用 `--inject-pid`（无 auto-inject）+ 光标放在任务栏内（`DaemonProc:361`），`target_for` 走 cursor fast path（`daemon.rs:889-919`），原始日志显示两次正常 `ANIM`（最小化+恢复），没有 `target_unresolved`/`UIA_HELPER_FAIL`；这两项 18/18 是空转（真实 UIA 故障仅由 `stability_faults` 验证）。`rapid_restore` 的 Monitor 在循环结束后才启动（`anim_cross_process_test.py:860-865`）；`window_destroy_during_restore` 只断言存在 hrest、不检查动画已开始。跨进程恢复在 Minimize 动画进行中、以及外部 restore 期间的双重显示完全未覆盖（F-01）。
5. **归属探针未归档**：报告 `P1_HANDLE_BUDGET_REMEDIATION_REPORT.md:96-98` 引用的 74/30、+29、+32、+36 等微探针数字在 `target/p1_cross_process_final_evidence/` 与仓库脚本中均无对应数据/代码；`handle_attribution/*.json` 只有端点快照且不含被测 exe 路径/hash（报告表格中的历史构建映射依赖文字说明）。`current_simple_daemon.json` 的窗口类为 `LumenDockDaemonWnd_attr`（测试后缀），非完全生产名。
6. **manifest 覆盖范围**：`source_files` 只含 12 个文件，未纳入 `scripts/anim_timeline_test.py`（产生 latency 证据）、`scripts/anim_stability_test.py`、`scripts/crash_test.py`（产生 stability/crash 证据）、`crates/launcher/src/main.rs`（默认参数依据）、`crates/daemon/src/capture.rs`、`crates/geometry`、Cargo 配置；`env_info.json` 为 UTF-16 BOM 编码；`build_checks.txt` 含 PowerShell `NativeCommandError` 噪声行（exit 码与测试结果仍为 0/57 passed）；`manifest.git_status` 首行缺前导空格（`M Cargo.lock`），与 `git status` 文本有 1 行格式差异。
7. **中途中途句柄分类**：`handles_classified 163` vs `enumerated/types_sum 160`（F-07）；报告未披露 3 个采样的瞬时差，也没有 170 峰值时刻的类型快照（只在 ~0.12s 后分类到 163/160）。
8. **报告与代码/数据细节不一致**：Restore 开销文字包含事件创建/清理但实际排除（F-03）；`P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md:71,77` 提到“可能/曾捕获 handoff 重叠”但最终 `cross_process.json` 所有场景 `double_visible_samples=0`、`handoff_same_rect_samples=0`；`P1_HOOK_LATENCY_BUDGET_REPORT.md:72` 写 gate 延迟 0.01–0.05ms，原始 `sig-show` 为 0.00–0.01ms（四舍五入级，不实质影响）；`P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md:114` 称 daemon 重启后“Minimize/Restore 动画恢复”，实际断言只验证了 restore ANIM 数量、minimize 只断言状态。
9. 本审查报告按任务要求新增，未更新 `manifest.json`（因此 manifest 不含本文件；与 P2 独立审查报告先例一致）。

---

## 8. 发现的新问题（严重程度 / 位置 / 证据 / 是否影响正式放行 / 修复建议）

> 严重程度：高 = 用户可见主要路径缺陷/安全兜底失效；中 = 测量/边界/证据/边缘安全；低 = 轻微/继承/可维护性。标“影响正式放行=是”的项目在未修复或人工豁免前不应给正式 PASS。

### F-01【高，P1-1】跨进程快速 Restore 不取消在途 Minimize Ghost，真实窗口与 Ghost 短时叠加
- **位置**：`crates/hook/src/lib.rs:1603-1608`（跨进程早退，不触碰任何 cancel）；`:1573-1665` `do_restore_before_original`；`:173-313` `in_flight/active_map` 为每个注入进程本地；`:1743-1794`/`:1803-1875` restore 入口；`crates/daemon/src/render.rs:1012-1116`（渲染循环只检查本地 cancel 事件，不监控目标是否已恢复可见）。
- **证据**：代码路径确认：Explorer/外部进程在 App 自己的 Minimize 动画（350ms）尚未结束时调用 `ShowWindowAsync(SW_RESTORE)`/`ShowWindow(SW_RESTORE)`，helper Hook 走跨进程 fallback 直接调用原始 API，目标窗口立刻可见；daemon 的 Minimize Ghost（`WS_EX_TOPMOST|WS_EX_LAYERED`）继续播放直到完成，期间真实窗口与 Ghost 同时可见。测试缺口：`scripts/anim_cross_process_test.py:727-732` 在外部 restore 前明确等待 `ghost_count(d.pid)==0`；`rapid_restore`（`:843-877`）只用同进程 `WM_APP_MINIMIZE/RESTORE`（同进程 `acquire_in_flight` 会取消旧动画）；所有 `cross_process.json` Monitor `double_visible_samples=0` 仅因未制造该重叠。本次只读审查未运行进程复现，结论来自确定代码路径。
- **影响正式放行**：是。任务栏快速点击恢复是真实主流程；会产生约剩余动画时长（最多 ~350ms）的窗口+Ghost 重复显示，违背“无重复显示/快速连续无竞态”目标。不会永久隐藏，最终状态正确。
- **建议修复**：在跨进程 fallback 前向 daemon/目标进程发送取消或无效化信号（例如按目标 HWND 的共享 cancel/“restore observed” 事件，或 daemon 在渲染循环中检测 `IsIconic(hwnd)==0`/可见后立即取消 Minimize Ghost；或 Hook 在跨进程 restore 时通知 daemon 取消该 HWND 在途动画），并新增自动化场景：外部进程在 Minimize 动画中途（如 80–150ms）发 Restore，Monitor 断言 double_visible span 与 Ghost 残留；若产品接受该短暂视觉行为，需人工豁免并写入验收报告。

### F-02【中，P1-1】清除 DWM cloak 失败被忽略，可能让已恢复窗口保持隐藏
- **位置**：`crates/hook/src/lib.rs:1063-1070`（`let _ = set_cloak_checked(hwnd, false);` 失败仍 `SetEvent(uncloaked_event)`）；`:1095-1100`（`!daemon_alive` 分支再次 `let _ = set_cloak_checked(...false)`）；`:1637-1641`（set-cloak 失败后 raw `set_attr_u32(DWMWA_CLOAK,0)` 结果丢弃）；`:619-623`（故障注入仅在 `cloak==true` 生效，`cloak_fail` 不覆盖 uncloak 失败）。
- **证据**：代码；`dwm_cloak_fail` 场景 trace 仅验证 set-true 失败（`HOOKTRACE decision=native reason=cloak_set_failed`）；stability faults 无 uncloak 失败注入；`crash_restore` 只在 daemon 被杀且正常 uncloak 成功路径验证。若 set-true 成功但回读不通过或 teardown 清除返回错误，窗口将保持 DWM cloaked，而 daemon 已收到 `uncloaked`/完成信号销毁 Ghost，无后续重试。
- **影响正式放行**：是（安全兜底）。概率低（同进程 DWM 属性通常成功，且已有 3 次重试），但违反“不永久隐藏窗口”约束。
- **建议修复**：检查 `set_cloak_checked(false)` 返回值，失败时不要发 `uncloaked_event`（或发失败状态让 ghost 保留/重试）；在 cleanup/done 后再次确认 `DWMWA_CLOAKED & 1 == 0` 再释放；对 `do_restore` set-true 失败回滚也使用带回读验证的 `set_cloak_checked(false)`；新增 `LUMEN_TEST_FAULT=cloak_fail`/`cloak_uncloak_fail` 的 uncloak 失败测试。

### F-03【中-高，P1-3】`T_hold` 未计入 Hook 返回前的同步工作，且报告对 Restore 开销的描述与代码不符
- **位置**：`crates/hook/src/lib.rs:1688-1700`（finish 设置 `trace[4]=trace_qpc()`）后 `:1748-1754`、`:1930-1931` 等覆盖 `handles.trace[4] = t_orig1`（orig 返回时刻）；`:1672-1700``begin_animation` 在 orig 之后同步建 6 个事件/section/PostMessage/register_active（`:1365-1370,1384,1412,1429`）；`:1787-1794` `orig` 返回后同步调用 `start_cleanup`（`:1213-1258` 内含 Box、duplicate_daemon_proc、CreateThread）；`:1147-1174` `total_ms` 用 `trace[4] - trace[0]`。报告 `P1_HOOK_LATENCY_BUDGET_REPORT.md:12,84,106-108` 与此不符（第 84 行称开销含事件对象创建/清理）。
- **证据**：最终 latency trace 复算 Restore `t3 - t9` = **0.32 / 0.49 / 1.10 ms**（min/median/max，20/20 >0，t3 为 PostMessage 完成，尚未包含 finish 尾部与 start_cleanup）；`stability_faults/faults/restore_snapshot_fail/trace.log` `t9=2759854410502`、`t3=2759854418280`（0.78ms），同条 `total_hold_ms=13.14`、`orig_ms=12.96`。`P0_PERFORMANCE_BUDGET.md:18` 将 T_hold 定义为“Hook 回调内阻塞调用线程的时长”。
- **影响正式放行**：中（不改变当前 20/50ms 阈值结论，但报告数值系统性低估，验收口径不严谨；若未来余量变小可能翻转结论）。
- **建议修复**：在 detour 返回调用前记录 `t_hook_return`（分别在 orig 返回点与最终 return 点打点），HOOKTRACE 同时报告 `orig_ret_ms` 与 `hook_total_ms`；报告改用完整 Hook callback 时长并修正第 84 行描述。

### F-04【中，P1-3】50ms 硬上限不是结构性保证：高精度定时器回退与无超时 PrintWindow/原始 ShowWindow
- **位置**：`crates/hook/src/lib.rs:483-540`（`CreateWaitableTimerExW`/`SetWaitableTimer` 失败或返回空时 `timer_idx=None`，回退普通 `WaitForMultipleObjects(timeout)`，Windows 时钟粒度可把等待放大约 15ms）；`:1457-1568`（`GATE_DEADLINE_MS=28ms` 仅在 begin_animation 之后约束 gate，捕获阶段已过）；`crates/capture/src/lib.rs:442-448,486-489`（同步 `PrintWindow` 无超时）；`crates/hook/src/lib.rs:1787` 等（同步原始 API 无上界）。
- **证据**：代码 + 报告第 24/99 行自述普通 timeout 18ms→27.5ms、回退 total_hold 51.56ms；最终 20 cycles 的 capture max 14.86ms、orig max 11.64ms、无 timer-failure 测试；P0 50ms 为硬上限。若 PrintWindow 因复杂窗口/同进程其他线程占用目标窗口线程而阻塞 >28ms，gate 直接超时跳过，但之前捕获已造成 T_hold >50ms；若高精度 timer 不可用，则复现普通 timeout 超限路径。
- **影响正式放行**：是（风险）。当前实测 20/20 ≤34.10ms 支持目标环境样本，但报告“硬上限满足”只能限定为本次样本，不是代码强制保证。
- **建议修复**：timer 不可用时把等待预算再收紧（留足原始 ShowWindow 最坏余量或直接取消 gate 走原生）；为捕获/原始调用建立预算检查（捕获超过阈值立即取消/回退，或记录为超限已知风险并在 P0 修订）；增加定时器创建失败/慢采集故障注入回归，报告改写为“本环境 20 次实测 ≤50ms、结构性边界仍受同步调用约束”。

### F-05【中，P1-3/回归】gate 信号提前到 DwmFlush 之前导致首帧呈现顺序未保证；最终二进制未重做视觉/空白验证
- **位置**：`crates/daemon/src/render.rs:1136-1165`（`UpdateLayeredWindow` → `ShowWindow(ghost, SW_SHOWNOACTIVATE)` → `BusyGuard::enter` → `SetEvent(first_frame)` → `DwmFlush`）；`do_minimize_before_original:1540-1547` Gate 返回 FirstFrame 即继续 orig minimize。
- **证据**：原始配对数据（`latency_final_20cycles/timeline.json`）`T9 < first_dwmflush_end` 有 **7/20**（最大 -2.27ms），中位 T9−flush=+1.63ms；全部 `sig - show` 约 0.00–0.01ms，而 `T9 - ghost_show` 为 8.14–11.68ms。`target/p1_cross_process_final_evidence/` 没有最终构建的 `anim_blank_probe.py`/`anim_screen_probe.py`/`anim_keyframes.py`/`anim_cadence_probe.py` 结果（只有上一轮 P2 证据目录的旧构建文件，P2 时 gate 信号在 DwmFlush 后）。报告声称“不再等待 DwmFlush”但未提供视觉对照。
- **影响正式放行**：是（核心视觉体验指标未验证；可能引入 ≤1 帧桌面/空白或真实窗口与 Ghost 首帧呈现顺序异常）。
- **建议修复**：在最终二进制上以 60/120/180Hz 重跑关键帧/空白/屏幕/节奏探针（至少同环境 180Hz + VM）；若发现空白则需重新评估信号时机（或采用同一合成帧原子切换）；报告明确区分“Hook 等待时间下降”与“首帧已呈现”。

### F-06【中，P1-4/证据】正式 launcher 资源测试未直接验证 Explorer 注入/托盘成功，偏离 P0 采样口径，completed_ok 断言过宽
- **位置**：`scripts/resource_formal_test.py:319-327`（注入测试用 suffix 与 trace）、`:345-393`（启动顺序/仅校验 test-app Hook 模块）、`:396-428`（t=0 起每 60s `GetProcessHandleCount`，非 10min 后 60s×1s 平均）、`:432-469`（warm-up + 6 次循环）、`:607-622`（budget 只判句柄 idle_end/peak/final；completed_ok 阈值 `max(1, cycles-1)`）；`crates/launcher/src/main.rs:32-43`（默认参数，stdio 全部 NUL）；`docs/P0_PERFORMANCE_BUDGET.md:61-66`。
- **证据**：`resource_formal.json` 有 launcher pid/exit 0、foreground_ok=true、`hook_module_in_app_before_idle=true`，无任何 daemon stdout/`TRAY_ICON_OK`/`INJECTED explorer`/`AUTO_INJECT_READY` 日志；脚本没有等待“Explorer Hook 完成后 10 分钟”，只从启动 t=0 采到 600s 即进入动画；psutil 字段是 private(commit)/rss，不是 P0 的 Private Working Set/CPU/GPU/磁盘门槛；`completed_ok` 实际条件是 7 条 HOOKTRACE animate ≥5（cycles=6）——若两次记录循环 fallback 仍为 True。最终实际数据 7/7、14 RTRACE 全通过，因此上述问题不改变 P1-4=FAIL，但证据强度不满足 P0 正式验收。
- **影响正式放行**：是（P1-4 本身已 FAIL；即使将来预算豁免，也需重测方法合规）。
- **建议修复**：让 daemon 额外输出可归档的启动日志（或用可重复方式验证 Explorer Hook 注入/托盘 `Shell_NotifyIcon` 成功）；按 P0 先完成启动/10 分钟稳定后再 60s×1s 采样并记录 Private WS/CPU/GPU/磁盘/线程；`completed_ok` 改为 `RTRACE minimize/restore == cycles` 且 `fallback == 0` 且 `DTAIL ok=true`，并把 warm-up 单独记录不混入阈值。

### F-07【低-中，P1-4/证据】微探针未归档；manifest/source 覆盖与中途分类不一致
- **位置**：`docs/P1_HANDLE_BUDGET_REMEDIATION_REPORT.md:96-98,72`；`target/p1_cross_process_final_evidence/resource_formal_10min_clean/resource_formal.json`（`mid_animation_types.daemon`）；`target/p1_cross_process_final_evidence/manifest.json`；`scripts/handle_attribution.py`。
- **证据**：报告中约 74/ETW30、+29 WIC、+32 CreateWindow、+36 NIM_ADD 等探针结果在证据目录/仓库脚本中无对应数据（仅 `handle_attribution/*.json` 4 个端点快照）；`mid_animation_types.daemon` 的 `handles_classified=163`、`enumerated=160`、各类型合计 160；`manifest.source_files` 12 项未包含 `scripts/anim_timeline_test.py`/`anim_stability_test.py`/`crash_test.py`/`crates/launcher/src/main.rs`/`crates/daemon/src/capture.rs`/Cargo 配置；`env_info.json` UTF-16 BOM；`manifest.git_status` 第 1 行缺前导空格；`current_simple_daemon.json` 窗口类为测试后缀 `_attr`。
- **影响正式放行**：否（辅助证据/可复现性问题，不推翻 P1-4 句柄超预算或核心结论）；但降低独立复核可重复性。
- **建议修复**：把句柄微探针脚本与原始 JSON 纳入证据并在报告中引用；handle_attribution JSON 增加被测 exe 路径/哈希；manifest 覆盖全部被报告引用的脚本与配置，统一 UTF-8 并保留 git status 原始前导空格；中途中途分类注明 `handles_classified`（163）与 `enumerated`（160）的采样时刻差或同时记录。

### F-08【低-中，P1-2】跨进程原生 Restore 不通知 daemon，旧缓存可保留至 TTL；未被 Hook 的最小化路径后可复用旧快照
- **位置**：`crates/hook/src/lib.rs:1603-1608`（跨进程 restore 直接回退，不向 daemon 发事件）；`crates/daemon/src/daemon.rs:1088`（仅收到 restore 事件时才 `cache.take()`）、`:398-407`（TTL 默认 120s）；`crates/hook/src/lib.rs:1737-1743,1815-1821,1897-1921`（仅拦截 SW_MINIMIZE/SW_SHOWMINIMIZED/SW_SHOWMINNOACTIVE/SW_RESTORE/SW_SHOWNORMAL；`SW_FORCEMINIMIZE` 等未拦截）。
- **证据**：代码路径；现有测试都是“Hook 收到 restore 才消费 cache”的流程；`external_*`/`daemon_unavailable` 只验证最终窗口状态，没有在跨进程 native restore 后修改窗口内容、再经 unhooked minimize + Hook restore 检查是否旧帧复用。
- **影响正式放行**：否（边缘组合、概率低，且不会串到其他 HWND/PID；但可能动画旧内容）。建议在 VM 测试中观察或补测试。
- **建议修复**：在跨进程 fallback restore 时向 daemon 发送“失效该 HWND 缓存”事件（或通过目标进程 Hook 共享事件）；daemon 在 restore cache hit 前校验窗口自缓存后未离开过 iconic/或通过 WinEvent 监听可见性变化清缓存；覆盖 `SW_FORCEMINIMIZE` 路径或明确排除。

### F-09【低，生命周期】`start_cleanup` 监视的是当前 `DAEMON_PROC`，非接收事件的 daemon；重启竞态下 uncloak 需等 5s
- **位置**：`crates/hook/src/lib.rs:1213-1229`（`daemon_proc: duplicate_daemon_proc()` 在 cleanup 启动时取当前值）；`:1277,1412`（`begin_animation` 用 `DAEMON_HWND`/`HOOK_MSG` 发事件，未把目标 daemon 进程句柄绑定到 `DoneHandles`）；`:2161-2201`（`init_thread` 换绑 `DAEMON_PROC`）；`:1060-1073`（restore cleanup 等 `uncloak_event` 最长 5s，若 `daemon_alive` 仍 true 才不提前 uncloak）。
- **证据**：代码分析；`daemon_restart` 只在两次动画之间重启 daemon（无在途动画），`crash_restore` 直接杀当前 daemon（旧 `DAEMON_PROC` 副本得到 signaled，恢复 0.179s）。若在事件投递到 cleanup 启动（Minimize 约 30–40ms 窗口）期间 daemon 被替换且 300ms 轮询捕获新窗口，cleanup 会等待新 daemon 的 uncloak_event（旧事件名/序列不会由新 daemon 信号），需 5s 超时才在 `:1096` uncloak。
- **影响正式放行**：否（极窄窗口；但可能造成短暂隐藏/卡顿）。建议将 `daemon_proc` 在 `begin_animation` 时复制并随 `DoneHandles` 传给 cleanup，或按事件 daemon pid 校验；减小 uncloak 等待超时并加单测/注入。

### F-10【低，继承自旧审查】daemon 消失不关闭 `DAEMON_PROC`、init 线程永久 300ms 轮询、映射总长未校验（P3-3）
- **位置**：`crates/hook/src/lib.rs:2162-2167`（`daemon.is_null()` 只置 `DAEMON_HWND=0`，不关 `DAEMON_PROC`，保持旧进程句柄直到新 daemon 出现/进程退出）；`:2161-2208`（循环永续 `Sleep(300)`）；`crates/daemon/src/daemon.rs:625-667`（`open_snapshot` 只读 header 并检查 stride≥width*4 与像素数≤上限，不校验 `SNAP_HEADER_SIZE + stride*height` 与实际映射大小；旧审查 P3-3）。
- **证据**：代码；`daemon_unavailable` 结束未测句柄；`daemon_restart` 每次都在 0.45s 内重启并关闭旧句柄，无法暴露“停止后长期不重启”的 1 个残留 handle；P0 空闲“无周期 <1s 轮询”约束也不涉及被注入宿主进程（但属于 Hook 常驻成本）。
- **影响正式放行**：否（非新增回归；长期/资源细节）。建议 daemon 消失分支在 `PROC_LOCK` 下关闭并清空 `DAEMON_PROC`；明确是否允许 Hook 常驻轮询（或改为 WaitForInputIdle/WinEvent 事件驱动）；补充映射总长校验（P3-3）。

### F-11【低-中，测试/可观测性】失败/取消路径被标记为 `decision=animate`；部分测试断言/场景名称大于实际覆盖
- **位置**：`crates/daemon/src/render.rs:1279-1285`（循环结束若未发首帧则无条件 `SetEvent(first_frame)`，即使失败/取消）；`crates/daemon/src/daemon.rs:988-1009`（`rollback_event` 先 `SetEvent(first_frame)`，再 uncloak/done）；`crates/hook/src/lib.rs:1551-1565`（gate 只要收到 FirstFrame 就记录 `decision=animate reason=first_frame_ready`）；`scripts/anim_cross_process_test.py:1166-1198`（UIA 场景走 cursor fast path 未触发 UIA）、`:843-877`（rapid_restore monitor 在循环后才启动）、`:880-908`（window destroy 未断言动画已开始）；`scripts/resource_formal_test.py:619-622`。
- **证据**：`stability_faults/faults/ghost_create_fail/trace.log`：`DRENDER_ERR ... injected ghost_create_fail` 后仍有 `HOOKTRACE seq=1 dir=minimize ... decision=animate reason=first_frame_ready total_hold_ms=20.23`；`uia_timeout`/`helper_exit` 同样记录 animate；`restore_snapshot_fail` seq2 restore `decision=animate` 但实际由 rollback 恢复。跨进程 `uia_timeout`/`helper_exit` 日志为正常 `ANIM`（目标用 cursor fast path，无 `UIA_HELPER_FAIL`），仅 `stability_faults` 真实触发 `UIA_HELPER_FAIL reason=timeout/exit_nonzero`。最终 `resource_formal` 实际有 14 RTRACE、DTAIL ok=true，未受此影响。
- **影响正式放行**：否（不影响本次实测状态结论），但会削弱回归断言的敏感度，未来 render 失败可能被 `completed_ok` 误判为成功动画。
- **建议修复**：失败/取消时用独立事件/状态（或让 `HOOKTRACE decision=fallback/cancelled`）区分 `first_frame_ready` 与 `rollback`；自动化断言以 `RTRACE`/`DTAIL ok=true` + `ANIM cancelled=0` 为准；UIA 场景将光标移出任务栏以强制走 UIA 并在 `--only` 下仍断言 `UIA_HELPER_FAIL` 日志；Monitor 覆盖 rapid 循环期间；window destroy 断言动画已启动。

### F-12【低，报告措辞/数据一致性】少量报告表述需修正
- `P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md:71,77` 提到 1 个 6ms handoff 采样点/76ms 重叠，但最终 `cross_process.json` 所有场景均为 0 `double_visible_samples`/`handoff_same_rect_samples`；这些是调试期观察，不是最终证据，应在正式报告中移除或注明来源为 `_scratch`。
- `P1_HANDLE_BUDGET_REMEDIATION_REPORT.md:40,77` 写 7 个瞬态 helper “采样到时均已接近退出”，但 `helper_peak` 记录到 183/185 句柄，说明采样时尚未退出；仅 20588（峰值 83）接近退出，应改写为“均短暂存活并已退出，无残留”。
- `P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md:114`：`daemon_restart` 实际只断言 `len(rig.anims("restore")) >= 1`，minimize 仅断言状态，未断言 minimize 动画；应准确表述或加断言。
- `crates/daemon/src/daemon.rs:1526` 注释仍称 `assets/logo/genie.ico` 为 resource ID 1（实际运行时用资源 2 `genie-tray.ico`；resource 1 只用于 exe 图标）。
- **是否影响正式放行**：否（报告准确性问题，建议修正）。

---

## 9. NOT VERIFIED 清单

1. **真实 Explorer 任务栏点击恢复/最小化**（真实 `explorer.exe` 注入 + 任务栏 UI 点击）：未验证；仅外部进程 helper 覆盖同 `caller_pid != target_pid` 分支；需 VM/人工按报告第 5 节执行并采集 `HOOKTRACE caller_role=explorer decision=native reason=cross_process_restore_native`。
2. **跨进程 Restore 与在途 Minimize 动画重叠（F-01）**：未做实测复现，仅代码路径确认；需补自动化（或 VM 人工快速操作）和 Monitor 证据。
3. **数值 HWND 重用端到端**（同 HWND 值销毁重建）：本机分配器未重用（`hwnd_reused=false`）；只有单元测试覆盖同 HWND + generation=0 路径；PID 重用端到端也未实测。
4. **跨进程缓存命中/缓存命中性能**：按 P1-1 决策跨进程 Restore 原生降级，daemon 缓存未在跨进程路径端到端消费；无真实任务栏恢复动画缓存命中实测。
5. **uncloak 失败/清理失败兜底**：未注入 `set_cloak_checked(false)` 失败；永久隐藏边界未测（F-02）。
6. **高精度定时器不可用/超时回退、慢 PrintWindow、同进程其他线程阻塞**下的 50ms 硬上限：未测（F-04）。
7. **最终构建的视觉/空白/关键帧/帧节奏验证**：P1 证据目录无最终二进制视觉探针结果（F-05）；仅 P2 旧构建有录制/关键帧数据，无法外推到改动后的 gate 信号时序。
8. **VM 验收、多显示器/混合 DPI/其他刷新率（60/120/144Hz）、4K/复杂窗口、管理员/受保护/UWP/全屏游戏**：未在本轮测试；本轮仅为宿主 1920×1080@180Hz/96DPI 简单静态窗口。
9. **长期 soak**：8h idle / 10,000 次动画 / Explorer 20 次重启 / 多窗口压力未在最终构建重跑；仅有 10 分钟 idle + 7 轮动画 + 5 类故障 + 2 类 crash。
10. **资源测试的 P0 完整指标（Private Working Set 指定计数、CPU/GPU/磁盘、60s×1s 均值）与正式部署下 Explorer Hook/托盘成功日志**：未验证（F-06）。
11. **旧 v1 Hook 与新 v2 daemon 的混合版本运行**：代码有版本拒绝分支，但无自动化混合版本场景；宿主旧 Hook 残留尚未清理。
12. **新旧构建对照的严格 A/B**：`latency_20cycles`/`latency_20cycles_v2` 是中间构建历史运行，`P0` 旧审查数据在 144Hz/125% 环境，不能作为同环境严格因果对照；仅最终构建数据与本环境中间版可作参考。

---

## 10. 最终结论与 VM 验收建议

**先给出强制预算结论：P1-4 = FAIL，原始 P0 预算未满足（daemon idle 145、post/final 152、动画峰值 170 均 >120；ETW 78/非 ETW 74 不能自行改写 P0 口径）。**

**是否建议进入 VM 验收：NO-GO（不具备进入正式 VM 验收/作为最终交付放行的条件）。** 若仅作为探索性/复现性 VM 试测，可告知测试者已知问题后进行，但不得将其当作正式 P0/P1 验收通过：
1. P0 句柄硬预算未满足且未获人工豁免/修订，P0 资源采样方法本身也未完全满足；
2. 存在 F-01（跨进程快速恢复真实窗口+Ghost 短暂叠加）与 F-02（uncloak 失败未兜底）等代码级安全/体验缺口，且真实 Explorer 路径未验证；
3. P1-3 的 50ms 仅是当前 20 个样本的观测结果，T_hold 计量遗漏 Hook 返回前同步工作，硬上限非结构性，gate 提前到 DwmFlush 前的视觉空白/呈现顺序未验证；
4. P1-2 的跨进程缓存命中、数值 HWND 重用等场景仍未端到端验证（CONDITIONAL PASS）。

建议在正式 VM 验收前：先修复或书面豁免 F-01/F-02/F-04/F-05 并重测受影响证据，修正 F-03 计量与 F-06 资源测试口径/日志，处理/豁免 P1-4 预算并重跑符合 P0 的 10 分钟+60s×1s 测试；在干净 VM 中再做真实 Explorer 任务栏/空白/帧节奏/多显示器/高 DPI 验证。

| 项目 | 结论 |
|---|---|
| P1-1 | CONDITIONAL PASS |
| P1-2 | CONDITIONAL PASS |
| P1-3 | CONDITIONAL PASS |
| P1-4 | FAIL |
| 回归风险 | CONDITIONAL PASS |
| 证据完整性 | CONDITIONAL PASS |
| VM 验收建议 | NO-GO |

> 本报告仅新增 `docs/P1_INDEPENDENT_FINAL_REVIEW.md`；未修改任何源码、测试脚本、配置、既有报告、证据文件或 `manifest.json`，未执行 commit/push/reset/checkout/restore/clean/stash，未启动源码构建或测试进程。审查结束，按要求停止并等待人工审查。
