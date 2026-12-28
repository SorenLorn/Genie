//! P1 minimal hook DLL: intercepts minimize/restore before the native transition,
//! captures a snapshot (minimize) or cloaks (restore), and notifies lumendockd via
//! shared memory + a registered window message. No rendering/UIA/heavy COM in-process.
#![allow(non_snake_case, dead_code)]

use lumen_protocol::{
    cancel_ack_event_name, cancel_event_name, capture_ready_event_name, control_section_name,
    daemon_ready_event_name, done_event_name, first_frame_event_name, mapped_event_name,
    snapshot_section_name, uncloak_event_name, uncloak_failed_event_name, uncloaked_event_name,
    ControlBlock, RectI32, SnapshotHeader, ACTIVE_ANIM_PROP, ANIM_BUSY_EVENT_NAME,
    CANCEL_GHOST_MSG_NAME, CANCEL_MSG_NAME, CONTROL_EXCLUDE_U16, CONTROL_FLAG_AUTO_PAUSED,
    CONTROL_FLAG_DIAGNOSTICS, CONTROL_FLAG_EXCLUDE_ACTIVE, CONTROL_FLAG_MAXIMIZE_DISABLED,
    CONTROL_FLAG_MINIMIZE_DISABLED, CONTROL_FLAG_PAUSED, CONTROL_FLAG_RESTORE_DISABLED,
    CONTROL_MAGIC, CONTROL_VERSION, EVENT_KIND_MAXIMIZE_BEGIN, EVENT_KIND_MINIMIZE_BEGIN,
    EVENT_KIND_RESTORE_BEGIN, EVENT_KIND_UNMAXIMIZE_BEGIN, FLAG_GATE_FIRST_FRAME, FLAG_WE_CLOAKED,
    MAX_SNAPSHOT_PIXELS, PROTOCOL_VERSION, SNAPSHOT_HEADER_SIZE, SNAPSHOT_MAGIC,
    WORKER_BUSY_EVENT_NAME,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, AtomicI64, AtomicIsize, AtomicPtr, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, DUPLICATE_SAME_ACCESS, FILETIME, HANDLE, HWND, LPARAM, LRESULT,
    RECT, WPARAM,
};
use windows_sys::Win32::Graphics::Dwm::{
    DwmGetWindowAttribute, DwmSetWindowAttribute, DWMWA_CLOAK, DWMWA_CLOAKED,
    DWMWA_EXTENDED_FRAME_BOUNDS, DWMWA_TRANSITIONS_FORCEDISABLED,
};
use windows_sys::Win32::System::LibraryLoader::{
    DisableThreadLibraryCalls, GetModuleHandleW, GetProcAddress,
};
use windows_sys::Win32::System::Memory::{
    CreateFileMappingW, MapViewOfFile, OpenFileMappingW, UnmapViewOfFile, FILE_MAP_READ,
    FILE_MAP_WRITE, PAGE_READWRITE,
};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::{
    CreateEventW, CreateThread, CreateWaitableTimerExW, GetCurrentProcess, GetCurrentProcessId,
    GetCurrentThreadId, GetProcessTimes, OpenEventW, OpenProcess, ResetEvent, SetEvent,
    SetWaitableTimer, Sleep, WaitForMultipleObjects, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
};
use windows_sys::Win32::UI::HiDpi::{
    GetDpiForWindow, SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    EnumWindows, FindWindowW, GetAncestor, GetClassNameW, GetCursorPos, GetPropW,
    GetWindowLongPtrW, GetWindowPlacement, GetWindowRect, GetWindowThreadProcessId, IsIconic,
    IsWindow, IsWindowVisible, IsZoomed, PostMessageW, RegisterWindowMessageW, RemovePropW,
    SetPropW, GA_ROOT, GWL_EXSTYLE, GWL_STYLE, SC_MAXIMIZE, SC_MINIMIZE, SC_RESTORE, SW_MAXIMIZE,
    SW_MINIMIZE, SW_RESTORE, SW_SHOWMINIMIZED, SW_SHOWMINNOACTIVE, SW_SHOWNORMAL, WINDOWPLACEMENT,
    WM_SYSCOMMAND, WS_CHILD, WS_EX_TOOLWINDOW,
};

/// Win32 `BOOL` return type (`i32`), used by hook callbacks and `DllMain`.
type Bool = i32;

#[derive(Clone, Copy, Debug)]
struct HookEntry {
    qpc: i64,
    instant: Instant,
}
impl HookEntry {
    fn capture() -> Self {
        Self {
            qpc: trace_qpc(),
            instant: Instant::now(),
        }
    }
}

#[derive(Clone, Copy, Default)]
struct CloakDiag {
    requested: bool,
    succeeded: bool,
    retries: u32,
    uncloak_requested: bool,
    uncloak_succeeded: bool,
    uncloak_retries: u32,
    fallback_reason: &'static str,
}

#[derive(Clone, Copy, Default)]
struct CancelTrace {
    sent: bool,
    direct: bool,
    acked: bool,
    confirm_kind: &'static str,
    wait_ms: f64,
    visible_before: u32,
    visible_after: u32,
}

const SYNCHRONIZE: u32 = 0x0010_0000;
const EVENT_MODIFY_STATE: u32 = 0x0002;
const DLL_PROCESS_ATTACH: u32 = 1;
// Bounded first-frame handoff gate: minimize waits up to this long for the ghost's first
// frame to be composed/presented before letting the real window minimize (same design as
// Windhawk macOS Genie's `WaitForSingleObject(hFirstShown, 200)`). On timeout or when the
// daemon is busy with another window, the original minimize proceeds immediately.
const FIRST_FRAME_WAIT_MS: u32 = 110;
// Hard gate deadline from Hook T0: a ghost first frame not shown by this point is cancelled
// and the real minimize proceeds natively. The daemon signals the gate only after
// ShowWindow + DwmFlush==S_OK confirms presentation; the deadline leaves room for the
// original ShowWindow (~10-15 ms) plus bounded cleanup so the timeout path stays under the
// P0 50 ms hard cap for the observed system-API range.
const GATE_DEADLINE_MS: f64 = 34.0;
/// Maximum time from Hook entry allowed before starting PrintWindow (setup/event/section work
/// must already be bounded). Guarantees no capture is started after the handoff budget is gone.
const CAPTURE_PRE_BUDGET_MS: f64 = 6.0;
/// Maximum time from Hook entry allowed for the synchronous PrintWindow capture. When capture
/// exceeds this budget the animation is abandoned and the native minimize proceeds immediately.
const CAPTURE_BUDGET_MS: f64 = 18.0;
// Cross-process cancellation confirmation budget (Explorer total Hook overhead must stay ≤5 ms).
const CANCEL_CONFIRM_WAIT_MS: u32 = 4;
// Bound for cancelling a previous in-flight animation on the same HWND (also budget-capped).
const CANCEL_WAIT_MS: u32 = 60;
const CANCEL_WAIT_BUDGET_MS: u32 = 12;
const SNAPSHOT_GENERATION_PROP: &str = "LumenDock.SnapshotGeneration";
// How long the cleanup thread keeps the section alive waiting for the daemon's `mapped`
// acknowledgement. A timeout is not proof that the daemon never opened the section; it only
// ends our own wait (see `cleanup_impl`).
const MAPPED_WAIT_MS: u32 = 2000;
const DONE_WAIT_MS: u32 = 5000;
const TIMER_ALL_ACCESS: u32 = 0x001F_0003;

/// Test-only daemon window name suffix (`LUMEN_TEST_DAEMON_SUFFIX`) used to isolate automated
/// tests from other Hook instances left loaded in host foreground apps. Default is empty, so
/// production uses the exact `LumenDockDaemonWnd` / `LumenDockDaemon` names.
fn daemon_window_names() -> (String, String) {
    static NAMES: OnceLock<(String, String)> = OnceLock::new();
    NAMES
        .get_or_init(|| {
            let suffix: String = std::env::var("LUMEN_TEST_DAEMON_SUFFIX")
                .unwrap_or_default()
                .chars()
                .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
                .take(32)
                .collect();
            (
                format!("LumenDockDaemonWnd{suffix}"),
                format!("LumenDockDaemon{suffix}"),
            )
        })
        .clone()
}

type ShowWindowFn = unsafe extern "system" fn(HWND, i32) -> Bool;
type SetWindowPlacementFn = unsafe extern "system" fn(HWND, *const WINDOWPLACEMENT) -> Bool;
type DefWindowProcWFn = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;
type CloseWindowFn = unsafe extern "system" fn(HWND) -> Bool;

static SHOW_WINDOW_ORIG: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SHOW_WINDOW_ASYNC_ORIG: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static SET_WINDOW_PLACEMENT_ORIG: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static DEF_WINDOW_PROC_ORIG: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());
static CLOSE_WINDOW_ORIG: AtomicPtr<c_void> = AtomicPtr::new(std::ptr::null_mut());

static INITIALIZED: AtomicBool = AtomicBool::new(false);
static DISABLED: AtomicBool = AtomicBool::new(false);
static DAEMON_HWND: AtomicIsize = AtomicIsize::new(0);
static DAEMON_PROC: AtomicIsize = AtomicIsize::new(0);
static HOOK_MSG: AtomicU32 = AtomicU32::new(0);
static SEQ: AtomicU32 = AtomicU32::new(1);
/// Read-only mapped view of the daemon's runtime control block (0 when unbound).
static CONTROL_VIEW: AtomicIsize = AtomicIsize::new(0);
/// Default trace path used when the daemon's diagnostic-log switch is enabled.
static DIAG_TRACE_PATH: OnceLock<String> = OnceLock::new();
/// Serializes reads/swaps of `DAEMON_PROC` so old Process handles can be closed safely.
static PROC_LOCK: Mutex<()> = Mutex::new(());

thread_local! {
    static IN_HOOK: Cell<bool> = const { Cell::new(false) };
    static TRACE_T0: Cell<i64> = const { Cell::new(0) };
}

fn env_trace_path() -> Option<&'static str> {
    static PATH: OnceLock<Option<String>> = OnceLock::new();
    PATH.get_or_init(|| {
        std::env::var("LUMEN_TRACE_FILE")
            .ok()
            .filter(|s| !s.is_empty())
    })
    .as_deref()
}

fn control_flags() -> u32 {
    let ptr = CONTROL_VIEW.load(Ordering::SeqCst) as *const ControlBlock;
    if ptr.is_null() {
        return 0;
    }
    // Safety: the mapped control section view stays valid for the process lifetime.
    unsafe {
        if std::ptr::read_volatile(&(*ptr).magic) != CONTROL_MAGIC
            || std::ptr::read_volatile(&(*ptr).version) != CONTROL_VERSION
        {
            return 0;
        }
        std::ptr::read_volatile(&(*ptr).flags)
    }
}

fn animation_paused() -> bool {
    control_flags() & (CONTROL_FLAG_PAUSED | CONTROL_FLAG_AUTO_PAUSED) != 0
}

fn current_exe_name() -> Option<&'static str> {
    static NAME: OnceLock<Option<String>> = OnceLock::new();
    NAME.get_or_init(|| {
        std::env::current_exe().ok().and_then(|p| {
            p.file_name()
                .map(|s| s.to_string_lossy().to_ascii_lowercase())
        })
    })
    .as_deref()
}

fn excluded_process() -> bool {
    let ptr = CONTROL_VIEW.load(Ordering::SeqCst) as *const ControlBlock;
    if ptr.is_null() {
        return false;
    }
    let Some(name) = current_exe_name() else {
        return false;
    };
    // Safety: the mapped control section view stays valid for the process lifetime.
    unsafe {
        if std::ptr::read_volatile(&(*ptr).magic) != CONTROL_MAGIC
            || std::ptr::read_volatile(&(*ptr).version) != CONTROL_VERSION
        {
            return false;
        }
        for _ in 0..4 {
            let seq1 = std::ptr::read_volatile(&(*ptr).exclude_seq);
            if seq1 & 1 != 0 {
                continue;
            }
            let mut buf = [0u16; CONTROL_EXCLUDE_U16];
            for (i, slot) in buf.iter_mut().enumerate() {
                *slot = std::ptr::read_volatile(&(*ptr).exclude_utf16[i]);
            }
            let seq2 = std::ptr::read_volatile(&(*ptr).exclude_seq);
            if seq1 != seq2 {
                continue;
            }
            let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            let joined = String::from_utf16_lossy(&buf[..end]);
            return joined
                .split(';')
                .filter(|s| !s.is_empty())
                .any(|s| s.eq_ignore_ascii_case(name));
        }
        false
    }
}

fn trace_path() -> Option<&'static str> {
    if let Some(p) = env_trace_path() {
        return Some(p);
    }
    if control_flags() & CONTROL_FLAG_DIAGNOSTICS != 0 {
        return DIAG_TRACE_PATH.get().map(String::as_str);
    }
    None
}

fn trace_qpc() -> i64 {
    let mut t = 0i64;
    unsafe {
        QueryPerformanceCounter(&mut t);
    }
    t
}

fn qpc_freq_hz() -> f64 {
    static F: OnceLock<i64> = OnceLock::new();
    *F.get_or_init(|| {
        let mut f = 0i64;
        unsafe {
            QueryPerformanceFrequency(&mut f);
        }
        if f <= 0 {
            10_000_000
        } else {
            f
        }
    }) as f64
}

fn qpc_ms(a: i64, b: i64) -> f64 {
    (b - a) as f64 * 1000.0 / qpc_freq_hz()
}

fn write_trace_line(line: &str) {
    if let Some(p) = trace_path() {
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(p)
        {
            let _ = f.write_all(line.as_bytes());
        }
    }
}

fn in_flight() -> &'static Mutex<HashSet<isize>> {
    static SET: OnceLock<Mutex<HashSet<isize>>> = OnceLock::new();
    SET.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Per-HWND active animation cancel/done handles (duplicates owned by the Hook process).
struct ActiveAnim {
    cancel: isize,
    done: isize,
}
impl Drop for ActiveAnim {
    fn drop(&mut self) {
        unsafe {
            if self.cancel != 0 {
                CloseHandle(self.cancel as HANDLE);
            }
            if self.done != 0 {
                CloseHandle(self.done as HANDLE);
            }
        }
    }
}

fn active_map() -> &'static Mutex<HashMap<isize, ActiveAnim>> {
    static MAP: OnceLock<Mutex<HashMap<isize, ActiveAnim>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

unsafe fn register_active(hwnd: HWND, cancel: HANDLE, done: HANDLE) {
    let mut c_dup: HANDLE = std::ptr::null_mut();
    let mut d_dup: HANDLE = std::ptr::null_mut();
    let cur = GetCurrentProcess();
    if DuplicateHandle(cur, cancel, cur, &mut c_dup, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
        c_dup = std::ptr::null_mut();
    }
    if DuplicateHandle(cur, done, cur, &mut d_dup, 0, 0, DUPLICATE_SAME_ACCESS) == 0 {
        d_dup = std::ptr::null_mut();
    }
    if let Ok(mut map) = active_map().lock() {
        let old = map.insert(
            hwnd as isize,
            ActiveAnim {
                cancel: c_dup as isize,
                done: d_dup as isize,
            },
        );
        drop(old);
    } else {
        close_handles(&[c_dup, d_dup]);
    }
}

unsafe fn remove_active(hwnd: isize) {
    if let Ok(mut map) = active_map().lock() {
        let old = map.remove(&hwnd);
        drop(old);
    }
}

/// Signals the cancel event of an in-flight animation for `hwnd`, if any.
unsafe fn request_cancel_active(hwnd: isize) {
    if let Ok(map) = active_map().lock() {
        if let Some(a) = map.get(&hwnd) {
            if a.cancel != 0 {
                SetEvent(a.cancel as HANDLE);
            }
        }
    }
}

/// Claims the per-HWND in-flight slot. If another animation for the same HWND is still
/// active, cancels it and waits (bounded) for its cleanup to release the slot. Returns false
/// when the previous animation cannot be cleared in time; the caller then falls back to the
/// original native operation without starting a competing animation.
unsafe fn acquire_in_flight(hwnd: HWND, cancel_timeout_ms: u32) -> bool {
    let key = hwnd as isize;
    {
        let Ok(mut set) = in_flight().lock() else {
            return false;
        };
        if set.insert(key) {
            return true;
        }
    }
    // Cancel the previous animation and wait (bounded) on its done event duplicate instead
    // of a Sleep(1) polling loop (Sleep(1) is ~15.6ms on default timer resolution and made
    // the 180-iteration loop block the UI thread for ~2.8s).
    let done_copy: HANDLE = if let Ok(map) = active_map().lock() {
        if let Some(a) = map.get(&key) {
            if a.cancel != 0 {
                SetEvent(a.cancel as HANDLE);
            }
            if a.done != 0 {
                let cur = GetCurrentProcess();
                let mut dup: HANDLE = std::ptr::null_mut();
                if DuplicateHandle(
                    cur,
                    a.done as HANDLE,
                    cur,
                    &mut dup,
                    0,
                    0,
                    DUPLICATE_SAME_ACCESS,
                ) != 0
                {
                    dup
                } else {
                    std::ptr::null_mut()
                }
            } else {
                std::ptr::null_mut()
            }
        } else {
            std::ptr::null_mut()
        }
    } else {
        std::ptr::null_mut()
    };
    if !done_copy.is_null() {
        let wait_ms = cancel_timeout_ms.min(CANCEL_WAIT_MS);
        let r = WaitForSingleObject(done_copy, wait_ms);
        CloseHandle(done_copy);
        if r != 0 {
            // The previous animation did not acknowledge cancellation within the bound.
            return false;
        }
    }
    // The done event is signaled just before cleanup_impl finishes releasing the in-flight
    // slot; yield briefly until it disappears (no fixed 15.6ms sleeps).
    let yield_ms = (cancel_timeout_ms / 4).clamp(1, 10).min(40);
    let deadline = std::time::Instant::now() + std::time::Duration::from_millis(yield_ms as u64);
    while std::time::Instant::now() < deadline {
        if let Ok(mut set) = in_flight().lock() {
            if set.insert(key) {
                return true;
            }
        }
        std::thread::yield_now();
    }
    false
}

/// True while the daemon worker is rendering an animation (another window's animation).
unsafe fn daemon_anim_busy() -> bool {
    let w = wide(ANIM_BUSY_EVENT_NAME);
    let h = OpenEventW(SYNCHRONIZE, 0, w.as_ptr());
    if h.is_null() {
        return false;
    }
    let busy = WaitForSingleObject(h, 0) == 0;
    CloseHandle(h);
    busy
}

/// True while the daemon's single worker is occupied with any hook event.
unsafe fn daemon_worker_busy() -> bool {
    let w = wide(WORKER_BUSY_EVENT_NAME);
    let h = OpenEventW(SYNCHRONIZE, 0, w.as_ptr());
    if h.is_null() {
        return false;
    }
    let busy = WaitForSingleObject(h, 0) == 0;
    CloseHandle(h);
    busy
}

fn has_in_flight(hwnd: HWND) -> bool {
    in_flight()
        .lock()
        .map(|s| s.contains(&(hwnd as isize)))
        .unwrap_or(true)
}

fn remove_in_flight(hwnd: HWND) {
    if let Ok(mut set) = in_flight().lock() {
        set.remove(&(hwnd as isize));
    }
}

/// Returns a duplicate of the currently bound daemon Process handle (caller owns/closes it).
unsafe fn duplicate_daemon_proc() -> HANDLE {
    let Ok(_g) = PROC_LOCK.lock() else {
        return std::ptr::null_mut();
    };
    let src = DAEMON_PROC.load(Ordering::SeqCst) as HANDLE;
    if src.is_null() {
        return std::ptr::null_mut();
    }
    let cur = GetCurrentProcess();
    let mut dup: HANDLE = std::ptr::null_mut();
    if DuplicateHandle(cur, src, cur, &mut dup, 0, 0, DUPLICATE_SAME_ACCESS) != 0 {
        dup
    } else {
        std::ptr::null_mut()
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CallerRole {
    App,
    Explorer,
    External,
}
impl CallerRole {
    fn as_str(self) -> &'static str {
        match self {
            Self::App => "app",
            Self::Explorer => "explorer",
            Self::External => "external",
        }
    }
}

unsafe fn target_pid_tid(hwnd: HWND) -> (u32, u32) {
    let mut pid = 0u32;
    let tid = GetWindowThreadProcessId(hwnd, &mut pid);
    (pid, tid)
}

unsafe fn explorer_pid() -> u32 {
    let cls = wide("Shell_TrayWnd");
    let h = FindWindowW(cls.as_ptr(), std::ptr::null());
    if h.is_null() {
        0
    } else {
        target_pid_tid(h).0
    }
}

unsafe fn caller_role(caller_pid: u32, target_pid: u32) -> CallerRole {
    if caller_pid == target_pid {
        CallerRole::App
    } else {
        let ep = explorer_pid();
        if ep != 0 && ep == caller_pid {
            CallerRole::Explorer
        } else {
            CallerRole::External
        }
    }
}

/// Creation time of the current process (cached), used to bind window identity to one process
/// instance without opening a process handle on the fast path.
unsafe fn current_process_ctime() -> u64 {
    static C: OnceLock<u64> = OnceLock::new();
    *C.get_or_init(|| {
        let mut creation: FILETIME = std::mem::zeroed();
        let mut exit: FILETIME = std::mem::zeroed();
        let mut kernel: FILETIME = std::mem::zeroed();
        let mut user: FILETIME = std::mem::zeroed();
        let ok = GetProcessTimes(
            GetCurrentProcess(),
            &mut creation,
            &mut exit,
            &mut kernel,
            &mut user,
        );
        if ok == 0 {
            0
        } else {
            ((creation.dwHighDateTime as u64) << 32) | creation.dwLowDateTime as u64
        }
    })
}

unsafe fn read_generation(hwnd: HWND, prop: &[u16]) -> u32 {
    let v = GetPropW(hwnd, prop.as_ptr()) as usize;
    if v == 0 {
        0
    } else {
        v as u32
    }
}

unsafe fn write_generation(hwnd: HWND, prop: &[u16], seq: u32) -> u32 {
    RemovePropW(hwnd, prop.as_ptr());
    if SetPropW(hwnd, prop.as_ptr(), seq as usize as HANDLE) != 0 {
        read_generation(hwnd, prop)
    } else {
        0
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum GateWaitResult {
    FirstFrame,
    Failed,
    AnimBusy,
    DaemonExited,
    Timeout,
    TimerUnavailable,
    Error,
}

/// Bounded minimize handoff gate: waits until either the ghost's first frame is confirmed
/// presented (`first_frame`), the daemon finishes/fails the animation (`done`), the daemon
/// exits (`proc`), or the daemon becomes busy with another animation (`ANIM_BUSY`).
/// The wait requires a successfully armed high-resolution waitable timer; if it cannot be
/// created/armed we immediately return `TimerUnavailable` instead of falling back to a
/// clock-quantized WaitForMultipleObjects timeout (which previously pushed the fallback path
/// past the P0 50 ms hard cap). No busy-polling or Sleep loop is used here.
unsafe fn wait_first_frame_or_busy(
    ev: HANDLE,
    done: HANDLE,
    proc: HANDLE,
    deadline: Instant,
) -> GateWaitResult {
    if ev.is_null() {
        return GateWaitResult::Error;
    }
    let busy_w = wide(ANIM_BUSY_EVENT_NAME);
    let busy = OpenEventW(SYNCHRONIZE, 0, busy_w.as_ptr());
    let timer = if test_fault_enabled("gate_timer_fail") {
        std::ptr::null_mut()
    } else {
        CreateWaitableTimerExW(
            std::ptr::null(),
            std::ptr::null(),
            CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
            TIMER_ALL_ACCESS,
        )
    };
    let now = Instant::now();
    let remain = deadline.saturating_duration_since(now);
    if remain.is_zero() {
        if !busy.is_null() {
            CloseHandle(busy);
        }
        if !timer.is_null() {
            CloseHandle(timer);
        }
        return GateWaitResult::Timeout;
    }
    let timeout = (remain.as_secs_f64() * 1000.0).ceil().clamp(1.0, 60_000.0) as u32;
    let timer = if !timer.is_null() {
        let due: i64 = -((timeout.max(1) as i64).saturating_mul(10_000));
        if SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) != 0 {
            timer
        } else {
            CloseHandle(timer);
            std::ptr::null_mut()
        }
    } else {
        std::ptr::null_mut()
    };
    if timer.is_null() {
        if !busy.is_null() {
            CloseHandle(busy);
        }
        return GateWaitResult::TimerUnavailable;
    }
    let mut handles: Vec<HANDLE> = Vec::with_capacity(5);
    handles.push(ev);
    let done_idx = if !done.is_null() {
        handles.push(done);
        Some((handles.len() - 1) as u32)
    } else {
        None
    };
    let proc_idx = if !proc.is_null() {
        handles.push(proc);
        Some((handles.len() - 1) as u32)
    } else {
        None
    };
    let busy_idx = if !busy.is_null() {
        handles.push(busy);
        Some((handles.len() - 1) as u32)
    } else {
        None
    };
    handles.push(timer);
    let timer_idx = Some((handles.len() - 1) as u32);
    let r = WaitForMultipleObjects(
        handles.len() as u32,
        handles.as_ptr(),
        0,
        timeout.saturating_add(2),
    );
    if !busy.is_null() {
        CloseHandle(busy);
    }
    CloseHandle(timer);
    if r == 0 || WaitForSingleObject(ev, 0) == 0 {
        GateWaitResult::FirstFrame
    } else if done_idx == Some(r) || (!done.is_null() && WaitForSingleObject(done, 0) == 0) {
        GateWaitResult::Failed
    } else if proc_idx == Some(r) {
        GateWaitResult::DaemonExited
    } else if busy_idx == Some(r) {
        GateWaitResult::AnimBusy
    } else if timer_idx == Some(r) || r == 258 {
        GateWaitResult::Timeout
    } else {
        GateWaitResult::Error
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

const WS_EX_LAYERED_FLAG: isize = 0x0008_0000;

unsafe fn write_active_token(hwnd: HWND, generation: u32, seq: u32) {
    let p = wide(ACTIVE_ANIM_PROP);
    let token = (((generation as u64) << 32) | (seq as u64)) as usize;
    RemovePropW(hwnd, p.as_ptr());
    SetPropW(hwnd, p.as_ptr(), token as HANDLE);
}

unsafe fn clear_active_token(hwnd: HWND, seq: u32) {
    if IsWindow(hwnd) == 0 {
        return;
    }
    let p = wide(ACTIVE_ANIM_PROP);
    let v = GetPropW(hwnd, p.as_ptr()) as usize as u64;
    if v != 0 && (v as u32) == seq {
        RemovePropW(hwnd, p.as_ptr());
    }
}

unsafe fn read_active_token(hwnd: HWND) -> Option<(u32, u32)> {
    let p = wide(ACTIVE_ANIM_PROP);
    let v = GetPropW(hwnd, p.as_ptr()) as usize as u64;
    if v == 0 {
        None
    } else {
        Some(((v >> 32) as u32, v as u32))
    }
}

fn cancel_animation_message() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(wide(CANCEL_MSG_NAME).as_ptr()) })
}

fn cancel_active_message() -> u32 {
    static MSG: OnceLock<u32> = OnceLock::new();
    *MSG.get_or_init(|| unsafe { RegisterWindowMessageW(wide(CANCEL_GHOST_MSG_NAME).as_ptr()) })
}

/// Posts the cancel message to the daemon UI thread (which cloaks the active Ghost without
/// blocking on cross-thread ShowWindow). Returns true when PostMessage succeeded.
unsafe fn post_daemon_cancel_msg(
    hwnd: HWND,
    target_pid: u32,
    generation: u32,
    active_only: bool,
) -> bool {
    let daemon_hwnd = {
        let h = DAEMON_HWND.load(Ordering::SeqCst) as HWND;
        if !h.is_null() && IsWindow(h) != 0 {
            h
        } else {
            let (cls, title) = daemon_window_names();
            let cw = wide(&cls);
            let tw = wide(&title);
            FindWindowW(cw.as_ptr(), tw.as_ptr())
        }
    };
    if daemon_hwnd.is_null() {
        return false;
    }
    let msg = if active_only {
        cancel_active_message()
    } else {
        cancel_animation_message()
    };
    if msg == 0 {
        return false;
    }
    let lparam = (((generation as u64) << 32) | (target_pid as u64)) as LPARAM;
    PostMessageW(daemon_hwnd, msg, hwnd as usize as WPARAM, lparam) != 0
}

struct GhostCountState {
    daemon_pid: u32,
    count: u32,
}

unsafe extern "system" fn count_visible_ghosts_cb(hwnd: HWND, lparam: LPARAM) -> Bool {
    let st = &mut *(lparam as *mut GhostCountState);
    let (pid, _) = target_pid_tid(hwnd);
    if pid != st.daemon_pid || IsWindowVisible(hwnd) == 0 {
        return 1;
    }
    let mut buf = [0u16; 64];
    let n = GetClassNameW(hwnd, buf.as_mut_ptr(), buf.len() as i32);
    if n <= 0 {
        return 1;
    }
    let cls = String::from_utf16_lossy(&buf[..n as usize]);
    if !cls.eq_ignore_ascii_case("STATIC") {
        return 1;
    }
    let ex = GetWindowLongPtrW(hwnd, GWL_EXSTYLE) as isize;
    if ex & WS_EX_LAYERED_FLAG != 0 && ex & (WS_EX_TOOLWINDOW as isize) != 0 {
        st.count += 1;
    }
    1
}

unsafe fn count_daemon_visible_ghosts(daemon_hwnd: HWND) -> u32 {
    if daemon_hwnd.is_null() || IsWindow(daemon_hwnd) == 0 {
        return 0;
    }
    let (daemon_pid, _) = target_pid_tid(daemon_hwnd);
    if daemon_pid == 0 {
        return 0;
    }
    let mut st = GhostCountState {
        daemon_pid,
        count: 0,
    };
    EnumWindows(
        Some(count_visible_ghosts_cb),
        &mut st as *mut GhostCountState as LPARAM,
    );
    st.count
}

/// Notify the daemon (and redundantly the owning Hook's cancel/done events) that a
/// cross-process native operation is about to change the target window. Bounded wait (≤3 ms
/// with a high-resolution timer); if no confirmation is obtained, the cancellation channels
/// are still signaled and the caller records the unconfirmed outcome instead of blocking.
unsafe fn cancel_target_animation(hwnd: HWND, target_pid: u32) -> CancelTrace {
    let mut out = CancelTrace::default();
    if hwnd.is_null() || target_pid == 0 {
        return out;
    }
    let daemon_hwnd = {
        let h = DAEMON_HWND.load(Ordering::SeqCst) as HWND;
        if !h.is_null() && IsWindow(h) != 0 {
            h
        } else {
            let (cls, title) = daemon_window_names();
            let cw = wide(&cls);
            let tw = wide(&title);
            FindWindowW(cw.as_ptr(), tw.as_ptr())
        }
    };
    out.visible_before = count_daemon_visible_ghosts(daemon_hwnd);
    let token = read_active_token(hwnd);
    let gen_prop = wide(SNAPSHOT_GENERATION_PROP);
    let generation = token
        .map(|(g, _)| g)
        .filter(|g| *g != 0)
        .unwrap_or_else(|| read_generation(hwnd, &gen_prop));
    let seq = token.map(|(_, s)| s).unwrap_or(0);
    let drop_msg = test_fault_enabled("cancel_drop");

    let ack_w = wide(&cancel_ack_event_name(hwnd as usize as u64));
    let ack_ev = CreateEventW(std::ptr::null(), 1, 0, ack_w.as_ptr());
    if !ack_ev.is_null() {
        ResetEvent(ack_ev);
    }
    let mut cancel_ev: HANDLE = std::ptr::null_mut();
    let mut done_ev: HANDLE = std::ptr::null_mut();
    if seq != 0 {
        let cname = wide(&cancel_event_name(target_pid, seq));
        cancel_ev = OpenEventW(EVENT_MODIFY_STATE, 0, cname.as_ptr());
        if !cancel_ev.is_null() {
            SetEvent(cancel_ev);
            out.direct = true;
        }
        let dname = wide(&done_event_name(target_pid, seq));
        done_ev = OpenEventW(SYNCHRONIZE | EVENT_MODIFY_STATE, 0, dname.as_ptr());
    }
    if !drop_msg && !daemon_hwnd.is_null() {
        let msg = cancel_animation_message();
        if msg != 0 {
            let lparam = (((generation as u64) << 32) | (target_pid as u64)) as LPARAM;
            if PostMessageW(daemon_hwnd, msg, hwnd as usize as WPARAM, lparam) != 0 {
                out.sent = true;
            }
        }
    }
    let t0 = Instant::now();
    let mut handles: Vec<HANDLE> = Vec::with_capacity(4);
    let ack_idx = if !ack_ev.is_null() {
        handles.push(ack_ev);
        Some(0u32)
    } else {
        None
    };
    let done_idx = if !done_ev.is_null() {
        handles.push(done_ev);
        Some((handles.len() - 1) as u32)
    } else {
        None
    };
    let timer = CreateWaitableTimerExW(
        std::ptr::null(),
        std::ptr::null(),
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
        TIMER_ALL_ACCESS,
    );
    let mut timer_armed = false;
    if !timer.is_null() {
        let due: i64 = -((CANCEL_CONFIRM_WAIT_MS as i64).max(1) * 10_000);
        if SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) != 0 {
            handles.push(timer);
            timer_armed = true;
        }
    }
    if timer_armed && !handles.is_empty() {
        let r = WaitForMultipleObjects(
            handles.len() as u32,
            handles.as_ptr(),
            0,
            CANCEL_CONFIRM_WAIT_MS.saturating_add(2),
        );
        if ack_idx == Some(r) {
            out.acked = true;
            out.confirm_kind = "daemon_ack";
        } else if done_idx == Some(r)
            || (!done_ev.is_null() && WaitForSingleObject(done_ev, 0) == 0)
        {
            out.confirm_kind = "direct_done";
        } else {
            out.confirm_kind = "unconfirmed";
        }
    } else {
        if !ack_ev.is_null() && WaitForSingleObject(ack_ev, 0) == 0 {
            out.acked = true;
            out.confirm_kind = "daemon_ack";
        } else if !done_ev.is_null() && WaitForSingleObject(done_ev, 0) == 0 {
            out.confirm_kind = "direct_done";
        } else {
            out.confirm_kind = "unconfirmed";
        }
    }
    out.wait_ms = t0.elapsed().as_secs_f64() * 1000.0;
    if !timer.is_null() {
        CloseHandle(timer);
    }
    if !ack_ev.is_null() {
        CloseHandle(ack_ev);
    }
    if !cancel_ev.is_null() {
        CloseHandle(cancel_ev);
    }
    if !done_ev.is_null() {
        CloseHandle(done_ev);
    }
    out.visible_after = count_daemon_visible_ghosts(daemon_hwnd);
    if out.confirm_kind == "unconfirmed" && out.direct && out.visible_after == 0 {
        // Done event not observed within the bounded wait, but the Ghost window is already
        // gone from the screen; report this distinct direct-path confirmation honestly.
        out.confirm_kind = "direct_ghost_gone";
    }
    out
}

/// Temporarily evaluates the calling thread in per-monitor-aware-v2 physical coordinates.
/// Without this, hooks injected into DPI-unaware processes see virtualized rectangles that do
/// not match the daemon's physical-pixel canvas on scaled displays (e.g. 125%).
struct DpiAwareGuard(DPI_AWARENESS_CONTEXT);
impl DpiAwareGuard {
    /// # Safety
    ///
    /// No caller preconditions. The returned guard must be dropped to restore the
    /// previous DPI awareness context for the calling thread.
    unsafe fn enter() -> Self {
        let prev = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        Self(prev)
    }
}
impl Drop for DpiAwareGuard {
    fn drop(&mut self) {
        unsafe {
            if !self.0.is_null() {
                SetThreadDpiAwarenessContext(self.0);
            }
        }
    }
}

/// # Safety
///
/// `hwnd` must be a valid window handle; `attr` must be a valid `DWMWA_*` window
/// attribute constant accepted by `DwmSetWindowAttribute`.
unsafe fn set_attr_u32(hwnd: HWND, attr: i32, value: u32) -> Result<(), i32> {
    let v = value;
    let hr = DwmSetWindowAttribute(
        hwnd,
        attr as u32,
        &v as *const u32 as *const c_void,
        std::mem::size_of::<u32>() as u32,
    );
    if hr == 0 {
        Ok(())
    } else {
        Err(hr)
    }
}

/// Sets/clears DWM cloak and verifies the operation actually succeeded and is reflected by
/// `DWMWA_CLOAKED` (HRESULT is never ignored). Retries briefly to ride out transient DWM races.
fn test_fault_enabled(name: &str) -> bool {
    std::env::var("LUMEN_TEST_FAULT")
        .map(|v| v.split(',').any(|s| s.trim() == name))
        .unwrap_or(false)
}

/// Test-only bounded millisecond fault delay (`LUMEN_TEST_*_DELAY_MS`). Capped at 200 ms so
/// a misconfigured environment cannot hang a test process. Default 0 (zero delay) in production.
fn test_env_ms(name: &str) -> u64 {
    std::env::var(name)
        .ok()
        .and_then(|v| v.trim().parse::<u64>().ok())
        .unwrap_or(0)
        .min(200)
}

#[derive(Clone, Copy)]
struct CloakAttempt {
    ok: bool,
    hr: i32,
    attempts: u32,
}

unsafe fn set_cloak_checked_stats(hwnd: HWND, cloak: bool) -> CloakAttempt {
    static UNCLOAK_FAIL_ONCE_USED: AtomicBool = AtomicBool::new(false);
    let want = if cloak { 1u32 } else { 0u32 };
    let mut last = -3i32;
    let mut attempts = 0u32;
    for _ in 0..3 {
        attempts += 1;
        if cloak && test_fault_enabled("cloak_fail") {
            last = 0x8007_0005u32 as i32;
            std::thread::yield_now();
            continue;
        }
        if !cloak && test_fault_enabled("uncloak_fail") {
            last = 0x8007_0005u32 as i32;
            std::thread::yield_now();
            continue;
        }
        if !cloak
            && test_fault_enabled("uncloak_fail_once")
            && !UNCLOAK_FAIL_ONCE_USED.swap(true, Ordering::SeqCst)
        {
            last = 0x8007_0005u32 as i32;
            std::thread::yield_now();
            continue;
        }
        match set_attr_u32(hwnd, DWMWA_CLOAK, want) {
            Ok(()) => match is_cloaked(hwnd).map(|v| v & 1 != 0) {
                Some(v) if v == cloak => {
                    return CloakAttempt {
                        ok: true,
                        hr: 0,
                        attempts,
                    }
                }
                Some(_) => last = -1,
                None => last = -2,
            },
            Err(hr) => last = hr,
        }
        std::thread::yield_now();
    }
    CloakAttempt {
        ok: false,
        hr: last,
        attempts,
    }
}

/// Sets/clears DWM cloak and verifies the operation actually succeeded and is reflected by
/// `DWMWA_CLOAKED` (HRESULT is never ignored). Retries briefly to ride out transient DWM races.
unsafe fn set_cloak_checked(hwnd: HWND, cloak: bool) -> Result<(), i32> {
    let a = set_cloak_checked_stats(hwnd, cloak);
    if a.ok {
        Ok(())
    } else {
        Err(a.hr)
    }
}

/// Bounded verified uncloak with additional rounds for cleanup. Returns (ok, attempts, last_hr).
unsafe fn uncloak_verified(hwnd: HWND, rounds: u32) -> (bool, u32, i32) {
    let mut total_attempts = 0u32;
    let mut last = -3i32;
    for r in 0..rounds.max(1) {
        let a = set_cloak_checked_stats(hwnd, false);
        total_attempts += a.attempts;
        if a.ok {
            return (true, total_attempts, 0);
        }
        last = a.hr;
        if r + 1 < rounds {
            std::thread::yield_now();
        }
    }
    (false, total_attempts, last)
}

/// # Safety
///
/// `hwnd` must be a valid window handle owned by the current process. An invalid
/// handle makes the underlying calls fail, which is handled by the return value.
unsafe fn get_ext_rect(hwnd: HWND) -> Option<RectI32> {
    let mut rc: RECT = std::mem::zeroed();
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_EXTENDED_FRAME_BOUNDS as u32,
        &mut rc as *mut RECT as *mut c_void,
        std::mem::size_of::<RECT>() as u32,
    );
    if hr == 0 && rc.right > rc.left && rc.bottom > rc.top {
        return Some(RectI32::new(rc.left, rc.top, rc.right, rc.bottom));
    }
    let mut rc2: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut rc2) != 0 && rc2.right > rc2.left && rc2.bottom > rc2.top {
        Some(RectI32::new(rc2.left, rc2.top, rc2.right, rc2.bottom))
    } else {
        None
    }
}

/// # Safety
///
/// `hwnd` must be a valid window handle owned by the current process. An invalid
/// handle makes the underlying call fail, which is handled by the return value.
unsafe fn get_raw_rect(hwnd: HWND) -> Option<RectI32> {
    let mut rc: RECT = std::mem::zeroed();
    if GetWindowRect(hwnd, &mut rc) != 0 && rc.right > rc.left && rc.bottom > rc.top {
        Some(RectI32::new(rc.left, rc.top, rc.right, rc.bottom))
    } else {
        None
    }
}

/// # Safety
///
/// `hwnd` must be a valid window handle owned by the current process. An invalid
/// handle makes the underlying call fail, which is handled by the return value.
unsafe fn is_cloaked(hwnd: HWND) -> Option<u32> {
    let mut v: u32 = 0;
    let hr = DwmGetWindowAttribute(
        hwnd,
        DWMWA_CLOAKED as u32,
        &mut v as *mut u32 as *mut c_void,
        std::mem::size_of::<u32>() as u32,
    );
    if hr == 0 {
        Some(v)
    } else {
        None
    }
}

/// # Safety
///
/// No caller preconditions: the function performs only string comparisons.
unsafe fn blocked_class(cls: &str) -> bool {
    if cls.is_empty() {
        return true;
    }
    const BLOCKED: &[&str] = &[
        "Shell_TrayWnd",
        "Shell_SecondaryTrayWnd",
        "Progman",
        "WorkerW",
        "LumenDockDaemonWnd",
        "ApplicationFrameWindow",
        "tooltips_class32",
        "SysListView32",
        "TrayNotifyWnd",
        "TrayShowDesktopButtonWClass",
        "Windows.UI.Core.CoreWindow",
        "Xaml_WindowedPopupClass",
        "Popup",
        "Overlay",
        "ToolTip",
        "TaskManagerWindow",
    ];
    BLOCKED.iter().any(|b| cls.eq_ignore_ascii_case(b)) || cls.starts_with("Shell_")
}

/// # Safety
///
/// `hwnd` must be a valid window handle or null; invalid handles are rejected by
/// the internal `IsWindow` check before any attribute is read.
unsafe fn window_eligible(hwnd: HWND, for_restore: bool) -> bool {
    if hwnd.is_null() || IsWindow(hwnd) == 0 {
        return false;
    }
    if GetAncestor(hwnd, GA_ROOT) != hwnd {
        return false;
    }
    let style = GetWindowLongPtrW(hwnd, GWL_STYLE);
    if (style & WS_CHILD as isize) != 0 {
        return false;
    }
    let exstyle = GetWindowLongPtrW(hwnd, GWL_EXSTYLE);
    if (exstyle & WS_EX_TOOLWINDOW as isize) != 0 {
        return false;
    }
    let mut cls_buf = [0u16; 128];
    let n = GetClassNameW(hwnd, cls_buf.as_mut_ptr(), cls_buf.len() as i32);
    if n <= 0 {
        return false;
    }
    let cls = String::from_utf16_lossy(&cls_buf[..n as usize]);
    if blocked_class(&cls) {
        return false;
    }
    let iconic = IsIconic(hwnd) != 0;
    let visible = IsWindowVisible(hwnd) != 0;
    if for_restore {
        if !iconic {
            return false;
        }
    } else if !visible || iconic {
        return false;
    }
    // Size check: use normal placement when minimized.
    let w_h = if iconic {
        let mut wp: WINDOWPLACEMENT = std::mem::zeroed();
        wp.length = std::mem::size_of::<WINDOWPLACEMENT>() as u32;
        if GetWindowPlacement(hwnd, &mut wp) != 0 {
            (
                wp.rcNormalPosition.right - wp.rcNormalPosition.left,
                wp.rcNormalPosition.bottom - wp.rcNormalPosition.top,
            )
        } else {
            (0, 0)
        }
    } else {
        match get_ext_rect(hwnd) {
            Some(r) => (r.width(), r.height()),
            None => (0, 0),
        }
    };
    !(w_h.0 < 40 || w_h.1 < 40)
}

fn create_event(name: &str) -> HANDLE {
    let w = wide(name);
    unsafe { CreateEventW(std::ptr::null(), 1, 0, w.as_ptr()) }
}
fn open_event(name: &str) -> HANDLE {
    let w = wide(name);
    unsafe { OpenEventW(EVENT_MODIFY_STATE, 0, w.as_ptr()) }
}

/// Closes every non-null handle in `handles` exactly once. Used by the partial-creation failure
/// paths so no event or section outlives a failed `begin_animation`.
/// # Safety
///
/// Each element of `handles` must be a valid handle owned by the caller or null.
/// Every non-null handle is closed exactly once.
unsafe fn close_handles(handles: &[HANDLE]) {
    for h in handles {
        if !h.is_null() {
            CloseHandle(*h);
        }
    }
}

/// A named file mapping created by the hook and consumed by the daemon.
///
/// Ownership is explicit: `create` returns a mapped view; `into_handle` unmaps the
/// view and transfers the section handle to the cleanup path; `close` unmaps and
/// closes both. There is intentionally no `Drop` implementation.
struct SharedSection {
    handle: HANDLE,
    view: windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS,
    ptr: *mut u8,
    size: usize,
}

impl SharedSection {
    /// Creates the named section (header + pixel area) and keeps the view mapped so pixels can be
    /// written straight into shared memory (single copy, no intermediate pixel Vec).
    /// # Safety
    ///
    /// No caller preconditions: the total size is validated with `checked_add`, and
    /// all Windows calls are null-checked before use.
    unsafe fn create(
        pid: u32,
        seq: u32,
        header: &SnapshotHeader,
        pixel_bytes: usize,
    ) -> Option<Self> {
        let name = snapshot_section_name(pid, seq);
        let wname = wide(&name);
        let size = SNAPSHOT_HEADER_SIZE.checked_add(pixel_bytes)?;
        let h = CreateFileMappingW(
            -1isize as HANDLE,
            std::ptr::null(),
            PAGE_READWRITE,
            (size >> 32) as u32,
            (size & 0xFFFF_FFFF) as u32,
            wname.as_ptr(),
        );
        if h.is_null() {
            return None;
        }
        let view = MapViewOfFile(h, FILE_MAP_WRITE | FILE_MAP_READ, 0, 0, size);
        if view.Value.is_null() {
            CloseHandle(h);
            return None;
        }
        let ptr = view.Value as *mut u8;
        std::ptr::write_unaligned(ptr as *mut SnapshotHeader, *header);
        Some(Self {
            handle: h,
            view,
            ptr,
            size,
        })
    }
    /// # Safety
    ///
    /// `self` must be a `SharedSection` produced by `create` with a non-null view.
    unsafe fn pixels_ptr(&self) -> *mut u8 {
        self.ptr.add(SNAPSHOT_HEADER_SIZE)
    }
    /// # Safety
    ///
    /// `self.size` must be at least `SNAPSHOT_HEADER_SIZE` (enforced by `saturating_sub`).
    unsafe fn pixel_len(&self) -> usize {
        self.size.saturating_sub(SNAPSHOT_HEADER_SIZE)
    }
    /// Unmaps the view but hands the section handle to the caller; the mapping object must stay
    /// alive until the daemon has opened and consumed it, so the handle is closed later by the
    /// cleanup thread, never on the hook's critical path.
    /// # Safety
    ///
    /// Consumes `self`. The caller takes ownership of the returned section handle and
    /// must close it after the daemon has opened and consumed the section.
    unsafe fn into_handle(mut self) -> HANDLE {
        if !self.ptr.is_null() {
            UnmapViewOfFile(self.view);
            self.view.Value = std::ptr::null_mut();
            self.ptr = std::ptr::null_mut();
        }
        self.handle
    }
    /// # Safety
    ///
    /// Consumes `self`; unmaps the view and closes the handle. Must be called at most
    /// once for a given section.
    unsafe fn close(mut self) {
        if !self.ptr.is_null() {
            UnmapViewOfFile(self.view);
            self.view.Value = std::ptr::null_mut();
            self.ptr = std::ptr::null_mut();
        }
        if !self.handle.is_null() {
            CloseHandle(self.handle);
        }
    }
}

/// Captures the window straight into `dst` (BGRA, top-down, `ext`-sized) through the shared
/// DPI-aware capture implementation. Returns whether the alpha channel had to be forced
/// opaque. Returns `None` on failure (PrintWindow failure, invalid geometry, blank capture)
/// so the caller falls back to the native window operation instead of animating a blank ghost.
///
/// # Safety
///
/// `hwnd` must be a valid window handle. `dst` must point to a writable buffer of at least
/// `dst_len` bytes; the shared capture validates all sizes before writing.
unsafe fn capture_into(
    hwnd: HWND,
    ext: RectI32,
    raw: RectI32,
    dst: *mut u8,
    dst_len: usize,
) -> Option<lumen_capture::CaptureInfo> {
    if dst.is_null() || dst_len == 0 {
        return None;
    }
    let dst_slice = std::slice::from_raw_parts_mut(dst, dst_len);
    match lumen_capture::capture_window_into(hwnd, ext, raw, dst_slice) {
        Ok(info) => Some(info),
        Err(e) => {
            if trace_path().is_some() {
                eprintln!("[hook] capture failed: {e}");
            }
            None
        }
    }
}

struct DoneHandles {
    done: HANDLE,
    uncloak: HANDLE,
    uncloaked: HANDLE,
    uncloak_failed: HANDLE,
    mapped: HANDLE,
    first_frame: HANDLE,
    cancel: HANDLE,
    capture_ready: HANDLE,
    section: HANDLE,
    daemon_proc: HANDLE,
    seq: u32,
    window_generation: u32,
    trace: [i64; 6],
    caller_pid: u32,
    target_pid: u32,
    role: &'static str,
    dir: &'static str,
    decision: &'static str,
    reason: &'static str,
    pw_ms: f64,
    capture_ms: f64,
    capture_total_ms: f64,
    post_ms: f64,
    gate_wait_ms: f64,
    orig_start_qpc: i64,
    cloak: CloakDiag,
    gate_cancelled: bool,
}

struct CleanupData {
    hwnd: isize,
    is_restore: bool,
    we_cloaked: bool,
    done_event: HANDLE,
    uncloak_event: HANDLE,
    uncloaked_event: HANDLE,
    uncloak_failed_event: HANDLE,
    mapped_event: HANDLE,
    first_frame_event: HANDLE,
    cancel_event: HANDLE,
    section_handle: HANDLE,
    capture_ready_event: HANDLE,
    daemon_proc: HANDLE,
    seq: u32,
    window_generation: u32,
    trace: [i64; 6],
    caller_pid: u32,
    target_pid: u32,
    role: &'static str,
    dir: &'static str,
    decision: &'static str,
    reason: &'static str,
    pw_ms: f64,
    capture_ms: f64,
    capture_total_ms: f64,
    post_ms: f64,
    gate_wait_ms: f64,
    orig_start_qpc: i64,
    cloak: CloakDiag,
    gate_cancelled: bool,
    hook_return: Arc<AtomicI64>,
}

#[derive(Clone, Copy)]
struct HookStartInfo {
    caller_pid: u32,
    target_pid: u32,
    role: &'static str,
    t0_qpc: i64,
}

#[derive(Clone, Copy)]
struct FallbackTrace {
    caller_pid: u32,
    target_pid: u32,
    hwnd: isize,
    role: &'static str,
    op: &'static str,
    decision: &'static str,
    reason: &'static str,
    t0_qpc: i64,
    api_enter_qpc: i64,
    api_return_qpc: i64,
    cancel: CancelTrace,
    cloak: CloakDiag,
    capture_ms: f64,
    pw_ms: f64,
}

enum MinimizeOutcome {
    Animate(Box<DoneHandles>),
    Fallback(FallbackTrace),
    Skip,
}

#[derive(Clone, Copy)]
struct RestoreAnimate {
    we_cloaked: bool,
    start: HookStartInfo,
    orig_start_qpc: i64,
    cloak: CloakDiag,
}

enum RestoreOutcome {
    Animate(RestoreAnimate),
    Fallback(FallbackTrace),
    Skip,
}

#[derive(Clone, Copy)]
struct ZoomAnimate {
    kind: u32,
    we_cloaked: bool,
    old_ext: RectI32,
    old_raw: RectI32,
    start: HookStartInfo,
    orig_start_qpc: i64,
    cloak: CloakDiag,
}

enum ZoomOutcome {
    Animate(ZoomAnimate),
    Fallback(FallbackTrace),
    Skip,
}

/// Waits for `ev` while also watching the daemon process. Returns true only if `ev` was signaled.
///
/// # Safety
///
/// `ev` may be null (rejected immediately); `proc` may be null (single-wait path).
/// Both must be valid handles when non-null.
unsafe fn wait_event_or_daemon(ev: HANDLE, proc: HANDLE, timeout: u32) -> bool {
    if ev.is_null() {
        return false;
    }
    if !proc.is_null() {
        let handles = [ev, proc];
        WaitForMultipleObjects(2, handles.as_ptr(), 0, timeout) == 0
    } else {
        WaitForSingleObject(ev, timeout) == 0
    }
}

/// Releases everything `begin_animation` handed over. Runs off the hook thread (`wait == true`);
/// the only `wait == false` caller is a failed `CreateThread`, where the hook thread must not
/// block and the window state is rolled back locally right away.
///
/// Section handle ownership: the daemon signals `mapped` only after it has opened, mapped and
/// copied the section, so on that signal our handle is no longer needed. Closing our own handle
/// can never invalidate a view the daemon already holds (the section object stays alive while any
/// handle or view references it). A bounded wait that times out is therefore not proof that the
/// daemon never opened the section — worst case the daemon's later `OpenFileMappingW` fails and
/// the animation is dropped; it can never produce a torn read.
///
/// # Safety
///
/// `param` must be a pointer produced by `Box::into_raw` for a `CleanupData`. The
/// function takes ownership of the box and frees it; the caller must not use or free
/// it afterwards.
unsafe fn cleanup_impl(param: *mut c_void, wait: bool) -> u32 {
    let mut data = Box::from_raw(param as *mut CleanupData);
    let hwnd = data.hwnd as HWND;
    let mut daemon_alive = wait;

    if wait {
        if data.is_restore && data.we_cloaked {
            // Restore: the uncloak handshake comes first. The daemon has already opened the
            // section, captured and presented frame 0 before it asks for the uncloak.
            if wait_event_or_daemon(data.uncloak_event, data.daemon_proc, DONE_WAIT_MS) {
                data.cloak.uncloak_requested = true;
                if IsWindow(hwnd) != 0 {
                    // DWM cloak must be cleared by the window-owning process; verify with
                    // readback and bounded retries, never signal success on failure.
                    let (ok, attempts, hr) = uncloak_verified(hwnd, 3);
                    data.cloak.uncloak_succeeded = ok;
                    data.cloak.uncloak_retries = if ok {
                        attempts.saturating_sub(1)
                    } else {
                        attempts
                    };
                    if ok {
                        if !data.uncloaked_event.is_null() {
                            SetEvent(data.uncloaked_event);
                        }
                    } else {
                        data.cloak.fallback_reason = "uncloak_failed";
                        eprintln!(
                            "[hook] uncloak failed after {attempts} attempts hr=0x{:08X} hwnd=0x{:X}",
                            hr as u32, hwnd as usize
                        );
                        if !data.uncloak_failed_event.is_null() {
                            SetEvent(data.uncloak_failed_event);
                        }
                    }
                } else {
                    data.cloak.uncloak_succeeded = true;
                    if !data.uncloaked_event.is_null() {
                        SetEvent(data.uncloaked_event);
                    }
                }
            } else {
                daemon_alive = false;
            }
        } else if !data.mapped_event.is_null() {
            // Minimize (and app-cloaked restore): hold the section until the daemon acknowledges
            // that it consumed it. Bounded: the wait only limits how long we keep our handle.
            let _ = wait_event_or_daemon(data.mapped_event, data.daemon_proc, MAPPED_WAIT_MS);
        }
    }

    close_handles(&[
        data.section_handle,
        data.mapped_event,
        data.uncloak_event,
        data.uncloaked_event,
        data.uncloak_failed_event,
    ]);

    if wait
        && daemon_alive
        && !wait_event_or_daemon(data.done_event, data.daemon_proc, DONE_WAIT_MS)
    {
        daemon_alive = false;
    }
    let first_frame_presented =
        !data.first_frame_event.is_null() && WaitForSingleObject(data.first_frame_event, 0) == 0;

    if IsWindow(hwnd) != 0 {
        if data.we_cloaked && (!daemon_alive || !data.cloak.uncloak_succeeded) {
            // Final bounded recovery attempt after the daemon finished (or died) so a transient
            // uncloak failure never leaves the window hidden on the first try alone. Persistent
            // API failures are explicitly reported via uncloak_succeeded=0 / uncloak_failed.
            data.cloak.uncloak_requested = true;
            let (ok, attempts, hr) = uncloak_verified(hwnd, 3);
            log_cloak_fallback(&mut data.cloak, ok, attempts, hr, hwnd);
        }
        let _ = set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
        clear_active_token(hwnd, data.seq);
    }
    if data.is_restore && data.decision == "animate" && !first_frame_presented {
        data.decision = "failed";
        data.reason = "first_frame_failed";
    }
    if !wait && !data.is_restore && data.decision == "animate" {
        data.decision = "failed";
        data.reason = "cleanup_thread_failed";
    }
    let mut hret = data.hook_return.load(Ordering::SeqCst);
    if hret == 0 {
        let t0 = Instant::now();
        while hret == 0 && t0.elapsed() < Duration::from_millis(5) {
            std::thread::yield_now();
            hret = data.hook_return.load(Ordering::SeqCst);
        }
        if hret == 0 {
            hret = trace_qpc();
        }
    }
    trace_hook_cleanup(&data, hret, first_frame_presented);
    // Closed last: the daemon may still use the first-frame / done events until the animation ends.
    close_handles(&[
        data.first_frame_event,
        data.done_event,
        data.cancel_event,
        data.capture_ready_event,
    ]);
    if !data.daemon_proc.is_null() {
        CloseHandle(data.daemon_proc);
    }
    if let Ok(mut set) = in_flight().lock() {
        set.remove(&data.hwnd);
    }
    remove_active(data.hwnd);
    drop(data);
    0
}

unsafe fn log_cloak_fallback(diag: &mut CloakDiag, ok: bool, attempts: u32, hr: i32, hwnd: HWND) {
    diag.uncloak_succeeded = ok;
    let retries = if ok {
        attempts.saturating_sub(1)
    } else {
        attempts
    };
    diag.uncloak_retries = diag.uncloak_retries.saturating_add(retries);
    if !ok {
        diag.fallback_reason = "uncloak_failed";
        eprintln!(
            "[hook] uncloak failed after {attempts} attempts hr=0x{:08X} hwnd=0x{:X}",
            hr as u32, hwnd as usize
        );
    } else if diag.fallback_reason == "uncloak_failed" {
        diag.fallback_reason = "";
    }
}

/// # Safety
///
/// Called as a thread start routine via `CreateThread`. `param` is the `*mut CleanupData`
/// produced by `Box::into_raw` in `start_cleanup`; ownership transfers to this thread.
unsafe extern "system" fn cleanup_thread(param: *mut c_void) -> u32 {
    cleanup_impl(param, true)
}

/// Appends one trace line per animation when `LUMEN_TRACE_FILE` is set (off by default).
///
/// # Safety
///
/// `data` must be a valid `&CleanupData` for the duration of the call.
unsafe fn trace_hook_cleanup(data: &CleanupData, t_hook_return: i64, presented: bool) {
    if trace_path().is_none() {
        return;
    }
    let dir = data.dir;
    let t_api_return = if data.trace[4] != 0 {
        data.trace[4]
    } else {
        t_hook_return
    };
    let t_api_enter = data.orig_start_qpc;
    let orig_ms = if t_api_enter != 0 {
        qpc_ms(t_api_enter, t_api_return)
    } else {
        0.0
    };
    let pre_api_ms = if data.trace[0] != 0 && t_api_enter != 0 {
        qpc_ms(data.trace[0], t_api_enter)
    } else {
        0.0
    };
    let post_api_ms = if t_api_return != 0 {
        qpc_ms(t_api_return, t_hook_return)
    } else {
        0.0
    };
    let total_ms = if data.trace[0] != 0 {
        qpc_ms(data.trace[0], t_hook_return)
    } else {
        0.0
    };
    let hook_added_ms = total_ms - orig_ms;
    let c = data.cloak;
    let fb = if !c.fallback_reason.is_empty() {
        c.fallback_reason
    } else {
        "none"
    };
    let state = if presented {
        "animate_presented"
    } else if data.decision == "failed" {
        "failed"
    } else if data.gate_cancelled {
        "cancelled"
    } else if data.decision == "native_fallback" {
        "native_fallback"
    } else {
        data.decision
    };
    let retry_count = c.retries.saturating_add(c.uncloak_retries);
    let line = format!(
        "HOOKTRACE seq={} dir={} pid={} hwnd=0x{:X} caller_pid={} target_pid={} caller_role={} t0={} t1={} t2={} t3={} t9={} api_enter={} api_return={} t_hook_return={} gate={} orig_start={} pw_ms={:.2} capture_ms={:.2} capture_total_ms={:.2} post_ms={:.2} gate_wait_ms={:.2} pre_api_ms={:.2} orig_ms={:.2} api_ms={:.2} post_api_ms={:.2} total_hold_ms={:.2} hook_added_ms={:.2} decision={} reason={} presented={} animate_requested=1 animate_started=1 animate_presented={} state={} cancel_requested=0 cancel_sent=0 cancel_ack=0 cancel_direct=0 cancel_confirm=none cancel_wait_ms=0.00 cloak_requested={} cloak_succeeded={} cloak_retries={} uncloak_requested={} uncloak_succeeded={} uncloak_retries={} retry_count={} fallback_reason={}\n",
        data.seq,
        dir,
        GetCurrentProcessId(),
        data.hwnd,
        data.caller_pid,
        data.target_pid,
        data.role,
        data.trace[0],
        data.trace[1],
        data.trace[2],
        data.trace[3],
        t_api_return,
        t_api_enter,
        t_api_return,
        t_hook_return,
        data.trace[5],
        data.orig_start_qpc,
        data.pw_ms,
        data.capture_ms,
        data.capture_total_ms,
        data.post_ms,
        data.gate_wait_ms,
        pre_api_ms,
        orig_ms,
        orig_ms,
        post_api_ms,
        total_ms,
        hook_added_ms,
        data.decision,
        data.reason,
        if presented { 1 } else { 0 },
        if presented { 1 } else { 0 },
        state,
        if c.requested { 1 } else { 0 },
        if c.succeeded { 1 } else { 0 },
        c.retries,
        if c.uncloak_requested { 1 } else { 0 },
        if c.uncloak_succeeded { 1 } else { 0 },
        c.uncloak_retries,
        retry_count,
        fb
    );
    write_trace_line(&line);
}

/// Logs a Hook call that intentionally fell back to the native operation (cross-process caller,
/// budget/in-flight bailout, DWM cloak failure, daemon unavailable). `t_hook_return` is the
/// final timestamp right before the Hook callback returns to the caller.
unsafe fn trace_hook_fallback(f: &FallbackTrace, t_hook_return: i64) {
    if trace_path().is_none() {
        return;
    }
    let t0 = f.t0_qpc;
    let api_enter = f.api_enter_qpc;
    let api_return = f.api_return_qpc;
    let orig_ms = if api_enter != 0 && api_return != 0 {
        qpc_ms(api_enter, api_return)
    } else {
        0.0
    };
    let pre_api_ms = if t0 != 0 && api_enter != 0 {
        qpc_ms(t0, api_enter)
    } else {
        0.0
    };
    let post_api_ms = if api_return != 0 && t_hook_return != 0 {
        qpc_ms(api_return, t_hook_return)
    } else {
        0.0
    };
    let total_ms = if t0 != 0 && t_hook_return != 0 {
        qpc_ms(t0, t_hook_return)
    } else {
        orig_ms + pre_api_ms + post_api_ms
    };
    let hook_added_ms = total_ms - orig_ms;
    let c = f.cancel;
    let k = f.cloak;
    let fb = if !k.fallback_reason.is_empty() {
        k.fallback_reason
    } else {
        "none"
    };
    let line = format!(
        "HOOKTRACE seq=0 dir={} pid={} hwnd=0x{:X} caller_pid={} target_pid={} caller_role={} t0={} t1=0 t2=0 t3=0 t9={} api_enter={} api_return={} t_hook_return={} gate=0 orig_start={} pw_ms={:.2} capture_ms={:.2} capture_total_ms=0.00 post_ms=0.00 gate_wait_ms=0.00 pre_api_ms={:.2} orig_ms={:.2} api_ms={:.2} post_api_ms={:.2} total_hold_ms={:.2} hook_added_ms={:.2} decision={} reason={} presented=0 animate_requested=0 animate_started=0 animate_presented=0 state=native_fallback cancel_requested={} cancel_sent={} cancel_ack={} cancel_direct={} cancel_confirm={} cancel_wait_ms={:.2} cancel_ghost_before={} cancel_ghost_after={} cloak_requested={} cloak_succeeded={} cloak_retries={} uncloak_requested={} uncloak_succeeded={} uncloak_retries={} retry_count={} fallback_reason={}\n",
        f.op,
        GetCurrentProcessId(),
        f.hwnd,
        f.caller_pid,
        f.target_pid,
        f.role,
        t0,
        api_return,
        api_enter,
        api_return,
        t_hook_return,
        api_enter,
        f.pw_ms,
        f.capture_ms,
        pre_api_ms,
        orig_ms,
        orig_ms,
        post_api_ms,
        total_ms,
        hook_added_ms,
        f.decision,
        f.reason,
        if c.sent || c.direct { 1 } else { 0 },
        if c.sent { 1 } else { 0 },
        if c.acked { 1 } else { 0 },
        if c.direct { 1 } else { 0 },
        if c.confirm_kind.is_empty() { "none" } else { c.confirm_kind },
        c.wait_ms,
        c.visible_before,
        c.visible_after,
        if k.requested { 1 } else { 0 },
        if k.succeeded { 1 } else { 0 },
        k.retries,
        if k.uncloak_requested { 1 } else { 0 },
        if k.uncloak_succeeded { 1 } else { 0 },
        k.uncloak_retries,
        k.retries.saturating_add(k.uncloak_retries),
        fb
    );
    write_trace_line(&line);
}

/// # Safety
///
/// `hwnd` must be a valid window handle. `handles` must contain valid handles (or
/// null) owned by the caller; ownership of the section handle transfers to the
/// cleanup thread.
struct BeginFailure {
    reason: &'static str,
    capture_ms: f64,
    pw_ms: f64,
}
impl BeginFailure {
    fn reason(reason: &'static str) -> Self {
        Self {
            reason,
            capture_ms: 0.0,
            pw_ms: 0.0,
        }
    }
}

unsafe fn start_cleanup(
    hwnd: HWND,
    is_restore: bool,
    we_cloaked: bool,
    handles: DoneHandles,
    hook_return: Arc<AtomicI64>,
) {
    let mut trace = handles.trace;
    if trace[4] == 0 {
        trace[4] = trace_qpc();
    }
    let data = Box::new(CleanupData {
        hwnd: hwnd as isize,
        is_restore,
        we_cloaked,
        done_event: handles.done,
        uncloak_event: handles.uncloak,
        uncloaked_event: handles.uncloaked,
        uncloak_failed_event: handles.uncloak_failed,
        mapped_event: handles.mapped,
        first_frame_event: handles.first_frame,
        cancel_event: handles.cancel,
        section_handle: handles.section,
        capture_ready_event: handles.capture_ready,
        daemon_proc: handles.daemon_proc,
        seq: handles.seq,
        window_generation: handles.window_generation,
        trace,
        caller_pid: handles.caller_pid,
        target_pid: handles.target_pid,
        role: handles.role,
        dir: handles.dir,
        decision: handles.decision,
        reason: handles.reason,
        pw_ms: handles.pw_ms,
        capture_ms: handles.capture_ms,
        capture_total_ms: handles.capture_total_ms,
        post_ms: handles.post_ms,
        gate_wait_ms: handles.gate_wait_ms,
        orig_start_qpc: handles.orig_start_qpc,
        cloak: handles.cloak,
        gate_cancelled: handles.gate_cancelled,
        hook_return: Arc::clone(&hook_return),
    });
    let ptr = Box::into_raw(data) as *mut c_void;
    let th = CreateThread(
        std::ptr::null(),
        0,
        Some(cleanup_thread),
        ptr,
        0,
        std::ptr::null_mut(),
    );
    if th.is_null() {
        // No thread: release here instead of blocking the hook thread on any wait.
        hook_return.store(trace_qpc(), Ordering::SeqCst);
        cleanup_impl(ptr, false);
    } else {
        CloseHandle(th);
    }
}

/// Sends a minimize/restore event to the daemon.
///
/// The snapshot (minimize) is written straight into the shared section and the daemon is
/// notified with `PostMessageW`; the hook thread returns right afterwards and never waits for the
/// mapping acknowledgement or for the first frame. Every handle created here is handed to the
/// caller through `DoneHandles`, or closed here if anything fails.
///
/// # Safety
///
/// `hwnd` must be a valid window handle.
unsafe fn begin_animation(
    hwnd: HWND,
    is_restore: bool,
    we_cloaked: bool,
    gate_first_frame: bool,
    event_kind: u32,
    rect_override: Option<(RectI32, RectI32)>,
) -> Result<DoneHandles, BeginFailure> {
    let daemon_hwnd = DAEMON_HWND.load(Ordering::SeqCst) as HWND;
    let msg = HOOK_MSG.load(Ordering::Relaxed);
    if daemon_hwnd.is_null() || msg == 0 {
        return Err(BeginFailure::reason("daemon_unavailable"));
    }
    let daemon_proc = duplicate_daemon_proc();
    if daemon_proc.is_null() {
        return Err(BeginFailure::reason("daemon_unavailable"));
    }
    let pid = GetCurrentProcessId();
    let tid = GetCurrentThreadId();
    let seq = SEQ.fetch_add(1, Ordering::Relaxed);
    let (target_pid, target_tid) = target_pid_tid(hwnd);
    if target_pid == 0 {
        CloseHandle(daemon_proc);
        return Err(BeginFailure::reason("target_identity_unavailable"));
    }
    let (ext, raw) = match rect_override {
        Some((e, r)) => (e, r),
        None => {
            let Some(ext) = get_ext_rect(hwnd) else {
                CloseHandle(daemon_proc);
                return Err(BeginFailure::reason("capture_rect_unavailable"));
            };
            let raw = get_raw_rect(hwnd).unwrap_or(ext);
            (ext, raw)
        }
    };
    let role = caller_role(pid, target_pid).as_str();
    let (mut cx, mut cy) = (0i32, 0i32);
    let mut pt: windows_sys::Win32::Foundation::POINT = std::mem::zeroed();
    if GetCursorPos(&mut pt) != 0 {
        cx = pt.x;
        cy = pt.y;
    }
    let dpi = {
        let d = GetDpiForWindow(hwnd);
        if d == 0 {
            96
        } else {
            d
        }
    };
    let gen_prop = wide(SNAPSHOT_GENERATION_PROP);
    let window_generation = if is_restore {
        read_generation(hwnd, &gen_prop)
    } else {
        write_generation(hwnd, &gen_prop, seq)
    };
    let target_create_time = if target_pid == pid {
        current_process_ctime()
    } else {
        0
    };

    let mut header = SnapshotHeader {
        magic: SNAPSHOT_MAGIC,
        version: PROTOCOL_VERSION,
        hwnd: hwnd as usize as u64,
        rect: ext,
        raw_rect: raw,
        cursor_x: cx,
        cursor_y: cy,
        dpi,
        source_pid: pid,
        source_tid: tid,
        target_pid,
        target_tid,
        target_create_time,
        seq,
        event_kind,
        flags: (if gate_first_frame {
            FLAG_GATE_FIRST_FRAME
        } else {
            0
        }) | (if we_cloaked { FLAG_WE_CLOAKED } else { 0 }),
        window_generation,
        ..Default::default()
    };

    // Size the pixel area before creating the section so the capture can write straight into it.
    let pixel_bytes: usize = if is_restore {
        0
    } else {
        let (w, h) = (ext.width(), ext.height());
        if w <= 0 || h <= 0 || (w as i64) * (h as i64) > MAX_SNAPSHOT_PIXELS as i64 {
            CloseHandle(daemon_proc);
            return Err(BeginFailure::reason("snapshot_too_large"));
        }
        let Some(bytes) = (w as usize)
            .checked_mul(h as usize)
            .and_then(|n| n.checked_mul(4))
        else {
            CloseHandle(daemon_proc);
            return Err(BeginFailure::reason("capture_size_overflow"));
        };
        header.width = w as u32;
        header.height = h as u32;
        header.stride = header.width * 4;
        bytes
    };

    let tracing = trace_path().is_some();
    let t0 = TRACE_T0.with(|c| c.get());
    let mapped_ev = create_event(&mapped_event_name(pid, seq));
    let ff_ev = create_event(&first_frame_event_name(pid, seq));
    let done_ev = create_event(&done_event_name(pid, seq));
    let uncloak_ev = create_event(&uncloak_event_name(pid, seq));
    let uncloaked_ev = create_event(&uncloaked_event_name(pid, seq));
    let uncloak_failed_ev = create_event(&uncloak_failed_event_name(pid, seq));
    let cancel_ev = create_event(&cancel_event_name(pid, seq));
    let capture_ready_ev = create_event(&capture_ready_event_name(pid, seq));
    let events = [
        mapped_ev,
        ff_ev,
        done_ev,
        uncloak_ev,
        uncloaked_ev,
        uncloak_failed_ev,
        cancel_ev,
        capture_ready_ev,
    ];
    if events.iter().any(|h| h.is_null()) {
        close_handles(&events);
        CloseHandle(daemon_proc);
        return Err(BeginFailure::reason("event_create_failed"));
    }

    let section = match SharedSection::create(pid, seq, &header, pixel_bytes) {
        Some(s) => s,
        None => {
            close_handles(&events);
            CloseHandle(daemon_proc);
            return Err(BeginFailure::reason("section_create_failed"));
        }
    };
    let t1 = if tracing { trace_qpc() } else { 0 };

    // Budget check before touching PrintWindow: setup/event creation must not already consume
    // the capture budget. Otherwise cancel the animation before capturing.
    if !is_restore && t0 != 0 {
        let pre_delay_ms = test_env_ms("LUMEN_TEST_PRE_CAPTURE_DELAY_MS");
        if pre_delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(pre_delay_ms));
        }
        let setup_elapsed_ms = qpc_ms(t0, trace_qpc());
        if setup_elapsed_ms > CAPTURE_PRE_BUDGET_MS {
            section.close();
            close_handles(&events);
            CloseHandle(daemon_proc);
            return Err(BeginFailure {
                reason: "capture_budget_before_printwindow",
                capture_ms: 0.0,
                pw_ms: 0.0,
            });
        }
    }

    let mut pw_ms = 0.0f64;
    let mut capture_total_ms = 0.0f64;
    // Notify the daemon before capturing so it can create the Ghost window / GDI / canvas in
    // parallel with PrintWindow. The daemon reads no pixels and shows nothing until the
    // `capture_ready` event is signaled after capture + budget verification.
    write_active_token(hwnd, window_generation, seq);
    register_active(hwnd, cancel_ev, done_ev);
    if PostMessageW(daemon_hwnd, msg, seq as WPARAM, pid as LPARAM) == 0 {
        remove_active(hwnd as isize);
        clear_active_token(hwnd, seq);
        section.close();
        close_handles(&events);
        CloseHandle(daemon_proc);
        return Err(BeginFailure::reason("post_message_failed"));
    }
    let t_post = trace_qpc();
    let t3 = if tracing { t_post } else { 0 };
    let post_ms = if t1 != 0 && t_post >= t1 {
        qpc_ms(t1, t_post)
    } else {
        0.0
    };
    let mut capture_ms = 0.0f64;
    let t2;
    if !is_restore {
        // DIB pixels go straight into shared memory: no intermediate frame buffer, one copy.
        let cap_start = trace_qpc();
        match capture_into(hwnd, ext, raw, section.pixels_ptr(), section.pixel_len()) {
            Some(info) => {
                pw_ms = info.printwindow_ms;
                capture_total_ms = info.total_ms;
            }
            None => {
                remove_active(hwnd as isize);
                clear_active_token(hwnd, seq);
                SetEvent(cancel_ev);
                SetEvent(done_ev);
                section.close();
                close_handles(&events);
                CloseHandle(daemon_proc);
                return Err(BeginFailure {
                    reason: "capture_failed",
                    capture_ms: 0.0,
                    pw_ms: 0.0,
                });
            }
        }
        let cap_end = trace_qpc();
        capture_ms = qpc_ms(cap_start, cap_end);
        t2 = if tracing { cap_end } else { 0 };
        let post_delay_ms = test_env_ms("LUMEN_TEST_CAPTURE_POST_DELAY_MS");
        if post_delay_ms > 0 {
            std::thread::sleep(Duration::from_millis(post_delay_ms));
        }
        if t0 != 0 {
            let elapsed_from_entry_ms = qpc_ms(t0, trace_qpc());
            if elapsed_from_entry_ms > CAPTURE_BUDGET_MS {
                remove_active(hwnd as isize);
                clear_active_token(hwnd, seq);
                SetEvent(cancel_ev);
                SetEvent(done_ev);
                section.close();
                close_handles(&events);
                CloseHandle(daemon_proc);
                return Err(BeginFailure {
                    reason: "capture_over_budget",
                    capture_ms,
                    pw_ms,
                });
            }
        }
        // Publish fully written pixels to the daemon (event wait orders shared-memory reads).
        SetEvent(capture_ready_ev);
    } else {
        t2 = t3;
        SetEvent(capture_ready_ev);
    }

    let dir = match event_kind {
        EVENT_KIND_RESTORE_BEGIN => "restore",
        EVENT_KIND_MAXIMIZE_BEGIN => "maximize",
        EVENT_KIND_UNMAXIMIZE_BEGIN => "unmaximize",
        _ => "minimize",
    };
    Ok(DoneHandles {
        done: done_ev,
        uncloak: uncloak_ev,
        uncloaked: uncloaked_ev,
        uncloak_failed: uncloak_failed_ev,
        mapped: mapped_ev,
        first_frame: ff_ev,
        cancel: cancel_ev,
        capture_ready: capture_ready_ev,
        section: section.into_handle(),
        daemon_proc,
        seq,
        window_generation,
        trace: [t0, t1, t2, t3, 0, 0],
        caller_pid: pid,
        target_pid,
        role,
        dir,
        decision: "animate",
        reason: "",
        pw_ms,
        capture_ms,
        capture_total_ms,
        post_ms,
        gate_wait_ms: 0.0,
        orig_start_qpc: 0,
        cloak: CloakDiag::default(),
        gate_cancelled: false,
    })
}

/// # Safety
///
/// `hwnd` must be a valid window handle.
#[allow(clippy::too_many_arguments)]
fn make_fallback(
    caller_pid: u32,
    target_pid: u32,
    hwnd: HWND,
    role: &'static str,
    op: &'static str,
    decision: &'static str,
    reason: &'static str,
    t0_qpc: i64,
) -> FallbackTrace {
    FallbackTrace {
        caller_pid,
        target_pid,
        hwnd: hwnd as isize,
        role,
        op,
        decision,
        reason,
        t0_qpc,
        api_enter_qpc: 0,
        api_return_qpc: 0,
        cancel: CancelTrace::default(),
        cloak: CloakDiag::default(),
        capture_ms: 0.0,
        pw_ms: 0.0,
    }
}

unsafe fn do_minimize_before_original(hwnd: HWND, entry: HookEntry) -> MinimizeOutcome {
    let started = entry.instant;
    let t0_qpc = entry.qpc;
    TRACE_T0.with(|c| c.set(t0_qpc));
    let tracing = trace_path().is_some();
    let caller_pid = GetCurrentProcessId();
    let (target_pid, _target_tid) = target_pid_tid(hwnd);
    let role = caller_role(caller_pid, target_pid).as_str();
    let fb = |decision: &'static str, reason: &'static str| {
        make_fallback(
            caller_pid, target_pid, hwnd, role, "minimize", decision, reason, t0_qpc,
        )
    };
    if DAEMON_HWND.load(Ordering::SeqCst) == 0 {
        return if tracing {
            MinimizeOutcome::Fallback(fb("native", "daemon_unavailable"))
        } else {
            MinimizeOutcome::Skip
        };
    }
    let flags = control_flags();
    if flags & (CONTROL_FLAG_PAUSED | CONTROL_FLAG_AUTO_PAUSED) != 0 {
        let reason = if flags & CONTROL_FLAG_PAUSED != 0 {
            "animation_paused"
        } else {
            "scene_auto_paused"
        };
        return if tracing {
            MinimizeOutcome::Fallback(fb("native", reason))
        } else {
            MinimizeOutcome::Skip
        };
    }
    if flags & CONTROL_FLAG_MINIMIZE_DISABLED != 0 {
        return if tracing {
            MinimizeOutcome::Fallback(fb("native", "minimize_disabled"))
        } else {
            MinimizeOutcome::Skip
        };
    }
    if flags & CONTROL_FLAG_EXCLUDE_ACTIVE != 0 && excluded_process() {
        return if tracing {
            MinimizeOutcome::Fallback(fb("native", "app_excluded"))
        } else {
            MinimizeOutcome::Skip
        };
    }
    if !window_eligible(hwnd, false) {
        return MinimizeOutcome::Skip;
    }
    // Cross-process caller (Explorer/taskbar/external process): never run PrintWindow, the
    // first-frame gate or any synchronization on the caller/Explorer UI thread. The target
    // process Hook will handle operations invoked inside the owning process; here we fall back
    // to the original API immediately.
    if target_pid == 0 || target_pid != caller_pid {
        let cancel = if target_pid != 0 {
            cancel_target_animation(hwnd, target_pid)
        } else {
            CancelTrace::default()
        };
        return if tracing {
            let mut f = fb("native", "cross_process_minimize_native");
            f.cancel = cancel;
            MinimizeOutcome::Fallback(f)
        } else {
            MinimizeOutcome::Skip
        };
    }
    // Multi-window isolation: if another window's animation occupies the single daemon
    // worker, fall back to the native minimize immediately instead of capturing an extra
    // snapshot / queueing a stale event. Same-HWND re-entry still uses cancel-and-replace.
    if !has_in_flight(hwnd) && daemon_worker_busy() {
        return if tracing {
            MinimizeOutcome::Fallback(fb("native", "worker_busy"))
        } else {
            MinimizeOutcome::Skip
        };
    }
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let remaining = (GATE_DEADLINE_MS - elapsed_ms).max(0.0);
    let cancel_budget = (CANCEL_WAIT_BUDGET_MS as f64).min(remaining.max(1.0)) as u32;
    if !acquire_in_flight(hwnd, cancel_budget.max(1)) {
        return if tracing {
            MinimizeOutcome::Fallback(fb("native", "previous_animation_not_cancelled"))
        } else {
            MinimizeOutcome::Skip
        };
    }
    if set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 1).is_err() {
        remove_in_flight(hwnd);
        return if tracing {
            MinimizeOutcome::Fallback(fb("native", "transitions_set_failed"))
        } else {
            MinimizeOutcome::Skip
        };
    }
    let mut handles =
        match begin_animation(hwnd, false, false, true, EVENT_KIND_MINIMIZE_BEGIN, None) {
            Ok(h) => h,
            Err(bf) => {
                if IsWindow(hwnd) != 0 {
                    let _ = set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
                }
                remove_in_flight(hwnd);
                return if tracing {
                    let mut f = fb("native", bf.reason);
                    f.capture_ms = bf.capture_ms;
                    f.pw_ms = bf.pw_ms;
                    MinimizeOutcome::Fallback(f)
                } else {
                    MinimizeOutcome::Skip
                };
            }
        };
    // Bounded first-frame handoff gate with a hard deadline from Hook T0. If the ghost first
    // frame is not composed in time, cancel the daemon animation and proceed natively.
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let gate_deadline = started + Duration::from_secs_f64(GATE_DEADLINE_MS / 1000.0);
    let gate_start = trace_qpc();
    let gate_res = if elapsed_ms < GATE_DEADLINE_MS {
        wait_first_frame_or_busy(
            handles.first_frame,
            handles.done,
            handles.daemon_proc,
            gate_deadline,
        )
    } else {
        GateWaitResult::Timeout
    };
    let gate_end = trace_qpc();
    handles.gate_wait_ms = qpc_ms(gate_start, gate_end);
    handles.trace[5] = gate_end;
    if gate_res != GateWaitResult::FirstFrame {
        handles.gate_cancelled = true;
        if !handles.cancel.is_null() {
            SetEvent(handles.cancel);
        }
        // Ask the daemon UI thread to DWM-cloak any already-shown Ghost immediately (without
        // recording a pending external cancel / cache invalidation for this generation).
        if handles.window_generation != 0 {
            let _ =
                post_daemon_cancel_msg(hwnd, handles.target_pid, handles.window_generation, true);
        }
        handles.decision = if gate_res == GateWaitResult::Failed {
            "failed"
        } else {
            "native_fallback"
        };
        handles.reason = match gate_res {
            GateWaitResult::Failed => "first_frame_failed",
            GateWaitResult::AnimBusy => "gate_anim_busy",
            GateWaitResult::DaemonExited => "gate_daemon_exited",
            GateWaitResult::Timeout => "gate_timeout",
            GateWaitResult::TimerUnavailable => "gate_timer_unavailable",
            _ => "gate_error",
        };
    } else {
        handles.decision = "animate";
        handles.reason = "first_frame_presented";
    }
    handles.orig_start_qpc = trace_qpc();
    MinimizeOutcome::Animate(Box::new(handles))
}

/// # Safety
///
/// `hwnd` must be a valid window handle.
unsafe fn do_restore_before_original(hwnd: HWND, entry: HookEntry) -> RestoreOutcome {
    let started = entry.instant;
    let t0_qpc = entry.qpc;
    TRACE_T0.with(|c| c.set(t0_qpc));
    let tracing = trace_path().is_some();
    let caller_pid = GetCurrentProcessId();
    let (target_pid, _target_tid) = target_pid_tid(hwnd);
    let role = caller_role(caller_pid, target_pid).as_str();
    let fb = |decision: &'static str, reason: &'static str| {
        make_fallback(
            caller_pid, target_pid, hwnd, role, "restore", decision, reason, t0_qpc,
        )
    };
    if DAEMON_HWND.load(Ordering::SeqCst) == 0 {
        return if tracing {
            RestoreOutcome::Fallback(fb("native", "daemon_unavailable"))
        } else {
            RestoreOutcome::Skip
        };
    }
    let flags = control_flags();
    if flags & (CONTROL_FLAG_PAUSED | CONTROL_FLAG_AUTO_PAUSED) != 0 {
        let reason = if flags & CONTROL_FLAG_PAUSED != 0 {
            "animation_paused"
        } else {
            "scene_auto_paused"
        };
        return if tracing {
            RestoreOutcome::Fallback(fb("native", reason))
        } else {
            RestoreOutcome::Skip
        };
    }
    if flags & CONTROL_FLAG_RESTORE_DISABLED != 0 {
        return if tracing {
            RestoreOutcome::Fallback(fb("native", "restore_disabled"))
        } else {
            RestoreOutcome::Skip
        };
    }
    if flags & CONTROL_FLAG_EXCLUDE_ACTIVE != 0 && excluded_process() {
        return if tracing {
            RestoreOutcome::Fallback(fb("native", "app_excluded"))
        } else {
            RestoreOutcome::Skip
        };
    }
    if !window_eligible(hwnd, true) {
        return RestoreOutcome::Skip;
    }
    // Cross-process restore cannot set DWMWA_CLOAK (E_ACCESSDENIED for non-owner process).
    // Never pretend the cloak succeeded: restore natively on the caller's thread.
    if target_pid == 0 || target_pid != caller_pid {
        let cancel = if target_pid != 0 {
            cancel_target_animation(hwnd, target_pid)
        } else {
            CancelTrace::default()
        };
        return if tracing {
            let mut f = fb("native", "cross_process_restore_native");
            f.cancel = cancel;
            RestoreOutcome::Fallback(f)
        } else {
            RestoreOutcome::Skip
        };
    }
    if !has_in_flight(hwnd) && daemon_worker_busy() {
        return if tracing {
            RestoreOutcome::Fallback(fb("native", "worker_busy"))
        } else {
            RestoreOutcome::Skip
        };
    }
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let remaining = (GATE_DEADLINE_MS - elapsed_ms).max(0.0);
    let cancel_budget = (CANCEL_WAIT_BUDGET_MS as f64).min(remaining.max(1.0)) as u32;
    if !acquire_in_flight(hwnd, cancel_budget.max(1)) {
        return if tracing {
            RestoreOutcome::Fallback(fb("native", "previous_animation_not_cancelled"))
        } else {
            RestoreOutcome::Skip
        };
    }
    if set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 1).is_err() {
        remove_in_flight(hwnd);
        return if tracing {
            RestoreOutcome::Fallback(fb("native", "transitions_set_failed"))
        } else {
            RestoreOutcome::Skip
        };
    }
    let already_cloaked = is_cloaked(hwnd).map(|v| v & 1 != 0).unwrap_or(false);
    let mut we_cloaked = false;
    let mut cloak_diag = CloakDiag::default();
    if !already_cloaked {
        cloak_diag.requested = true;
        let a = set_cloak_checked_stats(hwnd, true);
        cloak_diag.succeeded = a.ok;
        cloak_diag.retries = if a.ok {
            a.attempts.saturating_sub(1)
        } else {
            a.attempts
        };
        if !a.ok {
            // Roll back any possibly-applied cloak through the verified path, never raw ignore.
            cloak_diag.uncloak_requested = true;
            let (uok, uattempts, uhr) = uncloak_verified(hwnd, 2);
            log_cloak_fallback(&mut cloak_diag, uok, uattempts, uhr, hwnd);
            let reason = if a.hr == -1 {
                "cloak_not_verified"
            } else {
                "cloak_set_failed"
            };
            if cloak_diag.fallback_reason.is_empty() {
                cloak_diag.fallback_reason = reason;
            }
            let _ = set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
            remove_in_flight(hwnd);
            return if tracing {
                let mut f = fb("native", reason);
                f.cloak = cloak_diag;
                RestoreOutcome::Fallback(f)
            } else {
                RestoreOutcome::Skip
            };
        }
        we_cloaked = true;
    }
    RestoreOutcome::Animate(RestoreAnimate {
        we_cloaked,
        start: HookStartInfo {
            caller_pid,
            target_pid,
            role,
            t0_qpc,
        },
        orig_start_qpc: 0,
        cloak: cloak_diag,
    })
}

/// # Safety
///
/// `hwnd` must be a valid window handle.
#[allow(clippy::result_large_err)]
unsafe fn finish_restore_event(
    hwnd: HWND,
    plan: RestoreAnimate,
    api_enter_qpc: i64,
    api_return_qpc: i64,
) -> Result<DoneHandles, FallbackTrace> {
    let we_cloaked = plan.we_cloaked;
    let mut cloak_diag = plan.cloak;
    let mut handles = match begin_animation(
        hwnd,
        true,
        we_cloaked,
        false,
        EVENT_KIND_RESTORE_BEGIN,
        None,
    ) {
        Ok(h) => h,
        Err(bf) => {
            if IsWindow(hwnd) != 0 {
                if we_cloaked {
                    cloak_diag.uncloak_requested = true;
                    let (ok, attempts, hr) = uncloak_verified(hwnd, 2);
                    log_cloak_fallback(&mut cloak_diag, ok, attempts, hr, hwnd);
                }
                let _ = set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
            }
            remove_in_flight(hwnd);
            let mut f = make_fallback(
                plan.start.caller_pid,
                plan.start.target_pid,
                hwnd,
                plan.start.role,
                "restore",
                "native",
                bf.reason,
                plan.start.t0_qpc,
            );
            f.api_enter_qpc = api_enter_qpc;
            f.api_return_qpc = api_return_qpc;
            f.cloak = cloak_diag;
            f.capture_ms = bf.capture_ms;
            f.pw_ms = bf.pw_ms;
            return Err(f);
        }
    };
    handles.caller_pid = plan.start.caller_pid;
    handles.target_pid = plan.start.target_pid;
    handles.role = plan.start.role;
    handles.trace[0] = plan.start.t0_qpc;
    handles.orig_start_qpc = api_enter_qpc;
    handles.trace[4] = api_return_qpc;
    handles.cloak = cloak_diag;
    handles.decision = "animate";
    handles.reason = if we_cloaked {
        "cloaked_restore"
    } else {
        "already_cloaked_restore"
    };
    Ok(handles)
}

/// # Safety
///
/// `hwnd` must be a valid window handle.
unsafe fn do_zoom_before_original(hwnd: HWND, kind: u32, entry: HookEntry) -> ZoomOutcome {
    let started = entry.instant;
    let t0_qpc = entry.qpc;
    TRACE_T0.with(|c| c.set(t0_qpc));
    let tracing = trace_path().is_some();
    let caller_pid = GetCurrentProcessId();
    let (target_pid, _target_tid) = target_pid_tid(hwnd);
    let role = caller_role(caller_pid, target_pid).as_str();
    let op = if kind == EVENT_KIND_MAXIMIZE_BEGIN {
        "maximize"
    } else {
        "unmaximize"
    };
    let fb = |decision: &'static str, reason: &'static str| {
        make_fallback(
            caller_pid, target_pid, hwnd, role, op, decision, reason, t0_qpc,
        )
    };
    if DAEMON_HWND.load(Ordering::SeqCst) == 0 {
        return if tracing {
            ZoomOutcome::Fallback(fb("native", "daemon_unavailable"))
        } else {
            ZoomOutcome::Skip
        };
    }
    let flags = control_flags();
    if flags & (CONTROL_FLAG_PAUSED | CONTROL_FLAG_AUTO_PAUSED) != 0 {
        let reason = if flags & CONTROL_FLAG_PAUSED != 0 {
            "animation_paused"
        } else {
            "scene_auto_paused"
        };
        return if tracing {
            ZoomOutcome::Fallback(fb("native", reason))
        } else {
            ZoomOutcome::Skip
        };
    }
    if flags & CONTROL_FLAG_MAXIMIZE_DISABLED != 0 {
        return if tracing {
            ZoomOutcome::Fallback(fb("native", "maximize_disabled"))
        } else {
            ZoomOutcome::Skip
        };
    }
    if flags & CONTROL_FLAG_EXCLUDE_ACTIVE != 0 && excluded_process() {
        return if tracing {
            ZoomOutcome::Fallback(fb("native", "app_excluded"))
        } else {
            ZoomOutcome::Skip
        };
    }
    if !window_eligible(hwnd, false) {
        return ZoomOutcome::Skip;
    }
    let zoomed = IsZoomed(hwnd) != 0;
    if (kind == EVENT_KIND_MAXIMIZE_BEGIN && zoomed)
        || (kind == EVENT_KIND_UNMAXIMIZE_BEGIN && !zoomed)
    {
        return ZoomOutcome::Skip;
    }
    if target_pid == 0 || target_pid != caller_pid {
        let cancel = if target_pid != 0 {
            cancel_target_animation(hwnd, target_pid)
        } else {
            CancelTrace::default()
        };
        return if tracing {
            let reason = if kind == EVENT_KIND_MAXIMIZE_BEGIN {
                "cross_process_maximize_native"
            } else {
                "cross_process_unmaximize_native"
            };
            let mut f = fb("native", reason);
            f.cancel = cancel;
            ZoomOutcome::Fallback(f)
        } else {
            ZoomOutcome::Skip
        };
    }
    if !has_in_flight(hwnd) && daemon_worker_busy() {
        return if tracing {
            ZoomOutcome::Fallback(fb("native", "worker_busy"))
        } else {
            ZoomOutcome::Skip
        };
    }
    let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
    let remaining = (GATE_DEADLINE_MS - elapsed_ms).max(0.0);
    let cancel_budget = (CANCEL_WAIT_BUDGET_MS as f64).min(remaining.max(1.0)) as u32;
    if !acquire_in_flight(hwnd, cancel_budget.max(1)) {
        return if tracing {
            ZoomOutcome::Fallback(fb("native", "previous_animation_not_cancelled"))
        } else {
            ZoomOutcome::Skip
        };
    }
    if set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 1).is_err() {
        remove_in_flight(hwnd);
        return if tracing {
            ZoomOutcome::Fallback(fb("native", "transitions_set_failed"))
        } else {
            ZoomOutcome::Skip
        };
    }
    let Some(old_ext) = get_ext_rect(hwnd) else {
        let _ = set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
        remove_in_flight(hwnd);
        return if tracing {
            ZoomOutcome::Fallback(fb("native", "capture_rect_unavailable"))
        } else {
            ZoomOutcome::Skip
        };
    };
    let old_raw = get_raw_rect(hwnd).unwrap_or(old_ext);
    let already_cloaked = is_cloaked(hwnd).map(|v| v & 1 != 0).unwrap_or(false);
    let mut we_cloaked = false;
    let mut cloak_diag = CloakDiag::default();
    if !already_cloaked {
        cloak_diag.requested = true;
        let a = set_cloak_checked_stats(hwnd, true);
        cloak_diag.succeeded = a.ok;
        cloak_diag.retries = if a.ok {
            a.attempts.saturating_sub(1)
        } else {
            a.attempts
        };
        if !a.ok {
            cloak_diag.uncloak_requested = true;
            let (uok, uattempts, uhr) = uncloak_verified(hwnd, 2);
            log_cloak_fallback(&mut cloak_diag, uok, uattempts, uhr, hwnd);
            let reason = if a.hr == -1 {
                "cloak_not_verified"
            } else {
                "cloak_set_failed"
            };
            if cloak_diag.fallback_reason.is_empty() {
                cloak_diag.fallback_reason = reason;
            }
            let _ = set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
            remove_in_flight(hwnd);
            return if tracing {
                let mut f = fb("native", reason);
                f.cloak = cloak_diag;
                ZoomOutcome::Fallback(f)
            } else {
                ZoomOutcome::Skip
            };
        }
        we_cloaked = true;
    }
    ZoomOutcome::Animate(ZoomAnimate {
        kind,
        we_cloaked,
        old_ext,
        old_raw,
        start: HookStartInfo {
            caller_pid,
            target_pid,
            role,
            t0_qpc,
        },
        orig_start_qpc: 0,
        cloak: cloak_diag,
    })
}

/// # Safety
///
/// `hwnd` must be a valid window handle.
#[allow(clippy::result_large_err)]
unsafe fn finish_zoom_event(
    hwnd: HWND,
    plan: ZoomAnimate,
    api_enter_qpc: i64,
    api_return_qpc: i64,
) -> Result<DoneHandles, FallbackTrace> {
    let we_cloaked = plan.we_cloaked;
    let mut cloak_diag = plan.cloak;
    let op = if plan.kind == EVENT_KIND_MAXIMIZE_BEGIN {
        "maximize"
    } else {
        "unmaximize"
    };
    let mut handles = match begin_animation(
        hwnd,
        true,
        we_cloaked,
        false,
        plan.kind,
        Some((plan.old_ext, plan.old_raw)),
    ) {
        Ok(h) => h,
        Err(bf) => {
            if IsWindow(hwnd) != 0 {
                if we_cloaked {
                    cloak_diag.uncloak_requested = true;
                    let (ok, attempts, hr) = uncloak_verified(hwnd, 2);
                    log_cloak_fallback(&mut cloak_diag, ok, attempts, hr, hwnd);
                }
                let _ = set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
            }
            remove_in_flight(hwnd);
            let mut f = make_fallback(
                plan.start.caller_pid,
                plan.start.target_pid,
                hwnd,
                plan.start.role,
                op,
                "native",
                bf.reason,
                plan.start.t0_qpc,
            );
            f.api_enter_qpc = api_enter_qpc;
            f.api_return_qpc = api_return_qpc;
            f.cloak = cloak_diag;
            f.capture_ms = bf.capture_ms;
            f.pw_ms = bf.pw_ms;
            return Err(f);
        }
    };
    handles.caller_pid = plan.start.caller_pid;
    handles.target_pid = plan.start.target_pid;
    handles.role = plan.start.role;
    handles.trace[0] = plan.start.t0_qpc;
    handles.orig_start_qpc = api_enter_qpc;
    handles.trace[4] = api_return_qpc;
    handles.cloak = cloak_diag;
    handles.decision = "animate";
    handles.reason = if we_cloaked {
        "cloaked_zoom"
    } else {
        "already_cloaked_zoom"
    };
    Ok(handles)
}

/// # Safety
///
/// `hwnd` must be a valid window handle.
unsafe fn abort_restore_before_original(hwnd: HWND, we_cloaked: bool) {
    if IsWindow(hwnd) != 0 {
        if we_cloaked {
            let _ = uncloak_verified(hwnd, 2);
        }
        let _ = set_attr_u32(hwnd, DWMWA_TRANSITIONS_FORCEDISABLED, 0);
    }
    remove_in_flight(hwnd);
}

// ---------------------------------------------------------------------------
// Hooks
// ---------------------------------------------------------------------------

/// Shared dispatch for ShowWindow / ShowWindowAsync detours. Captures Hook entry timing,
/// routes minimize/restore, calls the original API exactly once, and publishes the true
/// T_HOOK_RETURN timestamp to the cleanup trace / fallback trace at the very end.
unsafe fn dispatch_show_call(hwnd: HWND, cmd: i32, orig: ShowWindowFn) -> Bool {
    if !INITIALIZED.load(Ordering::SeqCst)
        || DISABLED.load(Ordering::SeqCst)
        || IN_HOOK.with(|c| c.get())
    {
        return orig(hwnd, cmd);
    }
    let entry = HookEntry::capture();
    TRACE_T0.with(|c| c.set(entry.qpc));
    IN_HOOK.with(|c| c.set(true));
    let dpi = DpiAwareGuard::enter();
    let mut cleanup: Option<DoneHandles> = None;
    let mut fallback: Option<FallbackTrace> = None;
    let mut cleanup_slot: Option<Arc<AtomicI64>> = None;
    let mut api_enter = 0i64;
    let mut api_return = 0i64;
    let _ = (api_enter, api_return);
    let mut res: Bool = 0;
    let mut handled_restore = false;
    let is_min_cmd = cmd == SW_MINIMIZE || cmd == SW_SHOWMINIMIZED || cmd == SW_SHOWMINNOACTIVE;
    let is_rest_iconic = (cmd == SW_RESTORE || cmd == SW_SHOWNORMAL) && IsIconic(hwnd) != 0;
    let zoom_kind = if cmd == SW_MAXIMIZE {
        Some(EVENT_KIND_MAXIMIZE_BEGIN)
    } else if (cmd == SW_RESTORE || cmd == SW_SHOWNORMAL) && !is_rest_iconic && IsZoomed(hwnd) != 0
    {
        Some(EVENT_KIND_UNMAXIMIZE_BEGIN)
    } else {
        None
    };
    if is_min_cmd {
        match do_minimize_before_original(hwnd, entry) {
            MinimizeOutcome::Animate(h) => cleanup = Some(*h),
            MinimizeOutcome::Fallback(f) => fallback = Some(f),
            MinimizeOutcome::Skip => {}
        }
    } else if let Some(kind) = zoom_kind {
        match do_zoom_before_original(hwnd, kind, entry) {
            ZoomOutcome::Animate(plan) => {
                let we_cloaked = plan.we_cloaked;
                api_enter = trace_qpc();
                res = orig(hwnd, cmd);
                api_return = trace_qpc();
                match finish_zoom_event(hwnd, plan, api_enter, api_return) {
                    Ok(handles) => {
                        let slot = Arc::new(AtomicI64::new(0));
                        start_cleanup(hwnd, true, we_cloaked, handles, Arc::clone(&slot));
                        cleanup_slot = Some(slot);
                    }
                    Err(f) => fallback = Some(f),
                }
                handled_restore = true;
            }
            ZoomOutcome::Fallback(mut f) => {
                api_enter = trace_qpc();
                res = orig(hwnd, cmd);
                api_return = trace_qpc();
                f.t0_qpc = entry.qpc;
                f.api_enter_qpc = api_enter;
                f.api_return_qpc = api_return;
                fallback = Some(f);
                handled_restore = true;
            }
            ZoomOutcome::Skip => {}
        }
    } else if is_rest_iconic {
        match do_restore_before_original(hwnd, entry) {
            RestoreOutcome::Animate(plan) => {
                let we_cloaked = plan.we_cloaked;
                api_enter = trace_qpc();
                res = orig(hwnd, cmd);
                api_return = trace_qpc();
                match finish_restore_event(hwnd, plan, api_enter, api_return) {
                    Ok(handles) => {
                        let slot = Arc::new(AtomicI64::new(0));
                        start_cleanup(hwnd, true, we_cloaked, handles, Arc::clone(&slot));
                        cleanup_slot = Some(slot);
                    }
                    Err(f) => fallback = Some(f),
                }
                handled_restore = true;
            }
            RestoreOutcome::Fallback(mut f) => {
                api_enter = trace_qpc();
                res = orig(hwnd, cmd);
                api_return = trace_qpc();
                f.t0_qpc = entry.qpc;
                f.api_enter_qpc = api_enter;
                f.api_return_qpc = api_return;
                fallback = Some(f);
                handled_restore = true;
            }
            RestoreOutcome::Skip => {}
        }
    }
    if !handled_restore {
        api_enter = trace_qpc();
        res = orig(hwnd, cmd);
        api_return = trace_qpc();
        if let Some(f) = fallback.as_mut() {
            f.t0_qpc = entry.qpc;
            f.api_enter_qpc = api_enter;
            f.api_return_qpc = api_return;
        }
        if let Some(mut handles) = cleanup.take() {
            handles.trace[0] = entry.qpc;
            handles.orig_start_qpc = api_enter;
            handles.trace[4] = api_return;
            let slot = Arc::new(AtomicI64::new(0));
            start_cleanup(hwnd, false, false, handles, Arc::clone(&slot));
            cleanup_slot = Some(slot);
        }
    }
    IN_HOOK.with(|c| c.set(false));
    drop(dpi);
    let t_hook_return = trace_qpc();
    if let Some(slot) = cleanup_slot.take() {
        slot.store(t_hook_return, Ordering::SeqCst);
    }
    if let Some(f) = fallback.take() {
        trace_hook_fallback(&f, t_hook_return);
    }
    res
}

/// # Safety
///
/// Called by the Windows message dispatcher through the MinHook detour. `hwnd` must
/// be a valid window handle; `cmd` is a `SW_*` show command as passed by the OS.
unsafe extern "system" fn show_window_hook(hwnd: HWND, cmd: i32) -> Bool {
    let orig: ShowWindowFn = std::mem::transmute(SHOW_WINDOW_ORIG.load(Ordering::SeqCst));
    dispatch_show_call(hwnd, cmd, orig)
}

/// # Safety
///
/// Called by the Windows message dispatcher through the MinHook detour. `hwnd` must
/// be a valid window handle; `cmd` is a `SW_*` show command as passed by the OS.
unsafe extern "system" fn show_window_async_hook(hwnd: HWND, cmd: i32) -> Bool {
    let orig: ShowWindowFn = std::mem::transmute(SHOW_WINDOW_ASYNC_ORIG.load(Ordering::SeqCst));
    dispatch_show_call(hwnd, cmd, orig)
}

/// # Safety
///
/// Called by the Windows message dispatcher through the MinHook detour. `hwnd` must
/// be a valid window handle; `lp` may be null and is rejected internally.
unsafe extern "system" fn set_window_placement_hook(
    hwnd: HWND,
    lp: *const WINDOWPLACEMENT,
) -> Bool {
    let orig: SetWindowPlacementFn =
        std::mem::transmute(SET_WINDOW_PLACEMENT_ORIG.load(Ordering::SeqCst));
    if !INITIALIZED.load(Ordering::SeqCst)
        || DISABLED.load(Ordering::SeqCst)
        || IN_HOOK.with(|c| c.get())
        || lp.is_null()
    {
        return orig(hwnd, lp);
    }
    let cmd = (*lp).showCmd;
    let is_min = cmd == SW_MINIMIZE as u32
        || cmd == SW_SHOWMINIMIZED as u32
        || cmd == SW_SHOWMINNOACTIVE as u32;
    let is_rest_iconic =
        (cmd == SW_RESTORE as u32 || cmd == SW_SHOWNORMAL as u32) && IsIconic(hwnd) != 0;
    let zoom_kind = if cmd == SW_MAXIMIZE as u32 {
        Some(EVENT_KIND_MAXIMIZE_BEGIN)
    } else if (cmd == SW_RESTORE as u32 || cmd == SW_SHOWNORMAL as u32)
        && !is_rest_iconic
        && IsZoomed(hwnd) != 0
    {
        Some(EVENT_KIND_UNMAXIMIZE_BEGIN)
    } else {
        None
    };
    if !is_min && !is_rest_iconic && zoom_kind.is_none() {
        return orig(hwnd, lp);
    }
    let entry = HookEntry::capture();
    TRACE_T0.with(|c| c.set(entry.qpc));
    IN_HOOK.with(|c| c.set(true));
    let dpi = DpiAwareGuard::enter();
    let mut cleanup: Option<DoneHandles> = None;
    let mut fallback: Option<FallbackTrace> = None;
    let mut cleanup_slot: Option<Arc<AtomicI64>> = None;
    let mut api_enter = 0i64;
    let mut api_return = 0i64;
    let _ = (api_enter, api_return);
    let mut res: Bool = 0;
    let mut handled_restore = false;
    if is_min {
        match do_minimize_before_original(hwnd, entry) {
            MinimizeOutcome::Animate(h) => cleanup = Some(*h),
            MinimizeOutcome::Fallback(f) => fallback = Some(f),
            MinimizeOutcome::Skip => {}
        }
    } else if let Some(kind) = zoom_kind {
        match do_zoom_before_original(hwnd, kind, entry) {
            ZoomOutcome::Animate(plan) => {
                let we_cloaked = plan.we_cloaked;
                api_enter = trace_qpc();
                res = orig(hwnd, lp);
                api_return = trace_qpc();
                match finish_zoom_event(hwnd, plan, api_enter, api_return) {
                    Ok(handles) => {
                        let slot = Arc::new(AtomicI64::new(0));
                        start_cleanup(hwnd, true, we_cloaked, handles, Arc::clone(&slot));
                        cleanup_slot = Some(slot);
                    }
                    Err(f) => fallback = Some(f),
                }
                handled_restore = true;
            }
            ZoomOutcome::Fallback(mut f) => {
                api_enter = trace_qpc();
                res = orig(hwnd, lp);
                api_return = trace_qpc();
                f.t0_qpc = entry.qpc;
                f.api_enter_qpc = api_enter;
                f.api_return_qpc = api_return;
                fallback = Some(f);
                handled_restore = true;
            }
            ZoomOutcome::Skip => {}
        }
    } else {
        match do_restore_before_original(hwnd, entry) {
            RestoreOutcome::Animate(plan) => {
                let we_cloaked = plan.we_cloaked;
                api_enter = trace_qpc();
                res = orig(hwnd, lp);
                api_return = trace_qpc();
                match finish_restore_event(hwnd, plan, api_enter, api_return) {
                    Ok(handles) => {
                        let slot = Arc::new(AtomicI64::new(0));
                        start_cleanup(hwnd, true, we_cloaked, handles, Arc::clone(&slot));
                        cleanup_slot = Some(slot);
                    }
                    Err(f) => fallback = Some(f),
                }
                handled_restore = true;
            }
            RestoreOutcome::Fallback(mut f) => {
                api_enter = trace_qpc();
                res = orig(hwnd, lp);
                api_return = trace_qpc();
                f.t0_qpc = entry.qpc;
                f.api_enter_qpc = api_enter;
                f.api_return_qpc = api_return;
                fallback = Some(f);
                handled_restore = true;
            }
            RestoreOutcome::Skip => {}
        }
    }
    if !handled_restore {
        api_enter = trace_qpc();
        res = orig(hwnd, lp);
        api_return = trace_qpc();
        if let Some(f) = fallback.as_mut() {
            f.t0_qpc = entry.qpc;
            f.api_enter_qpc = api_enter;
            f.api_return_qpc = api_return;
        }
        if let Some(mut handles) = cleanup.take() {
            handles.trace[0] = entry.qpc;
            handles.orig_start_qpc = api_enter;
            handles.trace[4] = api_return;
            let slot = Arc::new(AtomicI64::new(0));
            start_cleanup(hwnd, false, false, handles, Arc::clone(&slot));
            cleanup_slot = Some(slot);
        }
    }
    IN_HOOK.with(|c| c.set(false));
    drop(dpi);
    let t_hook_return = trace_qpc();
    if let Some(slot) = cleanup_slot.take() {
        slot.store(t_hook_return, Ordering::SeqCst);
    }
    if let Some(f) = fallback.take() {
        trace_hook_fallback(&f, t_hook_return);
    }
    res
}

/// # Safety
///
/// Called by the Windows message dispatcher through the MinHook detour. `hwnd` must
/// be a valid window handle.
unsafe extern "system" fn close_window_hook(hwnd: HWND) -> Bool {
    let orig: CloseWindowFn = std::mem::transmute(CLOSE_WINDOW_ORIG.load(Ordering::SeqCst));
    if !INITIALIZED.load(Ordering::SeqCst)
        || DISABLED.load(Ordering::SeqCst)
        || IN_HOOK.with(|c| c.get())
    {
        return orig(hwnd);
    }
    let entry = HookEntry::capture();
    TRACE_T0.with(|c| c.set(entry.qpc));
    IN_HOOK.with(|c| c.set(true));
    let dpi = DpiAwareGuard::enter();
    let mut cleanup: Option<DoneHandles> = None;
    let mut fallback: Option<FallbackTrace> = None;
    let mut cleanup_slot: Option<Arc<AtomicI64>> = None;
    match do_minimize_before_original(hwnd, entry) {
        MinimizeOutcome::Animate(h) => cleanup = Some(*h),
        MinimizeOutcome::Fallback(f) => fallback = Some(f),
        MinimizeOutcome::Skip => {}
    }
    let api_enter = trace_qpc();
    let res = orig(hwnd);
    let api_return = trace_qpc();
    if let Some(f) = fallback.as_mut() {
        f.t0_qpc = entry.qpc;
        f.api_enter_qpc = api_enter;
        f.api_return_qpc = api_return;
    }
    if let Some(mut handles) = cleanup.take() {
        handles.trace[0] = entry.qpc;
        handles.orig_start_qpc = api_enter;
        handles.trace[4] = api_return;
        let slot = Arc::new(AtomicI64::new(0));
        start_cleanup(hwnd, false, false, handles, Arc::clone(&slot));
        cleanup_slot = Some(slot);
    }
    IN_HOOK.with(|c| c.set(false));
    drop(dpi);
    let t_hook_return = trace_qpc();
    if let Some(slot) = cleanup_slot.take() {
        slot.store(t_hook_return, Ordering::SeqCst);
    }
    if let Some(f) = fallback.take() {
        trace_hook_fallback(&f, t_hook_return);
    }
    res
}

/// # Safety
///
/// Called by the Windows message dispatcher through the MinHook detour. `hwnd` must
/// be a valid window handle; `msg`, `wparam` and `lparam` are as provided by the OS.
unsafe extern "system" fn def_window_proc_hook(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let orig: DefWindowProcWFn = std::mem::transmute(DEF_WINDOW_PROC_ORIG.load(Ordering::SeqCst));
    if !INITIALIZED.load(Ordering::SeqCst)
        || DISABLED.load(Ordering::SeqCst)
        || IN_HOOK.with(|c| c.get())
        || msg != WM_SYSCOMMAND
    {
        return orig(hwnd, msg, wparam, lparam);
    }
    let sc = (wparam & 0xFFF0) as u32;
    let is_min = sc == SC_MINIMIZE;
    let is_rest_iconic = sc == SC_RESTORE && IsIconic(hwnd) != 0;
    let zoom_kind = if sc == SC_MAXIMIZE {
        Some(EVENT_KIND_MAXIMIZE_BEGIN)
    } else if sc == SC_RESTORE && !is_rest_iconic && IsZoomed(hwnd) != 0 {
        Some(EVENT_KIND_UNMAXIMIZE_BEGIN)
    } else {
        None
    };
    if !is_min && !is_rest_iconic && zoom_kind.is_none() {
        return orig(hwnd, msg, wparam, lparam);
    }
    let entry = HookEntry::capture();
    TRACE_T0.with(|c| c.set(entry.qpc));
    IN_HOOK.with(|c| c.set(true));
    let dpi = DpiAwareGuard::enter();
    let mut cleanup: Option<DoneHandles> = None;
    let mut fallback: Option<FallbackTrace> = None;
    let mut cleanup_slot: Option<Arc<AtomicI64>> = None;
    let mut api_enter = 0i64;
    let mut api_return = 0i64;
    let _ = (api_enter, api_return);
    let mut res: LRESULT = 0;
    let mut handled_restore = false;
    if is_min {
        match do_minimize_before_original(hwnd, entry) {
            MinimizeOutcome::Animate(h) => cleanup = Some(*h),
            MinimizeOutcome::Fallback(f) => fallback = Some(f),
            MinimizeOutcome::Skip => {}
        }
    } else if let Some(kind) = zoom_kind {
        match do_zoom_before_original(hwnd, kind, entry) {
            ZoomOutcome::Animate(plan) => {
                let we_cloaked = plan.we_cloaked;
                api_enter = trace_qpc();
                res = orig(hwnd, msg, wparam, lparam);
                api_return = trace_qpc();
                match finish_zoom_event(hwnd, plan, api_enter, api_return) {
                    Ok(handles) => {
                        let slot = Arc::new(AtomicI64::new(0));
                        start_cleanup(hwnd, true, we_cloaked, handles, Arc::clone(&slot));
                        cleanup_slot = Some(slot);
                    }
                    Err(f) => fallback = Some(f),
                }
                handled_restore = true;
            }
            ZoomOutcome::Fallback(mut f) => {
                api_enter = trace_qpc();
                res = orig(hwnd, msg, wparam, lparam);
                api_return = trace_qpc();
                f.t0_qpc = entry.qpc;
                f.api_enter_qpc = api_enter;
                f.api_return_qpc = api_return;
                fallback = Some(f);
                handled_restore = true;
            }
            ZoomOutcome::Skip => {}
        }
    } else {
        match do_restore_before_original(hwnd, entry) {
            RestoreOutcome::Animate(plan) => {
                let we_cloaked = plan.we_cloaked;
                api_enter = trace_qpc();
                res = orig(hwnd, msg, wparam, lparam);
                api_return = trace_qpc();
                match finish_restore_event(hwnd, plan, api_enter, api_return) {
                    Ok(handles) => {
                        let slot = Arc::new(AtomicI64::new(0));
                        start_cleanup(hwnd, true, we_cloaked, handles, Arc::clone(&slot));
                        cleanup_slot = Some(slot);
                    }
                    Err(f) => fallback = Some(f),
                }
                handled_restore = true;
            }
            RestoreOutcome::Fallback(mut f) => {
                api_enter = trace_qpc();
                res = orig(hwnd, msg, wparam, lparam);
                api_return = trace_qpc();
                f.t0_qpc = entry.qpc;
                f.api_enter_qpc = api_enter;
                f.api_return_qpc = api_return;
                fallback = Some(f);
                handled_restore = true;
            }
            RestoreOutcome::Skip => {}
        }
    }
    if !handled_restore {
        api_enter = trace_qpc();
        res = orig(hwnd, msg, wparam, lparam);
        api_return = trace_qpc();
        if let Some(f) = fallback.as_mut() {
            f.t0_qpc = entry.qpc;
            f.api_enter_qpc = api_enter;
            f.api_return_qpc = api_return;
        }
        if let Some(mut handles) = cleanup.take() {
            handles.trace[0] = entry.qpc;
            handles.orig_start_qpc = api_enter;
            handles.trace[4] = api_return;
            let slot = Arc::new(AtomicI64::new(0));
            start_cleanup(hwnd, false, false, handles, Arc::clone(&slot));
            cleanup_slot = Some(slot);
        }
    }
    IN_HOOK.with(|c| c.set(false));
    drop(dpi);
    let t_hook_return = trace_qpc();
    if let Some(slot) = cleanup_slot.take() {
        slot.store(t_hook_return, Ordering::SeqCst);
    }
    if let Some(f) = fallback.take() {
        trace_hook_fallback(&f, t_hook_return);
    }
    res
}

// ---------------------------------------------------------------------------
// Initialization
// ---------------------------------------------------------------------------

/// # Safety
///
/// No caller preconditions; performs internal DLL initialization only.
unsafe fn install_hooks() -> bool {
    let user32 = GetModuleHandleW(wide("user32.dll").as_ptr());
    if user32.is_null() {
        return false;
    }
    let mut hooks: Vec<(&str, *mut c_void, *mut c_void, *mut AtomicPtr<c_void>)> = Vec::new();
    // GetProcAddress returns FARPROC; names need NUL-terminated bytes.
    let get = |name: &str| -> Option<*mut c_void> {
        let cname = format!("{name}\0");
        let p = GetProcAddress(user32, cname.as_ptr());
        p.map(|f| f as *const () as *mut c_void)
    };
    let sw = get("ShowWindow");
    let swa = get("ShowWindowAsync");
    let swp = get("SetWindowPlacement");
    let dwp = get("DefWindowProcW");
    let cw = get("CloseWindow");
    let mut ok = true;
    macro_rules! hook_one {
        ($addr:expr, $detour:expr, $orig:ident) => {
            if let Some(a) = $addr {
                match minhook::MinHook::create_hook(a, $detour as *const () as *mut c_void) {
                    Ok(orig) => {
                        $orig.store(orig as *mut c_void, Ordering::SeqCst);
                    }
                    Err(_) => {
                        ok = false;
                    }
                }
            }
        };
    }
    hook_one!(sw, show_window_hook, SHOW_WINDOW_ORIG);
    hook_one!(swa, show_window_async_hook, SHOW_WINDOW_ASYNC_ORIG);
    hook_one!(swp, set_window_placement_hook, SET_WINDOW_PLACEMENT_ORIG);
    hook_one!(dwp, def_window_proc_hook, DEF_WINDOW_PROC_ORIG);
    hook_one!(cw, close_window_hook, CLOSE_WINDOW_ORIG);
    let _ = &mut hooks;
    if minhook::MinHook::enable_all_hooks().is_err() {
        ok = false;
    }
    ok
}

/// # Safety
///
/// Called as a thread start routine via `CreateThread`; `_param` is ignored.
/// Clear the bound daemon handle/window under PROC_LOCK and close the old process handle.
unsafe fn unbind_daemon() {
    let old = if let Ok(_g) = PROC_LOCK.lock() {
        let old = DAEMON_PROC.swap(0, Ordering::SeqCst);
        DAEMON_HWND.store(0, Ordering::SeqCst);
        old as HANDLE
    } else {
        std::ptr::null_mut()
    };
    if !old.is_null() {
        CloseHandle(old);
    }
}

/// # Safety
///
/// `name_w` must be a valid NUL-terminated wide string.
unsafe fn rebind_control_section(name_w: &[u16]) {
    let h = OpenFileMappingW(FILE_MAP_READ, 0, name_w.as_ptr());
    if h.is_null() {
        return;
    }
    let view = MapViewOfFile(h, FILE_MAP_READ, 0, 0, ControlBlock::SIZE);
    CloseHandle(h);
    if view.Value.is_null() {
        return;
    }
    let ptr = view.Value as *const ControlBlock;
    let ok = std::ptr::read_volatile(&(*ptr).magic) == CONTROL_MAGIC
        && std::ptr::read_volatile(&(*ptr).version) == CONTROL_VERSION;
    if ok {
        // Keep the previous 16-byte view mapped: other Hook threads may still be reading it.
        // One view per daemon rebind is bounded and avoids a use-after-unmap race.
        let _old = CONTROL_VIEW.swap(view.Value as isize, Ordering::SeqCst);
    } else {
        UnmapViewOfFile(view);
    }
}

/// # Safety
///
/// Called as a thread start routine via `CreateThread`; `_param` is ignored.
unsafe extern "system" fn init_thread(_param: *mut c_void) -> u32 {
    // Give the loader a moment to finish DllMain/loader lock.
    Sleep(30);
    let (class_name, title_name) = daemon_window_names();
    let suffix = class_name
        .strip_prefix("LumenDockDaemonWnd")
        .unwrap_or("")
        .to_string();
    let control_name = control_section_name(&suffix);
    let control_w = wide(&control_name);
    if let Ok(base) = std::env::var("LOCALAPPDATA") {
        let p = std::path::Path::new(&base)
            .join("Lumen Dock")
            .join(if suffix.is_empty() {
                "trace.log".to_string()
            } else {
                format!("trace-{suffix}.log")
            });
        if let Some(parent) = p.parent() {
            let _ = std::fs::create_dir_all(parent);
        }
        let _ = DIAG_TRACE_PATH.set(p.to_string_lossy().to_string());
    }
    let ready_name = daemon_ready_event_name(&suffix);
    let class_w = wide(&class_name);
    let title_w = wide(&title_name);
    let ready_w = wide(&ready_name);
    let msg = RegisterWindowMessageW(wide("LumenDockHookEvent").as_ptr());
    if msg == 0 {
        return 0;
    }
    let mut hooks_installed = false;
    // Event-driven reconnect: while bound, wait on the daemon process handle (no polling);
    // while unbound, wait on the daemon-ready named event signaled after CreateWindowExW.
    loop {
        let daemon = FindWindowW(class_w.as_ptr(), title_w.as_ptr());
        if daemon.is_null() {
            unbind_daemon();
            let ev = CreateEventW(std::ptr::null(), 1, 0, ready_w.as_ptr());
            if ev.is_null() {
                Sleep(200);
                continue;
            }
            ResetEvent(ev);
            // Re-check after reset to close the create/set/close race with daemon startup.
            let d2 = FindWindowW(class_w.as_ptr(), title_w.as_ptr());
            if !d2.is_null() {
                CloseHandle(ev);
                continue;
            }
            WaitForSingleObject(ev, 0xFFFF_FFFF);
            CloseHandle(ev);
            continue;
        }
        let mut pid = 0u32;
        let _ = GetWindowThreadProcessId(daemon, &mut pid);
        let proc = if pid != 0 {
            OpenProcess(SYNCHRONIZE, 0, pid)
        } else {
            std::ptr::null_mut()
        };
        if proc.is_null() {
            Sleep(50);
            continue;
        }
        if !hooks_installed {
            let ok = install_hooks();
            INITIALIZED.store(ok, Ordering::SeqCst);
            hooks_installed = ok;
        }
        let current = DAEMON_HWND.load(Ordering::SeqCst);
        if current != daemon as isize {
            if current != 0 {
                // New daemon window while old was still tracked; reset sequence space.
                SEQ.store(1, Ordering::Relaxed);
            }
            rebind_control_section(&control_w);
            let old = if let Ok(_g) = PROC_LOCK.lock() {
                let old = DAEMON_PROC.swap(proc as isize, Ordering::SeqCst);
                HOOK_MSG.store(msg, Ordering::SeqCst);
                DAEMON_HWND.store(daemon as isize, Ordering::SeqCst);
                old as HANDLE
            } else {
                CloseHandle(proc);
                Sleep(50);
                continue;
            };
            if !old.is_null() {
                CloseHandle(old);
            }
        } else {
            CloseHandle(proc);
        }
        // Block until the bound daemon process exits (signaled handle), then clear binding.
        // Do NOT hold PROC_LOCK while waiting: gate/cleanup threads duplicate the handle under it.
        let bound = DAEMON_PROC.load(Ordering::SeqCst) as HANDLE;
        if !bound.is_null() {
            WaitForSingleObject(bound, 0xFFFF_FFFF);
        }
        unbind_daemon();
    }
}

/// # Safety
///
/// Called by the Windows loader with the module instance handle, reason, and reserved pointer.
/// The function only passes `hinst` to `DisableThreadLibraryCalls` and spawns the init thread.
#[no_mangle]
pub unsafe extern "system" fn DllMain(
    hinst: *mut c_void,
    reason: u32,
    _reserved: *mut c_void,
) -> Bool {
    if reason == DLL_PROCESS_ATTACH {
        DisableThreadLibraryCalls(hinst);
        let _ = CreateThread(
            std::ptr::null(),
            0,
            Some(init_thread),
            std::ptr::null_mut(),
            0,
            std::ptr::null_mut(),
        );
    }
    1
}
