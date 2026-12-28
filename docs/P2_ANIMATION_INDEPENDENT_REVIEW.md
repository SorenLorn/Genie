# P2 动画优化独立代码审查与 VM 验收前置检查报告

- 审查日期：2026-12-27
- 审查身份：独立审查者（不参与本轮优化实现，仅审查与最小化验证）
- 仓库：`G:\Github-Warehouse\Lumen Dock`
- 审查基线：`main @ ce7389280d058c34311cac5ed3e2f88bb469937a`（工作区含本轮未提交修改，未 commit/push）
- 审查方式：默认只读；仅创建本报告。未修改任何源码、测试、既有报告、配置、证据或 manifest；未执行 commit/push/reset/checkout/stash/clean；未删除历史证据。
- 最终结论：**FAIL**（存在必须先修复或人工明确豁免的阻塞问题；详见第 7、8 节）

---

## 1. 审查基线与证据核实

### 1.1 Git / 工作区 / 写入者

| 项目 | 实测 | 结论 |
|---|---|---|
| 分支 / HEAD | `main` / `ce7389280d058c34311cac5ed3e2f88bb469937a` | 与任务声明一致 |
| 工作区 | 13 个 tracked 修改（`Cargo.toml/lock`、`crates/daemon/*`、`crates/hook/*`、`crates/protocol`、`crates/geometry`、`crates/test-app`、`crates/uia-helper`）+ 新增 `crates/capture/`、8 个脚本、5 份报告 | 未提交；审查期间 `git status --short` 无变化 |
| diff 规模 | 13 tracked 文件 `+1696 / -644`；未跟踪新 crate/脚本/报告需单独阅读 | 已审查全部源码 diff 与新增文件，未只依赖报告 |
| 并发写入者 | 未发现针对本仓库的写入进程；仅系统常驻 `agy-meme` Python 服务及其他工作区 Node 进程 | 无并发写入冲突 |
| 历史证据 | `target/p2_animation_final_evidence/` 与 `target/p2c_*` 历史目录均保留 | 未修改/删除 |

### 1.2 最终二进制与报告声称的一致性

`target/release/` 与 `target/p2_animation_final_evidence/bin_final/` 的 5 个二进制哈希完全一致，且与 `docs/P2_ANIMATION_FINAL_ACCEPTANCE_REPORT.md` §4.1、`manifest.json` 完全一致：

| 文件 | 字节 | SHA256（小写） | 报告/实际 |
|---|---:|---|---|
| `lumendockd.exe` | 543232 | `1910c7b36a32048c5903c0e586abffd15c17a47ff0e0549f57797ab0ef5258af` | 一致 |
| `lumen_hook.dll` | 220672 | `ec27ba9469f94ed380c7848bffd12d509b1bac185207c9e6dc85be4b3b4f52c8` | 一致 |
| `lumen-uia-helper.exe` | 236544 | `c3c3d536595b2d2d5db7f89646a3d09dda0c0aa250063f2163b7e1aba8a8a5c0` | 一致 |
| `lumen-launch.exe` | 233472 | `5c9bb32fbc1da6d6c0d79d4f698f68bcf84d939b55876ed9e2264bdf5772237b` | 一致 |
| `lumen-test-app.exe` | 148480 | `f41124dfbd39681917669b9ae23d2f4da5fe1a93d37ffa0375a20ae7e3691256` | 一致 |

源码时间与 Release 构建时间顺序正确（`render.rs` 03:41:12 → `lumendockd.exe` 03:41:25；`hook/src/lib.rs` 03:29:32 → `lumen_hook.dll` 03:31:02；`uia-helper`/`test-app` 均晚于源码）。关键测试证据均生成于最终 `target/release` 构建之后：`final_opt` 03:42:03、`final_opt_dpi_aware` 03:42:12、`keyframes_opt` 03:42:21、`blank_opt_final` 03:42:34、`cadence_opt_final` 03:42:43、`screen_opt_final` 03:42:49、`crash_final_*` 03:42:52–56、`resource_final` 03:43:40、`stability_final` 03:46:43、`stress_1000` 03:49:51。

### 1.3 manifest 覆盖

- `manifest.json` 生成于 `2026-12-27T03:51:45+0800`，记录 `git_head = ce738928...`、分支 `main`、27 行 `git status`。
- `evidence_files` 318 项、实际证据文件 318 个：**0 缺失、0 哈希不符、0 未登记**；`docs` 5 份报告哈希与当前文件一致；`final_binaries` 5 项哈希与实际一致。
- 说明：本审查报告创建于 manifest 之后，未更新 manifest（遵守只读约束）；manifest 本身不包含 `P2_ANIMATION_INDEPENDENT_REVIEW.md`，也不包含 `target/p2c_*` 历史证据。
- `bin_baseline/` 含 `lumendockd.exe`、`lumen_hook.dll`、`lumen-uia-helper.exe`、`lumen-test-app.exe` 4 个文件（无 `lumen-launch.exe`）；基线二进制不在 manifest 的 `final_binaries` 字段（仅在 `evidence_files` 中）。

---

## 2. 审查范围与最小化验证

### 2.1 审查范围

- 完整源码 diff：`crates/hook/src/lib.rs`、`crates/daemon/src/{daemon.rs,render.rs,capture.rs}`、`crates/capture/src/lib.rs`、`crates/geometry/src/lib.rs`、`crates/protocol/src/lib.rs`、`crates/test-app/src/main.rs`、`crates/uia-helper/src/main.rs`、Cargo 配置。
- 全部 5 份报告与 `runs/` 原始 JSON/日志/CSV/PNG；压力、稳定性、故障注入、崩溃恢复、资源采样脚本；`manifest.json`；历史 P0 预算文档及 P0-3 交付报告。
- 与本轮实现直接相关的既有 Hook/daemon/UIA 交互路径（只读核查）。

### 2.2 发现疑点后的最小化只读验证（未写入仓库）

审查期间当前桌面状态与 03:xx 证据环境不同（`lumendockd.exe probe`：`refresh_hz=180.01`、taskbar top 1032、foreground `dpi=96`；03:xx 证据环境为 144.01Hz、taskbar top 1020、125% DPI/120 DPI）。因此以下诊断的**功能/状态结论可用，耗时数值不与 144Hz 证据直接横比**。

1. **跨进程 DWMWA_CLOAK 权限验证**：Python（非窗口所属进程）对 `lumen-test-app.exe` 窗口调用 `DwmSetWindowAttribute(hwnd, DWMWA_CLOAK=13, 1)` 返回 `0x80070005`（E_ACCESSDENIED），清除 cloak 同样返回 `0x80070005`；`DWMWA_TRANSITIONS_FORCEDISABLED=3` 跨进程返回 `S_OK`。证实跨进程无法 cloak 窗口。
2. **跨进程 restore 复现**：启动 `lumendockd.exe daemon --inject-pid <testapp> --inject-pid <python自进程>`（将 Hook DLL 同时注入目标窗口进程与调用方进程，模拟 Explorer/外部进程调用 `ShowWindowAsync`）。先由 app 进程最小化（`ANIM kind=minimize pid=<app>`，缓存成功），再由被注入 Hook 的 Python 进程调用 `ShowWindowAsync(hwnd, SW_RESTORE)`：
   - daemon 输出 `ANIM seq=1 kind=restore hwnd=... pid=<python进程>`，`capture_ms=54.25`、`cache_hit=0`（跨进程 restore 未命中缓存，重新抓图）；
   - `ShowWindowAsync` 后每 20ms 采样：真实窗口 `iconic=False`、`visible=True`、`cloak=0` 从第一个采样点起即成立；Ghost 在 60–300ms 期间可见（`ghosts=1`）；即真实窗口已直接可见，Ghost 恢复动画在其上叠加播放。
3. **跨进程 minimize 复现**：同样由被注入 Hook 的 Python 进程调用 `ShowWindowAsync(hwnd, SW_MINIMIZE)`；daemon 正常输出 `ANIM kind=minimize pid=<python进程>`，窗口最终 `iconic=True/cloak=0`，确认最小化捕获链路跨进程可工作（当前负载下耗时偏大，不作性能结论）。
4. **句柄归因验证**：用现有只读探针 `handle_check_any.py`/`handle_types.py` 测量不同历史构建目录中的 daemon 可执行文件（每次启动后发送 WM_CLOSE 退出）：
   - 无托盘构建 `target/release/build/lumendockd/8936383a7a1dee14/out/lumendockd.exe`：`96` 句柄（无 `TRAY_ICON_OK`）；
   - 托盘提交（`8e844ac`）对应构建 `.../e3b79c59749a0158/out/lumendockd.exe`：`149` 句柄（有 `TRAY_ICON_OK`）；
   - 本轮优化前基线（`bin_baseline/lumendockd.exe`，同 `.../b4fe70baea377cef/out/lumendockd.exe`）：`149` 句柄；
   - 本轮最终 Release：空载启动 `145` 句柄；`resource_final` 空闲 145、post 尾段 155、active 峰值 163；`stress_1000` 全程 152。
5. **Hook UI 线程阻塞（T_hold）重算**：直接对 `runs/final_baseline/timeline.json` 与 `runs/final_opt/timeline.json` 的已存 `T0_hook_entry`/`T9_hook_orig_done` 求 `T9 - T0`：
   - 基线 minimize：p50/p95/max = **27.71 / 31.34 / 34.63 ms**；
   - 最终 optimize minimize：p50/p95/max = **43.43 / 54.50 / 64.25 ms**（gate_wait p50/p95 = 21.52 / 28.38 ms）；
   - restore：基线 5.25/7.02/7.08 ms，优化后 5.26/6.41/6.66 ms。
6. **原始证据复核**：`final_opt` 39 条 ANIM（19 minimize / 20 restore），全部 `frames=26/26 deg=0 dropped=0`，`steady_int` 13.86–13.89ms，restore `cache_hit=1`、minimize `cache_hit=0`；`final_opt_dpi_aware` 9 条全部 26/26、0 退化、0 丢帧；`stability_final` rapid 210 ops/183 anim/153 cancel、multi 20/20、faults 5 项 PASS；`crash_final_min/rest` 0.127s/0.183s；`stress_1000` 1000/1000、2002 anim、skip 0、185.9s；`resource_final` 数值与报告一致。

---

## 3. 本轮修改的关键风险点（审查结论）

1. **首帧 gate 把“消除空白间隙”的收益转化为 Hook UI 线程阻塞**：`wait_first_frame_or_busy` 上限 110ms，实测 minimize Hook 线程 `T0→T9` 中位 43.4ms / p95 54.5ms / max 64.3ms，超过 P0 文档的硬上限 50ms（目标 20ms）；Explorer/跨进程路径更直接违反 P0 的 Explorer Hook ≤5ms、>10ms 回退要求。
2. **跨进程 Hook 路径（任务栏/外部进程）**：`show_window_async_hook` 在调用方进程执行捕获、gate 与 restore cloak；`DwmSetWindowAttribute(DWMWA_CLOAK)` 跨进程被拒绝（E_ACCESSDENIED）但结果被忽略，`we_cloaked` 仍置 true，导致真实窗口立即可见、Ghost 恢复动画叠加。所有自动化测试均从 app 进程发 `WM_APP_*`/`WM_SYSCOMMAND`，未覆盖此路径。
3. **Restore 快照缓存身份键错误**：缓存以 `header.source_pid`（Hook 调用方进程 PID）绑定，而正常任务栏恢复的调用方是 Explorer（另一 PID），与本进程最小化时缓存的 PID 不同，必然缓存未命中并重新 `PrintWindow`；报告“Restore cache hit 100%”只对同进程 appmsg 测试成立。
4. **句柄预算**：最终 Release 空闲 145 / post 155 / active 峰值 163，超过 `docs/P0_PERFORMANCE_BUDGET.md` 的 `句柄 ≤ 120`。根因是 P0-3 之后托盘图标提交（`8e844ac`）引入约 +53 句柄，**非本轮动画改动引入**（HEAD 基线已是 149），但最终 Release 仍带入且报告未按 P0 阈值判 FAIL/豁免。
5. **资源证据的配置/时长不满足 P0 条件**：`resource_test.py` 启动参数无 `--inject-explorer --auto-inject`（与 `lumen-launch.exe` 默认启动不同），只测 20s idle / 18s post，不是 P0 要求的启动后 10 分钟 + 60s×1s，也没有测“最小化后缓存映射保留 120s”或 4K 窗口；且验收表把“资源/生命周期”记为 PASS。
6. **生命周期/回滚主体逻辑**：同进程路径的 gate 释放、取消、stale skip、rollback、daemon 崩溃看门狗、事件/映射 RAII 与无界等待检查未发现死锁或必然泄漏；AVX2 检测/回退、帧缓冲边界与绝对节拍实现正确。主要风险集中在跨进程路径、资源/阻塞预算和证据充分性。

---

## 4. 确认通过的项目及代码位置

| 项目 | 代码位置/证据 | 审查结论 |
|---|---|---|
| 共享抓图 DPI-unaware 修复 | `crates/capture/src/lib.rs:388-496`（UNAWARE 线程上下文逻辑尺寸抓图 `:428-468`、SSE2 双线性 `:341-377`、alpha 修复 `:162-227`、空图拒绝 `:193-195`）；`crates/daemon/src/capture.rs:28-70` | 通过：`capture_baseline.bmp` 35.0% alpha=0 → `capture_opt.bmp` 0 alpha=0/0 RGB 全零；DPI-aware 0 alpha=0（2815 个 RGB 全零像素为 0.3%，非透明） |
| 首帧 gate 释放与有界等待 | `crates/hook/src/lib.rs:282-300`、`:1021-1028`；`crates/daemon/src/render.rs:1066-1106`、`:1201-1207`、`:1276-1280`；`crates/daemon/src/daemon.rs:626-636`、`:912-934`、`:977-994` | 通过（同进程）：首帧 `UpdateLayeredWindow→ShowWindow→DwmFlush→SetEvent`；失败/取消/open_snapshot 失败/rollback 都补发 `first_frame`、`uncloak`、`done`；等待均有上界 |
| 取消/重复操作/多窗口隔离 | `crates/hook/src/lib.rs:181-245`（done 事件 60ms + yield ≤40ms）、`:1002-1007`、`:1049-1055`；`crates/daemon/src/daemon.rs:494-518`、`:936-959`、`:1025-1046`、`:1200-1237`；`render.rs:971-974`、`:1026`、`:1041-1049` | 通过（同进程）：rapid 210 ops/153 cancel、multi 20/20、stale skip+rollback、WorkerBusy/AnimBusy 隔离有原始日志支持；未发现重复 CloseHandle/死锁 |
| daemon 崩溃/异常回滚 | `crates/hook/src/lib.rs:697-751`（`wait_event_or_daemon` 监视 daemon 进程）、`:807-842`；`crates/daemon/src/daemon.rs:912-934`、`:1343-1359`；`render.rs:1238-1280` | 通过：crash min/rest 0.127s/0.183s；5 类注入故障后窗口状态/cloak/Ghost 正确（但故障断言完整性见 P2-3） |
| Restore 缓存正确性（同进程/安全边界） | `crates/daemon/src/daemon.rs:385-458`（`MappedSnapshot` Drop Unmap、`cache_matches` 校验 HWND/PID/ctime/DPI/rect/TTL）、`:1004`、`:1119-1131`、`:1238-1246` | 部分通过：同进程缓存命中 100%、不跨 HWND 误用、restore 消费后丢弃；但 PID 键语义错误见 P1-2，120s 保留映射预算见 P2-1 |
| 刷新率分频与绝对节拍 | `crates/daemon/src/render.rs:272-288`（45–80Hz 整数分频；144→k=2/72fps）、`:916-932`、`:1039-1116`（绝对 QPC 目标、提交窗口、晚提交按周期重锚）、`:1192-1211`（尾帧 DwmFlush、总时长修复） | 通过（144.01Hz 同进程）：39 条动画全部 26/26、0 degenerate、0 dropped、稳态间隔 13.86–13.89ms；高负载/刷新率切换限制见 P3-2 |
| 定时器取消与降级 | `render.rs:183-265`（高精度 waitable timer、`WaitForMultipleObjects([timer,cancel])`、无 timer 时 0.05–1ms 分段 sleep） | 部分通过：取消有界；但 `SetWaitableTimer` 失败后的热循环见 P3-1 |
| 光栅/AVX2 安全与 buffer | `render.rs:349-509`（对齐/长度/尺寸校验）、`:511-515`（运行时 `is_x86_feature_detected!("avx2")`）、`:522-654`（AVX2 与标量同序）、`:658-714`（bbox/clear）、`:725-801`（复用 grid、首帧全清、后续并集清）；单测 `render_sequences_byte_identical_to_full_clear_reference`、`raster_edge_precompute_matches_reference_all_cases` | 通过：有运行时 CPU 特性检测和标量回退；边界检查完整；首帧 `dst.fill(0)` 消除未初始化区域；现存报告记录 21 passed + 2 ignored |
| 几何端点/对称性 | `crates/geometry/src/lib.rs:98-163`（`warp_grid_into`、`lamp_p_max`、上下目标镜像）、`:317-339` 单测；`visual_motion_profile.csv` | 通过：`p_max=0.99687`，首尾 28.5×4.0px 条，Min/Restore 对称，26 帧全部非退化 |
| DPI 线程上下文时机 | `crates/hook/src/lib.rs:306-328`（hook 入口 PMv2 guard）、`crates/capture/src/lib.rs:135-157`（UNAWARE 读取逻辑 rect）、`:425-468`（UNAWARE 抓取并恢复原上下文）；`crates/daemon/src/daemon.rs:1364`（主线程启动前 PMv2） | 通过（125% 实测）：DPI-unaware 1207×841 与 PMv2-aware 1209×842 抓图均正确；多显示器/混合 DPI 未验证 |
| Windhawk 设计借鉴（职责分离） | `docs/WINDHAWK_INTERACTION_AND_ANIMATION_RESEARCH.md`；`render.rs:1066-1106`（仅首帧 `DwmFlush` + 事件释放）、`:1039-1045`/`:1192-1198`（后续帧提交窗口、尾帧同步）；`daemon.rs:440-458`/`:1119-1131`（Restore 缓存）；`hook/src/lib.rs:707-745` + `daemon.rs:912-934`（同进程 cloak/回滚）；`render.rs`（CPU 路线维持 GPU NO-GO） | 通过（同进程）：首帧呈现后放行最小化、首帧与后续节拍职责分离、按刷新率安排节拍、Restore 缓存、DWM cloak/回滚均已落实到本架构；跨进程 cloak 例外见 P1-1 |

---

## 5. 发现的缺陷及严重程度

### P1-1（阻塞）跨进程 restore 无法 cloak，真实窗口在 Ghost 恢复动画期间可见

- **类型**：既有候选基线缺陷（本轮未引入，但最终 Release 带入；不在既有报告披露范围）。
- **位置**：
  - `crates/hook/src/lib.rs:334-342` `set_attr_u32()` 丢弃 `DwmSetWindowAttribute` 返回的 HRESULT；
  - `crates/hook/src/lib.rs:1036-1063` `do_restore_before_original()` 在 `:1058-1061` 调用 `set_attr_u32(hwnd, DWMWA_CLOAK, 1)` 后**无条件** `we_cloaked = true`，未检查返回码或回读 `DWMWA_CLOAKED`；
  - `crates/hook/src/lib.rs:1152-1185` `show_window_async_hook()`（注释明确跨进程 Explorer/taskbar 调用）；`:707-710` 代码自身也注明跨进程设置 `DWMWA_CLOAK` 返回 `E_ACCESSDENIED`；
  - `crates/launcher/src/main.rs:26-29` 默认以 `daemon --inject-explorer --auto-inject` 启动，Explorer 必然加载 Hook。
- **触发条件**：任何由非窗口所属进程处理的 restore 入口，例如 Explorer 任务栏点击（Explorer 调用 `ShowWindowAsync` 被 Explorer 进程内 Hook 拦截）、外部工具/脚本对窗口调用 `ShowWindow`/`ShowWindowAsync`。
- **实测证据**：
  - `DwmSetWindowAttribute(hwnd, 13, 1)` 跨进程实测返回 `0x80070005`（E_ACCESSDENIED），清除同样失败；
  - 用 Hook DLL 注入外部调用进程并执行 `ShowWindowAsync(hwnd, SW_RESTORE)` 实测：真实窗口 `visible=True, cloak=0` 从首个采样点即成立，Ghost 在 60–300ms 期间可见（叠加在已可见的真实窗口上）；daemon 记录 `pid=<调用方进程>`。
- **影响**：主要任务栏恢复路径不会隐藏真实窗口，Ghost 恢复动画与真实窗口同时显示（视觉重复/跳变），破坏本轮“Restore 从任务栏平滑展开、无闪烁/跳变”的核心验收目标；不会导致窗口永久隐藏（因为 cloak 从未成功），但属于主要用户流程缺陷。
- **修复方向（不实施）**：检查 `DwmSetWindowAttribute(DWMWA_CLOAK)` 结果并回读校验；跨进程无法 cloak 时应在 `do_restore_before_original` 中放弃动画并回退原生（复位 transitions 并返回 `None`），或由窗口所属进程的 Hook 通过 IPC 执行 cloak；禁止在失败时置 `we_cloaked=true`。同时为任务栏/跨进程路径增加自动化测试。

### P1-2（阻塞/与 P1-1 叠加）Restore 缓存用 Hook 调用方 PID 作为身份键，跨进程恢复必然缓存未命中

- **类型**：本轮引入的缓存设计缺陷（`SnapshotCache` 与 `cache_matches` 为本轮新增/改造）。
- **位置**：`crates/hook/src/lib.rs:865`、`:894`（`header.source_pid = GetCurrentProcessId()`，即 Hook 调用方进程，不是目标窗口所属进程）；`crates/daemon/src/daemon.rs:440-458` `cache_matches()` 比较 `c.pid != header.source_pid`；`crates/daemon/src/daemon.rs:460-492` `store_minimize_cache()` 存 `pid = header.source_pid`；`:1119-1135` 缓存不匹配即丢弃并 `capture_window_auto` 重新抓图。
- **触发条件**：最小化与恢复分别由不同进程触发。典型：应用自身或 Explorer Hook 最小化（`pid=A`），随后 Explorer Hook 恢复（`pid=Explorer`），或反之。
- **实测证据**：跨进程 restore 复现中 daemon 输出 `capture_ms=54.25 cache_hit=0`（同进程 `final_opt` restore 全部 `cache_hit=1`、`capture_ms=0`）。
- **影响**：任务栏恢复路径每次都额外执行一次 `PrintWindow` 抓图（实测 p50 级额外 15–55ms，视负载），与报告“Restore cache 命中 100% / 0 次 recapture”的结论不符；并增加窗口已恢复但 Ghost 未出现的空档。不会用错快照。
- **修复方向（不实施）**：缓存身份应记录目标窗口实际所属进程的 PID/创建时间（`win::get_window_pid(hwnd)` + `win::get_process_creation_time`），而不是 Hook 调用方 `source_pid`；`header.source_pid` 仅保留用于追踪/事件命名；同步补充跨进程测试。

### P1-3（阻塞，预算违规）Hook minimise `T_hold` 超过 P0 硬上限；Explorer Hook 路径远超 ≤5ms/10ms 预算

- **类型**：本轮首帧 gate 引入的 UI 线程阻塞预算回归（Explorer 路径的同步抓图/首帧等待为既有设计，本轮 gate 进一步放大）。
- **位置与预算**：
  - `docs/P0_PERFORMANCE_BUDGET.md:77`：用户目标应用自身最小化 `T_hold ≤20ms，硬上限 50ms`；`>50ms 仍无首帧 ack → 放行原始最小化`；
  - `docs/P0_PERFORMANCE_BUDGET.md:78,86`：Explorer Hook `T_hold ≤5ms`，`>10ms 立即放行并回退`，明确禁止在 Explorer Hook 内做 `PrintWindow`/UIA/首帧等待；
  - `crates/hook/src/lib.rs:61` `FIRST_FRAME_WAIT_MS=110`，`:282-300` `wait_first_frame_or_busy`，`:1021-1028` 在 `do_minimize_before_original` 中于 orig minimize 前等待；`show_window_async_hook:1163-1168` 同样调用该路径（跨进程调用方线程）。
- **实测证据（原始 `timeline.json` 重算，同一 QPC 轴）**：
  - 优化后 minimize Hook 线程 `T0→T9`：p50 **43.43ms**、p95 **54.50ms**、max **64.25ms**（基线 27.71 / 31.34 / 34.63ms）；gate 自身 p50/p95 = 21.52 / 28.38ms；捕获本身 p50/p95 = 16.78 / 20.81ms。
  - 优化后 restore `T0→T9` 5.26 / 6.41 / 6.66ms（与基线接近）。
- **影响**：即便动画首帧空白被消除，minimize 时应用 UI 线程阻塞中位 43ms、p95/max 超过 50ms 硬上限；慢启动/高负载下 gate 上限 110ms + 抓图 20ms 可达 ~130ms。任务栏/Explorer 路径若使用 `ShowWindowAsync`，调用方是 Explorer UI 线程，阻塞幅度同样在 40ms 量级，直接违反 P0 的 5ms/10ms 条件。报告将“minimize 响应接近 40–50ms”描述为残余限制，但未对照 P0 硬预算、未披露 p95/max 超限。
- **修复方向（不实施）**：将首帧 gate 纳入 `T_hold ≤50ms` 硬上限（例如按剩余预算动态截断 gate，捕获慢时立即回退）；不能在 Explorer Hook 线程执行 `PrintWindow`/首帧等待（应回退原生，或由目标进程 Hook 处理）；若无法满足，需人工正式修订 P0 预算并重新验收，不能以“有界 110ms”视作达标。

### P1-4（阻塞预算/需人工豁免）句柄数超过 P0 `≤120` 预算，且非本轮动画改动引入

- **类型**：既有候选基线回归（P0-3 之后的托盘图标提交 `8e844ac` 引入），非本轮动画改动。
- **证据**：
  - `docs/P0_PERFORMANCE_BUDGET.md:31,66` 明确 `句柄 ≤120`（空闲稳态）；`docs/P2_C_P0_3_FINAL_DELIVERY_REPORT.md` 历史 P0-3 冻结值 109；
  - 最终 Release：空载空闲 `145`（`resource_final.idle.handles_max=145`，20s 全程恒 145）、动画后 `post.handles_max=157`、post 末 3s `155`、`active.handles_max=163`；
  - 归因测量：无托盘构建 96 句柄（无 `TRAY_ICON_OK`）→ 托盘构建 `e3b79c59749a0158`（`8e844ac`）149 句柄（有 `TRAY_ICON_OK`）→ 本轮基线 `b4fe70baea377cef`/`bin_baseline` 149 句柄 → 最终优化 Release 145 句柄；1000 轮压力恒 152（无增长/无泄漏）。
- **影响**：不构成泄漏或稳定性问题（句柄恒定、无随轮次增长、线程 5–6≤6、内存/CPU 在预算内），但**按 P0 文档字面标准是明确的硬预算未达标**；且历史 P0-3 报告 109 是建立在无托盘构建上，本轮资源测试未覆盖 `lumen-launch` 默认的 `--inject-explorer --auto-inject` 配置。
- **是否构成放行阻塞**：**在未取得人工对 ≤120 预算的正式修订/豁免前，构成放行阻塞**；不能把“无增长”当作预算 PASS。若审核方明确将托盘图标导致的 145–163 句柄作为可接受基线并修订 P0 预算，则此项可降级为非阻塞（但必须在文档中记录豁免）。

### P2-1（重要证据缺口）资源采样配置/时长不满足 P0 验收条件，且未测量真实 launcher 配置与最小化缓存保留

- **位置**：`scripts/resource_test.py:88-90` 仅以 `daemon --duration-ms ... --tiles ... --inject-pid <testapp> --hook-dll ...` 启动，无 `--inject-explorer --auto-inject`；`:113,120-121` 仅 `idle_s=20`、`post_s=18`；`docs/P0_PERFORMANCE_BUDGET.md:61-66` 要求启动完成（含 Explorer Hook）后等待 10 分钟，再采样 60s×1s。
- **影响**：当前 `resource_final` 证明的是“无 Explorer Hook、无 auto-inject worker、20s 空闲/18s 动画后”的资源；无法代表 `lumen-launch.exe` 默认启动（多 1 个 `lumen-auto-inject` 常驻线程、`SetWinEventHook`、UIA 预热触发、Explorer/多应用注入）的真实空闲/动画资源；也没有测“窗口最小化后 120s 内快照映射（4K 窗口可达 ~33MB section）保留”的内存/句柄占用。最终验收报告仍把“资源/生命周期”判为 PASS，依据不足。

### P2-2（重要测试覆盖缺口）所有自动化测试均未覆盖跨进程 restore/taskbar 路径

- **位置**：`scripts/anim_timeline_test.py:279,347-360`（trigger 仅 `appmsg`/`syscommand`，都是向 app 自己的窗口 PostMessage）；`scripts/anim_stability_test.py:177-181`、`scripts/anim_stress_1000.py:160-200`、`scripts/anim_screen_probe.py`、`anim_blank_probe.py`、`anim_keyframes.py` 均通过 app 进程消息触发；`stability` multi 模式 3 个 test-app 也全部是各自进程内的 `WM_APP_*`。
- **影响**：P1-1、P1-2 两个直接面向真实任务栏恢复流程的缺陷被完整遗漏；报告却声称“Restore 无明显跳帧/黑屏、cache 100%、可用于 VM 实测”，测试证据不能支撑任务栏路径。需新增由外部进程（被注入 Hook 的调用方）执行 `ShowWindowAsync`/真实任务栏点击的用例。

### P2-3（测试断言不完整）部分故障注入用例未断言故障实际发生

- **位置**：`scripts/anim_stability_test.py:445-455` `min_snapshot_fail` 只检查窗口状态，不断言最小化未产生 `ANIM` / 未出现捕获日志；`:494-502` `uia_timeout`、`:504-512` `helper_exit` 只检查状态，不断言 `UIA_HELPER_FAIL ... reason=timeout` / `exit_nonzero`；仅 `ghost_create_fail`（`:485-492`）与 `restore_snapshot_fail`（日志实测有 `restore capture error`）有明确日志验证。
- **证据现状**：本次 `stability_final` 的运行日志确实显示 `UIA_HELPER_FAIL ... reason=timeout ... exit=Some(57005)`、`reason=exit_nonzero exit=Some(7)`，且 `min_snapshot_fail` 日志仅出现 restore 的 `ANIM`（无 minimize `ANIM`），所以**当前这次运行的故障确实被触发**；但若未来注入失效，测试仍可能通过，属于回归防护缺口。

### P2-4（证据可复现性）基线二进制无法从仓库 HEAD/当前 diff 重建

- **位置**：`target/p2_animation_final_evidence/bin_baseline/*`（`lumendockd.exe` 520192 字节，hash `e91b65...`、`lumen_hook.dll` `abfc06...` 等）；`git show HEAD:crates/daemon/src/render.rs` 与 `HEAD:crates/hook/src/lib.rs` 均不包含基线运行日志中的 `RFRAME`/`RTRACE`/`HOOKTRACE` 埋点；证据目录无基线源码补丁、构建日志或源码快照。
- **影响**：A/B 基线数值只能依赖留存的二进制与 trace，无法按文档命令重放验证“基线源码行为与优化前一致”；不影响最终二进制哈希一致性，但属于证据链可复现性缺口（应在后续保存基线补丁/提交哈希或构建快照）。

### P2-5（证据卫生）最终证据目录混有前一轮旧帧

- **位置**：`target/p2_animation_final_evidence/runs/screen_opt_final/frames/` 共 31 个 PNG，其中 14 个（03:40:14–16，`min_00_window_0015ms.png` 等）为更早一轮遗留，最终一轮为 03:42:48–49 的 14 个；`runs/keyframes_opt/frames/` 共 18 个 PNG，其中 8 个（03:39:53–54，如 `minimize_1_at_124ms.png`、`restore_0_at_18ms.png`）为旧轮遗留，最终轮 03:42:17–19 为 10 个。报告引用的文件名均为最终轮名称，且 manifest 全部收录，但目录级旧帧会使人工复核/自动比对产生混淆；脚本未清理输出目录。

### P3（次要问题，不单独构成阻塞）

- **P3-1 定时器失败热循环**：`crates/daemon/src/render.rs:213-232` 中 `SetWaitableTimer` 返回 0 时 `wait_ms_or_cancel` 直接返回 `is_cancel_signaled`（通常 false），`wait_until_qpc`（`:240-265`）会立即再次循环；若定时器持续失败，将忙等到目标时刻而非分段 sleep/回退。无错误日志。
- **P3-2 刷新率仅动画开始时读取一次**：`render.rs:916-919` 仅在 `render_genie` 入口取 `composition_refresh_hz()`；动画期间显示器刷新率/显示器切换不会重新分频；多显示器仅按全局 `DwmGetCompositionTimingInfo` 而非目标显示器刷新率（多屏/刷新率变化均已标 NOT VERIFIED）。
- **P3-3 快照节大小校验不足**：`daemon.rs:582-598` 校验 `stride >= width*4` 与像素数上限，但未校验 `stride * height` 不超过实际映射 section 大小（当前 section 由同源 Hook 创建，风险有限；若同名 section 被外部进程创建则可能越界读）。
- **P3-4 多处 Win32 返回码被忽略**：除 P1-1 的 `DwmSetWindowAttribute` 外，`render.rs:908` `SelectObject`、`:1261-1263` `DestroyWindow`、`:1067-1069` `ShowWindow` 等结果未检查（异常时可能静默留下错误状态，概率低）。
- **P3-5 Hook 常驻轮询与旧进程句柄**：`crates/hook/src/lib.rs:1361-1411` 的 `init_thread` 在每个被注入进程中每 300ms `FindWindowW` 轮询（既有无条件线程），daemon 退出后仍永久循环；`DAEMON_PROC` 旧句柄在 daemon 更新时故意不关闭（`:1398-1400`），每次 daemon 重启每个已注入进程泄漏 1 个句柄。非本轮引入，但与 P0“无周期 <1s 轮询”/长期资源约束存在张力。
- **P3-6 报告局部数值/措辞**：`docs/P2_ANIMATION_STUTTER_ROOT_CAUSE_REPORT.md` 多处称 Hook `PrintWindow` 10–14ms/10–15ms，最终 `capture-test` p50 13.55–13.99ms、p95 15.66ms，`final_opt` minimize 路径捕获 p50 16.78ms/p95 20.81ms，应统一为实测值；验收表“DPI-aware 0 透明/0 空像素”中 `capture_opt_dpi_aware.bmp` 实测有 2,815 个 RGB 全零像素（0.3%），alpha=0 为 0，措辞应区分透明与 RGB 黑色。
- **P3-7 120s 映射缓存内存未计入预算**：`daemon.rs:385-405,460-492` 将最小化快照（section 视图）保留至 restore 或被 10s 超时检查淘汰（120s TTL）；4K 窗口约 33MB section/pagefile 在窗口保持最小化期间最多保留 ~120s，`resource_final` 只在 restore 后采样，未覆盖此阶段；P0 文档要求快照缓存默认 0、若保留须限量并计入预算。

---

## 6. 报告与原始证据不一致 / 证据不足之处

| 报告声明 | 原始证据/审查发现 | 判定 |
|---|---|---|
| `P2_ANIMATION_FINAL_ACCEPTANCE_REPORT.md` §1 表“资源/生命周期：句柄 157→155、线程 6→5、private 1.9MB 级稳定 … **PASS**” | `resource_final` 为空闲 145 / post 155 / active 峰值 163，P0 文档 `句柄 ≤120`；测试只跑 20s idle/18s post，未用 `--inject-explorer --auto-inject` | 不一致/不充分：缺少预算行，不能据此给资源 PASS |
| §7/问题 5/8：“Restore cache 命中 100%（0 次 recapture）”；“真实屏幕/VM 测试任务栏点击恢复” | 同进程 `final_opt` 确实 100%，但跨进程 restore 复现 `cache_hit=0`、`capture_ms=54.25`；测试全部 appmsg/syscommand | 结论仅限同进程测试路径，任务栏路径不成立 |
| 根因报告/验收：“Hook PrintWindow ~10–15ms 仍在 UI 线程；gate 有界 110ms，慢冷启动 minimize 响应仍可能接近 40–50ms” | 最终 `final_opt` Hook `T0→T9` p50 43.43 / p95 54.50 / max 64.25ms，超过 P0 硬上限 50ms；未提 Explorer 5ms/10ms 预算；未把 `T_hold` 列入预算表 | 漏报预算超限，且 40–50ms 低估 p95/max |
| 稳定性报告：“若以 109 为硬预算，本轮未达标，需单独对账” | P0 文档硬门槛是 `≤120`（不是 109）；实际 145/155/163 连 120 都未达；且报告仍将本轮整体描述为资源 PASS | 表述弱化；应按 P0 预算判未达标/待豁免 |
| 压力/stability/故障“全部 PASS” | 压力 1000 轮 JSON、stability rapid/multi/faults 原始日志确实支持（`final_opt` 39 条、26/26、0 dropped；fault 日志有真实注入痕迹）；但 `min_snapshot_fail`、`uia_timeout`、`helper_exit` 脚本断言缺失（当前运行日志支持结果） | 数值 PASS 与证据一致；断言完整性不足（P2-3） |
| 基线 A/B 基线二进制 | `bin_baseline` 二进制含 `RFRAME/RTRACE/HOOKTRACE` 埋点，HEAD 源码无此埋点；无基线源码补丁/构建日志，无法从仓库重建 | 证据不可复现（P2-4） |
| 视觉/关键帧目录 | `screen_opt_final/frames` 31 个 PNG 中 14 个来自 03:40 旧轮；`keyframes_opt/frames` 18 个中 8 个来自 03:39 旧轮；报告引用最终文件名但目录混有旧物 | 证据卫生问题（P2-5） |
| manifest/哈希/数值 | `final_binaries` 5 个哈希、318 个证据文件哈希全部一致；5 份报告 hash 与 manifest 一致；`final_opt`/stability/stress/resource 主要数值与报告一致 | 通过（除上述语义/预算/路径范围问题） |

其他补充：
- `manifest.json` 的 `git_status_porcelain` 记录了 27 行（含 5 份报告/8 脚本/新 crate），与当前 `git status` 一致；本报告未纳入 manifest。
- `final_opt` 文档中 `steady_int` 最小 13.86ms（round 显示），报告统一写 13.89ms 属于四舍五入；`ab_summary` p50/p95/max 均 13.89，可接受。
- `resource_final` 中 `anim_lines` 4 条（`anim_events=5`，首条 minimize 冷 UIA `target_unresolved` 跳过），`total_ms` 为正（360.82/360.09/359.64/368.71），确认 tracing 关闭时负 `total_ms` 修复有效；报告未单独记录该次 seq1 skip，但与 `final_opt` 第 1 轮冷缓存 skip 一致。

---

## 7. 句柄预算差异是否构成放行阻塞

**结论：按现行 `docs/P0_PERFORMANCE_BUDGET.md`（`句柄 ≤120`）字面标准，构成放行阻塞；除非审核方正式修订/豁免该预算。**

依据：
1. P0 文档两处明确空闲稳态 `句柄 ≤120`（`:31`、`:66`）；历史 P0-3 将隔离 UIA helper 后 60s idle 109 作为达标依据。
2. 当前最终 Release 实测空闲 145（`resource_final.idle.handles_max`，空载探针 145）、动画后 155、动画中峰值 163；1000 轮恒定 152、无增长，说明**不是泄漏**，但数值本身超预算 25–43。
3. 归因：非本轮动画改动；P0-3 后 `8e844ac` 托盘图标提交把空载 daemon 从 96 带到 149 句柄（当前基线 `b4fe...`/`bin_baseline` 亦为 149）；本轮最终 Release 为 145，未进一步恶化。
4. 同时，本轮 `resource_test.py` 没有使用 `lumen-launch.exe` 默认的 `--inject-explorer --auto-inject`，也未做 P0 要求的 10 分钟空闲 + 60s 采样；真实部署配置下句柄/线程峰值未被测量，因此目前无法证明生产配置满足 ≤120。
5. 放行判断：如果目标仅是“发现动画回归”，句柄差异不阻止功能测试；但作为“最终交付 / P0 预算验收”，它必须被修复（例如排查/裁剪托盘引入的句柄）或由人工明确记录预算豁免后，才可宣称 entirely PASS。至少不应在验收表里将资源项直接标 PASS。

---

## 8. 是否适合交付给用户进行 Windows 虚拟机实测

**当前 Release 不具备直接交付 VM 做正式动画验收的条件（FAIL）；修正以下阻塞项后可以进入 VM 实测：**

1. **必改 P1-1**：修复跨进程 restore 的 `DWMWA_CLOAK` 失败处理（检查 HRESULT/回读；不能 cloak 时安全回退原生，或经窗口所属进程 IPC 完成 cloak），否则任务栏恢复动画与真实窗口叠加显示。
2. **必改 P1-2**：Restore 缓存身份改为目标窗口所属进程（PID + 创建时间），确保任务栏恢复路径也能命中最小化快照，避免每次恢复额外 `PrintWindow`。
3. **必改或明确豁免 P1-3**：将 Hook minimize `T_hold` 纳入 P0 硬上限（实测 p95 54.5ms / max 64.3ms 已超 50ms；Explorer 路径更远超 5ms/10ms）；不得在 Explorer Hook 线程做捕获/首帧等待；若产品决定放宽预算，需书面修订并重新标注验收。
4. **必改或明确豁免 P1-4**：解决或正式豁免句柄 ≤120；至少用 `lumen-launch` 默认 `--inject-explorer --auto-inject` 配置完成 P0 要求的 10min idle + 60s 采样，记录真实句柄/线程/内存。
5. **建议同步补齐（不单独阻塞功能，但影响证据可信度）**：跨进程/任务栏自动化用例（覆盖 `ShowWindowAsync` restore 与缓存）；fault 用例增加注入命中日志断言；保存基线源码补丁/构建记录；清理/隔离 `screen_opt_final/frames` 与 `keyframes_opt/frames` 中旧轮帧；把 120s 映射缓存保留内存纳入资源说明。

在完成上述 1–4 项（或取得明确人工预算豁免并更新报告）之前，建议不要将当前 `bin_final` 作为“动画体验终验版”交付 VM；若仅用于复现/探索性 VM 测试，应明确告知测试者已知任务栏恢复 cloak/cache 缺陷和 Hook UI 阻塞超预算问题，避免把环境/既有缺陷误判为新问题。

---

## 9. 最终结论

**FAIL** — 存在需要先修复（或取得明确人工预算豁免）的阻塞问题：

- **P1-1**：跨进程 restore 无法 cloak 真实窗口（`DwmSetWindowAttribute` E_ACCESSDENIED 被忽略，任务栏/Explorer 恢复路径视觉叠加）；
- **P1-2**：Restore 快照缓存按 Hook 调用方 PID 绑定，跨进程 restore 必然缓存未命中并重新抓图；
- **P1-3**：minimize Hook `T_hold` 实测 p50/p95/max 43.43/54.50/64.25ms，超过 P0 硬上限 50ms（目标 20ms），Explorer 路径亦违反 ≤5ms/10ms；
- **P1-4**：最终 Release 句柄 145/155/163 超过 P0 `≤120`（既有托盘提交引入，非本轮改动，但未获豁免且资源测试配置不符 P0）。

本审查未修改任何源码、测试、既有报告、配置或历史证据；未 commit/push。等待下一轮修复指令。
