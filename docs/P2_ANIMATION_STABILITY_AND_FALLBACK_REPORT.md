# P2 动画稳定性、异常兜底与压力测试报告

- 日期：2026-12-27
- 范围：Lumen Dock（Rust Hook + daemon + 共享内存 + 独立 UIA Helper + CPU Ghost 渲染）本轮优化后的稳定性、竞态、异常回滚、资源生命周期与压力测试。
- 结论：**PASS（当前环境已覆盖项）**；VM/多显示器/20 次 Explorer 重启等环境限制项见末尾 NOT VERIFIED。

---

## 1. 状态机与并发模型

### 1.1 每个 HWND 的唯一动画状态
- Hook 侧 `in_flight: HashSet<HWND>` + `active_map: HashMap<HWND, ActiveAnim{cancel,done}>`（`crates/hook/src/lib.rs:113`、`:181`）。
- 新请求到达同一 HWND 且已有动画：`acquire_in_flight` 先 `SetEvent(cancel)`，对 `done` 事件副本做最多 60ms 的 `WaitForSingleObject`（精确等待，不再使用 `Sleep(1)`×180 轮询（15.6ms timer 粒度放大））；收到 done 后最多再让出 40ms 等待 cleanup 移除槽位。取消失败/超时则放弃动画播放，原操作正常执行。
- 取消事件由 daemon render loop 每帧开头与提交窗口等待时检查（`WaitForMultipleObjects(timer, cancel)` 可立即唤醒 sleep），触发后仍走完整 teardown：restore 先 uncloak 真实窗口再销毁 Ghost、恢复 transitions、signal done；minimize 销毁 Ghost、恢复 transitions、done；未 signal 过 `first_frame_event` 时在 teardown 必补发，保证 Hook gate 解除。

### 1.2 多窗口隔离
- 单个 `lumen-anim-worker` 串行渲染。
- `ANIM_BUSY`：由 `BusyGuard` 在动画开始（restore）或 minimize 首帧 signal 后（避免自己 gate 误判）置位，`render_genie` 返回时复位；Hook minimize gate 通过 `WaitForMultipleObjects([first_frame, daemon_proc, busy])` 在其它窗口动画占用时立刻解除等待并走原生最小化。
- `WORKER_BUSY`：`WorkerGuard` 覆盖整个 `handle_event`（包括 open_snapshot/target_for/capture/render）；Hook 对**没有本窗口 in-flight** 的 minimize/restore 检查到 worker 忙时直接返回 `None` 走原生操作（零抓图、零 cloak 排队、无陈旧动画），同窗口重入仍走取消-替换路径。
- 事件入队时记录 `Instant::now()`；worker 取出时 `queued_ms > 120ms` 判为陈旧：minimize 保存快照缓存（不播放迟到 Ghost）并 `rollback_event`；restore 丢弃旧缓存并 `rollback_event`（立即 uncloak+ack、transitions 复位、done），不会留下被 cloaked 的隐藏窗口。

### 1.3 关键等待均有上界

| 等待点 | 上限 | 超时行为 |
|---|---|---|
| Hook minimize 首帧 gate | 110 ms（busy/daemon exit 提前唤醒） | 放行原始 minimize，动画后续继续或由 rollback 清理 |
| Hook 取消旧动画 `done` | 60 ms + cleanup 让出 40 ms | 放弃新动画，执行原生操作 |
| Hook cleanup 等 `mapped` / `done` | 2000 / 5000 ms（同时监视 daemon 进程 handle） | 超时或 daemon 退出 → 关闭段、清 cloak/transitions、移出 in_flight |
| Hook cleanup restore `uncloak_event` | 5000 ms（监视 daemon 进程） | daemon 退出立即清 cloak；正常动画约 350ms 内到达 |
| daemon render restore uncloak ack | 150 ms | 记录 `uncloak ack timeout`，继续销毁 Ghost/清理 |
| daemon restore 等非 iconic | 300 ms（正常 0） | 继续使用缓存的旧/重新抓图 |
| UIA helper 协议 deadline | 1500 ms（Job Object + 终止） | `target_unresolved` 安全跳过动画并 rollback，后台指数退避 |
| UIA 任务栏目标缓存 | 60 s TTL；任务栏 HWND/rect 变化即失效 | 过期不复用旧位置，异步重新解析 |
| Restore 快照缓存 | 120 s TTL；键含 HWND/PID/进程创建时间/DPI/ext+raw rect | 不匹配/过期即丢弃并回退 PrintWindow |
| 队列陈旧事件 | 120 ms | rollback/done 释放 Hook |

### 1.4 句柄/事件生命周期
- `EventGuard(HANDLE)` RAII 关闭 daemon 侧打开的 ff/done/uncloak/uncloaked/cancel 事件（`crates/daemon/src/daemon.rs:521`）。
- Hook 侧 `DoneHandles` 把 6 个事件 + section 句柄在 `begin_animation` 失败时统一 `close_handles`；成功则全部转交 `CleanupData`，cleanup 线程在完成/看门狗路径统一关闭（`crates/hook/src/lib.rs` `cleanup_impl`）。
- daemon `MappedSnapshot` 以 `Drop` 调 `UnmapViewOfFile`；`SnapshotCache` 被下一次 minimize 替换、被 restore 取出用后即丢、或 10s recv_timeout 检查 TTL 过期时丢弃（空闲不长期保留映射）。
- `open_snapshot` 失败/非法头/空快照/无效 HWND 路径都会同时 signal `mapped/first_frame/uncloak/done` 事件，Hook cleanup 不会卡在 2s/5s 超时上，restore 窗口不会隐藏 5 秒。

---

## 2. 异常兜底矩阵

| 异常 | 触发方式 | 行为 | 验证 |
|---|---|---|---|
| Hook 抓图失败（`PrintWindow=0` / 空 / 全零 / 非法尺寸 / 注入） | `LUMEN_TEST_FAULT=snapshot_fail`（test-app 进程） | `capture_into` 返回 None → `begin_animation` 释放共享段/事件/active → `do_minimize` 清 transitions、移出 in_flight → 原始 minimize 正常执行 | `stability_final/faults/min_snapshot_fail` PASS（iconic、cloak0、Ghost0；随后 restore 正常动画） |
| Daemon restore 抓图失败 | test-app + daemon 均 `snapshot_fail`（无缓存可命中） | `capture_window_auto` Err → `rollback_event` uncloak+ack、transitions=0、done；窗口恢复可见 | `faults/restore_snapshot_fail` PASS（日志 `restore capture error: injected snapshot_fail` ×2，随后原生 min/rest 正常） |
| Ghost 创建/渲染失败 | daemon `LUMEN_TEST_FAULT=ghost_create_fail` | `render_genie` 在创建资源前返回 Err → `handle_event` 调 `rollback_event`（ff 释放 gate、restore uncloak、transitions=0、done） | `faults/ghost_create_fail` PASS（min/rest 两侧均记录 `injected ghost_create_fail`，状态正确） |
| PrintWindow 异常/空快照 | 代码路径校验 + 单元测试 `fix_alpha_rejects_blank_capture` | 返回 Err，绝不渲染空 Ghost | cargo test PASS |
| UIA Helper 超时 | daemon `LUMEN_UIA_HELPER_HANG_MS=3000`（helper 睡 3s > 1.5s deadline） | `target_unresolved` → rollback（gate 立即解除，窗口原生 min/rest）；scheduler 记录 `UIA_HELPER_FAIL reason=timeout`、500ms 退避 | `faults/uia_timeout` PASS（daemon 保持存活，无 cloak/Ghost） |
| UIA Helper 异常退出 | daemon `LUMEN_UIA_HELPER_EXIT=1`（helper exit 7） | `target_unresolved` → rollback；`UIA_HELPER_FAIL reason=exit_nonzero exit=Some(7)` | `faults/helper_exit` PASS |
| daemon 崩溃/被杀（minimize 中） | `crash_test.py --mode minimize --kill-delay 0.12` | 目标窗口已最小化；Ghost 随 daemon 进程销毁；Hook cleanup 的 `DAEMON_PROC` 句柄立即触发，清 transitions、移出 in_flight | `crash_final_min` PASS，恢复耗时 0.127s |
| daemon 崩溃/被杀（restore 中） | `crash_test.py --mode restore --kill-delay 0.12` | 真实窗口 cloaked+restored；Hook cleanup 等到 daemon 进程退出立刻清 cloak/transitions | `crash_final_rest` PASS，恢复耗时 0.183s |
| 快速连续操作/动画中反向操作 | `anim_stability_test.py --mode rapid`：30 轮 minimize→30–70ms→restore；30 轮 restore→minimize；60 次随机交替 spam | cancel 旧动画，teardown 一致；无死锁/残留 Ghost/cloak | `rapid` PASS：210 ops、183 动画、153 cancel、0 skip、0 error、Ghost0；句柄 157→155、线程 6→5、私有内存 1.93→2.09MB、rss 11.64→11.99MB |
| 多窗口并发/交错/取消级联/bursty | `--mode multi`：3 个窗口，20 场景（5 同时全最小化+全恢复、5 staggered、5 cancel_cascade、5 bursty） | 同窗口 cancel、他窗口 busy 原生回落、陈旧队列 skip+rollback；无关联窗口互相干扰 | `multi` PASS 20/20，65 动画、44 skip、17 cancel、Ghost0、3 窗口最终状态全正确；句柄 157→155、线程 6→5、私有内存 1.89→1.98MB、rss 11.63→11.90MB |
| 60s UIA 缓存过期（非任务栏光标） | `stress_attempt_ttl_fallback`（298 cycles）与 `stress_attempt_ttl_cursor_moved`（466 cycles） | 过期缓存绝不复用：`target_unresolved` 安全跳过动画并由 rollback 立即释放 gate，窗口原生最小化；状态 iconic/cloak0/Ghost0/进程存活 | 两次尝试均在 60s TTL 点命中安全跳过，无状态错误（脚本因未观察到 ANIM 行退出，属测试计数预期而非产品错误） |
| 任务栏切换/Explorer 重启 | 键校验 taskbar HWND/rect；daemon `WM_TASKBARCREATED` 恢复托盘 | 设计上任务栏 HWND/rect 变化使旧缓存失效并重新 UIA 解析 | 本轮未执行 20 次 Explorer 重启（NOT VERIFIED，见末尾） |

---

## 3. 自动化验证结果

### 3.1 单元测试与静态检查
- `cargo test --workspace`：全部测试通过（`lumen-capture` 6 项、`lumen-geometry` 7 项、daemon 23 项 = 21 passed + 2 ignored 性能基准，含 AVX2 逐字节 oracle、uia-helper 10+8 项、helper-protocol 4 项）。
- `cargo clippy --workspace --all-targets -- -D warnings`：0 警告 0 错误。
- `cargo fmt --all`：已完成。

### 3.2 稳定性/故障注入最终运行（`runs/stability_final/stability.json`）

| 项目 | 结果 | 关键计数 |
|---|---|---|
| RAPID | **PASS** | ops=210, anim=183, cancel=153, skip=0, ghosts_after=0；daemon handles 157→155、threads 6→5、private 1.93→2.09MB、rss 11.64→11.99MB；最终 restored/visible/cloak0 |
| MULTI | **PASS** | 20/20 场景；anim=65, skip=44, cancel=17, ghosts_final=0；handles 157→155、threads 6→5、private 1.89→1.98MB、rss 11.63→11.90MB；3 窗口全部存活且状态正确 |
| FAULT min_snapshot_fail | **PASS** | 注入 snapshot_fail：原生最小化→恢复动画正常，cloak0 |
| FAULT restore_snapshot_fail | **PASS** | 注入 restore capture 失败 ×2 → rollback uncloak 成功；后续 min/rest 正常 |
| FAULT ghost_create_fail | **PASS** | seq1/seq2 均 `render error ... injected ghost_create_fail`；窗口状态始终正确 |
| FAULT uia_timeout | **PASS** | helper 3s 挂起被 1.5s deadline 终止：`UIA_HELPER_FAIL reason=timeout exit=Some(57005)`；窗口安全回落 |
| FAULT helper_exit | **PASS** | `UIA_HELPER_FAIL reason=exit_nonzero exit=Some(7)`；窗口安全回落 |

### 3.3 daemon 异常退出（`scripts/crash_test.py`，最终二进制）
- `runs/crash_final_min`：**PASS**，恢复 0.127s，窗口最终 restored & cloak=0。
- `runs/crash_final_rest`：**PASS**，恢复 0.183s，窗口最终 restored & cloak=0。

### 3.4 1000 次 Minimize/Restore 生命周期压力（`runs/stress_1000/stress_1000.json`）
- 配置：1000 轮顺序 minimize+restore（每轮等待 daemon `ANIM` 行且校验窗口状态：minimize 后 iconic=true、cloak=0；restore 后 iconic=false、visible=true、cloak=0），duration=50ms、tiles=24，每轮把光标置于任务栏目标内（cursor fast path，避免 60s UIA TTL 安全跳过干扰计数）。
- 结果：**PASS**：`cycles_completed=1000/1000`，`anim_total=2002`（2 次 warmup + 1000×2 次完整动画），`elapsed_s=185.9s`，`skip_total=0`，`errors=[]`，`final_ghosts=0`，最终状态 restored/visible/cloak=0/alive，app 与 daemon 均存活，`ok=true`。
- 句柄/线程/内存采样（每 100 轮）：handles 全程恒为 **152**（0 增长）；threads 5→2（UIA/调度临时线程回收后，无增长）；private 1.80–1.90 MiB（无趋势）；rss 11.57–16.71 MiB 随共享页波动无增长；每 100 轮 Ghost 可见数均为 **0**。

### 3.5 空闲/动画后资源
- 见 `runs/resource_final/resources.json`（最终 Release 实跑，pid 24120，843 样本）：
  - 空闲 20s（n=397）：WS 10.55MB（avg/max）、private 1.71MB（avg/max）、handles max 145、CPU 0.0ms / 0.0% 单核。
  - 动画中（n=89；`anim_events=5`）：WS avg 17.77MB / peak 25.81MB、private avg 3.92MB / peak 7.07MB、handles max 163、CPU 593.8ms / 4.44s = 133.79ms/s（13.38% 单核）；全部 `ANIM` 行 `total_ms` 为正（360.82/360.09/359.64/368.71ms 等），`frames=26/26 deg=0 dropped=0 int=13.89ms`，tracing 关闭时 `total_ms` 为极大负数的 bug 已修复。
  - 动画后 18s（n=357）：WS 11.67MB、private avg 1.89 / max 1.91MB（末 3s 1.85MB）、handles max 157（末 3s 155）、CPU 0.0ms / 0.0% 单核。
  - 历史预算对照（如实披露）：`docs/P2_C_P0_3_FINAL_DELIVERY_REPORT.md` 记录的历史 P0-3 冻结基线为 Handles 109、Threads 4、Private 1.426MB（60s）；本机最终 Release 实测空闲 handles 145（active 峰值 163、post 157/155）、private 1.71–1.91MB、threads 6→5，仍未收敛到该历史数值。该差异属于本轮基线已存在的 daemon 资源模型差异（本轮未新增常驻线程/UIA 进程；1000 轮与 stability 无增长），但若以 109 为硬预算，本轮未达标，需单独对账；本轮未修改/伪造历史预算。
- 说明：daemon 注入/写事件/快照缓存等资源在动画结束后回落；快照缓存为单条映射视图，在线程空闲 10s 检查且 120s TTL 过期后自动 Unmap；UIA UIA/COM 句柄仍隔离在一次性 helper 进程。

### 3.6 独立复现路径说明
- 1000 轮压力测试中两次尝试（`stress_attempt_ttl_fallback`、`stress_attempt_ttl_cursor_moved`）在 UIA 缓存 60s 过期/光标被移出任务栏后触发 `target_unresolved` 安全跳过；窗口最终状态仍正确（iconic、cloak0、Ghost0）。最终 `stress_1000` 用每轮重新定位光标到任务栏目标的方式完整跑满 1000 轮 2000 次动画。若要在真实使用中避免 60s 空闲后首次点击标题栏最小化跳过动画，后续可在 P2-B/UIA 侧增加事件驱动的后台缓存续期（需重新评估 P0-1 空闲资源预算），本轮不擅自放宽安全边界。

---

## 4. 未验证 / 限制项（NOT VERIFIED）

| 项 | 状态 | 原因 / 建议 |
|---|---|---|
| Windows 虚拟机实测（VMware 等） | NOT VERIFIED | 本轮在宿主 Windows 11（1920×1080@144.01Hz, 125% DPI）完成；需按最终验收报告步骤在 VM 运行提供的 Release 包复核 |
| Explorer 重启 20 次 | NOT VERIFIED | 宿主为当前用户活跃桌面，自动化杀/重启 Explorer 20 次会中断桌面会话；未执行，保留历史 `scripts/explorer_test.py` 供隔离 VM 使用。代码保持 `TaskbarCreated` 托盘恢复与 taskbar HWND/rect 缓存失效逻辑 |
| 多显示器（负坐标/纵向/不同刷新率/主副任务栏） | NOT VERIFIED | 当前环境单显示器；几何层对 target 在上方有镜像单测，`monitor_union_for_rect` / 次级任务栏查找保留，需真实双屏 VM 实测 |
| 非 125% DPI（100%/150%/200% 及混合 DPI） | NOT VERIFIED | 当前仅 125%（120 DPI）实机；DPI-unaware 与 PMv2 aware 两条抓图路径均已实测（aware 1209×842 0 透明；unaware 1207×841 0 透明），但其它缩放比例未跑 |
| 非 144Hz 显示器（60/90/120/165/240Hz） | NOT VERIFIED（规则单测 PASS） | `target_refresh_multiple` 已覆盖常见刷新率并单测；实际 DWM 提交相位只能在相应显示器/VM 测 |
| 高 CPU 负载下动画 | NOT VERIFIED | 本轮无宿主压力注入工具；在 6 核/12 线程机器多窗口/rapid/1000 轮已稳定，但未制造 100% CPU 争用场景 |
| 真实浏览器/Electron 应用（Edge/Chrome/VSCode） | NOT VERIFIED（本轮动态） | 使用 `lumen-test-app`（DPI-unaware）与 DPI-aware 模式验证；历史 P2-C 曾有真实窗口抓图验证但未在本轮自动化中驱动浏览器。PrintWindow 对现代 DWM 表面的兼容性与 DPI 处理已按 Review 证据修复，但建议 VM 实机对 Edge/Chrome/Electron 各做一次目测 |
| 不同窗口尺寸（小窗/超大窗/跨屏） | NOT VERIFIED（仅默认 1207×841 / 1209×842 实测） | 本轮动态/屏幕探针使用默认 `lumen-test-app` 尺寸；可通过 `LUMEN_TEST_APP_W/H` 在 VM 复核轨迹、端点与 raster 余量（几何/端点单测已通过） |
| 窗口销毁/关闭与动画同时发生、同 HWND 销毁后立即重建 | NOT VERIFIED（本轮无专项自动化） | 代码保留无效 HWND/陈旧事件 rollback、handle/事件清理与 daemon 看门狗路径；建议 VM 手工/脚本复核 |
| 显示器热插拔、用户快速切换前台、非底部/纵向任务栏 | NOT VERIFIED | 单屏宿主无法覆盖；代码保留物理坐标裁剪、次级任务栏查找与 taskbar HWND/rect 缓存键校验 |
| 圆角窗口黑角 / 透明/Mica 背景 | 限制 | `PrintWindow` 对 Win11 圆角矩形外/半透明背景不返回逐像素 alpha（会给出不透明背景/黑角）；本轮未做圆角 alpha 掩码；属于已知视觉限制 |
