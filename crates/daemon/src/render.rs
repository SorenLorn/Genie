//! P1 software mesh renderer + layered ghost window (R1-equivalent CPU baseline).
//! The ghost is a WS_EX_LAYERED topmost no-activate popup updated via UpdateLayeredWindow.
#![allow(dead_code)]

use crate::win;
#[cfg(test)]
use lumen_geometry::warp_grid;
use lumen_geometry::{lamp_p_max, warp_grid_into, GeometryF, PointF};
use lumen_protocol::RectI32;
use std::sync::mpsc::{self, Receiver, Sender};
use std::sync::OnceLock;
use std::thread::JoinHandle;
use windows_sys::Win32::Foundation::{CloseHandle, COLORREF, HANDLE, HWND, POINT, SIZE};
use windows_sys::Win32::Graphics::Dwm::DwmFlush;
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GetDC, ReleaseDC, SelectObject,
    AC_SRC_ALPHA, AC_SRC_OVER, BITMAPINFO, BI_RGB, BLENDFUNCTION, DIB_RGB_COLORS,
};
use windows_sys::Win32::System::Performance::{QueryPerformanceCounter, QueryPerformanceFrequency};
use windows_sys::Win32::System::Threading::{
    CreateWaitableTimerExW, GetCurrentThread, GetThreadPriority, SetEvent, SetThreadPriority,
    SetWaitableTimer, WaitForMultipleObjects, WaitForSingleObject,
    CREATE_WAITABLE_TIMER_HIGH_RESOLUTION, THREAD_PRIORITY_TIME_CRITICAL,
};
const THREAD_PRIORITY_ERROR_RETURN: i32 = 0x7FFF_FFFF;
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DestroyWindow, UpdateLayeredWindow, ULW_ALPHA, WS_EX_LAYERED,
    WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
};

#[derive(Clone, Debug)]
pub struct FrameSource<'a> {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixels: &'a [u8],
    pub rect: RectI32,
}

impl<'a> FrameSource<'a> {
    /// Borrows a restore-path captured snapshot without cloning or moving its pixel buffer.
    pub fn from_snapshot(snap: &'a crate::capture::Snapshot) -> Self {
        Self {
            width: snap.width,
            height: snap.height,
            stride: snap.stride,
            pixels: &snap.pixels,
            rect: snap.rect,
        }
    }
}

pub struct RenderOptions {
    pub hwnd: HWND,
    pub target_rect: RectI32,
    pub is_restore: bool,
    pub we_cloaked: bool,
    pub duration_ms: f64,
    pub tile_count: usize,
    pub dpi_scale: f32,
    pub monitor_union: RectI32,
    pub restore_transitions: bool,
    pub seq: u32,
    pub source_pid: u32,
    pub target_pid: u32,
    pub target_create_time: u64,
    pub window_generation: u32,
    pub first_frame_event: Option<HANDLE>,
    pub done_event: Option<HANDLE>,
    pub uncloak_event: Option<HANDLE>,
    pub uncloaked_event: Option<HANDLE>,
    pub uncloak_failed_event: Option<HANDLE>,
    pub cancel_event: Option<HANDLE>,
    /// Minimize only: signaled by the Hook once shared-memory snapshot pixels are fully written.
    /// The Ghost/GDI/canvas are created before waiting so setup overlaps PrintWindow.
    pub capture_ready_event: Option<HANDLE>,
}

#[derive(Clone, Debug, Default)]
pub struct RenderMetrics {
    pub canvas_left: i32,
    pub canvas_top: i32,
    pub canvas_w: i32,
    pub canvas_h: i32,
    pub frames_requested: u32,
    pub frames_presented: u32,
    pub degenerate_frames: u32,
    pub setup_ms: f64,
    pub first_frame_ms: f64,
    pub total_ms: f64,
    pub render_ms_p50: f64,
    pub render_ms_p95: f64,
    pub render_ms_max: f64,
    pub interval_ms_p50: f64,
    pub interval_ms_p95: f64,
    pub interval_ms_max: f64,
    pub dropped_frames: u32,
    // ---- C1-A corrected timing breakdown (backward-compatible additions) ----
    /// Number of steady-state normal frames included in the `steady_*` statistics
    /// (excludes the first presented frame and all degenerate frames).
    pub steady_frames: u32,
    /// First presented frame breakdown (ms, QPC monotonic).
    pub first_frame_raster_ms: f64,
    pub first_frame_submit_ms: f64,
    pub first_frame_dwmflush_ms: f64,
    pub first_frame_total_ms: f64,
    /// Steady-state normal frames: CPU raster time (`render_frame`, incl. full clear).
    pub steady_raster_ms_p50: f64,
    pub steady_raster_ms_p95: f64,
    pub steady_raster_ms_max: f64,
    /// Steady-state normal frames: `UpdateLayeredWindow` call duration only
    /// (does NOT include DWM composition or screen presentation latency).
    pub steady_submit_ms_p50: f64,
    pub steady_submit_ms_p95: f64,
    pub steady_submit_ms_max: f64,
    /// Steady-state normal frames: whole frame from before `warp_grid` to after submit.
    pub steady_frame_total_ms_p50: f64,
    pub steady_frame_total_ms_p95: f64,
    pub steady_frame_total_ms_max: f64,
    /// Intervals between consecutive presented normal frames (steady-state only).
    pub steady_interval_ms_p50: f64,
    pub steady_interval_ms_p95: f64,
    pub steady_interval_ms_max: f64,
    pub cancelled: bool,
    /// True only after the first frame was shown and DWM composition was confirmed
    /// (`DwmFlush == S_OK`), before `first_frame_event` is signaled.
    pub first_frame_presented: bool,
    /// A first-frame presentation confirmation failure (not cancel).
    pub presentation_failed: bool,
    /// Restore teardown could not verify an uncloak ack (diagnostic only; Hook decides state).
    pub uncloak_failed: bool,
}

fn smoothstep(p: f32) -> f32 {
    let p = p.clamp(0.0, 1.0);
    p * p * (3.0 - 2.0 * p)
}

fn percentile(mut v: Vec<f64>, p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    let idx = ((v.len() - 1) as f64 * p).round() as usize;
    v[idx.min(v.len() - 1)]
}

fn percentile_sorted(v: &[f64], p: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let idx = ((v.len() - 1) as f64 * p).round() as usize;
    v[idx.min(v.len() - 1)]
}

/// Sorts in place once and returns (p50, p95, max). No per-frame allocation; called once at teardown.
fn summarize_in_place(v: &mut [f64]) -> (f64, f64, f64) {
    if v.is_empty() {
        return (0.0, 0.0, 0.0);
    }
    v.sort_by(|a, b| a.partial_cmp(b).unwrap_or(std::cmp::Ordering::Equal));
    (
        percentile_sorted(v, 0.50),
        percentile_sorted(v, 0.95),
        v[v.len() - 1],
    )
}

fn compute_canvas(win_rect: RectI32, target: RectI32, mon_union: RectI32) -> Option<RectI32> {
    let w = GeometryF::from_rect(win_rect);
    let i = GeometryF::from_rect(target);
    let sway = ((w.x - i.x).abs().max((w.x + w.width - i.x - i.width).abs())) / 7.0;
    // The lamp curve's horizontal sway is bounded by sway = |dx| / 7 (see lamp_vertex_macos).
    // Previously we padded by w.width/2 as well, which expanded the canvas to ~full screen width.
    let pad_x = (sway.ceil() as i32) + 2;
    let mut left = win_rect.left.min(target.left) - pad_x;
    let mut right = win_rect.right.max(target.right) + pad_x;
    let mut top = win_rect.top.min(target.top);
    let mut bottom = win_rect.bottom.max(target.bottom);

    let vs = win::virtual_screen_rect();
    left = left.max(mon_union.left).max(vs.left);
    right = right.min(mon_union.right).min(vs.right);
    top = top.max(mon_union.top).max(vs.top);
    bottom = bottom.min(mon_union.bottom).min(vs.bottom);
    // Never clip the window or target column.
    left = left.min(win_rect.left).min(target.left);
    right = right.max(win_rect.right).max(target.right);
    top = top.min(win_rect.top).min(target.top);
    bottom = bottom.max(win_rect.bottom).max(target.bottom);
    if right - left < 2 || bottom - top < 2 {
        return None;
    }
    let r = RectI32::new(left, top, right, bottom);
    if (r.width() as i64) * (r.height() as i64) > lumen_protocol::MAX_SNAPSHOT_PIXELS as i64 {
        return None;
    }
    Some(r)
}

struct HiResTimer(HANDLE);
impl HiResTimer {
    fn new() -> Option<Self> {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        let h = unsafe {
            CreateWaitableTimerExW(
                std::ptr::null(),
                std::ptr::null(),
                CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
                windows_sys::Win32::System::Threading::TIMER_MODIFY_STATE | SYNCHRONIZE,
            )
        };
        if h.is_null() {
            None
        } else {
            Some(Self(h))
        }
    }
    fn sleep_ms(&self, ms: f64) {
        if ms <= 0.05 {
            std::thread::yield_now();
            return;
        }
        let due: i64 = -((ms * 10_000.0) as i64);
        unsafe {
            SetWaitableTimer(self.0, &due, 0, None, std::ptr::null(), 0);
            WaitForSingleObject(self.0, 100);
        }
    }
    /// Sleeps for `ms` while watching `cancel`; returns true when cancelled.
    fn wait_ms_or_cancel(&self, ms: f64, cancel: Option<HANDLE>) -> bool {
        if ms <= 0.05 {
            std::thread::yield_now();
            return is_cancel_signaled(cancel);
        }
        let due: i64 = -((ms * 10_000.0).round() as i64).max(1);
        unsafe {
            if SetWaitableTimer(self.0, &due, 0, None, std::ptr::null(), 0) == 0 {
                // Fallback: never hot-spin if the waitable timer could not be armed.
                let sleep_ms = ms.clamp(0.05, 1.0);
                std::thread::sleep(std::time::Duration::from_secs_f64(sleep_ms / 1000.0));
                return is_cancel_signaled(cancel);
            }
            if let Some(c) = cancel {
                let handles = [self.0, c];
                let r = WaitForMultipleObjects(2, handles.as_ptr(), 0, 100);
                r == 1
            } else {
                let _ = WaitForSingleObject(self.0, 100);
                false
            }
        }
    }
}

fn is_cancel_signaled(cancel: Option<HANDLE>) -> bool {
    cancel.is_some_and(|c| unsafe { WaitForSingleObject(c, 0) == 0 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureWaitResult {
    Ready,
    Aborted,
    Timeout,
}

/// Bounded wait for the Hook's snapshot capture to finish (or be cancelled). Uses a
/// high-resolution waitable timer; if it cannot be created the daemon still performs a
/// bounded WaitForMultipleObjects (the Hook's own capture budget cancels within 18 ms).
unsafe fn wait_for_capture_ready(opts: &RenderOptions, timeout_ms: u32) -> CaptureWaitResult {
    let Some(ready) = opts.capture_ready_event else {
        return CaptureWaitResult::Aborted;
    };
    const SYNCHRONIZE: u32 = 0x0010_0000;
    const TIMER_MODIFY_STATE: u32 = 0x0002;
    let mut handles: Vec<HANDLE> = Vec::with_capacity(4);
    handles.push(ready);
    let cancel_idx = opts.cancel_event.map(|c| {
        handles.push(c);
        (handles.len() - 1) as u32
    });
    let done_idx = opts.done_event.map(|d| {
        handles.push(d);
        (handles.len() - 1) as u32
    });
    let timer = CreateWaitableTimerExW(
        std::ptr::null(),
        std::ptr::null(),
        CREATE_WAITABLE_TIMER_HIGH_RESOLUTION,
        TIMER_MODIFY_STATE | SYNCHRONIZE,
    );
    let mut timer_armed = false;
    if !timer.is_null() {
        let due: i64 = -((timeout_ms.max(1) as i64) * 10_000);
        if SetWaitableTimer(timer, &due, 0, None, std::ptr::null(), 0) != 0 {
            handles.push(timer);
            timer_armed = true;
        } else {
            CloseHandle(timer);
        }
    }
    let r = WaitForMultipleObjects(
        handles.len() as u32,
        handles.as_ptr(),
        0,
        timeout_ms.saturating_add(2),
    );
    if timer_armed {
        CloseHandle(timer);
    }
    if r == 0 || WaitForSingleObject(ready, 0) == 0 {
        CaptureWaitResult::Ready
    } else if cancel_idx == Some(r)
        || done_idx == Some(r)
        || is_cancel_signaled(opts.cancel_event)
        || opts
            .done_event
            .is_some_and(|d| WaitForSingleObject(d, 0) == 0)
    {
        CaptureWaitResult::Aborted
    } else {
        CaptureWaitResult::Timeout
    }
}

/// Waits until `due_qpc` (absolute QPC ticks) or cancellation; returns true if cancelled.
fn wait_until_qpc(
    due_qpc: i64,
    freq: i64,
    timer: &Option<HiResTimer>,
    cancel: Option<HANDLE>,
) -> bool {
    loop {
        if is_cancel_signaled(cancel) {
            return true;
        }
        let now = qpc_now();
        let remain = due_qpc - now;
        if remain <= 0 {
            return false;
        }
        let remain_ms = remain as f64 * 1000.0 / freq as f64;
        if remain_ms > 0.7 {
            // Leave a short spin tail so a late-waking high-resolution timer cannot push
            // UpdateLayeredWindow out of the narrow commit window.
            if let Some(t) = timer {
                if t.wait_ms_or_cancel((remain_ms - 0.6).max(0.1), cancel) {
                    return true;
                }
            } else {
                let ms = (remain_ms - 0.6).clamp(0.05, 1.0);
                std::thread::sleep(std::time::Duration::from_secs_f64(ms / 1000.0));
            }
        } else {
            let mut spins = 0u32;
            while qpc_now() < due_qpc {
                if is_cancel_signaled(cancel) {
                    return true;
                }
                std::hint::spin_loop();
                spins += 1;
                if spins >= 4096 {
                    spins = 0;
                    std::thread::yield_now();
                }
            }
            return false;
        }
    }
}

/// Chooses an integer multiple of the display refresh period whose frame rate stays in the
/// 45..=80 Hz comfort band (highest rate wins), matching Windhawk macOS Genie's 2x-refresh
/// pacing concept but generalized to refresh rates that do not divide by 2 cleanly (e.g.,
/// 60Hz -> 60fps, 120Hz -> 60fps, 144Hz -> 72fps, 165Hz -> 55fps). Every frame target is an
/// integer number of vblank periods, eliminating the 60Hz-on-144Hz 2/3-vsync beat judder.
fn target_refresh_multiple(hz: f64) -> u32 {
    if hz <= 80.0 {
        return 1;
    }
    let mut best: Option<(u32, f64)> = None;
    for k in 1..=15u32 {
        let rate = hz / k as f64;
        if (45.0..=80.0).contains(&rate) && best.is_none_or(|(_, br)| rate > br) {
            best = Some((k, rate));
        }
    }
    if let Some((k, _)) = best {
        k
    } else {
        ((hz / 60.0).round().max(1.0)) as u32
    }
}

fn fault_enabled(tag: &str) -> bool {
    std::env::var("LUMEN_TEST_FAULT")
        .map(|v| v.split(',').any(|s| s.trim() == tag))
        .unwrap_or(false)
}

fn fault_ghost_create() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| fault_enabled("ghost_create_fail"))
}
impl Drop for HiResTimer {
    fn drop(&mut self) {
        unsafe {
            CloseHandle(self.0);
        }
    }
}

fn qpc_freq() -> i64 {
    let mut f = 0i64;
    unsafe {
        QueryPerformanceFrequency(&mut f);
    }
    if f <= 0 {
        10_000_000
    } else {
        f
    }
}
fn qpc_now() -> i64 {
    let mut t = 0i64;
    unsafe {
        QueryPerformanceCounter(&mut t);
    }
    t
}
fn ms_since(start: i64, freq: i64) -> f64 {
    (qpc_now() - start) as f64 * 1000.0 / freq as f64
}

type BBox = (i32, i32, i32, i32);

#[inline]
fn edge(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
    (px - ax) * (by - ay) - (py - ay) * (bx - ax)
}

/// Copies one 4-byte BGRA pixel through a native-endian aligned `u32` load/store.
///
/// # Safety
///
/// Validated by `raster_tri` before entering the aligned branch:
/// - `src` and `dst` are distinct allocations/slices (Rust's aliasing rules on the
///   `&[u8]` / `&mut [u8]` parameters already forbid overlap).
/// - Both pointers are 4-byte aligned (base pointer alignment, stride and x/y offsets
///   are all multiples of 4) and the 4-byte accesses are in bounds.
/// - Reading and writing with the same native endianness preserves byte order exactly,
///   so the BGRA byte layout is unchanged.
#[inline]
unsafe fn copy_pixel_u32(src: *const u8, dst: *mut u8) {
    let v = std::ptr::read(src as *const u32);
    std::ptr::write(dst as *mut u32, v);
}

/// Conservative horizontal span for a triangle scanline (inclusive pixel indices, clipped to
/// the triangle's global bbox). The exact per-pixel edge test still decides inclusion; skipping
/// pixels 2 px outside the geometric span avoids testing both full tile bounding boxes
/// (roughly 2x overdraw per tile) while preserving byte-identical output.
#[derive(Clone, Copy)]
struct SpanEdge {
    ax: f32,
    ay: f32,
    slope: f32,
    ymin: f32,
    ymax: f32,
}

#[inline]
fn span_edges(p0: (f32, f32), p1: (f32, f32), p2: (f32, f32)) -> ([SpanEdge; 3], usize) {
    let zero = SpanEdge {
        ax: 0.0,
        ay: 0.0,
        slope: 0.0,
        ymin: 0.0,
        ymax: 0.0,
    };
    let mut out = [zero; 3];
    let mut n = 0usize;
    for (a, b) in [(p0, p1), (p1, p2), (p2, p0)] {
        let dy = b.1 - a.1;
        if dy.abs() < 1.0e-7 {
            continue;
        }
        out[n] = SpanEdge {
            ax: a.0,
            ay: a.1,
            slope: (b.0 - a.0) / dy,
            ymin: a.1.min(b.1),
            ymax: a.1.max(b.1),
        };
        n += 1;
    }
    (out, n)
}

#[inline]
fn row_span_edges(edges: &[SpanEdge], py: f32, gx0: i32, gx1: i32) -> Option<(i32, i32)> {
    const EPS: f32 = 1.0e-4;
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    for e in edges {
        if py < e.ymin - EPS || py > e.ymax + EPS {
            continue;
        }
        let x = e.ax + (py - e.ay) * e.slope;
        if x < min_x {
            min_x = x;
        }
        if x > max_x {
            max_x = x;
        }
    }
    if !min_x.is_finite() || !max_x.is_finite() {
        return None;
    }
    let rx0 = (min_x.floor() as i32 - 2).max(gx0);
    let rx1 = (max_x.ceil() as i32 + 2).min(gx1);
    if rx0 > rx1 {
        None
    } else {
        Some((rx0, rx1))
    }
}

#[allow(clippy::too_many_arguments)]
fn raster_tri(
    src: &[u8],
    sw: i32,
    sh: i32,
    stride: usize,
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    uv0: (f32, f32),
    uv1: (f32, f32),
    uv2: (f32, f32),
) -> bool {
    raster_tri_clipped(
        src,
        sw,
        sh,
        stride,
        dst,
        cw,
        ch,
        p0,
        p1,
        p2,
        uv0,
        uv1,
        uv2,
        0,
        ch - 1,
        0,
    )
}

/// Clipped variant used by both the serial renderer and horizontal-band worker threads.
/// `clip_y0..=clip_y1` are full-canvas row indices; `dst_y_off` is the canvas row stored at
/// `dst` row 0 (0 for the full canvas, band top for a band slice). Coordinates and pixel math
/// stay in full-canvas space so banded output is byte-identical to the serial path.
#[allow(clippy::too_many_arguments)]
fn raster_tri_clipped(
    src: &[u8],
    sw: i32,
    sh: i32,
    stride: usize,
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    p0: (f32, f32),
    mut p1: (f32, f32),
    mut p2: (f32, f32),
    uv0: (f32, f32),
    mut uv1: (f32, f32),
    mut uv2: (f32, f32),
    clip_y0: i32,
    clip_y1: i32,
    dst_y_off: i32,
) -> bool {
    let mut area = edge(p0.0, p0.1, p1.0, p1.1, p2.0, p2.1);
    if area.abs() < 1.0e-4 {
        return false;
    }
    if area < 0.0 {
        std::mem::swap(&mut p1, &mut p2);
        std::mem::swap(&mut uv1, &mut uv2);
        area = -area;
    }
    let min_x = p0.0.min(p1.0).min(p2.0).floor() as i32;
    let max_x = p0.0.max(p1.0).max(p2.0).ceil() as i32;
    let min_y = p0.1.min(p1.1).min(p2.1).floor() as i32;
    let max_y = p0.1.max(p1.1).max(p2.1).ceil() as i32;
    let x0 = min_x.max(0);
    let x1 = max_x.min(cw - 1);
    let y0 = min_y.max(clip_y0);
    let y1 = max_y.min(clip_y1);
    if x0 > x1 || y0 > y1 {
        return false;
    }
    let inv_area = 1.0 / area;
    // Edge coefficients: precomputed once per triangle instead of per pixel. The arithmetic
    // order matches `edge()` exactly: `(px - ax) * (by - ay) - (py - ay) * (bx - ax)`. The
    // `(py - ay) * (bx - ax)` term is invariant across the inner x loop and is hoisted per row.
    let dx0 = p2.0 - p1.0;
    let dy0 = p2.1 - p1.1;
    let dx1 = p0.0 - p2.0;
    let dy1 = p0.1 - p2.1;
    let dx2 = p1.0 - p0.0;
    let dy2 = p1.1 - p0.1;
    let (span_buf, span_n) = span_edges(p0, p1, p2);
    let span = &span_buf[..span_n];
    // Validate the aligned u32 fast path once per triangle. All offsets into the pixel
    // buffers are multiples of 4 when `stride` is a multiple of 4, so a 4-byte aligned base
    // pointer guarantees aligned 4-byte accesses. Anything unexpected falls back to the
    // original bounds-checked byte copy.
    let src_bytes = stride.checked_mul(sh.max(0) as usize);
    let dst_bytes = (cw.max(0) as usize)
        .checked_mul(ch.max(0) as usize)
        .and_then(|n| n.checked_mul(4));
    let aligned_u32 = sw > 0
        && sh > 0
        && cw > 0
        && ch > 0
        && stride >= (sw as usize) * 4
        && stride.is_multiple_of(4)
        && src_bytes.is_some_and(|n| src.len() >= n)
        && dst_bytes.is_some_and(|n| dst.len() >= n)
        && (src.as_ptr() as usize).is_multiple_of(4)
        && (dst.as_ptr() as usize).is_multiple_of(4);
    let mut drew = false;
    if aligned_u32 {
        #[cfg(target_arch = "x86_64")]
        if has_avx2() && x1 - x0 + 1 >= 8 {
            // SAFETY: aligned_u32 and bounds were validated above; AVX2 detected at runtime.
            return unsafe {
                raster_tri_avx2(
                    src.as_ptr(),
                    dst.as_mut_ptr(),
                    sw,
                    sh,
                    stride,
                    cw,
                    ch,
                    p0,
                    p1,
                    p2,
                    uv0,
                    uv1,
                    uv2,
                    dx0,
                    dy0,
                    dx1,
                    dy1,
                    dx2,
                    dy2,
                    inv_area,
                    x0,
                    x1,
                    y0,
                    y1,
                    dst_y_off,
                )
            };
        }
        let src_ptr = src.as_ptr();
        let dst_ptr = dst.as_mut_ptr();
        for y in y0..=y1 {
            let py = y as f32 + 0.5;
            let Some((rx0, rx1)) = row_span_edges(span, py, x0, x1) else {
                continue;
            };
            let row0 = (py - p1.1) * dx0;
            let row1 = (py - p2.1) * dx1;
            let row2 = (py - p0.1) * dx2;
            let row = ((y - dst_y_off) as usize) * (cw as usize) * 4;
            for x in rx0..=rx1 {
                let px = x as f32 + 0.5;
                let w0 = ((px - p1.0) * dy0 - row0) * inv_area;
                let w1 = ((px - p2.0) * dy1 - row1) * inv_area;
                let w2 = ((px - p0.0) * dy2 - row2) * inv_area;
                if w0 >= -0.0001 && w1 >= -0.0001 && w2 >= -0.0001 {
                    let u = w0 * uv0.0 + w1 * uv1.0 + w2 * uv2.0;
                    let v = w0 * uv0.1 + w1 * uv1.1 + w2 * uv2.1;
                    let sx = (u.floor() as i32).clamp(0, sw - 1);
                    let sy = (v.floor() as i32).clamp(0, sh - 1);
                    let si = (sy as usize) * stride + (sx as usize) * 4;
                    let di = row + (x as usize) * 4;
                    // SAFETY: checked above: both base pointers are 4-byte aligned, stride and
                    // all pixel offsets are multiples of 4, and the slice length checks plus
                    // sx/sy/x/y clamping guarantee `si + 4 <= src.len()` and `di + 4 <= dst.len()`.
                    // `src` and `dst` come from distinct `&[u8]` / `&mut [u8]` parameters.
                    unsafe {
                        copy_pixel_u32(src_ptr.add(si), dst_ptr.add(di));
                    }
                    drew = true;
                }
            }
        }
    } else {
        for y in y0..=y1 {
            let py = y as f32 + 0.5;
            let Some((rx0, rx1)) = row_span_edges(span, py, x0, x1) else {
                continue;
            };
            let row0 = (py - p1.1) * dx0;
            let row1 = (py - p2.1) * dx1;
            let row2 = (py - p0.1) * dx2;
            let row = ((y - dst_y_off) as usize) * (cw as usize) * 4;
            for x in rx0..=rx1 {
                let px = x as f32 + 0.5;
                let w0 = ((px - p1.0) * dy0 - row0) * inv_area;
                let w1 = ((px - p2.0) * dy1 - row1) * inv_area;
                let w2 = ((px - p0.0) * dy2 - row2) * inv_area;
                if w0 >= -0.0001 && w1 >= -0.0001 && w2 >= -0.0001 {
                    let u = w0 * uv0.0 + w1 * uv1.0 + w2 * uv2.0;
                    let v = w0 * uv0.1 + w1 * uv1.1 + w2 * uv2.1;
                    let sx = (u.floor() as i32).clamp(0, sw - 1);
                    let sy = (v.floor() as i32).clamp(0, sh - 1);
                    let si = (sy as usize) * stride + (sx as usize) * 4;
                    let di = row + (x as usize) * 4;
                    dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
                    drew = true;
                }
            }
        }
    }
    drew
}

#[cfg(target_arch = "x86_64")]
fn has_avx2() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| std::arch::is_x86_feature_detected!("avx2"))
}

/// AVX2 8-pixel-wide barycentric test matching the scalar operation order lane-for-lane so
/// output pixels stay byte-identical to the reference rasterizer (verified by oracle tests).
#[cfg(target_arch = "x86_64")]
#[allow(clippy::too_many_arguments)]
#[target_feature(enable = "avx2")]
unsafe fn raster_tri_avx2(
    src_ptr: *const u8,
    dst_ptr: *mut u8,
    sw: i32,
    sh: i32,
    stride: usize,
    cw: i32,
    ch: i32,
    p0: (f32, f32),
    p1: (f32, f32),
    p2: (f32, f32),
    uv0: (f32, f32),
    uv1: (f32, f32),
    uv2: (f32, f32),
    dx0: f32,
    dy0: f32,
    dx1: f32,
    dy1: f32,
    dx2: f32,
    dy2: f32,
    inv_area: f32,
    x0: i32,
    x1: i32,
    y0: i32,
    y1: i32,
    dst_y_off: i32,
) -> bool {
    use std::arch::x86_64::*;
    let _ = ch;
    let p0x = _mm256_set1_ps(p0.0);
    let p1x = _mm256_set1_ps(p1.0);
    let p2x = _mm256_set1_ps(p2.0);
    let dy0v = _mm256_set1_ps(dy0);
    let dy1v = _mm256_set1_ps(dy1);
    let dy2v = _mm256_set1_ps(dy2);
    let inv = _mm256_set1_ps(inv_area);
    let eps = _mm256_set1_ps(-0.0001_f32);
    let half = _mm256_set1_ps(0.5);
    let zero_i = _mm256_setzero_si256();
    let max_sx = _mm256_set1_epi32(sw - 1);
    let max_sy = _mm256_set1_epi32(sh - 1);
    let offs = _mm256_setr_epi32(0, 1, 2, 3, 4, 5, 6, 7);
    let uv0x = _mm256_set1_ps(uv0.0);
    let uv0y = _mm256_set1_ps(uv0.1);
    let uv1x = _mm256_set1_ps(uv1.0);
    let uv1y = _mm256_set1_ps(uv1.1);
    let uv2x = _mm256_set1_ps(uv2.0);
    let uv2y = _mm256_set1_ps(uv2.1);
    let (span_buf, span_n) = span_edges(p0, p1, p2);
    let span = &span_buf[..span_n];
    let mut drew = false;
    for y in y0..=y1 {
        let py = y as f32 + 0.5;
        let Some((rx0, rx1)) = row_span_edges(span, py, x0, x1) else {
            continue;
        };
        let row0 = (py - p1.1) * dx0;
        let row1 = (py - p2.1) * dx1;
        let row2 = (py - p0.1) * dx2;
        let row0v = _mm256_set1_ps(row0);
        let row1v = _mm256_set1_ps(row1);
        let row2v = _mm256_set1_ps(row2);
        let row = ((y - dst_y_off) as usize) * (cw as usize) * 4;
        let mut x = rx0;
        while x + 7 <= rx1 {
            let xi = _mm256_add_epi32(_mm256_set1_epi32(x), offs);
            let px = _mm256_add_ps(_mm256_cvtepi32_ps(xi), half);
            let w0 = _mm256_mul_ps(
                _mm256_sub_ps(_mm256_mul_ps(_mm256_sub_ps(px, p1x), dy0v), row0v),
                inv,
            );
            let w1 = _mm256_mul_ps(
                _mm256_sub_ps(_mm256_mul_ps(_mm256_sub_ps(px, p2x), dy1v), row1v),
                inv,
            );
            let w2 = _mm256_mul_ps(
                _mm256_sub_ps(_mm256_mul_ps(_mm256_sub_ps(px, p0x), dy2v), row2v),
                inv,
            );
            let inside = _mm256_and_ps(
                _mm256_and_ps(
                    _mm256_cmp_ps::<_CMP_GE_OQ>(w0, eps),
                    _mm256_cmp_ps::<_CMP_GE_OQ>(w1, eps),
                ),
                _mm256_cmp_ps::<_CMP_GE_OQ>(w2, eps),
            );
            let mask = _mm256_movemask_ps(inside) as u32;
            if mask != 0 {
                let u = _mm256_add_ps(
                    _mm256_add_ps(_mm256_mul_ps(w0, uv0x), _mm256_mul_ps(w1, uv1x)),
                    _mm256_mul_ps(w2, uv2x),
                );
                let v = _mm256_add_ps(
                    _mm256_add_ps(_mm256_mul_ps(w0, uv0y), _mm256_mul_ps(w1, uv1y)),
                    _mm256_mul_ps(w2, uv2y),
                );
                let sx = _mm256_min_epi32(
                    _mm256_max_epi32(_mm256_cvttps_epi32(_mm256_floor_ps(u)), zero_i),
                    max_sx,
                );
                let sy = _mm256_min_epi32(
                    _mm256_max_epi32(_mm256_cvttps_epi32(_mm256_floor_ps(v)), zero_i),
                    max_sy,
                );
                let di = row + (x as usize) * 4;
                let s = [
                    (_mm256_extract_epi32::<0>(sy) as usize) * stride
                        + (_mm256_extract_epi32::<0>(sx) as usize) * 4,
                    (_mm256_extract_epi32::<1>(sy) as usize) * stride
                        + (_mm256_extract_epi32::<1>(sx) as usize) * 4,
                    (_mm256_extract_epi32::<2>(sy) as usize) * stride
                        + (_mm256_extract_epi32::<2>(sx) as usize) * 4,
                    (_mm256_extract_epi32::<3>(sy) as usize) * stride
                        + (_mm256_extract_epi32::<3>(sx) as usize) * 4,
                    (_mm256_extract_epi32::<4>(sy) as usize) * stride
                        + (_mm256_extract_epi32::<4>(sx) as usize) * 4,
                    (_mm256_extract_epi32::<5>(sy) as usize) * stride
                        + (_mm256_extract_epi32::<5>(sx) as usize) * 4,
                    (_mm256_extract_epi32::<6>(sy) as usize) * stride
                        + (_mm256_extract_epi32::<6>(sx) as usize) * 4,
                    (_mm256_extract_epi32::<7>(sy) as usize) * stride
                        + (_mm256_extract_epi32::<7>(sx) as usize) * 4,
                ];
                if mask == 0xFF {
                    for (lane, &si) in s.iter().enumerate() {
                        copy_pixel_u32(src_ptr.add(si), dst_ptr.add(di + lane * 4));
                    }
                } else {
                    for (lane, &si) in s.iter().enumerate() {
                        if mask & (1u32 << lane) != 0 {
                            copy_pixel_u32(src_ptr.add(si), dst_ptr.add(di + lane * 4));
                        }
                    }
                }
                drew = true;
            }
            x += 8;
        }
        while x <= rx1 {
            let px = x as f32 + 0.5;
            let w0 = ((px - p1.0) * dy0 - row0) * inv_area;
            let w1 = ((px - p2.0) * dy1 - row1) * inv_area;
            let w2 = ((px - p0.0) * dy2 - row2) * inv_area;
            if w0 >= -0.0001 && w1 >= -0.0001 && w2 >= -0.0001 {
                let u = w0 * uv0.0 + w1 * uv1.0 + w2 * uv2.0;
                let v = w0 * uv0.1 + w1 * uv1.1 + w2 * uv2.1;
                let sx = (u.floor() as i32).clamp(0, sw - 1);
                let sy = (v.floor() as i32).clamp(0, sh - 1);
                let si = sy as usize * stride + sx as usize * 4;
                let di = row + x as usize * 4;
                copy_pixel_u32(src_ptr.add(si), dst_ptr.add(di));
                drew = true;
            }
            x += 1;
        }
    }
    drew
}

/// Bounding box (inclusive, canvas-local pixels) covered by all grid vertices, clipped to the
/// canvas. Returns `None` when the grid is empty, non-finite, or entirely outside the canvas.
fn grid_canvas_bbox(
    grid: &[PointF],
    canvas_left: i32,
    canvas_top: i32,
    cw: i32,
    ch: i32,
) -> Option<BBox> {
    if grid.is_empty() || cw <= 0 || ch <= 0 {
        return None;
    }
    let mut min_x = f32::INFINITY;
    let mut max_x = f32::NEG_INFINITY;
    let mut min_y = f32::INFINITY;
    let mut max_y = f32::NEG_INFINITY;
    for p in grid {
        min_x = min_x.min(p.x);
        max_x = max_x.max(p.x);
        min_y = min_y.min(p.y);
        max_y = max_y.max(p.y);
    }
    if !min_x.is_finite() || !max_x.is_finite() || !min_y.is_finite() || !max_y.is_finite() {
        return None;
    }
    let x0 = ((min_x - canvas_left as f32).floor() as i32).max(0);
    let x1 = ((max_x - canvas_left as f32).ceil() as i32).min(cw - 1);
    let y0 = ((min_y - canvas_top as f32).floor() as i32).max(0);
    let y1 = ((max_y - canvas_top as f32).ceil() as i32).min(ch - 1);
    if x0 > x1 || y0 > y1 {
        None
    } else {
        Some((x0, y0, x1, y1))
    }
}

fn union_bbox(a: Option<BBox>, b: Option<BBox>) -> Option<BBox> {
    match (a, b) {
        (Some((ax0, ay0, ax1, ay1)), Some((bx0, by0, bx1, by1))) => {
            Some((ax0.min(bx0), ay0.min(by0), ax1.max(bx1), ay1.max(by1)))
        }
        (Some(x), None) | (None, Some(x)) => Some(x),
        (None, None) => None,
    }
}

fn clear_bbox(dst: &mut [u8], cw: i32, ch: i32, bbox: BBox) {
    let (x0, y0, x1, y1) = bbox;
    if x0 > x1 || y0 > y1 || cw <= 0 || ch <= 0 {
        return;
    }
    let row_bytes = cw as usize * 4;
    let a = x0 as usize * 4;
    let b = (x1 as usize + 1) * 4;
    for y in y0..=y1 {
        let off = y as usize * row_bytes;
        dst[off + a..off + b].fill(0);
    }
}

/// Canvas pixel area above which steady frames are rasterized in horizontal bands across up to
/// 4 threads. Below this size serial rasterization already fits comfortably inside a 60 fps
/// frame budget, so avoid thread-spawn overhead.
const PARALLEL_RENDER_MIN_PIXELS: i64 = 1_500_000;

#[allow(clippy::too_many_arguments)]
fn render_band(
    src: &[u8],
    sw: i32,
    sh: i32,
    stride: usize,
    dst: &mut [u8],
    cw: i32,
    band_top: i32,
    band_h: i32,
    grid: &[PointF],
    tiles: usize,
    canvas_left: i32,
    canvas_top: i32,
    clear: Option<BBox>,
) -> bool {
    if let Some((x0, y0, x1, y1)) = clear {
        let by0 = y0.max(band_top);
        let by1 = y1.min(band_top + band_h - 1);
        if by0 <= by1 {
            clear_bbox(dst, cw, band_h, (x0, by0 - band_top, x1, by1 - band_top));
        }
    }
    let mut any = false;
    let row = tiles + 1;
    let clip_y0 = band_top;
    let clip_y1 = band_top + band_h - 1;
    for ty in 0..tiles {
        for tx in 0..tiles {
            let p1 = grid[ty * row + tx];
            let p2 = grid[ty * row + tx + 1];
            let p3 = grid[(ty + 1) * row + tx];
            let p4 = grid[(ty + 1) * row + tx + 1];
            let c1 = (p1.x - canvas_left as f32, p1.y - canvas_top as f32);
            let c2 = (p2.x - canvas_left as f32, p2.y - canvas_top as f32);
            let c3 = (p3.x - canvas_left as f32, p3.y - canvas_top as f32);
            let c4 = (p4.x - canvas_left as f32, p4.y - canvas_top as f32);
            let u0 = (tx as f32) * (sw as f32) / (tiles as f32);
            let u1 = ((tx + 1) as f32) * (sw as f32) / (tiles as f32);
            let v0 = (ty as f32) * (sh as f32) / (tiles as f32);
            let v1 = ((ty + 1) as f32) * (sh as f32) / (tiles as f32);
            if raster_tri_clipped(
                src,
                sw,
                sh,
                stride,
                dst,
                cw,
                band_h,
                c1,
                c2,
                c3,
                (u0, v0),
                (u1, v0),
                (u0, v1),
                clip_y0,
                clip_y1,
                band_top,
            ) {
                any = true;
            }
            if raster_tri_clipped(
                src,
                sw,
                sh,
                stride,
                dst,
                cw,
                band_h,
                c2,
                c4,
                c3,
                (u1, v0),
                (u1, v1),
                (u0, v1),
                clip_y0,
                clip_y1,
                band_top,
            ) {
                any = true;
            }
        }
    }
    any
}

fn parallel_render_threads(cw: i32, ch: i32) -> usize {
    let area = (cw as i64).saturating_mul(ch as i64);
    let avail = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(1);
    if area >= PARALLEL_RENDER_MIN_PIXELS && avail >= 2 {
        avail.min(4).min(ch.max(1) as usize)
    } else {
        1
    }
}

/// Per-frame job sent to a persistent band worker. Raw addresses are reconstructed only inside
/// `run_render_job`; the pool waits for every worker to report completion before `render`
/// returns, so `dst` is exclusively borrowed and `src`/`grid` stay alive for the whole job.
struct RenderJob {
    quit: bool,
    src_ptr: usize,
    src_len: usize,
    dst_ptr: usize,
    dst_len: usize,
    sw: i32,
    sh: i32,
    stride: usize,
    cw: i32,
    band_top: i32,
    band_h: i32,
    grid_ptr: usize,
    grid_len: usize,
    tiles: usize,
    canvas_left: i32,
    canvas_top: i32,
    clear: Option<BBox>,
}

unsafe fn run_render_job(job: &RenderJob) -> bool {
    let src = std::slice::from_raw_parts(job.src_ptr as *const u8, job.src_len);
    let dst = std::slice::from_raw_parts_mut(job.dst_ptr as *mut u8, job.dst_len);
    let grid = std::slice::from_raw_parts(job.grid_ptr as *const PointF, job.grid_len);
    render_band(
        src,
        job.sw,
        job.sh,
        job.stride,
        dst,
        job.cw,
        job.band_top,
        job.band_h,
        grid,
        job.tiles,
        job.canvas_left,
        job.canvas_top,
        job.clear,
    )
}

/// Persistent band-worker pool created lazily for one animation after its first frame, so the
/// Hook's first-frame gate never pays thread creation cost and steady frames avoid per-frame
/// thread spawn latency.
struct RenderPool {
    workers: Vec<JoinHandle<()>>,
    senders: Vec<Sender<RenderJob>>,
    done_rx: Receiver<bool>,
    n: usize,
}

impl RenderPool {
    fn new(threads: usize) -> Self {
        let n = threads.max(2);
        let (done_tx, done_rx) = mpsc::channel::<bool>();
        let mut senders = Vec::with_capacity(n - 1);
        let mut workers = Vec::with_capacity(n - 1);
        for _ in 1..n {
            let (tx, rx) = mpsc::channel::<RenderJob>();
            senders.push(tx);
            let done = done_tx.clone();
            workers.push(std::thread::spawn(move || {
                unsafe {
                    SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
                }
                while let Ok(job) = rx.recv() {
                    if job.quit {
                        break;
                    }
                    let any = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| unsafe {
                        run_render_job(&job)
                    }))
                    .unwrap_or(false);
                    if done.send(any).is_err() {
                        break;
                    }
                }
            }));
        }
        Self {
            workers,
            senders,
            done_rx,
            n,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn render(
        &self,
        src: &[u8],
        sw: i32,
        sh: i32,
        stride: usize,
        dst: &mut [u8],
        cw: i32,
        ch: i32,
        grid: &[PointF],
        tiles: usize,
        canvas_left: i32,
        canvas_top: i32,
        clear: Option<BBox>,
    ) -> bool {
        let n = self.n.min(ch.max(1) as usize).max(1);
        if n <= 1 {
            return render_band(
                src,
                sw,
                sh,
                stride,
                dst,
                cw,
                0,
                ch,
                grid,
                tiles,
                canvas_left,
                canvas_top,
                clear,
            );
        }
        let row_bytes = cw as usize * 4;
        let base = ch / n as i32;
        let rem = ch % n as i32;
        let mut bands = Vec::with_capacity(n);
        let mut top = 0i32;
        for i in 0..n {
            let h = base + if (i as i32) < rem { 1 } else { 0 };
            bands.push((top, h));
            top += h;
        }
        let dst_base = dst.as_mut_ptr() as usize;
        let src_ptr = src.as_ptr() as usize;
        let grid_ptr = grid.as_ptr() as usize;
        let mut any = false;
        let mut expected = 0usize;
        for i in 1..n {
            let (bt, bh) = bands[i];
            let job = RenderJob {
                quit: false,
                src_ptr,
                src_len: src.len(),
                dst_ptr: dst_base + (bt as usize) * row_bytes,
                dst_len: (bh as usize) * row_bytes,
                sw,
                sh,
                stride,
                cw,
                band_top: bt,
                band_h: bh,
                grid_ptr,
                grid_len: grid.len(),
                tiles,
                canvas_left,
                canvas_top,
                clear,
            };
            if self.senders[i - 1].send(job).is_err() {
                // Worker unexpectedly exited: render this band synchronously as a safe fallback.
                let band_dst =
                    &mut dst[(bt as usize) * row_bytes..(bt as usize + bh as usize) * row_bytes];
                if render_band(
                    src,
                    sw,
                    sh,
                    stride,
                    band_dst,
                    cw,
                    bt,
                    bh,
                    grid,
                    tiles,
                    canvas_left,
                    canvas_top,
                    clear,
                ) {
                    any = true;
                }
            } else {
                expected += 1;
            }
        }
        let (bt0, bh0) = bands[0];
        if render_band(
            src,
            sw,
            sh,
            stride,
            &mut dst[..(bh0 as usize) * row_bytes],
            cw,
            bt0,
            bh0,
            grid,
            tiles,
            canvas_left,
            canvas_top,
            clear,
        ) {
            any = true;
        }
        for _ in 0..expected {
            if let Ok(v) = self.done_rx.recv() {
                any |= v;
            }
        }
        any
    }
}

impl Drop for RenderPool {
    fn drop(&mut self) {
        for tx in &self.senders {
            let _ = tx.send(RenderJob {
                quit: true,
                src_ptr: 0,
                src_len: 0,
                dst_ptr: 0,
                dst_len: 0,
                sw: 0,
                sh: 0,
                stride: 0,
                cw: 0,
                band_top: 0,
                band_h: 0,
                grid_ptr: 0,
                grid_len: 0,
                tiles: 0,
                canvas_left: 0,
                canvas_top: 0,
                clear: None,
            });
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

/// Renders one frame into `dst` using a bounded clear instead of a full-canvas clear.
///
/// `prev_bbox` is the grid bounding box returned by the previous rendered frame (`None` means
/// clear the whole canvas, which is also safe for the first frame). The cleared region is the
/// union of the previous and current grid bounding boxes. Every pixel that could contain stale
/// data from an earlier frame lies inside `prev_bbox` (all triangles are bounded by grid
/// vertices), and every pixel the current frame can write lies inside the current bbox; pixels
/// outside the union have never been drawn since the last full clear and stay zero.
#[allow(clippy::too_many_arguments)]
fn render_frame(
    src: &[u8],
    sw: i32,
    sh: i32,
    stride: usize,
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    grid: &[PointF],
    tiles: usize,
    canvas_left: i32,
    canvas_top: i32,
    prev_bbox: Option<BBox>,
) -> (bool, Option<BBox>) {
    let cur_bbox = grid_canvas_bbox(grid, canvas_left, canvas_top, cw, ch);
    if cw <= 0 || ch <= 0 {
        return (false, cur_bbox);
    }
    let clear = if prev_bbox.is_none() {
        Some((0, 0, cw - 1, ch - 1))
    } else {
        union_bbox(prev_bbox, cur_bbox)
    };
    let any = render_band(
        src,
        sw,
        sh,
        stride,
        dst,
        cw,
        0,
        ch,
        grid,
        tiles,
        canvas_left,
        canvas_top,
        clear,
    );
    (any, cur_bbox)
}

/// First minimize frame (`p == 0`) is an exact identity copy of the source snapshot placed at
/// the window rect inside the canvas. Copy rows directly instead of running 2*tiles^2 triangles;
/// this removes ~6ms from the first-frame latency that the Hook gate waits on.
#[allow(clippy::too_many_arguments)]
fn render_identity_frame(
    src: &[u8],
    sw: i32,
    sh: i32,
    stride: usize,
    dst: &mut [u8],
    cw: i32,
    ch: i32,
    src_left: i32,
    src_top: i32,
    canvas_left: i32,
    canvas_top: i32,
) -> (bool, Option<BBox>) {
    dst.fill(0);
    if sw <= 0 || sh <= 0 || cw <= 0 || ch <= 0 {
        return (false, None);
    }
    let dx0 = src_left - canvas_left;
    let dy0 = src_top - canvas_top;
    let sx0 = (-dx0).max(0);
    let sy0 = (-dy0).max(0);
    let sx1 = sw.min(cw - dx0);
    let sy1 = sh.min(ch - dy0);
    if sx0 >= sx1 || sy0 >= sy1 {
        return (false, None);
    }
    let len = (sx1 - sx0) as usize * 4;
    let dst_stride = cw as usize * 4;
    let dst_x = (sx0 + dx0) as usize * 4;
    for sy in sy0..sy1 {
        let dy = sy + dy0;
        let src_off = sy as usize * stride + sx0 as usize * 4;
        let dst_off = dy as usize * dst_stride + dst_x;
        dst[dst_off..dst_off + len].copy_from_slice(&src[src_off..src_off + len]);
    }
    let bbox = (sx0 + dx0, sy0 + dy0, sx1 - 1 + dx0, sy1 - 1 + dy0);
    (true, Some(bbox))
}

/// Signals the owning Hook to uncloak and waits boundedly for a verified ack or explicit
/// failure. Never treats a timeout as success.
unsafe fn signal_uncloak_and_wait(opts: &RenderOptions) -> bool {
    let Some(ev) = opts.uncloak_event else {
        return false;
    };
    SetEvent(ev);
    let mut handles: Vec<HANDLE> = Vec::with_capacity(2);
    let ack_idx = if let Some(a) = opts.uncloaked_event {
        if !a.is_null() {
            handles.push(a);
            Some(0u32)
        } else {
            None
        }
    } else {
        None
    };
    if let Some(f) = opts.uncloak_failed_event {
        if !f.is_null() {
            handles.push(f);
        }
    }
    if handles.is_empty() || ack_idx.is_none() {
        return false;
    }
    let r = WaitForMultipleObjects(handles.len() as u32, handles.as_ptr(), 0, 300);
    ack_idx == Some(r)
}

/// Minimal teardown when the animation is canceled/fails before the render loop obtains
/// full canvas resources: still honors restore uncloak handshake, destroys any created
/// Ghost, resets transitions and signals done so the Hook gate/cleanup never deadlocks.
unsafe fn finish_without_ghost(opts: &RenderOptions, metrics: &mut RenderMetrics, ghost: HWND) {
    if opts.is_restore && opts.we_cloaked {
        let ok = signal_uncloak_and_wait(opts);
        if !ok {
            metrics.uncloak_failed = true;
            eprintln!(
                "[render] uncloak failed/timeout before render seq={} hwnd=0x{:X}",
                opts.seq, opts.hwnd as usize
            );
        }
    }
    if !ghost.is_null() {
        // Keep the ghost registered until DestroyWindow completes so a concurrent cancel
        // request cannot ack before the window is actually gone.
        DestroyWindow(ghost);
        crate::daemon::clear_active_ghost(opts.seq, ghost);
    }
    if opts.restore_transitions {
        win::set_transitions_disabled(opts.hwnd, false);
    }
    if let Some(ev) = opts.done_event {
        SetEvent(ev);
    }
}

/// Runs one ghost animation (minimize: p 0->p_max, restore: p_max->0) with:
/// - endpoint inset `p_max` keeping a visible ~4px symmetric bar at the taskbar icon edge
///   (no degenerate first/last frame, no hidden-then-flash transition);
/// - absolute QPC frame targets aligned to an integer multiple of the display refresh period;
/// - early rendering + a commit window inside the refresh period immediately before the
///   target vblank (no per-frame DwmFlush serialization; only first/last frame sync);
/// - cooperative cancel event and a teardown that always restores cloak/transitions/resources.
pub fn render_genie(
    source: &FrameSource<'_>,
    opts: &RenderOptions,
) -> Result<RenderMetrics, String> {
    struct PriorityGuard {
        prev: i32,
    }
    impl Drop for PriorityGuard {
        fn drop(&mut self) {
            if self.prev != THREAD_PRIORITY_ERROR_RETURN {
                unsafe {
                    SetThreadPriority(GetCurrentThread(), self.prev);
                }
            }
        }
    }
    let _priority_guard = unsafe {
        let prev = GetThreadPriority(GetCurrentThread());
        if prev != THREAD_PRIORITY_ERROR_RETURN {
            SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
        }
        PriorityGuard { prev }
    };
    let freq = qpc_freq();
    let freq_f = freq as f64;
    let t_setup0 = qpc_now();
    let tracing = crate::daemon::trace_enabled();
    let tr_entry = if tracing { t_setup0 } else { 0 };
    let (active_guard, start_cancelled) = unsafe {
        crate::daemon::begin_active_render(
            opts.seq,
            opts.hwnd as usize as u64,
            opts.target_pid,
            opts.target_create_time,
            opts.window_generation,
            opts.cancel_event,
        )
    };
    if start_cancelled || is_cancel_signaled(opts.cancel_event) {
        let mut metrics = RenderMetrics {
            cancelled: true,
            ..Default::default()
        };
        unsafe {
            finish_without_ghost(opts, &mut metrics, std::ptr::null_mut());
        }
        drop(active_guard);
        return Ok(metrics);
    }
    let canvas = compute_canvas(source.rect, opts.target_rect, opts.monitor_union)
        .ok_or_else(|| "compute_canvas failed".to_string())?;
    let cw = canvas.width();
    let ch = canvas.height();
    let tiles = opts.tile_count.clamp(4, 96);
    let sw = source.width as i32;
    let sh = source.height as i32;
    let stride = source.stride as usize;
    if sw <= 0 || sh <= 0 || source.pixels.len() < stride.saturating_mul(sh as usize) {
        return Err("invalid source snapshot".into());
    }
    if fault_ghost_create() {
        return Err("injected ghost_create_fail".into());
    }
    let mut metrics = RenderMetrics {
        canvas_left: canvas.left,
        canvas_top: canvas.top,
        canvas_w: cw,
        canvas_h: ch,
        ..Default::default()
    };

    let ghost_class = win::to_wide("STATIC");
    let ghost = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_TOPMOST | WS_EX_TRANSPARENT | WS_EX_NOACTIVATE,
            ghost_class.as_ptr(),
            std::ptr::null(),
            WS_POPUP,
            canvas.left,
            canvas.top,
            cw,
            ch,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null_mut(),
            std::ptr::null(),
        )
    };
    if ghost.is_null() {
        return Err(format!(
            "CreateWindowExW ghost failed: {}",
            std::io::Error::last_os_error()
        ));
    }
    let tr_ghost = if tracing { qpc_now() } else { 0 };
    if !crate::daemon::set_active_ghost(opts.seq, ghost) {
        let mut m = metrics;
        m.cancelled = true;
        unsafe {
            DestroyWindow(ghost);
            crate::daemon::clear_active_ghost(opts.seq, ghost);
            finish_without_ghost(opts, &mut m, std::ptr::null_mut());
        }
        drop(active_guard);
        return Ok(m);
    }

    let screen_dc = unsafe { GetDC(std::ptr::null_mut()) };
    let mem_dc = unsafe { CreateCompatibleDC(screen_dc) };
    let mut bmi: BITMAPINFO = unsafe { std::mem::zeroed() };
    bmi.bmiHeader.biSize =
        std::mem::size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
    bmi.bmiHeader.biWidth = cw;
    bmi.bmiHeader.biHeight = -ch;
    bmi.bmiHeader.biPlanes = 1;
    bmi.bmiHeader.biBitCount = 32;
    bmi.bmiHeader.biCompression = BI_RGB;
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = unsafe {
        CreateDIBSection(
            screen_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        )
    };
    if screen_dc.is_null() || mem_dc.is_null() || dib.is_null() || bits.is_null() {
        if !dib.is_null() {
            unsafe {
                DeleteObject(dib as _);
            }
        }
        if !mem_dc.is_null() {
            unsafe {
                DeleteDC(mem_dc);
            }
        }
        if !screen_dc.is_null() {
            unsafe {
                ReleaseDC(std::ptr::null_mut(), screen_dc);
            }
        }
        unsafe {
            DestroyWindow(ghost);
            crate::daemon::clear_active_ghost(opts.seq, ghost);
        }
        return Err("failed to create GDI canvas".into());
    }
    let old_obj = unsafe { SelectObject(mem_dc, dib as _) };
    let dst = unsafe {
        std::slice::from_raw_parts_mut(bits as *mut u8, (cw as usize) * (ch as usize) * 4)
    };

    // Minimize: the Hook posts the prepare event before PrintWindow, so Ghost creation and
    // GDI setup above overlapped capture. Wait (bounded) for the fully written snapshot before
    // reading pixels or presenting anything; a cancel/timeout releases everything and never shows
    // a Ghost.
    if !opts.is_restore {
        let cap_wait = unsafe { wait_for_capture_ready(opts, 40) };
        if cap_wait != CaptureWaitResult::Ready {
            let cancelled =
                cap_wait == CaptureWaitResult::Aborted || is_cancel_signaled(opts.cancel_event);
            unsafe {
                SelectObject(mem_dc, old_obj);
                DeleteObject(dib as _);
                DeleteDC(mem_dc);
                ReleaseDC(std::ptr::null_mut(), screen_dc);
            }
            if cancelled {
                metrics.cancelled = true;
                unsafe {
                    finish_without_ghost(opts, &mut metrics, ghost);
                }
                drop(active_guard);
                return Ok(metrics);
            }
            unsafe {
                DestroyWindow(ghost);
                crate::daemon::clear_active_ghost(opts.seq, ghost);
                if opts.restore_transitions {
                    win::set_transitions_disabled(opts.hwnd, false);
                }
                if let Some(ev) = opts.done_event {
                    SetEvent(ev);
                }
            }
            drop(active_guard);
            return Err(format!(
                "capture_ready wait failed seq={} res={:?}",
                opts.seq, cap_wait
            ));
        }
    }

    metrics.setup_ms = ms_since(t_setup0, freq);
    let tr_setup = if tracing { qpc_now() } else { 0 };

    let refresh_hz = win::composition_refresh_hz().clamp(30.0, 480.0);
    let period_ms = 1000.0 / refresh_hz;
    let refresh_k = target_refresh_multiple(refresh_hz);
    let interval_ms = period_ms * refresh_k as f64;
    let interval_ticks = (interval_ms * freq_f / 1000.0).round() as i64;
    let period_ticks = period_ms * freq_f / 1000.0;
    let period_ticks_i = period_ticks.round().max(1.0) as i64;
    let lead_ticks = (1.2 * freq_f / 1000.0).round() as i64;
    let phase_ticks = (0.15 * freq_f / 1000.0).round() as i64;
    let duration = opts.duration_ms.max(50.0);
    let frames_planned = ((duration / interval_ms).round() as u64).max(2);
    let eff_duration_ticks = frames_planned as f64 * interval_ticks as f64;
    let timer = HiResTimer::new();
    let cancel = opts.cancel_event;
    let geom_w = GeometryF::from_rect(source.rect);
    let geom_i = GeometryF::from_rect(opts.target_rect);
    let p_max = lamp_p_max(geom_w, geom_i, 4.0);

    let mut grid_buf: Vec<PointF> = Vec::with_capacity((tiles + 1) * (tiles + 1));
    let mut render_times: Vec<f64> = Vec::with_capacity(frames_planned as usize + 2);
    let mut intervals: Vec<f64> = Vec::with_capacity(frames_planned as usize + 2);
    let mut steady_raster: Vec<f64> = Vec::with_capacity(512);
    let mut steady_submit: Vec<f64> = Vec::with_capacity(512);
    let mut steady_total: Vec<f64> = Vec::with_capacity(512);
    let mut steady_intervals: Vec<f64> = Vec::with_capacity(512);
    let mut prev_bbox: Option<BBox> = None;
    let mut tr_frames = String::new();
    let mut tr_first_raster_end: i64 = 0;
    let mut tr_first_submit_end: i64 = 0;
    let mut tr_first_show: i64 = 0;
    let mut tr_first_dwmflush_end: i64 = 0;
    let mut tr_first_sig: i64 = 0;
    let mut first_presented = false;
    let mut cancelled = is_cancel_signaled(cancel);
    let mut v0: i64 = qpc_now();
    let start_loop = qpc_now();
    let mut next_target: i64 = v0;
    let mut last_actual_display: Option<i64> = None;
    let mut frame_idx: u32 = 0;
    let mut aborted_submit = false;
    // Restore has no Hook first-frame gate, so mark the daemon busy immediately. Minimize
    // marks busy only after signaling its own first-frame event, otherwise its own Hook gate
    // would observe "busy" and skip waiting.
    let mut busy_guard: Option<crate::daemon::BusyGuard> = if opts.is_restore {
        Some(crate::daemon::BusyGuard::enter())
    } else {
        None
    };
    let pool_threads = parallel_render_threads(cw, ch);
    let mut render_pool: Option<RenderPool> = None;

    'anim: loop {
        if cancelled {
            break;
        }
        frame_idx += 1;
        if frame_idx > 600 {
            break;
        }
        if frame_idx > 1 && is_cancel_signaled(cancel) {
            cancelled = true;
            break;
        }
        metrics.frames_requested += 1;
        let is_first = frame_idx == 1;
        let target_display = if is_first { v0 } else { next_target };
        let raw = if is_first {
            0.0f32
        } else {
            ((target_display - v0) as f64 / eff_duration_ticks).clamp(0.0, 1.0) as f32
        };
        let eased = smoothstep(raw);
        let p = if opts.is_restore {
            p_max * (1.0 - eased)
        } else {
            p_max * eased
        };
        let frame_start = qpc_now();
        warp_grid_into(&mut grid_buf, geom_w, geom_i, p, tiles, tiles, false);
        let mut min_x = f32::INFINITY;
        let mut max_x = f32::NEG_INFINITY;
        let mut min_y = f32::INFINITY;
        let mut max_y = f32::NEG_INFINITY;
        for pt in &grid_buf {
            min_x = min_x.min(pt.x);
            max_x = max_x.max(pt.x);
            min_y = min_y.min(pt.y);
            max_y = max_y.max(pt.y);
        }
        let degenerate = (max_x - min_x) < 2.0 || (max_y - min_y) < 2.0;
        let rf0 = qpc_now();
        let mut raster_end = rf0;
        let mut submit_start = rf0;
        let mut submit_end = rf0;
        let mut presented_this_frame = false;
        let mut first_this_frame = false;
        let mut actual_display = target_display;
        if !degenerate {
            let (any, cur_bbox) = if is_first && !opts.is_restore {
                render_identity_frame(
                    source.pixels,
                    sw,
                    sh,
                    stride,
                    dst,
                    cw,
                    ch,
                    source.rect.left,
                    source.rect.top,
                    canvas.left,
                    canvas.top,
                )
            } else if pool_threads > 1 {
                if render_pool.is_none() {
                    render_pool = Some(RenderPool::new(pool_threads));
                }
                let cur_bbox = grid_canvas_bbox(&grid_buf, canvas.left, canvas.top, cw, ch);
                let clear = if prev_bbox.is_none() {
                    Some((0, 0, cw - 1, ch - 1))
                } else {
                    union_bbox(prev_bbox, cur_bbox)
                };
                let any = if let Some(pool) = render_pool.as_ref() {
                    pool.render(
                        source.pixels,
                        sw,
                        sh,
                        stride,
                        dst,
                        cw,
                        ch,
                        &grid_buf,
                        tiles,
                        canvas.left,
                        canvas.top,
                        clear,
                    )
                } else {
                    render_frame(
                        source.pixels,
                        sw,
                        sh,
                        stride,
                        dst,
                        cw,
                        ch,
                        &grid_buf,
                        tiles,
                        canvas.left,
                        canvas.top,
                        prev_bbox,
                    )
                    .0
                };
                (any, cur_bbox)
            } else {
                render_frame(
                    source.pixels,
                    sw,
                    sh,
                    stride,
                    dst,
                    cw,
                    ch,
                    &grid_buf,
                    tiles,
                    canvas.left,
                    canvas.top,
                    prev_bbox,
                )
            };
            prev_bbox = cur_bbox;
            raster_end = qpc_now();
            if any && !is_cancel_signaled(cancel) {
                let pt_dst = POINT {
                    x: canvas.left,
                    y: canvas.top,
                };
                let size = SIZE { cx: cw, cy: ch };
                let pt_src = POINT { x: 0, y: 0 };
                let blend = BLENDFUNCTION {
                    BlendOp: AC_SRC_OVER as u8,
                    BlendFlags: 0,
                    SourceConstantAlpha: 255,
                    AlphaFormat: AC_SRC_ALPHA as u8,
                };
                if !is_first {
                    let open_at = target_display - period_ticks_i + phase_ticks;
                    if qpc_now() < open_at && wait_until_qpc(open_at, freq, &timer, cancel) {
                        cancelled = true;
                        break 'anim;
                    }
                }
                if is_cancel_signaled(cancel) {
                    cancelled = true;
                    break 'anim;
                }
                submit_start = qpc_now();
                let ok = unsafe {
                    UpdateLayeredWindow(
                        ghost,
                        screen_dc,
                        &pt_dst,
                        &size,
                        mem_dc,
                        &pt_src,
                        0 as COLORREF,
                        &blend,
                        ULW_ALPHA,
                    )
                };
                submit_end = qpc_now();
                if ok != 0 {
                    if !first_presented {
                        if is_cancel_signaled(cancel) {
                            cancelled = true;
                            break 'anim;
                        }
                        if !crate::daemon::show_active_ghost(opts.seq, ghost) {
                            cancelled = true;
                            break 'anim;
                        }
                        let show_t = qpc_now();
                        if tracing {
                            tr_first_show = show_t;
                        }
                        if is_cancel_signaled(cancel) {
                            cancelled = true;
                            break 'anim;
                        }
                        let df0 = qpc_now();
                        let flush_hr = unsafe { DwmFlush() };
                        let df1 = qpc_now();
                        if tracing {
                            tr_first_dwmflush_end = df1;
                        }
                        if flush_hr != 0 || is_cancel_signaled(cancel) {
                            if is_cancel_signaled(cancel) {
                                cancelled = true;
                            } else {
                                metrics.presentation_failed = true;
                                eprintln!(
                                    "[render] first frame DwmFlush failed hr=0x{:08X} seq={} hwnd=0x{:X}",
                                    flush_hr as u32,
                                    opts.seq,
                                    opts.hwnd as usize
                                );
                            }
                            break 'anim;
                        }
                        // Only after ShowWindow + DwmFlush==S_OK is the first frame confirmed
                        // presented; signal the Hook gate only now (never before confirmation).
                        if let Some(ev) = opts.first_frame_event {
                            unsafe {
                                SetEvent(ev);
                            }
                        }
                        // Signal busy only after the success event; otherwise the same Hook's gate
                        // waiting on [first_frame, busy] could observe its own animation as "busy".
                        if !opts.is_restore {
                            busy_guard = Some(crate::daemon::BusyGuard::enter());
                        }
                        first_presented = true;
                        first_this_frame = true;
                        metrics.first_frame_presented = true;
                        if tracing {
                            tr_first_sig = qpc_now();
                        }
                        v0 = df1;
                        next_target = v0 + interval_ticks;
                        if is_cancel_signaled(cancel) {
                            cancelled = true;
                        }
                        metrics.first_frame_ms = (df1 - t_setup0) as f64 * 1000.0 / freq_f;
                        metrics.first_frame_raster_ms = (raster_end - rf0) as f64 * 1000.0 / freq_f;
                        metrics.first_frame_submit_ms =
                            (submit_end - submit_start) as f64 * 1000.0 / freq_f;
                        metrics.first_frame_dwmflush_ms = (df1 - df0) as f64 * 1000.0 / freq_f;
                        metrics.first_frame_total_ms = (df1 - frame_start) as f64 * 1000.0 / freq_f;
                        if tracing {
                            tr_first_raster_end = raster_end;
                            tr_first_submit_end = submit_end;
                        }
                        actual_display = v0;
                    } else {
                        let late = submit_end + lead_ticks - target_display;
                        if late > 0 {
                            let mut missed = (late as f64 / period_ticks_i as f64).ceil() as i64;
                            if missed < 1 {
                                missed = 1;
                            }
                            actual_display = target_display + missed * period_ticks_i;
                        }
                        next_target = actual_display + interval_ticks;
                    }
                    metrics.frames_presented += 1;
                    presented_this_frame = true;
                } else {
                    eprintln!(
                        "[render] UpdateLayeredWindow failed seq={} hwnd=0x{:X}",
                        opts.seq, opts.hwnd as usize
                    );
                    if !first_presented {
                        aborted_submit = true;
                    }
                }
            }
        } else {
            metrics.degenerate_frames += 1;
        }
        let frame_end_logic = qpc_now();
        let raster_ms = (raster_end - rf0) as f64 * 1000.0 / freq_f;
        let submit_ms = if presented_this_frame {
            (submit_end - submit_start) as f64 * 1000.0 / freq_f
        } else {
            0.0
        };
        let work_ms = if presented_this_frame {
            ((raster_end - frame_start) + (submit_end - submit_start)) as f64 * 1000.0 / freq_f
        } else {
            0.0
        };
        let displayed_interval = if presented_this_frame {
            last_actual_display.map(|prev| (actual_display - prev) as f64 * 1000.0 / freq_f)
        } else {
            None
        };
        if presented_this_frame {
            render_times.push(work_ms);
            if let Some(iv) = displayed_interval {
                intervals.push(iv);
            }
            last_actual_display = Some(actual_display);
            if !first_this_frame && first_presented {
                steady_raster.push(raster_ms);
                steady_submit.push(submit_ms);
                steady_total.push(work_ms);
                if let Some(iv) = displayed_interval {
                    steady_intervals.push(iv);
                }
            }
        }
        let elapsed_ms = if is_first {
            0.0
        } else {
            (actual_display - v0) as f64 * 1000.0 / freq_f
        };
        if tracing {
            use std::fmt::Write as _;
            let _ = writeln!(
                tr_frames,
                "RFRAME seq={} pid={} dir={} idx={} presented={} degenerate={} frame_start={} raster_start={} raster_end={} submit_start={} submit_end={} display_target={} frame_end={} elapsed_ms={:.3} raw={:.4} p={:.4}",
                opts.seq,
                opts.source_pid,
                if opts.is_restore { "restore" } else { "minimize" },
                frame_idx,
                presented_this_frame,
                degenerate,
                frame_start,
                rf0,
                raster_end,
                submit_start,
                submit_end,
                actual_display,
                frame_end_logic,
                elapsed_ms,
                raw,
                p
            );
        }
        if raw >= 1.0 - 1.0e-6 || aborted_submit {
            if presented_this_frame && !is_first {
                unsafe {
                    let _ = DwmFlush();
                }
            }
            break;
        }
    }
    let loop_end_qpc = qpc_now();
    drop(render_pool);
    let tr_loop_end = if tracing { loop_end_qpc } else { 0 };
    metrics.cancelled = cancelled;
    metrics.total_ms = (loop_end_qpc - start_loop) as f64 * 1000.0 / freq_f;
    let drop_threshold = interval_ms * 1.25 + 0.01;
    metrics.dropped_frames = intervals.iter().filter(|v| **v > drop_threshold).count() as u32;
    metrics.render_ms_p50 = percentile(render_times.clone(), 0.50);
    metrics.render_ms_p95 = percentile(render_times.clone(), 0.95);
    metrics.render_ms_max = render_times.iter().cloned().fold(0.0_f64, f64::max);
    metrics.interval_ms_p50 = percentile(intervals.clone(), 0.50);
    metrics.interval_ms_p95 = percentile(intervals.clone(), 0.95);
    metrics.interval_ms_max = intervals.iter().cloned().fold(0.0_f64, f64::max);
    metrics.steady_frames = steady_total.len() as u32;
    let (p50, p95, max) = summarize_in_place(&mut steady_raster);
    metrics.steady_raster_ms_p50 = p50;
    metrics.steady_raster_ms_p95 = p95;
    metrics.steady_raster_ms_max = max;
    let (p50, p95, max) = summarize_in_place(&mut steady_submit);
    metrics.steady_submit_ms_p50 = p50;
    metrics.steady_submit_ms_p95 = p95;
    metrics.steady_submit_ms_max = max;
    let (p50, p95, max) = summarize_in_place(&mut steady_total);
    metrics.steady_frame_total_ms_p50 = p50;
    metrics.steady_frame_total_ms_p95 = p95;
    metrics.steady_frame_total_ms_max = max;
    let (p50, p95, max) = summarize_in_place(&mut steady_intervals);
    metrics.steady_interval_ms_p50 = p50;
    metrics.steady_interval_ms_p95 = p95;
    metrics.steady_interval_ms_max = max;

    // Teardown order: for restore, request the window-owning Hook to uncloak WHILE ghost still
    // covers it, wait boundedly for a verified ack or explicit failure, then destroy ghost,
    // then restore transitions. A timeout is never treated as success.
    if opts.is_restore && opts.we_cloaked {
        if opts.uncloak_event.is_some() {
            let ok = unsafe { signal_uncloak_and_wait(opts) };
            if !ok {
                metrics.uncloak_failed = true;
                eprintln!(
                    "[render] uncloak ack failed/timeout seq={} hwnd=0x{:X}",
                    opts.seq, opts.hwnd as usize
                );
            }
        } else {
            metrics.uncloak_failed = true;
            eprintln!(
                "[render] missing uncloak event hwnd=0x{:X}",
                opts.hwnd as usize
            );
        }
    }
    unsafe {
        // Clear the shared registry only after the window is truly destroyed so cancel
        // requests wait for done_event instead of acking while the ghost may still show.
        DestroyWindow(ghost);
        crate::daemon::clear_active_ghost(opts.seq, ghost);
    }
    let tr_ghost_destroyed = if tracing { qpc_now() } else { 0 };
    if opts.restore_transitions {
        win::set_transitions_disabled(opts.hwnd, false);
    }
    unsafe {
        SelectObject(mem_dc, old_obj);
        DeleteObject(dib as _);
        DeleteDC(mem_dc);
        ReleaseDC(std::ptr::null_mut(), screen_dc);
    }
    let tr_teardown_done = if tracing { qpc_now() } else { 0 };

    if let Some(ev) = opts.done_event {
        unsafe {
            SetEvent(ev);
        }
    }
    if tracing {
        use std::fmt::Write as _;
        let tr_done_sig = qpc_now();
        let dir = if opts.is_restore {
            "restore"
        } else {
            "minimize"
        };
        let mut block = String::with_capacity(320 + tr_frames.len());
        let _ = writeln!(
            block,
            "RTRACE seq={} pid={} dir={} freq={} refresh_hz={:.3} period_ms={:.3} k={} interval_ms={:.3} frames_planned={} cancelled={} t_entry={} t_ghost_created={} t_setup_done={} t_first_raster_end={} t_first_submit_end={} t_first_show={} t_first_dwmflush_end={} t_first_sig={} t_loop_end={} t_ghost_destroyed={} t_teardown_done={} t_done_sig={}",
            opts.seq,
            opts.source_pid,
            dir,
            freq,
            refresh_hz,
            period_ms,
            refresh_k,
            interval_ms,
            frames_planned,
            if cancelled { 1 } else { 0 },
            tr_entry,
            tr_ghost,
            tr_setup,
            tr_first_raster_end,
            tr_first_submit_end,
            tr_first_show,
            tr_first_dwmflush_end,
            tr_first_sig,
            tr_loop_end,
            tr_ghost_destroyed,
            tr_teardown_done,
            tr_done_sig
        );
        block.push_str(&tr_frames);
        crate::daemon::trace_append(&block);
    }
    drop(busy_guard);
    Ok(metrics)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Test case tuple: `(p0, p1, p2, uv0, uv1, uv2)` for the rasterizer oracle.
    type RasterCase = (
        (f32, f32),
        (f32, f32),
        (f32, f32),
        (f32, f32),
        (f32, f32),
        (f32, f32),
    );

    // Exact copy of the pre-optimization rasterizer used as the byte-for-byte oracle.
    #[inline]
    fn edge_ref(ax: f32, ay: f32, bx: f32, by: f32, px: f32, py: f32) -> f32 {
        (px - ax) * (by - ay) - (py - ay) * (bx - ax)
    }

    #[allow(clippy::too_many_arguments)]
    fn raster_tri_ref(
        src: &[u8],
        sw: i32,
        sh: i32,
        stride: usize,
        dst: &mut [u8],
        cw: i32,
        ch: i32,
        p0: (f32, f32),
        mut p1: (f32, f32),
        mut p2: (f32, f32),
        uv0: (f32, f32),
        mut uv1: (f32, f32),
        mut uv2: (f32, f32),
    ) -> bool {
        let mut area = edge_ref(p0.0, p0.1, p1.0, p1.1, p2.0, p2.1);
        if area.abs() < 1.0e-4 {
            return false;
        }
        if area < 0.0 {
            std::mem::swap(&mut p1, &mut p2);
            std::mem::swap(&mut uv1, &mut uv2);
            area = -area;
        }
        let min_x = p0.0.min(p1.0).min(p2.0).floor() as i32;
        let max_x = p0.0.max(p1.0).max(p2.0).ceil() as i32;
        let min_y = p0.1.min(p1.1).min(p2.1).floor() as i32;
        let max_y = p0.1.max(p1.1).max(p2.1).ceil() as i32;
        let x0 = min_x.max(0);
        let x1 = max_x.min(cw - 1);
        let y0 = min_y.max(0);
        let y1 = max_y.min(ch - 1);
        if x0 > x1 || y0 > y1 {
            return false;
        }
        let inv_area = 1.0 / area;
        let mut drew = false;
        for y in y0..=y1 {
            let py = y as f32 + 0.5;
            let row = (y as usize) * (cw as usize) * 4;
            for x in x0..=x1 {
                let px = x as f32 + 0.5;
                let w0 = edge_ref(p1.0, p1.1, p2.0, p2.1, px, py) * inv_area;
                let w1 = edge_ref(p2.0, p2.1, p0.0, p0.1, px, py) * inv_area;
                let w2 = edge_ref(p0.0, p0.1, p1.0, p1.1, px, py) * inv_area;
                if w0 >= -0.0001 && w1 >= -0.0001 && w2 >= -0.0001 {
                    let u = w0 * uv0.0 + w1 * uv1.0 + w2 * uv2.0;
                    let v = w0 * uv0.1 + w1 * uv1.1 + w2 * uv2.1;
                    let sx = (u.floor() as i32).clamp(0, sw - 1);
                    let sy = (v.floor() as i32).clamp(0, sh - 1);
                    let si = (sy as usize) * stride + (sx as usize) * 4;
                    let di = row + (x as usize) * 4;
                    dst[di..di + 4].copy_from_slice(&src[si..si + 4]);
                    drew = true;
                }
            }
        }
        drew
    }

    #[allow(clippy::too_many_arguments)]
    fn render_frame_ref(
        src: &[u8],
        sw: i32,
        sh: i32,
        stride: usize,
        dst: &mut [u8],
        cw: i32,
        ch: i32,
        grid: &[PointF],
        tiles: usize,
        canvas_left: i32,
        canvas_top: i32,
    ) -> bool {
        dst.fill(0);
        let mut any = false;
        let row = tiles + 1;
        for ty in 0..tiles {
            for tx in 0..tiles {
                let p1 = grid[ty * row + tx];
                let p2 = grid[ty * row + tx + 1];
                let p3 = grid[(ty + 1) * row + tx];
                let p4 = grid[(ty + 1) * row + tx + 1];
                let c1 = (p1.x - canvas_left as f32, p1.y - canvas_top as f32);
                let c2 = (p2.x - canvas_left as f32, p2.y - canvas_top as f32);
                let c3 = (p3.x - canvas_left as f32, p3.y - canvas_top as f32);
                let c4 = (p4.x - canvas_left as f32, p4.y - canvas_top as f32);
                let u0 = (tx as f32) * (sw as f32) / (tiles as f32);
                let u1 = ((tx + 1) as f32) * (sw as f32) / (tiles as f32);
                let v0 = (ty as f32) * (sh as f32) / (tiles as f32);
                let v1 = ((ty + 1) as f32) * (sh as f32) / (tiles as f32);
                if raster_tri_ref(
                    src,
                    sw,
                    sh,
                    stride,
                    dst,
                    cw,
                    ch,
                    c1,
                    c2,
                    c3,
                    (u0, v0),
                    (u1, v0),
                    (u0, v1),
                ) {
                    any = true;
                }
                if raster_tri_ref(
                    src,
                    sw,
                    sh,
                    stride,
                    dst,
                    cw,
                    ch,
                    c2,
                    c4,
                    c3,
                    (u1, v0),
                    (u1, v1),
                    (u0, v1),
                ) {
                    any = true;
                }
            }
        }
        any
    }

    fn make_test_image(sw: usize, sh: usize) -> Vec<u8> {
        let mut img = vec![0u8; sw * sh * 4];
        for y in 0..sh {
            for x in 0..sw {
                let i = (y * sw + x) * 4;
                // BGRA bytes; include fully transparent (A=0) and semi-transparent pixels with
                // non-zero RGB so raw byte preservation is exercised.
                img[i] = ((x * 7 + y * 3) & 0xFF) as u8;
                img[i + 1] = ((x * 5 + y * 11) & 0xFF) as u8;
                img[i + 2] = ((x * 13 + y * 17) & 0xFF) as u8;
                img[i + 3] = match (x + y) % 5 {
                    0 => 0,
                    1 => 128,
                    2 => 255,
                    3 => 0,
                    _ => (x * 3 + y) as u8,
                };
            }
        }
        img
    }

    fn animation_grids(
        source: RectI32,
        target: RectI32,
        tiles: usize,
        frames: usize,
        restore: bool,
    ) -> Vec<Vec<PointF>> {
        let w = GeometryF::from_rect(source);
        let i = GeometryF::from_rect(target);
        (0..frames)
            .map(|k| {
                let raw = k as f32 / (frames - 1) as f32;
                let eased = smoothstep(raw);
                let p = if restore { 1.0 - eased } else { eased };
                warp_grid(w, i, p, tiles, tiles, false)
            })
            .collect()
    }

    #[allow(clippy::too_many_arguments)]
    fn assert_sequences_identical(
        sw: i32,
        sh: i32,
        src: &[u8],
        stride: usize,
        cw: i32,
        ch: i32,
        grids: &[Vec<PointF>],
        tiles: usize,
        canvas_left: i32,
        canvas_top: i32,
        skip_flags: &[bool],
    ) -> usize {
        let bytes = (cw as usize) * (ch as usize) * 4;
        // Start with non-zero sentinel bytes to prove the first frame's full clear (and later
        // bounded clears) never leave stale data anywhere.
        let mut dst_ref = vec![0xCCu8; bytes];
        let mut dst_opt = vec![0xCCu8; bytes];
        let mut prev_bbox: Option<BBox> = None;
        let mut rendered = 0usize;
        for (idx, grid) in grids.iter().enumerate() {
            if skip_flags.get(idx).copied().unwrap_or(false) {
                // Mirrors render_genie: degenerate frames skip render_frame and leave dst and
                // prev_bbox untouched.
                continue;
            }
            let any_ref = render_frame_ref(
                src,
                sw,
                sh,
                stride,
                &mut dst_ref,
                cw,
                ch,
                grid,
                tiles,
                canvas_left,
                canvas_top,
            );
            let (any_opt, bbox) = render_frame(
                src,
                sw,
                sh,
                stride,
                &mut dst_opt,
                cw,
                ch,
                grid,
                tiles,
                canvas_left,
                canvas_top,
                prev_bbox,
            );
            prev_bbox = bbox;
            assert_eq!(any_ref, any_opt, "frame {idx}: any mismatch");
            if let Some((x0, y0, x1, y1)) = bbox {
                assert!(
                    x0 >= 0 && y0 >= 0 && x1 < cw && y1 < ch && x0 <= x1 && y0 <= y1,
                    "frame {idx}: bbox out of bounds {bbox:?}"
                );
            }
            assert_eq!(dst_ref, dst_opt, "frame {idx}: byte mismatch");
            rendered += 1;
        }
        rendered
    }

    #[test]
    fn raster_edge_precompute_matches_reference_all_cases() {
        let sw = 40usize;
        let sh = 30usize;
        let src = make_test_image(sw, sh);
        let stride = sw * 4;
        let cw = 64i32;
        let ch = 48i32;
        let bytes = (cw as usize) * (ch as usize) * 4;
        let cases: &[RasterCase] = &[
            // Normal interior triangle (positive winding).
            (
                (5.2, 4.7),
                (50.8, 8.1),
                (22.4, 41.9),
                (0.0, 0.0),
                (39.0, 0.0),
                (0.0, 29.0),
            ),
            // Negative winding (must swap p1/p2 and uv1/uv2 identically).
            (
                (5.2, 4.7),
                (22.4, 41.9),
                (50.8, 8.1),
                (0.0, 0.0),
                (0.0, 29.0),
                (39.0, 0.0),
            ),
            // Partially clipped on every side.
            (
                (-20.5, -13.25),
                (70.75, -4.5),
                (33.1, 60.3),
                (-5.0, -7.0),
                (100.0, 10.0),
                (15.0, 80.0),
            ),
            // Fully outside the canvas.
            (
                (-80.0, -60.0),
                (-10.0, -30.0),
                (-40.0, -5.0),
                (0.0, 0.0),
                (10.0, 0.0),
                (0.0, 10.0),
            ),
            // Completely off the right/bottom.
            (
                (100.0, 90.0),
                (160.0, 95.0),
                (120.0, 150.0),
                (0.0, 0.0),
                (10.0, 0.0),
                (0.0, 10.0),
            ),
            // Zero/near-zero area (< 1e-4) must return false without writes.
            (
                (10.0, 10.0),
                (20.0, 10.0),
                (30.0, 10.0),
                (0.0, 0.0),
                (5.0, 0.0),
                (0.0, 5.0),
            ),
            // Tiny but non-degenerate triangle with fractional vertices.
            (
                (10.25, 10.25),
                (10.75, 10.25),
                (10.25, 10.75),
                (0.0, 0.0),
                (1.0, 0.0),
                (0.0, 1.0),
            ),
            // UVs far outside the source: clamping must match exactly.
            (
                (2.0, 2.0),
                (60.0, 5.0),
                (30.0, 45.0),
                (-100.0, -100.0),
                (500.0, -20.0),
                (20.0, 900.0),
            ),
        ];
        for (ci, &(p0, p1, p2, uv0, uv1, uv2)) in cases.iter().enumerate() {
            let mut ref_buf = vec![0xA5u8; bytes];
            let mut opt_buf = vec![0xA5u8; bytes];
            let drew_ref = raster_tri_ref(
                &src,
                sw as i32,
                sh as i32,
                stride,
                &mut ref_buf,
                cw,
                ch,
                p0,
                p1,
                p2,
                uv0,
                uv1,
                uv2,
            );
            let drew_opt = raster_tri(
                &src,
                sw as i32,
                sh as i32,
                stride,
                &mut opt_buf,
                cw,
                ch,
                p0,
                p1,
                p2,
                uv0,
                uv1,
                uv2,
            );
            assert_eq!(drew_ref, drew_opt, "case {ci} drew mismatch");
            assert_eq!(ref_buf, opt_buf, "case {ci} byte mismatch");
        }

        // Same cases through deliberately misaligned slices: the aligned-u32 fast path must be
        // declined and the original byte-copy fallback must still be byte-identical.
        let mut src_mis = vec![0u8; src.len() + 4];
        src_mis[1..1 + src.len()].copy_from_slice(&src);
        let mut ref_mis = vec![0xA5u8; bytes + 4];
        let mut opt_mis = vec![0xA5u8; bytes + 4];
        let p0 = (5.2, 4.7);
        let p1 = (50.8, 8.1);
        let p2 = (22.4, 41.9);
        let uv0 = (0.0, 0.0);
        let uv1 = (39.0, 0.0);
        let uv2 = (0.0, 29.0);
        let drew_ref = raster_tri_ref(
            &src_mis[1..1 + src.len()],
            sw as i32,
            sh as i32,
            stride,
            &mut ref_mis[1..1 + bytes],
            cw,
            ch,
            p0,
            p1,
            p2,
            uv0,
            uv1,
            uv2,
        );
        let drew_opt = raster_tri(
            &src_mis[1..1 + src.len()],
            sw as i32,
            sh as i32,
            stride,
            &mut opt_mis[1..1 + bytes],
            cw,
            ch,
            p0,
            p1,
            p2,
            uv0,
            uv1,
            uv2,
        );
        assert_eq!(drew_ref, drew_opt);
        assert_eq!(ref_mis, opt_mis);
    }

    #[test]
    fn render_sequences_byte_identical_to_full_clear_reference() {
        let sw = 160usize;
        let sh = 120usize;
        let src = make_test_image(sw, sh);
        let stride = sw * 4;
        let source = RectI32::new(100, 100, 100 + sw as i32, 100 + sh as i32);
        let target = RectI32::new(40, 320, 140, 360);
        let tiles = 8usize;
        let frames = 16usize;
        let (cl, ct, cw, ch) = (20i32, 80i32, 260i32, 300i32);

        // Minimize (shrinking), restore (expanding), repeated cycle (arbitrary jump from end of
        // restore back to start of minimize), with a simulated degenerate skip in the middle.
        let minim = animation_grids(source, target, tiles, frames, false);
        let rest = animation_grids(source, target, tiles, frames, true);
        let mut all = Vec::new();
        all.extend(minim.iter().cloned());
        all.extend(rest.iter().cloned());
        all.extend(minim.iter().cloned());
        all.extend(rest.iter().cloned());
        let mut skips = vec![false; all.len()];
        skips[frames + frames / 2] = true;
        let rendered = assert_sequences_identical(
            sw as i32, sh as i32, &src, stride, cw, ch, &all, tiles, cl, ct, &skips,
        );
        assert_eq!(rendered, all.len() - 1);

        // Clipped canvas: grid extends past every canvas edge; bbox must clamp and remain exact.
        let minim_c = animation_grids(source, target, tiles, frames, false);
        let mut rest_c = animation_grids(source, target, tiles, frames, true);
        let mut clipped = minim_c;
        clipped.append(&mut rest_c);
        let small = assert_sequences_identical(
            sw as i32,
            sh as i32,
            &src,
            stride,
            100,
            70,
            &clipped,
            tiles,
            120,
            130,
            &[],
        );
        assert_eq!(small, clipped.len());
    }

    #[test]
    fn empty_and_degenerate_bbox_reset_handles_stale_pixels() {
        let sw = 96usize;
        let sh = 64usize;
        let src = make_test_image(sw, sh);
        let stride = sw * 4;
        let source = RectI32::new(100, 100, 100 + sw as i32, 100 + sh as i32);
        let target = RectI32::new(40, 320, 140, 360);
        let tiles = 6usize;
        let (cl, ct, cw, ch) = (20i32, 80i32, 240i32, 280i32);
        let normal = warp_grid(
            GeometryF::from_rect(source),
            GeometryF::from_rect(target),
            0.35,
            tiles,
            tiles,
            false,
        );
        // Grid entirely outside the canvas (empty bbox).
        let far_source = RectI32::new(2000, 2000, 2000 + sw as i32, 2000 + sh as i32);
        let far_target = RectI32::new(2500, 2500, 2600, 2540);
        let far = warp_grid(
            GeometryF::from_rect(far_source),
            GeometryF::from_rect(far_target),
            0.4,
            tiles,
            tiles,
            false,
        );
        // Valid grid bbox but all triangles have zero area (near-collapsed grid).
        let point = warp_grid(
            GeometryF::from_rect(source),
            GeometryF::from_rect(target),
            0.0,
            tiles,
            tiles,
            false,
        )[0];
        let collapsed = vec![point; (tiles + 1) * (tiles + 1)];
        // Another normal frame at a very different part of the warp to catch stale pixels.
        let normal2 = warp_grid(
            GeometryF::from_rect(source),
            GeometryF::from_rect(target),
            0.9,
            tiles,
            tiles,
            false,
        );
        let grids = vec![
            normal.clone(),
            collapsed.clone(),
            far.clone(),
            normal2.clone(),
            normal.clone(),
        ];
        let rendered = assert_sequences_identical(
            sw as i32,
            sh as i32,
            &src,
            stride,
            cw,
            ch,
            &grids,
            tiles,
            cl,
            ct,
            &[],
        );
        assert_eq!(rendered, grids.len());

        // Empty bbox as the very first frame must full-clear a non-zero sentinel buffer.
        let first_far = vec![far.clone()];
        assert_sequences_identical(
            sw as i32,
            sh as i32,
            &src,
            stride,
            cw,
            ch,
            &first_far,
            tiles,
            cl,
            ct,
            &[],
        );

        // Empty grid slice (tiles=0) behaves like the full-clear reference.
        let empty_grid: Vec<PointF> = Vec::new();
        assert_sequences_identical(
            sw as i32,
            sh as i32,
            &src,
            stride,
            32,
            24,
            &[empty_grid],
            0,
            0,
            0,
            &[],
        );
    }

    #[test]
    fn transparent_alpha_bytes_are_preserved_exactly() {
        let sw = 2usize;
        let sh = 2usize;
        // Pixel (0,0) is fully transparent (A=0) with non-zero RGB; others have varied alpha.
        let src: Vec<u8> = vec![
            0x11, 0x22, 0x33, 0x00, 0x44, 0x55, 0x66, 0xFF, 0x77, 0x88, 0x99, 0x80, 0xAA, 0xBB,
            0xCC, 0x7F,
        ];
        let stride = sw * 4;
        let cw = 16i32;
        let ch = 16i32;
        let mut dst = vec![0xEEu8; (cw as usize) * (ch as usize) * 4];
        // One tile whose grid covers the canvas: all four source texels are sampled.
        let grid = vec![
            PointF { x: 0.0, y: 0.0 },
            PointF {
                x: cw as f32,
                y: 0.0,
            },
            PointF {
                x: 0.0,
                y: ch as f32,
            },
            PointF {
                x: cw as f32,
                y: ch as f32,
            },
        ];
        let mut ref_dst = dst.clone();
        let any_ref = render_frame_ref(
            &src,
            sw as i32,
            sh as i32,
            stride,
            &mut ref_dst,
            cw,
            ch,
            &grid,
            1,
            0,
            0,
        );
        let (any_opt, bbox) = render_frame(
            &src, sw as i32, sh as i32, stride, &mut dst, cw, ch, &grid, 1, 0, 0, None,
        );
        assert!(any_ref && any_opt);
        assert_eq!(ref_dst, dst);
        assert_eq!(bbox, Some((0, 0, cw - 1, ch - 1))); // clamped to cw-1/ch-1 internally
                                                        // Explicit check that the transparent texel bytes survive unchanged.
        let mut transparent_count = 0usize;
        for px in dst.as_chunks::<4>().0 {
            if *px == [0x11, 0x22, 0x33, 0x00] {
                transparent_count += 1;
            }
        }
        assert!(
            transparent_count > 0,
            "transparent pixel should be copied verbatim"
        );
    }

    #[test]
    fn grid_bbox_and_union_edge_cases() {
        let grid = vec![
            PointF { x: 10.2, y: 20.9 },
            PointF { x: 49.1, y: 21.0 },
            PointF { x: 30.5, y: 59.7 },
        ];
        assert_eq!(
            grid_canvas_bbox(&grid, 0, 0, 100, 100),
            Some((10, 20, 50, 60))
        );
        assert_eq!(
            grid_canvas_bbox(&grid, 20, 30, 100, 100),
            Some((0, 0, 30, 30))
        );
        assert_eq!(grid_canvas_bbox(&grid, 200, 0, 100, 100), None);
        assert_eq!(grid_canvas_bbox(&grid, 0, 200, 100, 100), None);
        assert_eq!(grid_canvas_bbox(&[], 0, 0, 100, 100), None);
        assert_eq!(
            grid_canvas_bbox(
                &[PointF {
                    x: f32::NAN,
                    y: 1.0
                }],
                0,
                0,
                100,
                100
            ),
            None
        );
        assert_eq!(
            union_bbox(Some((1, 2, 3, 4)), Some((0, 3, 5, 2))),
            Some((0, 2, 5, 4))
        );
        assert_eq!(union_bbox(Some((1, 2, 3, 4)), None), Some((1, 2, 3, 4)));
        assert_eq!(union_bbox(None, None), None);

        let mut buf = vec![0xFFu8; 4 * 4 * 4];
        clear_bbox(&mut buf, 4, 4, (1, 1, 2, 2));
        for y in 0..4 {
            for x in 0..4 {
                let idx = (y * 4 + x) * 4;
                let inside = (1..=2).contains(&x) && (1..=2).contains(&y);
                let expected = if inside { 0 } else { 0xFF };
                assert!(
                    buf[idx..idx + 4].iter().all(|&b| b == expected),
                    "pixel ({x},{y})"
                );
            }
        }
    }

    #[test]
    fn from_snapshot_transfers_pixels_without_reallocation() {
        use crate::capture::Snapshot;
        let expected = make_test_image(64, 48);
        let snap = Snapshot {
            width: 64,
            height: 48,
            stride: 64 * 4,
            pixels: expected.clone(),
            rect: RectI32::new(10, 20, 74, 68),
            raw_rect: RectI32::new(12, 22, 72, 66),
            alpha_forced_opaque: false,
            scaled_dpi_unaware: false,
            capture_ms: 1.25,
            success: true,
        };
        let ptr = snap.pixels.as_ptr();
        let fs = FrameSource::from_snapshot(&snap);
        assert_eq!(
            fs.pixels.as_ptr(),
            ptr,
            "pixels must be borrowed in place, not cloned/reallocated"
        );
        assert_eq!(fs.width, 64);
        assert_eq!(fs.height, 48);
        assert_eq!(fs.stride, 64 * 4);
        assert_eq!(fs.rect, RectI32::new(10, 20, 74, 68));
        assert_eq!(fs.pixels, expected.as_slice());
    }

    // P2-C-CPU-2 controlled handoff comparison at the real restore snapshot size (966x673x4).
    // Run in release only:
    //   cargo test --release -p lumendockd bench_snapshot_handoff_clone_vs_move -- --ignored --nocapture
    #[test]
    #[ignore = "timing benchmark; run with --release --ignored --nocapture"]
    fn bench_snapshot_handoff_clone_vs_move() {
        use crate::capture::Snapshot;
        let width = 966u32;
        let height = 673u32;
        let stride = width * 4;
        let bytes = (width as usize) * (height as usize) * 4;
        let rect = RectI32::new(107, 100, 1073, 773);
        let make_snap = || Snapshot {
            width,
            height,
            stride,
            pixels: vec![0x5Au8; bytes],
            rect,
            raw_rect: rect,
            alpha_forced_opaque: false,
            scaled_dpi_unaware: false,
            capture_ms: 0.0,
            success: true,
        };
        let freq = qpc_freq();
        let reps = 40usize;
        // Warm-up both paths.
        for _ in 0..3 {
            let snap = make_snap();
            let old = FrameSource {
                width: snap.width,
                height: snap.height,
                stride: snap.stride,
                pixels: &snap.pixels,
                rect: snap.rect,
            };
            std::hint::black_box(&old);
            let moved = FrameSource::from_snapshot(&snap);
            std::hint::black_box(&moved);
        }
        let mut clone_times = Vec::with_capacity(reps);
        let mut move_times = Vec::with_capacity(reps);
        let mut mismatches = 0usize;
        for _ in 0..reps {
            // Old path: captured snapshot stays alive while pixels are cloned into FrameSource.
            let snap = make_snap();
            let t0 = qpc_now();
            let old = FrameSource {
                width: snap.width,
                height: snap.height,
                stride: snap.stride,
                pixels: &snap.pixels,
                rect: snap.rect,
            };
            let t1 = qpc_now();
            std::hint::black_box(&old);
            clone_times.push((t1 - t0) as f64 * 1000.0 / freq as f64);

            // New path: FrameSource borrows the captured snapshot in place (no copy).
            let snap2 = make_snap();
            let t2 = qpc_now();
            let moved = FrameSource::from_snapshot(&snap2);
            let t3 = qpc_now();
            std::hint::black_box(&moved);
            move_times.push((t3 - t2) as f64 * 1000.0 / freq as f64);

            if moved.pixels != snap2.pixels.as_slice() {
                mismatches += 1;
            }
            drop(snap);
            drop(snap2);
        }
        let stat = |v: &mut Vec<f64>| -> (f64, f64, f64, f64) {
            let avg = v.iter().sum::<f64>() / v.len() as f64;
            let (p50, p95, max) = summarize_in_place(v);
            (avg, p50, p95, max)
        };
        let (ca, c50, c95, cmax) = stat(&mut clone_times);
        let (ma, m50, m95, mmax) = stat(&mut move_times);
        println!(
            "HANDOFF_JSON {{\"snapshot_bytes\":{},\"reps\":{},\"mismatches\":{},\"clone\":{{\"avg\":{:.4},\"p50\":{:.4},\"p95\":{:.4},\"max\":{:.4}}},\"move\":{{\"avg\":{:.4},\"p50\":{:.4},\"p95\":{:.4},\"max\":{:.4}}}}}",
            bytes, reps, mismatches, ca, c50, c95, cmax, ma, m50, m95, mmax
        );
        assert_eq!(mismatches, 0);
    }

    // Controlled same-input timing comparison of the production `render_frame` against the exact
    // pre-optimization oracle. Run in release only:
    //   cargo test --release -p lumendockd bench_formal_render_frame_before_after -- --ignored --nocapture
    #[test]
    fn parallel_render_byte_identical_to_serial() {
        let sw = 640usize;
        let sh = 400usize;
        let src = make_test_image(sw, sh);
        let stride = sw * 4;
        let source = RectI32::new(100, 100, 100 + sw as i32, 100 + sh as i32);
        let target = RectI32::new(40, 700, 180, 750);
        let tiles = 16usize;
        let frames = 10usize;
        let (cl, ct, cw, ch) = (20i32, 80i32, 760i32, 680i32);
        let bytes = (cw as usize) * (ch as usize) * 4;
        let mut grids = animation_grids(source, target, tiles, frames, false);
        grids.extend(animation_grids(source, target, tiles, frames, true));
        let mut dst_serial = vec![0xCCu8; bytes];
        let mut dst_parallel = vec![0xCCu8; bytes];
        let mut prev_serial: Option<BBox> = None;
        let mut prev_parallel: Option<BBox> = None;
        let pool = RenderPool::new(4);
        for (idx, grid) in grids.iter().enumerate() {
            let (a1, b1) = render_frame(
                &src,
                sw as i32,
                sh as i32,
                stride,
                &mut dst_serial,
                cw,
                ch,
                grid,
                tiles,
                cl,
                ct,
                prev_serial,
            );
            let b2 = grid_canvas_bbox(grid, cl, ct, cw, ch);
            let clear = if prev_parallel.is_none() {
                Some((0, 0, cw - 1, ch - 1))
            } else {
                union_bbox(prev_parallel, b2)
            };
            let a2 = pool.render(
                &src,
                sw as i32,
                sh as i32,
                stride,
                &mut dst_parallel,
                cw,
                ch,
                grid,
                tiles,
                cl,
                ct,
                clear,
            );
            prev_serial = b1;
            prev_parallel = b2;
            assert_eq!(a1, a2, "frame {idx}: any mismatch");
            assert_eq!(b1, b2, "frame {idx}: bbox mismatch");
            assert_eq!(dst_serial, dst_parallel, "frame {idx}: byte mismatch");
        }
    }

    #[test]
    fn target_refresh_multiple_selects_refresh_divisors_near_60hz() {
        assert_eq!(target_refresh_multiple(60.0), 1); // 60 fps
        assert_eq!(target_refresh_multiple(75.0), 1); // 75 fps
        assert_eq!(target_refresh_multiple(120.0), 2); // 60 fps
        assert_eq!(target_refresh_multiple(144.0), 2); // 72 fps
        assert_eq!(target_refresh_multiple(165.0), 3); // 55 fps
        assert_eq!(target_refresh_multiple(240.0), 3); // 80 fps
        assert_eq!(target_refresh_multiple(360.0), 5); // 72 fps
        assert_eq!(target_refresh_multiple(30.0), 1); // 30 fps
    }

    #[test]
    #[ignore = "timing benchmark; run with --release --ignored --nocapture"]
    fn bench_formal_render_frame_before_after() {
        let sw = 480usize;
        let sh = 360usize;
        let src = make_test_image(sw, sh);
        let stride = sw * 4;
        let source = RectI32::new(100, 100, 100 + sw as i32, 100 + sh as i32);
        let target = RectI32::new(40, 700, 180, 750);
        let tiles = 16usize;
        let frames = 24usize;
        let (cl, ct, cw, ch) = (20i32, 80i32, 520i32, 700i32);
        let bytes = (cw as usize) * (ch as usize) * 4;
        let mut grids = animation_grids(source, target, tiles, frames, false);
        grids.extend(animation_grids(source, target, tiles, frames, true));

        let freq = qpc_freq();
        let reps = 5usize;
        let mut ref_times = Vec::with_capacity(grids.len() * reps);
        let mut opt_times = Vec::with_capacity(grids.len() * reps);
        let mut dst_ref = vec![0u8; bytes];
        let mut dst_opt = vec![0u8; bytes];
        let mut mismatches = 0usize;
        // Call through opaque function pointers with black-boxed scalar arguments so the
        // compiler cannot constant-propagate/inline either variant into the benchmark loop
        // (production calls receive runtime geometry).
        type RefFn =
            fn(&[u8], i32, i32, usize, &mut [u8], i32, i32, &[PointF], usize, i32, i32) -> bool;
        type OptFn = fn(
            &[u8],
            i32,
            i32,
            usize,
            &mut [u8],
            i32,
            i32,
            &[PointF],
            usize,
            i32,
            i32,
            Option<BBox>,
        ) -> (bool, Option<BBox>);
        let f_ref: RefFn = std::hint::black_box(render_frame_ref as RefFn);
        let f_opt: OptFn = std::hint::black_box(render_frame as OptFn);
        let (sw, sh, stride, cw, ch, tiles, cl, ct) = (
            std::hint::black_box(sw as i32),
            std::hint::black_box(sh as i32),
            std::hint::black_box(stride),
            std::hint::black_box(cw),
            std::hint::black_box(ch),
            std::hint::black_box(tiles),
            std::hint::black_box(cl),
            std::hint::black_box(ct),
        );

        // Warm-up + byte verification pass.
        {
            let mut prev_bbox = None;
            for g in &grids {
                let _ = f_ref(&src, sw, sh, stride, &mut dst_ref, cw, ch, g, tiles, cl, ct);
                let (_, b) = f_opt(
                    &src,
                    sw,
                    sh,
                    stride,
                    &mut dst_opt,
                    cw,
                    ch,
                    g,
                    tiles,
                    cl,
                    ct,
                    prev_bbox,
                );
                prev_bbox = b;
                for (a, b) in dst_ref.iter().zip(dst_opt.iter()) {
                    if a != b {
                        mismatches += 1;
                    }
                }
            }
        }
        for _ in 0..reps {
            let mut prev_bbox = None;
            for g in &grids {
                let t0 = qpc_now();
                let _ = f_ref(&src, sw, sh, stride, &mut dst_ref, cw, ch, g, tiles, cl, ct);
                let t1 = qpc_now();
                let (_, b) = f_opt(
                    &src,
                    sw,
                    sh,
                    stride,
                    &mut dst_opt,
                    cw,
                    ch,
                    g,
                    tiles,
                    cl,
                    ct,
                    prev_bbox,
                );
                prev_bbox = b;
                let t2 = qpc_now();
                ref_times.push((t1 - t0) as f64 * 1000.0 / freq as f64);
                opt_times.push((t2 - t1) as f64 * 1000.0 / freq as f64);
            }
        }
        let stat = |v: &mut Vec<f64>| -> (f64, f64, f64, f64) {
            let avg = v.iter().sum::<f64>() / v.len() as f64;
            let (p50, p95, max) = summarize_in_place(v);
            (avg, p50, p95, max)
        };
        let (ra, r50, r95, rmax) = stat(&mut ref_times);
        let (oa, o50, o95, omax) = stat(&mut opt_times);
        println!(
            "BENCH_JSON {{\"src\":\"bench_480x360\",\"canvas\":\"{}x{}\",\"tiles\":{},\"frames\":{},\"reps\":{},\"samples\":{},\"mismatch_bytes\":{},\"baseline\":{{\"avg\":{:.3},\"p50\":{:.3},\"p95\":{:.3},\"max\":{:.3}}},\"optimized\":{{\"avg\":{:.3},\"p50\":{:.3},\"p95\":{:.3},\"max\":{:.3}}}}}",
            cw, ch, tiles, grids.len(), reps, ref_times.len(), mismatches,
            ra, r50, r95, rmax, oa, o50, o95, omax
        );
        assert_eq!(mismatches, 0);
    }

    // Full 1080p-class canvas timing (source 1920x1032, canvas 1920x1065, 22 frames) comparing
    // serial rasterization with the persistent band-worker pool used by render_genie.
    #[test]
    #[ignore = "timing benchmark; run with --release --ignored --nocapture"]
    fn bench_1080p_render_frame() {
        let sw = 1920usize;
        let sh = 1032usize;
        let src = make_test_image(sw, sh);
        let stride = sw * 4;
        let source = RectI32::new(0, 0, sw as i32, sh as i32);
        let target = RectI32::new(525, 1032, 547, 1065);
        let tiles = 28usize;
        let frames = 22usize;
        let (cl, ct, cw, ch) = (0i32, 0i32, 1920i32, 1065i32);
        let bytes = (cw as usize) * (ch as usize) * 4;
        let freq = qpc_freq();
        let reps = 5usize;
        let grids = animation_grids(source, target, tiles, frames, false);
        let mut dst = vec![0u8; bytes];
        let mut serial_times = Vec::with_capacity(grids.len() * reps);
        let mut pool_times = Vec::with_capacity(grids.len() * reps);
        let pool_threads = parallel_render_threads(cw, ch);
        for _ in 0..reps {
            let mut prev_bbox = None;
            for g in &grids {
                let t0 = qpc_now();
                let (_, b) = render_frame(
                    &src, sw as i32, sh as i32, stride, &mut dst, cw, ch, g, tiles, cl, ct,
                    prev_bbox,
                );
                let t1 = qpc_now();
                prev_bbox = b;
                serial_times.push((t1 - t0) as f64 * 1000.0 / freq as f64);
            }
            let pool = RenderPool::new(pool_threads);
            let mut prev_bbox = None;
            for g in &grids {
                let b = grid_canvas_bbox(g, cl, ct, cw, ch);
                let clear = if prev_bbox.is_none() {
                    Some((0, 0, cw - 1, ch - 1))
                } else {
                    union_bbox(prev_bbox, b)
                };
                let t0 = qpc_now();
                let _ = pool.render(
                    &src, sw as i32, sh as i32, stride, &mut dst, cw, ch, g, tiles, cl, ct, clear,
                );
                let t1 = qpc_now();
                prev_bbox = b;
                pool_times.push((t1 - t0) as f64 * 1000.0 / freq as f64);
            }
        }
        let stat = |v: &mut Vec<f64>| {
            let avg = v.iter().sum::<f64>() / v.len() as f64;
            let (p50, p95, max) = summarize_in_place(v);
            (avg, p50, p95, max)
        };
        let (sa, s50, s95, smax) = stat(&mut serial_times);
        let (pa, p50, p95, pmax) = stat(&mut pool_times);
        println!(
            "BENCH_1080P tiles={tiles} frames={} reps={reps} pool_threads={pool_threads} serial_avg={sa:.3} serial_p50={s50:.3} serial_p95={s95:.3} serial_max={smax:.3} pool_avg={pa:.3} pool_p50={p50:.3} pool_p95={p95:.3} pool_max={pmax:.3}",
            grids.len()
        );
    }
}
