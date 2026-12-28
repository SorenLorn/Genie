# Installation and Usage

> **Note (2026-12-28):** the published `v0.1.1` release assets predate the fixes committed on `main` after v0.1.1 (maximize animation removed, minimize budgets raised to 10 / 45 / 70 ms, parallel/span rasterizer and frame pacing). Rebuild and reinstall from `main` (or wait for a newer release) to test them; they are not part of the published v0.1.1 binaries.

## Download

Release artifacts are published on GitHub:

- [v0.1.1](https://github.com/SorenLorn/Genie/releases/tag/v0.1.1)
  - `LumenDock-Setup-0.1.1-x64.exe` — Inno Setup installer (recommended)
  - `LumenDock-Setup-0.1.1-x64.exe.sha256`
  - `LumenDock-v0.1.1-windows-x64.zip` — portable binaries (`lumendockd.exe`, `lumen-launch.exe`, `lumen-uia-helper.exe`, `lumen_hook.dll`, `lumen-test-app.exe`) plus `README.md` and `LICENSE`
  - `LumenDock-v0.1.1-windows-x64.zip.sha256`

Verify a download with:

```powershell
Get-FileHash .\LumenDock-Setup-0.1.1-x64.exe -Algorithm SHA256
Get-Content .\LumenDock-Setup-0.1.1-x64.exe.sha256
```

## Installer

1. Exit any running Lumen Dock instance from the tray menu (**Exit Lumen Dock**). An older `lumen_hook.dll` may remain loaded in Explorer until Explorer restarts.
2. Run `LumenDock-Setup-0.1.1-x64.exe`. The wizard selects Simplified Chinese or English from the Windows UI language.
3. Choose optional tasks:
   - Desktop shortcut
   - Start Lumen Dock when Windows starts (writes the user `Run` registry value `Lumen Dock` → `"{app}\lumen-launch.exe"`)
4. Finish the wizard. If **Launch Lumen Dock** is selected, `lumen-launch.exe` starts `lumendockd.exe daemon --inject-explorer --auto-inject` in the background with no console window.

The installer defaults to a per-user install under `%LOCALAPPDATA%\Programs\Lumen Dock` and does not require administrator rights.

## Portable zip

Extract the zip to any folder and run `lumen-launch.exe` (or `lumendockd.exe daemon --inject-explorer --auto-inject` in a terminal for logs). Autostart must be created manually for the portable build.

## First Run and Animation Triggers

- Animations play for **process-local** window operations invoked inside a hooked application process:
  - Click the **title-bar minimize button** → Genie minimize animation.
  - Click the taskbar button / restore button → Genie restore animation.
- **Maximize / un-maximize is native:** `SW_MAXIMIZE` / `SC_MAXIMIZE` and maximized `SW_RESTORE` / `SC_RESTORE` do not animate (an earlier v0.1.1 working build added this; it was removed on 2026-12-28).
- The first time an app is brought to the foreground, the Hook is injected and its taskbar target is pre-warmed (typically 150–300 ms).
- **Cross-process operations stay native by design:** clicking the taskbar icon to minimize, `Win+D` / `Win+M`, and external `ShowWindow`/`ShowWindowAsync` calls from other processes. This avoids blocking Explorer and matches the current safety contract.
- Elevated/protected applications and 32-bit processes are outside the verified support matrix.

## Tray Menu

Right-click the Genie tray icon:

| Item | Behavior |
| :--- | :--- |
| Enable animations | Global pause/resume. When paused, Hooked processes immediately use native window operations (no capture or gate wait). |
| Restart animations | Cancels in-flight animation, clears snapshot/UIA caches, re-injects Explorer and the foreground app, re-enables animations. |
| Animation settings ▸ | Minimize / restore animation toggles; duration 200/300/350/500/700 ms; exclude current app; clear excluded apps. |
| Dynamic scenes ▸ | Pause for fullscreen apps, battery saver, remote desktop, Start/Search/Task View, maximized windows (off by default). |
| Diagnostic log | Toggles `%LOCALAPPDATA%\Lumen Dock\trace.log` from daemon and Hook. |
| Start with Windows | Toggles the current-user `Run` value pointing to `lumen-launch.exe`. |
| Tips & tricks | Usage hints, including which triggers animate. |
| About / Status | Version, current state, duration, switches, exclusions, scenes, config path. |
| Exit Lumen Dock | Removes the tray icon and shuts down the daemon. |

The menu follows the Windows UI language (Simplified Chinese or English).

## Configuration

Settings are stored in `%LOCALAPPDATA%\Lumen Dock\config.ini`:

```ini
animation_enabled=1
diagnostics=0
duration_ms=350
minimize_enabled=1
restore_enabled=1
exclude=
scene_fullscreen=1
scene_battery=1
scene_remote=1
scene_shell_ui=1
scene_maximized=0
```

- `duration_ms`: 100–2000 ms (tray presets 200/300/350/500/700).
- `exclude`: semicolon-separated lowercase executable names (for example `game.exe;obs64.exe`), up to 32 entries.
- Changes made in the tray menu are written immediately and take effect without restarting the daemon.
- Environment overrides for testing: `LUMEN_CONFIG_FILE`, `LUMEN_TRACE_FILE`, `LUMEN_DIAG_FILE`, `LUMEN_TEST_DAEMON_SUFFIX`.

## Exit and Uninstall

- **Exit:** tray menu → **Exit Lumen Dock**. The daemon removes the tray icon and exits. Injected applications keep the DLL loaded until they exit or Explorer restarts.
- **Uninstall:** Windows Settings → Apps → Lumen Dock, or the Start Menu uninstall shortcut. Delete `%LOCALAPPDATA%\Lumen Dock` manually to remove `config.ini` and logs.

## Known Limitations

- Taskbar-click minimize and `Win+D` / `Win+M` are intentionally native; maximize / un-maximize are native in all cases.
- Updating requires exiting the old daemon and restarting apps / Explorer to load the new `lumen_hook.dll`.
- Real Explorer taskbar interaction, multi-monitor, high-DPI, 60/120/144 Hz and long-running soak tests are still **NOT VERIFIED** on a clean VM (see [PERFORMANCE.md](PERFORMANCE.md) and [README.md](../README.md#limitations--project-status)).
