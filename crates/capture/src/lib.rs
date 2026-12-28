//! Shared window snapshot capture used by the Hook (direct write into a shared-memory
//! section) and by the daemon (restore fallback capture).
//!
//! Safety notes:
//! - Uses `PrintWindow(hwnd, dc, PW_RENDERFULLCONTENT)` so only the target window's own
//!   surface is captured (no taskbar/occluding-window bleed), matching Windhawk's macOS
//!   genie mod capture semantics.
//! - DPI-unaware windows: Windows virtualizes their input coordinates and DWM scales their
//!   logical surface to physical pixels. Calling `PrintWindow` from a per-monitor-v2 thread
//!   into a physical-size DIB captures only the unscaled logical content in the top-left
//!   corner. For DPI-unaware windows this module captures the logical-size surface under an
//!   UNWARE thread context and bilinearly maps it into the physical extended-frame rectangle,
//!   matching what DWM presents on screen.
//! - `LUMEN_TEST_FAULT` containing `snapshot_fail` forces capture failure (test-only fault
//!   injection; read once, zero cost when unset).
#![allow(non_snake_case)]

use lumen_protocol::{RectI32, MAX_SNAPSHOT_PIXELS};
use std::ffi::c_void;
use std::sync::OnceLock;
use windows_sys::Win32::Foundation::{HWND, RECT};
use windows_sys::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetDC, ReleaseDC,
    SelectObject, BITMAPINFO, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC, HGDIOBJ,
};
use windows_sys::Win32::Storage::Xps::PrintWindow;
use windows_sys::Win32::UI::HiDpi::{
    GetAwarenessFromDpiAwarenessContext, GetWindowDpiAwarenessContext,
    SetThreadDpiAwarenessContext, DPI_AWARENESS_CONTEXT_UNAWARE,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{GetWindowRect, PW_RENDERFULLCONTENT};

#[derive(Clone, Copy, Debug, Default)]
pub struct CaptureInfo {
    /// Alpha was mostly zero and was forced to opaque (same fallback as the reference mod).
    pub forced_opaque: bool,
    /// Captured at the window's logical (pre-DPI-virtualization) size and scaled up.
    pub scaled_dpi_unaware: bool,
    pub logical_width: u32,
    pub logical_height: u32,
    /// Time spent inside the PrintWindow call (ms).
    pub printwindow_ms: f64,
    /// Time spent in alpha fixup / scaling / crop copy after PrintWindow (ms).
    pub postprocess_ms: f64,
    /// Total capture time including DIB setup (ms).
    pub total_ms: f64,
}

fn injected_snapshot_fail() -> bool {
    static FLAG: OnceLock<bool> = OnceLock::new();
    *FLAG.get_or_init(|| {
        std::env::var("LUMEN_TEST_FAULT")
            .map(|v| v.split(',').any(|s| s.trim() == "snapshot_fail"))
            .unwrap_or(false)
    })
}

struct Dib {
    mem_dc: HDC,
    hbmp: HBITMAP,
    old: HGDIOBJ,
    bits: *mut c_void,
    _screen_dc: HDC,
}

impl Dib {
    unsafe fn new(w: i32, h: i32) -> Result<Self, String> {
        if w <= 0 || h <= 0 {
            return Err(format!("invalid DIB size {w}x{h}"));
        }
        let screen_dc = GetDC(std::ptr::null_mut());
        if screen_dc.is_null() {
            return Err("GetDC(NULL) failed".into());
        }
        let mem_dc = CreateCompatibleDC(screen_dc);
        if mem_dc.is_null() {
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return Err("CreateCompatibleDC failed".into());
        }
        let mut bmi: BITMAPINFO = std::mem::zeroed();
        bmi.bmiHeader.biSize =
            std::mem::size_of::<windows_sys::Win32::Graphics::Gdi::BITMAPINFOHEADER>() as u32;
        bmi.bmiHeader.biWidth = w;
        bmi.bmiHeader.biHeight = -h;
        bmi.bmiHeader.biPlanes = 1;
        bmi.bmiHeader.biBitCount = 32;
        bmi.bmiHeader.biCompression = BI_RGB;
        let mut bits: *mut c_void = std::ptr::null_mut();
        let hbmp = CreateDIBSection(
            screen_dc,
            &bmi,
            DIB_RGB_COLORS,
            &mut bits,
            std::ptr::null_mut(),
            0,
        );
        if hbmp.is_null() || bits.is_null() {
            if !hbmp.is_null() {
                DeleteObject(hbmp as _);
            }
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return Err(format!(
                "CreateDIBSection({w}x{h}) failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let old = SelectObject(mem_dc, hbmp as _);
        if old.is_null() {
            DeleteObject(hbmp as _);
            DeleteDC(mem_dc);
            ReleaseDC(std::ptr::null_mut(), screen_dc);
            return Err("SelectObject failed".into());
        }
        Ok(Self {
            mem_dc,
            hbmp,
            old,
            bits,
            _screen_dc: screen_dc,
        })
    }

    unsafe fn slice_mut(&mut self, w: usize, h: usize) -> &mut [u8] {
        std::slice::from_raw_parts_mut(self.bits as *mut u8, w * h * 4)
    }
}

impl Drop for Dib {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old);
            DeleteObject(self.hbmp as _);
            DeleteDC(self.mem_dc);
            ReleaseDC(std::ptr::null_mut(), self._screen_dc);
        }
    }
}

/// Returns true when the window's process/DPI awareness is UNAWARE.
unsafe fn is_window_dpi_unaware(hwnd: HWND) -> bool {
    let ctx = GetWindowDpiAwarenessContext(hwnd);
    if ctx.is_null() {
        return false;
    }
    // DPI_AWARENESS_UNAWARE == 0
    GetAwarenessFromDpiAwarenessContext(ctx) == 0
}

/// Reads the window rect in the calling thread's logical (DPI_UNAWARE) coordinate space.
unsafe fn get_raw_rect_unaware(hwnd: HWND) -> Option<RectI32> {
    let prev = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
    let mut rc: RECT = std::mem::zeroed();
    let ok = GetWindowRect(hwnd, &mut rc) != 0;
    if !prev.is_null() {
        SetThreadDpiAwarenessContext(prev);
    }
    if ok && rc.right > rc.left && rc.bottom > rc.top {
        Some(RectI32::new(rc.left, rc.top, rc.right, rc.bottom))
    } else {
        None
    }
}

/// Applies the premultiplied-alpha fixup in place over the in-bounds pixel rectangle.
/// Returns `(forced_opaque, in_bounds_pixels)`. Fails when every in-bounds pixel is
/// completely zero (an empty/blank PrintWindow result).
unsafe fn fix_alpha(
    buf: &mut [u8],
    buf_w: usize,
    buf_h: usize,
    x0: usize,
    y0: usize,
    x1: usize,
    y1: usize,
) -> Result<(bool, usize), String> {
    if x0 >= x1 || y0 >= y1 || x1 > buf_w || y1 > buf_h {
        return Err("empty capture (no in-bounds pixels)".into());
    }
    let total = (x1 - x0) * (y1 - y0);
    let mut zero_alpha = 0usize;
    let mut any_content = false;
    let row_bytes = buf_w * 4;
    for y in y0..y1 {
        let row = &buf[y * row_bytes..];
        for x in x0..x1 {
            let off = x * 4;
            let a = row[off + 3];
            if a == 0 {
                zero_alpha += 1;
            } else {
                any_content = true;
            }
            if !any_content && (row[off] | row[off + 1] | row[off + 2]) != 0 {
                any_content = true;
            }
        }
    }
    if !any_content {
        return Err("empty capture (all pixels zero)".into());
    }
    let mut forced = false;
    if zero_alpha > 0 {
        if zero_alpha * 2 > total {
            forced = true;
            for y in y0..y1 {
                let row = &mut buf[y * row_bytes..];
                for x in x0..x1 {
                    let off = x * 4;
                    let p =
                        u32::from_le_bytes([row[off], row[off + 1], row[off + 2], row[off + 3]]);
                    if (p >> 24) == 0 {
                        let opaque = 0xFF00_0000u32 | (p & 0x00FF_FFFF);
                        row[off..off + 4].copy_from_slice(&opaque.to_le_bytes());
                    }
                }
            }
        } else {
            for y in y0..y1 {
                let row = &mut buf[y * row_bytes..];
                for x in x0..x1 {
                    let off = x * 4;
                    if row[off + 3] == 0 {
                        row[off] = 0;
                        row[off + 1] = 0;
                        row[off + 2] = 0;
                    }
                }
            }
        }
    }
    Ok((forced, total))
}

/// Direct copy of the overlapping part of `raw` into `dst` (physical/native path).
#[allow(clippy::too_many_arguments)]
fn copy_crop_into(
    raw: &[u8],
    raw_w: i32,
    raw_h: i32,
    dst: &mut [u8],
    w: i32,
    h: i32,
    ext: RectI32,
    raw_rect: RectI32,
) {
    let ox = ext.left - raw_rect.left;
    let oy = ext.top - raw_rect.top;
    let inside_x = ox >= 0 && ox + w <= raw_w;
    let inside_y = oy >= 0 && oy + h <= raw_h;
    if inside_x && inside_y {
        // Every destination pixel is overwritten: skip the full-canvas clear.
        let row_bytes = w as usize * 4;
        let raw_stride = raw_w as usize * 4;
        for y in 0..h as usize {
            let sy = y + oy as usize;
            let src_off = sy * raw_stride + (ox as usize) * 4;
            let dst_off = y * row_bytes;
            let row = &raw[src_off..src_off + row_bytes];
            dst[dst_off..dst_off + row_bytes].copy_from_slice(row);
        }
    } else {
        dst.fill(0);
        let ry0 = (-oy).max(0);
        let ry1 = h.min(raw_h - oy);
        let rx0 = (-ox).max(0);
        let rx1 = w.min(raw_w - ox);
        if rx0 < rx1 {
            let len = (rx1 - rx0) as usize * 4;
            let raw_stride = raw_w as usize * 4;
            let dst_stride = w as usize * 4;
            for y in ry0..ry1 {
                let sy = (y + oy) as usize;
                let sx = (rx0 + ox) as usize;
                let src_off = sy * raw_stride + sx * 4;
                let dst_off = y as usize * dst_stride + rx0 as usize * 4;
                dst[dst_off..dst_off + len].copy_from_slice(&raw[src_off..src_off + len]);
            }
        }
    }
}

struct Tap {
    i0: usize,
    i1: usize,
    w1: u32,
}

fn axis_taps(dst_len: usize, src_len: usize, phys_dim: f64, phys_off: f64) -> Vec<Tap> {
    let ratio = src_len as f64 / phys_dim.max(1.0);
    let mut out = Vec::with_capacity(dst_len);
    for i in 0..dst_len {
        let q = (phys_off + i as f64 + 0.5) * ratio - 0.5;
        let max_i = src_len.saturating_sub(1);
        let clamped = q.clamp(0.0, max_i as f64);
        let i0 = clamped.floor() as usize;
        let i1 = (i0 + 1).min(max_i);
        let frac = clamped - i0 as f64;
        let w0 = ((1.0 - frac) * 256.0).round() as u32;
        let w0 = w0.min(256);
        out.push(Tap {
            i0,
            i1,
            w1: 256 - w0,
        });
    }
    out
}

/// Blends two premultiplied BGRA pixels with fixed-point weights `wb` / `256 - wb`.
#[inline]
fn blend_px_u32(a: u32, b: u32, wb: u32) -> u32 {
    #[cfg(target_arch = "x86_64")]
    {
        // SAFETY: SSE2 is part of the x86_64 baseline; all inputs are plain integers.
        unsafe {
            use std::arch::x86_64::*;
            let wa = 256u32.saturating_sub(wb);
            let zero = _mm_setzero_si128();
            let a16 = _mm_unpacklo_epi8(_mm_cvtsi32_si128(a as i32), zero);
            let b16 = _mm_unpacklo_epi8(_mm_cvtsi32_si128(b as i32), zero);
            let prod = _mm_add_epi16(
                _mm_mullo_epi16(a16, _mm_set1_epi16(wa as i16)),
                _mm_mullo_epi16(b16, _mm_set1_epi16(wb as i16)),
            );
            // Max per-channel sum 255*256 + 128 = 65408 fits in u16.
            let shifted = _mm_srli_epi16(_mm_add_epi16(prod, _mm_set1_epi16(128)), 8);
            let packed = _mm_packus_epi16(shifted, shifted);
            _mm_cvtsi128_si32(packed) as u32
        }
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        let wa = 256u32.saturating_sub(wb);
        let b0 = ((a & 0xFF) * wa + (b & 0xFF) * wb + 128) >> 8;
        let b1 = (((a >> 8) & 0xFF) * wa + ((b >> 8) & 0xFF) * wb + 128) >> 8;
        let b2 = (((a >> 16) & 0xFF) * wa + ((b >> 16) & 0xFF) * wb + 128) >> 8;
        let b3 = (((a >> 24) & 0xFF) * wa + ((b >> 24) & 0xFF) * wb + 128) >> 8;
        (b0 & 0xFF) | ((b1 & 0xFF) << 8) | ((b2 & 0xFF) << 16) | ((b3 & 0xFF) << 24)
    }
}

/// Bilinearly maps the logical-size capture into the physical ext rectangle using a separable
/// two-pass fixed-point blend (horizontal into a temporary row buffer, then vertical).
/// Both buffers are premultiplied BGRA; output alpha follows the interpolated source alpha.
#[allow(clippy::too_many_arguments)]
fn scale_logical_into(
    src: &[u8],
    lw: usize,
    lh: usize,
    dst: &mut [u8],
    w: usize,
    h: usize,
    ext: RectI32,
    raw_phys: RectI32,
) {
    let off_x = (ext.left - raw_phys.left) as f64;
    let off_y = (ext.top - raw_phys.top) as f64;
    let xt = axis_taps(w, lw, raw_phys.width() as f64, off_x);
    let yt = axis_taps(h, lh, raw_phys.height() as f64, off_y);
    let src_stride = lw * 4;
    let dst_stride = w * 4;
    let mut horiz = vec![0u32; lh * w];
    for sy in 0..lh {
        let row = &src[sy * src_stride..(sy + 1) * src_stride];
        let hrow = &mut horiz[sy * w..(sy + 1) * w];
        for (x, tx) in xt.iter().enumerate() {
            let p0 = u32::from_le_bytes(row[tx.i0 * 4..tx.i0 * 4 + 4].try_into().unwrap());
            let p1 = u32::from_le_bytes(row[tx.i1 * 4..tx.i1 * 4 + 4].try_into().unwrap());
            hrow[x] = blend_px_u32(p0, p1, tx.w1);
        }
    }
    for (y, ty) in yt.iter().enumerate() {
        let r0 = &horiz[ty.i0 * w..(ty.i0 + 1) * w];
        let r1 = &horiz[ty.i1 * w..(ty.i1 + 1) * w];
        let drow = &mut dst[y * dst_stride..(y + 1) * dst_stride];
        for x in 0..w {
            let v = blend_px_u32(r0[x], r1[x], ty.w1);
            let off = x * 4;
            drow[off..off + 4].copy_from_slice(&v.to_le_bytes());
        }
    }
}

/// Captures `hwnd` into `dst` as a top-down premultiplied BGRA snapshot covering `ext_rect`
/// (physical pixels). `dst` must be at least `ext.width * ext.height * 4` bytes.
///
/// Returns `Err` on invalid geometry, PrintWindow failure, or an empty/blank capture so
/// callers can safely fall back to native window behavior.
///
/// # Safety
///
/// `hwnd` must be a valid window handle (checked with `IsWindow` by the caller).
pub unsafe fn capture_window_into(
    hwnd: HWND,
    ext_rect: RectI32,
    raw_rect: RectI32,
    dst: &mut [u8],
) -> Result<CaptureInfo, String> {
    if hwnd.is_null() {
        return Err("null hwnd".into());
    }
    if injected_snapshot_fail() {
        return Err("injected snapshot_fail".into());
    }
    let w = ext_rect.width();
    let h = ext_rect.height();
    let raw_w = raw_rect.width();
    let raw_h = raw_rect.height();
    if w <= 0 || h <= 0 || raw_w <= 0 || raw_h <= 0 || !ext_rect.is_valid() {
        return Err(format!(
            "invalid capture rects ext={ext_rect:?} raw={raw_rect:?}"
        ));
    }
    if (w as i64) * (h as i64) > MAX_SNAPSHOT_PIXELS as i64
        || (raw_w as i64) * (raw_h as i64) > MAX_SNAPSHOT_PIXELS as i64
    {
        return Err(format!(
            "snapshot too large ext={w}x{h} raw={raw_w}x{raw_h}"
        ));
    }
    let need = (w as usize)
        .checked_mul(h as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "size overflow".to_string())?;
    if dst.len() < need {
        return Err(format!("dst buffer too small: {} < {need}", dst.len()));
    }
    let dst = &mut dst[..need];

    unsafe {
        let t_cap0 = std::time::Instant::now();
        // DPI-unaware targets: capture at logical size under an UNAWARE thread context,
        // then scale into the physical ext rect.
        if is_window_dpi_unaware(hwnd) {
            if let Some(lraw) = get_raw_rect_unaware(hwnd) {
                if lraw.width() != raw_w || lraw.height() != raw_h {
                    let lw = lraw.width() as usize;
                    let lh = lraw.height() as usize;
                    let prev = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_UNAWARE);
                    let dib = Dib::new(lw as i32, lh as i32);
                    let pw0 = std::time::Instant::now();
                    let pw_ok = match &dib {
                        Ok(d) => PrintWindow(hwnd, d.mem_dc, PW_RENDERFULLCONTENT as _),
                        Err(_) => 0,
                    };
                    GdiFlush();
                    let pw_ms = pw0.elapsed().as_secs_f64() * 1000.0;
                    if !prev.is_null() {
                        SetThreadDpiAwarenessContext(prev);
                    }
                    let mut dib = dib?;
                    if pw_ok == 0 {
                        return Err("PrintWindow failed (dpi-unaware path)".into());
                    }
                    let post0 = std::time::Instant::now();
                    let logical_buf = dib.slice_mut(lw, lh);
                    // Validate/alpha-fix the logical surface before scaling.
                    let (forced, _) = fix_alpha(logical_buf, lw, lh, 0, 0, lw, lh)?;
                    scale_logical_into(
                        logical_buf,
                        lw,
                        lh,
                        dst,
                        w as usize,
                        h as usize,
                        ext_rect,
                        raw_rect,
                    );
                    let post_ms = post0.elapsed().as_secs_f64() * 1000.0;
                    return Ok(CaptureInfo {
                        forced_opaque: forced,
                        scaled_dpi_unaware: true,
                        logical_width: lw as u32,
                        logical_height: lh as u32,
                        printwindow_ms: pw_ms,
                        postprocess_ms: post_ms,
                        total_ms: t_cap0.elapsed().as_secs_f64() * 1000.0,
                    });
                }
            }
        }

        // Physical/native path.
        let mut dib = Dib::new(raw_w, raw_h)?;
        let pw0 = std::time::Instant::now();
        let pw_ok = PrintWindow(hwnd, dib.mem_dc, PW_RENDERFULLCONTENT as _);
        GdiFlush();
        let pw_ms = pw0.elapsed().as_secs_f64() * 1000.0;
        if pw_ok == 0 {
            return Err(format!(
                "PrintWindow failed: {}",
                std::io::Error::last_os_error()
            ));
        }
        let post0 = std::time::Instant::now();
        let raw = dib.slice_mut(raw_w as usize, raw_h as usize);
        copy_crop_into(raw, raw_w, raw_h, dst, w, h, ext_rect, raw_rect);
        let ox = ext_rect.left - raw_rect.left;
        let oy = ext_rect.top - raw_rect.top;
        let x0 = (-ox).max(0) as usize;
        let y0 = (-oy).max(0) as usize;
        let x1 = (w.min(raw_w - ox)).max(0) as usize;
        let y1 = (h.min(raw_h - oy)).max(0) as usize;
        let (forced, _) = fix_alpha(dst, w as usize, h as usize, x0, y0, x1, y1)?;
        let post_ms = post0.elapsed().as_secs_f64() * 1000.0;
        Ok(CaptureInfo {
            forced_opaque: forced,
            scaled_dpi_unaware: false,
            logical_width: w as u32,
            logical_height: h as u32,
            printwindow_ms: pw_ms,
            postprocess_ms: post_ms,
            total_ms: t_cap0.elapsed().as_secs_f64() * 1000.0,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn axis_taps_map_centers_linearly() {
        let taps = axis_taps(10, 8, 10.0, 0.0);
        assert_eq!(taps.len(), 10);
        for t in &taps {
            assert!(t.i0 <= t.i1 && t.i1 < 8);
            assert!(t.w1 <= 256);
        }
        for (i, t) in axis_taps(8, 8, 8.0, 0.0).iter().enumerate() {
            assert_eq!(t.i0, i);
            assert_eq!(t.w1, 0);
        }
    }

    #[test]
    fn blend_px_preserves_opaque_alpha_and_endpoints() {
        let a = 0xFF10_2030u32;
        let b = 0xFF80_90A0u32;
        assert_eq!(blend_px_u32(a, b, 0), a);
        assert_eq!(blend_px_u32(a, b, 256), b);
        let mid = blend_px_u32(a, b, 128);
        assert_eq!((mid >> 24) & 0xFF, 255);
        assert!((mid & 0xFF) > 0x30 && (mid & 0xFF) < 0xA0);
    }

    #[test]
    fn scale_identity_keeps_pixels() {
        let mut src = vec![0u8; 2 * 2 * 4];
        for i in 0..4u8 {
            src[i as usize * 4] = i * 10 + 1;
            src[i as usize * 4 + 1] = i * 10 + 2;
            src[i as usize * 4 + 2] = i * 10 + 3;
            src[i as usize * 4 + 3] = 255;
        }
        let mut dst = vec![0u8; 2 * 2 * 4];
        let rect = RectI32::new(0, 0, 2, 2);
        scale_logical_into(&src, 2, 2, &mut dst, 2, 2, rect, rect);
        assert_eq!(src, dst);
    }

    #[test]
    fn fix_alpha_forces_opaque_only_when_mostly_zero() {
        let mut buf = vec![0u8; 4 * 4 * 4];
        // 2 pixels with alpha 255, 14 zero -> forced opaque; RGB must be preserved.
        buf[0..4].copy_from_slice(&[10, 20, 30, 255]);
        buf[4..8].copy_from_slice(&[40, 50, 60, 255]);
        let (forced, n) = unsafe { fix_alpha(&mut buf, 4, 4, 0, 0, 4, 4).unwrap() };
        assert!(forced);
        assert_eq!(n, 16);
        assert_eq!(buf[12..16], [0, 0, 0, 255]);
    }

    #[test]
    fn fix_alpha_zeroes_rgb_for_sparse_zero_alpha() {
        let mut buf = vec![0u8; 4 * 4 * 4];
        for i in 0..16 {
            buf[i * 4..i * 4 + 4].copy_from_slice(&[1, 2, 3, 255]);
        }
        // one zero-alpha pixel with garbage RGB
        buf[0..4].copy_from_slice(&[9, 9, 9, 0]);
        let (forced, _) = unsafe { fix_alpha(&mut buf, 4, 4, 0, 0, 4, 4).unwrap() };
        assert!(!forced);
        assert_eq!(buf[0..4], [0, 0, 0, 0]);
        assert_eq!(buf[4..8], [1, 2, 3, 255]);
    }

    #[test]
    fn fix_alpha_rejects_blank_capture() {
        let mut buf = vec![0u8; 16];
        assert!(unsafe { fix_alpha(&mut buf, 2, 2, 0, 0, 2, 2) }.is_err());
    }
}
