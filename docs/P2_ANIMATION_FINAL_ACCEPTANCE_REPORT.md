# P2 动画体验优化最终验收报告

- 日期：2026-12-27
- 仓库：`G:\Github-Warehouse\Lumen Dock`（`main @ ce7389280d058c34311cac5ed3e2f88bb469937a`；本轮改动保留在工作区未提交，未自动 commit/push）
- 目标环境（实测）：Windows 11 10.0.26300，单显示器 1920×1080，DWM 144.01Hz，125% 缩放（120 DPI），AMD Ryzen 5 4600H（6C/12T），RTX 3060 Laptop。
- 验收结论：**CONDITIONAL PASS**
  - **核心问题（最小化单帧卡顿 / 空白间隙 / 首帧冷启动 / Restore 重复抓图 / 帧节拍不对齐 / DPI-unaware 35% 透明缺失 / 多窗口竞态）已修复并通过 A/B、真实屏幕探针、故障注入、崩溃恢复、1000 轮压力验证。**
  - 仍存在**无法在当前单屏宿主环境验证**的项目（VMware 虚拟机实测、多显示器、其它 DPI/刷新率、20 次 Explorer 重启、真实浏览器/Electron 新一轮实测、高 CPU 争用、其它窗口尺寸、窗口销毁/立即重建与热插拔）以及两项已披露限制（60s UIA TTL 过期后的安全跳过；Win11 圆角/半透明背景无逐像素 alpha）。因此整体不是无条件 PASS。

---

## 一、与原始目标 / 预算对照

| 验收项 | 目标 | 实测结果 | 结论 |
|---|---|---|---|
| 动画状态正确性 | 100% | final 20 轮 states_ok=true；rapid 210 ops、multi 20 场景、1000 轮压力、5 类注入故障、2 类 daemon 崩溃后窗口状态均正确 | **PASS** |
| 最终窗口可恢复 | 100% | 崩溃恢复 0.127s(min)/0.183s(rest)；故障注入后全部恢复可见/可最小化 | **PASS** |
| 未处理的真实窗口隐藏 | 0 | 所有异常/取消/陈旧路径均 rollback 或 watchdog 清 cloak；cloaked 残留 0 | **PASS** |
| Ghost Window 泄漏 | 0 | rapid/multi/1000 轮/故障后 `visible_windows_of_pid(daemon)` 均为 0；daemon 进程退出 Ghost 随进程回收 | **PASS** |
| 无解释的首帧空白 | 0 | minimize T9→T10 从 +29.67ms 变为 **-4.49ms**（Ghost 先于真实窗口隐藏）；屏幕 130Hz 探针空白命中 2/3→**0/3**；restore 首帧 `p_max` 可见条 0.87ms | **PASS** |
| 无解释的单帧异常卡顿 | 0 | 最终 A/B 39 条动画、975 个稳态帧间隔全部 13.89ms（p50=p95=max）；丢帧 0；raster max 9.29ms < 13.89ms 预算 | **PASS（当前环境）** |
| 丢帧率 | < 1% | 0 / 975 = **0%**（基线存在 15 个 >21ms 间隔） | **PASS** |
| 60Hz 下异常帧间隔 | ≤33.3ms | 环境为 144.01Hz（正常 2 刷新周期=13.89ms）；全部间隔=13.89ms；不硬套 60Hz 指标 | **PASS（按真实刷新率）** |
| 动画轨迹 | 无突变、无明显偏移 | 起点精确窗口 ext，终点任务栏目标中心 x=536 上沿 y=1020；逐帧运动连续单调，端点 28.5×4 条，Minimize/Restore 严格对称 | **PASS** |
| Restore | 无明显跳帧/黑屏 | cache 命中 100%（0 次 recapture）；首帧即可见（无退化跳过）；首帧合成 23.58ms p50；尾部 DwmFlush→uncloak→ack→销毁 Ghost 无黑屏 | **PASS** |
| 多窗口隔离 | 不互相干扰 | 3 窗口 20 场景 PASS（同时/staggered/cancel/bursty），worker busy 回落原生，陈旧队列 skip，无 cloak 残留 | **PASS** |
| 资源/生命周期 | 不泄漏、有界等待 | 句柄 157→155、线程 6→5、private 1.9MB 级稳定；等待全部有界（见稳定性报告）；1000 轮无增长 | **PASS** |
| 高 DPI（125%） | 物理/逻辑坐标一致 | DPI-unaware 与 PMv2 aware 两路径抓图均完整（0 透明/0 空像素）；基线 DPI-unaware 35% alpha=0 已修复 | **PASS（125%）；其它缩放 NOT VERIFIED** |
| 多显示器 | 物理坐标正确 | 代码支持 virtual screen / monitor union / secondary taskbar / top-target 镜像单测；当前单屏无法实机验证 | **NOT VERIFIED** |
| Windows 虚拟机实测 | 可进 VM 稳定运行 | 已交付 Release 包与 VM 步骤；本机宿主实测通过，未在 VMware 复测 | **NOT VERIFIED** |
| 120/60/90/165/240Hz 实机 | 帧节拍对齐 | 分频规则单测覆盖；144.01Hz 实机验证 | **NOT VERIFIED（仅 144Hz 实机）** |
| 20 次 Explorer 重启 | 任务栏重建/恢复 | 代码保留 TaskbarCreated/缓存失效；宿主活跃桌面不宜反复杀 Explorer | **NOT VERIFIED** |

---

## 二、必须回答的 12 个问题

1. **最初的一帧卡顿究竟是什么原因？**
   是多因素叠加，按贡献排序：
   - **最小化空白间隙（最明显的一帧“消失/没动画”）**：P2-A 去掉首帧 gate 后，Hook 在 `orig minimize` 前同步抓图 22.3ms，真实窗口在 T9=27–31ms 就最小化消失，而 daemon 还要做 Ghost 创建（6ms）+ 首帧光栅（12–14ms）+ 提交/DwmFlush（9–11ms），Ghost 首帧到 T10=55.9ms（p95 66.9ms）才出现，中间 **29.7ms（p95 34.4ms）纯空白**；屏幕 130Hz 探针在 3 轮中抓到 2 轮空白。Windhawk macOS 版对此有 200ms 首帧 gate，旧 Genie 版没有。
   - **60Hz 固定节拍与 144Hz 显示器非整数倍 vsync 节拍**：16.67ms=2.4×刷新周期，DWM 呈现必在 2/3 vsync（13.89/20.83ms）间摆动；同时相对 waitable timer 每次过冲使 p50 到 16.53ms、p95 18.54ms、max 21.78ms（restore max 19.88ms）。即使平均 60fps，单帧仍会突然变长，形成“偶发一帧卡顿”。
   - **稳态光栅余量不足**：全窗帧标量 raster p95 11.7ms、max 16.9ms，加 submit 1.2ms 后贴近/超过 16.67ms 预算，偶尔触发下一帧跳步/间隔 27.97ms；首帧冷启动 raster 更达 12–14.5ms。
   - **Restore 首帧退化与重复抓图**：`p=1` 网格零高度被跳过，白等 1 个 16.7ms 帧；随后每轮 daemon 再 `PrintWindow` 22.9–23.6ms，T0→首帧 64.6ms。
   - **DPI-unaware 快照 35% 透明缺失**：基线 `PrintWindow` 只填充左上 980×680，ext 1207×841 中 35% alpha=0，动画中出现黑洞/缺块。
   - **竞态/取消放大（测试新发现）**：`acquire_in_flight` 的 `Sleep(1)`×180 在默认 15.6ms timer 粒度下阻塞 UI 2.8s，导致多窗口 bursty 场景 cloak 残留 4/20 失败。

2. **哪些代码被修改？**
   见第六节完整清单：新增 `crates/capture`（共享 DPI-aware 抓图）；`crates/hook/src/lib.rs`（gate/busy/cancel/done 等待/事件释放）；`crates/daemon/src/render.rs`（整数分频绝对节拍+提交窗口+AVX2 raster+端点 `p_max`+取消）；`crates/daemon/src/daemon.rs`（零拷贝 `MappedSnapshot` 缓存、stale skip、统一 rollback、event RAII、WorkerBusy）；`crates/geometry/src/lib.rs`（`warp_grid_into`/`lamp_p_max`）；`crates/protocol`（新增事件名常量/名，无结构布局变化）；`crates/daemon/src/capture.rs`/`crates/test-app`/`crates/uia-helper`（测试模式/故障注入）；新增 6 个 validation 脚本并更新 timeline 脚本。

3. **Windhawk 哪些设计值得借鉴？**
   - 首帧 gate + 首帧 `DwmFlush` + 事件释放（macos `:2562-2583`、`:1642-1648`）。
   - 刷新率相关的帧节拍：`hz*2` 分频/高精度 waitable timer/超预算 `SwitchToThread`（macos `:1425-1439`, `:1656-1671`）；不逐帧 `DwmFlush` 避免 render+vsync 串行化。
   - Restore 复用 minimize 快照缓存（macos `:2497-2552`）。
   - `PrintWindow(PW_RENDERFULLCONTENT)` 仅抓窗口表面（macos `:2458-2494`）而不是屏幕 BitBlt。
   - `DWMWA_CLOAK` + `DWMWA_TRANSITIONS_FORCEDISABLED` 的现代 DWM 交接；BailOut/失败恢复真实窗口。
   - Smoothstep 缓动与 lamp 网格曲线；虚拟桌面物理坐标 + 每显示器 DPI 意识。

4. **哪些设计没有采用？为什么？**
   - **D3D11 + DirectComposition GPU 路径（PR #6225）**：历史 GPU 路线 NO-GO 未重开；Review 暴露 stale window class/线程未 join 崩溃、全进程静态导入 DLL、shader 预热 1.2s CPU spike、每次动画建设备/多窗口开销、UI 线程 capture+500ms 首帧等待、屏幕 BitBlt 遮挡与 DPI 混用；而 CPU 路线优化后稳态 raster p95 6.03–6.38ms、帧间隔精确 13.89ms，无明显硬瓶颈。
   - **在目标应用进程内常驻渲染线程/大缓存**：会把资源与崩溃域扩散到每个应用；Lumen 保持单 daemon worker + 有 TTL 的单条快照缓存。
   - **屏幕 BitBlt 作为主抓图**：会抓到遮挡窗口/任务栏且随桌面内容变化；只保留 `PrintWindow` 并做失败回落。
   - **恢复用 `WS_EX_LAYERED alpha=0` 隐藏真实窗口**：会改应用扩展样式、与现代渲染框架冲突；继续用 DWM cloak。
   - **无 TTL 永久快照缓存/固定 200ms Hook 等待**：Lumen 用 120s TTL+HWND/PID/ctime/DPI/rect 校验；gate 取 110ms 且在 daemon busy/exit 时立即唤醒。
   - **逐帧 DwmFlush**：改为绝对目标+提交窗口，仅首尾帧 DwmFlush。

5. **最小化首帧延迟改善多少？**
   - T0→首帧实际合成(T10)：**55.91 → 39.06ms（p50，-30.1%）**；p95 **66.90→47.65ms（-28.8%）**；max **68.99→49.47ms（-28.3%）**。
   - T0→Ghost `ShowWindow`：48.83→32.52ms（-33.4%）。
   - 空白间隙 T9→T10：**+29.67ms → -4.49ms**（Ghost 先于真实窗口隐藏 4.5ms）；真实屏幕空白样本 2/3→0/3。
   - Restore T0→首帧合成：**64.63→23.58ms（-63.5%）**；真实屏幕首动探针 64.65→24.73ms（-61.7%，`blank_opt_final`；`screen_opt_final` 20.09ms）。
   - Hook 捕获本身：22.33→16.78ms（-24.9%，p95 25.28→20.81ms）；daemon 映射/拷贝 2.72→0.10ms（零拷贝）。

6. **稳态帧时间改善多少？**
   - 稳态 raster p50：minimize **4.84→3.10ms（-36.0%）**；restore **7.17→3.66ms（-49.0%）**。
   - 稳态 raster p95：minimize **11.69→6.38ms（-45.4%）**；restore **11.56→6.03ms（-47.8%）**。
   - 稳态 raster max：minimize 11.89→6.57ms（单次运行 16.93→9.29ms）；restore 13.34→6.41ms（15.99→7.60ms）。
   - 首帧 raster：minimize 11.95→6.67ms；restore 退化首帧跳过→0.87ms 可见条。
   - 稳态 submit p95 中位 1.31–1.37ms；帧工作总耗时余量由 ~4ms 提升到 ~5.7–6.6ms（p95 8.16/7.29ms vs 13.89ms）。

7. **最大帧间隔改善多少？**
   - Minimize 帧间隔 max：中位 **21.78→13.89ms（-36.2%）**；p95 18.54→13.89ms；极端单次 27.97→13.89ms（-50.3%）。
   - Restore 帧间隔 max：19.88→13.89ms（-30.1%）；p95 19.18→13.89ms。
   - 全部 361+400 个基线稳态间隔中 >21ms 有 15 个；优化后 475+500 个间隔 **全部 ≤13.89ms 档，>21ms 为 0**，`dropped_frames=0`。

8. **是否还有偶发卡顿？**
   在当前 144.01Hz 环境、975 个稳态帧与 1000 轮压力/稳定性测试中：未观察到丢帧或 unexplained 单帧卡顿（呈现目标间隔全部 13.89ms，屏幕探针无空白，raster p95 中位 6.38/6.03ms、单次运行最大 9.29ms）。仍需诚实披露残余：
   - Hook `PrintWindow` 自身 ~10–15ms 仍在 UI 线程同步执行；gate 等待为有界 110ms，慢冷启动时 minimize 响应仍可能接近 40–50ms（已无空白间隙，但点击到动画启动仍有抓图固有成本）。
   - 首帧 `DwmFlush` 耗时 5–12ms 随 DWM 队列浮动；本机首帧总延迟 p95 47.65ms，属于已测得范围，不能保证 VM 低配调度下无更长停顿。
   - 60s UIA 缓存 TTL 过期且光标不在任务栏时，第一次 minimize/restore 会安全跳过动画（不快、不错位，但用户体感是“这次没动画”）；随后异步解析恢复。属于 P2-B 安全边界，未擅自放宽。
   - 未验证的 VM/多显示器/其它刷新率/高负载环境不能排除新的环境相关性卡顿。

9. **Minimize 和 Restore 是否都稳定？**
   是（已测环境）：
   - 最终 timeline：19 次 minimize + 20 次 restore（首轮冷 UIA 安全跳过 1 次 min）states_ok=true，全部 26/26 帧非退化、0 丢帧；Minimize 与 Restore 端点/进度严格对称。
   - 稳定性：rapid 210 ops（153 cancel）、multi 20 场景（3 窗口，65 动画/44 skip/17 cancel）、faults 5 项、crash_test min/rest（恢复 0.127s/0.183s）、1000 轮顺序循环全部 PASS；稳定后 Ghost 可见残留 0、cloak 残留 0、句柄/线程/私有内存不随轮次增长。
   - 残余限制：60s UIA TTL 过期跳过（安全回落，见问题 8）；Win11 圆角/半透明窗口黑角（视觉限制）。

10. **是否存在异常回滚、黑屏、窗口无法恢复？**
    未发现。故障注入与崩溃测试证据：
    - min/restore 快照失败、ghost 创建失败、UIA helper 超时（3s sleep 被 1.5s deadline 终止）、helper 异常退出（exit 7）：均安全回滚/原生回落，最终窗口状态正确。
    - daemon 在 minimize/restore 动画中途被杀：Hook 看门狗在 daemon 进程退出时立刻清 cloak/transitions，恢复耗时 **0.127s / 0.183s**，窗口最终可见且 cloak=0。
    - 快速连续/多窗口 bursty 取消与陈旧事件：cloaked 残留 0，窗口可继续 min/rest；此前发现的 2.8s `Sleep(1)` 阻塞已修复，压测从 4/20 失败变为 20/20 通过。
    - 基线 DPI-unaware 抓图 35% 透明孔已修复为 0 透明孔，不会出现快照黑块/透明洞。

11. **多窗口、多显示器和高 DPI 是否验证？**
    - **多窗口：已验证（PASS）**。3 个窗口 20 场景：同时全最小化/全恢复、staggered、取消级联、bursty 混合；worker busy 时其它窗口原生回落不互相阻塞；stale skip 不留幽灵/隐藏窗口。
    - **高 DPI：125%（120DPI）已验证（PASS）**。DPI-unaware 测试窗与 PMv2 aware 测试窗均抓图完整（0 透明/0 空像素）；DPI-aware timeline states_ok。其它缩放（100/150/200%、混合 DPI）**NOT VERIFIED**。
    - **多显示器：NOT VERIFIED**。当前为单显示器；几何镜像/虚拟屏裁剪/次级任务栏查找有单测与代码保留，但无实机第二屏/负坐标/纵向屏验证；需在隔离 VM 配置多屏验证。
    - 其它刷新率（60/90/120/165/240Hz）仅有分频单测，无实机显示验证（NOT VERIFIED）。

12. **最终 Release 是否可用于 Windows 虚拟机实测？**
    **可以用于 VM 实测（在披露限制前提下推荐）**。最终 Release 二进制位于 `target/p2_animation_final_evidence/bin_final/`（同时保留原始 `target/release/`），包含 `lumendockd.exe`、`lumen_hook.dll`、`lumen-uia-helper.exe`、`lumen-launch.exe`、`lumen-test-app.exe`，已在本机 125% DPI/144Hz 环境通过 A/B、真实屏幕、稳定性/故障/崩溃/1000 轮验证。VM 实测步骤见第四节。

---

## 三、关键 A/B 数据速览（完整见 `docs/P2_ANIMATION_STUTTER_ROOT_CAUSE_REPORT.md`）

| 指标 | 基线 minimize | 优化 minimize | 基线 restore | 优化 restore |
|---|---|---|---|---|
| T0→首帧合成 p50/p95 (ms) | 55.91 / 66.90 | **39.06 / 47.65** | 64.63 / 69.10 | **23.58 / 26.59** |
| T9→T10（空白间隙）p50 (ms) | +29.67 | **-4.49** | +58.78 | **+18.32** |
| Hook 捕获 p50/p95 (ms) | 22.33 / 25.28 | **16.78 / 20.81** | - | - |
| daemon restore 抓图 p50 | - | - | 23.17 | **0（cache 100%）** |
| 首帧 raster p50 (ms) | 11.95 | **6.67** | 0（退化跳过） | **0.87** |
| 稳态 raster p95 (ms) | 11.69 | **6.38** | 11.56 | **6.03** |
| 帧间隔 p50/p95/max (ms) | 16.53/18.54/21.78 | **13.89/13.89/13.89** | 17.61/19.18/19.88 | **13.89/13.89/13.89** |
| 帧数 / 退化帧 / 丢帧 | 20 / 2 / 有 | **26 / 0 / 0** | 21 / 1 / 有 | **26 / 0 / 0** |
| 屏幕空白命中 / restore 首动 | - / 64.65ms | **0/3 / 24.73ms** | | |
| 抓图透明像素占比 | **35.0%** | **0%** | | |

---

## 四、最终交付物、哈希与 Windows 虚拟机实测步骤

### 4.1 最终构建产物与 SHA256
最终二进制目录：`target/p2_animation_final_evidence/bin_final/`（自 `target/release/` 复制）
| 文件 | 大小 (bytes) | SHA256 |
|---|---|---|
| `lumendockd.exe` | 543232 | `1910C7B36A32048C5903C0E586ABFFD15C17A47FF0E0549F57797AB0EF5258AF` |
| `lumen_hook.dll` | 220672 | `EC27BA9469F94ED380C7848BFFD12D509B1BAC185207C9E6DC85BE4B3B4F52C8` |
| `lumen-uia-helper.exe` | 236544 | `C3C3D536595B2D2D5DB7F89646A3D09DDA0C0AA250063F2163B7E1ABA8A8A5C0` |
| `lumen-launch.exe` | 233472 | `5C9BB32FBC1DA6D6C0D79D4F698F68BCF84D939B55876ED9E2264BDF5772237B` |
| `lumen-test-app.exe` | 148480 | `F41124DFBD39681917669B9AE23D2F4DA5FE1A93D37FFA0375A20AE7E3691256` |

- 完整证据清单：`target/p2_animation_final_evidence/manifest.json`
- 环境信息：`target/p2_animation_final_evidence/env_info.txt`
- 构建命令：`cargo build --release`；单元测试 `cargo test --workspace`；静态检查 `cargo clippy --workspace --all-targets -- -D warnings`（全部通过；本机无 Inno Setup ISCC.exe，未重新生成安装器 exe；安装脚本 `installer/LumenDock.iss` 未改动，如需安装器可在有 ISCC 的环境执行 `ISCC.exe installer\LumenDock.iss`）。

### 4.2 VM 实测步骤
1. 将 `bin_final/` 整个目录（至少 `lumendockd.exe`、`lumen_hook.dll`、`lumen-uia-helper.exe`、`lumen-launch.exe`、`lumen-test-app.exe`）复制到 Windows 11 x64 VM 的同一目录（如 `C:\LumenDock\`）。
2. 双击 `lumen-launch.exe`（或命令行 `lumendockd.exe daemon --inject-explorer --auto-inject`）。确认托盘出现 Lumen 图标；`lumendockd.exe probe` 应输出 taskbar/refresh_hz/DPI/Explorer PID。
3. 分别打开：
   - `lumen-test-app.exe`（DPI-unaware 测试窗）→ 最小化/恢复，观察无黑块、无空白间隙、收束顺畅；
   - 系统设置/记事本/资源管理器（现代 DPI-aware 窗口）→ 标题栏最小化按钮/任务栏点击恢复；
   - Edge/Chrome 或任意 Electron 应用 → 最小化/恢复，确认无 35%/黑洞缺失与位置跳变。
4. 复测快速操作：连续点任务栏/标题栏最小化与恢复；同时开 2–3 个窗口交替操作；确认无残留窗口、无窗口卡在隐藏/不可恢复。
5. 需要量化日志时：设置环境变量 `LUMEN_TRACE_FILE=C:\temp\lumen_trace.log` 后启动 daemon + `lumen-test-app.exe`，重复最小化/恢复，检查 `HOOKTRACE/DEVENT/RTRACE/RFRAME` 中 T0–T14 与 `interval` 是否接近显示刷新率整数倍；daemon 控制台会输出 `ANIM ... frames=26/26 deg=0 dropped=0 ... cache_hit=1`。
6. 退出：右键托盘图标 → 退出 Lumen Dock（确认 `lumendockd.exe` 进程消失）。
7. 多显示器/不同缩放/刷新率 VM 测试：切换 100%/150%/200% 缩放、60Hz/120Hz 刷新率、添加第二虚拟显示器，复测上述步骤，重点检查任务栏图标目标 x、Ghost 起点/终点与抓图内容完整。

---

## 五、证据目录索引（`target/p2_animation_final_evidence/`）

- `env_info.txt`：OS/CPU/GPU/DPI/刷新率/Rust/Python/Git 状态
- `bin_baseline/`：基线可执行（带埋点、与优化前行为一致）；`bin_final/`：最终可执行
- `runs/final_baseline/`、`runs/final_opt/`、`runs/final_opt_dpi_aware/`：20/20/5 轮完整 T0–T14 trace、frame CSV、metrics、timeline.json
- `runs/ab_summary.json`、`runs/ab_summary_frames.csv`、`runs/ab_summary_stdout.txt`：A/B 聚合与逐帧数据
- `runs/blank_baseline_v3/`、`runs/blank_opt1/`、`runs/blank_opt_final/`：真实屏幕空白/恢复首动探针（最终 `blank_opt_final`：0/3 空白，restore 首动 24.73ms）
- `runs/screen_baseline_v4/`、`runs/screen_opt1/`、`runs/screen_opt_final/`、`runs/keyframes_opt/`：真实屏幕关键帧 PNG/蒙太奇（最终 `screen_opt_final` 0 空白、restore 首动 20.09ms；`keyframes_opt` 10 帧 + `keyframes_montage.png`）
- `runs/cadence_baseline_v3/`、`runs/cadence_opt_v3/`、`runs/cadence_opt_final/`：窄条真实屏幕更新间隔（7–8ms 采样分辨率，见根因报告说明）
- `capture_baseline.bmp/png`（35% 透明）vs `capture_opt.bmp/png`、`capture_opt_dpi_aware.bmp/png`（0 透明）
- `runs/stability_final/stability.json`：rapid 210 ops / multi 20 场景 / 5 类故障注入
- `runs/crash_final_min/`、`runs/crash_final_rest/`：daemon 崩溃恢复
- `runs/stress_1000/stress_1000.json`：1000 轮 Min/Rest 生命周期；`runs/stress_attempt_ttl_fallback/`、`runs/stress_attempt_ttl_cursor_moved/`：60s TTL 安全跳过取证
- `runs/resource_final/resources.json`：空闲/动画中/动画后资源
- `visual_motion_profile.csv`：25 间隔/26 帧 Minimize/Restore 对称轨迹运动学
- `manifest.json`：全部证据文件 + 最终二进制 SHA256 清单
- `windhawk_ref/`：Windhawk 主项目/genie/macos/PR #6225 源码与 Review 留档

---

## 六、修改文件清单

新增：
- `crates/capture/Cargo.toml`、`crates/capture/src/lib.rs`（共享抓图：PrintWindow + DPI-unaware 双线性 + alpha 修复 + 空图失败）
- `scripts/anim_timeline_test.py`（更新：完整 T0–T14 埋点解析/A-B/时序）
- `scripts/anim_blank_probe.py`、`scripts/anim_screen_probe.py`、`scripts/anim_cadence_probe.py`、`scripts/anim_keyframes.py`
- `scripts/anim_stability_test.py`（rapid/multi/faults）、`scripts/anim_stress_1000.py`、`scripts/analyze_ab.py`
- 报告：`docs/WINDHAWK_INTERACTION_AND_ANIMATION_RESEARCH.md`、`docs/P2_ANIMATION_STUTTER_ROOT_CAUSE_REPORT.md`、`docs/P2_ANIMATION_VISUAL_QUALITY_REPORT.md`、`docs/P2_ANIMATION_STABILITY_AND_FALLBACK_REPORT.md`、本报告

修改：
- `Cargo.toml`、`Cargo.lock`（workspace 加入 `crates/capture`）
- `crates/protocol/src/lib.rs`（新增 cancel/ANIM_BUSY/WORKER_BUSY 事件名常量；不改变 `SnapshotHeader`/`HookEvent` 布局）
- `crates/hook/Cargo.toml`、`crates/hook/src/lib.rs`（capture 包装、有界首帧 gate、active/cancel/done 事件等待、WorkerBusy 原生回落、事件补发、trace）
- `crates/daemon/Cargo.toml`、`crates/daemon/src/capture.rs`、`crates/daemon/src/daemon.rs`、`crates/daemon/src/render.rs`（详见根因报告）
- `crates/geometry/src/lib.rs`（`warp_grid_into`、`lamp_p_max` + 单测）
- `crates/test-app/Cargo.toml`、`crates/test-app/src/main.rs`（测试用 DPI-aware/尺寸 env）
- `crates/uia-helper/src/main.rs`（测试用 UIA helper 挂起/退出故障 env）
