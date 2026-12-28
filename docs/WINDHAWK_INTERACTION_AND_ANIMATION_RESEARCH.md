# Windhawk 交互与动画源码研究及 Lumen Dock 对照报告

- 日期：2026-12-27
- 仓库：`G:\Github-Warehouse\Lumen Dock`（GitHub `SorenLorn/Genie`）
- 研究基线：`main @ ce7389280d058c34311cac5ed3e2f88bb469937a`（本轮优化改动保留在工作区，未自动提交）
- 本地留档源码（证据目录，gitignored）：
  - `target/p2_animation_final_evidence/windhawk_ref/genie-minimize-animation.wh.cpp`
  - `target/p2_animation_final_evidence/windhawk_ref/macos-minimize-animation.wh.cpp`
  - `target/p2_animation_final_evidence/windhawk_ref/pr6225.diff`
  - `target/p2_animation_final_evidence/windhawk_ref/pr6225_review.txt`
  - `target/p2_animation_final_evidence/windhawk_ref/windhawk_main/{ARCHITECTURE.md,dll_inject.cpp,mod.h,mod.cpp,all_processes_injector.cpp,new_process_injector.cpp}`

> 说明：本轮没有直接复制 Windhawk 代码，而是对真实源码逐段阅读、提取设计经验，并结合 Lumen Dock 的 Rust Hook + daemon + 共享内存 + 独立 UIA Helper + CPU 光栅架构实施最小必要改造。所有行号均指上述本地留档源码文件。

---

## 一、Windhawk 主项目：注入、Hook 生命周期与 UI 线程影响

### 1.1 体系结构

`windhawk_main/ARCHITECTURE.md:1-27` 描述 Windhawk 由 `windhawk.exe` 与 32/64 位 `windhawk.dll` 引擎组成，通过全局注入把编译好的 mod DLL 加载到目标进程。`all_processes_injector.cpp` 与 `new_process_injector.cpp` 负责枚举已有进程与新进程；64 位/32 位/WOW64 通过 `NtCreateThreadEx` / 远程线程调用 `LoadLibraryW` 或 shellcode 跳板完成注入（`windhawk_main/dll_inject.cpp:548-567`、`:776-820`、`:816-827`）。

这与 Lumen Dock 的边界一致：Hook DLL 本身只做极薄的进程内拦截与通知，渲染、UIA、COM 等重逻辑不放在每个目标进程内，避免污染宿主进程的 CPU/内存/句柄/模块集合。

### 1.2 Hook 安装、卸载与异常退出

- `LoadedMod::Uninitialize` 在卸载时调用 mod 的 `Wh_ModUninit` 导出函数（`windhawk_main/mod.cpp:1609-1616`；`BeforeUninit` 见 `:1578-1587`），并置 `m_uninitializing` 禁止再安装/移除/应用 Hook（`mod.cpp:2027-2075`、`:2117-2118`）。
- 这意味着 mod 必须在 `Wh_ModUninit` 之前停止并 join 自己的线程、注销窗口类、释放全局缓存资源；否则 DLL 被 `FreeLibrary` 后残留线程/回调会访问已卸载代码。
- 但 Windhawk 主引擎只提供机制；是否安全卸载取决于 mod 自身实现。PR #6225 的 AI Review 明确指出该 mod 的 `Wh_ModUninit` 仅轮询计数器而未 join 线程，卸载后线程仍可能访问 mod 镜像导致宿主崩溃（`pr6225_review.txt:41-43`）。

**对 Lumen Dock 的映射：**
- Lumen 的 Hook 由 daemon `CreateRemoteThread` + `LoadLibraryW` 注入（`crates/daemon/src/win.rs` `inject_dll`），每个目标进程只驻留 RGB 截图/共享段/事件与 MinHook detours，不加载 UIA、D3D、COM，不创建长驻渲染设备。
- 所有动画线程都在 daemon 进程的单一 `lumen-anim-worker` 中；Hook 侧的 `cleanup_thread` 是短生命周期线程，daemon 进程退出后由 `DAEMON_PROC` 句柄感知并立即清理 DWM cloak/transitions、释放 in-flight 状态（`crates/hook/src/lib.rs` `cleanup_impl`）。
- Hook 回调（`show_window_hook` / `def_window_proc_hook` 等）运行在目标窗口的 UI 线程。本轮特别注意：任何在 Hook 线程内的等待都必须是**有界**的，且不能在 daemon 正忙时继续阻塞其它窗口的 UI 线程；见第六节。

### 1.3 多进程隔离与自身资源

Windhawk 每个进程加载一份 mod DLL，缓存/工作线程按进程隔离；Lumen 采用的是相反的集中式架构：单 daemon 负责渲染与调度，目标进程 Hook 只负责窗口状态检测、进程内截图（minimize）和 cloak 握手（restore）。两者各有取舍：
- Windhawk 优点：崩溃域按进程隔离；可直接读取目标窗口 DC/UI 状态。
- Lumen 优点：只维护一个渲染进程、一个 Ghost 窗口，全局 GPU/CPU 内存、句柄与动画串行化可控；UIA 独立 Helper 进一步隔离了 COM/UIA 句柄常驻成本。
- Lumen 代价：共享段/命名事件跨进程交接必须防 torn read、句柄生命周期和等待超时；单 worker 串行需要显式处理多窗口排队、过期事件与取消。

---

## 二、Genie Minimize Animation（`genie-minimize-animation.wh.cpp`）源码分析

### 2.1 Hook 入口与调用时机

| 函数 / 行号 | 行为 |
|---|---|
| `ShowWindow_Hook` (`:321-339`) | `SW_MINIMIZE`/`SW_SHOWMINIMIZED`/`SW_SHOWMINNOACTIVE`：先 `SetDwmTransitions(hWnd, FALSE)`，`StartGenieAnim(hWnd, FALSE)`，立即 `ShowWindow_Original(hWnd, nCmdShow)`；`SW_RESTORE`/`SW_SHOWNORMAL` 且 `IsIconic`：禁用 transitions，给真实窗口加 `WS_EX_LAYERED` + `SetLayeredWindowAttributes(alpha=0)`，调用原 restore，再 `StartGenieAnim(hWnd, TRUE)` |
| `DefWindowProcW_Hook` (`:341-372`) | `WM_SYSCOMMAND` 的 `SC_MINIMIZE`/`SC_RESTORE` 走相同流程；`WM_DESTROY` 清理该 HWND 的截图/图标位置缓存 |
| `Wh_ModInit` (`:374-380`) | Hook `DefWindowProcW` 和 `ShowWindow` |
| `Wh_ModUninit` (`:382-391`) | 清空截图缓存与图标位置 |

**关键时序问题（为何 Lumen P2-A 的“去掉 gate”会留下空白间隙）：**
`ShowWindow_Hook:324-325` 在 `StartGenieAnim` 返回后**立即**执行原始 minimize；而 `StartGenieAnim:315` 只是 `CreateThread(..., GhostAnimationThread, ...)`，线程尚未创建 Ghost 窗口、尚未输出首帧，真实窗口就已最小化消失。Windhawk genie 之所以“看起来顺”，是因为它用 `BitBlt` 抓屏仅数毫秒且 Ghost 线程创建很快；在 CPU 较慢/虚拟机/窗口较大时，就会先出现真实窗口消失、Ghost 迟到的空白间隙。macOS 版后来正是为此加入了显式首帧 gate（见 3.3）。

### 2.2 快照获取与缓存

`StartGenieAnim` (`:233-316`) 在窗口所在 UI 线程上**同步**执行截图：
- 最小化（falling）：`BitBlt(hMemDC, ..., hScreenDC, rect.left, rect.top, SRCCOPY)`（`:298`），同时把抓到的图复制到 `g_SnapshotCache[hWnd]`（`:300-310`）。
- 恢复（rising）：优先从 `g_SnapshotCache[hWnd]` 复用并 `BitBlt` 出来（`:278-293`），缓存缺失时回退 `PrintWindow(hWnd, hMemDC, PW_CLIENTONLY | 0x2)`（`:295`）。

问题与经验：
1. 屏幕 `BitBlt` 会抓到窗口上方的其它窗口/任务栏；macOS 版因此改回 `PrintWindow(PW_RENDERFULLCONTENT)`（`macos-minimize-animation.wh.cpp:2458-2494`），并保留屏幕抓取仅用于关闭前景窗口的 Chromium 特例（`:2482-2488`）。
2. 缓存无 TTL、只在恢复/销毁/卸载时释放；窗口内容可能过期。
3. 同步截图在目标 UI 线程执行，成本直接叠加到 minimize 响应上；PR #6225 的 D3D 版同样在 UI 线程做 capture，Review 指出在慢 GPU 上可阻塞至 50ms（`pr6225_review.txt:131`）。

### 2.3 动画线程、时间推进与帧同步

`GhostAnimationThread` (`:82-229`)：
- 创建 `WS_EX_LAYERED` Ghost window（`:92`），使用 `CreateCompatibleBitmap` / DIB 缩放绘制。
- 时间推进：`elapsedMs / durationMs`，线性 `progress`；`t = isRising ? 1-progress : progress`（`:128-146`）。默认 `duration_ms = 450`（`:26`、`:65`）。
- 变换：`moveX = 1-(1-t)^6`、`moveY = 0.70*t^2 + 0.10*t`、`scaleX = 1-0.95*1.8*t`（下限 0.05）、`scaleY = 1-0.70*t^2`；`t>0.6` 时线性降低 alpha（`:148-171`）。
- 每帧 `UpdateLayeredWindow` 一次提交几何、尺寸、alpha；首帧 `ShowWindow(SW_SHOWNOACTIVATE)`（`:174-190`）。
- 每帧调用 `DwmFlush()`（`:202`）作为 vsync gate，注释说明“时间驱动进度 + 每帧 DwmFlush 保证每个渲染帧都对应一个显示帧，避免 DWM 合并造成的抖动”。

### 2.4 线程与资源生命周期

- 动画线程 handle 创建后未保存、未 join（`:315`）；每个动画新建/销毁 GDI bitmap/DC（`:273-314`、teardown `:206-228`）。
- 对 restore 使用 `WS_EX_LAYERED + alpha=0` 隐藏真实窗口，结束时恢复 alpha 与 `GWL_EXSTYLE`（`:218-228`）。这在 Lumen Dock 的窗口上不如 DWM cloak 稳定（winit/tao/WebView2/现代 UWP 对分层样式敏感，且会改变应用自己的 `GWL_EXSTYLE`）。

---

## 三、MacOS Minimize Animation（`macos-minimize-animation.wh.cpp`）源码分析

该 mod 约 3334 行，是现代 Genie 动画的重要参考；Lumen Dock 的几何曲线（`lamp_vertex_macos`）即参照其 MIT 许可实现。

### 3.1 Hook 与窗口状态交接

- 同样 Hook `ShowWindow`、`SetWindowProp`/`SetWindowPlacement`/`DefWindowProcW`/`CloseWindow` 等（`Wh_ModInit:3265-3288`；`ShowWindow_Hook:2980`，`DefWindowProcW_Hook:3024`）。
- 隐藏真实窗口主要用 **DWM cloak**（`DWMWA_CLOAK`，`SetDwmCloak:696-700`）而不是 layered alpha；在恢复阶段先把真实窗口 cloak 再调用原始 restore，动画结束后在 Ghost 覆盖下 uncloak（teardown `:1680-1698`），对现代应用兼容性更好。
- 每个 HWND 用 `g_AnimActive` 集合保证同一窗口同时只有一个动画（`:504-510`，`:2598-2601`）。

### 3.2 快照获取、缓存与 DPI/多显示器

- `CaptureNow` (`:2463-2494`)：`CreateDIBSection`（rawW×rawH），默认 `PrintWindow(hWnd, hTempDC, PW_RENDERFULLCONTENT)`（`:2488`），`GdiFlush`，随后 `CopySnapshot` 把 raw 区域裁到 `DWMWA_EXTENDED_FRAME_BOUNDS` 矩形并保留预乘 alpha。
- fallback 仅在关闭前景窗口时使用屏幕 `BitBlt`（`:2482-2488`），注释指出 Chromium 关闭期 `PrintWindow` 可能只返回标题栏。
- 截图缓存 `g_SnapshotCache` (`:499-504`)：minimize 成功后将快照写入缓存（`:2534-2552`），restore 优先复用缓存（`:2497-2519`），窗口尺寸不匹配或缓存缺失时才重新 capture；每次动画入口清理失效 HWND 缓存（`:2201-2210`）；卸载时释放全部缓存（`Wh_ModUninit:3301-3332`）。
- 多显示器/物理坐标：使用虚拟桌面坐标 `SM_XVIRTUALSCREEN` 等（`:1181`），`GetDpiForMonitor` 动态加载计算 DPI（`:1230-1232`），网格坐标全部在虚拟桌面物理坐标中计算，仅在最后减去 canvas 原点（注释 `:1463-1470`）。
- UIA 任务栏目标解析（`:831-980`）在 mod 进程内直接 `CoCreateInstance(CUIAutomation8)`（`:863-870`），按标题/进程/AppId 打分并缓存 `g_IconPositions` / `g_ProcessIconPositions`（`:980-987`、`:2339`）。Lumen Dock 将这部分拆分为独立一次性的 `lumen-uia-helper.exe`，避免在 daemon 内常驻 UIA/COM 句柄（历史 P2-C-P0-1/P0-3 结论）。

### 3.3 首帧 gate：解决“真实窗口先消失、Ghost 后出现”

这是本轮最重要的借鉴点：
- minimize 时创建 `hFirstFrameShown` 事件并复制句柄给动画线程（`:2562-2571`）。
- Hook 线程在调用原始 minimize 之前执行 `WaitForSingleObject(hFirstShown, 200)`（`:2571-2583`），注释明确：“capped: worst case = old behavior”。
- 动画线程在非退化首帧 `UpdateLayeredWindow` 之后调用一次 `DwmFlush()` 保证已合成到屏幕，然后 `SetEvent(data->hFirstFrameShown)`（`:1642-1648`）。后续帧不再逐帧 `DwmFlush`。
- teardown 或提前 BailOut 时也会 `SetEvent(hFirstFrameShown)` 防止 Hook 永久等待（`:1715-1720`、`:2133-2135`）。

### 3.4 帧节奏：2×刷新率 + 高精度 WaitableTimer + Smoothstep

- 注释 `:1420-1424` 解释：旧版逐帧 `DwmFlush` 导致 “render_time + vsync 串行化”，在快显示器上把交付帧数砍半；因此改为**速率限制器**而不是逐帧 vsync gate。
- 帧间隔：查询 `DwmGetCompositionTimingInfo` 的 `rateRefresh`，设 `frameIntervalMs = 1000 / (hz * 2.0)`（`:1425-1430`）；不可用时回退 240Hz。
- 计时器：`CreateWaitableTimerExW(..., CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, ...)`，失败则普通 waitable timer（`:1431-1439`）。
- 时间推进：`elapsedMs = (qpcNow - qpcStart) / freq`；`raw_p = fmin(elapsedMs/animDur, 1)`；`eased_p = raw^2*(3-2*raw)`（smoothstep）；`t = isRising ? 1-eased_p : eased_p`（`:1445-1451`）。
- 每帧等待：`waitMs = frameIntervalMs - spentMs`，`>0.1` 用 `SetWaitableTimer` 相对等待，超预算时 `SwitchToThread()` 让出时间片而不是 busy spin（`:1656-1671`）。
- 退化帧：`degenerate` 为真时不提交/不显示，保持 Ghost 隐藏（restore）或保留上一帧（minimize），注释认为尾端塌缩“both invisible to the eye”（`:1617-1629`）。
- 线程优先级 `THREAD_PRIORITY_HIGHEST`（`:1211`、`:1785`），但非 `TIME_CRITICAL`；每个 worker 由 `MacGenieSpawnWorker` 启动并受卸载协调保护（`:540-560`）。

**对照实测发现：**
- Lumen Dock 基线是 60Hz 上限的固定定时器节奏，在 144.01Hz 显示器上每 16.67ms 一帧，不是 6.94ms 刷新周期的整数倍（2.4×），DWM 呈现必然在 2 个 vsync（13.89ms）与 3 个 vsync（20.83ms）之间交替；这与实测 `interval_max` 19–22ms、`first_dwmflush` 8–11ms、偶发 30ms 间隔吻合。
- 直接照搬 `hz*2` 在 144Hz 上得到 72fps（13.89ms），是刷新周期的整数倍（2×）；本轮采用“刷新率整数分频且落在 45–80Hz 舒适区”的推广规则，并用**绝对 QPC 目标 + 提交窗口**代替单纯相对等待，以避免 Windows 定时器唤醒抖动累积成帧相位漂移（详见 `docs/P2_ANIMATION_STUTTER_ROOT_CAUSE_REPORT.md`）。
- macOS 版的 `degenerate` 不提交逻辑导致 restore 首帧不可见、minimize 尾帧冻结；Lumen 改为把进度端点映射到可见的 ~4px 任务栏边缘短条 `p_max`，Minimize 终点与 Restore 起点严格对称（`lumen_geometry::lamp_p_max`）。

### 3.5 D3D11 + DirectComposition PR #6225 及其 Review 风险

`pr6225.diff` 引入了 D3D11 + DirectComposition + SwapChain 的 GPU 渲染路径（每动画创建设备/交换链/Ghost Surface，HLSL shader 运行时编译，Capture 线程、WaitableTimer 帧节拍）。`pr6225_review.txt` 的问题清单（按评论原文行号）：
- **窗口类/卸载崩溃**（`:25-43`）：Ghost window class 用宿主 `hInstance` 注册且从不注销，mod 重载后 `lpfnWndProc` 指向已卸载镜像导致崩溃；worker 线程未 join（`:41-43`）。
- **DPI-unaware 应用坐标错误**（`:89-91`）：`DWMWA_EXTENDED_FRAME_BOUNDS` 是物理像素，而 `GetWindowRect`/screen BitBlt/`CreateWindowExW` 跟随调用线程 DPI 上下文；在缩放显示器上的 DPI-unaware/System-aware 旧应用会抓错区域、放错 Ghost。**这一条与我们在本机 125% 缩放下发现的真实缺陷完全一致**（见 P2_ANIMATION_VISUAL_QUALITY_REPORT 的 35% 透明缺失证据）。
- **UI 线程阻塞**（`:131`）：每次 minimize/restore 在 app UI 线程同步 capture（上限 50ms），再等待首帧（上限 500ms）；每次动画新建 D3D11/DComp/swapchain/ghost，慢 GPU 首帧延迟大。
- **全进程加载开销**（`:132`）：`d3d11`/`dcomp`/`d3dcompiler_47` 静态导入导致所有被注入进程加载；`RendererWarmupThread` 约每进程 1.2s 后编译 shader 造成全桌面 CPU spike。
- **抓屏遮挡/空帧**（`:134`）：screen BitBlt 会抓到上方窗口/另一个 Ghost；open 路径可能在应用画完之前抓到空帧，且真实窗口短暂原生可见。
- **帧节拍**（`:138`）：`Present(0,0)` + waitable timer 未与合成器时钟对齐，Review 建议 `DCompositionWaitForCompositorClock` 或 `DwmFlush`。
- **代码质量/可维护性**（`:113`、`:118`、`:145-169`）：存在死代码、重复 capture 线程、未清理的 shader/状态、跨 mod 重合等。

**结论（维持历史 GPU NO-GO）：** 本轮不重启 GPU 集成。PR #6225 暴露出的设备生命周期、多窗口内存、shader 预热、卸载崩溃、DPI 混用与 UI 阻塞风险，均不符合 Lumen Dock 空闲资源/稳定性预算；在 CPU 路线优化后稳态光栅 p95 中位 6.03–6.38ms（单次运行最大 8.60ms）、帧间隔锁定 13.89ms，已无必须迁移 GPU 的硬瓶颈。

---

## 四、十项对照表

| 研究点 | Windhawk 实现（文件:行/函数） | Lumen Dock 优化前 | Lumen Dock 本轮优化后 | 差距与结论 |
|---|---|---|---|---|
| Hook 时机 | `genie`: `ShowWindow_Hook:321-339`, `DefWindowProcW_Hook:341-372`；`macos`: `:2980`, `:3024` 拦截 ShowWindow/DefWindowProcW 等 6 入口 | Rust Hook 拦截 `ShowWindow/ShowWindowAsync/SetWindowPlacement/DefWindowProcW/CloseWindow`；minimize 在 Hook 线程同步 `PrintWindow`；P2-A 去掉首帧等待后真实窗口先最小化 | 保留全部 Hook 入口；minimize 增加有界首帧 gate（`wait_first_frame_or_busy`, 110ms）；同 HWND 可取消上一动画；其他窗口忙时直接回落原生操作 | **值得采用**：有界 gate + 取消/忙检测消除空白间隙且不无界阻塞 |
| 快照获取 | `genie`: falling 屏幕 `BitBlt:298` + cache；`macos`: `CaptureNow:2463-2494` `PrintWindow(PW_RENDERFULLCONTENT):2488`，rising 优先 `g_SnapshotCache:2497-2552` | 仅 `PrintWindow(PW_RENDERFULLCONTENT)`；对 DPI-unaware 窗口只抓到左上角 980×680 未缩放内容，ext 快照 35% alpha=0/黑块；restore 每次重新 PrintWindow 20–25ms | 抽出共享 `lumen-capture`：`PrintWindow` + DPI-unaware 逻辑尺寸捕获 + 两遍 SSE2 双线性缩放（12–14ms）；失败/全空返回 Err 回落原生；restore 复用映射的 minimize 快照缓存（0 次 capture + 0 次拷贝） | **值得采用**：快照缓存 + DPI 正确性 + 失败退化全部落实；不复用无 TTL 的永久缓存（Lumen 有 120s TTL/JWND+DIP+PID+rect 校验） |
| 首帧显示 | `macos`: `hFirstFrameShown` 创建/复制 `:2562-2571`，Hook `WaitForSingleObject(...,200):2571-2583`，worker 首帧 `DwmFlush` + `SetEvent:1642-1648`；`genie`: 无 gate，先 minimize 再建线程 `:315/325` | 无 gate；T9 真实窗口隐藏 p50 29.7ms，T10 Ghost 首帧呈现 p50 55.9ms，空白间隙 +29.7ms | minimize Hook 等 `first_frame_event` 或 daemon busy/退出（`wait_first_frame_or_busy`）；daemon 首帧 `UpdateLayeredWindow→ShowWindow→DwmFlush→SetEvent`；Restore 首帧直接用 `p_max` 可见条并取消退化首帧等待 | **已采用核心设计并增强**：消除空白间隙（trace `gap_T9_to_T10 = -4~-5ms`，Ghost 先于真实窗口隐藏）；gate 有界 110ms 且错误/取消路径必 signal 事件 |
| 动画线程 | `genie`: 每动画 `CreateThread`（HIGH? 无优先级）`GhostAnimationThread:82`；`macos`: worker + `THREAD_PRIORITY_HIGHEST:1211`、job 生命周期管理 `:553` | 单 daemon worker 顺序播放动画；无取消事件；同窗口并发操作被 `in_flight` 拒绝或旧动画继续播放 | 单 worker + `cancel_event_name`；同 HWND 新请求 cancel 旧动画并等待 done；新增 `WORKER_BUSY/ANIM_BUSY` 让其它窗口安全回落原生；恢复 `first_frame_event` 等事件在 rollback/teardown 必 signal | **部分采用**：不采用“每动画在 app 进程开线程”，保留集中 worker；引入有界取消/忙隔离，避免 UI 线程长阻塞（修正 15.6ms Sleep 轮询导致的 2.8s 卡顿） |
| 帧同步 | `genie`: 每帧 `DwmFlush:202`；`macos`: 无每帧 DwmFlush，`frameIntervalMs=1000/(hz*2):1425-1430`，high-res waitable timer `:1431-1439/1656-1671`，首帧一次 `DwmFlush:1645` | 固定 `min(refresh_hz,60)` = 60Hz；相对 waitable timer；首帧 `DwmFlush` 8–11ms；144Hz 上 16.67ms 不与 vsync 对齐，DWM 2/3 vsync 抖动；稳态光栅 p95 11–15ms，偶发帧 22–32ms | 刷新率整数分频选择（144→72fps/13.89ms，120→60，60→60，165→55）；绝对 QPC 目标 + 提交窗口（目标 vblank 前一个刷新周期内提交）+ lead 缓冲；仅首/尾帧 `DwmFlush`；AVX2 光栅（与标量 oracle 逐字节一致）+ 复用 grid buffer | **采用并改进**：`macos` 2×refresh 思路推广到任意刷新率；trace 显示呈现目标间隔全为 13.89ms，稳态光栅 p95 中位 6.03–6.38ms（最大单次帧 raster 9.29ms），零丢帧/零退化帧 |
| 任务栏目标 | `genie`: 鼠标在 workarea 外抓 cursor X，否则记忆缓存 `:241-262`；`macos`: UIA `IUIAutomation8` 打分+进程/窗口缓存 `:831-987`，在宿主进程内加载 COM | 独立 `lumen-uia-helper.exe`（一次一请求、Job Object 限制、1500ms deadline）；UIA 缓存 TTL 60s、在任务栏内 cursor fast path；Ambiguous 安全失败；无 UIA 时不同步回退到任务栏中点 | 保持 UIA 安全边界与 60s TTL；缓存 key 校验 PID+创建时间+任务栏 HWND/rect；cursor fast path；陈旧/异常事件安全 rollback | **保留现有安全边界**：不建议为“不断动画”而放宽 Ambiguous/TTL；60s 过期后一次 `target_unresolved` 安全跳过是已披露的 fallback（见稳定性报告） |
| DWM 交接 | `genie`: `DWMWA_TRANSITIONS_FORCEDISABLED` `:323/329`，restore 用 layered alpha0 `:330-334`；`macos`: transitions `:688-691`，restore/uncloak 用 `DWMWA_CLOAK` `:696-700`，在 Ghost 覆盖下 uncloak teardown `:1680-1698` | minimize 禁用 transitions 后隐藏；restore 先 cloak 再原 restore，Ghost 结束后 uncloak；异常路径 timeout 5s 风险 | 保留 transitions+cloak；新增首帧 gate 使真实窗口在 Ghost 首帧合成后才最小化；restore 首/尾 `DwmFlush` 后 uncloak→ack→销毁 Ghost；所有失败/取消/open_snapshot 异常都 signal mapped/first_frame/uncloak/done，hook 侧看门狗最短恢复 | **已采用加强**：消除空白间隙；异常恢复时间实测 0.127s/0.183s（crash_test） |
| Restore | `genie`: layered alpha0 隐藏后恢复再动画；`macos`: cloak 隐藏、优先缓存快照、从任务栏目标展开、结束 uncloak | 每次 restore 在 daemon `capture_window_auto` 重新 `PrintWindow` 20–25ms，再从网格末端飞行；首帧退化跳过导致额外 ~17ms | 复用 minimize 映射快照缓存（cache hit 100%）；不再依赖实时 recapture；首帧 `p_max` 可见条直接提交；restore 目标→窗口全程与 minimize 对称；`Restore` 也可被新 minimize 取消 | **已采用**：`T0→first_sig` 中位从 64.63ms 降至 23.58ms；缓存 miss 仍走安全 PrintWindow + rollback |
| 异常回滚 | `genie`: 无系统化回滚，依赖动作自身可逆；`macos`: `BailOut:2392-2404`、worker 启动失败撤销 `:2587-2605`、worker 内解码/绘制失败跳过并恢复真实窗口；`pr6225` Review 指出卸载/创建失败未清理 | `rollback_event` 清 cloak/transitions/done；但 `open_snapshot`/invalid hwnd 失败未 signal mapped/uncloak/first_frame，可能让 restore cloak 停 5s；首帧 wait 缺失；ghost 创建失败/快照全空/PrintWindow 失败未统一退化；无取消事件 | 统一 `rollback_event`（先 signal first_frame，再 uncloak+ack，transitions 复位，done）；open_snapshot 失败直接 signal 全部事件；PrintWindow=0/全零/空图返回 Err 回落原生；cancel 事件每帧轮询+WaitForMultipleObjects 唤醒；新增故障注入验证 5 类故障全部恢复 | **已采用并补齐**：故障注入（min/restore snapshot fail、ghost fail、UIA timeout、helper exit、daemon kill）全部 PASS，无残留 cloak/Ghost |
| 多显示器 | `macos`: 虚拟桌面物理坐标 `SM_XVIRTUALSCREEN:1181`、`GetDpiForMonitor:1230-1232`、网格→canvas 单次偏移注释 `:1463-1470`；`pr6225` Review 指出 DPI-unaware 混用 | Hook 用 `DpiAwarenessGuard(PMv2)`；daemon PMv2；canvas 按 monitor union/virtual screen 裁剪；taskbar 查找支持 Secondary taskbar；但 DPI-unaware 快照抓取错（35% 空），简体/高 DPI 混合场景未实现 `GetDpiForMonitor` 缩放快照 | PMv2 线程上下文 + DPI-unaware 逻辑尺寸 PrintWindow + 双线性映射到物理 ext rect；`lamp_p_max` 同时支持目标在窗口下方/上方镜像；`compute_canvas` 与 monitor union 保持物理坐标；多显示器驱动力仍需实机/VM 验证 | **部分采用**：DPI-unaware 物理/逻辑混用已修复并实测；多显示器/物理副屏/纵向任务栏/非底部任务栏在本机单屏环境 **NOT VERIFIED**，保留风险披露 |
| 线程卸载 | `windhawk`: `LoadedMod::Uninitialize:1609-1616`、`m_uninitializing:2027`；`macos`: `Wh_ModUninit:3301` 清理线程/缓存；`genie`: `Wh_ModUninit:382-391` | Hook 无卸载路径（进程退出回收）；daemon 进程退出由 OS 回收，Hook cleanup 监看 `DAEMON_PROC` | 保留集中 daemon 模型；cleanup 看门狗在 daemon 死亡时清 cloak/transitions；`BusyGuard`/`WorkerGuard`/`EventGuard`/`SnapshotCache` RAII 确保正常/异常退出释放句柄与映射；新增每条动画事件句柄与会话结束处理已在单测/稳定性验证 | **不适用 Windhawk 式 DLL 热卸载**：Lumen 的 Hook 不卸载；集中进程退出由 OS 回收并在 Hook 侧做状态看门狗，降低热卸载风险 |

---

## 五、明确取舍

### 5.1 值得迁移/已迁移
1. 首帧 gate（有界等待 + 首帧 `DwmFlush` + 事件释放），解决真实窗口先消失的空白间隙。
2. 与显示刷新率成整数倍关系的帧节拍（144Hz→72fps）与 high-resolution waitable timer；去掉逐帧 `DwmFlush` 串行化，改为提交窗口控制。
3. Restore 复用 minimize 快照缓存，避免重复 `PrintWindow` 抓图。
4. `DWMWA_CLOAK` 作为 restore 隐藏/交接机制，`DWMWA_TRANSITIONS_FORCEDISABLED` 包裹系统动画。
5. `PrintWindow(PW_RENDERFULLCONTENT)` 仅抓窗口自身表面（防止任务栏/上方窗口混入），抓图失败检查与 BailOut 状态恢复。
6. 统一的多显示器物理坐标与 DPI-awareness 上下文处理；**并额外补齐 Windhawk PR 同样暴露的 DPI-unaware 抓图缩放缺口**。

### 5.2 不采用的设计
1. **GPU D3D11/DirectComposition 迁移**：PR #6225 Review 暴露的设备生命周期、DLL 全进程加载、shader 预热 1.2s、多窗口内存与 UI 线程首帧阻塞风险；CPU 路线优化后无硬瓶颈，保持历史 GPU NO-GO。
2. **在目标进程内创建每动画渲染线程/长驻缓存**：会把渲染线程、GDI/DIB 缓存带入每个用户进程，资源不可控；Lumen 保持单 daemon worker。
3. **屏幕 `BitBlt` 作为最小化主抓图**：会抓到遮挡窗口/任务栏；保留 `PrintWindow`，仅必要时做安全回落。
4. **无界/长时 Hook 等待**：Windhawk macOS 200ms gate 可接受但 Lumen 取 110ms（正常首帧 ~20–30ms）；且 daemon 忙时通过 busy 事件立即解除等待并让其他窗口原生回落，避免多窗口互相拖慢。
5. **线性进度（旧 genie）与冻结退化尾帧（macos）**：保留 Windhawk 现代 macOS 版的 smoothstep 缓动，但用 `p_max` 把首尾折叠点映射到同一 4px 可见条，Minimize/Restore 对称且不会出现“静止冻结 30–40ms”或不可见首帧。

### 5.3 Windhawk 本身存在的问题（研究中确认）
- genie：屏幕抓图遮挡/任务栏混入；无首帧 gate；无异常回滚/卸载线程管理；GWL_EXSTYLE 改写风险。
- macos：UIA/COM 在宿主进程常驻；缓存无 TTL/尺寸变化外失效逻辑；尾端退化冻结；首帧仅靠 200ms 固定超时；`MacGenieSpawnWorker` 线程卸载协调复杂仍依赖实现细节。
- PR #6225：Review 已列出 10+ 缺陷（见 3.5）。

### 5.4 Lumen Dock 独有的问题（本轮已处理/保留）
- 已处理：Hook 线程 `PrintWindow` 拷贝/alpha 两遍循环（优化为共享库单遍行拷贝 + AVX2/SSE2 辅助）；60Hz 固定节拍与 144Hz 显示器不对齐；restore 每轮重复抓图；`Sleep(1)` 多线程取消轮询导致 UI 卡顿 2.8s；minimize 无首帧 gate；快照失败不退化；DPI-unaware 抓图缺 35%；daemon 忙/多窗口排队导致陈旧事件与 cloak 延迟；open_snapshot 失败 5s 隐藏窗口；无错误码/回滚事件清理。
- 保留/限制：UIA 缓存 60s TTL 过期后首次操作如果既不在任务栏内也无新前台预热，会安全跳过动画（rollback）并触发异步刷新；这是 P2-B 的显式安全边界，未放宽。多显示器、非 100/125% DPI、非 144Hz 刷新率未在当前单屏环境实测（见最终验收报告 NOT VERIFIED 清单）。

---

## 六、当前无法确认的行为（诚实披露）

| 项目 | 状态 | 原因 |
|---|---|---|
| 多显示器（负坐标、纵向、不同刷新率、主副屏任务栏） | NOT VERIFIED | 当前测试环境单显示器 1920×1080@144.01Hz、125% 缩放；代码保留 `virtual_screen_rect` / `monitor_union_for_rect` / `find_secondary_taskbars` / top-target 镜像分支并通过单测，但无法在此环境实际接第二块屏验证物理坐标与 DWM 合成 |
| 60Hz/90Hz/120Hz/165Hz/240Hz 显示器 | NOT VERIFIED（逻辑单测 PASS） | 仅有 144Hz 实机；`target_refresh_multiple` 已单测覆盖 30/60/75/120/144/165/240/360Hz 的分频选择；无法在此切换面板刷新率做真实屏幕帧采样 |
| Explorer 连续重启 20 次 | NOT VERIFIED（本轮未执行） | 宿主为当前桌面会话，反复终止/重启 Explorer 会中断桌面图标/终端，不适合自动化；已有历史 `scripts/explorer_test.py` 保留，建议在隔离 VM 中执行 |
| Windows 虚拟机真实 GPU/CPU 调度（虚拟机实测） | NOT VERIFIED | 当前是在宿主 Windows（非用户目标 VM）完成的 125% DPI、144Hz 环境实测；最终 Release 需按最终验收报告步骤进 VM 复核 |

---

## 七、证据索引

- Windhawk 源码与 Review：`target/p2_animation_final_evidence/windhawk_ref/`
- 基线/优化后时间线与帧 CSV：`target/p2_animation_final_evidence/runs/final_baseline`、`runs/final_opt`、`runs/ab_summary.json`、`runs/ab_summary_frames.csv`
- 屏幕实测：`runs/blank_baseline_v3`、`runs/blank_opt1`、`runs/blank_opt_final`、`runs/screen_baseline_v4`、`runs/screen_opt1`、`runs/screen_opt_final`、`runs/keyframes_opt`、`runs/cadence_baseline_v3`、`runs/cadence_opt_v3`、`runs/cadence_opt_final`
- 抓图修复对照：`capture_baseline.bmp`（35.0% 透明孔）vs `capture_opt.bmp`（0 透明/0 全黑像素）、`capture_opt_dpi_aware.bmp`
- 稳定性/故障注入：`runs/stability_final/stability.json`、`runs/crash_final_min`、`runs/crash_final_rest`、`runs/resource_final/resources.json`
- 长稳：`runs/stress_1000/stress_1000.json`；TTL 安全跳过尝试证据：`runs/stress_attempt_ttl_fallback/`
- 最终二进制与哈希：`target/p2_animation_final_evidence/bin_final/`、`manifest.json`
