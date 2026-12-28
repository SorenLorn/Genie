//! Shared wire/shared-memory types for the P1 Lumen Dock prototype.
//! Kept free of Windows dependencies so both the daemon and the hook DLL can use it.

pub const PROTOCOL_VERSION: u32 = 4;
/// Shared daemon -> Hook control block (lightweight runtime fallback switches).
/// Created/owned by the daemon and mapped read-only by injected Hook instances.
pub const CONTROL_MAGIC: u32 = 0x4C444354; // "LDCT"
pub const CONTROL_VERSION: u32 = 2;
pub const CONTROL_FLAG_PAUSED: u32 = 1;
pub const CONTROL_FLAG_DIAGNOSTICS: u32 = 2;
pub const CONTROL_FLAG_MINIMIZE_DISABLED: u32 = 4;
pub const CONTROL_FLAG_RESTORE_DISABLED: u32 = 8;
pub const CONTROL_FLAG_AUTO_PAUSED: u32 = 16;
pub const CONTROL_FLAG_EXCLUDE_ACTIVE: u32 = 32;
pub const CONTROL_FLAG_MAXIMIZE_DISABLED: u32 = 64;
/// Maximum UTF-16 code units in the semicolon-separated exclude list.
pub const CONTROL_EXCLUDE_U16: usize = 512;

#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct ControlBlock {
    pub magic: u32,
    pub version: u32,
    pub flags: u32,
    /// Seqlock: odd while the exclude list is being rewritten.
    pub exclude_seq: u32,
    pub duration_ms: u32,
    pub reserved: u32,
    pub exclude_utf16: [u16; CONTROL_EXCLUDE_U16],
}

impl Default for ControlBlock {
    fn default() -> Self {
        Self {
            magic: CONTROL_MAGIC,
            version: CONTROL_VERSION,
            flags: 0,
            exclude_seq: 0,
            duration_ms: 350,
            reserved: 0,
            exclude_utf16: [0; CONTROL_EXCLUDE_U16],
        }
    }
}

impl ControlBlock {
    pub const SIZE: usize = core::mem::size_of::<Self>();
}

pub fn control_section_name(suffix: &str) -> String {
    format!("Local\\LumenDockControl{suffix}")
}
/// Message used by a cross-process Hook to ask the daemon to stop any in-flight
/// animation for the target window (payload: wParam=HWND, lParam=pid | generation<<32).
pub const CANCEL_MSG_NAME: &str = "LumenDockCancelAnimation";
/// Message used by the minimize Hook gate when it cancels its own animation on failure/timeout.
/// It only cancels/cloaks the active render and never records pending-cancel/cache invalidation
/// for the target generation (so a subsequent same-generation Restore is not suppressed).
pub const CANCEL_GHOST_MSG_NAME: &str = "LumenDockCancelActiveGhost";
/// Window property storing the in-flight animation token `(generation<<32)|seq`.
pub const ACTIVE_ANIM_PROP: &str = "LumenDock.ActiveAnimation";
pub const SNAPSHOT_MAGIC: u32 = 0x4C444D53; // "LDMS"
pub const EVENT_MAGIC: u32 = 0x4C444556; // "LDEV"
pub const MAX_SNAPSHOT_PIXELS: u64 = 64 * 1024 * 1024;

pub const EVENT_KIND_MINIMIZE_BEGIN: u32 = 1;
pub const EVENT_KIND_RESTORE_BEGIN: u32 = 2;
pub const EVENT_KIND_MAXIMIZE_BEGIN: u32 = 3;
pub const EVENT_KIND_UNMAXIMIZE_BEGIN: u32 = 4;

pub const FLAG_GATE_FIRST_FRAME: u32 = 1;
pub const FLAG_WE_CLOAKED: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RectI32 {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl RectI32 {
    pub const fn new(left: i32, top: i32, right: i32, bottom: i32) -> Self {
        Self {
            left,
            top,
            right,
            bottom,
        }
    }
    pub const fn width(&self) -> i32 {
        self.right - self.left
    }
    pub const fn height(&self) -> i32 {
        self.bottom - self.top
    }
    pub const fn center_x(&self) -> i32 {
        self.left + self.width() / 2
    }
    pub const fn center_y(&self) -> i32 {
        self.top + self.height() / 2
    }
    pub const fn is_valid(&self) -> bool {
        self.right > self.left && self.bottom > self.top
    }
}

/// Header written at the start of a named shared-memory snapshot section.
/// Pixel data (32-bit top-down BGRA, premultiplied alpha) immediately follows.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct SnapshotHeader {
    pub magic: u32,
    pub version: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32, // bytes per row
    pub format: u32, // 0 = BGRA8 premultiplied
    pub pad: u32,
    pub hwnd: u64,
    pub rect: RectI32, // extended-frame screen rect in physical pixels
    pub raw_rect: RectI32,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub dpi: u32,
    pub source_pid: u32,
    pub source_tid: u32,
    /// PID/TID of the window owner (not the Hook caller process).
    pub target_pid: u32,
    pub target_tid: u32,
    /// Target process creation time (FILETIME) to defeat PID reuse.
    pub target_create_time: u64,
    pub seq: u32,
    pub event_kind: u32,
    pub flags: u32,
    /// Per-window generation token set by the owner-process Hook during minimize.
    /// 0 means unavailable (cache must not be hit).
    pub window_generation: u32,
    pub reserved0: u32,
    pub reserved1: u32,
}

impl Default for SnapshotHeader {
    fn default() -> Self {
        Self {
            magic: SNAPSHOT_MAGIC,
            version: PROTOCOL_VERSION,
            width: 0,
            height: 0,
            stride: 0,
            format: 0,
            pad: 0,
            hwnd: 0,
            rect: RectI32::default(),
            raw_rect: RectI32::default(),
            cursor_x: 0,
            cursor_y: 0,
            dpi: 96,
            source_pid: 0,
            source_tid: 0,
            target_pid: 0,
            target_tid: 0,
            target_create_time: 0,
            seq: 0,
            event_kind: 0,
            flags: 0,
            window_generation: 0,
            reserved0: 0,
            reserved1: 0,
        }
    }
}

impl SnapshotHeader {
    pub const SIZE: usize = core::mem::size_of::<Self>();
}

pub const SNAPSHOT_HEADER_SIZE: usize = core::mem::size_of::<SnapshotHeader>();

/// Small event packet passed via shared memory as well as a helper for logs.
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct HookEvent {
    pub magic: u32,
    pub version: u32,
    pub kind: u32,
    pub flags: u32,
    pub source_pid: u32,
    pub source_tid: u32,
    pub seq: u32,
    pub reserved: u32,
    pub hwnd: u64,
    pub rect: RectI32,
    pub raw_rect: RectI32,
    pub cursor_x: i32,
    pub cursor_y: i32,
    pub dpi: u32,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
}

impl Default for HookEvent {
    fn default() -> Self {
        Self {
            magic: EVENT_MAGIC,
            version: PROTOCOL_VERSION,
            kind: 0,
            flags: 0,
            source_pid: 0,
            source_tid: 0,
            seq: 0,
            reserved: 0,
            hwnd: 0,
            rect: RectI32::default(),
            raw_rect: RectI32::default(),
            cursor_x: 0,
            cursor_y: 0,
            dpi: 96,
            width: 0,
            height: 0,
            stride: 0,
        }
    }
}

pub fn snapshot_section_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.Snap.{pid}.{seq}")
}

pub fn first_frame_event_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.FirstFrame.{pid}.{seq}")
}

pub fn mapped_event_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.Mapped.{pid}.{seq}")
}

/// Manual-reset event signaled by the Hook once the minimize snapshot pixels have been fully
/// written into shared memory. The daemon may pre-create Ghost/GDI/canvas in parallel with
/// `PrintWindow`, but must not read pixels or show a frame until this event is signaled.
pub fn capture_ready_event_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.CaptureReady.{pid}.{seq}")
}

pub fn done_event_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.Done.{pid}.{seq}")
}

pub fn uncloak_event_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.Uncloak.{pid}.{seq}")
}

pub fn uncloaked_event_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.Uncloaked.{pid}.{seq}")
}

/// Signaled by the window-owning Hook only when a DWM uncloak was verified as failed
/// after bounded retries. The daemon must not treat this as a successful uncloak.
pub fn uncloak_failed_event_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.UncloakFailed.{pid}.{seq}")
}

/// Per-target-window acknowledgement event for cross-process cancellation. The Hook
/// creates/resets it before posting the cancel request; the daemon signals it after
/// matching the target identity and hiding/cancelling the active Ghost.
pub fn cancel_ack_event_name(hwnd_raw: u64) -> String {
    format!("Local\\LumenDock.CancelAck.{hwnd_raw:X}")
}

/// Startup/reconnect notification event name shared by daemon and Hook (suffix is the
/// sanitized test-only `LUMEN_TEST_DAEMON_SUFFIX`; empty in production).
pub fn daemon_ready_event_name(suffix: &str) -> String {
    format!("Local\\LumenDockDaemonReady{suffix}")
}

/// Cancels an in-flight animation when a newer operation targets the same window.
pub fn cancel_event_name(pid: u32, seq: u32) -> String {
    format!("Local\\LumenDock.Cancel.{pid}.{seq}")
}

/// Manual-reset event created by the daemon and signaled while its single animation
/// worker is busy; lets the Hook skip the bounded first-frame gate when another window's
/// animation is already playing (so the new minimize never blocks the UI thread).
pub const ANIM_BUSY_EVENT_NAME: &str = "Local\\LumenDock.AnimBusy";

/// Manual-reset event signaled from worker dequeue to completion of any hook event; used by
/// the Hook to let another window fall back to the native operation while the single worker
/// is occupied (multi-window isolation).
pub const WORKER_BUSY_EVENT_NAME: &str = "Local\\LumenDock.WorkerBusy";
