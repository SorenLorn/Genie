# Security and Trust Model

Lumen Dock is a local Windows desktop tool that injects a DLL into user processes and runs a background daemon. This page summarizes what it touches, what it never does, and how to report issues.

## Scope of Operation

- **Local-only.** No network calls, telemetry, update checks or remote configuration. The daemon and Hook do not open sockets.
- **No UI automation actions.** `lumen-uia-helper.exe` only reads taskbar button properties (name, AppId, bounds) through UI Automation; it never calls `InvokePattern`, clicks, types or sends input. The daemon binary itself does not link or load UIA/COM runtimes.
- **No elevation by default.** The installer defaults to per-user installation (`PrivilegesRequired=lowest`). Autostart uses `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
- **Runtime data:** `%LOCALAPPDATA%\Lumen Dock\config.ini` (user settings) and optional `trace.log` (diagnostic traces). Window pixels are held in per-animation named shared-memory sections and released when the animation ends or is cancelled.

## Injection and Process Boundaries

- `lumen_hook.dll` is injected into target app processes (by `--inject-pid`, `--inject-explorer`, or foreground `EVENT_SYSTEM_FOREGROUND` auto-inject) using `CreateRemoteThread` + `LoadLibraryW`.
- Only user-session, same-privilege processes are supported. Elevated or protected windows are expected to be blocked by Windows UIPI; they are **NOT VERIFIED** and the daemon cools down retries for failed targets.
- The Hook runs bounded operations on the window's UI thread and delegates rendering, scheduling and UIA lookups to `lumendockd.exe` / `lumen-uia-helper.exe`.
- No shell commands, scripts or downloaded payloads are executed. `lumen-launch.exe` only spawns `lumendockd.exe` from its own directory.

## IPC and Validation

- **Snapshot shared memory** carries magic (`LDMS`) and `PROTOCOL_VERSION`; mismatched headers are rejected and all Hook wait events are signaled so no window is left blocked or cloaked.
- **Sizes are bounded:** `MAX_SNAPSHOT_PIXELS` is 64M pixels; stride and dimensions are validated before mapping pixel data.
- **Control block** (`Local\LumenDockControl`, version 2) is validated by magic/version; the exclude list uses a seqlock and is read bounded to 512 UTF-16 units.
- **Identity checks:** taskbar lookups and animation cancellation bind target identity to HWND, owner PID, process creation time and per-window generation. Cross-process requests are scoped by HWND + PID + generation.
- **UIA helper isolation:** each helper runs in a dedicated `KILL_ON_JOB_CLOSE` Job Object with `ActiveProcessLimit=1`, a hard timeout (2 s), spawn rate limits, negative cooldown and a circuit breaker. Requests and responses are fixed-size with magic/version/length validation.

## Safety Guarantees Relevant to Security

- **Fail-safe window state:** cloak/uncloak always verifies `DWMWA_CLOAKED` by readback; cloak failure cancels the animation. On timeout or daemon exit, cleanup makes a final bounded uncloak attempt so a window is not left hidden.
- **Bounded waits:** all event waits monitor the daemon process handle and release when the daemon exits; no unbounded blocking of application threads.
- **No silent fallback to unsafe states:** over-budget or failed captures cancel the Ghost and invoke the original API natively.

## Known Limitations and Planned Boundaries

- A user-level process with injected DLLs can be inspected by antivirus/EDR; code signing of release binaries is **not yet implemented** (verify SHA256 against the GitHub Release assets).
- Hook injection into elevated processes or anti-cheat-protected games is not supported and not recommended.
- The control section and named events are created in the local session namespace (`Local\`); other processes in the same user session with sufficient privileges could send the registered messages or open the control section. Mitigation is limited to protocol validation and identity checks, consistent with typical local desktop utilities.

## Reporting a Vulnerability

Please report security issues privately to the repository owner via GitHub Security Advisories or a direct message rather than a public issue. Include:

- Affected version / commit and Windows build.
- Steps to reproduce and impact.
- Whether elevated processes, cross-session usage or malformed IPC data are involved.

No bug bounty program exists; good-faith reports will be acknowledged and credited unless you prefer otherwise.
