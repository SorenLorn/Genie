# P1 句柄预算整改报告（P1-4）

> 对应独立审查 P1-4 与 `docs/P0_PERFORMANCE_BUDGET.md`：稳定空闲（启动 10 分钟后 60 秒平均）`Windows handles ≤120`；长期测试要求句柄回基线 ±10、无单调增长。
> 本轮**未修改** `docs/P0_PERFORMANCE_BUDGET.md`，未删除托盘/Explorer 注入功能，未伪造或过滤统计结果。

## 1. 测试环境与方法

- 环境：Windows 11 build 26300 x64，12 逻辑核，1920×1080@180Hz，96 DPI，底部任务栏 `[0,1032,1920,1080]`（`target/p1_cross_process_final_evidence/env_info.json`）。
- 正式启动方式：**`lumen-launch.exe` 无参数**，即默认 `lumendockd.exe daemon --inject-explorer --auto-inject`，`CREATE_NO_WINDOW`，stdio NUL；脚本记录 launcher PID/退出码与 daemon 窗口 PID（本次 launcher pid 30004，exit code 0；daemon pid 6612；test-app pid 40652；`--auto-inject` 注入校验 `hook_module_in_app_before_idle=true`）。
- 正式测试脚本：`scripts/resource_formal_test.py`；句柄归属工具：`scripts/handle_attribution.py`（`NtQuerySystemInformation(64)` 枚举句柄 + `NtQueryObject(ObjectTypesInformation)` 映射类型 + `GetProcessHandleCount` + `GetGuiResources` + `EnumWindows`）。
- 测试隔离说明：本机先前一次 launcher 测试已把旧版 Hook DLL 加载到宿主若干前台应用（Muse/Chrome/Explorer/QQ/Antigravity 等）中，这些旧 Hook 会按默认窗口名 `LumenDockDaemonWnd` 重新绑定任何新 daemon 并造成串扰/错误句柄采样。为此 daemon 与 Hook 增加了**仅测试用**环境变量 `LUMEN_TEST_DAEMON_SUFFIX`（默认空，生产仍为 `LumenDockDaemonWnd`/`LumenDockDaemon`，不影响产品名与行为）。正式资源测试脚本设置随机后缀 `_formal_<pid>`，使本次 daemon 只接受测试 app 的新 Hook；clean 运行 trace 中 RTRACE/HOOKTRACE/DEVENT/RFRAME/DTAIL 的 pid 只有 test-app 一个（`40652`），确认无其他应用事件混入。此前一次无隔离试运行保留在 `resource_formal_10min_host_noisy_trial/`（记录到其他 PID 动画与宿主懒初始化干扰），不作为正式数据；上一构建（Hook `f9faa6b9`）的 clean 运行保留在 `resource_formal_10min_prev_hook_f9faa/` 作为对照，本报告全部数字取自最终构建 `resource_formal_10min_clean/`。
- 正式测试流程（`--idle-s 600 --sample-s 60 --post-s 120 --cycles 6`；结果在 `resource_formal_10min_clean/`，最终二进制 `lumendockd.exe` `0bf9a04f…` 16:42:29 / `lumen_hook.dll` `e04421a5…` 17:04:17）：
  1. 启动 test-app 与默认参数 launcher；`SetForegroundWindow`/`AttachThreadInput` 将 test-app 置前使 `--auto-inject` 注入 Hook（脚本校验 `lumen_hook.dll` 已加载到 app 进程；launcher exit code=0）。
  2. idle（10 分钟）阶段：t=0 基线 + 每 60 秒采样一次。
  3. animation 阶段：先执行 1 次**未计入统计**的 warm-up Minimize/Restore（避免冷启动捕获超 gate 原生回退影响 6 组记录循环的动画数校验），随后 6 组真实 Minimize/Restore（350ms 动画），~12ms 间隔采样 daemon/app 句柄峰值（共 779 个采样点，动画阶段总时长 10.05s）；首组动画中途做完整类型分类；记录瞬态 UIA helper。全部 7 组循环结束后窗口状态均正确。
  4. post-animation：继续 idle 120 秒，每 60 秒采样；随后等约 5 秒记录 final_idle。
  5. 结束时关闭 app/daemon，输出 `resource_formal.json`、`samples.csv`、`daemon_handle_types_final.json`、`trace.log`。

## 2. 正式 10 分钟测试结果（clean；`resource_formal_10min_clean/`）

### 2.1 每 60 秒时间序列（daemon / test-app）

| phase | elapsed_s | daemon handles | test-app handles | 备注 |
|---|---:|---:|---:|---|
| idle_start | 0.0 | 147 | 151 | 启动基线（daemon 7 线程/private 1.71MB/WS 10.11MB；app 5 线程/1.72MB/12.15MB） |
| idle | 60.0 | 145 | 152 | 初始 transient Event -1、IoCompletion -1 关闭（147→145），之后全程稳定 |
| idle | 120.0 | 145 | 152 | |
| idle | 180.0 | 145 | 150 | app -2（初始 transient 关闭） |
| idle | 240.0 | 145 | 150 | |
| idle | 300.0 | 145 | 150 | |
| idle | 360.0 | 145 | 150 | |
| idle | 420.0 | 145 | 150 | |
| idle | 480.0 | 145 | 150 | |
| idle | 540.0 | 145 | 150 | |
| idle | 600.0 | 145 | 150 | idle 末次采样：10 分钟 idle 期间 60–600s 恒为 145，无单调增长、无瞬态波动 |
| post | 60.0 | 152 | 150 | 真实动画后：一次性懒初始化 +7（EtwRegistration +4、Event +1、IoCompletion +1、ALPC Port +1） |
| post | 120.0 | 152 | 150 | 与 post 60s 完全一致 |
| final_idle | 125.2 | 152 | 150 | 最终 idle；与 post 一致（post_to_final_delta=0） |

- 动画阶段峰值（~12ms 采样，779 点）：daemon **170**（出现在动画起始瞬间，如 t=602.008s、606.242s，短暂约 1 个采样点后回落；后续周期 166），test-app **162**；瞬态 UIA helper：发现 7 个一次性进程（每个循环一次），pid 12584 峰值 169、6440 峰值 183、10348 峰值 185、11824 峰值 183、20588 峰值 83（采样时已近退出）、28760 峰值 183、29576 峰值 183；全部短暂退出，post/final 无常驻 helper（`summary.helpers={}`）。
- 最终 idle：daemon **152**，test-app **150**；daemon idle_start 147 → idle_end 145（growth=-2），动画后 152（相对 idle 末次 145 一次性 +7，来自首次动画后的 UIA/任务/ETW 懒初始化），post 60/120/final 全程稳定 152；test-app 151→150（-1），动画峰值 162，post/final 150，无逐轮增长。
- 真实动画校验：`HOOKTRACE` app（pid 40652）minimize animate=7、restore animate=7（含 1 轮未计入的 warm-up + 6 轮记录循环）、fallback=0（`first_frame_ready` 7 次、`cloaked_restore` 7 次）；Hook total_hold_ms minimize 24.99–36.20ms、restore 12.36–14.29ms（全部 ≤50ms）。6 组记录循环每轮 min `{alive,iconic=true,visible,cloak=0}`、restore `{alive,iconic=false,visible,cloak=0}`（warm-up 后恢复状态亦正确）。`trace.log` 共 361 行：`DEVENT` 14、`HOOKTRACE` 14、`RTRACE` 14（7 minimize + 7 restore，seq 1..14，全部 `cancelled=0`，无丢行）、`RFRAME` 305、`DTAIL` 14（全部 `ok=true`），pid 全部为 40652，0 行未知/畸形。`DEVENT` 显示每次 minimize `cache_hit=0 cache_miss_reason=n/a_minimize`，每次 restore `cache_hit=1 cache_miss_reason=none capture_ms=0.00`。
- 线程/内存（JSON samples）：daemon idle_start 7 线程/private 1.71MB/WS 10.11MB → idle 60s 3 线程/1.56MB/10.06MB → idle 600s 5 线程/1.63MB/10.25MB → post 60/120s 与 final 均 3 线程/1.70MB/11.05MB（idle 期间 2–6 线程与 1.56–1.66MB 小幅波动为线程池线程按需回收/创建，句柄不变）；test-app idle 60s 4 线程/1.70MB/12.14MB → final 2 线程/1.66MB/12.52MB。
- 动画中/后句柄构成变化：idle 60s（145）→ post 60s（152）差异为 **EtwRegistration +4、Event +1、IoCompletion +1、ALPC Port +1**；未新增 Event/Mapping/Ghost 常驻句柄；动画峰值期间的中途分类（daemon 163）显示 Event +6、IoCompletion +1、IRTimer +1 等临时对象，结束后回到上述稳态。

### 2.2 最终 idle 句柄分类（daemon，`GetProcessHandleCount` / 分类枚举）

| 对象类型 | 数量 | 归属/说明 |
|---|---:|---|
| EtwRegistration | 78 | 系统/已加载 DLL 的 ETW provider 注册（托盘 `Shell_NotifyIconW` 加载 windows.storage/shcore/advapi/shlwapi/sechost 等 + 首次动画后 +4） |
| Event | 19 | Win32/Rust/系统事件（含 auto-inject/UIA 相关） |
| Key | 15 | 注册表句柄 |
| File | 8 | 文件/管道句柄 |
| WaitCompletionPacket | 6 | 线程池等待 |
| IoCompletion | 5 | I/O 完成端口/关联 |
| IRTimer | 4 | 系统定时器 |
| Semaphore | 4 | 同步信号量 |
| ALPC Port | 3 | 系统 ALPC（首次动画后 +1） |
| Directory | 2 | 对象目录 |
| TpWorkerFactory | 2 | 线程池工厂 |
| WindowStation | 2 | 窗口站 |
| Desktop | 1 | 桌面 |
| Mutant | 1 | 互斥体 |
| SchedulerSharedData | 1 | 调度器共享数据 |
| Section | 1 | Section/FileMapping（非快照缓存常驻；动画临时 section 已释放） |
| **合计** | **152** | 与 `GetProcessHandleCount` 一致；其中 ETW 78，非 ETW 74 |

分类 POSIX/GUI 补充：GDI 对象 10、USER 对象 8；顶层窗口仅隐藏的 `LumenDockDaemonWnd_formal_27764`（测试后缀）与 `IME`，均不可见（无 Ghost 残留）。

### 2.3 动画期间句柄峰值分类（首组动画中途）

中途分类 daemon 句柄 163：`EtwRegistration 78, Event 25, Key 15, File 8, IoCompletion 6, WaitCompletionPacket 6, IRTimer 5, Semaphore 4, ALPC Port 3, Directory 2, TpWorkerFactory 2, WindowStation 2, Desktop 1, Mutant 1, SchedulerSharedData 1, Section 1`（含临时 Ghost 相关 Section/Event/DC 对象；峰值 ~12ms 采样为 170，仅在动画起始处持续约 1 个采样点，如 t=602.008s）。动画结束这些临时对象全部释放，无 Ghost 残留。

### 2.4 其他进程

- test-app（Hook 宿主）：idle 151→152→150（最终 150）；动画峰值 162；无持续增长。最终类型以 EtwRegistration 56、Event 25、WaitCompletionPacket 14 等为主（见 `daemon_handle_types_final.json`/JSON）。
- UIA helper：7 次一次性进程（每个动画循环一次），峰值 185（pid 10348，首组/早期循环）；采样到时均已接近退出，动画结束后无残留 helper 进程（`summary.helpers={}`、Get-Process 无残留）；一次性回收逻辑未变更。
- launcher：启动后退出（pid 30004，exit code 0），无残留进程/句柄。

## 3. 真实句柄归属表与整改

### 3.1 历史基线 vs 当前（同一分类口径 `handle_attribution.py`，2s settle；`handle_attribution/*.json`）

| 二进制/配置 | GetProcessHandleCount | ETW | Event | Key | File | IoCompletion | ALPC | Section | GDI/USER | 说明 |
|---|---:|---:|---:|---:|---:|---:|---:|---:|---:|---|
| 历史 P0-3 冻结报告（`P2_C_P0_3_FINAL_DELIVERY_REPORT.md:161-164`） | 109（60s idle） | - | - | - | - | - | - | - | 0/4 | 托盘图标之前（无托盘）的 1e226fd2 二进制；后续 19:37 二进制未重跑 10 分钟 |
| 历史无托盘构建 `8936383a`（P0-3 后、托盘前） | 90 | 34 | 15 | 8 | 7 | 3 | 2 | 0 | 0/3 | 无托盘、无隐藏窗口图标 |
| 历史托盘构建 `e3b79c59` | 143 | 76 | 15 | 15 | 7 | 3 | 2 | 2 | 10/5 | `LoadIconW` PNG 图标 + `Shell_NotifyIconW` |
| 基线 `b4fe70ba`（上轮独立审查前基线） | 143 | 76 | 15 | 15 | 7 | 3 | 2 | 2 | 10/5 | 与 `e3b79c` 同口径 143（旧审查不同采样时刻报告 149） |
| 本轮简单 daemon 空载（无 auto-inject/trace） | **140** | 73 | 17 | 14 | 7 | 3 | 2 | 1 | 10/5 | 改用 BMP-only genie-tray.ico 资源 2 后比 143 降低 3；比上轮 145 降低 5 |
| **本轮正式 launcher clean（idle 145；post/final 152）** | **145→152** | 78 | 19 | 15 | 8 | 5 | 3 | 1 | 10/8 | `--inject-explorer --auto-inject` + 首次动画后 ETW/ALPC 懒初始化后稳态 |

### 3.2 归属结论

1. **托盘图标是超过 120 的主要原因（非本轮动画改动引入）**：
   - 最小空进程（shell32 已链接）基线探针：约 74 句柄（其中 `EtwRegistration` 30）。
   - `LoadImageW` 读取 BMP ICO：0 额外句柄；旧版 PNG-only `genie.ico` 经 `LoadIconW` 还会加载 WIC/windowscodecs，额外约 +29 句柄。本轮改为 `assets/logo/genie-tray.ico`（16/32/64 BMP DIB，资源 ID 2，`crates/daemon/icon.rc:5`、`crates/daemon/build.rs:61`、`crates/daemon/src/daemon.rs:85-94`）并移除未用 app icon 资源引用，简单 daemon 空载 143→140，且不再加载 windowscodecs/iconcodecservice。
   - `CreateWindowExW` 创建隐藏窗口：探针约 +32 句柄（ETW +16、Event +8、Key +5、Section/ALPC 等）；`Shell_NotifyIconW(NIM_ADD)` 注册托盘：探针约 **+36 句柄**（ETW +29、Key +6、Section/ALPC +1），并加载 `windows.storage.dll`、`shcore.dll`、`advapi32.dll`、`shlwapi.dll`、`sechost.dll` 等系统模块；`NIM_DELETE` 不回退这些系统一次性初始化句柄。
   - 历史无托盘构建 90 → 托盘构建 143（+53）；因此保留托盘 + 隐藏窗口 + auto-inject 的稳态必然在 145–152 区间。要降到 ≤120 只能删除托盘/隐藏窗口/自动注入功能（违反本轮“不得删除托盘/Explorer 注入”约束）或使用非公开 IPC 替代 Shell_NotifyIconW（不可靠，不做）。
2. **一次性懒初始化（+7 相对 145）**：正式 clean 运行 10 分钟 idle 期间 daemon 句柄从 147→145 后恒为 145（仅启动瞬间两个 transient 关闭，无单调增长）；7 轮真实动画（含 warm-up）后 post/final 稳定在 152，差分为 EtwRegistration +4、Event +1、IoCompletion +1、ALPC Port +1（与首次 UIA helper/任务初始化一致）；之后不再随动画增长。中途瞬态 UIA helper 每个进程仅服务一次请求后退出（峰值 185），无残留。
3. **本轮真实修复**：
   - **Hook `DAEMON_PROC` 旧进程句柄关闭**：`init_thread` 在 `PROC_LOCK` 下 swap 并 `CloseHandle(old)`（`crates/hook/src/lib.rs:2148+`）；`duplicate_daemon_proc()`（`:353`）为 gate/cleanup 提供独立副本并由调用方关闭；`cleanup_impl`（`:1054`）关闭 `daemon_proc`；`daemon_restart` 集成测试 app（Hook 宿主）句柄 151→151（3 次 daemon 重启无增长）。
   - **托盘/窗口图标句柄下降**：BMP-only 托盘图标资源 2 + 移除未用 app icon 资源，简单 daemon 140（-5 from 145）；正式 launcher clean 稳态 145/152（含 auto-inject/UIA，不可直接与简单空载 140 对比；简单空载 140 是严格同口径改进）。
   - **动画/临时对象 RAII 保持**：`EventGuard`、`MappedSnapshot::drop`、`render_genie` 每轮释放 Section/Event/Ghost/DC/bitmap；动画期间 daemon 峰值 170（短暂瞬态），post/final 回到 152，无逐轮增长。
   - **未做/拒绝的假修复**：未隐藏/过滤任何句柄类型；未删除托盘；未修改 P0 文档。

## 4. P0 预算判定与修订建议

- **P0 字面目标 `≤120`：未满足（FAIL）**。正式 launcher 默认参数 10 分钟 clean 测试（最终构建）：idle 60–600s 恒 145（idle_growth -2 来自 147→145 启动瞬态关闭；按 60–600s 采样均值 145.0），动画峰值 **170**，post/final **152**；均 >120。历史 P0-3 的 109 是不含托盘功能的旧配置；与当前带托盘+自动注入配置不同口径，不能把历史 109 复用于当前交付，也不能将当前超标判为 PASS。
- 可复现证据：`resource_formal_10min_clean/resource_formal.json`、`samples.csv`、`daemon_handle_types_final.json`、`trace.log`；`handle_attribution/*.json`；`scripts/handle_attribution.py`、`scripts/resource_formal_test.py`；噪声对照 `resource_formal_10min_host_noisy_trial/`；上一构建对照 `resource_formal_10min_prev_hook_f9faa/`。
- **建议的预算口径修订（停止等待人工批准，本轮不自行修改 P0 文档）**：
  1. 明确统计“daemon 自有/可控制句柄”还是“`GetProcessHandleCount` 全部 OS 句柄”。当前 final 152 中 78 个是 `EtwRegistration`（系统 DLL/ETW provider 注册），非业务泄漏；非 ETW 句柄 74，≤120。
  2. 若坚持全量口径，建议基于带托盘与 `--inject-explorer --auto-inject` 的正式配置将预算修订为：**idle/post/final ≤160（实测 145/152），动画峰值 ≤180（实测 170）**，同时保留“10 分钟 idle 无单调增长、动画后无逐轮增长、无 Ghost/临时对象残留、峰值回落至动画前 ±10”的硬回归约束。
  3. 若产品要求必须全量 ≤120，则需明确功能取舍（移除/外置托盘图标或按需启动等）；在现有“保留托盘 + 自动注入”约束下无法同时达到全量 ≤120。
- **建议判定：FAIL（P0 字面 ≤120 未达成）**；但本轮已完成真实句柄归属、正式 10 分钟 launcher 测试与可修复泄漏整改，等待人工对预算口径/豁免或功能范围决定。

## 5. 未完成/NOT VERIFIED

- P0 字面 ≤120 未达成；需要人工决定预算口径修订或功能取舍。
- 未重跑 8 小时 idle / 10,000 次动画 soak（按任务要求不重复无关 1000 轮压力）；以 10 分钟正式 idle + 6 轮记录动画（+1 轮 warm-up）+ post 观察作为本轮回归证据。
- 未统计/修改 Explorer 进程内的句柄（Hook 注入 Explorer 后属另一进程；本轮只统计 daemon/test-app/瞬态 UIA helper）。
- 真实 Explorer 任务栏行为未自动化 → 见验收报告 NOT VERIFIED。
- 正式测试中发现测试隔离问题：本机此前运行 launcher 默认 auto-inject 已把旧 Hook DLL 加载到多个宿主前台应用（`tasklist /m lumen_hook.dll` 可见 Muse/Chrome/Explorer/QQ/Antigravity/reims 等旧实例）；这些旧实例不会自动卸载，旧 DLL 文件已重命名为 `target/lumen_hook_prev_2110b335_locked.dll` / `target/lumen_hook_prev_f9faa6b9_locked.dll` 等，重启对应进程/系统后可删除；canonical `target/release/lumen_hook.dll` 已是最终新构建 `e04421a5…`。自动化测试通过测试后缀隔离，生产使用不受影响；这也提示后续测试应在隔离桌面/VM 进行。
- 与上一构建 clean 运行（`resource_formal_10min_prev_hook_f9faa/`）的差异：上一版无 warm-up，RTRACE 11 行（seq=1 的 daemon trace 块在并发 append 中丢行）、峰值 160、idle 145–147 有 Event/IoCompletion ±2 波动、仅发现 1 个 helper pid；最终版数值见第 2 节（14 行 RTRACE 无丢行、峰值 170、idle 稳定 145、7 个一次性 helper）。两次运行均为完整 clean 正式数据，最终版为权威结果。

## 6. 修改文件（P1-4 相关）

- `crates/hook/src/lib.rs`（DAEMON_PROC 重复/关闭逻辑、测试窗口后缀）
- `crates/daemon/src/daemon.rs`（托盘图标资源 2、移除未用 app icon、测试窗口后缀、测试 delay/TTL）
- `crates/daemon/icon.rc`、`crates/daemon/build.rs`、`assets/logo/genie-tray.ico`
- `scripts/handle_attribution.py`、`scripts/resource_formal_test.py`（新增）
