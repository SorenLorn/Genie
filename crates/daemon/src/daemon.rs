//! P1 prototype daemon: hidden message window, shared-memory snapshot intake,
//! worker queue, simple target selection, software genie rendering.
#![allow(non_snake_case)]

use crate::capture;
use crate::render::{self, FrameSource, RenderOptions};
use crate::win;
use lumen_protocol::{
    cancel_ack_event_name, cancel_event_name, capture_ready_event_name, control_section_name,
    daemon_ready_event_name, done_event_name, first_frame_event_name, mapped_event_name,
    snapshot_section_name, uncloak_event_name, uncloak_failed_event_name, uncloaked_event_name,
    ControlBlock, HookEvent, RectI32, SnapshotHeader, ACTIVE_ANIM_PROP, ANIM_BUSY_EVENT_NAME,
    CANCEL_GHOST_MSG_NAME, CANCEL_MSG_NAME, CONTROL_EXCLUDE_U16, CONTROL_FLAG_AUTO_PAUSED,
    CONTROL_FLAG_DIAGNOSTICS, CONTROL_FLAG_EXCLUDE_ACTIVE, CONTROL_FLAG_MAXIMIZE_DISABLED,
    CONTROL_FLAG_MINIMIZE_DISABLED, CONTROL_FLAG_PAUSED, CONTROL_FLAG_RESTORE_DISABLED,
    CONTROL_MAGIC, CONTROL_VERSION, EVENT_KIND_MAXIMIZE_BEGIN, EVENT_KIND_RESTORE_BEGIN,
    EVENT_KIND_UNMAXIMIZE_BEGIN, EVENT_MAGIC, FLAG_WE_CLOAKED, MAX_SNAPSHOT_PIXELS,
    PROTOCOL_VERSION, SNAPSHOT_HEADER_SIZE, SNAPSHOT_MAGIC, WORKER_BUSY_EVENT_NAME,
};
use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::Write;
use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
use std::sync::{mpsc, Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, HANDLE, HWND, INVALID_HANDLE_VALUE, LPARAM, LRESULT, POINT, WPARAM,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_ALL_ACCESS,
    FILE_MAP_READ, MEMORY_MAPPED_VIEW_ADDRESS, PAGE_READWRITE,
};
use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
use windows_sys::Win32::System::Registry::{
    RegCloseKey, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, HKEY,
    HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, OpenEventW, ResetEvent, SetEvent, WaitForMultipleObjects, EVENT_MODIFY_STATE,
};
use windows_sys::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows_sys::Win32::UI::Shell::{
    Shell_NotifyIconW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
    NOTIFYICONDATAW,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreatePopupMenu, CreateWindowExW, DefWindowProcW, DestroyMenu, DispatchMessageW,
    FindWindowW, GetCursorPos, GetMessageW, GetPropW, IsZoomed, LoadIconW, MessageBoxW,
    PostMessageW, PostQuitMessage, RegisterClassW, RegisterWindowMessageW, SetForegroundWindow,
    TrackPopupMenu, TranslateMessage, EVENT_SYSTEM_FOREGROUND, MB_ICONINFORMATION, MB_OK,
    MB_SETFOREGROUND, MF_CHECKED, MF_POPUP, MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG,
    SM_REMOTESESSION, TPM_RETURNCMD, TPM_RIGHTBUTTON, WINEVENT_OUTOFCONTEXT,
    WINEVENT_SKIPOWNPROCESS, WM_CLOSE, WM_COMMAND, WM_CONTEXTMENU, WM_DESTROY, WM_NULL,
    WM_POWERBROADCAST, WM_RBUTTONUP, WNDCLASSW, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_POPUP,
};

const DAEMON_CLASS: &str = "LumenDockDaemonWnd";
const DAEMON_TITLE: &str = "LumenDockDaemon";

/// Test-only window name suffix (`LUMEN_TEST_DAEMON_SUFFIX`) used by automated tests to avoid
/// binding stale Hook instances left in host foreground apps. Default is empty (production
/// uses the exact original class/title names).
fn daemon_window_names() -> (String, String) {
    let suffix: String = std::env::var("LUMEN_TEST_DAEMON_SUFFIX")
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .take(32)
        .collect();
    (
        format!("{DAEMON_CLASS}{suffix}"),
        format!("{DAEMON_TITLE}{suffix}"),
    )
}

fn daemon_suffix() -> String {
    let (class_name, _) = daemon_window_names();
    class_name
        .strip_prefix(DAEMON_CLASS)
        .unwrap_or("")
        .to_string()
}

fn config_file_path() -> std::path::PathBuf {
    if let Ok(p) = std::env::var("LUMEN_CONFIG_FILE") {
        if !p.is_empty() {
            return std::path::PathBuf::from(p);
        }
    }
    let base = std::env::var("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let suffix = daemon_suffix();
    let name = if suffix.is_empty() {
        "config.ini".to_string()
    } else {
        format!("config-{suffix}.ini")
    };
    base.join("Lumen Dock").join(name)
}

fn diag_trace_path() -> String {
    let base = std::env::var("LOCALAPPDATA")
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|_| std::env::temp_dir());
    let suffix = daemon_suffix();
    let name = if suffix.is_empty() {
        "trace.log".to_string()
    } else {
        format!("trace-{suffix}.log")
    };
    base.join("Lumen Dock")
        .join(name)
        .to_string_lossy()
        .to_string()
}

const DURATION_OPTIONS: [u32; 5] = [200, 300, 350, 500, 700];
const DURATION_DEFAULT_MS: u32 = 350;

#[derive(Clone, Debug)]
struct Settings {
    animation_enabled: bool,
    diagnostics: bool,
    duration_ms: u32,
    minimize_enabled: bool,
    restore_enabled: bool,
    maximize_enabled: bool,
    exclude: Vec<String>,
    scene_fullscreen: bool,
    scene_battery: bool,
    scene_remote: bool,
    scene_shell_ui: bool,
    scene_maximized: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            animation_enabled: true,
            diagnostics: false,
            duration_ms: DURATION_DEFAULT_MS,
            minimize_enabled: true,
            restore_enabled: true,
            maximize_enabled: true,
            exclude: Vec::new(),
            scene_fullscreen: true,
            scene_battery: true,
            scene_remote: true,
            scene_shell_ui: true,
            scene_maximized: false,
        }
    }
}

fn normalize_exclude(raw: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut total = 0usize;
    for part in raw.split(';') {
        let name = part.trim().trim_matches('"').to_ascii_lowercase();
        if name.is_empty() || out.iter().any(|x| x == &name) {
            continue;
        }
        if out.len() >= 32 || total + name.len() + 1 >= CONTROL_EXCLUDE_U16 {
            break;
        }
        total += name.len() + 1;
        out.push(name);
    }
    out
}

fn exclude_list() -> &'static Mutex<Vec<String>> {
    EXCLUDE_LIST.get_or_init(|| Mutex::new(Vec::new()))
}

fn load_settings(default_duration_ms: u32) -> Settings {
    let mut s = Settings {
        duration_ms: default_duration_ms.clamp(100, 2000),
        ..Default::default()
    };
    if let Ok(text) = std::fs::read_to_string(config_file_path()) {
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with(';') {
                continue;
            }
            let Some((k, v)) = line.split_once('=') else {
                continue;
            };
            let v = v.trim();
            let truthy = v == "1" || v.eq_ignore_ascii_case("true");
            match k.trim() {
                "animation_enabled" => s.animation_enabled = truthy,
                "diagnostics" => s.diagnostics = truthy,
                "duration_ms" => {
                    if let Ok(ms) = v.parse::<u32>() {
                        s.duration_ms = ms.clamp(100, 2000);
                    }
                }
                "minimize_enabled" => s.minimize_enabled = truthy,
                "restore_enabled" => s.restore_enabled = truthy,
                "maximize_enabled" => s.maximize_enabled = truthy,
                "exclude" => s.exclude = normalize_exclude(v),
                "scene_fullscreen" => s.scene_fullscreen = truthy,
                "scene_battery" => s.scene_battery = truthy,
                "scene_remote" => s.scene_remote = truthy,
                "scene_shell_ui" => s.scene_shell_ui = truthy,
                "scene_maximized" => s.scene_maximized = truthy,
                _ => {}
            }
        }
    }
    s
}

fn apply_settings(s: &Settings) {
    ANIMATION_ENABLED.store(s.animation_enabled, Ordering::SeqCst);
    DIAGNOSTICS_ENABLED.store(s.diagnostics, Ordering::SeqCst);
    DURATION_MS.store(s.duration_ms, Ordering::SeqCst);
    MINIMIZE_ENABLED.store(s.minimize_enabled, Ordering::SeqCst);
    RESTORE_ENABLED.store(s.restore_enabled, Ordering::SeqCst);
    MAXIMIZE_ENABLED.store(s.maximize_enabled, Ordering::SeqCst);
    if let Ok(mut list) = exclude_list().lock() {
        *list = s.exclude.clone();
    }
    SCENE_FULLSCREEN.store(s.scene_fullscreen, Ordering::SeqCst);
    SCENE_BATTERY.store(s.scene_battery, Ordering::SeqCst);
    SCENE_REMOTE.store(s.scene_remote, Ordering::SeqCst);
    SCENE_SHELL_UI.store(s.scene_shell_ui, Ordering::SeqCst);
    SCENE_MAXIMIZED.store(s.scene_maximized, Ordering::SeqCst);
}

fn save_settings() {
    let path = config_file_path();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    let b = |v: bool| if v { 1 } else { 0 };
    let exclude = exclude_list()
        .lock()
        .map(|v| v.join(";"))
        .unwrap_or_default();
    let text = format!(
        "animation_enabled={}\ndiagnostics={}\nduration_ms={}\nminimize_enabled={}\nrestore_enabled={}\nmaximize_enabled={}\nexclude={}\nscene_fullscreen={}\nscene_battery={}\nscene_remote={}\nscene_shell_ui={}\nscene_maximized={}\n",
        b(ANIMATION_ENABLED.load(Ordering::SeqCst)),
        b(DIAGNOSTICS_ENABLED.load(Ordering::SeqCst)),
        DURATION_MS.load(Ordering::SeqCst),
        b(MINIMIZE_ENABLED.load(Ordering::SeqCst)),
        b(RESTORE_ENABLED.load(Ordering::SeqCst)),
        b(MAXIMIZE_ENABLED.load(Ordering::SeqCst)),
        exclude,
        b(SCENE_FULLSCREEN.load(Ordering::SeqCst)),
        b(SCENE_BATTERY.load(Ordering::SeqCst)),
        b(SCENE_REMOTE.load(Ordering::SeqCst)),
        b(SCENE_SHELL_UI.load(Ordering::SeqCst)),
        b(SCENE_MAXIMIZED.load(Ordering::SeqCst)),
    );
    let _ = std::fs::write(path, text);
}

fn control_flags() -> u32 {
    let mut flags = 0;
    if !ANIMATION_ENABLED.load(Ordering::Relaxed) {
        flags |= CONTROL_FLAG_PAUSED;
    }
    if DIAGNOSTICS_ENABLED.load(Ordering::Relaxed) {
        flags |= CONTROL_FLAG_DIAGNOSTICS;
    }
    if !MINIMIZE_ENABLED.load(Ordering::Relaxed) {
        flags |= CONTROL_FLAG_MINIMIZE_DISABLED;
    }
    if !RESTORE_ENABLED.load(Ordering::Relaxed) {
        flags |= CONTROL_FLAG_RESTORE_DISABLED;
    }
    if !MAXIMIZE_ENABLED.load(Ordering::Relaxed) {
        flags |= CONTROL_FLAG_MAXIMIZE_DISABLED;
    }
    if AUTO_PAUSED.load(Ordering::Relaxed) {
        flags |= CONTROL_FLAG_AUTO_PAUSED;
    }
    if exclude_list()
        .lock()
        .map(|v| !v.is_empty())
        .unwrap_or(false)
    {
        flags |= CONTROL_FLAG_EXCLUDE_ACTIVE;
    }
    flags
}

fn write_exclude_to_control(ptr: *mut ControlBlock) {
    let joined = exclude_list()
        .lock()
        .map(|v| v.join(";"))
        .unwrap_or_default();
    let mut buf = [0u16; CONTROL_EXCLUDE_U16];
    for (n, ch) in joined.encode_utf16().enumerate() {
        if n + 1 >= CONTROL_EXCLUDE_U16 {
            break;
        }
        buf[n] = ch;
    }
    // Seqlock: odd while writing, even when stable.
    unsafe {
        let start = EXCLUDE_SEQ.fetch_add(1, Ordering::SeqCst);
        let odd = start | 1;
        if odd != start {
            EXCLUDE_SEQ.store(odd, Ordering::SeqCst);
        }
        std::ptr::write_volatile(&mut (*ptr).exclude_seq, odd);
        for (i, ch) in buf.iter().enumerate() {
            std::ptr::write_volatile(&mut (*ptr).exclude_utf16[i], *ch);
        }
        std::ptr::write_volatile(&mut (*ptr).exclude_seq, odd + 1);
        EXCLUDE_SEQ.store(odd + 1, Ordering::SeqCst);
    }
}

fn write_control_block(ptr: *mut ControlBlock) {
    // Safety: `ptr` is the mapped control section view owned by this daemon process.
    unsafe {
        std::ptr::write_volatile(&mut (*ptr).magic, CONTROL_MAGIC);
        std::ptr::write_volatile(&mut (*ptr).version, CONTROL_VERSION);
        std::ptr::write_volatile(&mut (*ptr).reserved, 0);
    }
    write_exclude_to_control(ptr);
    update_control_flags_ptr(ptr);
}

fn update_control_flags_ptr(ptr: *mut ControlBlock) {
    unsafe {
        std::ptr::write_volatile(&mut (*ptr).duration_ms, DURATION_MS.load(Ordering::Relaxed));
        std::ptr::write_volatile(&mut (*ptr).flags, control_flags());
    }
}

fn update_control_flags() {
    let ptr = CONTROL_VIEW.load(Ordering::SeqCst) as *mut ControlBlock;
    if !ptr.is_null() {
        update_control_flags_ptr(ptr);
    }
}

fn update_control_exclude() {
    let ptr = CONTROL_VIEW.load(Ordering::SeqCst) as *mut ControlBlock;
    if !ptr.is_null() {
        write_exclude_to_control(ptr);
        update_control_flags_ptr(ptr);
    }
}

fn env_flag(name: &str) -> bool {
    std::env::var(name)
        .ok()
        .is_some_and(|v| v == "1" || v.eq_ignore_ascii_case("true"))
}

fn remote_session_active() -> bool {
    if env_flag("LUMEN_TEST_SCENE_REMOTE") {
        return true;
    }
    unsafe { windows_sys::Win32::UI::WindowsAndMessaging::GetSystemMetrics(SM_REMOTESESSION) != 0 }
}

fn battery_saver_active() -> bool {
    if env_flag("LUMEN_TEST_SCENE_BATTERY") {
        return true;
    }
    let mut st: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    let ok = unsafe { GetSystemPowerStatus(&mut st) };
    ok != 0 && (st.SystemStatusFlag & 1) != 0
}

fn shell_ui_open() -> bool {
    if env_flag("LUMEN_TEST_SCENE_SHELL_UI") {
        return true;
    }
    let fg = win::get_foreground_window();
    if fg.is_null() {
        return false;
    }
    let cls = win::get_window_class(fg);
    if cls == "MultitaskingViewFrame" {
        return true;
    }
    if cls != "Windows.UI.Core.CoreWindow" && cls != "Xaml_WindowedPopupClass" {
        return false;
    }
    let pid = win::get_window_pid(fg);
    if pid == 0 {
        return false;
    }
    let Some(path) = win::process_image_path(pid) else {
        return false;
    };
    let name = std::path::Path::new(&path)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(
        name.as_str(),
        "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "searchapp.exe"
            | "shellexperiencehost.exe"
    )
}

fn is_fullscreen_window(hwnd: HWND) -> bool {
    if hwnd.is_null()
        || !win::is_window(hwnd)
        || !win::is_window_visible(hwnd)
        || win::is_window_iconic(hwnd)
    {
        return false;
    }
    let Some(rect) = win::get_extended_frame_rect(hwnd) else {
        return false;
    };
    let mon = win::primary_monitor_rect(hwnd);
    // DWM extended frame bounds inset invisible resize borders (typically 7-8 px per edge),
    // so use a small tolerance when deciding whether the window covers its monitor.
    const TOL: i32 = 16;
    rect.left <= mon.left + TOL
        && rect.top <= mon.top + TOL
        && rect.right >= mon.right - TOL
        && rect.bottom >= mon.bottom - TOL
}

fn compute_global_auto_pause() -> bool {
    (SCENE_REMOTE.load(Ordering::Relaxed) && remote_session_active())
        || (SCENE_BATTERY.load(Ordering::Relaxed) && battery_saver_active())
        || (SCENE_SHELL_UI.load(Ordering::Relaxed) && shell_ui_open())
}

fn refresh_auto_pause() {
    let auto = compute_global_auto_pause();
    let prev = AUTO_PAUSED.swap(auto, Ordering::SeqCst);
    if prev != auto {
        update_control_flags();
        println!("SCENE_AUTO_PAUSE active={}", if auto { 1 } else { 0 });
        diag_line(&format!(
            "SCENE_AUTO_PAUSE active={}",
            if auto { 1 } else { 0 }
        ));
    }
}

fn scene_pause_reason_for_target(hwnd: HWND) -> Option<&'static str> {
    if SCENE_REMOTE.load(Ordering::Relaxed) && remote_session_active() {
        return Some("scene_pause_remote");
    }
    if SCENE_BATTERY.load(Ordering::Relaxed) && battery_saver_active() {
        return Some("scene_pause_battery");
    }
    if SCENE_SHELL_UI.load(Ordering::Relaxed) && shell_ui_open() {
        return Some("scene_pause_shell_ui");
    }
    if SCENE_FULLSCREEN.load(Ordering::Relaxed) && is_fullscreen_window(hwnd) {
        return Some("scene_pause_fullscreen");
    }
    if SCENE_MAXIMIZED.load(Ordering::Relaxed) && unsafe { IsZoomed(hwnd) } != 0 {
        return Some("scene_pause_maximized");
    }
    None
}

fn current_foreground_exe() -> Option<String> {
    let fg = win::get_foreground_window();
    if let Some(name) = exe_name_for_hwnd(fg) {
        if let Ok(mut g) = last_app_exe().lock() {
            *g = Some(name.clone());
        }
        return Some(name);
    }
    last_app_exe().lock().ok().and_then(|g| g.clone())
}

fn is_shell_process_name(name: &str) -> bool {
    matches!(
        name,
        "explorer.exe"
            | "shellexperiencehost.exe"
            | "startmenuexperiencehost.exe"
            | "searchhost.exe"
            | "searchapp.exe"
    )
}

fn exe_name_for_hwnd(hwnd: HWND) -> Option<String> {
    if hwnd.is_null() {
        return None;
    }
    let pid = win::get_window_pid(hwnd);
    if pid == 0 || pid == std::process::id() {
        return None;
    }
    let path = win::process_image_path(pid)?;
    let name = std::path::Path::new(&path)
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())?;
    if is_shell_process_name(&name) {
        return None;
    }
    Some(name)
}

fn last_app_exe() -> &'static Mutex<Option<String>> {
    LAST_APP_EXE.get_or_init(|| Mutex::new(None))
}

fn remember_foreground_exe(hwnd: HWND) {
    if let Some(name) = exe_name_for_hwnd(hwnd) {
        if let Ok(mut g) = last_app_exe().lock() {
            *g = Some(name);
        }
    }
}

const RUN_KEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
const RUN_VALUE: &str = "Lumen Dock";

fn autostart_command() -> Option<String> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    let launch = dir.join("lumen-launch.exe");
    Some(format!("\"{}\"", launch.to_string_lossy()))
}

fn autostart_is_enabled() -> bool {
    let Some(expected) = autostart_command() else {
        return false;
    };
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let sub = wide(RUN_KEY);
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut key,
        ) != 0
        {
            return false;
        }
        let name_w = wide(RUN_VALUE);
        let mut ty = 0u32;
        let mut cb = 0u32;
        let r = RegQueryValueExW(
            key,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            std::ptr::null_mut(),
            &mut cb,
        );
        if r != 0 || cb == 0 {
            RegCloseKey(key);
            return false;
        }
        let mut buf = vec![0u16; (cb as usize).div_ceil(2) + 1];
        let mut cb2 = (buf.len() * 2) as u32;
        let r2 = RegQueryValueExW(
            key,
            name_w.as_ptr(),
            std::ptr::null_mut(),
            &mut ty,
            buf.as_mut_ptr() as *mut u8,
            &mut cb2,
        );
        RegCloseKey(key);
        if r2 != 0 {
            return false;
        }
        let s = String::from_utf16_lossy(&buf[..(cb2 as usize / 2).min(buf.len())]);
        let got = s.trim_end_matches('\0').trim().trim_matches('"');
        got.eq_ignore_ascii_case(expected.trim_matches('"'))
    }
}

fn autostart_set(enabled: bool) {
    let Some(cmd) = autostart_command() else {
        return;
    };
    unsafe {
        let mut key: HKEY = std::ptr::null_mut();
        let sub = wide(RUN_KEY);
        if RegOpenKeyExW(
            HKEY_CURRENT_USER,
            sub.as_ptr(),
            0,
            KEY_SET_VALUE | KEY_QUERY_VALUE,
            &mut key,
        ) != 0
        {
            return;
        }
        let name_w = wide(RUN_VALUE);
        if enabled {
            let data = wide(&cmd);
            let bytes = (data.len() * 2) as u32;
            let _ = RegSetValueExW(
                key,
                name_w.as_ptr(),
                0,
                REG_SZ,
                data.as_ptr() as *const u8,
                bytes,
            );
        } else {
            let _ = RegDeleteValueW(key, name_w.as_ptr());
        }
        RegCloseKey(key);
    }
}

fn format_status() -> String {
    let zh = system_ui_is_chinese();
    let enabled = ANIMATION_ENABLED.load(Ordering::SeqCst);
    let auto = AUTO_PAUSED.load(Ordering::SeqCst);
    let state = if !enabled {
        if zh {
            "已暂停（用户开关）"
        } else {
            "Paused (user switch)"
        }
    } else if auto {
        if zh {
            "自动暂停（动态场景）"
        } else {
            "Auto-paused (scene)"
        }
    } else if zh {
        "运行中"
    } else {
        "Active"
    };
    let ex = exclude_list()
        .lock()
        .map(|v| v.join(", "))
        .unwrap_or_default();
    let ex_disp = if ex.is_empty() {
        if zh { "无" } else { "none" }.to_string()
    } else {
        ex
    };
    let yes = |v: bool| if v { "ON" } else { "OFF" };
    let scenes = format!(
        "fullscreen={} battery={} remote={} shell_ui={} maximized={}",
        yes(SCENE_FULLSCREEN.load(Ordering::SeqCst)),
        yes(SCENE_BATTERY.load(Ordering::SeqCst)),
        yes(SCENE_REMOTE.load(Ordering::SeqCst)),
        yes(SCENE_SHELL_UI.load(Ordering::SeqCst)),
        yes(SCENE_MAXIMIZED.load(Ordering::SeqCst)),
    );
    if zh {
        format!(
            "状态：{state}\n动画时长：{} ms\n最小化动画：{}\n恢复动画：{}\n最大化/还原动画：{}\n排除应用：{ex_disp}\n动态场景：{scenes}\n诊断日志：{}\n开机自启：{}\n配置文件：{}",
            DURATION_MS.load(Ordering::SeqCst),
            yes(MINIMIZE_ENABLED.load(Ordering::SeqCst)),
            yes(RESTORE_ENABLED.load(Ordering::SeqCst)),
            yes(MAXIMIZE_ENABLED.load(Ordering::SeqCst)),
            yes(DIAGNOSTICS_ENABLED.load(Ordering::SeqCst)),
            yes(autostart_is_enabled()),
            config_file_path().to_string_lossy(),
        )
    } else {
        format!(
            "Status: {state}\nDuration: {} ms\nMinimize animation: {}\nRestore animation: {}\nMaximize animation: {}\nExcluded apps: {ex_disp}\nDynamic scenes: {scenes}\nDiagnostic log: {}\nStart with Windows: {}\nConfig file: {}",
            DURATION_MS.load(Ordering::SeqCst),
            yes(MINIMIZE_ENABLED.load(Ordering::SeqCst)),
            yes(RESTORE_ENABLED.load(Ordering::SeqCst)),
            yes(MAXIMIZE_ENABLED.load(Ordering::SeqCst)),
            yes(DIAGNOSTICS_ENABLED.load(Ordering::SeqCst)),
            yes(autostart_is_enabled()),
            config_file_path().to_string_lossy(),
        )
    }
}

fn show_message(title: &str, text: &str) {
    let t = wide(title);
    let b = wide(text);
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            b.as_ptr(),
            t.as_ptr(),
            MB_OK | MB_ICONINFORMATION | MB_SETFOREGROUND,
        );
    }
}

static HOOK_EVENT_MSG: AtomicU32 = AtomicU32::new(0);
static CANCEL_EVENT_MSG: AtomicU32 = AtomicU32::new(0);
static CANCEL_GHOST_EVENT_MSG: AtomicU32 = AtomicU32::new(0);
static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
/// Notification-area icon id for this process.
const TRAY_ICON_UID: u32 = 1;
/// Hook event delivered from the daemon window procedure with its dequeue timestamp.
#[derive(Clone, Copy)]
struct QueuedEvent {
    pid: u32,
    seq: u32,
    queued_at: Instant,
}
/// Sender for hook events queued by the daemon window procedure.
type EventSender = mpsc::Sender<QueuedEvent>;
static EVENT_SENDER: OnceLock<Mutex<Option<EventSender>>> = OnceLock::new();
/// Manual-reset event signaled while the single animation worker is busy (read by the Hook).
static BUSY_EVENT: AtomicIsize = AtomicIsize::new(0);
/// Manual-reset event signaled while the worker handles ANY hook event (multi-window fallback).
static WORKER_BUSY: AtomicIsize = AtomicIsize::new(0);
/// Private window message used as the tray icon callback (`WM_APP + 1`).
const TRAY_CALLBACK_MSG: u32 = 0x8001;
/// Context-menu command ids.
const TRAY_CMD_EXIT: usize = 1;
const TRAY_CMD_TOGGLE_ANIMATION: usize = 2;
const TRAY_CMD_RESTART: usize = 3;
const TRAY_CMD_TOGGLE_DIAG: usize = 4;
const TRAY_CMD_TOGGLE_MINIMIZE: usize = 5;
const TRAY_CMD_TOGGLE_RESTORE: usize = 6;
const TRAY_CMD_TOGGLE_EXCLUDE_CURRENT: usize = 7;
const TRAY_CMD_CLEAR_EXCLUDE: usize = 8;
const TRAY_CMD_TOGGLE_AUTOSTART: usize = 9;
const TRAY_CMD_TIPS: usize = 10;
const TRAY_CMD_ABOUT: usize = 11;
const TRAY_CMD_TOGGLE_MAXIMIZE: usize = 12;
const TRAY_CMD_DURATION_BASE: usize = 20;
const TRAY_CMD_SCENE_BASE: usize = 30;
/// Lightweight runtime fallback switches (persisted in `config.ini`).
static ANIMATION_ENABLED: AtomicBool = AtomicBool::new(true);
static DIAGNOSTICS_ENABLED: AtomicBool = AtomicBool::new(false);
static MINIMIZE_ENABLED: AtomicBool = AtomicBool::new(true);
static RESTORE_ENABLED: AtomicBool = AtomicBool::new(true);
static MAXIMIZE_ENABLED: AtomicBool = AtomicBool::new(true);
static DURATION_MS: AtomicU32 = AtomicU32::new(DURATION_DEFAULT_MS);
static EXCLUDE_LIST: OnceLock<Mutex<Vec<String>>> = OnceLock::new();
static EXCLUDE_SEQ: AtomicU32 = AtomicU32::new(0);
static SCENE_FULLSCREEN: AtomicBool = AtomicBool::new(true);
static SCENE_BATTERY: AtomicBool = AtomicBool::new(true);
static SCENE_REMOTE: AtomicBool = AtomicBool::new(true);
static SCENE_SHELL_UI: AtomicBool = AtomicBool::new(true);
static SCENE_MAXIMIZED: AtomicBool = AtomicBool::new(false);
static AUTO_PAUSED: AtomicBool = AtomicBool::new(false);
static LAST_APP_EXE: OnceLock<Mutex<Option<String>>> = OnceLock::new();
static CONTROL_VIEW: AtomicIsize = AtomicIsize::new(0);
/// Mapping handle kept open for the daemon lifetime so the named section stays openable by Hooks.
static CONTROL_MAP_HANDLE: AtomicIsize = AtomicIsize::new(0);
static INJECT_EXPLORER_ENABLED: AtomicBool = AtomicBool::new(false);
/// BMP-encoded small icon (16/32/64) for the window class and tray icon. Loading a PNG-only
/// icon group via LoadIconW pulls in WIC/windowscodecs and ~29 extra OS handles.
const TRAY_ICON_RESOURCE_ID: usize = 2;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Append a diagnostic line to the optional `LUMEN_DIAG_FILE`. Used by the formal
/// resource test to verify launcher default startup; no-op in production when unset.
fn diag_line(line: &str) {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    let p = PATH
        .get_or_init(|| std::env::var("LUMEN_DIAG_FILE").ok())
        .as_deref();
    if let Some(p) = p {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            let _ = writeln!(f, "{line}");
            let _ = f.flush();
        }
    }
}

/// Cross-process cancellation registry. Single animation worker, so at most one active
/// animation exists; the window UI thread (cancel message) signals its cancel event and
/// DWM-cloaks the worker-owned Ghost (thread-safe, no blocking ShowWindow cross-thread).
#[derive(Clone, Copy)]
struct ActiveRender {
    seq: u32,
    hwnd: u64,
    target_pid: u32,
    target_create_time: u64,
    window_generation: u32,
    cancel_handle: isize,
    ghost_hwnd: isize,
    cancel_requested: bool,
}
static ACTIVE_RENDER: Mutex<Option<ActiveRender>> = Mutex::new(None);

#[derive(Clone, Copy)]
struct PendingCancel {
    hwnd: u64,
    target_pid: u32,
    generation: u32,
    seq: u32,
    expires: Instant,
}
const PENDING_CANCEL_TTL_MS: u64 = 1_000;
const PENDING_CANCEL_MAX: usize = 32;
static PENDING_CANCELS: Mutex<Vec<PendingCancel>> = Mutex::new(Vec::new());

#[derive(Clone, Copy)]
struct CacheInvalidation {
    hwnd: u64,
    target_pid: u32,
    generation: u32,
    expires: Instant,
}
const CACHE_INVALIDATION_TTL_MS: u64 = 120_000;
const CACHE_INVALIDATION_MAX: usize = 64;
static CACHE_INVALIDATIONS: Mutex<Vec<CacheInvalidation>> = Mutex::new(Vec::new());

fn generation_matches(a: u32, b: u32) -> bool {
    a == 0 || b == 0 || a == b
}

fn record_pending_cancel(hwnd: u64, target_pid: u32, generation: u32, seq: u32, now: Instant) {
    if seq == 0 {
        return;
    }
    let expires = now + Duration::from_millis(PENDING_CANCEL_TTL_MS);
    if let Ok(mut list) = PENDING_CANCELS.lock() {
        list.retain(|p| p.expires > now);
        if let Some(e) = list.iter_mut().find(|p| {
            p.hwnd == hwnd
                && p.target_pid == target_pid
                && p.generation == generation
                && p.seq == seq
        }) {
            e.expires = expires;
        } else {
            list.push(PendingCancel {
                hwnd,
                target_pid,
                generation,
                seq,
                expires,
            });
            while list.len() > PENDING_CANCEL_MAX {
                let mut oldest = 0usize;
                for i in 1..list.len() {
                    if list[i].expires < list[oldest].expires {
                        oldest = i;
                    }
                }
                list.remove(oldest);
            }
        }
    }
}

fn consume_pending_cancel(hwnd: u64, target_pid: u32, generation: u32, seq: u32) -> bool {
    if generation == 0 || seq == 0 {
        return false;
    }
    let now = Instant::now();
    let mut hit = false;
    if let Ok(mut list) = PENDING_CANCELS.lock() {
        list.retain(|p| p.expires > now);
        let mut keep = Vec::with_capacity(list.len());
        for p in list.drain(..) {
            if p.hwnd == hwnd
                && p.target_pid == target_pid
                && p.generation == generation
                && p.seq == seq
            {
                hit = true;
            } else {
                keep.push(p);
            }
        }
        *list = keep;
    }
    hit
}

fn record_cache_invalidation(hwnd: u64, target_pid: u32, generation: u32, now: Instant) {
    let expires = now + Duration::from_millis(CACHE_INVALIDATION_TTL_MS);
    if let Ok(mut list) = CACHE_INVALIDATIONS.lock() {
        list.retain(|p| p.expires > now);
        if !list
            .iter()
            .any(|p| p.hwnd == hwnd && p.target_pid == target_pid && p.generation == generation)
        {
            list.push(CacheInvalidation {
                hwnd,
                target_pid,
                generation,
                expires,
            });
            while list.len() > CACHE_INVALIDATION_MAX {
                let mut oldest = 0usize;
                for i in 1..list.len() {
                    if list[i].expires < list[oldest].expires {
                        oldest = i;
                    }
                }
                list.remove(oldest);
            }
        }
    }
}

/// Peek whether a recorded cross-process native operation invalidated this identity.
fn cache_invalidated(hwnd: u64, target_pid: u32, generation: u32) -> bool {
    if generation == 0 {
        return false;
    }
    let now = Instant::now();
    let mut hit = false;
    if let Ok(mut list) = CACHE_INVALIDATIONS.lock() {
        list.retain(|p| p.expires > now);
        hit = list
            .iter()
            .any(|p| p.hwnd == hwnd && p.target_pid == target_pid && p.generation == generation);
    }
    hit
}

/// Handle a cross-process cancel request on the daemon UI thread: signal the cancel event
/// and DWM-cloak the worker-owned Ghost immediately (no blocking cross-thread ShowWindow).
fn cancel_active_render(
    hwnd: u64,
    target_pid: u32,
    generation: u32,
) -> (bool, bool, bool, isize, u32) {
    let mut had_active = false;
    let mut had_ghost = false;
    let mut cloaked = false;
    let mut ghost_raw: isize = 0;
    let mut active_seq: u32 = 0;
    if let Ok(mut guard) = ACTIVE_RENDER.lock() {
        if let Some(a) = guard.as_mut() {
            if a.hwnd == hwnd
                && a.target_pid == target_pid
                && generation_matches(a.window_generation, generation)
                && (a.target_create_time == 0
                    || win::get_process_creation_time(target_pid)
                        .is_none_or(|ct| ct == a.target_create_time))
            {
                had_active = true;
                active_seq = a.seq;
                a.cancel_requested = true;
                if a.cancel_handle != 0 {
                    unsafe {
                        SetEvent(a.cancel_handle as HANDLE);
                    }
                }
                if a.ghost_hwnd != 0 {
                    had_ghost = true;
                    ghost_raw = a.ghost_hwnd;
                    let ghost = a.ghost_hwnd as HWND;
                    if win::is_window(ghost) {
                        cloaked = win::set_cloak(ghost, true);
                    }
                }
            }
        }
    }
    (had_active, had_ghost, cloaked, ghost_raw, active_seq)
}

/// External cross-process Restore/Minimize: cancel the active animation AND record pending
/// cancel (scoped to the exact animation sequence) + cache invalidation. A later
/// same-generation Restore (new sequence) is therefore not suppressed.
fn handle_cancel_request(
    hwnd: u64,
    target_pid: u32,
    generation: u32,
) -> (bool, bool, bool, isize, u32) {
    let now = Instant::now();
    let r = cancel_active_render(hwnd, target_pid, generation);
    let mut pending_seq = r.4;
    if pending_seq == 0 {
        let prop = wide(ACTIVE_ANIM_PROP);
        let tok = unsafe { GetPropW(hwnd as HWND, prop.as_ptr()) } as usize as u64;
        if tok != 0 {
            pending_seq = tok as u32;
        }
    }
    if generation != 0 {
        record_pending_cancel(hwnd, target_pid, generation, pending_seq, now);
        record_cache_invalidation(hwnd, target_pid, generation, now);
    }
    r
}

fn ack_cancel_request(hwnd_raw: u64) {
    let name = cancel_ack_event_name(hwnd_raw);
    let wname = wide(&name);
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, wname.as_ptr());
        if !h.is_null() {
            SetEvent(h);
            CloseHandle(h);
        }
    }
}

pub(crate) struct ActiveRenderGuard {
    seq: u32,
}
impl Drop for ActiveRenderGuard {
    fn drop(&mut self) {
        if let Ok(mut guard) = ACTIVE_RENDER.lock() {
            if guard.as_ref().is_some_and(|a| a.seq == self.seq) {
                *guard = None;
            }
        }
    }
}

/// Registers the active worker animation identity. Returns a guard clearing the registry on
/// every exit path and whether a cancel was already pending for this identity.
pub(crate) unsafe fn begin_active_render(
    seq: u32,
    hwnd: u64,
    target_pid: u32,
    target_create_time: u64,
    window_generation: u32,
    cancel_event: Option<HANDLE>,
) -> (ActiveRenderGuard, bool) {
    let pending = consume_pending_cancel(hwnd, target_pid, window_generation, seq);
    let cancel_handle = cancel_event.unwrap_or(std::ptr::null_mut()) as isize;
    if let Ok(mut guard) = ACTIVE_RENDER.lock() {
        *guard = Some(ActiveRender {
            seq,
            hwnd,
            target_pid,
            target_create_time,
            window_generation,
            cancel_handle,
            ghost_hwnd: 0,
            cancel_requested: pending,
        });
    }
    if pending {
        if let Some(ev) = cancel_event {
            SetEvent(ev);
        }
    }
    (ActiveRenderGuard { seq }, pending)
}

pub(crate) fn set_active_ghost(seq: u32, ghost: HWND) -> bool {
    let Ok(mut guard) = ACTIVE_RENDER.lock() else {
        return false;
    };
    let Some(a) = guard.as_mut() else {
        return false;
    };
    if a.seq != seq {
        return false;
    }
    a.ghost_hwnd = ghost as isize;
    !a.cancel_requested
}

/// Atomically checks cancel state and shows the Ghost window on its owning worker thread.
pub(crate) fn show_active_ghost(seq: u32, ghost: HWND) -> bool {
    let Ok(guard) = ACTIVE_RENDER.lock() else {
        return false;
    };
    let Some(a) = guard.as_ref() else {
        return false;
    };
    if a.seq != seq || a.cancel_requested {
        return false;
    }
    unsafe {
        windows_sys::Win32::UI::WindowsAndMessaging::ShowWindow(
            ghost,
            windows_sys::Win32::UI::WindowsAndMessaging::SW_SHOWNOACTIVATE,
        );
    }
    true
}

/// Detaches the Ghost handle from the shared registry before the worker destroys it.
pub(crate) fn clear_active_ghost(seq: u32, ghost: HWND) {
    if let Ok(mut guard) = ACTIVE_RENDER.lock() {
        if let Some(a) = guard.as_mut() {
            if a.seq == seq && a.ghost_hwnd == ghost as isize {
                a.ghost_hwnd = 0;
            }
        }
    }
}

/// `MAKEINTRESOURCEW(TRAY_ICON_RESOURCE_ID)` for the BMP-only small icon group.
#[allow(clippy::manual_dangling_ptr)]
fn tray_icon_resource_name() -> *const u16 {
    TRAY_ICON_RESOURCE_ID as *const u16
}

/// True when the Windows user UI language is Chinese (Simplified or Traditional).
fn system_ui_is_chinese() -> bool {
    let lang = unsafe { windows_sys::Win32::Globalization::GetUserDefaultUILanguage() };
    (lang & 0x03FF) == 0x04
}

/// Builds the `NOTIFYICONDATAW` for the tray icon (embedded `genie.ico`).
///
/// # Safety
///
/// `hwnd` must be a valid window handle owned by the current process.
unsafe fn tray_notify_data(hwnd: HWND) -> NOTIFYICONDATAW {
    let hinst = windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null());
    let hicon = LoadIconW(hinst, tray_icon_resource_name());
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    nid.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
    nid.uCallbackMessage = TRAY_CALLBACK_MSG;
    nid.hIcon = hicon;
    for (slot, ch) in nid.szTip.iter_mut().zip("Lumen Dock".encode_utf16()) {
        *slot = ch;
    }
    nid
}

/// Adds or refreshes the notification-area icon.
///
/// # Safety
///
/// `hwnd` must be a valid window handle owned by the current process.
unsafe fn tray_add(hwnd: HWND) -> bool {
    let nid = tray_notify_data(hwnd);
    if Shell_NotifyIconW(NIM_ADD, &nid) != 0 {
        return true;
    }
    // If the icon entry still exists (for example a `TaskbarCreated` notification
    // without an actual Explorer restart), refresh it with NIM_MODIFY instead.
    Shell_NotifyIconW(NIM_MODIFY, &nid) != 0
}

/// Removes the notification-area icon (safe to call when absent).
///
/// # Safety
///
/// `hwnd` must be a valid window handle owned by the current process.
unsafe fn tray_remove(hwnd: HWND) {
    let mut nid: NOTIFYICONDATAW = std::mem::zeroed();
    nid.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    nid.hWnd = hwnd;
    nid.uID = TRAY_ICON_UID;
    let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
}

/// Shows the tray context menu at the cursor; "退出 Lumen Dock" closes `hwnd`.
///
/// # Safety
///
/// `hwnd` must be a valid window handle owned by the current process.
unsafe fn tray_show_menu(hwnd: HWND) {
    let hmenu = CreatePopupMenu();
    if hmenu.is_null() {
        return;
    }
    let zh = system_ui_is_chinese();
    let enabled = ANIMATION_ENABLED.load(Ordering::SeqCst);
    let diag = DIAGNOSTICS_ENABLED.load(Ordering::SeqCst);
    let min_en = MINIMIZE_ENABLED.load(Ordering::SeqCst);
    let res_en = RESTORE_ENABLED.load(Ordering::SeqCst);
    let max_en = MAXIMIZE_ENABLED.load(Ordering::SeqCst);
    let duration = DURATION_MS.load(Ordering::SeqCst);
    let fg_exe = current_foreground_exe();
    let excluded_current = fg_exe.as_ref().is_some_and(|e| {
        exclude_list()
            .lock()
            .map(|v| v.iter().any(|x| x == e))
            .unwrap_or(false)
    });
    let autostart = autostart_is_enabled();

    let add_root = |flags: u32, id: usize, text: &str| {
        let w = wide(text);
        let _ = AppendMenuW(hmenu, flags, id, w.as_ptr());
    };
    add_root(
        MF_STRING | if enabled { MF_CHECKED } else { MF_UNCHECKED },
        TRAY_CMD_TOGGLE_ANIMATION,
        if zh {
            "启用动画"
        } else {
            "Enable animations"
        },
    );
    add_root(
        MF_STRING,
        TRAY_CMD_RESTART,
        if zh {
            "重启动态交互"
        } else {
            "Restart animations"
        },
    );

    let anim_menu = CreatePopupMenu();
    if !anim_menu.is_null() {
        let add = |flags: u32, id: usize, text: &str| {
            let w = wide(text);
            let _ = AppendMenuW(anim_menu, flags, id, w.as_ptr());
        };
        add(
            MF_STRING | if min_en { MF_CHECKED } else { MF_UNCHECKED },
            TRAY_CMD_TOGGLE_MINIMIZE,
            if zh {
                "最小化动画"
            } else {
                "Minimize animation"
            },
        );
        add(
            MF_STRING | if res_en { MF_CHECKED } else { MF_UNCHECKED },
            TRAY_CMD_TOGGLE_RESTORE,
            if zh {
                "恢复动画"
            } else {
                "Restore animation"
            },
        );
        add(
            MF_STRING | if max_en { MF_CHECKED } else { MF_UNCHECKED },
            TRAY_CMD_TOGGLE_MAXIMIZE,
            if zh {
                "最大化/还原动画"
            } else {
                "Maximize/unmaximize animation"
            },
        );
        let dur_menu = CreatePopupMenu();
        if !dur_menu.is_null() {
            let addd = |flags: u32, id: usize, text: &str| {
                let w = wide(text);
                let _ = AppendMenuW(dur_menu, flags, id, w.as_ptr());
            };
            for (i, ms) in DURATION_OPTIONS.iter().enumerate() {
                let label = format!("{ms} ms");
                addd(
                    MF_STRING
                        | if duration == *ms {
                            MF_CHECKED
                        } else {
                            MF_UNCHECKED
                        },
                    TRAY_CMD_DURATION_BASE + i,
                    &label,
                );
            }
            let label = wide(if zh {
                "动画时长"
            } else {
                "Animation duration"
            });
            let _ = AppendMenuW(anim_menu, MF_POPUP, dur_menu as usize, label.as_ptr());
        }
        add(MF_SEPARATOR, 0, "");
        let ex_label = match fg_exe.as_deref() {
            Some(e) if zh => format!("排除当前应用 ({e})"),
            Some(e) => format!("Exclude current app ({e})"),
            None if zh => "排除当前应用".to_string(),
            None => "Exclude current app".to_string(),
        };
        add(
            MF_STRING
                | if excluded_current {
                    MF_CHECKED
                } else {
                    MF_UNCHECKED
                },
            TRAY_CMD_TOGGLE_EXCLUDE_CURRENT,
            &ex_label,
        );
        add(
            MF_STRING,
            TRAY_CMD_CLEAR_EXCLUDE,
            if zh {
                "清空排除列表"
            } else {
                "Clear excluded apps"
            },
        );
        let label = wide(if zh {
            "动画设置"
        } else {
            "Animation settings"
        });
        let _ = AppendMenuW(hmenu, MF_POPUP, anim_menu as usize, label.as_ptr());
    }

    let scene_menu = CreatePopupMenu();
    if !scene_menu.is_null() {
        let add = |flags: u32, id: usize, text: &str| {
            let w = wide(text);
            let _ = AppendMenuW(scene_menu, flags, id, w.as_ptr());
        };
        let items = [
            (
                SCENE_FULLSCREEN.load(Ordering::SeqCst),
                if zh {
                    "全屏应用时暂停"
                } else {
                    "Pause for fullscreen apps"
                },
            ),
            (
                SCENE_BATTERY.load(Ordering::SeqCst),
                if zh {
                    "节电模式时暂停"
                } else {
                    "Pause on battery saver"
                },
            ),
            (
                SCENE_REMOTE.load(Ordering::SeqCst),
                if zh {
                    "远程桌面时暂停"
                } else {
                    "Pause in remote session"
                },
            ),
            (
                SCENE_SHELL_UI.load(Ordering::SeqCst),
                if zh {
                    "开始菜单/搜索/任务视图时暂停"
                } else {
                    "Pause when Start/Search/Task View is open"
                },
            ),
            (
                SCENE_MAXIMIZED.load(Ordering::SeqCst),
                if zh {
                    "最大化窗口时暂停"
                } else {
                    "Pause for maximized windows"
                },
            ),
        ];
        for (i, (on, text)) in items.iter().enumerate() {
            add(
                MF_STRING | if *on { MF_CHECKED } else { MF_UNCHECKED },
                TRAY_CMD_SCENE_BASE + i,
                text,
            );
        }
        let label = wide(if zh { "动态场景" } else { "Dynamic scenes" });
        let _ = AppendMenuW(hmenu, MF_POPUP, scene_menu as usize, label.as_ptr());
    }

    add_root(MF_SEPARATOR, 0, "");
    add_root(
        MF_STRING | if diag { MF_CHECKED } else { MF_UNCHECKED },
        TRAY_CMD_TOGGLE_DIAG,
        if zh { "诊断日志" } else { "Diagnostic log" },
    );
    add_root(
        MF_STRING | if autostart { MF_CHECKED } else { MF_UNCHECKED },
        TRAY_CMD_TOGGLE_AUTOSTART,
        if zh {
            "开机自启"
        } else {
            "Start with Windows"
        },
    );
    add_root(MF_SEPARATOR, 0, "");
    add_root(
        MF_STRING,
        TRAY_CMD_TIPS,
        if zh {
            "提示和技巧"
        } else {
            "Tips & tricks"
        },
    );
    add_root(
        MF_STRING,
        TRAY_CMD_ABOUT,
        if zh {
            "关于 / 状态"
        } else {
            "About / Status"
        },
    );
    add_root(MF_SEPARATOR, 0, "");
    add_root(
        MF_STRING,
        TRAY_CMD_EXIT,
        if zh {
            "退出 Lumen Dock"
        } else {
            "Exit Lumen Dock"
        },
    );
    let mut pt = POINT { x: 0, y: 0 };
    let _ = GetCursorPos(&mut pt);
    let _ = SetForegroundWindow(hwnd);
    let cmd = TrackPopupMenu(
        hmenu,
        TPM_RIGHTBUTTON | TPM_RETURNCMD,
        pt.x,
        pt.y,
        0,
        hwnd,
        std::ptr::null(),
    );
    let _ = DestroyMenu(hmenu);
    let _ = PostMessageW(hwnd, WM_NULL, 0, 0);
    match cmd as usize {
        TRAY_CMD_EXIT => {
            let _ = PostMessageW(hwnd, WM_CLOSE, 0, 0);
        }
        other => handle_tray_command(other),
    }
}

/// Executes a tray command id (also reachable via `WM_COMMAND` for diagnostics/tests).
fn handle_tray_command(cmd: usize) {
    match cmd {
        TRAY_CMD_TOGGLE_ANIMATION => {
            set_animation_enabled(!ANIMATION_ENABLED.load(Ordering::SeqCst));
        }
        TRAY_CMD_RESTART => restart_dynamic_interaction(),
        TRAY_CMD_TOGGLE_DIAG => {
            set_diagnostics_enabled(!DIAGNOSTICS_ENABLED.load(Ordering::SeqCst));
        }
        TRAY_CMD_TOGGLE_MINIMIZE => {
            set_minimize_enabled(!MINIMIZE_ENABLED.load(Ordering::SeqCst));
        }
        TRAY_CMD_TOGGLE_RESTORE => {
            set_restore_enabled(!RESTORE_ENABLED.load(Ordering::SeqCst));
        }
        TRAY_CMD_TOGGLE_MAXIMIZE => {
            set_maximize_enabled(!MAXIMIZE_ENABLED.load(Ordering::SeqCst));
        }
        TRAY_CMD_TOGGLE_EXCLUDE_CURRENT => toggle_exclude_current(),
        TRAY_CMD_CLEAR_EXCLUDE => clear_exclude(),
        TRAY_CMD_TOGGLE_AUTOSTART => {
            let now = !autostart_is_enabled();
            autostart_set(now);
            println!("AUTOSTART enabled={}", if now { 1 } else { 0 });
            diag_line(&format!("AUTOSTART enabled={}", if now { 1 } else { 0 }));
        }
        TRAY_CMD_TIPS => show_tips(),
        TRAY_CMD_ABOUT => show_about(),
        c if (TRAY_CMD_DURATION_BASE..TRAY_CMD_DURATION_BASE + DURATION_OPTIONS.len())
            .contains(&c) =>
        {
            set_duration_ms(DURATION_OPTIONS[c - TRAY_CMD_DURATION_BASE]);
        }
        c if (TRAY_CMD_SCENE_BASE..TRAY_CMD_SCENE_BASE + 5).contains(&c) => {
            toggle_scene(c - TRAY_CMD_SCENE_BASE);
        }
        _ => {}
    }
}

fn set_animation_enabled(enabled: bool) {
    ANIMATION_ENABLED.store(enabled, Ordering::SeqCst);
    update_control_flags();
    save_settings();
    println!("ANIMATION_ENABLED enabled={}", if enabled { 1 } else { 0 });
    diag_line(&format!(
        "ANIMATION_ENABLED enabled={}",
        if enabled { 1 } else { 0 }
    ));
    if enabled {
        let fg = win::get_foreground_window();
        if !fg.is_null() {
            send_auto_task(fg as isize, true);
        }
    }
}

fn set_minimize_enabled(enabled: bool) {
    MINIMIZE_ENABLED.store(enabled, Ordering::SeqCst);
    update_control_flags();
    save_settings();
    println!("MINIMIZE_ENABLED enabled={}", if enabled { 1 } else { 0 });
    diag_line(&format!(
        "MINIMIZE_ENABLED enabled={}",
        if enabled { 1 } else { 0 }
    ));
}

fn set_restore_enabled(enabled: bool) {
    RESTORE_ENABLED.store(enabled, Ordering::SeqCst);
    update_control_flags();
    save_settings();
    println!("RESTORE_ENABLED enabled={}", if enabled { 1 } else { 0 });
    diag_line(&format!(
        "RESTORE_ENABLED enabled={}",
        if enabled { 1 } else { 0 }
    ));
}

fn set_maximize_enabled(enabled: bool) {
    MAXIMIZE_ENABLED.store(enabled, Ordering::SeqCst);
    update_control_flags();
    save_settings();
    println!("MAXIMIZE_ENABLED enabled={}", if enabled { 1 } else { 0 });
    diag_line(&format!(
        "MAXIMIZE_ENABLED enabled={}",
        if enabled { 1 } else { 0 }
    ));
}

fn set_duration_ms(ms: u32) {
    let ms = ms.clamp(100, 2000);
    DURATION_MS.store(ms, Ordering::SeqCst);
    update_control_flags();
    save_settings();
    println!("DURATION_MS ms={ms}");
    diag_line(&format!("DURATION_MS ms={ms}"));
}

fn toggle_exclude_current() {
    let Some(exe) = current_foreground_exe() else {
        return;
    };
    let mut changed = false;
    let mut now_excluded = false;
    if let Ok(mut list) = exclude_list().lock() {
        if let Some(pos) = list.iter().position(|x| x == &exe) {
            list.remove(pos);
            changed = true;
            now_excluded = false;
        } else if list.len() < 32 {
            list.push(exe.clone());
            changed = true;
            now_excluded = true;
        }
    }
    if changed {
        update_control_exclude();
        save_settings();
        println!(
            "EXCLUDE exe={exe} excluded={}",
            if now_excluded { 1 } else { 0 }
        );
        diag_line(&format!(
            "EXCLUDE exe={exe} excluded={}",
            if now_excluded { 1 } else { 0 }
        ));
    }
}

fn clear_exclude() {
    if let Ok(mut list) = exclude_list().lock() {
        list.clear();
    }
    update_control_exclude();
    save_settings();
    println!("EXCLUDE_CLEARED");
    diag_line("EXCLUDE_CLEARED");
}

fn toggle_scene(idx: usize) {
    let (key, on) = match idx {
        0 => {
            let v = !SCENE_FULLSCREEN.load(Ordering::SeqCst);
            SCENE_FULLSCREEN.store(v, Ordering::SeqCst);
            ("fullscreen", v)
        }
        1 => {
            let v = !SCENE_BATTERY.load(Ordering::SeqCst);
            SCENE_BATTERY.store(v, Ordering::SeqCst);
            ("battery", v)
        }
        2 => {
            let v = !SCENE_REMOTE.load(Ordering::SeqCst);
            SCENE_REMOTE.store(v, Ordering::SeqCst);
            ("remote", v)
        }
        3 => {
            let v = !SCENE_SHELL_UI.load(Ordering::SeqCst);
            SCENE_SHELL_UI.store(v, Ordering::SeqCst);
            ("shell_ui", v)
        }
        4 => {
            let v = !SCENE_MAXIMIZED.load(Ordering::SeqCst);
            SCENE_MAXIMIZED.store(v, Ordering::SeqCst);
            ("maximized", v)
        }
        _ => return,
    };
    refresh_auto_pause();
    update_control_flags();
    save_settings();
    println!("SCENE_{key} enabled={}", if on { 1 } else { 0 });
    diag_line(&format!("SCENE_{key} enabled={}", if on { 1 } else { 0 }));
}

fn show_tips() {
    let zh = system_ui_is_chinese();
    let text = if zh {
        "• 点击窗口标题栏的最小化/恢复按钮可播放 Genie 动画。\n• 点击任务栏图标或 Win+D/Win+M 属于跨进程操作，为保证 Explorer 稳定会直接原生最小化/恢复。\n• 若动画异常，可在托盘菜单点击「重启动态交互」。\n• 全屏应用、节电模式、远程桌面等场景可在「动态场景」中自动暂停。\n• 动画时长、最小化/恢复开关、排除应用在「动画设置」中调整。\n• 设置保存在 %LOCALAPPDATA%\\Lumen Dock\\config.ini。"
    } else {
        "• Use the window title-bar minimize/restore button to play the Genie animation.\n• Taskbar-icon clicks and Win+D/Win+M are cross-process and intentionally fall back to native minimize/restore for Explorer stability.\n• If animations misbehave, click 'Restart animations' in the tray menu.\n• Fullscreen apps, battery saver and remote sessions can auto-pause via 'Dynamic scenes'.\n• Tune duration, minimize/restore switches and excluded apps in 'Animation settings'.\n• Settings are stored in %LOCALAPPDATA%\\Lumen Dock\\config.ini."
    };
    show_message(
        if zh {
            "提示和技巧"
        } else {
            "Tips & tricks"
        },
        text,
    );
}

fn show_about() {
    let zh = system_ui_is_chinese();
    let title = if zh {
        "关于 Lumen Dock"
    } else {
        "About Lumen Dock"
    };
    let body = format!(
        "Lumen Dock {}\n\n{}",
        env!("CARGO_PKG_VERSION"),
        format_status()
    );
    show_message(title, &body);
}

fn set_diagnostics_enabled(enabled: bool) {
    DIAGNOSTICS_ENABLED.store(enabled, Ordering::SeqCst);
    if enabled {
        if let Some(p) = trace_path() {
            if let Some(parent) = std::path::Path::new(p).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            // Create the log file immediately so the user can see the switch took effect.
            let _ = OpenOptions::new().create(true).append(true).open(p);
        }
    }
    update_control_flags();
    save_settings();
    println!(
        "DIAGNOSTICS_ENABLED enabled={}",
        if enabled { 1 } else { 0 }
    );
    diag_line(&format!(
        "DIAGNOSTICS_ENABLED enabled={}",
        if enabled { 1 } else { 0 }
    ));
}

fn rearm_dynamic_interaction(reason: &'static str) {
    let fg = win::get_foreground_window();
    send_auto_reset(if fg.is_null() { 0 } else { fg as isize });
    if INJECT_EXPLORER_ENABLED.load(Ordering::SeqCst) {
        send_auto_explorer();
    }
    println!("REARM reason={reason}");
    diag_line(&format!("REARM reason={reason}"));
}

fn restart_dynamic_interaction() {
    // Cancel any in-flight animation on the UI thread (cancel event + cloak ghost).
    let active = ACTIVE_RENDER.lock().ok().and_then(|g| *g);
    if let Some(a) = active {
        let _ = cancel_active_render(a.hwnd, a.target_pid, a.window_generation);
    }
    if let Ok(mut v) = PENDING_CANCELS.lock() {
        v.clear();
    }
    if let Ok(mut v) = CACHE_INVALIDATIONS.lock() {
        v.clear();
    }
    if let Ok(mut c) = uia_cache().lock() {
        c.clear();
    }
    // Sentinel tells the worker to drop its single-entry snapshot cache.
    if let Some(lock) = EVENT_SENDER.get() {
        if let Ok(g) = lock.lock() {
            if let Some(tx) = g.as_ref() {
                let _ = tx.send(QueuedEvent {
                    pid: 0,
                    seq: 0,
                    queued_at: Instant::now(),
                });
            }
        }
    }
    // Restarting dynamic interaction always restores the enabled state.
    ANIMATION_ENABLED.store(true, Ordering::SeqCst);
    update_control_flags();
    save_settings();
    rearm_dynamic_interaction("restart");
    println!("RESTART_ANIMATION ok=1");
    diag_line("RESTART_ANIMATION ok=1");
}

struct AutoInjectTask {
    hwnd: isize,
    prewarm: bool,
    reset: bool,
    explorer: bool,
}

static AUTO_INJECT_TX: OnceLock<Mutex<Option<mpsc::Sender<AutoInjectTask>>>> = OnceLock::new();

fn is_shell_surface_class(class: &str) -> bool {
    matches!(
        class,
        "Progman"
            | "WorkerW"
            | "Shell_TrayWnd"
            | "Shell_SecondaryTrayWnd"
            | "Windows.UI.Core.CoreWindow"
            | "ApplicationManager_DesktopShellWindow"
    )
}

fn send_auto_task_ex(hwnd: isize, prewarm: bool, reset: bool, explorer: bool) {
    if hwnd == 0 && !explorer {
        return;
    }
    if let Some(lock) = AUTO_INJECT_TX.get() {
        if let Ok(guard) = lock.lock() {
            if let Some(tx) = guard.as_ref() {
                let _ = tx.send(AutoInjectTask {
                    hwnd,
                    prewarm,
                    reset,
                    explorer,
                });
            }
        }
    }
}

fn send_auto_task(hwnd: isize, prewarm: bool) {
    send_auto_task_ex(hwnd, prewarm, false, false);
}

fn send_auto_reset(hwnd: isize) {
    send_auto_task_ex(hwnd, true, true, false);
}

fn send_auto_explorer() {
    send_auto_task_ex(0, false, false, true);
}

/// # Safety
///
/// Called by the WinEvent dispatcher for foreground-window changes. `hwnd` is
/// supplied by the OS and only forwarded to the auto-inject worker.
unsafe extern "system" fn foreground_event_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _event_thread: u32,
    _event_time: u32,
) {
    if event == EVENT_SYSTEM_FOREGROUND && !hwnd.is_null() {
        remember_foreground_exe(hwnd);
        send_auto_task(hwnd as isize, true);
        refresh_auto_pause();
    }
}

/// Best-effort pre-warm of the UIA taskbar target cache for `hwnd`, so the first
/// minimize/restore after a foreground change can animate without a cold-miss skip.
fn prewarm_target(hwnd: isize) {
    let hw = hwnd as usize as HWND;
    if !win::is_window(hw)
        || !win::is_window_visible(hw)
        || win::is_window_iconic(hw)
        || win::is_tool_window(hw)
    {
        return;
    }
    let pid = win::get_window_pid(hw);
    if pid == 0 {
        return;
    }
    let create_time = win::get_process_creation_time(pid).unwrap_or(0);
    if create_time == 0 {
        return;
    }
    let Some(rect) = win::get_extended_frame_rect(hw).or_else(|| win::get_window_rect(hw)) else {
        return;
    };
    if !rect.is_valid() {
        return;
    }
    let Some(tb) = win::find_taskbar_for_rect(rect) else {
        return;
    };
    let Some(tb_rect) = win::get_window_rect(tb) else {
        return;
    };
    if cache_get(hwnd, pid, create_time, tb as isize, tb_rect, now_ms()).is_some() {
        return;
    }
    crate::uia_scheduler::request_lookup(
        hwnd as usize as u64,
        tb as usize as u64,
        tb_rect,
        rect,
        pid,
        create_time,
    );
}

fn spawn_auto_inject_worker(dll: String) -> Option<mpsc::Sender<AutoInjectTask>> {
    let (tx, rx) = mpsc::channel::<AutoInjectTask>();
    std::thread::Builder::new()
        .name("lumen-auto-inject".into())
        .spawn(move || {
            let mut injected: HashMap<u32, u64> = HashMap::new();
            let mut failed_until: HashMap<u32, Instant> = HashMap::new();
            while let Ok(task) = rx.recv() {
                if task.reset {
                    injected.clear();
                    failed_until.clear();
                }
                if task.explorer {
                    if let Some(pid) = win::find_explorer_pid() {
                        match win::inject_dll(pid, &dll) {
                            Ok(()) => {
                                println!("AUTO_INJECTED explorer pid={pid}");
                                let _ = std::io::stdout().flush();
                                diag_line(&format!("AUTO_INJECTED explorer pid={pid}"));
                            }
                            Err(e) => {
                                eprintln!("AUTO_INJECT_FAIL explorer pid={pid}: {e}");
                                diag_line(&format!("AUTO_INJECT_FAIL explorer pid={pid} err={e}"));
                            }
                        }
                    }
                }
                if task.hwnd == 0 {
                    continue;
                }
                let hw = task.hwnd as usize as HWND;
                if !win::is_window(hw) || is_shell_surface_class(&win::get_window_class(hw)) {
                    continue;
                }
                let pid = win::get_window_pid(hw);
                if pid == 0 || pid == std::process::id() {
                    continue;
                }
                let create_time = win::get_process_creation_time(pid).unwrap_or(0);
                if injected.get(&pid).copied() != Some(create_time) {
                    let now = Instant::now();
                    let cooling = failed_until.get(&pid).is_some_and(|until| *until > now);
                    if !cooling {
                        match win::inject_dll(pid, &dll) {
                            Ok(()) => {
                                injected.insert(pid, create_time);
                                println!("AUTO_INJECTED pid={pid} hwnd=0x{:X}", hw as usize);
                                let _ = std::io::stdout().flush();
                                diag_line(&format!(
                                    "AUTO_INJECTED pid={pid} hwnd=0x{:X}",
                                    hw as usize
                                ));
                            }
                            Err(e) => {
                                failed_until.insert(pid, now + Duration::from_secs(15));
                                eprintln!("AUTO_INJECT_FAIL pid={pid}: {e}");
                            }
                        }
                    }
                }
                if task.prewarm {
                    prewarm_target(task.hwnd);
                }
            }
        })
        .ok()?;
    Some(tx)
}

/// # Safety
///
/// Called by the Windows message dispatcher for the daemon's hidden window.
/// `hwnd` is the window handle; `msg`, `wparam` and `lparam` are as provided by
/// the OS and are only forwarded to `DefWindowProcW` or used as event payloads.
unsafe extern "system" fn daemon_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let hook_msg = HOOK_EVENT_MSG.load(Ordering::Relaxed);
    if hook_msg != 0 && msg == hook_msg {
        let seq = wparam as u32;
        let pid = lparam as u32;
        if let Some(lock) = EVENT_SENDER.get() {
            if let Ok(guard) = lock.lock() {
                if let Some(tx) = guard.as_ref() {
                    let _ = tx.send(QueuedEvent {
                        pid,
                        seq,
                        queued_at: Instant::now(),
                    });
                }
            }
        }
        return 0;
    }
    let cancel_msg = CANCEL_EVENT_MSG.load(Ordering::Relaxed);
    let cancel_ghost_msg = CANCEL_GHOST_EVENT_MSG.load(Ordering::Relaxed);
    if (cancel_msg != 0 && msg == cancel_msg) || (cancel_ghost_msg != 0 && msg == cancel_ghost_msg)
    {
        let hwnd_raw = wparam as u64;
        let raw = lparam as usize as u64;
        let target_pid = (raw & 0xFFFF_FFFF) as u32;
        let generation = (raw >> 32) as u32;
        let external = cancel_msg != 0 && msg == cancel_msg;
        let (had_active, had_ghost, cloaked, ghost_raw, _active_seq) = if external {
            handle_cancel_request(hwnd_raw, target_pid, generation)
        } else {
            cancel_active_render(hwnd_raw, target_pid, generation)
        };
        let ack_ok = !had_active || !had_ghost || cloaked;
        if ack_ok {
            ack_cancel_request(hwnd_raw);
        }
        println!(
            "{} hwnd=0x{hwnd_raw:X} target_pid={target_pid} gen={generation} active={had_active} had_ghost={had_ghost} ghost=0x{ghost_raw:X} ghost_cloaked={cloaked} ack={ack_ok}",
            if external { "CANCEL_REQ" } else { "CANCEL_ACTIVE" }
        );
        let _ = std::io::stdout().flush();
        diag_line(&format!(
            "{} hwnd=0x{hwnd_raw:X} target_pid={target_pid} gen={generation} active={had_active} had_ghost={had_ghost} ghost=0x{ghost_raw:X} ghost_cloaked={cloaked} ack={ack_ok}",
            if external { "CANCEL_REQ" } else { "CANCEL_ACTIVE" }
        ));
        return 1;
    }
    let taskbar_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
    if taskbar_created != 0 && msg == taskbar_created {
        // Explorer restarted: re-add the notification-area icon and re-arm hook injection.
        if tray_add(hwnd) {
            println!("TRAY_ICON_REFRESH");
        } else {
            eprintln!("TRAY_ICON_REFRESH_FAIL");
        }
        if let Ok(mut c) = uia_cache().lock() {
            c.clear();
        }
        rearm_dynamic_interaction("taskbar_created");
        return 0;
    }
    if msg == TRAY_CALLBACK_MSG {
        if matches!(lparam as u32, WM_RBUTTONUP | WM_CONTEXTMENU) {
            tray_show_menu(hwnd);
        }
        return 0;
    }
    if msg == WM_COMMAND {
        handle_tray_command(wparam);
        return 0;
    }
    if msg == WM_POWERBROADCAST {
        refresh_auto_pause();
        return 1;
    }
    match msg {
        WM_CLOSE => {
            tray_remove(hwnd);
            PostQuitMessage(0);
            0
        }
        WM_DESTROY => {
            tray_remove(hwnd);
            PostQuitMessage(0);
            0
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub struct DaemonConfig {
    pub inject_explorer: bool,
    pub inject_pids: Vec<u32>,
    pub auto_inject: bool,
    pub hook_dll: Option<String>,
    pub duration_ms: f64,
    pub tiles: usize,
    pub metrics_path: Option<String>,
    pub g1_gate: bool,
}

const STALE_QUEUE_MS: f64 = 120.0;

/// Restore snapshot cache TTL. Defaults to the production 120 s; tests may override it with
/// `LUMEN_TEST_SNAPSHOT_TTL_MS` to exercise the expiry fallback without a two-minute wait.
fn snapshot_cache_ttl() -> Duration {
    static TTL: OnceLock<Duration> = OnceLock::new();
    *TTL.get_or_init(|| {
        std::env::var("LUMEN_TEST_SNAPSHOT_TTL_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .map(Duration::from_millis)
            .unwrap_or(Duration::from_secs(120))
    })
}

/// Test-only fault injection: delay the daemon worker before it can publish a first frame,
/// used to exercise the Hook gate timeout / native fallback path. Zero in production.
fn test_daemon_delay_ms() -> u64 {
    static DELAY: OnceLock<u64> = OnceLock::new();
    *DELAY.get_or_init(|| {
        std::env::var("LUMEN_TEST_DAEMON_DELAY_MS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .unwrap_or(0)
    })
}

/// Read-only view of a Hook shared-memory snapshot kept mapped (zero copy). `UnmapViewOfFile`
/// drops the view on cache replacement / restore consumption so idle memory stays bounded.
struct MappedSnapshot {
    view: MEMORY_MAPPED_VIEW_ADDRESS,
    ptr: *const u8,
    len: usize,
}
unsafe impl Send for MappedSnapshot {}
impl MappedSnapshot {
    fn pixels(&self) -> &[u8] {
        unsafe { std::slice::from_raw_parts(self.ptr, self.len) }
    }
}
impl Drop for MappedSnapshot {
    fn drop(&mut self) {
        if !self.view.Value.is_null() {
            unsafe {
                UnmapViewOfFile(self.view);
            }
            self.view.Value = std::ptr::null_mut();
        }
    }
}

/// Single-entry snapshot cache for the next restore of a minimized window (inspired by
/// Windhawk macOS Genie's per-HWND snapshot cache). Owned only by the single worker thread.
struct SnapshotCache {
    hwnd: u64,
    target_pid: u32,
    target_create_time: u64,
    window_generation: u32,
    rect: RectI32,
    raw_rect: RectI32,
    dpi: u32,
    width: u32,
    height: u32,
    stride: u32,
    mapped: MappedSnapshot,
    cached_at: Instant,
}

enum SourceBacking {
    Mapped(Option<MappedSnapshot>),
    Cached(Option<SnapshotCache>),
    Owned(Option<capture::Snapshot>),
}

impl SourceBacking {
    fn pixels(&self) -> &[u8] {
        match self {
            Self::Mapped(Some(m)) => m.pixels(),
            Self::Cached(Some(c)) => c.mapped.pixels(),
            Self::Owned(Some(s)) => &s.pixels,
            _ => &[],
        }
    }
}

/// Returns "hit" or a stable miss reason. Identity is bound to the *target window*
/// (HWND + owner PID + process creation time + per-window generation token), never to the
/// Hook caller PID (Explorer/external process may be the caller for restore).
fn cache_match_reason(c: &SnapshotCache, header: &SnapshotHeader, hwnd: HWND) -> &'static str {
    if c.hwnd != header.hwnd {
        return "hwnd_mismatch";
    }
    if c.cached_at.elapsed() > snapshot_cache_ttl() {
        return "ttl_expired";
    }
    if c.target_pid != header.target_pid {
        return "target_pid_mismatch";
    }
    if c.target_create_time != header.target_create_time {
        return "process_identity_changed";
    }
    if header.window_generation == 0 {
        return "window_generation_unavailable";
    }
    if c.window_generation != header.window_generation {
        return "window_generation_mismatch";
    }
    if !win::is_window(hwnd) {
        return "window_gone";
    }
    if win::get_window_pid(hwnd) != c.target_pid {
        return "window_pid_changed";
    }
    if win::get_process_creation_time(c.target_pid) != Some(c.target_create_time) {
        return "process_identity_unavailable";
    }
    let dpi = win::get_window_dpi(hwnd);
    if dpi != c.dpi || header.dpi != c.dpi {
        return "dpi_mismatch";
    }
    if c.rect != header.rect || c.raw_rect != header.raw_rect {
        return "rect_mismatch";
    }
    "hit"
}

fn store_minimize_cache(
    cache: &mut Option<SnapshotCache>,
    header: &SnapshotHeader,
    mapped: Option<MappedSnapshot>,
) {
    let Some(mapped) = mapped else {
        *cache = None;
        return;
    };
    if cache_invalidated(header.hwnd, header.target_pid, header.window_generation) {
        // A cross-process native operation happened while this snapshot was in flight;
        // never retain a potentially stale frame.
        *cache = None;
        return;
    }
    if !header.rect.is_valid()
        || header.width == 0
        || header.height == 0
        || header.target_pid == 0
        || header.target_create_time == 0
        || header.window_generation == 0
    {
        *cache = None;
        return;
    }
    let hwnd = header.hwnd as HWND;
    if !win::is_window(hwnd)
        || win::get_window_pid(hwnd) != header.target_pid
        || win::get_process_creation_time(header.target_pid) != Some(header.target_create_time)
    {
        *cache = None;
        return;
    }
    *cache = Some(SnapshotCache {
        hwnd: header.hwnd,
        target_pid: header.target_pid,
        target_create_time: header.target_create_time,
        window_generation: header.window_generation,
        rect: header.rect,
        raw_rect: header.raw_rect,
        dpi: header.dpi,
        width: header.width,
        height: header.height,
        stride: header.stride,
        mapped,
        cached_at: Instant::now(),
    });
}

/// Signals the daemon busy event while an animation is rendering so the Hook can skip its
/// bounded first-frame gate for a second window instead of blocking that UI thread.
pub(crate) struct BusyGuard {
    handle: isize,
}
impl BusyGuard {
    pub(crate) fn enter() -> Self {
        let handle = BUSY_EVENT.load(Ordering::SeqCst);
        if handle != 0 {
            unsafe {
                SetEvent(handle as HANDLE);
            }
        }
        Self { handle }
    }
}
impl Drop for BusyGuard {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                ResetEvent(self.handle as HANDLE);
            }
        }
    }
}

/// Closes an opened named event on every return path.
struct EventGuard(HANDLE);
impl EventGuard {
    fn open(name: &str) -> Self {
        Self(open_named_event(name))
    }
    fn as_opt(&self) -> Option<HANDLE> {
        if self.0.is_null() {
            None
        } else {
            Some(self.0)
        }
    }
}
impl Drop for EventGuard {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}

fn open_snapshot(
    pid: u32,
    seq: u32,
) -> Result<(SnapshotHeader, Option<MappedSnapshot>, HookEvent), String> {
    let name = snapshot_section_name(pid, seq);
    let wname = wide(&name);
    // Safety: `wname` is a valid NUL-terminated name; the mapping handle and view are
    // null-checked and unmapped/closed on every exit path below. The section stays alive
    // through our mapped view after the mapping handle is closed.
    unsafe {
        let hmap = OpenFileMappingW(FILE_MAP_READ, 0, wname.as_ptr());
        if hmap.is_null() {
            return Err(format!(
                "OpenFileMappingW({name}) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let view = MapViewOfFile(hmap, FILE_MAP_READ, 0, 0, 0);
        if view.Value.is_null() {
            CloseHandle(hmap);
            return Err(format!(
                "MapViewOfFile({name}) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        CloseHandle(hmap);
        let base = view.Value as *const u8;
        let header = std::ptr::read_unaligned(base as *const SnapshotHeader);
        if header.magic != SNAPSHOT_MAGIC || header.version != PROTOCOL_VERSION {
            UnmapViewOfFile(view);
            return Err(format!(
                "bad snapshot header magic/version: {:#x}/{}",
                header.magic, header.version
            ));
        }
        let mapped = if header.width > 0 && header.height > 0 {
            let expected_stride = header.width * 4;
            if header.stride < expected_stride {
                UnmapViewOfFile(view);
                return Err("bad stride".into());
            }
            let pixels_count = header.width as u64 * header.height as u64;
            if pixels_count > MAX_SNAPSHOT_PIXELS {
                UnmapViewOfFile(view);
                return Err("snapshot too large".into());
            }
            let len = header.stride as usize * header.height as usize;
            Some(MappedSnapshot {
                view,
                ptr: base.add(SNAPSHOT_HEADER_SIZE),
                len,
            })
        } else {
            UnmapViewOfFile(view);
            None
        };
        let ev = HookEvent {
            magic: EVENT_MAGIC,
            version: PROTOCOL_VERSION,
            kind: header.event_kind,
            flags: header.flags,
            source_pid: header.source_pid,
            source_tid: header.source_tid,
            seq: header.seq,
            reserved: 0,
            hwnd: header.hwnd,
            rect: header.rect,
            raw_rect: header.raw_rect,
            cursor_x: header.cursor_x,
            cursor_y: header.cursor_y,
            dpi: header.dpi,
            width: header.width,
            height: header.height,
            stride: header.stride,
        };
        Ok((header, mapped, ev))
    }
}

/// Releases every Hook-side wait when no header could be read to know the direction.
fn release_hook_events_on_failure(pid: u32, seq: u32) {
    // Never signal first_frame here: it means "first frame presented"; errors/failures
    // signal done/uncloak so the gate sees a failure instead of a fake animate result.
    for name in [
        mapped_event_name(pid, seq),
        uncloak_event_name(pid, seq),
        uncloak_failed_event_name(pid, seq),
        done_event_name(pid, seq),
    ] {
        signal_named_event(&name);
    }
}

fn signal_named_event(name: &str) {
    let w = wide(name);
    unsafe {
        let h = OpenEventW(EVENT_MODIFY_STATE, 0, w.as_ptr());
        if !h.is_null() {
            SetEvent(h);
            CloseHandle(h);
        }
    }
}

fn open_named_event(name: &str) -> HANDLE {
    let w = wide(name);
    unsafe { OpenEventW(EVENT_MODIFY_STATE | 0x0010_0000, 0, w.as_ptr()) }
}

const UIA_CACHE_TTL_MS: u64 = 60_000;
const UIA_CACHE_MAX: usize = 64;

#[derive(Clone, Copy)]
struct CacheEntry {
    x: i32,
    pid: u32,
    create_time: u64,
    taskbar_hwnd: isize,
    taskbar_rect: RectI32,
    at_ms: u64,
}

/// Grouped cache-entry fields written by the cursor fast path or an async UIA
/// lookup. Keeps the write sites and `cache_insert_locked` parameter list readable.
#[derive(Clone, Copy)]
pub(crate) struct CacheWrite {
    pub(crate) hwnd: isize,
    pub(crate) x: i32,
    pub(crate) pid: u32,
    pub(crate) create_time: u64,
    pub(crate) taskbar_hwnd: isize,
    pub(crate) taskbar_rect: RectI32,
}

/// Shared monotonic clock: must match the scheduler's timestamps so cache TTL and
/// async result ordering (`cache_put_lookup_result`) are comparable.
fn now_ms() -> u64 {
    crate::uia_scheduler::monotonic_now_ms()
}

fn trace_path() -> Option<&'static str> {
    static ENV_PATH: OnceLock<Option<String>> = OnceLock::new();
    let env = ENV_PATH
        .get_or_init(|| {
            std::env::var("LUMEN_TRACE_FILE")
                .ok()
                .filter(|s| !s.is_empty())
        })
        .as_deref();
    if env.is_some() {
        return env;
    }
    if DIAGNOSTICS_ENABLED.load(Ordering::Relaxed) {
        static DIAG_PATH: OnceLock<String> = OnceLock::new();
        return Some(DIAG_PATH.get_or_init(diag_trace_path).as_str());
    }
    None
}

pub(crate) fn trace_enabled() -> bool {
    trace_path().is_some()
}

pub(crate) fn trace_append(text: &str) {
    if let Some(p) = trace_path() {
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            let _ = f.write_all(text.as_bytes());
        }
    }
}

fn trace_qpc() -> i64 {
    let mut t = 0i64;
    unsafe {
        windows_sys::Win32::System::Performance::QueryPerformanceCounter(&mut t);
    }
    t
}

fn uia_cache() -> &'static Mutex<HashMap<isize, CacheEntry>> {
    static CACHE: OnceLock<Mutex<HashMap<isize, CacheEntry>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn cache_entry_valid(
    entry: &CacheEntry,
    pid: u32,
    create_time: u64,
    taskbar_hwnd: isize,
    taskbar_rect: RectI32,
    now: u64,
) -> bool {
    entry.pid == pid
        && entry.create_time == create_time
        && entry.taskbar_hwnd == taskbar_hwnd
        && entry.taskbar_rect == taskbar_rect
        && now.saturating_sub(entry.at_ms) <= UIA_CACHE_TTL_MS
}

fn cache_get(
    hwnd: isize,
    pid: u32,
    create_time: u64,
    taskbar_hwnd: isize,
    taskbar_rect: RectI32,
    now: u64,
) -> Option<i32> {
    let mut cache = uia_cache().lock().ok()?;
    let entry = *cache.get(&hwnd)?;
    if !cache_entry_valid(&entry, pid, create_time, taskbar_hwnd, taskbar_rect, now) {
        cache.remove(&hwnd);
        return None;
    }
    Some(entry.x)
}

fn cache_insert_locked(cache: &mut HashMap<isize, CacheEntry>, write: CacheWrite, at_ms: u64) {
    if !cache.contains_key(&write.hwnd) && cache.len() >= UIA_CACHE_MAX {
        if let Some(oldest) = cache.iter().min_by_key(|(_, e)| e.at_ms).map(|(k, _)| *k) {
            cache.remove(&oldest);
        }
    }
    cache.insert(
        write.hwnd,
        CacheEntry {
            x: write.x,
            pid: write.pid,
            create_time: write.create_time,
            taskbar_hwnd: write.taskbar_hwnd,
            taskbar_rect: write.taskbar_rect,
            at_ms,
        },
    );
}

fn cache_put(
    hwnd: isize,
    x: i32,
    pid: u32,
    create_time: u64,
    taskbar_hwnd: isize,
    taskbar_rect: RectI32,
    now: u64,
) {
    if let Ok(mut cache) = uia_cache().lock() {
        cache_insert_locked(
            &mut cache,
            CacheWrite {
                hwnd,
                x,
                pid,
                create_time,
                taskbar_hwnd,
                taskbar_rect,
            },
            now,
        );
    }
}

/// Async helper result insertion used by the UIA supervisor. Never overwrites a cache
/// entry written after the lookup started (e.g. cursor fast path during query).
pub(crate) fn cache_put_lookup_result(
    write: CacheWrite,
    query_started_at_ms: u64,
    completed_at_ms: u64,
) -> bool {
    let Ok(mut cache) = uia_cache().lock() else {
        return false;
    };
    if let Some(existing) = cache.get(&write.hwnd) {
        // Equal timestamps also count as a newer/competing write (e.g. cursor fast path
        // in the same millisecond); never overwrite it with an older async lookup.
        if existing.at_ms >= query_started_at_ms {
            return false;
        }
    }
    cache_insert_locked(&mut cache, write, completed_at_ms);
    true
}

fn target_for(header: &SnapshotHeader) -> Result<(RectI32, i32, i32), String> {
    let tb = win::find_taskbar_for_rect(header.rect).ok_or_else(|| "no taskbar".to_string())?;
    let tb_rect = win::get_window_rect(tb).ok_or_else(|| "no taskbar rect".to_string())?;
    let mon = win::primary_monitor_rect(tb);
    let dpi_scale = (win::get_window_dpi(tb).max(72) as f32) / 96.0;
    let icon_w = (22.0 * dpi_scale).round().max(12.0) as i32;
    let icon_h = (33.0 * dpi_scale).round().max(16.0) as i32;
    let inside_taskbar = header.cursor_x >= tb_rect.left
        && header.cursor_x <= tb_rect.right
        && header.cursor_y >= tb_rect.top
        && header.cursor_y <= tb_rect.bottom;
    let key = header.hwnd as isize;
    let target_hwnd = header.hwnd as usize as HWND;
    if header.target_pid == 0 {
        return Err("target_identity_unavailable".to_string());
    }
    let target_pid = win::get_window_pid(target_hwnd);
    let target_create_time = win::get_process_creation_time(target_pid).unwrap_or(0);
    if target_pid == 0
        || target_pid != header.target_pid
        || target_create_time == 0
        || (header.target_create_time != 0 && target_create_time != header.target_create_time)
    {
        return Err("target_identity_changed".to_string());
    }
    let target_x = if inside_taskbar {
        // Cursor fast path: the click position on the taskbar is the target; remember it.
        cache_put(
            key,
            header.cursor_x,
            target_pid,
            target_create_time,
            tb as isize,
            tb_rect,
            now_ms(),
        );
        header.cursor_x
    } else {
        match cache_get(
            key,
            target_pid,
            target_create_time,
            tb as isize,
            tb_rect,
            now_ms(),
        ) {
            Some(x) => x,
            None => {
                // No reliable target yet: resolve asynchronously via the isolated UIA
                // helper and fail safely. Never guess the taskbar midpoint; handle_event
                // rolls back cloak and transitions and signals `done` via rollback_event.
                crate::uia_scheduler::request_lookup(
                    header.hwnd,
                    tb as usize as u64,
                    tb_rect,
                    header.rect,
                    target_pid,
                    target_create_time,
                );
                return Err("target_unresolved".to_string());
            }
        }
    };
    let tb_cx = tb_rect.center_x();
    let tb_cy = tb_rect.center_y();
    let mon_cx = mon.center_x();
    let mon_cy = mon.center_y();
    let width_is_horizontal = tb_rect.width() >= tb_rect.height();
    let (tx, ty) = if width_is_horizontal {
        if tb_cy >= mon_cy {
            (target_x, tb_rect.top)
        } else {
            (target_x, tb_rect.bottom - icon_h)
        }
    } else if tb_cx >= mon_cx {
        (tb_rect.left, tb_rect.center_y())
    } else {
        (tb_rect.right - icon_w, tb_rect.center_y())
    };
    let target = if width_is_horizontal {
        RectI32::new(tx - icon_w / 2, ty, tx + icon_w / 2, ty + icon_h)
    } else {
        RectI32::new(tx, ty - icon_h / 2, tx + icon_w, ty + icon_h / 2)
    };
    Ok((target, icon_w, icon_h))
}

fn append_metrics(path: &Option<String>, line: &str) {
    if let Some(p) = path {
        let new_file = !std::path::Path::new(p).exists();
        if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(p) {
            if new_file {
                let _ = writeln!(
                    f,
                    "time,seq,kind,hwnd,pid,capture_ms,setup_ms,total_ms,first_frame_ms,frames_req,frames_pres,frames_deg,render_p50,render_p95,render_max,interval_p50,interval_p95,interval_max,dropped,canvas_w,canvas_h,ok,note,steady_n,first_raster_ms,first_submit_ms,first_dwmflush_ms,first_total_ms,steady_raster_p50,steady_raster_p95,steady_raster_max,steady_submit_p50,steady_submit_p95,steady_submit_max,steady_frame_p50,steady_frame_p95,steady_frame_max,steady_int_p50,steady_int_p95,steady_int_max"
                );
            }
            let _ = writeln!(f, "{line}");
        }
    }
}

/// Failure cleanup for an event that will not be rendered: never fakes first_frame success;
/// signals uncloak (and waits boundedly for verified ack/failure) when we_cloaked, resets
/// transition disabling, and signals done so the Hook gate/cleanup sees a failure.
fn rollback_event(hwnd: HWND, pid: u32, seq: u32, we_cloaked: bool) {
    if we_cloaked {
        signal_named_event(&uncloak_event_name(pid, seq));
        let ack = open_named_event(&uncloaked_event_name(pid, seq));
        let fail = open_named_event(&uncloak_failed_event_name(pid, seq));
        let mut handles: Vec<HANDLE> = Vec::with_capacity(2);
        if !ack.is_null() {
            handles.push(ack);
        }
        if !fail.is_null() {
            handles.push(fail);
        }
        unsafe {
            if !handles.is_empty() {
                let _ = WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, 250);
            }
            for h in handles {
                CloseHandle(h);
            }
        }
    }
    if !hwnd.is_null() && win::is_window(hwnd) {
        win::set_transitions_disabled(hwnd, false);
    }
    signal_named_event(&done_event_name(pid, seq));
}

/// Signals the daemon worker-busy event for the whole duration of one handle_event call.
struct WorkerGuard {
    handle: isize,
}
impl WorkerGuard {
    fn enter() -> Self {
        let handle = WORKER_BUSY.load(Ordering::SeqCst);
        if handle != 0 {
            unsafe {
                SetEvent(handle as HANDLE);
            }
        }
        Self { handle }
    }
}
impl Drop for WorkerGuard {
    fn drop(&mut self) {
        if self.handle != 0 {
            unsafe {
                ResetEvent(self.handle as HANDLE);
            }
        }
    }
}

fn handle_event(
    pid: u32,
    seq: u32,
    queued_at: Instant,
    cfg: &DaemonConfig,
    cache: &mut Option<SnapshotCache>,
) {
    let _worker = WorkerGuard::enter();
    let t_event = Instant::now();
    let queued_ms = queued_at.elapsed().as_secs_f64() * 1000.0;
    let tracing = trace_enabled();
    let t4 = if tracing { trace_qpc() } else { 0 };
    let now_iso = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let (mut header, mut mapped, ev) = match open_snapshot(pid, seq) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("[worker] open_snapshot({pid},{seq}) failed: {e}");
            // Without a readable header we cannot know the direction; signal every Hook wait
            // so cleanup immediately restores transitions / clears cloak instead of timing out.
            release_hook_events_on_failure(pid, seq);
            if tracing {
                trace_append(&format!(
                    "DEVENT seq={seq} pid={pid} dir=unknown t4={t4} t4b=0 err=open_snapshot\n"
                ));
            }
            append_metrics(
                &cfg.metrics_path,
                &format!("{now_iso},{seq},0,0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,{e}"),
            );
            return;
        }
    };
    let t4b = if tracing { trace_qpc() } else { 0 };
    // Signal that the snapshot section has been opened/mapped (Hook can close its handle;
    // our mapped view keeps the section object alive).
    signal_named_event(&mapped_event_name(pid, seq));
    let is_restore = ev.kind == EVENT_KIND_RESTORE_BEGIN;
    let is_maximize = ev.kind == EVENT_KIND_MAXIMIZE_BEGIN;
    let is_unmaximize = ev.kind == EVENT_KIND_UNMAXIMIZE_BEGIN;
    let is_zoom = is_maximize || is_unmaximize;
    let dir_label = if is_restore {
        "restore"
    } else if is_maximize {
        "maximize"
    } else if is_unmaximize {
        "unmaximize"
    } else {
        "minimize"
    };
    let we_cloaked = (ev.flags & FLAG_WE_CLOAKED) != 0;
    let caller_pid = pid;
    let target_pid = if header.target_pid != 0 {
        header.target_pid
    } else {
        win::get_window_pid(header.hwnd as HWND)
    };
    let target_hwnd = header.hwnd;
    let snapshot_sequence = seq;
    // A restore consumes the cached minimize snapshot no matter how it ends: after restore
    // the window content may change, so the old minimized pixels must never be reused.
    let mut restore_cache: Option<SnapshotCache> = if is_restore { cache.take() } else { None };
    let hwnd = header.hwnd as HWND;
    if hwnd.is_null() || !win::is_window(hwnd) {
        eprintln!("[worker] invalid hwnd {:#x} seq={seq}", header.hwnd);
        if tracing {
            trace_append(&format!(
                "DEVENT seq={seq} pid={pid} dir=unknown t4={t4} t4b={t4b} err=invalid_hwnd\n"
            ));
        }
        release_hook_events_on_failure(pid, seq);
        append_metrics(
            &cfg.metrics_path,
            &format!(
                "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,invalid_hwnd",
                header.event_kind
            ),
        );
        return;
    }
    let ff_event = EventGuard::open(&first_frame_event_name(pid, seq));
    if !ANIMATION_ENABLED.load(Ordering::SeqCst) {
        if tracing {
            trace_append(&format!(
                "DEVENT seq={seq} pid={pid} dir={} t4={t4} t4b={t4b} err=animation_paused\n",
                dir_label
            ));
        }
        rollback_event(hwnd, pid, seq, we_cloaked);
        println!(
            "SKIP seq={seq} kind={} hwnd=0x{:X} pid={pid} reason=animation_paused",
            dir_label, hwnd as usize
        );
        let _ = std::io::stdout().flush();
        append_metrics(
            &cfg.metrics_path,
            &format!(
                "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,animation_paused",
                ev.kind
            ),
        );
        return;
    }
    if !is_zoom {
        if let Some(reason) = scene_pause_reason_for_target(hwnd) {
            if tracing {
                trace_append(&format!(
                    "DEVENT seq={seq} pid={pid} dir={} t4={t4} t4b={t4b} err={reason}\n",
                    dir_label
                ));
            }
            rollback_event(hwnd, pid, seq, we_cloaked);
            println!(
                "SKIP seq={seq} kind={} hwnd=0x{:X} pid={pid} reason={reason}",
                dir_label, hwnd as usize
            );
            let _ = std::io::stdout().flush();
            append_metrics(
                &cfg.metrics_path,
                &format!(
                    "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,{reason}",
                    ev.kind
                ),
            );
            return;
        }
    }
    let invalidated = if is_zoom {
        false
    } else {
        cache_invalidated(header.hwnd, target_pid, header.window_generation)
    };
    if invalidated {
        *cache = None;
        restore_cache = None;
    }
    // Cross-process restore/minimize requested cancellation for this target; never play a
    // queued Ghost after the native operation already handled the window.
    if consume_pending_cancel(header.hwnd, target_pid, header.window_generation, seq) {
        if tracing {
            trace_append(&format!(
                "DEVENT seq={seq} pid={pid} dir={} t4={t4} t4b={t4b} t_cap0=0 t_cap1=0 err=cancelled_before_render\n",
                dir_label
            ));
        }
        rollback_event(hwnd, pid, seq, we_cloaked);
        println!(
            "SKIP seq={seq} kind={} hwnd=0x{:X} pid={pid} reason=cancelled_before_render",
            dir_label, hwnd as usize
        );
        let _ = std::io::stdout().flush();
        append_metrics(
            &cfg.metrics_path,
            &format!(
                "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,cancelled_before_render",
                ev.kind
            ),
        );
        return;
    }

    // Stale queued event (worker was busy with another animation): do not play a late ghost.
    // Release Hook waits, restore cloak/transitions, and let native window state stand.
    if queued_ms > STALE_QUEUE_MS {
        if !is_restore && !is_zoom {
            store_minimize_cache(cache, &header, mapped.take());
        }
        rollback_event(hwnd, pid, seq, we_cloaked);
        println!(
            "SKIP seq={seq} kind={} hwnd=0x{:X} pid={pid} reason=stale_queue queue_ms={queued_ms:.1}",
            dir_label,
            hwnd as usize
        );
        let _ = std::io::stdout().flush();
        append_metrics(
            &cfg.metrics_path,
            &format!(
                "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,skip_stale",
                ev.kind
            ),
        );
        return;
    }

    // Test-only: delay after stale validation / snapshot mapping, before capture and render.
    // This exercises the Hook gate timeout + cancel path without turning the event into a stale
    // queue skip.
    let injected_delay = test_daemon_delay_ms();
    if injected_delay > 0 {
        std::thread::sleep(Duration::from_millis(injected_delay));
    }

    let mut capture_ms = 0.0f64;
    let mut t_cap0 = 0i64;
    let mut t_cap1 = 0i64;
    let mut zoom_target_rect = RectI32::default();
    if is_zoom {
        // The Hook already maximized/restored the window while cloaked.
        zoom_target_rect = win::get_extended_frame_rect(hwnd).unwrap_or(header.rect);
    } else if is_restore {
        // For restore the Hook has already restored the target while cloaked (or app-cloaked).
        // ShowWindowAsync may still be queued in the target thread; wait briefly for non-iconic,
        // then refresh the physical rects (used by target_for and cache validation).
        let wait_t0 = Instant::now();
        while win::is_window_iconic(hwnd) && wait_t0.elapsed().as_millis() < 300 {
            std::thread::sleep(Duration::from_millis(3));
        }
        if let Some(ext) = win::get_extended_frame_rect(hwnd) {
            header.rect = ext;
        }
        if let Some(raw) = win::get_window_rect(hwnd) {
            header.raw_rect = raw;
        }
    } else {
        let valid_dims = header.width > 0 && header.height > 0 && mapped.is_some();
        if !header.rect.is_valid() || !valid_dims {
            eprintln!("[worker] empty snapshot for seq={seq}");
            if tracing {
                trace_append(&format!(
                    "DEVENT seq={seq} pid={pid} dir=minimize t4={t4} t4b={t4b} t_cap0={t_cap0} t_cap1={t_cap1} err=empty_snapshot\n"
                ));
            }
            *cache = None;
            rollback_event(hwnd, pid, seq, we_cloaked);
            append_metrics(
                &cfg.metrics_path,
                &format!(
                    "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,empty_snapshot",
                    ev.kind
                ),
            );
            return;
        }
    }

    let (target_rect, _tw, _th) = if is_zoom {
        (zoom_target_rect, 0, 0)
    } else {
        match target_for(&header) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("[worker] target_for failed: {e}");
                if tracing {
                    trace_append(&format!(
                        "DEVENT seq={seq} pid={pid} dir={} t4={t4} t4b={t4b} t_cap0={t_cap0} t_cap1={t_cap1} err=target_for:{e}\n",
                        dir_label
                    ));
                }
                if !is_restore {
                    store_minimize_cache(cache, &header, mapped.take());
                }
                rollback_event(hwnd, pid, seq, we_cloaked);
                append_metrics(
                    &cfg.metrics_path,
                    &format!(
                        "{now_iso},{seq},{},0,{pid},{capture_ms:.2},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,target_fail:{e}",
                        ev.kind
                    ),
                );
                return;
            }
        }
    };
    let t_tgt = if tracing { trace_qpc() } else { 0 };

    let mut cache_hit = false;
    let mut cache_miss_reason: &'static str = if is_zoom {
        "n/a_zoom"
    } else if is_restore {
        if invalidated {
            "cache_invalidated"
        } else {
            "no_cache"
        }
    } else {
        "n/a_minimize"
    };
    let mut src_w = header.width;
    let mut src_h = header.height;
    let mut src_stride = header.stride;
    let mut src_rect = header.rect;
    let backing: SourceBacking;
    if is_zoom {
        cache_miss_reason = "n/a_zoom";
        let tc = Instant::now();
        t_cap0 = if tracing { trace_qpc() } else { 0 };
        match capture::capture_window_auto(hwnd) {
            Ok(snap) => {
                t_cap1 = if tracing { trace_qpc() } else { 0 };
                capture_ms = tc.elapsed().as_secs_f64() * 1000.0;
                src_w = snap.width;
                src_h = snap.height;
                src_stride = snap.stride;
                // Keep src_rect = header.rect (pre-operation rect): the captured current
                // content is drawn scaled into the old rect and zoomed to the new target.
                backing = SourceBacking::Owned(Some(snap));
            }
            Err(e) => {
                t_cap1 = if tracing { trace_qpc() } else { 0 };
                if tracing {
                    trace_append(&format!(
                        "DEVENT seq={seq} pid={pid} dir={dir_label} t4={t4} t4b={t4b} t_cap0={t_cap0} t_cap1={t_cap1} err=capture\n"
                    ));
                }
                eprintln!("[worker] zoom capture error: {e}");
                rollback_event(hwnd, pid, seq, we_cloaked);
                append_metrics(
                    &cfg.metrics_path,
                    &format!(
                        "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,capture_fail:{e}",
                        ev.kind
                    ),
                );
                return;
            }
        }
    } else if is_restore {
        let miss_reason = if invalidated {
            "cache_invalidated"
        } else {
            restore_cache
                .as_ref()
                .map(|c| cache_match_reason(c, &header, hwnd))
                .unwrap_or("no_cache")
        };
        let hit = miss_reason == "hit";
        if hit {
            cache_hit = true;
            cache_miss_reason = "none";
            if let Some(c) = restore_cache.as_ref() {
                src_w = c.width;
                src_h = c.height;
                src_stride = c.stride;
                src_rect = c.rect;
            }
            backing = SourceBacking::Cached(restore_cache.take());
        } else {
            cache_miss_reason = miss_reason;
            // Cache miss/expired/mismatched (e.g., window was minimized before the daemon or
            // cache TTL passed): fall back to a fresh PrintWindow capture.
            drop(restore_cache.take());
            let tc = Instant::now();
            t_cap0 = if tracing { trace_qpc() } else { 0 };
            match capture::capture_window_auto(hwnd) {
                Ok(snap) => {
                    t_cap1 = if tracing { trace_qpc() } else { 0 };
                    capture_ms = tc.elapsed().as_secs_f64() * 1000.0;
                    src_w = snap.width;
                    src_h = snap.height;
                    src_stride = snap.stride;
                    src_rect = snap.rect;
                    backing = SourceBacking::Owned(Some(snap));
                }
                Err(e) => {
                    t_cap1 = if tracing { trace_qpc() } else { 0 };
                    if tracing {
                        trace_append(&format!(
                            "DEVENT seq={seq} pid={pid} dir=restore t4={t4} t4b={t4b} t_cap0={t_cap0} t_cap1={t_cap1} err=capture\n"
                        ));
                    }
                    eprintln!("[worker] restore capture error: {e}");
                    rollback_event(hwnd, pid, seq, we_cloaked);
                    append_metrics(
                        &cfg.metrics_path,
                        &format!(
                            "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,capture_fail:{e}",
                            ev.kind
                        ),
                    );
                    return;
                }
            }
        }
    } else {
        backing = SourceBacking::Mapped(mapped.take());
    }
    let src_bytes = backing.pixels();
    if !src_rect.is_valid()
        || src_w == 0
        || src_h == 0
        || src_bytes.len() < (src_stride as usize).saturating_mul(src_h as usize)
    {
        eprintln!("[worker] empty source for seq={seq}");
        if tracing {
            trace_append(&format!(
                "DEVENT seq={seq} pid={pid} dir={} t4={t4} t4b={t4b} t_cap0={t_cap0} t_cap1={t_cap1} err=empty_source\n",
                dir_label
            ));
        }
        if !is_restore && !is_zoom {
            if let SourceBacking::Mapped(m) = backing {
                store_minimize_cache(cache, &header, m);
            }
        }
        rollback_event(hwnd, pid, seq, we_cloaked);
        append_metrics(
            &cfg.metrics_path,
            &format!(
                "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,empty_snapshot",
                ev.kind
            ),
        );
        return;
    }
    let mon_union = win::monitor_union_for_rect(src_rect);
    let done_ev = EventGuard::open(&done_event_name(pid, seq));
    let uncloak_ev = EventGuard::open(&uncloak_event_name(pid, seq));
    let uncloaked_ev = EventGuard::open(&uncloaked_event_name(pid, seq));
    let uncloak_failed_ev = EventGuard::open(&uncloak_failed_event_name(pid, seq));
    let cancel_ev = EventGuard::open(&cancel_event_name(pid, seq));
    let capture_ready_ev = if is_restore {
        EventGuard(std::ptr::null_mut())
    } else {
        EventGuard::open(&capture_ready_event_name(pid, seq))
    };
    if !is_restore && capture_ready_ev.0.is_null() {
        eprintln!("[worker] missing capture_ready event seq={seq}");
        if tracing {
            trace_append(&format!(
                "DEVENT seq={seq} pid={pid} dir=minimize t4={t4} t4b={t4b} t_cap0={t_cap0} t_cap1={t_cap1} err=missing_capture_ready\n"
            ));
        }
        rollback_event(hwnd, pid, seq, we_cloaked);
        append_metrics(
            &cfg.metrics_path,
            &format!(
                "{now_iso},{seq},{},0,{pid},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,missing_capture_ready",
                ev.kind
            ),
        );
        return;
    }
    let source = FrameSource {
        width: src_w,
        height: src_h,
        stride: src_stride,
        pixels: backing.pixels(),
        rect: src_rect,
    };
    let opts = RenderOptions {
        hwnd,
        target_rect,
        is_restore,
        is_zoom,
        cloaked_teardown: is_restore || is_zoom,
        dir_name: dir_label,
        we_cloaked,
        duration_ms: DURATION_MS.load(Ordering::Relaxed) as f64,
        tile_count: cfg.tiles,
        dpi_scale: header.dpi.max(72) as f32 / 96.0,
        monitor_union: mon_union,
        restore_transitions: true,
        seq,
        source_pid: pid,
        target_pid,
        target_create_time: header.target_create_time,
        window_generation: header.window_generation,
        first_frame_event: ff_event.as_opt(),
        done_event: done_ev.as_opt(),
        uncloak_event: uncloak_ev.as_opt(),
        uncloaked_event: uncloaked_ev.as_opt(),
        uncloak_failed_event: uncloak_failed_ev.as_opt(),
        cancel_event: cancel_ev.as_opt(),
        capture_ready_event: capture_ready_ev.as_opt(),
    };
    let t_rcall = if tracing { trace_qpc() } else { 0 };
    if tracing {
        trace_append(&format!(
            "DEVENT seq={seq} caller_pid={caller_pid} target_pid={target_pid} target_hwnd=0x{target_hwnd:X} snapshot_sequence={snapshot_sequence} pid={pid} dir={} t4={t4} t4b={t4b} t_cap0={t_cap0} t_cap1={t_cap1} t_tgt={t_tgt} t_rcall={t_rcall} cache_hit={} cache_miss_reason={} capture_ms={capture_ms:.2}\n",
            dir_label,
            if cache_hit { 1 } else { 0 },
            cache_miss_reason
        ));
    }
    let res = render::render_genie(&source, &opts);
    match backing {
        SourceBacking::Mapped(m) => {
            if !is_restore {
                store_minimize_cache(cache, &header, m);
            }
        }
        SourceBacking::Cached(c) => drop(c),
        SourceBacking::Owned(s) => drop(s),
    }
    let t_ret = if tracing { trace_qpc() } else { 0 };
    if tracing {
        trace_append(&format!(
            "DTAIL seq={seq} pid={pid} dir={} t_render_return={t_ret} ok={}\n",
            dir_label,
            res.is_ok()
        ));
    }
    let worker_total = t_event.elapsed().as_secs_f64() * 1000.0;
    match res {
        Ok(m) => {
            println!(
                "ANIM seq={seq} kind={} hwnd=0x{:X} pid={pid} target_x={} win={:?} target={:?} worker_total_ms={worker_total:.2} capture_ms={capture_ms:.2} setup_ms={:.2} first_frame_ms={:.2} total_ms={:.2} frames={}/{} deg={} render_p50={:.2} render_p95={:.2} render_max={:.2} int_p50={:.2} int_p95={:.2} int_max={:.2} dropped={} canvas={}x{} steady_n={} first_raster={:.2} first_submit={:.2} first_dwmflush={:.2} first_total={:.2} steady_raster_p50={:.2} steady_raster_p95={:.2} steady_raster_max={:.2} steady_submit_p50={:.2} steady_submit_p95={:.2} steady_submit_max={:.2} steady_frame_p50={:.2} steady_frame_p95={:.2} steady_frame_max={:.2} steady_int_p50={:.2} steady_int_p95={:.2} steady_int_max={:.2} caller_pid={} target_pid={} target_hwnd=0x{:X} snapshot_sequence={} cache_hit={} cache_miss_reason={} cancelled={} presented={}",
                dir_label,
                header.hwnd,
                target_rect.center_x(),
                src_rect,
                target_rect,
                m.setup_ms,
                m.first_frame_ms,
                m.total_ms,
                m.frames_presented,
                m.frames_requested,
                m.degenerate_frames,
                m.render_ms_p50,
                m.render_ms_p95,
                m.render_ms_max,
                m.interval_ms_p50,
                m.interval_ms_p95,
                m.interval_ms_max,
                m.dropped_frames,
                m.canvas_w,
                m.canvas_h,
                m.steady_frames,
                m.first_frame_raster_ms,
                m.first_frame_submit_ms,
                m.first_frame_dwmflush_ms,
                m.first_frame_total_ms,
                m.steady_raster_ms_p50,
                m.steady_raster_ms_p95,
                m.steady_raster_ms_max,
                m.steady_submit_ms_p50,
                m.steady_submit_ms_p95,
                m.steady_submit_ms_max,
                m.steady_frame_total_ms_p50,
                m.steady_frame_total_ms_p95,
                m.steady_frame_total_ms_max,
                m.steady_interval_ms_p50,
                m.steady_interval_ms_p95,
                m.steady_interval_ms_max,
                caller_pid,
                target_pid,
                target_hwnd,
                snapshot_sequence,
                if cache_hit { 1 } else { 0 },
                cache_miss_reason,
                if m.cancelled { 1 } else { 0 },
                if m.first_frame_presented { 1 } else { 0 }
            );
            append_metrics(
                &cfg.metrics_path,
                &format!(
                    "{now_iso},{seq},{},{},{pid},{capture_ms:.2},{:.2},{:.2},{:.2},{},{},{},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{},{},{},1,worker_total={worker_total:.2},cache_hit={},cancelled={},{},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2},{:.2}",
                    if is_restore { 2 } else { 1 },
                    header.hwnd,
                    m.setup_ms,
                    m.total_ms,
                    m.first_frame_ms,
                    m.frames_requested,
                    m.frames_presented,
                    m.degenerate_frames,
                    m.render_ms_p50,
                    m.render_ms_p95,
                    m.render_ms_max,
                    m.interval_ms_p50,
                    m.interval_ms_p95,
                    m.interval_ms_max,
                    m.dropped_frames,
                    m.canvas_w,
                    m.canvas_h,
                    m.steady_frames,
                    if cache_hit { 1 } else { 0 },
                    if m.cancelled { 1 } else { 0 },
                    m.first_frame_raster_ms,
                    m.first_frame_submit_ms,
                    m.first_frame_dwmflush_ms,
                    m.first_frame_total_ms,
                    m.steady_raster_ms_p50,
                    m.steady_raster_ms_p95,
                    m.steady_raster_ms_max,
                    m.steady_submit_ms_p50,
                    m.steady_submit_ms_p95,
                    m.steady_submit_ms_max,
                    m.steady_frame_total_ms_p50,
                    m.steady_frame_total_ms_p95,
                    m.steady_frame_total_ms_max,
                    m.steady_interval_ms_p50,
                    m.steady_interval_ms_p95,
                    m.steady_interval_ms_max
                ),
            );
        }
        Err(e) => {
            eprintln!("[worker] render error seq={seq}: {e}");
            if tracing {
                trace_append(&format!(
                    "DRENDER_ERR seq={seq} pid={pid} dir={} err={e}\n",
                    dir_label
                ));
            }
            rollback_event(hwnd, pid, seq, we_cloaked);
            append_metrics(
                &cfg.metrics_path,
                &format!(
                    "{now_iso},{seq},{},0,{pid},{capture_ms:.2},0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,0,render_fail:{e}",
                    ev.kind
                ),
            );
        }
    }
}

pub fn run_daemon(cfg: DaemonConfig) -> Result<(), String> {
    win::enable_per_monitor_dpi();
    let settings = load_settings(cfg.duration_ms.round() as u32);
    apply_settings(&settings);
    let (class_name, title_name) = daemon_window_names();
    let suffix = class_name
        .strip_prefix(DAEMON_CLASS)
        .unwrap_or("")
        .to_string();
    if DIAGNOSTICS_ENABLED.load(Ordering::SeqCst) {
        if let Some(p) = trace_path() {
            if let Some(parent) = std::path::Path::new(p).parent() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
    }
    // Shared control block: lightweight runtime fallback switches read by injected Hooks.
    let control_name = control_section_name(&suffix);
    let control_w = wide(&control_name);
    let control_map = unsafe {
        CreateFileMappingW(
            INVALID_HANDLE_VALUE,
            std::ptr::null(),
            PAGE_READWRITE,
            0,
            ControlBlock::SIZE as u32,
            control_w.as_ptr(),
        )
    };
    if !control_map.is_null() {
        let view =
            unsafe { MapViewOfFile(control_map, FILE_MAP_ALL_ACCESS, 0, 0, ControlBlock::SIZE) };
        if !view.Value.is_null() {
            write_control_block(view.Value as *mut ControlBlock);
            CONTROL_VIEW.store(view.Value as isize, Ordering::SeqCst);
            CONTROL_MAP_HANDLE.store(control_map as isize, Ordering::SeqCst);
        } else {
            eprintln!("CONTROL_MAP_FAIL");
            unsafe {
                CloseHandle(control_map);
            }
        }
    } else {
        eprintln!("CONTROL_CREATE_FAIL");
    }
    refresh_auto_pause();
    let (tx, rx) = mpsc::channel::<QueuedEvent>();
    EVENT_SENDER
        .set(Mutex::new(Some(tx)))
        .map_err(|_| "EVENT_SENDER already set".to_string())?;

    // Manual-reset busy event read by the Hook: signaled while the single animation worker
    // is handling an event so another window's minimize skips the bounded first-frame gate.
    let busy_w = wide(ANIM_BUSY_EVENT_NAME);
    let busy_handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, busy_w.as_ptr()) };
    if busy_handle.is_null() {
        eprintln!("BUSY_EVENT_FAIL");
    } else {
        BUSY_EVENT.store(busy_handle as isize, Ordering::SeqCst);
    }
    let worker_w = wide(WORKER_BUSY_EVENT_NAME);
    let worker_handle = unsafe { CreateEventW(std::ptr::null(), 1, 0, worker_w.as_ptr()) };
    if worker_handle.is_null() {
        eprintln!("WORKER_EVENT_FAIL");
    } else {
        WORKER_BUSY.store(worker_handle as isize, Ordering::SeqCst);
    }

    // Spawn worker thread that owns all animations sequentially and the restore snapshot cache.
    let cfg_arc = Arc::new(cfg);
    let cfg_worker = Arc::clone(&cfg_arc);
    std::thread::Builder::new()
        .name("lumen-anim-worker".into())
        .spawn(move || {
            let mut cache: Option<SnapshotCache> = None;
            loop {
                match rx.recv_timeout(Duration::from_secs(10)) {
                    Ok(ev) => {
                        if ev.pid == 0 && ev.seq == 0 {
                            cache = None;
                            continue;
                        }
                        handle_event(ev.pid, ev.seq, ev.queued_at, &cfg_worker, &mut cache)
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {
                        let expired = cache.as_ref().is_some_and(|c| {
                            c.cached_at.elapsed() > snapshot_cache_ttl()
                                || cache_invalidated(c.hwnd, c.target_pid, c.window_generation)
                        });
                        if expired {
                            cache = None;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
        })
        .map_err(|e| format!("spawn worker failed: {e}"))?;

    let hook_msg = unsafe { RegisterWindowMessageW(wide("LumenDockHookEvent").as_ptr()) };
    HOOK_EVENT_MSG.store(hook_msg, Ordering::Relaxed);
    let cancel_msg = unsafe { RegisterWindowMessageW(wide(CANCEL_MSG_NAME).as_ptr()) };
    CANCEL_EVENT_MSG.store(cancel_msg, Ordering::Relaxed);
    let cancel_ghost_msg = unsafe { RegisterWindowMessageW(wide(CANCEL_GHOST_MSG_NAME).as_ptr()) };
    CANCEL_GHOST_EVENT_MSG.store(cancel_ghost_msg, Ordering::Relaxed);

    let class_w = wide(&class_name);
    let title_w = wide(&title_name);
    let hinst =
        unsafe { windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(std::ptr::null()) };
    // Tray/window icon embedded from `assets/logo/genie-tray.ico` by `build.rs` (resource ID 2).
    let hicon = unsafe { LoadIconW(hinst, tray_icon_resource_name()) };
    let wc = WNDCLASSW {
        style: 0,
        lpfnWndProc: Some(daemon_wndproc),
        cbClsExtra: 0,
        cbWndExtra: 0,
        hInstance: hinst,
        hIcon: hicon,
        hCursor: std::ptr::null_mut(),
        hbrBackground: std::ptr::null_mut(),
        lpszMenuName: std::ptr::null(),
        lpszClassName: class_w.as_ptr(),
    };
    unsafe {
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE,
            class_w.as_ptr(),
            title_w.as_ptr(),
            WS_POPUP,
            0,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            hinst,
            std::ptr::null(),
        );
        if hwnd.is_null() {
            return Err(format!(
                "CreateWindowExW daemon failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        println!(
            "DAEMON_READY hwnd=0x{:X} pid={} msg={} hook_msg={}",
            hwnd as usize,
            std::process::id(),
            hook_msg,
            hook_msg
        );
        diag_line(&format!(
            "DAEMON_READY hwnd=0x{:X} pid={} msg={} hook_msg={} cancel_msg={}",
            hwnd as usize,
            std::process::id(),
            hook_msg,
            hook_msg,
            cancel_msg
        ));
        let _ = std::io::stdout().flush();
        // Wake any Hook processes already waiting for a daemon window (event-driven reconnect).
        {
            let ready_name = daemon_ready_event_name(&suffix);
            let ready_w = wide(&ready_name);
            let ready_ev = CreateEventW(std::ptr::null(), 1, 0, ready_w.as_ptr());
            if !ready_ev.is_null() {
                ResetEvent(ready_ev);
                SetEvent(ready_ev);
                CloseHandle(ready_ev);
            }
        }

        // System tray icon (right-click for Exit); TaskbarCreated restores it
        // after an Explorer restart.
        let taskbar_created = RegisterWindowMessageW(wide("TaskbarCreated").as_ptr());
        TASKBAR_CREATED_MSG.store(taskbar_created, Ordering::Relaxed);
        if tray_add(hwnd) {
            println!("TRAY_ICON_OK");
            diag_line("TRAY_ICON_OK");
        } else {
            eprintln!("TRAY_ICON_FAIL");
            diag_line("TRAY_ICON_FAIL");
        }
        let _ = std::io::stdout().flush();

        // Optional injections (after the message window exists so the hook DLL can FindWindow).
        let dll = cfg_arc.hook_dll.clone().unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| {
                    p.parent()
                        .map(|d| d.join("lumen_hook.dll").to_string_lossy().to_string())
                })
                .unwrap_or_else(|| "lumen_hook.dll".to_string())
        });
        INJECT_EXPLORER_ENABLED.store(cfg_arc.inject_explorer, Ordering::SeqCst);
        if cfg_arc.inject_explorer {
            if let Some(pid) = win::find_explorer_pid() {
                match win::inject_dll(pid, &dll) {
                    Ok(()) => {
                        println!("INJECTED explorer pid={pid} dll={dll}");
                        diag_line(&format!("INJECTED_EXPLORER ok=1 pid={pid}"));
                    }
                    Err(e) => {
                        eprintln!("INJECT_FAIL explorer pid={pid}: {e}");
                        diag_line(&format!("INJECTED_EXPLORER ok=0 pid={pid} err={e}"));
                    }
                }
            } else {
                eprintln!("INJECT_FAIL explorer not found");
                diag_line("INJECTED_EXPLORER ok=0 pid=0 err=not_found");
            }
        }
        for pid in &cfg_arc.inject_pids {
            match win::inject_dll(*pid, &dll) {
                Ok(()) => {
                    println!("INJECTED pid={pid} dll={dll}");
                    diag_line(&format!("INJECTED_APP ok=1 pid={pid}"));
                }
                Err(e) => {
                    eprintln!("INJECT_FAIL pid={pid}: {e}");
                    diag_line(&format!("INJECTED_APP ok=0 pid={pid} err={e}"));
                }
            }
        }

        // Optional automatic injection: inject the Hook DLL into the foreground
        // app (and every app that becomes foreground) plus pre-warm its UIA
        // taskbar target cache. Event-driven via WinEvent; no polling.
        let mut auto_inject_hook: HWINEVENTHOOK = std::ptr::null_mut();
        if cfg_arc.auto_inject {
            if let Some(tx) = spawn_auto_inject_worker(dll.clone()) {
                let _ = AUTO_INJECT_TX.set(Mutex::new(Some(tx)));
                auto_inject_hook = SetWinEventHook(
                    EVENT_SYSTEM_FOREGROUND,
                    EVENT_SYSTEM_FOREGROUND,
                    std::ptr::null_mut(),
                    Some(foreground_event_proc),
                    0,
                    0,
                    WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
                );
                if auto_inject_hook.is_null() {
                    eprintln!("AUTO_INJECT_HOOK_FAIL");
                    diag_line("AUTO_INJECT_READY ok=0");
                } else {
                    println!("AUTO_INJECT_READY");
                    diag_line("AUTO_INJECT_READY ok=1");
                    let fg = win::get_foreground_window();
                    if !fg.is_null() {
                        send_auto_task(fg as isize, true);
                    }
                }
            } else {
                eprintln!("AUTO_INJECT_WORKER_FAIL");
                diag_line("AUTO_INJECT_READY ok=0");
            }
        }
        remember_foreground_exe(win::get_foreground_window());
        let _ = std::io::stdout().flush();

        let mut msg: MSG = std::mem::zeroed();
        while GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) > 0 {
            TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        if !auto_inject_hook.is_null() {
            UnhookWinEvent(auto_inject_hook);
        }
        tray_remove(hwnd);
        let control_view = CONTROL_VIEW.swap(0, Ordering::SeqCst);
        if control_view != 0 {
            UnmapViewOfFile(MEMORY_MAPPED_VIEW_ADDRESS {
                Value: control_view as *mut core::ffi::c_void,
            });
        }
        let control_map = CONTROL_MAP_HANDLE.swap(0, Ordering::SeqCst);
        if control_map != 0 {
            CloseHandle(control_map as HANDLE);
        }
    }
    crate::uia_scheduler::shutdown();
    Ok(())
}

pub fn cmd_probe() -> Result<(), String> {
    win::enable_per_monitor_dpi();
    let vs = win::virtual_screen_rect();
    println!("virtual_screen={:?}", vs);
    if let Some(tb) = win::find_taskbar() {
        let rc = win::get_window_rect(tb);
        let (pid, tid) = win::get_window_pid_tid(tb);
        println!(
            "taskbar=0x{:X} pid={pid} tid={tid} class={} rect={:?}",
            tb as usize,
            win::get_window_class(tb),
            rc
        );
    } else {
        println!("taskbar=NOT_FOUND");
    }
    for sec in win::find_secondary_taskbars() {
        let rc = win::get_window_rect(sec);
        let (pid, tid) = win::get_window_pid_tid(sec);
        println!(
            "secondary_taskbar=0x{:X} pid={pid} tid={tid} rect={:?}",
            sec as usize, rc
        );
    }
    let (cx, cy) = win::get_cursor_pos();
    println!(
        "cursor=({cx},{cy}) refresh_hz={:.2}",
        win::composition_refresh_hz()
    );
    if !win::get_foreground_window().is_null() {
        let fg = win::get_foreground_window();
        let (pid, tid) = win::get_window_pid_tid(fg);
        println!(
            "foreground=0x{:X} pid={pid} tid={tid} class={} title={:?} rect={:?} dpi={}",
            fg as usize,
            win::get_window_class(fg),
            win::get_window_title(fg),
            win::get_window_rect(fg),
            win::get_window_dpi(fg)
        );
    }
    if let Some(pid) = win::find_explorer_pid() {
        println!("explorer_pid={pid} path={:?}", win::process_image_path(pid));
    }
    // OS version via RtlGetVersion. Safety: `ntdll` and the resolved `RtlGetVersion`
    // pointer are validated before the transmuted call; the `OsVer` buffer is
    // zero-initialized and sized by the struct definition.
    unsafe {
        let ntdll =
            windows_sys::Win32::System::LibraryLoader::GetModuleHandleW(wide("ntdll.dll").as_ptr());
        if !ntdll.is_null() {
            if let Some(p) = windows_sys::Win32::System::LibraryLoader::GetProcAddress(
                ntdll,
                c"RtlGetVersion".as_ptr() as *const u8,
            ) {
                #[repr(C)]
                struct OsVer {
                    size: u32,
                    major: u32,
                    minor: u32,
                    build: u32,
                    platform: u32,
                    csd: [u16; 128],
                }
                let mut v: OsVer = std::mem::zeroed();
                v.size = std::mem::size_of::<OsVer>() as u32;
                let f: unsafe extern "system" fn(*mut OsVer) -> i32 = std::mem::transmute(p);
                let st = f(&mut v);
                println!(
                    "os_version major={} minor={} build={} status={st}",
                    v.major, v.minor, v.build
                );
            }
        }
    }
    Ok(())
}

pub fn cmd_inject(
    pid: Option<u32>,
    explorer: bool,
    foreground: bool,
    dll: &str,
) -> Result<(), String> {
    if explorer {
        let p = win::find_explorer_pid().ok_or_else(|| "explorer not found".to_string())?;
        win::inject_dll(p, dll)?;
        println!("INJECTED explorer pid={p}");
    }
    if foreground {
        let fg = win::get_foreground_window();
        let p = win::get_window_pid(fg);
        win::inject_dll(p, dll)?;
        println!("INJECTED foreground pid={p} hwnd=0x{:X}", fg as usize);
    }
    if let Some(p) = pid {
        win::inject_dll(p, dll)?;
        println!("INJECTED pid={p}");
    }
    Ok(())
}

fn hwnd_from_args(
    hwnd_hex: Option<&str>,
    title: Option<&str>,
    class: Option<&str>,
) -> Result<HWND, String> {
    if let Some(h) = hwnd_hex {
        let h = h.trim();
        let val = if let Some(rest) = h.strip_prefix("0x").or_else(|| h.strip_prefix("0X")) {
            usize::from_str_radix(rest, 16)
        } else {
            h.parse::<usize>()
        }
        .map_err(|e| format!("bad hwnd: {e}"))?;
        let hwnd = val as HWND;
        if hwnd.is_null() || !win::is_window(hwnd) {
            return Err("hwnd invalid".into());
        }
        return Ok(hwnd);
    }
    let tw = title.map(wide);
    let cw = class.map(wide);
    let h = unsafe {
        FindWindowW(
            cw.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
            tw.as_ref().map(|v| v.as_ptr()).unwrap_or(std::ptr::null()),
        )
    };
    if h.is_null() {
        Err("window not found".into())
    } else {
        Ok(h)
    }
}

fn run_helper_diag(
    mode: &str,
    hwnd_hex: Option<&str>,
    title: Option<&str>,
    class: Option<&str>,
) -> Result<(), String> {
    let helper = crate::uia_scheduler::helper_executable_path()?;
    let mut cmd = std::process::Command::new(&helper);
    cmd.arg(mode);
    if let Some(h) = hwnd_hex {
        cmd.arg("--hwnd").arg(h);
    }
    if let Some(t) = title {
        cmd.arg("--title").arg(t);
    }
    if let Some(c) = class {
        cmd.arg("--class").arg(c);
    }
    let status = cmd
        .status()
        .map_err(|e| format!("spawn UIA helper ({mode}) failed: {e}"))?;
    if status.success() {
        Ok(())
    } else {
        Err(format!("UIA helper ({mode}) exited with {status}"))
    }
}

pub fn cmd_uia_test(
    hwnd_hex: Option<&str>,
    title: Option<&str>,
    class: Option<&str>,
) -> Result<(), String> {
    run_helper_diag("uia-test", hwnd_hex, title, class)
}

pub fn cmd_capture_test(
    hwnd_hex: Option<&str>,
    title: Option<&str>,
    class: Option<&str>,
    iters: usize,
    out: Option<&str>,
) -> Result<(), String> {
    win::enable_per_monitor_dpi();
    let hwnd = hwnd_from_args(hwnd_hex, title, class)?;
    println!(
        "TARGET hwnd=0x{:X} class={} title={:?} rect={:?} ext={:?}",
        hwnd as usize,
        win::get_window_class(hwnd),
        win::get_window_title(hwnd),
        win::get_window_rect(hwnd),
        win::get_extended_frame_rect(hwnd)
    );
    let mut times = Vec::new();
    let mut ok_count = 0usize;
    let mut last = None;
    for i in 0..iters {
        match capture::capture_window_auto(hwnd) {
            Ok(s) => {
                let ok = s.success;
                if ok {
                    ok_count += 1;
                }
                times.push(s.capture_ms);
                if i == 0 || out.is_some() {
                    println!(
                        "CAPTURE iter={i} ok={} {}x{} forced_opaque={} scaled_unaware={} ms={:.2}",
                        s.success,
                        s.width,
                        s.height,
                        s.alpha_forced_opaque,
                        s.scaled_dpi_unaware,
                        s.capture_ms
                    );
                }
                last = Some(s);
            }
            Err(e) => {
                println!("CAPTURE iter={i} ERR={e}");
            }
        }
    }
    times.sort_by(|a, b| a.partial_cmp(b).unwrap());
    if !times.is_empty() {
        let avg = times.iter().sum::<f64>() / times.len() as f64;
        let p95 = times[((times.len() - 1) as f64 * 0.95).round() as usize];
        let max = *times.last().unwrap();
        println!("CAPTURE_SUMMARY iters={iters} ok={ok_count} avg_ms={avg:.2} p50_ms={:.2} p95_ms={p95:.2} max_ms={max:.2}", times[times.len()/2]);
    }
    if let (Some(s), Some(path)) = (last, out) {
        capture::save_bmp(&s, path).map_err(|e| format!("save_bmp: {e}"))?;
        println!("SAVED {path} {}x{}", s.width, s.height);
    }
    Ok(())
}

#[cfg(test)]
mod cache_tests {
    use super::*;

    const PID: u32 = 1234;
    const CT: u64 = 0x1122_3344_5566_7788;

    #[test]
    fn cache_entry_valid_checks_layout_pid_identity_and_ttl() {
        let rect = RectI32::new(0, 1032, 1920, 1080);
        let e = CacheEntry {
            x: 693,
            pid: PID,
            create_time: CT,
            taskbar_hwnd: 0x100,
            taskbar_rect: rect,
            at_ms: 1_000,
        };
        // Valid at insertion and at the TTL boundary.
        assert!(cache_entry_valid(&e, PID, CT, 0x100, rect, 1_000));
        assert!(cache_entry_valid(
            &e,
            PID,
            CT,
            0x100,
            rect,
            1_000 + UIA_CACHE_TTL_MS
        ));
        // Expired one ms after TTL.
        assert!(!cache_entry_valid(
            &e,
            PID,
            CT,
            0x100,
            rect,
            1_000 + UIA_CACHE_TTL_MS + 1
        ));
        // Taskbar HWND changed (e.g. Explorer restarted).
        assert!(!cache_entry_valid(&e, PID, CT, 0x200, rect, 1_000));
        // Taskbar rect changed (resolution / alignment / docking change).
        let moved = RectI32::new(0, 1000, 1920, 1048);
        assert!(!cache_entry_valid(&e, PID, CT, 0x100, moved, 1_000));
        // Target PID or process creation time changed (HWND reused / app restarted).
        assert!(!cache_entry_valid(&e, PID + 1, CT, 0x100, rect, 1_000));
        assert!(!cache_entry_valid(&e, PID, CT + 1, 0x100, rect, 1_000));
    }

    #[test]
    fn cache_put_is_bounded_and_cache_get_invalidates() {
        let base = 0x7fff_ff00isize;
        let layout_hwnd = 0x7ffe_0001isize;
        let rect = RectI32::new(0, 1032, 1920, 1080);
        for i in 0..(UIA_CACHE_MAX + 10) {
            cache_put(
                base + i as isize,
                i as i32,
                PID,
                CT,
                layout_hwnd,
                rect,
                1_000 + i as u64,
            );
        }
        let len = uia_cache().lock().unwrap().len();
        assert!(len <= UIA_CACHE_MAX, "cache grew past bound: {len}");
        let newest = base + (UIA_CACHE_MAX + 9) as isize;
        assert_eq!(
            cache_get(newest, PID, CT, layout_hwnd, rect, 2_000),
            Some((UIA_CACHE_MAX + 9) as i32)
        );
        // Oldest entry was evicted.
        assert_eq!(cache_get(base, PID, CT, layout_hwnd, rect, 2_000), None);

        // Layout changes invalidate (and drop) the entry.
        assert_eq!(cache_get(newest, PID, CT, 0x7ffe_0002, rect, 2_000), None);
        // Reinsert; TTL expiry invalidates.
        cache_put(newest, 693, PID, CT, layout_hwnd, rect, 5_000);
        assert_eq!(
            cache_get(
                newest,
                PID,
                CT,
                layout_hwnd,
                rect,
                5_000 + UIA_CACHE_TTL_MS + 1
            ),
            None
        );
        // Reinsert; taskbar rect mismatch invalidates.
        cache_put(newest, 693, PID, CT, layout_hwnd, rect, 9_000);
        let moved = RectI32::new(0, 1000, 1920, 1048);
        assert_eq!(cache_get(newest, PID, CT, layout_hwnd, moved, 9_000), None);
        // Reinsert; PID / creation time mismatch invalidates.
        cache_put(newest, 693, PID, CT, layout_hwnd, rect, 10_000);
        assert_eq!(
            cache_get(newest, PID + 1, CT, layout_hwnd, rect, 10_000),
            None
        );
        cache_put(newest, 693, PID, CT, layout_hwnd, rect, 11_000);
        assert_eq!(
            cache_get(newest, PID, CT + 1, layout_hwnd, rect, 11_000),
            None
        );

        // Cleanup dummy keys.
        if let Ok(mut c) = uia_cache().lock() {
            for i in 0..(UIA_CACHE_MAX + 10) {
                c.remove(&(base + i as isize));
            }
        }
    }

    #[test]
    fn cache_put_lookup_result_does_not_overwrite_newer_entry() {
        let hwnd = 0x7ffd_1234isize;
        let layout_hwnd = 0x7ffd_0001isize;
        let rect = RectI32::new(0, 1032, 1920, 1080);
        let write = |x: i32| CacheWrite {
            hwnd,
            x,
            pid: PID,
            create_time: CT,
            taskbar_hwnd: layout_hwnd,
            taskbar_rect: rect,
        };
        // Pre-existing cache entry written after the query started must win.
        cache_put(hwnd, 500, PID, CT, layout_hwnd, rect, 2_000);
        assert!(!cache_put_lookup_result(write(600), 1_500, 2_500));
        assert_eq!(
            cache_get(hwnd, PID, CT, layout_hwnd, rect, 2_600),
            Some(500)
        );

        // Entry written at the same millisecond as the request start also wins.
        cache_put(hwnd, 550, PID, CT, layout_hwnd, rect, 2_000);
        assert!(!cache_put_lookup_result(write(600), 2_000, 2_500));
        assert_eq!(
            cache_get(hwnd, PID, CT, layout_hwnd, rect, 2_600),
            Some(550)
        );

        // Entry written while the request was queued (after enqueue, before dequeue)
        // must not be overwritten by the older lookup.
        cache_put(hwnd, 580, PID, CT, layout_hwnd, rect, 2_200);
        assert!(!cache_put_lookup_result(write(600), 2_000, 2_500));
        assert_eq!(
            cache_get(hwnd, PID, CT, layout_hwnd, rect, 2_600),
            Some(580)
        );

        // Entry older than the request enqueue can be replaced by the fresh result.
        cache_put(hwnd, 500, PID, CT, layout_hwnd, rect, 1_900);
        assert!(cache_put_lookup_result(write(700), 3_000, 3_500));
        assert_eq!(
            cache_get(hwnd, PID, CT, layout_hwnd, rect, 3_600),
            Some(700)
        );
        if let Ok(mut c) = uia_cache().lock() {
            c.remove(&hwnd);
        }
    }

    fn snapshot_cache_for(
        window: HWND,
        pid: u32,
        ctime: u64,
        dpi: u32,
        rect: RectI32,
    ) -> SnapshotCache {
        SnapshotCache {
            hwnd: window as usize as u64,
            target_pid: pid,
            target_create_time: ctime,
            window_generation: 42,
            rect,
            raw_rect: rect,
            dpi,
            width: 100,
            height: 100,
            stride: 400,
            mapped: MappedSnapshot {
                view: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS {
                    Value: std::ptr::null_mut(),
                },
                ptr: std::ptr::null(),
                len: 0,
            },
            cached_at: Instant::now(),
        }
    }

    #[test]
    fn snapshot_cache_identity_uses_target_pid_and_generation() {
        let class_w = wide("STATIC");
        let title_w = wide("LumenCacheIdentityTest");
        let hwnd = unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::CreateWindowExW(
                0,
                class_w.as_ptr(),
                title_w.as_ptr(),
                0,
                0,
                0,
                100,
                100,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null(),
            )
        };
        assert!(!hwnd.is_null(), "CreateWindowExW failed");
        let pid = std::process::id();
        let ctime = crate::win::get_process_creation_time(pid).expect("process creation time");
        let dpi = crate::win::get_window_dpi(hwnd);
        let rect = RectI32::new(10, 20, 110, 120);
        let cache = snapshot_cache_for(hwnd, pid, ctime, dpi, rect);
        let header = SnapshotHeader {
            magic: SNAPSHOT_MAGIC,
            version: PROTOCOL_VERSION,
            hwnd: hwnd as usize as u64,
            rect,
            raw_rect: rect,
            dpi,
            // Deliberately a different caller PID: cache identity must never depend on source_pid.
            source_pid: 0x0BAD_F00D,
            target_pid: pid,
            target_create_time: ctime,
            window_generation: 42,
            ..Default::default()
        };
        assert_eq!(cache_match_reason(&cache, &header, hwnd), "hit");

        let mut changed = header;
        changed.source_pid = 0x1111_2222;
        assert_eq!(cache_match_reason(&cache, &changed, hwnd), "hit");

        let mut h = header;
        h.hwnd ^= 0x10;
        assert_eq!(cache_match_reason(&cache, &h, hwnd), "hwnd_mismatch");

        let mut h = header;
        h.target_pid = pid.wrapping_add(1);
        assert_eq!(cache_match_reason(&cache, &h, hwnd), "target_pid_mismatch");

        let mut h = header;
        h.target_create_time = ctime.wrapping_add(1);
        assert_eq!(
            cache_match_reason(&cache, &h, hwnd),
            "process_identity_changed"
        );

        let mut h = header;
        h.window_generation = 0;
        assert_eq!(
            cache_match_reason(&cache, &h, hwnd),
            "window_generation_unavailable"
        );

        let mut h = header;
        h.window_generation = 43;
        assert_eq!(
            cache_match_reason(&cache, &h, hwnd),
            "window_generation_mismatch"
        );

        let mut h = header;
        h.dpi = dpi.wrapping_add(96);
        assert_eq!(cache_match_reason(&cache, &h, hwnd), "dpi_mismatch");

        let mut h = header;
        h.rect = RectI32::new(11, 20, 111, 120);
        assert_eq!(cache_match_reason(&cache, &h, hwnd), "rect_mismatch");

        if let Some(old) = Instant::now().checked_sub(Duration::from_secs(121)) {
            let mut expired = snapshot_cache_for(hwnd, pid, ctime, dpi, rect);
            expired.cached_at = old;
            assert_eq!(cache_match_reason(&expired, &header, hwnd), "ttl_expired");
        }

        unsafe {
            windows_sys::Win32::UI::WindowsAndMessaging::DestroyWindow(hwnd);
        }
        assert_eq!(cache_match_reason(&cache, &header, hwnd), "window_gone");
    }
}
