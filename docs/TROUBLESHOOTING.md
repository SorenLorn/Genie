# Troubleshooting

## Minimizing has no animation

Check the trigger first: **clicking the taskbar icon**, `Win+D` / `Win+M`, and external-process calls are cross-process operations and intentionally stay native. Use the window's **title-bar minimize button** (or `Win+Down` / `SC_MINIMIZE` in the app) to test animation. Maximize and un-maximize are not animated by design and always run natively.

If the title-bar button still plays no animation, enable the diagnostic log (tray → **Diagnostic log**) and inspect `%LOCALAPPDATA%\Lumen Dock\trace.log` for `HOOKTRACE`, `DEVENT`, and `DTAIL` lines.

| Trace symptom | Likely meaning | Action |
| :--- | :--- | :--- |
| No `HOOKTRACE` at all for the app | The Hook is not loaded in that process | Bring the app to the foreground, or tray → **Restart animations**; elevated/32-bit apps are not supported |
| `decision=native reason=capture_over_budget` or `capture_budget_before_printwindow` | `PrintWindow` exceeded the current 45 ms / 10 ms budget (real windows commonly take 12–40 ms; VM software rendering or very heavy UI can still exceed it) | Expected safe fallback; retry or check on a VM with normal graphics |
| `reason=gate_timeout` | First frame was not DWM-confirmed within the current 70 ms gate deadline | Expected safe fallback under heavy load; retry |
| `reason=animation_paused` | The global pause switch is off | Tray → **Enable animations** |
| `reason=minimize_disabled` / `restore_disabled` | Per-direction switch is off | Tray → **Animation settings** |
| `reason=app_excluded` | The application is in the exclude list | Tray → **Animation settings** → exclude current app / clear list |
| `reason=scene_auto_paused` or daemon log `scene_pause_fullscreen` / `scene_pause_maximized` | Dynamic scene auto-pause is active | Tray → **Dynamic scenes** to disable the rule |
| `reason=daemon_unavailable` | Daemon is not running or not bound yet | Start Lumen Dock; wait ~1 s |
| `decision=native reason=cross_process_minimize_native` | The minimize came from Explorer / another process | By design (native fallback) |
| `decision=failed reason=first_frame_failed` with daemon log `target_for failed: target_unresolved` | The daemon had not resolved the taskbar button yet (cold UIA cache) and ended the animation before the Hook gate confirmed a first frame | Wait ~150–300 ms after first focusing the app (auto-inject pre-warms the target), or retry; subsequent minimizations use the cached target |\n| `SKIP ... reason=target_unresolved` | Taskbar button could not be resolved yet (cold UIA cache) | Wait 150–300 ms after focusing the app; daemon normally pre-warms it |

## Animation disappeared after updating or restarting Explorer

An old `lumen_hook.dll` can remain loaded in running processes. Exit Lumen Dock from the tray, start the new version, and restart the affected app (or Explorer). Tray → **Restart animations** re-injects Explorer and the current foreground app.

## Animation stutters or drops frames

- Check that the app is not using an old `lumen_hook.dll` (restart Explorer/apps after updating).
- On large maximized windows the daemon splits rasterization into horizontal bands (up to 4 threads) above 1.5 M pixels and runs the render worker at time-critical priority during the 350 ms animation.
- Host CPU contention, remote desktop, battery saver or 4K/high-DPI canvases can still cause occasional missed refresh targets. Try a shorter duration (200/300 ms) or disable the `scene_maximized` pause rule if enabled.
- If the animation looks stuck or delayed, inspect `trace.log` for `ANIM ... dropped=` / `steady_frame_p95` and attach it to an issue.

## Window is minimized/restored too slowly or freezes

Hook-added work is bounded, but Windows `ShowWindow` / `PrintWindow` internal time cannot be preempted (host OS spikes up to ~249 ms were observed in auxiliary tests). If the whole app hangs, try tray → **Enable animations** to confirm whether the Hook or the app is responsible, and attach `trace.log` to an issue.

## Diagnostic log location

- Default: `%LOCALAPPDATA%\Lumen Dock\trace.log` (created immediately when the switch is turned on).
- Override with `LUMEN_TRACE_FILE` / `LUMEN_DIAG_FILE` before starting the daemon.
- Turning the switch off stops writing; the file is kept.

## Clean reinstall

1. Tray → **Exit Lumen Dock**.
2. Uninstall via Windows Settings (or Start Menu uninstall shortcut).
3. Delete `%LOCALAPPDATA%\Lumen Dock` if you want to reset settings and logs.
4. Reinstall the latest release and restart any app you want animated.

## Reporting a bug

Include Windows version/build, display setup (resolution, refresh rate, DPI scaling), app name and architecture, trigger type (title-bar vs taskbar), the relevant `HOOKTRACE` / `DEVENT` lines, and whether the same behavior reproduces with `lumen-test-app.exe`.
