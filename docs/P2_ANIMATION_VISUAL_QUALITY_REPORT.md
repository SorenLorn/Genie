# P2 动画视觉质量报告

- 日期：2026-12-27
- 环境：1920×1080 @144.01Hz、125% DPI、`lumen-test-app`（DPI-unaware）ext=1207×841，动画 350ms / 24×24 tiles / 72fps（25 间隔，26 帧）。
- 结论：**PASS**（当前环境；真实 VM/其它 DPI/多显示器见最终验收报告 NOT VERIFIED 项）。

---

## 1. 轨迹与 Genie 网格

Lumen Dock 的几何沿用 Windhawk `macos-minimize-animation.wh.cpp` 的 macOS lamp 曲线（`crates/geometry/src/lib.rs` `lamp_vertex_macos`）：
- `p∈[0,0.3]`：窗口顶部固定，底部向下拉伸进入任务栏上方间隙并向目标 X 弯曲（`k=p/0.3`）；
- `p∈(0.3,1]`：底部固定在任务栏目标上沿 `y=i.y`，顶部向下收束（`j=(p-0.3)/0.7`），横向以 1/7 正弦幅度向任务栏图标中心汇聚；
- 目标在窗口上方时通过垂直镜像处理（`lamp_vertex`，`lamp_p_max` 同步支持）。

本轮修复的两个视觉缺陷：
1. **端点折叠**：原实现 `p=1` 时网格高度为 0，被 degenerate guard 跳过——restore 首帧不可见并白等一个帧间隔，minimize 尾帧滞留 2 个间隔后销毁。现由 `lamp_p_max(w,i,4.0)` 得到 `p_max=0.996872`，Minimize 终点与 Restore 起点都是同一 **28.5×4.0 px 短条**（x 521.8..550.4，位于目标图标中心 x=536、任务栏上沿 y=1016..1020），全部 26 帧非退化。
2. **快照内容完整性**：原 `PrintWindow` 对 125% 缩放的 DPI-unaware 窗口只抓取左上 980×680 未缩放内容，ext 区域产生 **35.0% alpha=0 / 36.2% 全零 RGB**（`capture_baseline.bmp`，354,807/1,015,087 像素透明）——动画中表现为右侧/底部大片黑洞。现共享 `lumen-capture` 在 UNAWARE 线程上下文按逻辑尺寸抓取，再用两遍 SSE2 双线性映射到物理 ext rect：`capture_opt.bmp` 1207×841 共 1,015,087 像素 **alpha=0 为 0、RGB 全零为 0**；DPI-aware 路径 `capture_opt_dpi_aware.bmp` 1209×842 同样 0 透明像素。

---

## 2. 缓动曲线选择（对比 Linear / EaseOut / Smoothstep）

Windhawk 两版实现的差异：
- `genie-minimize-animation.wh.cpp:143-146`：`progress=elapsed/total` 线性；
- `macos-minimize-animation.wh.cpp:1448-1451`：`raw=elapsed/dur; eased=raw²(3-2raw)`（smoothstep），再按方向取 `1-eased`/`eased`。

在相同 lamp 几何下对三种曲线做离屏轨迹仿真（350ms@72fps，原始窗口 1207×841、目标 28×41）：

| 曲线 | 起始阶段速度 | 中段速度 | 结束阶段 | 与 lamp 曲线组合观感 |
|---|---|---|---|---|
| Linear | 立即以固定 `p` 速率起步；前几帧只做底部拉伸（1–7px） | 折弯段恒定高速，无加减速 | 到终点仍保持高速，随后突然冻结/销毁 | 中段无缓冲，收束生硬 |
| EaseOut (quad/cubic) | 起始最快（以为会“太冲”） | 减速快，中后段发闷 | 尾部几乎停住但无 p_max 映射时会死帧 | 与“先拉伸再吸入”的几何节奏不匹配（几何自身在中段最快） |
| **Smoothstep（采用）** | 前 1–2 帧位移 <3px 的缓入（约 28ms 内建立拉伸） | `p` 在 raw 0.4–0.6 斜率最大，与 lamp 折弯吸力同相，最高质心速度 ~38.3px/帧（72fps 下 ~2750px/s） | 平滑减速：最后 0.96→1.0 仍从 10px 高收到 4px，不再冻结 | 缓入缓出与吸附收束自然，与 Windhawk 现代实现一致 |

**结论**：保留 Smoothstep，但改为 `p = p_max * smoothstep(raw)`（minimize）/`p = p_max * (1-smoothstep(raw))`（restore），解决了原实现“端点 clamp 后约 12% 进度静止”的死尾问题。

---

## 3. 逐帧运动学与 Minimize/Restore 对称性

完整逐帧数据：`target/p2_animation_final_evidence/visual_motion_profile.csv`（72fps，25 间隔，26 帧，坐标单位物理像素）。节选：

| 帧 | raw | Minimize bbox (l,t)-(r,b) / 尺寸 | Minimize Δcy / ΔH | Restore bbox / 尺寸 |
|---|---|---|---|---|
| 0 | 0.00 | (134,125)-(1341,966) 1207×841 | 0 / 0 | (521.8,1016)-(550.4,1020) 28.5×4.0 |
| 1 | 0.04 | (134,125)-(1341,966.8) 1207×841.8 | +0.4 / +0.8 | (521.6,1010)-(550.9,1020) 29.4×10.0 |
| 2 | 0.08 | (134,125)-(1341,969.3) 1207×844.3 | +1.2 / +2.5 | (520.7,992.8)-(552.6,1020) 31.9×27.2 |
| 4 | 0.16 | (134,125)-(1341,978.3) 1207×853.3 | +2.6 / +5.2 | (515.5,928.6)-(563.2,1020) 47.6×91.4 |
| 6 | 0.24 | (134,125)-(1341,992.0) 1207×867.0 | +3.7 / +7.3 | (493.8,831.0)-(607.4,1020) 113.5×189.0 |
| 8 | 0.32 | (134,125)-(1341,1009.4) 1207×884.4 | +4.5 / +9.1 | (431.9,708.0)-(733.8,1020) 301.9×312.0 |
| 10 | 0.40 | (137.8,190.1)-(1333.3,1020) 1195.6×829.9 | +33.0 / -64.1 | (323.8,567.4)-(954.1,1020) 630.4×452.6 |
| 12 | 0.48 | (172.1,340.5)-(1263.4,1020) 1091.3×679.5 | +37.9 / -75.9 | (211.4,416.9)-(1183.3,1020) 971.9×603.1 |
| 13 | 0.52 | (211.4,416.9)-(1183.3,1020) 971.9×603.1 | +38.3 / -76.4 | (172.1,340.5)-(1263.4,1020) 1091.3×679.5 |
| 15 | 0.60 | (323.8,567.4)-(954.1,1020) 630.4×452.6 | +37.3 / -74.5 | (137.8,190.1)-(1333.3,1020) 1195.6×829.9 |
| 17 | 0.68 | (431.9,708.0)-(733.8,1020) 301.9×312.0 | +34.3 / -68.6 | (134,125)-(1341,1009.4) 1207×884.4 |
| 19 | 0.76 | (493.8,831.0)-(607.4,1020) 113.5×189.0 | +29.4 / -58.8 | (134,125)-(1341,992.0) 1207×867.0 |
| 21 | 0.84 | (515.5,928.6)-(563.2,1020) 47.6×91.4 | +22.6 / -45.2 | (134,125)-(1341,978.3) 1207×853.3 |
| 23 | 0.92 | (520.7,992.8)-(552.6,1020) 31.9×27.2 | +13.7 / -27.5 | (134,125)-(1341,969.3) 1207×844.3 |
| 24 | 0.96 | (521.6,1010)-(550.9,1020) 29.4×10.0 | +8.6 / -17.2 | (134,125)-(1341,966.8) 1207×841.8 |
| 25 | 1.00 | (521.8,1016)-(550.4,1020) 28.5×4.0 | +3.0 / -6.0 | (134,125)-(1341,966) 1207×841 |

对称性验证：Minimize 第 n 帧与 Restore 第 25−n 帧的 `p` 互为 `p_max - p`，bbox 完全对应；第 13 帧与第 12 帧在两条路径互换。起止矩形准确匹配真实窗口 ext 与任务栏目标条列，无起点/终点偏移。轨迹在 raw≈0.32–0.60 为真实 lamp 折叠高速段，位置单调（顶边只向下、底边只向上或固定在 1020），无反向跳动；`p_max` 收尾末帧仍有 3px/帧的收束运动，不存在静止死帧。

---

## 4. 视觉帧序列证据

真实屏幕 PNG（ROI 29,105 1433×975；180° BGR→RGB 正常导出）：

- 基线（旧二进制）：`target/p2_animation_final_evidence/runs/screen_baseline_v4/frames/`
  - `ref_visible.png`、`ref_minimized.png`；minimize：`min_00_window_0018ms.png`、`min_01_ghost_0100ms.png`、`min_02_ghost_0135ms.png`、`min_03_ghost_0206ms.png`、`min_04_ghost_small_0269ms.png`、`min_05_ghost_small_0314ms.png`、`min_06_ghost_small_0358ms.png`；restore：`rest_00`…`rest_06`。
- 优化后（最终 Release 实跑）：`target/p2_animation_final_evidence/runs/screen_opt_final/frames/`（minimize 0–368ms 共 7 帧、restore 20–395ms 共 7 帧；屏幕空白 0/14 样本，restore 首动 20.09ms）
  - 开始/0%：`min_00_window_0017ms.png`；约 15%：`min_01_ghost_0103ms.png`；约 25%：`min_02_ghost_0146ms.png`；约 40%：`min_03_ghost_0196ms.png`；约 60%：`min_04_ghost_0274ms.png`；约 80%：`min_05_ghost_small_0318ms.png`；结束：`min_06_ghost_small_0362ms.png`（另有 `ref_visible.png`/`ref_minimized.png`）
  - Restore：`rest_00_ghost_small_0023ms.png`（首帧 4px 条）→`rest_01_ghost_small_0093ms.png`→`rest_02_ghost_0210ms.png`→`rest_03_ghost_0259ms.png`→`rest_04_ghost_0306ms.png`→`rest_05_ghost_0348ms.png`→`rest_06_window_0395ms.png`（与真实窗口重合）
  - 关键帧与显示帧标注：`runs/keyframes_opt/keyframes_montage.png` 及 `frames/minimize_{0..4}_at_*.png`、`restore_{0..4}_at_*.png`（与 trace 最近呈现帧匹配：`nearest_frame_idx`/`nearest_p` 记录于 `keyframes.json`）
- 抓图内容直接对照：`capture_baseline.bmp`（可见 35% 透明/黑块） vs `capture_opt.bmp`、`capture_opt_dpi_aware.bmp`（完整内容）。

由于屏幕 BitBlt 一次约 15–20ms 且按钮/标题栏焦点变化会引入静态差异，屏幕探针仅用于“空白间隙/首帧位置/端点画面”证据；逐帧数值连续性以 `visual_motion_profile.csv` 与 `ab_summary_frames.csv` 为准。

---

## 5. 已知限制

- 视觉帧来自宿主 1920×1080@144Hz/125% DPI 的真实桌面抓取，非目标 VMware 虚拟机的最终屏幕抓取；Win11 圆角/透明标题栏、HDR、混合 DPI 多屏下的外观尚未在 VM 复核。
- `PrintWindow` 抓取包含窗口矩形内 DWM 圆角区域（圆角外为不透明黑/背景色），在圆角很大的现代 Win11 应用动画期间角落可能出现 1–2 帧矩形黑角；本轮未额外做圆角 alpha 掩码（历史 P2-C 亦未做，属于后续可选美化项）。
- 动画时长按 refresh 整除取整：350ms 在 72fps 下实际为 25×13.889=347.2ms（最终 DwmFlush 对齐后 trace `first_sig→loop_end` p50 为 346.24ms（minimize）/345.73ms（restore））；60Hz 下 21×16.667=350ms。
