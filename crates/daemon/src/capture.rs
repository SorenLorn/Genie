//! Window capture helper for the daemon (restore fallback when no minimize snapshot is
//! cached). Delegates to the shared `lumen-capture` implementation, which uses
//! PrintWindow(PW_RENDERFULLCONTENT) and handles DPI-unaware windows by capturing at logical
//! size and scaling into the physical extended-frame rectangle.
#![allow(dead_code)]

use lumen_protocol::{RectI32, MAX_SNAPSHOT_PIXELS};
use std::fs::File;
use std::io::Write;
use windows_sys::Win32::Foundation::HWND;

#[derive(Clone, Debug)]
pub struct Snapshot {
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub pixels: Vec<u8>,
    pub rect: RectI32,
    pub raw_rect: RectI32,
    pub alpha_forced_opaque: bool,
    pub scaled_dpi_unaware: bool,
    pub capture_ms: f64,
    pub success: bool,
}

/// Captures a window using PrintWindow(PW_RENDERFULLCONTENT) into a snapshot aligned to
/// the DWM extended-frame rect.
pub fn capture_window(
    hwnd: HWND,
    ext_rect: RectI32,
    raw_rect: RectI32,
) -> Result<Snapshot, String> {
    let t0 = std::time::Instant::now();
    let w = ext_rect.width();
    let h = ext_rect.height();
    let raw_w = raw_rect.width();
    let raw_h = raw_rect.height();
    if w <= 0 || h <= 0 || raw_w <= 0 || raw_h <= 0 {
        return Err(format!("invalid rects ext={ext_rect:?} raw={raw_rect:?}"));
    }
    let pixels = (w as i64) * (h as i64);
    if pixels > MAX_SNAPSHOT_PIXELS as i64
        || (raw_w as i64) * (raw_h as i64) > MAX_SNAPSHOT_PIXELS as i64
    {
        return Err(format!("snapshot too large: {w}x{h} raw {raw_w}x{raw_h}"));
    }
    let mut out = vec![0u8; (w as usize) * (h as usize) * 4];
    let info = unsafe { lumen_capture::capture_window_into(hwnd, ext_rect, raw_rect, &mut out) }?;
    Ok(Snapshot {
        width: w as u32,
        height: h as u32,
        stride: (w as u32) * 4,
        pixels: out,
        rect: ext_rect,
        raw_rect,
        alpha_forced_opaque: info.forced_opaque,
        scaled_dpi_unaware: info.scaled_dpi_unaware,
        capture_ms: t0.elapsed().as_secs_f64() * 1000.0,
        success: true,
    })
}

/// Captures a window, deriving rects from Win32/DWM. The rects are physical pixels
/// (daemon process is per-monitor-v2 aware); `lumen-capture` handles DPI-unaware targets.
pub fn capture_window_auto(hwnd: HWND) -> Result<Snapshot, String> {
    let raw =
        crate::win::get_window_rect(hwnd).ok_or_else(|| "GetWindowRect failed".to_string())?;
    let ext = crate::win::get_extended_frame_rect(hwnd).unwrap_or(raw);
    capture_window(hwnd, ext, raw)
}

pub fn save_bmp(snap: &Snapshot, path: &str) -> std::io::Result<()> {
    let header_size = 14 + 40;
    let pixel_size = (snap.stride as usize) * (snap.height as usize);
    let file_size = header_size + pixel_size;
    let mut f = File::create(path)?;
    // BITMAPFILEHEADER (14 bytes)
    f.write_all(b"BM")?;
    f.write_all(&(file_size as u32).to_le_bytes())?;
    f.write_all(&[0u8; 4])?;
    f.write_all(&(header_size as u32).to_le_bytes())?;
    // BITMAPINFOHEADER (40 bytes); negative height = top-down
    f.write_all(&40u32.to_le_bytes())?;
    f.write_all(&(snap.width as i32).to_le_bytes())?;
    f.write_all(&(-(snap.height as i32)).to_le_bytes())?;
    f.write_all(&1u16.to_le_bytes())?;
    f.write_all(&32u16.to_le_bytes())?;
    f.write_all(&0u32.to_le_bytes())?; // BI_RGB
    f.write_all(&(pixel_size as u32).to_le_bytes())?;
    f.write_all(&[0u8; 16])?;
    f.write_all(&snap.pixels)?;
    Ok(())
}
