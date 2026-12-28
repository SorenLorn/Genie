# Lumen Dock — P1 / P2 轻量功能与动态场景报告

日期：2026-12-28
范围：在「Rust 轻量化、不新增 crate 依赖、P3（任务栏透明/亚克力）不做」的前提下，完成 P1 与 P2 功能。

> **后续变更说明（2026-12-28，v0.1.1 后提交于 main，未包含在 v0.1.1 发布资产中）：** 本报告保留为当时的历史证据。之后根据真机反馈移除了未经请求的「最大化/还原缩放动画」及其 `maximize_enabled` 配置/托盘开关/`MAXIMIZE_BEGIN`/`UNMAXIMIZE_BEGIN` 事件；最大化/还原现在始终原生执行。Hook 预算由 6/18/34 ms 调整为 10/45/70 ms，CPU 光栅器增加扫描线 span 裁剪、AVX2 提取拷贝和针对大画布的持久化多带线程池。详见 [DOCUMENTATION_FINAL_REVIEW.md](DOCUMENTATION_FINAL_REVIEW.md) 与当前 [ARCHITECTURE.md](ARCHITECTURE.md)。

## 1. P1 实现

### 1.1 配置持久化（`config.ini`）
路径：`%LOCALAPPDATA%\Lumen Dock\config.ini`（测试 suffix 为 `config-<suffix>.ini`；可用 `LUMEN_CONFIG_FILE` 覆盖）。

| 键 | 默认 | 说明 |
|---|---|---|
| `animation_enabled` | 1 | 全局动画开关（暂停时 Hook 直接原生回退，无 gate 等待） |
| `diagnostics` | 0 | 诊断日志开关（`trace[-suffix].log`） |
| `duration_ms` | 350 | 动画时长（100–2000 ms；托盘提供 200/300/350/500/700 ms） |
| `minimize_enabled` | 1 | 最小化动画开关 |
| `restore_enabled` | 1 | 恢复（从最小化）动画开关 |
| `maximize_enabled` | 1 | 最大化/还原（缩放）动画开关 |
| `exclude` | 空 | 分号分隔的小写 exe 名列表（最多 32 个，受 512 UTF-16 控制块限制） |
| `scene_fullscreen` | 1 | 全屏应用时暂停 |
| `scene_battery` | 1 | 节电模式时暂停 |
| `scene_remote` | 1 | 远程桌面会话时暂停 |
| `scene_shell_ui` | 1 | 开始菜单/搜索/任务视图打开时暂停 |
| `scene_maximized` | 0 | 最大化窗口时暂停（默认关闭，避免影响最大化缩放动画） |

### 1.2 托盘菜单（中/English 自动切换）
- 启用动画（checkable）
- 重启动态交互
- 动画设置 ▸
  - 最小化动画 / 恢复动画 / 最大化/还原动画（checkable）
  - 动画时长 ▸ 200 / 300 / 350 / 500 / 700 ms（单选）
  - 排除当前应用（显示当前/最近前台应用 exe 名，checkable）
  - 清空排除列表
- 动态场景 ▸
  - 全屏应用时暂停 / 节电模式时暂停 / 远程桌面时暂停 / 开始菜单/搜索/任务视图时暂停 / 最大化窗口时暂停
- 诊断日志（checkable）
- 开机自启（checkable，HKCU `Software\Microsoft\Windows\CurrentVersion\Run` 的 `Lumen Dock` 值，指向同目录 `lumen-launch.exe`）
- 提示和技巧（MessageBox，说明标题栏 vs 任务栏/快捷键触发边界）
- 关于 / 状态（版本 + 当前状态、时长、各方向开关、排除列表、动态场景、诊断、自启、配置路径）
- 退出 Lumen Dock

### 1.3 排除应用机制
- 共享控制块扩展为 `ControlBlock`（`CONTROL_VERSION=2`，约 1KB）：
  - `flags`: `PAUSED(1)` / `DIAGNOSTICS(2)` / `MINIMIZE_DISABLED(4)` / `RESTORE_DISABLED(8)` / `AUTO_PAUSED(16)` / `EXCLUDE_ACTIVE(32)` / `MAXIMIZE_DISABLED(64)`
  - `duration_ms`、`exclude_seq`（seqlock）、`exclude_utf16[512]`
- Hook 缓存当前进程 exe 小写 basename；命中列表时最小化/恢复/缩放均直接原生回退（`reason=app_excluded`）。
- 真实托盘点击时前台可能变成 daemon 自身窗口；daemon 记录最近真实应用前台 exe（`LAST_APP_EXE`，由 `EVENT_SYSTEM_FOREGROUND` 与启动时更新），`排除当前应用` 在菜单打开后仍能解析到正确应用。

### 1.4 状态与提示
- `提示和技巧` 与 `关于 / 状态` 通过 `MessageBoxW` 显示；状态包含运行/用户暂停/场景自动暂停、时长、方向开关、排除列表、动态场景、诊断、自启与配置文件路径。

## 2. P2 实现

### 2.1 动态场景自动暂停
- 全局场景（daemon 启动、`EVENT_SYSTEM_FOREGROUND`、`WM_POWERBROADCAST`、托盘切换时刷新）：
  - **远程桌面**：`GetSystemMetrics(SM_REMOTESESSION) != 0`
  - **节电模式**：`GetSystemPowerStatus().SystemStatusFlag & 1`
  - **开始菜单/搜索/任务视图**：前台窗口为 `MultitaskingViewFrame` 或 `Windows.UI.Core.CoreWindow`/`Xaml_WindowedPopupClass` 且进程为 `StartMenuExperienceHost.exe` / `SearchHost.exe` / `SearchApp.exe` / `ShellExperienceHost.exe`
  - 命中时置 `CONTROL_FLAG_AUTO_PAUSED`，Hook 直接原生回退（`reason=scene_auto_paused`，无 gate 等待）。
- 目标窗口场景（daemon `handle_event` 内检查并 `rollback_event`）：
  - **全屏应用**：目标窗口 DWM 扩展边框覆盖其显示器（16px 容差以吸收不可见边框）
  - **最大化窗口**（可选，默认关）：`IsZoomed(hwnd)`
  - 命中时记录 `SKIP ... reason=scene_pause_fullscreen` / `scene_pause_maximized`，不创建 Ghost，窗口原生最小化/恢复。
- 测试专用环境变量（仅测试）：`LUMEN_TEST_SCENE_BATTERY=1`、`LUMEN_TEST_SCENE_REMOTE=1`、`LUMEN_TEST_SCENE_SHELL_UI=1`。

### 2.2 最大化 / 还原缩放动画
- 协议新增 `EVENT_KIND_MAXIMIZE_BEGIN=3`、`EVENT_KIND_UNMAXIMIZE_BEGIN=4`。
- Hook 在进程内拦截：
  - `SW_MAXIMIZE` / `SC_MAXIMIZE`（ShowWindow、SetWindowPlacement、DefWindowProcW）
  - 最大化窗口的 `SW_RESTORE` / `SC_RESTORE`（`IsZoomed && !IsIconic`）
- 流程（复用 restore 的 cloak/uncloak 安全握手）：
  1. 记录旧窗口矩形；DWM cloak 真实窗口（回读验证，失败则回滚原生）；
  2. 调用原始 API（窗口在 cloak 下变为最大化/还原）；
  3. 通知 daemon；daemon 用 `PrintWindow` 捕获当前窗口内容，以旧矩形为 `source.rect`、当前新矩形为 `target_rect`，复用现有 CPU Genie 渲染器（p 0→p_max）把内容从旧矩形缩放/展开到新矩形；
  4. 结束时在 Ghost 仍覆盖窗口时执行 uncloak 握手，再销毁 Ghost、恢复 transitions。
- 渲染器新增 `RenderOptions { is_zoom, cloaked_teardown, dir_name }`；zoom 使用 p 递增方向与 `cloaked_teardown` uncloak，其余最小化/恢复路径不变。
- 跨进程最大化/还原仍原生降级（`cross_process_maximize_native` / `cross_process_unmaximize_native`），不阻塞调用方。
- 托盘「最大化/还原动画」开关关闭时原生回退（`reason=maximize_disabled`）。

### 2.3 任务栏点击最小化（安全边界）
点击任务栏图标 / Win+D / Win+M 走 Explorer 跨进程 `ShowWindowAsync(SW_MINIMIZE)`。P1 安全约束要求不得阻塞 Explorer UI 线程，且实测目标进程 Hook 不会截获 `ShowWindowAsync` 触发的内部最小化。因此该路径**保持原生最小化**（`cross_process_minimize_native`），未改为动画；标题栏最小化按钮、恢复、最大化/还原均已有动画。

## 3. 修改文件
- `crates/protocol/src/lib.rs`：ControlBlock v2、标志、排除列表、缩放事件类型。
- `crates/daemon/src/daemon.rs`：设置/配置、托盘菜单与命令、动态场景、自动启、状态/提示、缩放事件处理、前台 exe 追踪。
- `crates/daemon/src/render.rs`：RenderOptions zoom/teardown 字段与日志方向。
- `crates/hook/src/lib.rs`：方向/排除/场景/最大化检查、缩放拦截与 cloak 流程、`begin_animation` 扩展、`dir` 日志标签。
- `crates/daemon/Cargo.toml`：为既有 `windows-sys` 增加 `Win32_System_Power`、`Win32_System_Registry` feature（无新增 crate）。
- `scripts/p1_p2_features_test.py`：新增 P1/P2 回归测试。
- `README.md`：更新特性与托盘说明。

## 4. 验证结果

### 4.1 构建与静态检查
- `cargo fmt --all -- --check`：通过
- `cargo clippy --workspace --all-targets -- -D warnings`：通过
- `cargo test --workspace`：通过
- `cargo build --release --workspace`：通过

### 4.2 新增 P1/P2 回归：`scripts/p1_p2_features_test.py`
输出：`target/p1_p2_features_evidence/p1_p2_features.json`
结果：**5/5 PASS**（`overall_ok=true`）
- `duration_and_directions`（20 checks）：500ms 配置生效且 `RTRACE frames_planned>=30`；最小化关闭 → `reason=minimize_disabled`；恢复关闭 → `reason=restore_disabled`；重新开启后动画恢复。
- `exclude_list`（9 checks）：前台应用加入排除 → `reason=app_excluded`（最小化/恢复均原生、无 Ghost）；清空后动画恢复。
- `scene_auto_pause_env`（24 checks）：节电/远程桌面/Shell UI 三种场景启动即 `SCENE_AUTO_PAUSE active=1`，Hook `reason=scene_auto_paused`；托盘关闭对应场景后动画恢复。
- `scene_fullscreen_and_maximized`（12 checks）：全屏目标 → daemon `SKIP ... reason=scene_pause_fullscreen`；最大化窗口 + `scene_maximized=1` → `reason=scene_pause_maximized`；关闭后恢复动画。
- `maximize_unmaximize_animation`（15 checks）：最大化/还原均 `kind=maximize` / `kind=unmaximize`、Hook `decision=animate`（`cloaked_zoom`）、cloak/uncloak 成功、最终窗口可见且 cloak=0、无 Ghost 残留；关闭最大化动画后 `reason=maximize_disabled` 原生最大化。

### 4.3 既有回归
- `scripts/fallback_controls_test.py`：**4/4 PASS**
- `scripts/remediation_regression_test.py`：**12/12 PASS**
- `scripts/anim_cross_process_test.py`：**18/18 PASS**（`overall_ok=true`，输出 `target/p1_p2_features_evidence/cross_process/cross_process.json`），覆盖 same-process 最小化/恢复、跨进程外部路径、cloak 失败、daemon 不可用/重启、rapid restore、多窗口、TTL、gate timeout、UIA 超时/退出等。

### 4.4 二进制（Release v0.1.1）
- `lumendockd.exe`：`E39F114BD8929DBF…`（636,928 bytes）
- `lumen_hook.dll`：`83877BC8D0102555…`（284,672 bytes）
- `lumen-uia-helper.exe`：`6413945608DB01C3…`
- `lumen-launch.exe`：`8B35D5004337C5DE…`
- `lumen-test-app.exe`：`0E5BC9FC12859C63…`

安装包：`target/installer/output/LumenDock-Setup-0.1.1-x64.exe`（2,463,818 bytes，SHA256 `B337E8963B175AA7D1B23915E1D30CE09197D8D384761C622155E0ECBCD52AEF`）。

### 4.5 短时资源采样（非正式 10 分钟）
`scripts/resource_test.py --idle-s 3 --post-s 2 --cycles 2`（`target/p1_p2_features_evidence/resource_quick/`）：
- idle handles 141，Private Bytes 1.56 MB，CPU 0%
- active peak handles 156，active peak WS 24.5 MB
- post handles 148，post CPU 0%
- P1-4 句柄预算 ≤120 仍为 FAIL（既有问题）。

## 5. 未验证 / 限制
- 真实 VM 托盘鼠标点击、开机自启注册表切换、提示/关于对话框显示未自动化（命令路径已通过 `WM_COMMAND` 测试；`autostart_is_enabled` 仅编译验证）。
- 真实 Explorer 任务栏点击最小化动画未实现（保持原生安全降级，见 2.3）。
- P1-4 句柄预算 ≤120 仍为 FAIL（既有问题；本轮控制块仅增加 1 个常驻映射句柄，约 1KB 共享内存，无新增线程/COM/GDI 常驻资源）。
- 正式 10 分钟资源测试未在本轮重跑。
