# Lumen Dock — 轻量兜底开关与运行时控制报告

日期：2026-12-28
范围：借鉴 TranslucentTB 的托盘/状态思路，在 **Rust 轻量化、无新增 crate 依赖、P3（任务栏透明/亚克力）不做** 的前提下，实现第一层兜底与运行时控制能力。

## 1. 实现内容

### 1.1 共享控制块（16 字节，无新增句柄泄漏）
- `crates/protocol/src/lib.rs`
  - 新增 `ControlBlock { magic, version, flags, reserved }`（16 字节）、`CONTROL_MAGIC=0x4C444354`、`CONTROL_VERSION=1`。
  - `CONTROL_FLAG_PAUSED=1`、`CONTROL_FLAG_DIAGNOSTICS=2`。
  - `control_section_name(suffix) -> "Local\\LumenDockControl{suffix}"`（测试通过 `LUMEN_TEST_DAEMON_SUFFIX` 隔离）。
- `crates/daemon/src/daemon.rs`
  - 启动时创建/映射控制块并保留映射句柄（否则命名 section 在关闭句柄后无法被 `OpenFileMappingW` 打开；这是实现过程中发现并修复的真实缺陷）。
  - 托盘/命令修改状态时通过 `write_volatile` 更新 flags。
  - 退出时解除映射并关闭映射句柄。
- `crates/hook/src/lib.rs`
  - 绑定 daemon 时映射控制块；daemon 重启/重新绑定后重新映射（旧 16 字节 view 故意不卸载，避免与其他线程读取产生 use-after-unmap 竞态；每次 daemon 重启仅增加一个极小 view）。
  - `do_minimize_before_original` / `do_restore_before_original` 入口读取 `CONTROL_FLAG_PAUSED`；暂停时直接 `Skip`（无 trace）或 `Fallback("animation_paused")`（有 trace），**不进入 capture / 34ms gate 等待**，原生最小化/恢复立即执行。

### 1.2 托盘菜单（中文/English 自动切换）
`crates/daemon/src/daemon.rs` 的 `tray_show_menu`：
- `启用动画` / `Enable animations`（checkable）：暂停/恢复 Genie 动画；暂停时 Hook 直接原生回退。
- `重启动态交互` / `Restart animations`：
  - 取消在途动画（`cancel_active_render`：触发 cancel event + DWM cloak Ghost）；
  - 清空 pending cancel、cache invalidation、UIA 缓存；
  - 向 worker 发送 `pid=0, seq=0` 哨兵清空快照缓存；
  - 强制恢复 `animation_enabled=1` 并持久化；
  - 重置 auto-inject worker 的去重/冷却状态、重新注入 Explorer、重新注入并预热前台窗口；
  - 打印/diag 记录 `RESTART_ANIMATION ok=1`、`REARM reason=restart`。
- `诊断日志` / `Diagnostic log`（checkable）：开启后 daemon 与 Hook 都写入 `%LOCALAPPDATA%\Lumen Dock\trace[-<suffix>].log`；开启时立即创建文件；关闭后不再追加。
- `退出 Lumen Dock` / `Exit Lumen Dock`（原有）。
- `WM_COMMAND` 直接路由到同一个 `handle_tray_command`，便于自动化测试且不改变托盘行为。

### 1.3 配置持久化（纯标准库，无 serde）
- 路径：`%LOCALAPPDATA%\Lumen Dock\config.ini`（测试 suffix 为 `config-<suffix>.ini`；可用 `LUMEN_CONFIG_FILE` 覆盖）。
- 格式：`animation_enabled=0|1`、`diagnostics=0|1`。
- 启动时读取；托盘切换时立即写回；daemon 重启后保持暂停/诊断状态。

### 1.4 自动兜底与自愈
- Hook 绑定 daemon 后若 daemon 退出，原有 `init_thread` 会 `unbind_daemon` 并在新 daemon 就绪事件后重新绑定；本次新增控制块 rebind，确保重启后暂停/诊断状态跟随新 daemon 的配置。
- `TaskbarCreated`（Explorer 重启）：除恢复托盘图标外，清空 UIA 缓存并执行 `rearm_dynamic_interaction("taskbar_created")`（重新注入 Explorer/前台应用并预热）。
- `handle_event` 顶部保留二次保护：若旧版 Hook 在暂停期间仍发来事件，daemon 立即 `rollback_event` 并记录 `SKIP ... reason=animation_paused`，绝不播放 Ghost。
- 任意暂停/重启/配置失败路径都只影响动画，原始 `ShowWindow` / `SetWindowPlacement` / `DefWindowProc` 始终会被调用，窗口交互不会消失。

### 1.5 文档
- `README.md` 更新托盘菜单与配置/诊断路径说明。

## 2. 修改文件
- `crates/protocol/src/lib.rs`
- `crates/daemon/src/daemon.rs`
- `crates/hook/src/lib.rs`
- `scripts/fallback_controls_test.py`（新增回归测试）
- `README.md`

未新增任何 crate 依赖，未引入新线程；daemon 仅新增 1 个常驻映射句柄（控制块），Hook 无新增常驻句柄（映射句柄在映射后关闭，仅保留 view）。

## 3. 验证结果

### 3.1 构建与静态检查
- `cargo fmt --all -- --check`：通过
- `cargo clippy --workspace --all-targets -- -D warnings`：通过（exit 0）
- `cargo test --workspace`：通过（exit 0）
- `cargo build --release --workspace`：通过（exit 0）

Release 二进制 SHA256（新）：
- `lumendockd.exe`：`9348D88E2BA2ED83…`（606,720 bytes）
- `lumen_hook.dll`：`B1AD6E289E26115C…`（272,896 bytes）
- 其他二进制：`lumen-launch.exe` / `lumen-uia-helper.exe` / `lumen-test-app.exe` 未变更（`lumen-uia-helper.exe` 仅因 workspace 重建时间更新，逻辑未改）。

### 3.2 新增回归：`scripts/fallback_controls_test.py`
输出：`target/fallback_controls_evidence/fallback_controls.json`
结果：**4/4 PASS**（`overall_ok=true`）
- `pause_resume_toggle`：暂停后 config 持久化 `animation_enabled=0`；最小化/恢复均为 `decision=native reason=animation_paused`，`ghost=0`，无新增 ANIM；恢复后重新动画。
- `restart_dynamic_interaction`：暂停状态下点击重启 → `RESTART_ANIMATION ok=1`、`REARM reason=restart`、config 恢复 `animation_enabled=1`，动画恢复；动画渲染中途重启 → Ghost 在 1.5s 内清理为 0，窗口状态合法，后续动画正常。
- `diagnostics_toggle`：默认无 trace 文件；开启后立即创建 `trace-<suffix>.log`，包含 `DEVENT`、`RTRACE`、`RFRAME`、`DTAIL`、`HOOKTRACE`；关闭后日志行数不再增长，动画仍正常。
- `pause_persists_across_daemon_restart`：暂停后重启 daemon，新 daemon 加载 config 并保持暂停（Hook 重新绑定控制块后 `reason=animation_paused`）；恢复后动画正常。

### 3.3 原有回归
- `scripts/remediation_regression_test.py`：**12/12 PASS**（`target/fallback_controls_evidence/remediation_regression/remediation_regression.json`）。
- `scripts/anim_cross_process_test.py`（完整 18 场景）：首轮 **16/18**；两项失败均为已知宿主噪声：
  - `dwm_cloak_fail`：warmup minimize 命中 `capture_over_budget`（宿主 GDI/DWM 抖动），非本次改动；
  - `gate_timeout_fallback`：`total_hold_ms=51.61`（OS API 抖动超 50ms）。
  - 隔离重跑 `--only dwm_cloak_fail,gate_timeout_fallback`：**2/2 PASS**（`target/fallback_controls_evidence/cross_process_retry/`）。首轮完整输出保留在 `cross_process/`。
- 失败的中间尝试保留：`target/fallback_controls_evidence_attempt1/`（控制块映射句柄被提前关闭导致 Hook 无法看到暂停/诊断标志）、`target/fallback_controls_evidence_attempt2/`（daemon 重启后 Hook 未重绑控制块）。

### 3.4 资源快速测量（非正式 10 分钟测试）
`scripts/resource_test.py --idle-s 3 --post-s 2 --cycles 2` → `target/fallback_controls_evidence/resource_quick/`：
- idle handles 141（新增控制块映射句柄 +1）
- active peak handles 155
- post handles 148
- 空闲 CPU 0%、Private Bytes ~1.57 MB
- **P1-4 句柄预算 ≤120 仍为 FAIL**（既有结论，非本轮引入；本轮仅 +1 常驻句柄）。正式 10 分钟测试未重跑。

## 4. 未验证 / 下一步
- 真实 VM 托盘右键点击（本次通过 `WM_COMMAND` 走同一 `handle_tray_command` 路径验证；真实鼠标点击未自动化）。
- P1 其余轻量项：动画时长/方向开关、应用排除列表、开机自启开关、提示/关于。
- P2：全屏/节电/RDP/开始菜单/搜索/任务视图等动态场景自动暂停；最大化/还原动画与任务栏点击最小化动画。
- P3（任务栏透明/亚克力）按用户要求不做。
