# P1 集中修复验收报告（供独立只读复审）

> 本文件不是独立审查结论，不自行宣称最终 PASS。所有结论均基于当前工作区真实代码、真实 Release 构建与本轮原始证据；等待独立复审。

## 1. 审查基线

| 项目 | 值 |
|---|---|
| 分支 | `main` |
| HEAD | `ce7389280d058c34311cac5ed3e2f88bb469937a` |
| 工作区 | 保留上一轮优化未提交改动 + 本轮 P1 修改/新增证据/报告；未 commit、未 push、未 reset/checkout/stash/clean |
| 基线报告 | `docs/P2_ANIMATION_INDEPENDENT_REVIEW.md`（FAIL） |
| 证据目录 | `target/p1_cross_process_final_evidence/`（`manifest.json` 记录文件哈希、二进制哈希、源码/报告哈希、git 状态） |
| 环境 | Windows 11 build 26300 x64，12 逻辑核，1920×1080@180Hz，96 DPI，底部任务栏（`env_info.json`）；宿主环境，不是 VM 验收 |

## 2. 四项独立结论

| 问题 | 判定 | 依据摘要 |
|---|---|---|
| P1-1 跨进程 Restore cloak | **CONDITIONAL PASS** | DWM cloak 写入改为 HRESULT + 回读验证，仅成功才维护 we_cloaked；跨进程 caller 明确原生回退，不创建 Ghost；同进程成功/失败、外部 ShowWindowAsync/ShowWindow、daemon 不可用、快速连续、Restore 中销毁等自动化通过；**真实 Explorer 任务栏恢复 NOT VERIFIED**（需人工/VM，见第 6 节） |
| P1-2 Restore 缓存身份 | **CONDITIONAL PASS** | 缓存身份改为 `target_pid + target_create_time + window_generation + HWND/DPI/rect/TTL`，完全忽略 caller PID；单元测试证明改变 `source_pid` 仍 hit、各失效原因精确；同进程/同 PID 多窗口/双进程交错/TTL 过期/预最小化/daemon 重启均通过；**真实 Explorer 未验证；跨进程 Restore 按安全策略原生降级，故跨进程缓存命中未端到端启用；数值 HWND 重用本机不可强制复现（单元测试覆盖同 HWND generation 重置）** |
| P1-3 Hook 延迟预算 | **CONDITIONAL PASS** | Minimize T0→T9 p50/p95/max = **29.94 / 33.61 / 34.10 ms**（全部 20 次 ≤50ms，20/20 首帧动画、0 fallback、0 cancel；目标 20ms 未达成）；Restore T0→T9 p50/p95/max = 13.62 / 15.00 / 15.08 ms（全部 ≤20ms 目标）；外部跨进程 Hook 增加开销 0.07–0.43ms（≤5ms）；gate 28ms 超时回退 total_hold=36.9ms、取消清理验证通过；**真实 Explorer 路径 NOT VERIFIED** |
| P1-4 句柄预算 | **FAIL（P0 字面 ≤120 未满足）** | 已用正式 `lumen-launch.exe` 默认 `--inject-explorer --auto-inject` 完成 10 分钟 clean idle + 60s 采样 + 6 轮记录动画（+1 轮未计分 warm-up）+ post/final；真实句柄归属显示托盘 `Shell_NotifyIconW` 带来约 +36 系统/ETW 句柄，带托盘稳态 idle 145（启动 147 瞬态后 60–600s 恒定，growth -2）、动画峰值 170（短暂瞬态）、post/final 152，>120 主要来自托盘/窗口 OS 加载与 ETW 注册；本轮修复 Hook DAEMON_PROC 旧句柄泄漏与托盘 WIC 句柄（简单空载 143→140），无逐动画泄漏；未改 P0 文档、未删托盘；建议按报告修订预算口径或明确豁免，等待人工决定 |

**结论：** 四项中 P1-1/P1-2/P1-3 在已自动化范围修复并通过，真实 Explorer 任务栏与 VM/视觉人工项仍为 NOT VERIFIED；P1-4 字面预算未达标（FAIL），已提供真实归属与预算修订建议。**因此本轮不能宣称最终 PASS / 动画体验终验通过**，但代码、构建、证据与报告已具备进入独立只读复审和后续人工/VM 验证的条件。

## 3. 修改文件（本轮 P1）

| 文件 | 内容 |
|---|---|
| `crates/protocol/src/lib.rs` | `PROTOCOL_VERSION=2`；`SnapshotHeader` 新增 `target_pid/target_tid/target_create_time/window_generation` |
| `crates/capture/src/lib.rs` | `CaptureInfo` 新增 `printwindow_ms/postprocess_ms/total_ms` 并测量 |
| `crates/hook/src/lib.rs` | cloak HRESULT/回读验证；caller/target 身份与角色；跨进程原生回退；失败清理；gate deadline 28ms 绝对截止/取消预算/高精度定时器；DAEMON_PROC 重复/关闭；诊断 HOOKTRACE；测试故障 cloak_fail；测试窗口后缀 |
| `crates/daemon/src/daemon.rs` | 缓存身份 `target_pid/create_time/window_generation` 与明确 miss 原因；target_for 目标校验；ANIM/DEVENT 诊断字段；托盘 BMP 资源；测试环境 TTL/worker delay；快照缓存身份单元测试 |
| `crates/daemon/src/render.rs` | 首帧信号提前到 ShowWindow 后（DwmFlush 前）；identity 首帧快速栅格化；取消检查；wait_ms_or_cancel 退避 |
| `crates/daemon/icon.rc`、`crates/daemon/build.rs`、`assets/logo/genie-tray.ico` | 托盘/窗口类使用 BMP-only ICO 资源 ID 2，增加 rerun-if-changed |
| `crates/test-app/src/main.rs` | 仅测试：`LUMEN_TEST_APP_SECOND` 同进程第二窗口、`WM_APP_RECREATE` 销毁重建窗口 |
| `scripts/anim_cross_process_test.py` | 新增跨进程/缓存/lifecycle/故障回归 18 场景 + 真实 Explorer NOT VERIFIED 记录 |
| `scripts/xproc_caller.py` | 新增外部调用方 helper（ShowWindowAsync/ShowWindow，记录 caller PID 与 QPC call_ms） |
| `scripts/handle_attribution.py` | 新增句柄枚举/类型映射/GUI/窗口统计库与 CLI |
| `scripts/resource_formal_test.py` | 新增正式 launcher 10 分钟 idle + 60s 采样 + 动画峰值 + post/final 脚本 |
| `docs/P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md` | P1-1/P1-2 修复与证据 |
| `docs/P1_HOOK_LATENCY_BUDGET_REPORT.md` | P1-3 修复与性能数据 |
| `docs/P1_HANDLE_BUDGET_REMEDIATION_REPORT.md` | P1-4 句柄归属、正式测试、预算建议 |

上一轮未提交修改（如 `Cargo.toml/lock`、`crates/daemon/Cargo.toml`、`crates/daemon/src/capture.rs`、`crates/geometry`、`crates/uia-helper`、既有脚本/报告等）均原样保留，未回退或覆盖。既有 `docs/P0_PERFORMANCE_BUDGET.md` 与所有旧报告/历史证据未修改。

## 4. 构建、静态检查与单元测试

日志：`target/p1_cross_process_final_evidence/build_checks.txt`

| 检查 | 命令 | 结果 |
|---|---|---|
| Rust fmt | `cargo fmt --all -- --check` | exit 0 |
| Clippy | `cargo clippy --workspace --all-targets -- -D warnings` | exit 0，无 warning |
| 单元/集成测试 | `cargo test --workspace` | exit 0；共 **57 passed / 0 failed / 2 ignored**（ignored 为计时基准）；其中 daemon 22 passed / 2 ignored（含新增 snapshot cache 身份测试）、capture 6、geometry 7、uia-helper 10、uia-helper 集成 8、uia-helper-protocol 4 |
| Release 构建 | `cargo build --release --workspace` | exit 0 |

## 5. 自动化测试汇总

### 5.1 跨进程/缓存/lifecycle 回归（`scripts/anim_cross_process_test.py`）

- 最终运行：18/18 scenarios PASS，overall_ok=True；真实 Explorer taskbar = NOT_VERIFIED；原始 `cross_process/cross_process.json` 与各场景 `trace.log`。
- 覆盖清单与结果：见 `docs/P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md` 第 2/3 节及 `cross_process.json` `results[].checks`。所有自动化场景断言：
  - Hook 命中（HOOKTRACE）；caller_pid 与 target_pid；目标 HWND；缓存 hit/miss 原因；失败路径原生回退；最终可见/cloak=0/无永久隐藏/无 Ghost 残留。
- 真实 Explorer 任务栏覆盖：**NOT VERIFIED**（第 6 节人工步骤）。
- 数值 HWND 重用：**NOT VERIFIED**（本机 HWND 分配器不重用；单元测试 + 同 PID 销毁重建覆盖身份失效路径）。

### 5.2 延迟 20 cycles

- 最终运行 `latency_final_20cycles/timeline.json`：Minimize T0→T9 p50/p95/max = 29.94 / 33.61 / 34.10 ms（20 次，全部动画首帧命中，animated=20/20，cancelled=0，fallback=0，states_ok=true）；Restore = 13.62 / 15.00 / 15.08 ms（cache_hit=20/20）；详见 `docs/P1_HOOK_LATENCY_BUDGET_REPORT.md` 与 trace.log。
- gate timeout（daemon delay 220ms）：`total_hold_ms=36.9`，decision=native_fallback reason=gate_timeout，daemon cancelled=1、无 Ghost、后续 Restore 正常。

### 5.3 既有故障/崩溃回归

- 最终构建（`lumen_hook.dll` `e04421a5…`）上重跑。Stability faults（`stability_faults/stability.json`）：`min_snapshot_fail` / `restore_snapshot_fail` / `ghost_create_fail` / `uia_timeout` / `helper_exit` 5/5 全部 PASS（overall ok=true、errors=[]、ghosts=0、窗口最终状态正确；其中 restore_snapshot_fail 日志命中 `injected snapshot_fail`、ghost_create_fail 命中 `injected ghost_create_fail`、uia_timeout 命中 `UIA_HELPER_FAIL ... timeout`、helper_exit 命中 `UIA_HELPER_FAIL ... exit_nonzero`）。
- Crash（`crash_minimize/crash_minimize.json`、`crash_restore/crash_restore.json`）：daemon 在动画中 kill 后，Minimize 0.128s、Restore 0.179s 内恢复正确状态/cloak=0；app 存活、后续原生操作正常，全部 ok=true。
- 以上测试均使用测试专用 `LUMEN_TEST_DAEMON_SUFFIX` 窗口名后缀隔离宿主上先前正式 launcher 测试遗留在其他前台应用的旧 Hook DLL 实例，不影响生产默认窗口名。

### 5.4 正式 launcher 10 分钟资源测试

- `resource_formal_10min_clean/resource_formal.json`（最终构建）：completed_ok=True、errors=[]；launcher pid 30004 exit code 0、foreground_ok=true、auto-inject 注入确认 `hook_module_in_app_before_idle=true`；daemon idle 147→145（启动瞬态 Event/IoCompletion 关闭后 60–600s 恒为 145，idle_growth=-2）、动画峰值 170（短暂瞬态，如 t=602.008s）、post/final 152；test-app idle 151→150、动画峰值 162、final 150；7 个一次性 UIA helper（峰值 185）均退出、无常驻残留；HOOKTRACE minimize/restore animate=7/7（含 1 轮未计分 warm-up + 6 轮记录循环）、fallback=0；RTRACE 14 行（7 minimize + 7 restore，cancelled=0）且所有 trace 行 pid 均为 test-app 40652，无丢行；详细表见 `docs/P1_HANDLE_BUDGET_REMEDIATION_REPORT.md` 第 2 节；`budget.met=false`（≤120 未达标）。

## 6. NOT VERIFIED 与未解决项

1. **真实 Explorer 任务栏恢复/最小化**：NOT VERIFIED。人工步骤见 `P1_CROSS_PROCESS_RESTORE_FIX_REPORT.md` 第 5 节；外部进程 helper 测试不冒充真实 Explorer。
2. **数值 HWND 重用端到端**：NOT VERIFIED（主机行为）；同 PID 销毁重建（新 HWND）与单元测试同 HWND/generation=0 已覆盖。
3. **P0 句柄 ≤120**：未满足（FAIL），等待人工决定预算修订/口径或功能取舍（建议见 P1-4 报告）；当前带托盘 + `--inject-explorer --auto-inject` 稳态 idle 145、post/final 152、动画峰值 170。
4. **Hook 目标 20ms**：Minimize 未达成（p50 约 29.94ms；硬上限 50ms 满足）；Restore T0→T9 p50/max 13.62/15.08ms 满足 20ms 目标。同步 PrintWindow + 原始 ShowWindow 为主要构成；未以放宽口径制造 PASS。
5. **VM 验收、多显示器/高 DPI/其他刷新率、真实视觉/录屏**：本轮只在当前 1920×1080@180Hz、96DPI 宿主环境测试，未在 Windows VM 复测；不是 VM 验收。
6. **句柄一次性懒初始化与长期 soak**：正式 clean 运行 idle 期间无其他应用动画，60–600s 恒为 145（无瞬态波动）；7 轮真实动画（含 warm-up）后 post/final 从 145 一次性增至 152（ETW +4、Event +1、IoCompletion +1、ALPC +1，与首次 UIA helper/任务初始化一致），post 60/120/final 恒 152；未过滤样本。8h idle / 10,000 次动画长期 soak 未重跑。
7. **跨进程 Restore 动画**：按安全优先明确降级原生，未通过 owner-process IPC 恢复动画；因此跨进程缓存命中未端到端启用。
8. **测试隔离与宿主旧 Hook**：因本机先前一次 launcher 默认 `--inject-explorer --auto-inject` 测试影响了共享桌面，宿主多个前台进程已加载旧 Hook DLL（重启这些进程/系统后消失；旧 DLL 文件已移至 `target/lumen_hook_prev_2110b335_locked.dll` 等）；本轮新增测试专用 `LUMEN_TEST_DAEMON_SUFFIX` 窗口名后缀确保自动化/正式 clean 测试只接收测试 app 的事件（最终 clean trace 仅 app pid 40652），生产默认名与行为不变。

## 7. Release 二进制与源码一致性

- 构建产物（SHA256 完整值见 `manifest.json`）：
  - `lumendockd.exe` `0bf9a04facd901070c177f47676a77996e5112daeb1ade96fa345ebe826a0290`（572416 bytes，16:42:29 构建）
  - `lumen_hook.dll` `e04421a5eb4c9c828a27d3870ff9e9dba4c3da930b7229ffbe797c3084696e80`（237056 bytes，17:04:17 构建）
  - `lumen-uia-helper.exe` `6ff2b815f8a8a2e9ad0bb1f7e4d3085e210351eaca30d5c19f6ed1b49d19e3ba`（236544 bytes，16:03:13）
  - `lumen-test-app.exe` `b1b4664cd09cabf2d6f8631e586e78dd4a9085229f0761999dc6c6fc8ed456b9`（150016 bytes，16:16:55）
  - `lumen-launch.exe` `5c9bb32fbc1da6d6c0d79d4f698f68bcf84d939b55876ed9e2264bdf5772237b`（233472 bytes，02:11:37）
- 源码与二进制时间顺序：`crates/hook/src/lib.rs` 最后修改 17:03:49 → `lumen_hook.dll` 17:04:17；`crates/daemon/src/daemon.rs` 最后修改 16:42:08 → `lumendockd.exe` 16:42:29；`render.rs` 16:09:28、`protocol` 15:55:30、`capture` 15:55:44、`test-app` 16:16:50 均早于对应二进制；Release 构建之后只改 Python 脚本与文档，未再改 Rust 源码。17:09 的 `build_checks.txt` 在最终源码上复跑 fmt/clippy/test/release build，全部 exit 0（release build 0.06s 无重编译，二进制与源码一致）。
- `manifest.json` 记录证据文件、源码文件、报告与二进制的 SHA256 与 git 状态。

## 8. 是否具备进入独立复审条件

**具备。** 已完成：真实源码检查与修复、Rust fmt/clippy/单测/集成/跨进程/故障/gate timeout/20 cycles 延迟/正式 launcher 10 分钟资源测试/Release 构建与哈希一致性；未 commit、未 push、未修改旧报告/P0 文档、未删除历史证据。

**不宣称最终 PASS**：P1-4 字面 ≤120 仍超（FAIL），真实 Explorer 任务栏、VM/视觉人工验收与数值 HWND 重用为 NOT VERIFIED；请独立审查者基于本报告与 `target/p1_cross_process_final_evidence/` 原始证据做只读复审并决定是否接受预算豁免/后续任务。
