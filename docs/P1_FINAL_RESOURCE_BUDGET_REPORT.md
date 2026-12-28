# Lumen Dock — P1-4 正式资源预算与验证报告（F-06 / F-07）

- 日期：2026-12-28（正式资源运行于 2026-12-28 01:38–01:50 +0800）
- 仓库：`G:\Github-Warehouse\Lumen Dock`
- 基线：`main @ ce7389280d058c34311cac5ed3e2f88bb469937a`（未 commit / 未 push）
- 证据目录：`target/p1_final_remediation_evidence/resource_formal_10min_clean/`
- 最终 Release 二进制（与正式运行内 `binaries` SHA256 一致）：
  - `lumen-launch.exe` 233,472 B `5c9bb32fbc1da6d6c0d79d4f698f68bcf84d939b55876ed9e2264bdf5772237b`
  - `lumendockd.exe` 587,776 B `c966f87be50b84e8650ff8bd196a3945fd6424de5083257a65523732d935fc4c`
  - `lumen_hook.dll` 257,024 B `33d913dc585c3088fb9b52e5532c1799170737ecd7efcc5d0c8a0942a7c89c50`
  - `lumen-test-app.exe` 150,016 B `b1b4664cd09cabf2d6f8631e586e78dd4a9085229f0761999dc6c6fc8ed456b9`

---

## 1. 强制结论

| 项目 | 结论 |
|---|---|
| 资源测试执行流程（`completed_ok`） | **PASS**（`completed_ok=true`，`errors=[]`；60/60 idle 样本、60/60 post 样本、6/6 录制 Min+Rest 动画、6+6 RTRACE、12/12 DTAIL、启动/注入诊断全部通过） |
| 原始 P0 句柄预算 `≤120`（不排除 ETW） | **FAIL（未满足）**：idle 145、post/final 152、动画峰值 165，均超过 120；`budget.met=false` |
| 其余 P0 空闲/资源门槛（PWS/PB/CPU/GPU/线程/磁盘） | **PASS**（见第 4 节） |
| 是否自行修改预算/排除 ETW | **否**；`etw_excluded=false`，ETW/non-ETW 只作 reference_only；未删除托盘/自动注入 |

**因此 P1-4 结论保持 FAIL；不放宽预算，不宣称 P0 验收通过。** 完整原始数据见 `resource_formal_10min_clean/resource_formal.json`。

---

## 2. 测量环境与方法合规性

- 系统：`win32` build `26300`，12 逻辑核，Python 3.12.10 / psutil 7.2.2。
- 显示缩放说明：主延迟/视觉证据在系统 96 DPI 时采集；本次正式资源运行时宿主机系统缩放为 125%（`GetDpiForSystem=120`）。`lumen-test-app.exe` 默认 DPI-unaware，若不设置会使 980×680 窗口被系统放大到约 1225×850，导致 `capture_over_budget` 显著增多（已在 `_dev/visual_screen_probe_attempt2_highdpi_fallback` 等记录）。因此本次测试环境设置测试应用内建 `LUMEN_TEST_APP_DPI_AWARE=1`，保持 P0 规定的物理 980×680 测试窗口；**未改产品预算/未删功能**。
- 正式启动方式：脚本以**无参数**方式启动 `lumen-launch.exe`（源码默认参数 `daemon --inject-explorer --auto-inject`），daemon stdout/stderr 仍为 NUL；仅通过 `LUMEN_DIAG_FILE` 额外收集启动/注入诊断，不改变默认启动行为。
- 窗口前台与自动注入：脚本设置进程 DPI 感知后把测试窗口带到前台（必要时在测试窗口中心做一次真实点击，避免后台进程 `SetForegroundWindow` 被 Windows 拒绝），使 daemon 的 `EVENT_SYSTEM_FOREGROUND` -> `AUTO_INJECT` 路径真实注入测试 App。未使用 `--inject-pid` 绕过默认 auto-inject。
- 时间线（严格按 P0）：
  1. 启动测试 App → 无参数启动 `lumen-launch.exe` → 等待 `DAEMON_READY` / `TRAY_ICON_OK` / `INJECTED_EXPLORER ok=1` / `AUTO_INJECT_READY ok=1` / `AUTO_INJECTED pid=<app>`；
  2. 等待 **600.0 s**（`idle_wait_elapsed_s=600.0`）后开始 60 s × 1 s 连续采样；
  3. 动画阶段：1 次 warm-up（含真实动画）+ 1 次不计分的 mid-animation 类型探针 + 6 次严格按录制的真实 Minimize/Restore 循环；同时 12 ms 峰值采样器连续记录句柄/内存；
  4. post 阶段：等待 10 s 后再次 60 s × 1 s 连续采样；随后进行前后配对的句柄类型枚举。
- 采样指标与来源：
  - `Working Set - Private`（PWS）、`Working Set`、`Private Bytes`、`% Processor Time`、`Thread Count`、`Handle Count`、`IO Read/Write/Data Bytes/sec`：PDH 英文计数器（locale-independent）；
  - 单核 CPU%：`GetProcessTimes` 前后差 / 墙钟（同时记录 PDH 交叉值）；
  - GPU：`\GPU Engine(*)\Utilization Percentage` 按 `pid_<daemon_pid>_` 过滤求和；
  - 句柄总数：`GetProcessHandleCount`；GDI/USER：`GetGuiResources`；内存另存 psutil `rss`/`private` 对照；
  - 句柄类型：`NtQuerySystemInformation(SystemExtendedHandleInformation)`（`scripts/handle_attribution.py`），枚举前后各取一次 `GetProcessHandleCount` 并记录耗时。
- 断言强度（F-06）：`completed_ok` 要求无错误、全部启动诊断、前台+auto-inject 成功、idle/post 各 ≥59/60 样本、6/6 Min+Rest 为 `decision=animate presented=1` 且 non-animate=0、RTRACE 6+6、DTAIL 12/12 ok、全部状态正确。**不设置可容忍 fallback 的宽松阈值**。

---

## 3. 启动与注入诊断（真实日志）

`daemon_diag.log` 原始行（起点）：

```text
DAEMON_READY hwnd=0xC10C14 pid=10440 msg=49945 hook_msg=49945 cancel_msg=50006
TRAY_ICON_OK
INJECTED_EXPLORER ok=1 pid=35472
AUTO_INJECT_READY ok=1
AUTO_INJECTED pid=3624 hwnd=0x890BE0
```

- `launcher_pid=27800`，`launcher_exit_code=0`，`daemon_pid=10440`，测试 App `pid=3624 hwnd=0x890BE0`（READY rect `100,100,1080,780`）。
- `foreground_ok=true`，`hook_module_in_app_before_idle=true`，测试 App 模块：`target\release\lumen_hook.dll`，`auto_injected_diag_lines=['AUTO_INJECTED pid=3624 hwnd=0x890BE0']`。
- `explorer_pid=35472`，`explorer_alive=true`；`process_hook_modules(explorer)` 仍只列出宿主历史路径 `G:\Github-Warehouse\Lumen Dock\target\installer\test_install2\lumen_hook.dll`（旧测试安装残留，未清理 Explorer 进程），**因此真实 Explorer 中已加载当前构建 Hook 的字节/版本一致性未在本机验证，列为 NOT VERIFIED；需在干净 VM 确认。** `INJECTED_EXPLORER ok=1` 与 `TRAY_ICON_OK` 本身由 daemon 真实执行并记录。

---

## 4. 正式采样结果（60×1s 均值 + 峰值）

### 4.1 Idle 阶段（等待 600.0 s 后，`samples_idle.csv`，n=60，PDH errors=[]）

| 指标 | n | mean | p50 | p95 | max | P0 门槛 | 结果 |
|---|---:|---:|---:|---:|---:|---|---|
| Handles (`GetProcessHandleCount`) | 60 | **145.0** | 145.0 | 145.0 | **145** | ≤120 | **FAIL** |
| Private Working Set (MB) | 60 | **0.5781** | 0.5781 | 0.5781 | 0.5781 | mean≤15 / p95≤15（目标5–10） | PASS |
| Private Bytes (MB) | 60 | **1.6211** | 1.6211 | 1.6211 | 1.6211 | mean≤20 | PASS |
| Working Set (MB, ref) | 60 | 10.0938 | 10.0938 | 10.0938 | 10.0938 | ref≤40 | PASS |
| CPU 单核 % (`GetProcessTimes`) | 60 | **0.0** | 0.0 | 0.0 | 0.0 | mean≤0.1 / 1s peak≤0.5 | PASS |
| PDH `% Processor Time` | 60 | 0.0 | 0.0 | 0.0 | 0.0 | 交叉参考 | — |
| GPU Engine 利用率 % (filter pid) | 60 | **0.0** | 0.0 | 0.0 | 0.0 | mean<0.5 | PASS |
| IO Write / Read / Data B/s | 60 | 0.0 / 0.0 / 0.0 | 0 | 0 | 0 | 空闲磁盘写≈0 | PASS |
| Threads | 60 | **5.0** | 5.0 | 5.0 | 5 | ≤6 | PASS |
| GDI / USER 对象 | 60 | 10.0 / 7.0 | 10 / 7 | 10 / 7 | 10 / 7 | 无单调增长 | 记录 |
| psutil RSS / private (MB) | 60 | 10.0938 / 1.6211 | 同 | 同 | 同 | 对照 | — |

### 4.2 动画阶段（`animation_peak_series.json`，723 个 12 ms 采样点；6 轮记录）

- 峰值采样：daemon 句柄峰值 **165**（`t=662.665 s`），测试 App 峰值 164；daemon `private_bytes` 峰值 6,529,024 B（6.227 MB），Working Set 峰值 22,958,080 B（21.895 MB）；无 GPU 常驻（空闲 GPU 0%）。
- 7 个瞬态 `lumen-uia-helper.exe`（pid 34920/15140/25500/2816/34300/14852/39716）在动画期间创建并已全部退出，峰值 183/183/185/183/116/183/79；post/final 无残留 helper。
- 动画验证（`animation_verification`）：
  - `cycles_requested=6`，`cycles_recorded=6`，`states_ok_all=true`；
  - `hook_minimize_animate_presented=6`，`hook_restore_animate_presented=6`，`non_animate=0/0`；
  - `rtrace_minimize=6`，`rtrace_restore=6`，`dtail_ok=12`，`dtail_fail=0`；
  - warmup `warmup_cycles=1`，`warmup_real_anim_cycles=1`。
- 说明：本报告采用 `resource_formal_10min_clean/` 的清洁完成运行。此前另一次完整 10 min 运行（`_dev/resource_formal_attempt2_cycle1_capture_spike/`）在记录周期 #1 遇到宿主 `capture_over_budget` 回退，`completed_ok=false`，该失败证据已保留，未混入本报告。

### 4.3 Post 阶段（动画后等待 10 s，`samples_post.csv`，n=60，PDH errors=[]）

| 指标 | n | mean | p50 | p95 | max |
|---|---:|---:|---:|---:|---:|
| Handles | 60 | **152.1** | 152.0 | 152.0 | **154** |
| Private Working Set (MB) | 60 | **0.9865** | 1.0039 | 1.0039 | 1.0312 |
| Private Bytes (MB) | 60 | **1.9902** | 2.0234 | 2.0234 | 2.0781 |
| Working Set (MB, ref) | 60 | 11.1932 | 11.2109 | 11.2109 | 11.2305 |
| CPU 单核 % / PDH % | 60 | 0.0 / 0.0 | 0.0 | 0.0 | 0.0 |
| GPU % | 60 | 0.0 | 0.0 | 0.0 | 0.0 |
| IO Write/Read/Data B/s | 60 | 0.0 / 0.0 / 0.0 | 0 | 0 | 0 |
| Threads | 60 | 4.85 | 6.0 | 6.0 | 7 |
| GDI / USER | 60 | 10.0 / 8.05 | 10 / 8 | 10 / 8 | 10 / 9 |

- 内存回落：动画后 10 s 内 Private Bytes ≤ 2.08 MB、PWS ≤ 1.04 MB、WS ≤ 11.24 MB，远低于 P0 15/20/40 MB 门槛。
- 句柄/线程：空闲末 145 → 动画后 final 152（+7），post 60s 稳定在 152（仅 1 个样本瞬时 154）；final 类型分解：`EtwRegistration 78, Event 19, Key 15, File 8, WaitCompletionPacket 6, IoCompletion 5, IRTimer 4, Semaphore 4, ALPC Port 3, Directory 2, TpWorkerFactory 2, WindowStation 2, Desktop 1, Mutant 1, SchedulerSharedData 1, Section 1`（合计 **152**；ETW 78 / 非 ETW 74 仅 reference）。无逐动画持续增长。

---

## 5. 句柄归属、漂移与预算判定

### 5.1 类型分解与漂移（`daemon_handle_types_final.json`）

| 时刻 | handles_before (`GetProcessHandleCount`) | enumerated (`NtQuery...`) | types_sum | handles_after | 枚举耗时 ms | 主要组成 |
|---|---:|---:|---:|---:|---:|---|
| idle_start | 145 | 145 | 145 | 145 | 123.12 | ETW 74、Event 18、Key 15、File 8… |
| idle_end | 145 | 145 | 145 | 145 | 79.83 | 同上 |
| mid_animation | 154 | 154 | 154 | 154 | 80.67 | 动画期间瞬时 Event/IO 等 |
| post_final | 152 | 152 | 152 | 152 | 81.30 | ETW 78、Event 19、Key 15、File 8、IoCompletion 5、ALPC 3… |

- 本次所有配对点在枚举前后及类型合计**完全一致**（差 0）；`handle_count` / `handle_count_after_enum` / `classify_elapsed_ms` 均已记录，明确这是相隔 ~80–123 ms 的三次独立 OS 快照；历史审查中出现的 `handles_classified 163 vs enumerated 160` 属于此类快照间瞬态句柄漂移，本轮通过配对前后计数与漂移字段直接解释（见 `handle_classification` 与 `daemon_handle_types_final.json`）。
- 空闲→final 增量 +7（ETW +4、Event +1、IoCompletion +1、ALPC Port +1），是一次性懒初始化后的稳态，不是按动画次数累积（6 轮动画后 post 60 样本稳定 152）。peak 采样 165 是活跃动画瞬时 Event/IO 句柄，随后回落至 152。

### 5.2 预算检查表（原始 P0，`etw_excluded=false`）

| 检查项 | 阈值 | 实测 | 结果 |
|---|---:|---:|---|
| idle PWS mean | ≤15 MB | 0.5781 MB | PASS |
| idle PWS p95 | ≤15 MB | 0.5781 MB | PASS |
| idle Private Bytes mean | ≤20 MB | 1.6211 MB | PASS |
| idle Working Set mean (ref) | ≤40 MB | 10.0938 MB | PASS |
| idle CPU mean (单核) | ≤0.1% | 0.0% | PASS |
| idle CPU 1s peak | ≤0.5% | 0.0% | PASS |
| idle GPU mean | <0.5% | 0.0% | PASS |
| idle threads max | ≤6 | 5 | PASS |
| idle disk write mean | ≈0 | 0 B/s | PASS |
| idle handles max | **≤120** | **145** | **FAIL** |
| idle end classified handles | **≤120** | **145** | **FAIL** |
| animation peak handles | **≤120** | **165** | **FAIL** |
| post/final handles | **≤120** | **152** | **FAIL** |

- `budget.met = false`。
- ETW/非 ETW 参考（**不改变判定**）：idle ETW 74 / 非 ETW 71；final ETW 78 / 非 ETW 74。即使非 ETW 子项低于 120，也不能据此宣布 PASS。
- 未删除托盘、未删除 auto-inject、未隐藏句柄类型、未降低采样频率、未放宽预算；无 WebView2 常驻子进程（纯 Rust daemon；WebView2 子进程未在采样中单独枚举为该项无自动化断言，列入 NOT VERIFIED 细节）。

---

## 6. 结论、限制与建议（仅待人工批准）

- **正式资源测试执行合格**：`completed_ok=true`，启动诊断、Explorer/注入尝试、托盘、前台 auto-inject、60s×1s idle/post 采样、6 轮动画 trace、峰值采样、句柄类型/漂移与原始 CSV/JSON 全部归档。
- **P1-4 句柄预算仍 FAIL**：按原 P0 `Windows handles ≤120`，idle 145 / post 152 / 峰值 165 超预算；本轮只提交证据与以下待人工批准建议，不自行修改预算：
  1. 人工评审 P0 句柄预算是否应按 ETW 服务句柄（约 74–78 个 `EtwRegistration`）拆分口径，或调整预算上限；
  2. 若坚持 ≤120：需评估移除/按需关闭遥测（ETW）、托盘、自动注入等现有功能的取舍（本轮禁止自行删除）；
  3. 在干净 VM（无宿主历史 Hook/动态壁纸/其他应用）复测以确认 Explorer 模块路径与最终数值。
- **NOT VERIFIED**：
  - 本机 Explorer 仍加载历史 `target\installer\test_install2\lumen_hook.dll`，最终 Release Hook 在真实 Explorer 中的加载版本/真实任务栏交互未验证；
  - 本机仅 1920×1080@180Hz；60/120/144Hz、4K、多显示器、高 DPI/混合 DPI、UWP/WinUI/Electron、受保护/管理员窗口未验证；
  - 8h idle / 10,000 次动画 soak、Explorer 20 次重启、WebView2 子进程断言未在本轮执行；
  - 125% DPI 下 DPI-unaware 测试窗口会放大至物理 ~1225×850 并增加 `capture_over_budget` 回退（已见 `_dev` 证据，需 VM/后续评估高 DPI 性能路径）。

### 原始证据文件

- `resource_formal_10min_clean/resource_formal.json`
- `resource_formal_10min_clean/samples_idle.csv`、`samples_post.csv`、`samples.csv`
- `resource_formal_10min_clean/animation_peak_series.json`
- `resource_formal_10min_clean/daemon_handle_types_final.json`
- `resource_formal_10min_clean/daemon_diag.log`、`trace.log`、`testapp.log`
- 失败/历史尝试：`_dev/resource_formal_attempt1_auto_inject_failed/`、`_dev/resource_formal_attempt2_cycle1_capture_spike/`（保留，不冒充最终证据）
