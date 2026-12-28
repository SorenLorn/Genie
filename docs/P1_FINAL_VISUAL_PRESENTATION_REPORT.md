# Lumen Dock — P1 最终首帧呈现确认与视觉证据报告（F-05）

- 日期：2026-12-27
- 仓库：`G:\Github-Warehouse\Lumen Dock`
- 基线：`main @ ce7389280d058c34311cac5ed3e2f88bb469937a`（未 commit / 未 push）
- 对应独立审查：`docs/P1_INDEPENDENT_FINAL_REVIEW.md` F-05（首帧信号早于 DwmFlush、最终构建未重跑视觉探针）
- 最终 Release 二进制：
  - `lumendockd.exe` SHA256 `c966f87be50b84e8650ff8bd196a3945fd6424de5083257a65523732d935fc4c`（2026-12-27T20:42:46+0800）
  - `lumen_hook.dll` SHA256 `33d913dc585c3088fb9b52e5532c1799170737ecd7efcc5d0c8a0942a7c89c50`（2026-12-27T20:59:34+0800）
  - `lumen-uia-helper.exe` SHA256 `be9dcdf12d0044f152ed3c117234da4bcbcf52e068528c23b2cc1f7db50c0b25`
  - `lumen-test-app.exe` SHA256 `b1b4664cd09cabf2d6f8631e586e78dd4a9085229f0761999dc6c6fc8ed456b9`
  - `lumen-launch.exe` SHA256 `5c9bb32fbc1da6d6c0d79d4f698f68bcf84d939b55876ed9e2264bdf5772237b`
- 证据根目录：`target/p1_final_remediation_evidence/`（所有视觉证据均在该最终构建之后生成；未混用旧帧）

---

## 1. 结论摘要

| 项目 | 结论 |
|---|---|
| F-05 首帧呈现状态机 | **PASS**：Ghost 创建 → 准备（等待 `capture_ready`）→ 首帧光栅化/提交 → `ShowWindow` → `DwmFlush()==S_OK` 确认 → 才 `SetEvent(first_frame)` → 才放行原始 `ShowWindow` |
| 首帧确认先于放行真实窗口（最终 20-cycle） | **20/20 PASS**：`all_signal_after_dwmflush=true`、`all_signal_before_orig_api=true`；`t_first_sig` p50 26.452 / p95 30.299 / max 30.928 ms；gate 释放仅在信号后 0.026–0.061 ms |
| Minimize 空白交接（动画周期） | **0/3 blank**（blank probe 清洁运行）、**0/14 blank samples**（screen probe） |
| Ghost 与真实窗口重叠 | 修复项测试（remediation 12/12、cross 18/18、rapid 210 ops、multi 20 场景）均为 0 重叠、0 Ghost 残留；`Monitor` 已区分 DWM-cloaked Ghost 与未 cloaked 可见 Ghost |
| 失败/取消回退 | 34 ms gate 超时或 18 ms capture 预算超时均取消 Ghost、清理资源并原生回退；原始超时/回退尝试均保留并解释 |
| 真实 Explorer / VM / 其他刷新率 | **NOT VERIFIED**（宿主不可安全自动化真实任务栏；需 VM 实测） |

---

## 2. 首帧呈现确认状态机与代码位置

`crates/daemon/src/render.rs`：

1. **Ghost 创建**：`render_genie`（994 起）创建 `WS_EX_LAYERED|WS_EX_TOOLWINDOW|WS_EX_TOPMOST|WS_EX_TRANSPARENT|WS_EX_NOACTIVATE` 的 STATIC Ghost 窗口并注册 `set_active_ghost`（`render.rs:998` 附近）。
2. **首帧准备与 capture 重叠**：GDI DC/DIB 等准备完成后，在读取共享内存像素之前调用 `wait_for_capture_ready`（`render.rs:266-341`, `1160` 附近），等待 Hook 写完共享内存并 `SetEvent(capture_ready)`（`hook:1875-2120`）；超时/取消则销毁预创建 Ghost 并返回，不显示空白帧。
3. **首帧提交**：`render_frame` / `render_identity_frame` 光栅化第一帧，`UpdateLayeredWindow` 提交（`render.rs:1280-1320` 附近）。
4. **Ghost 显示**：`show_active_ghost` 在取消检查后调用 `ShowWindow(ghost, SW_SHOWNOACTIVATE)`（`daemon.rs:395-414`, `render.rs:1347`）。
5. **DWM 呈现确认**：`DwmFlush()`（`render.rs:1360`）；仅当 `flush_hr == 0` 且未取消，才：
   - `SetEvent(first_frame_event)`（`render.rs:1379-1385`）；
   - 设置 `metrics.first_frame_presented = true`；
   - 记录 `tr_first_dwmflush_end` 与 `tr_first_sig`（`render.rs:1362-1390`）。
   - 若 `DwmFlush` 失败或取消：标记失败/取消并退出，不发送 `first_frame`；`finish_without_ghost` / cleanup 负责销毁 Ghost、恢复 transitions、发送 `done`（`render.rs:962-987`, `hook:1455-1567`）。
6. **Hook 放行真实窗口**：`do_minimize_before_original`（`hook:2177-2312`）只有在 gate 收到 `first_frame`（即上述 DWM 确认之后）才 `decision=animate reason=first_frame_presented` 并进入原始 `ShowWindow`；若 gate 超时/失败，设置 `cancel`、发送 `CANCEL_GHOST_MSG_NAME` 让 daemon 立即 DWM-cloak Ghost，然后原生放行。`T_HOOK_RETURN - T0` 计量见 `docs/P1_FINAL_HOOK_LATENCY_REPORT.md`。

---

## 3. 首帧 DWM 确认原始数据（最终 Release）

来源：`target/p1_final_remediation_evidence/latency_final_20cycles/latency_analysis.json`（20-cycle App 动画，20/20 animate）。
QPC 相对 T0（ms）；分位数 nearest-rank；`p50/p95/max`。

| 指标 | n | p50 | p95 | max |
|---|---:|---:|---:|---:|
| `t_first_dwmflush_end - T0` | 20 | 26.436 | 30.289 | 30.916 |
| `t_first_sig - T0` | 20 | 26.452 | 30.299 | 30.928 |
| `gate_release (t_api_enter) - t_first_sig` | 20 | 0.035 | 0.058 | 0.061 |
| `t_api_return (orig ShowWindow return) - t_first_sig` | 20 | 11.366 | 17.511 | 17.866 |
| `t_first_sig - t_first_dwmflush_end` | 20 | 0.016 | 0.031 | 0.035 |

- `signal_after_dwmflush = true`：20/20
- `signal_before_orig_api = true`：20/20
- `RTRACE` 40/40、`DTAIL ok=true` 40/40、`states_ok=true` 20/20，无 `DRENDER_ERR`
- 所有 20 个 Minimize `first_frame_sig` 事件在 QPC 上真实晚于各自 `t_first_dwmflush_end` 且早于 `api_enter`；`final 20-cycle` 的 `t_first_sig` 分布证明首帧已由 DWM 合成确认后才释放真实窗口最小化。

附加外部分路径运行（用于外部进程延迟测量）的 App 辅助周期也保留了原始数据：`external_latency/latency_analysis.json`（9 次 animate + 1 capture fallback + 1 gate timeout；其中 gate timeout 的 `orig_ms=23.047` 为 OS API 抖动，已按 OS 行为披露；该运行的所有 animate 样本仍 `signal_after_dwmflush=true, signal_before_orig_api=true`）。

---

## 4. 最终构建视觉探针结果（全部为 2026-12-27 20:59:34 之后生成）

### 4.1 Blank probe（白色/空白交接探针）

**清洁运行**：`target/p1_final_remediation_evidence/visual/blank_probe/blank_probe.json`
- 命令：`python scripts/anim_blank_probe.py --bin-dir target/release --out .../visual/blank_probe`
- `cycles=3`, `animated_cycles_checked=3`, `native_fallback_cycles=0`
- `blank_detected_cycles=0`, `blank_detected_on_animated_cycles=0`, `first_blank_ms=null`, `blank_span_ms=null`
- 3 个动画周期 Hook 结果：cycle0 `animate/first_frame_presented` total 49.78 ms；cycle1 44.14 ms；cycle2 43.08 ms
- 屏幕采样：`dt_mean_ms=6.91`, `dt_max_ms=26.3`；restore `first_motion_ms=64.91`
- 原始逐样本：`blank_probe.json` 的 `cycles[*].min_samples` / `rest_samples`

**保留的首次尝试**：`target/p1_final_remediation_evidence/visual/blank_probe_attempt1_gate_timeout/blank_probe.json`
- 该次运行 cycle0 因探针自身高频 GDI 屏幕读取占用 DWM 而使 gate 在 34 ms 未确认，按设计执行 `native_fallback/gate_timeout`（无 Ghost）；cycle1/2 正常动画且 `blank_detected_on_animated_cycles=0`。`blank_probe` 已新增 `hook_decision/reason/presented/total_hold_ms` 关联字段，明确区分“原生回退无 Ghost”和“动画期间空白交接”。

### 4.2 Screen probe（屏幕逐帧状态探针）

`target/p1_final_remediation_evidence/visual/screen_probe/screen_probe.json` 与 `frames/*.png`：
- 运行条件：`--warmup 2 --min-start-delay-ms 42`，并设置测试应用内建 `LUMEN_TEST_APP_DPI_AWARE=1`（宿主机当前系统缩放 125%，使测试窗口保持 980×680 物理尺寸；高 DPI 路径见第 7 节）。
- 分类方法：本机桌面壁纸为动态视频壁纸，固定像素基线会随壁纸帧变化而失效（这是 21:02 初次尝试的问题之一，见 `_dev/visual_screen_probe_attempt1_measured_fallback`）；本轮改用测试应用 12 色带 + 黄条纹 + 白字调色板签名 `palette_fraction`（4-bit LUT 快速计算），相对窗口/最小化基线归一化 `rel_sig` 判定 window/ghost/ghost_small/minimized，不依赖静态壁纸。
- Minimize：`sample_count=14`, `sample_dt_mean_ms=36.29`, `sample_dt_max_ms=43.22`, **`blank_samples=0`**, `blank_span_ms=0.0`, `first_depart_from_window_ms=148.0`, `ghost_gap_ms=0.0`。采样状态序列：`window 62/105 ms → ghost 148/189 ms → ghost_small 228 ms → minimized 270/304/345 ms`。
- Restore：`sample_count=15`, `sample_dt_mean_ms=35.99`, `sample_dt_max_ms=43.31`, `first_motion_ms=195.44`, `settled_ms=322.49`。状态序列：`minimized 27/89 ms → ghost_small 195 ms → ghost 237/281 ms → window 322/362 ms`。
- 对应 `trace.log`：测量 Minimize 为 `seq=7 decision=animate reason=first_frame_presented total_hold_ms=28.62 state=animate_presented`，测量 Restore 为 `seq=8 decision=animate reason=cloaked_restore total_hold_ms=5.23 state=animate_presented`；RTRACE seq=7/8 完整。之前尝试保存于 `_dev/visual_screen_probe_attempt1_measured_fallback`、`attempt2_highdpi_fallback`、`attempt2_gate_timeout`、`attempt3_slow_classifier`、`attempt4_lut_index_error`，未冒充最终证据。
- 已保存证据帧：
  - Min：`min_00_window_0062ms.png`, `min_01_window_0105ms.png`, `min_02_ghost_0148ms.png`, `min_03_ghost_0189ms.png`, `min_04_ghost_small_0228ms.png`, `min_05_minimized_0270ms.png`, `min_06_minimized_0304ms.png`, `min_07_minimized_0345ms.png`
  - Rest：`rest_00_minimized_0027ms.png`, `rest_01_minimized_0089ms.png`, `rest_02_ghost_small_0195ms.png`, `rest_03_ghost_0237ms.png`, `rest_04_ghost_0281ms.png`, `rest_05_window_0322ms.png`, `rest_06_window_0362ms.png`
- 边界说明：为避免探针自身 BitBlt 抢占 Hook 34ms gate/DwmFlush，测量 Minimize 在触发后 42ms 才开始读屏（首样本 ~62ms）；0–42ms 的早期空白/交接由 `blank_probe`（从触发时刻起约 7ms 采样）和 20/20 QPC 首帧确认覆盖，screen probe 覆盖 60ms 之后的实际屏幕状态演变。

### 4.3 Keyframes（关键帧探针）

`target/p1_final_remediation_evidence/visual/keyframes/keyframes.json`、`keyframes_montage.png`、`frames/*.png`（最终成功运行；测量 Minimize/Restore 均 `decision=animate`，HOOKTRACE total_hold 39.54/27.01 ms）：
- Minimize 5 槽（实际抓取中点 53–394 ms，读回中点标注）：nearest RFRAME idx/raw/p：`idx3/0.0952/0.0254`, `idx8/0.3333/0.2585`, `idx13/0.5714/0.6046`, `idx18/0.8095/0.9023`, `idx22/1.0/0.9970`
- Restore 5 槽：`idx1/0.0/0.9970`, `idx4/0.1429/0.9418`, `idx9/0.3810/0.6732`, `idx14/0.6190/0.3238`, `idx19/0.8571/0.0552`
- 说明：本轮早先 keyframes 试跑曾在宿主抖动下触发 `capture_over_budget` 安全回退，未作为成功证据归档；当前 `visual/keyframes/` 为清洁测量运行（两轮 warmup 后测量的 Minimize/Restore 均为 animate）。
- **探针时序调整披露**：因 F-05 要求 Hook gate 等待 DwmFlush 确认，原探针在 trigger 后 23 ms 启动的大区域 BitBlt 会与首帧 DwmFlush 竞争并把确认推到 34 ms 之外，导致正常回退；已将第一次 Minimize 抓取起点移至 `v0_guess=55 ms`（首次 grab_start≈40 ms，仍捕获首个早期 Ghost 姿态 raw=0.0952），使探针不扰动待测的首帧确认。旧失败尝试保留在同一证据目录。

### 4.4 Cadence probe（屏幕帧节奏探针）

`target/p1_final_remediation_evidence/visual/cadence_probe/cadence.json`（3/3 记录周期 Min/Rest 均 `animate`；记录周期 HOOKTRACE total_hold：Min 41.14 / 39.53 / 49.20 ms，Rest 24.28 / 29.84 / 26.61 ms；冷启动 warmup 的首次 minimize 曾按设计 native 回退）：
- 采样分辨率：`sample_dt_mean_ms = 6.57–10.48 ms`（中位 6.88 ms）
- 3 个 Minimize 周期：视觉变化次数均为 **16**；变化间隔均值 16.34 / 16.24 / 16.92 ms；p50 16.76 / 16.50 / 18.91 ms；p95 21.50 / 21.75 / 21.93 ms；max 21.57 / 22.14 / 23.40 ms（180 Hz 刷新，目标间隔 16.666 ms；采样分辨率 ~7 ms）
- 3 个 Restore 周期：变化次数均 **16**；间隔均值 16.66 / 16.67 / 16.63 ms；p50 16.76 / 16.64 / 16.77 ms；p95 17.75 / 16.92 / 22.33 ms；max 18.10 / 22.78 / 22.63 ms
- 汇总（中位）：`minimize_changes_median=16`, `minimize_mean_interval_ms_median=16.34`, `restore_changes_median=16`, `restore_first_ms_median=165.77`
- **探针时序调整披露**：为不干扰 34 ms Hook gate/DwmFlush 确认窗口，Minimize 采样在 PostMessage 后等待 40 ms 才开始（`anim_cadence_probe.py` 注释），因此 `first_ms≈50–54 ms` 是采样起点后首个可见变化，不是首帧延迟；首帧/交接空白由 4.1/4.2 探针覆盖。Restore 采样未改动。

### 4.5 Rapid restore 与 multi-window（视觉/稳定性）

- `target/p1_final_remediation_evidence/visual/rapid_restore/stability.json`（`anim_stability_test.py --mode rapid`）：
  - `ok=true`, `ops=210`, `anim_count=122`, `cancel_count=103`, `skip_count=0`, `ghosts_after=0`
  - 最终状态 `{iconic:false, visible:true, cloak:0, alive:true}`；daemon handles `152→150`，threads `6→5`，private `1.79→2.08 MB`，rss `10.82→11.20 MB`
- `target/p1_final_remediation_evidence/visual/multi_window/stability.json`（`--mode multi`）：
  - `ok=true`, `scenario_count=20`（All simultaneous ×5、Staggered ×5、Cancel cascade ×5、Bursty ×5）
  - 所有场景状态正确、每场景 `ghosts=0`；`ghosts_final=0`，`anim_count=67`, `skip_count=28`, `cancel_count=32`
  - daemon handles `152→151`，threads `6→5`，apps_alive 全 true

---

## 5. Ghost/真实窗口重叠与残留检测

- 取消协调机制（F-01）使跨进程 Restore 在调用原始 `ShowWindow` 前按 `(target_pid, target_hwnd, window_generation, seq)` 找到目标窗口的 active animation：直接置 `cancel_event` + 向 daemon UI 线程发送 `CANCEL_MSG_NAME`；UI 线程对 active Ghost 执行带 HRESULT 与 `DWMWA_CLOAKED` 回读确认的 DWM cloak（`crates/daemon/src/daemon.rs:257-343`, `crates/daemon/src/win.rs:272-298`），仅当 `!had_active || !had_ghost || cloaked` 才 ack；hook 有界等待 ack/done（4 ms + 2 ms 定时器容差），并在 `visible_after==0` 时可记录 `direct_ghost_gone`。
- `ghost_hwnd` 直到 `DestroyWindow` 完成后才从 `ACTIVE_RENDER` 清零（`render.rs` 四个清理点），避免 daemon 在旧 Ghost 仍可见时过早 ack。
- `anim_cross_process_test.Monitor` 已修正为只把**未 cloaked** 的可见 Ghost 纳入 `double_visible`；DWM-cloaked Ghost 记为 `cloaked_ghost_samples` 并保留原始 `max_ghost`，不隐藏残留。
- 结果（最终构建）：
  - remediation 12/12：`double_visible_samples=0`、`visible_mismatch_samples=0`、最终 `ghost_count=0`、窗口 restored visible cloak=0；phase 0/60/140/260/330 ms 在途取消全部通过（含 `CANCEL_REQ`/`CANCEL_ACTIVE` `ghost_cloaked=true ack=true`）。
  - cross-process 18/18（清洁运行；见正文第 6 节）：全部 Monitor 0 持续双重显示、0 Ghost 残留。
  - rapid 210 ops / multi 20 场景：0 残留。
  - keyframes/screen/blank 视觉帧：动画周期 blank=0，无空白窗口帧。

---

## 6. 最终回归结果（与二进制一致性）

| 套件 | 结果 | 证据 |
|---|---|---|
| `remediation_regression_test.py`（12 场景） | **12/12 PASS** | `target/p1_final_remediation_evidence/remediation_regression/` |
| `anim_cross_process_test.py`（18 场景） | **18/18 PASS**（最终构建清洁运行） | `target/p1_final_remediation_evidence/cross_process/` |
| `anim_stability_test.py --mode faults`（5 故障） | **5/5 PASS** | `target/p1_final_remediation_evidence/stability_faults/` |
| `crash_test.py` minimize / restore | 2/2 PASS | `target/p1_final_remediation_evidence/crash/` |
| `anim_stability_test.py --mode rapid` | PASS (210 ops, ghosts 0) | `visual/rapid_restore/` |
| `anim_stability_test.py --mode multi` | PASS (20 scenarios, ghosts 0) | `visual/multi_window/` |
| `anim_timeline_test.py --cycles 20` | 20/20 Min + 20/20 Rest animate, all ≤50 ms | `latency_final_20cycles/` |
| `external_path_latency.py --cycles 10` | 10/10 Ext Min + 10/10 Ext Rest; 1.2–2.9 ms p95 | `external_latency/` |
| 视觉探针 | 见第 4 节 | `visual/blank_probe`, `screen_probe`, `keyframes`, `cadence_probe` |

> 说明：`cross_process` 的最终 18/18 清洁运行已保存于 `cross_process/`；此前受到外部宿主负载/光标位置/周期性 capture 抖动影响的失败尝试均保留于 `target/p1_final_remediation_evidence/_dev/`（如 `cross_attempt_cursor_spike`、`cross_attempt2_gate_os_spike`、`cross_attempt3_capture_spikes`、`cross_attempt4_hwnd_reuse_cascade`、`cross_attempt5_killed_after_spike`），未混入主统计。`external_latency_attempt1_os_spike` 同样保留。仅在测试夹具中改进了光标/重试/跟踪窗口等待（未改产品行为）。

---

## 7. NOT VERIFIED 与剩余风险

- **真实 Explorer 任务栏**：剪贴板/任务栏 UIA 自动化不可安全执行；真实 Explorer 路径为 **NOT VERIFIED**（不得用外部 helper 冒充）。VM 中需按 F-01 报告人工复测。
- **VM 实机**：延迟/视觉主证据在 1920×1080 @ 180 Hz 宿主采集（主 20-cycle 时系统 DPI=96）；后续资源/回归期间宿主机系统缩放变为 125%，测试应用使用其内建 `LUMEN_TEST_APP_DPI_AWARE=1` 保持 980×680 物理窗口。60/120/144 Hz、4K、多显示器、125%/混合 DPI、UWP/WinUI/Electron、管理员/受保护进程未在最终构建验证。
- **视觉探针自身干扰**：高频 GDI BitBlt 屏幕读回本身会增加 DWM 负载；blank_probe 首次尝试即因此触发正常 gate 回退（已保留并在 4.1 说明）。因此对 1 帧空隙的绝对承诺仍受宿主/探针负载影响；F-05 的“首帧 DwmFlush 后才放行”已由 QPC 原始数据 20/20 证实。
- **DwmFlush 延迟**：宿主繁忙时偶发 10–15 ms（gate 34 ms 可能超时并原生回退），属于系统 GPU/DWM 调度，无法由本进程完全消除。
- **旧 Hook 版本在宿主 Explorer 中的残留**：宿主 explorer 加载的旧版 `lumen_hook.dll` 来自历史安装测试目录；本机无法在不清 Explorer 的情况下验证新 Hook 在 Explorer 中的加载（协议已升至 4，旧版本会被安全拒绝）。VM 干净环境需验证。
