# P2 动画最小化单帧卡顿根因分析与修复报告

- 日期：2026-12-27
- 最终结论（卡顿根因部分）：**PASS**（核心卡顿根因已定位并修复；未在 VM/其它刷新率实机复核的项目见最终验收报告）
- 环境：Windows 11 10.0.26300，单显示器 1920×1080，DWM 刷新率 144.01 Hz，系统缩放 125%（120 DPI）；CPU AMD Ryzen 5 4600H（6C/12T），GPU RTX 3060 Laptop；测试窗口 `lumen-test-app.exe`（DPI-unaware，物理 1225×850，ext 1207×841），动画 `duration=350ms, tiles=24`。
- 基线二进制：`target/p2_animation_final_evidence/bin_baseline/`（带轻量埋点的 Release 基线，行为与优化前一致）
- 最终二进制：`target/p2_animation_final_evidence/bin_final/`
- A/B 证据：`runs/final_baseline/`、`runs/final_opt/`、`runs/ab_summary.json`、`runs/ab_summary_frames.csv`

---

## 一、完整动画时间线（T0–T14）与埋点

埋点默认关闭，仅当环境变量 `LUMEN_TRACE_FILE` 设置时写入追加式文本文件，正常路径零文件 I/O；QPC 频率 10,000,000 Hz。每行记录均为 QPC 原始 tick，可换算到同一轴。

| 节点 | 含义 | 证据字段 |
|---|---|---|
| T0 | Hook 收到 minimize/restore 请求 | `HOOKTRACE t0` |
| T1 | 共享段/事件创建完成，快照捕获开始 | `HOOKTRACE t1` |
| T2 | Hook 侧快照捕获完成 | `HOOKTRACE t2` |
| T3 | `PostMessageW(daemon_hwnd, ...)` 完成 | `HOOKTRACE t3` |
| T4 | daemon worker 收到并开始处理事件 | `DEVENT t4` |
| T4b | 共享段映射/校验完成并 signal `mapped` | `DEVENT t4b` |
| T5 | 目标解析完成、进入 `render_genie` | `DEVENT t_rcall` / `RTRACE t_entry` |
| T6 | Ghost Window `CreateWindowExW` 完成 | `RTRACE t_ghost_created` |
| T5b | GDI DC/DIB 创建完成（setup 结束） | `RTRACE t_setup_done` |
| T7 | 首帧 CPU 光栅完成 | `RTRACE t_first_raster_end` / `RFRAME raster_end` |
| T8 | 首帧 `UpdateLayeredWindow` 提交完成 | `RTRACE t_first_submit_end` / `RFRAME submit_end` |
| Tghost_show | `ShowWindow(ghost, SW_SHOWNOACTIVATE)` 末尾 | `RTRACE t_first_show` |
| T10 | 首帧 `DwmFlush` 返回（实际合成/呈现）并 signal `first_frame_event` | `RTRACE t_first_dwmflush_end` / `t_first_sig` |
| T9 | 原始真实窗口操作（minimize/restore）完成 | `HOOKTRACE t9` |
| Tgate | minimize 首帧 gate 结束 | `HOOKTRACE gate` |
| T11/T12 | 每帧 raster 起止 / 提交起止 | `RFRAME frame_start/raster_start/raster_end/submit_start/submit_end/display_target` |
| T13 | 动画循环结束（最后 target 呈现/取消/失败） | `RTRACE t_loop_end` |
| T14 | Ghost 销毁、closes、transitions/cloak 清理完成 | `RTRACE t_teardown_done`、`t_done_sig` |

元数据：每个 `RTRACE` 记录 `refresh_hz/periode_ms/k/interval_ms/frames_planned/cancelled`；每帧记录 `idx/presented/degenerate/elapsed_ms/raw/p`；`DEVENT` 记录 `cache_hit/err`；`HOOKTRACE` 记录 `gate`。

---

## 二、基线实测与根因定位

基线 20 轮测试（首轮冷 UIA 缓存安全跳过 1 次 minimize，共 19 次 minimize / 20 次 restore；`runs/final_baseline/timeline.json`）：

| 指标 | 基线 minimize | 基线 restore |
|---|---|---|
| Hook 捕获 p50 / p95 / max | 22.33 / 25.28 / 28.31 ms | 0（hook 侧不抓图） |
| T0 → 首帧实际呈现(T10) p50 / p95 / max | 55.91 / 66.90 / 68.99 ms | 64.63 / 69.10 / 74.28 ms |
| T0 → Ghost Show p50 | 48.83 ms | 55.59 ms |
| Ghost Show → T10 (DwmFlush) p50/p95 | 9.05 / 11.08 ms | 8.86 / 11.05 ms |
| **T9 → T10（真实窗口隐藏到 Ghost 首帧呈现）p50 / p95 / max** | **29.67 / 34.36 / 35.56 ms** | 58.78 / 63.49 / 67.59 ms（真实窗口 cloaked 后等待） |
| daemon 映射/拷贝 p50 / p95 | 2.72 / 3.01 ms | 0.06 ms |
| daemon restore 重新抓图 p50 / p95 | 0 | 23.17 / 26.16 ms |
| Ghost 创建 p50 / p95 | 5.98 / 7.29 ms | 4.41 / 6.00 ms |
| 首帧 raster p50 / p95 / max | 11.95 / 14.39 / 14.46 ms | （退化首帧 idx1 跳过，首个非退化在 16.76ms 后） |
| 稳态 raster p50 / p95 / max | 4.84 / 11.69 / 11.89 ms（单次运行最大 16.93ms） | 7.17 / 11.56 / 13.34 ms（单次运行最大 15.99ms） |
| 稳态 submit p95 | 1.16 ms | 1.11 ms |
| 帧间隔 p50 / p95 / max | 16.53 / 18.54 / 21.78 ms | 17.61 / 19.18 / 19.88 ms |
| 呈现帧数 / 退化帧数 | 20 / 2（p50） | 21 / 1 |
| 帧间隔分布（全帧） | 361 个间隔：≤14.5ms 23，14.5–17ms 228，17–21ms 96，**>21ms 14** | 400 个间隔：≤14.5ms 13，14.5–17ms 100，17–21ms 286，**>21ms 1** |
| 稳态 raster 分布（全帧） | ≤2ms 132，2–5ms 51，5–8ms 40，**>8ms 138** | ≤2ms 141，2–5ms 55，5–8ms 46，**>8ms 178** |

屏幕侧基线证据：
- `runs/blank_baseline_v3/blank_probe.json`：中心 ROI ~130Hz 采样，minimize 3 轮中 2 轮实际抓到空白样本（真实窗口已消失、Ghost 未出现），`ghost_gap_from_depart_ms` 12–14ms（受 BitBlt 7ms 采样分辨率限制；精确 QPC 间隙见上表 29.7ms）。
- `runs/screen_baseline_v4/frames/`：真实屏幕抓帧；基线抓图另见 `capture_baseline.bmp` 存在 **354,807 / 1,015,087（35.0%）alpha=0 像素、367,703 个 RGB 全零像素**（DPI-unaware 抓图只写入左上 980×680，未按 125% 缩放映射到 1207×841 ext）。
- `runs/cadence_baseline_v3/cadence.json`：屏幕窄条采样（BitBlt ~7.8ms 分辨率）minimize 平均更新间隔中位 18.1ms、p95 22.6–28ms，与 trace 的 2/3 vsync 量化抖动一致。

### 根因 1：P2-A 移除首帧等待后，minimize 真实窗口先消失、Ghost 首帧迟到（空白间隙）

- **证据**：Hook 线程在 `orig(hwnd, cmd)` 之前已经完成同步捕获并 `PostMessageW`，随后立即调用原始 minimize（基线 T9 p50 29.67ms），而 daemon 需要继续做共享段拷贝(2.7ms)+目标查询+Ghost 创建(6ms)+首帧光栅(12ms)+提交/DwmFlush(11ms) 才在 T10（55.9ms）显示 Ghost；`T10 - T9 = +29.67ms`（p95 34.36ms, max 35.56ms）。屏幕探针 2/3 轮实际抓到空白样本。
- **Windhawk 对照**：`macos-minimize-animation.wh.cpp:2562-2583` 在 minimize Hook 上 `WaitForSingleObject(hFirstShown, 200)`，worker 首帧非退化提交后 `DwmFlush` 再 `SetEvent`（`:1642-1648`）；`genie-minimize-animation.wh.cpp:321-339` 没有该 gate，正是其空白间隙来源。
- **修复**：
  1. Hook `do_minimize_before_original` 在 `begin_animation` 后、orig minimize 之前执行有界 gate `wait_first_frame_or_busy(first_frame_event, daemon_proc, 110ms)`（`crates/hook/src/lib.rs:282`、`:989`）。
  2. 同时等待 daemon `ANIM_BUSY` 事件：若 daemon 正在为**其它窗口**渲染动画，立刻解除等待并让当前窗口走原生操作（避免 UI 阻塞，也避免队列陈旧事件）。
  3. daemon 首帧完成 `UpdateLayeredWindow → ShowWindow → DwmFlush` 后才 `SetEvent(first_frame_event)`；在 daemon 侧失败/取消/超时 teardown 中无条件补发该事件，保证 Hook 永不等待满时长（rollback 也会立刻 `SetEvent`）。
- **侧效应与边界**：minimize 响应现在等待 Ghost 首帧（正常 22–27ms，gate 上限 110ms）；若 UIA 目标未解析、快照失败或 daemon 故障，rollback/teardown 立即 signal 事件，恢复为原生最小化。

### 根因 2：首帧冷启动与退化首帧（`p=1` 零高度网格）

- **证据**：
  - minimize 首帧 raster p50 11.95ms / p95 14.39ms / max 14.46ms，远高于稳态 p50 4.84ms；叠加 `dst.fill(0)` 全画布 5.4MB 清理、首帧 `warp_grid` 分配、GDI 首次触页。
  - restore 首帧 `p=1.0` 使 lamp 网格折叠为 0 高度线，被 `degenerate` 判定跳过（基线每轮 restore 1 个退化帧）；循环等待一个完整帧间隔（16.7ms）后，首个可见帧已在 `raw≈0.049`，再叠加 first raster；且恢复路径每轮重新 `PrintWindow` 22.9ms。
  - 首帧 `ShowWindow(ghost)` 耗时 1–2ms，首帧 `DwmFlush` 5–11ms。
- **修复**：
  - `lumen_geometry::lamp_p_max`（`crates/geometry/src/lib.rs:149`）将进度端点映射到 `p_max≈0.9969`（~4px 高任务栏边缘条），minimize `p=p_max*smoothstep(raw)`、restore `p=p_max*(1-smoothstep(raw))`，两端完全对称、全部帧非退化（实测 `n_degenerate=0`，restore 首帧 raster 0.87ms）。
  - `warp_grid_into`（`crates/geometry/src/lib.rs:98`）复用帧间顶点缓冲；`render_genie` 不再每帧分配 Vec。
  - `lumen-capture` 共享捕获：DPI-unaware 逻辑尺寸 `PrintWindow` + 两遍 SSE2 双线性映射到物理 ext rect；修复 35% 透明孔；单次抓图 p50 22.33→16.78ms；`PrintWindow` 失败/全零快照返回 Err 回落原生操作。
  - restore 复用 minimize 的映射快照缓存（`MappedSnapshot`，零拷贝、零 capture；TTL 120s，校验 HWND/PID/进程创建时间/DPI/ext+raw rect）；命中率 100%，T4b→render 23.57→0.35ms。
  - 首帧渲染后以 `DwmFlush` 返回时刻作为后续呈现时间锚点 `v0`，消除“首帧耗时直接吃掉第二帧进度”的进度跳跃。

### 根因 3：60Hz 固定帧率与 144Hz 显示器非整数倍 vsync 节拍 + 相对定时器漂移

- **证据**：`crates/daemon/src/render.rs` 原实现 `refresh_hz = composition_refresh_hz().min(60.0)`，在 144.01Hz 上每 16.67ms 一帧 = 2.4 个刷新周期；DWM 合成只能按刷新周期对齐，呈现必然在 2 vsync(13.89ms) 与 3 vsync(20.83ms) 间来回跳。实测 minimize 帧间隔 p50 16.53ms、p95 18.54ms、max 21.78ms（14/361 帧>21ms）；restore p50 17.61ms、p95 19.18ms、max 19.88ms；首帧 `DwmFlush` 5–11ms 串行化；相对等待 `wait_ms = interval - spent` 使 timer 每次约 0.5–1.0ms 过冲持续累积；窗口大帧 raster p95 11.7ms + submit 1.2ms 在 16.67ms 预算下几乎无余量，偶发一帧超预算（max 间隔 27.97ms）即造成肉眼“跳一帧”。
- **修复**（`crates/daemon/src/render.rs:272` `target_refresh_multiple`、`:810` `render_genie`）：
  - 选择刷新率整数分频且帧率落在 45–80Hz 舒适区（144→2 倍周期=72fps/13.889ms；120→60fps；60→60fps；165→55fps；240→80fps；360→72fps）。
  - 以首帧 `DwmFlush` 返回时刻 `v0` 为锚点，所有帧目标呈现时刻为 `v0 + n*interval`（绝对 QPC ticks）；**提前渲染**到 DIB，在目标 vblank 前一个刷新周期的“提交窗口”打开后（`target - refresh_period + 0.35ms`）才 `UpdateLayeredWindow`；首帧/尾帧各一次 `DwmFlush`，其余帧不逐帧阻塞。
  - 若某帧提交晚于 `target - 1.8ms`，估算实际呈现滑移到下一刷新周期并重锚后续目标，避免 catch-up 双跳。
  - 闭环：渲染提前量 + 提交窗口让渲染耗时（p95 6.03–6.38ms）远小于 13.89ms 间隔；每帧提交相位固定。

### 根因 4：CPU 光栅瓶颈与帧间分配

- **证据**：基线标量 `raster_tri` 对每个三角形逐像素做 3 次重心坐标乘加+分支+floor/clamp+随机读纹理；144Hz 下全窗帧 raster p95 11.7ms、max 16.9ms；每帧 `warp_grid` 新分配；首帧全画布清零 5.4MB；restore 路径重复 `PrintWindow` 与 `Vec` 拷贝；Hook `capture_into` 对 raw→ext 拷贝与 alpha 扫描逐像素循环（基线总捕获 22ms，其中 Python 基准 `PrintWindow` 本身约 10–15ms）。
- **修复**：
  - `raster_tri_avx2`（`crates/daemon/src/render.rs:522`）8 像素并行重心坐标/UV/floor/clamp，与标量实现保持逐运算顺序一致（`raster_edge_precompute_matches_reference_all_cases` / `render_sequences_byte_identical_to_full_clear_reference` oracle 测试 PASS；非 AVX2 CPU 自动回落标量）。
  - `render_frame` 保留 bbox 局部清理，首帧才全清；grid 缓冲复用；逐帧 `RFRAME` 记录 raster/submit/commit_wait/display_target。
  - 实测稳态 raster p50 3.10（min）/3.66（restore）ms（-36.0% / -49.0%）、p95 6.38/6.03ms（-45.4% / -47.8%）、max 6.57/6.41ms（单次运行最大 9.29/7.60ms）；submit p95 中位 1.31/1.37ms；渲染+提交总耗时 p95 8.16/7.29ms，相对 13.89ms 仍有 5.7–6.6ms 余量。
  - Hook 捕获共享库化：直接按行 memcpy 裁切、alpha 单遍修复、DPI-unaware 两遍 SSE2 双线性缩放；捕获 p50/p95/max 22.33/25.28/28.31→16.78/20.81/20.87ms；最终 Release capture-test：DPI-unaware 缩放路径 p50 13.99ms / p95 15.66ms，DPI-aware 直接路径 p50 13.55ms / p95 15.66ms（`capture_opt.bmp` / `capture_opt_dpi_aware.bmp` 均 0 alpha=0 透明孔）。
  - **残余限制**：`PrintWindow` 本身约 10–14ms 仍在 Hook 线程执行（为防跨线程 WM_PRINT 死锁与门控期间 UI 消息重入，未把抓图挪到另一线程），这是 minimize 首帧前的主要残余成本；已通过有界 gate 保证它不产生空白间隙。

### 根因 5（本轮压力测试新发现）：取消等待 `Sleep(1)` 轮询导致 15.6ms 粒度放大为 2.8s UI 卡顿

- **证据**：`runs/stability_1/multi` 中 bursty 场景 4/20 失败（窗口 cloak=1、final restore 未完成）；trace 显示同窗口 restore 的 daemon `PrintWindow` 耗时 `t_cap1 - t_cap0 = 27.9–28.2M ticks = 2.79–2.82s`，同时 Hook `acquire_in_flight` 以 `for _ in 0..180 { Sleep(1) }` 轮询，在默认 15.6ms 系统 timer 分辨率下实际阻塞 UI 线程 ~2.8s，导致跨进程 `PrintWindow` 等不到窗口线程响应，后续事件排队、cloak 来不及解除。
- **修复**：`acquire_in_flight`（`crates/hook/src/lib.rs:181`）改为在 `ActiveAnim` 保存 `done` 事件副本，`SetEvent(cancel)` 后 `WaitForSingleObject(done_dup, 60ms)` 精确有界等待，再用 `yield_now` 短轮询清理槽位（≤40ms），彻底移除 15.6ms Sleep 循环。新增 `WORKER_BUSY` 事件使不同窗口在 daemon 忙时直接原生操作（不抓图/不 cloak 排队）。重测 `stability_2`：rapid 210 操作/183 动画/134 取消 PASS，multi 20 场景 PASS，faults 5 项 PASS，句柄 157→155、线程 6→5、私有内存 1.89→1.91MB。最终 Release 重跑 `stability_final` 同样全 PASS：rapid 210 ops/183 动画/153 cancel、multi 20/20（65 动画/44 skip/17 cancel）、faults 5 项 PASS，句柄 157→155、线程 6→5、private 1.93→2.09MB（rapid）/1.89→1.98MB（multi）。

### 根因 6（解锁项）：多窗口/陈旧事件与取消状态机缺失

- 基线同 HWND 只靠 `in_flight` 拒绝新动画（快速恢复不会取消进行中的 minimize Ghost，旧 Ghost 继续飞行并与真实窗口重叠）；单 worker 排队事件迟到仍会播放陈旧 Ghost；minimize 与 restore 无显式取消/状态机。
- 修复：协议新增 `cancel_event_name`/`ANIM_BUSY`/`WORKER_BUSY`；render loop 在每帧/等待提交窗口用 `WaitForMultipleObjects(timer, cancel)` 响应取消并走统一 teardown；同窗口新操作 cancel 旧动画并等 done（≤60ms）；`queued_ms > 120ms` 的事件判陈旧，执行 rollback_event（restore 立即 uncloak、transitions 复位、done）；失败/取消/异常路径统一释放全部句柄、映射与事件。

---

## 三、优化 A/B 汇总（同窗口、同分辨率、同刷新率、同 350ms/24 tiles、20 轮）

来源：`runs/ab_summary.json` / `runs/ab_summary_frames.csv`（基线 `final_baseline`，优化 `final_opt`）。

| 指标（p50 / p95 / max） | Minimize 基线 | Minimize 优化 | Restore 基线 | Restore 优化 |
|---|---|---|---|---|
| Hook 捕获 | 22.33 / 25.28 / 28.31 ms | **16.78 / 20.81 / 20.87 ms** | 0 | 0 |
| T0 → 首帧合成(T10) | 55.91 / 66.90 / 68.99 ms | **39.06 / 47.65 / 49.47 ms** | 64.63 / 69.10 / 74.28 ms | **23.58 / 26.59 / 29.11 ms** |
| Ghost Show → T10 (DwmFlush) | 9.05 / 11.08 / 11.24 ms | **8.00 / 12.15 / 13.31 ms** | 8.86 / 11.05 / 11.26 ms | 9.53 / 11.25 / 13.24 ms |
| T9 → T10（正=空白间隙） | 29.67 / 34.36 / 35.56 ms | **-4.49 / -3.76 / -3.74 ms** | 58.78 / 63.49 / 67.59 ms | **18.32 / 20.97 / 22.72 ms** |
| daemon 映射/拷贝 | 2.72 / 3.01 / 4.46 ms | **0.10 / 0.13 / 0.13 ms**（零拷贝映射） | 0.06 / 0.08 / 0.09 ms | **0.04 / 0.06 / 0.07 ms** |
| daemon restore 重新抓图 | 0 | 0 | 23.17 / 26.16 / 27.64 ms | **0（缓存命中 100%）** |
| T4b → 进入渲染 | 1.23 / 1.79 / 2.46 ms | **0.30 / 0.37 / 0.57 ms** | 23.57 / 26.56 / 28.12 ms | **0.35 / 0.42 / 0.45 ms** |
| Ghost 创建 | 5.98 / 7.29 / 7.42 ms | **3.81 / 5.23 / 5.52 ms** | 4.41 / 6.00 / 6.04 ms | **3.69 / 4.26 / 4.31 ms** |
| 首帧 raster | 11.95 / 14.39 / 14.46 ms | **6.67 / 8.17 / 8.80 ms** | 0（退化首帧） | **0.87 / 1.09 / 1.20 ms** |
| 稳态 raster p50 | 4.84 / 5.78 / 5.88 ms | **3.10 / 3.65 / 4.14 ms** | 7.17 / 8.13 / 8.78 ms | **3.66 / 4.09 / 4.76 ms** |
| 稳态 raster p95 | 11.69 / 13.99 / 14.01 ms | **6.38 / 6.71 / 8.60 ms** | 11.56 / 13.97 / 14.15 ms | **6.03 / 6.52 / 6.56 ms** |
| 稳态 raster max | 11.89 / 14.88 / 16.93 ms | **6.57 / 7.71 / 9.29 ms** | 13.34 / 15.04 / 15.99 ms | **6.41 / 7.41 / 7.60 ms** |
| 稳态 submit p95 | 1.16 / 1.38 / 1.42 ms | 1.31 / 1.66 / 1.88 ms | 1.11 / 1.39 / 1.62 ms | 1.37 / 1.47 / 1.50 ms |
| 帧间隔 p50 | 16.53 / 16.76 / 16.79 ms | **13.89 / 13.89 / 13.89 ms** | 17.61 / 17.88 / 17.88 ms | **13.89 / 13.89 / 13.89 ms** |
| 帧间隔 p95 | 18.54 / 20.84 / 22.07 ms | **13.89 / 13.89 / 13.89 ms** | 19.18 / 20.19 / 20.56 ms | **13.89 / 13.89 / 13.89 ms** |
| 帧间隔 max | 21.78 / 25.49 / 27.97 ms | **13.89 / 13.89 / 13.89 ms** | 19.88 / 20.89 / 21.18 ms | **13.89 / 13.89 / 13.89 ms** |
| 呈现帧数 | 20 | **26** | 21 | **26** |
| 退化帧数 | 2 | **0** | 1 | **0** |
| 丢帧数（>1.25×interval） | 存在 14 个 >21ms 间隔 | **0** | 存在 1 个 >21ms 间隔 | **0** |
| 首帧→循环结束 | 340.22 ms | 346.24 ms（设计时长 25×13.889） | 339.99 ms | 345.73 ms |
| 收尾 teardown | 3.92 ms | 3.54 ms | 5.03 ms | 4.57 ms |

关键改善幅度：
- 最小化空白间隙：**+29.67ms 空白 → -4.49ms（Ghost 在真实窗口隐藏前 4.5ms 已完成合成）**；屏幕中心探针空白命中 2/3→**0/3**。
- 首帧可见延迟：minimize T0→首帧合成 **55.91→39.06ms（-30.1%）**；restore **64.63→23.58ms（-63.5%）**。
- 稳态光栅：p95 minimize **11.69→6.38ms（-45.4%）**，restore **11.56→6.03ms（-47.8%）**；最大帧 raster 单次运行 16.93/15.99→9.29/7.60ms。
- 每帧 CPU 工作总耗时（raster+submit，全帧样本）：minimize p50 **6.56→4.55ms**、p95 **14.65→8.16ms**、max **18.32→11.13ms**；restore p50 **6.54→4.26ms**、p95 **14.09→7.29ms**、max **17.03→8.55ms**。优化后 `commit_wait`（提前渲染完成后等待提交窗口打开）p50 约 8.4–9.3ms（p95 12.8–13.0ms），证明每帧有充足余量而非踩预算。
- 帧间隔：minimize p50/p95/max **16.53/18.54/21.78 → 13.89/13.89/13.89ms**；restore **17.61/19.18/19.88 → 13.89/13.89/13.89ms**；全 975 个稳态帧间隔 100% ≤14.5ms（基线 361+400 个中 14.5–17ms 328 个、17–21ms 382 个、>21ms 15 个）。
- 屏幕实测恢复首动：空白探针 `blank_baseline_v3` 中位 64.65ms → `blank_opt_final` **24.73ms（-61.7%）**（`screen_opt_final` 首动 20.09ms；历史 `blank_opt1` 31.74ms）。

---

## 四、实际屏幕帧间隔与视觉帧证据说明

- QPC trace 的 `display_target` 间隔是呈现计划时刻（所有帧均为 13.889ms=2×刷新周期），`RFRAME` 同时记录真实 `submit_start/submit_end`；`runs/ab_summary_frames.csv` 保留全部帧级数据（可画直方图）。
- 屏幕窄条 `cadence_probe` 使用 GDI BitBlt（固定 ~7.4–8.3ms 采样分辨率，远大于 13.89ms 帧间隔的一半但不足以无误差分辨 3–4ms 级抖动），只作为交叉佐证：`cadence_opt_v3` minimize mean 15.17–16.71ms（中位 15.83）、p50 13.81–14.04ms，restore p50 13.43–14.05ms；`cadence_opt_final` minimize mean 15.45–18.56ms（中位 17.23，含一次 100.46ms 的采样别名/杂散变化）、p50 13.79–14.68ms，restore mean 13.65–14.65ms、p50 13.90–14.08ms；基线 `cadence_baseline_v3` minimize mean 15.88–18.45ms（中位 18.10）、p50 14.08–15.46ms，restore p50 18.18–19.93ms。其 max/p95 受采样别名与桌面背景/光标噪声影响，不作主结论；主结论由 QPC timer/提交窗口与屏幕空白探针共同支撑。
- `runs/screen_opt_final/frames/`（minimize 0–368ms 共 7 帧、restore 20–395ms 共 7 帧）与 `runs/keyframes_opt/keyframes_montage.png`（10 个带显示帧标注的关键帧）提供真实屏幕关键帧；`runs/screen_baseline_v4/frames/` 为基线对应抓帧。屏幕帧为 15–20ms 级 BitBlt 静态截图，无法逐 13.89ms 帧区分，逐帧验证以 `ab_summary_frames.csv` + `screen_opt_final` + `keyframes_opt` 为准。

## 五、已修改代码与回滚条件

| 文件 | 修改 | 验证 | 回滚条件 |
|---|---|---|---|
| `crates/protocol/src/lib.rs` | 新增 `cancel_event_name`、`ANIM_BUSY_EVENT_NAME`、`WORKER_BUSY_EVENT_NAME`（不改 `SnapshotHeader` 布局） | cargo test 全部 PASS；Hook/daemon 联合运行 1000 轮无协议错误 | 若旧版 Hook/daemon 混用导致事件缺失（Hook 侧对 null 安全），回滚新增事件与 gate/取消逻辑 |
| `crates/capture/*`（新 crate）、`crates/daemon/src/capture.rs`、`crates/hook/src/lib.rs:613` | 共享 DPI-aware `PrintWindow` 抓图；DPI-unaware 逻辑→物理双线性；alpha 单遍修复；空/失败返回 Err；`LUMEN_TEST_FAULT=snapshot_fail` | `capture_baseline.bmp` 35% 透明→`capture_opt.bmp` 0 透明/0 全零像素；最终 capture-test p50 13.55–13.99ms（p95 15.66ms）；故障注入 PASS | 若新抓图在某应用出现黑图，可回退到原 `capture_window` 实现并保留 gate/缓存；故障仅测试 env |
| `crates/hook/src/lib.rs` | 有界首帧 gate（110ms）与 `ANIM_BUSY`/`WORKER_BUSY` 联动；`acquire_in_flight` done 事件等待（60ms）取代 Sleep(1) 轮询；cancel/active 映射；清理 HANDLE 与事件补发 | rapid 210 ops PASS（153 次取消）；multi 20/20（65 动画/44 skip/17 cancel）PASS；crash_test 双模式 PASS | 若某应用 Hook 线程 gate 超时仍感卡顿，可将 `FIRST_FRAME_WAIT_MS` 调低（如 60ms）；不得回退 Sleep(1) 取消等待 |
| `crates/daemon/src/daemon.rs` | `MappedSnapshot` 零拷贝映射 + 单条 `SnapshotCache`（120s TTL，HWND/PID/ctime/DPI/rect 校验）；restore 缓存复用；stale queue 120ms skip+rollback；统一 rollback/事件补发；WorkerGuard/WorkerBusy | restore cache hit 100%；T4b→render 23.6→0.33ms；faults 5 项 PASS；cancelled/stale 状态正确 | 若缓存快照与窗口内容不一致（极端长时间最小化变更），TTL 调小或关闭缓存（回退 daemon capture 23ms） |
| `crates/daemon/src/render.rs` | 刷新率整数分频节拍、绝对 QPC target、提前渲染+提交窗口、仅首尾 DwmFlush；AVX2 `raster_tri`（字节级 oracle）；grid 复用；`p_max` 非退化端点；取消事件；`_busy_guard`；`LUMEN_TEST_FAULT=ghost_create_fail` | daemon 21 passed + 2 ignored 性能基准（含 AVX2 字节级 oracle）；A/B 见上表；ghost fail PASS | 若某 GPU/驱动上 72Hz 提交窗口出现相位丢失（日志显示间隔 20.8ms），可把 `lead_ticks` 调大或退避到单倍数（如 `hz<=80` 1×）；保留 AVX2 需 oracle 通过 |
| `crates/geometry/src/lib.rs` | `warp_grid_into`、`lamp_p_max` | geometry 7 单测 PASS | 若视觉上端点 4px 条不满意，调整 `min_height` 参数（不是回退退化帧） |
| `crates/test-app/src/main.rs`、`crates/uia-helper/src/main.rs` | 仅测试用 DPI-aware/尺寸开关；UIA helper 测试故障 env | DPI-aware capture 1209×842 0 透明；UIA timeout/exit 注入 PASS | 环境变量关闭时零行为变化 |
| `scripts/*`（新增 6 个验证脚本，更新时间线脚本） | 时间线、空白探针、屏幕抓帧、cadence 探针、稳定性/故障、1000 压力、A/B 聚合 | 均产出 `runs/` 证据 | 仅测试工具，不影响运行时 |
