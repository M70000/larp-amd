//! Screenshots at the player's request (F12, or the pad's chord: see
//! `larp_hle`'s input): the next presented frame, at full size and without
//! the layer's own panels (they are drawn after the picture is read), saved
//! as a PNG in the screenshots folder: `LARP_SCREENSHOTS`, else
//! `screenshots` beside the folder of `larp.exe`. A short note at the top
//! of the screen says where it went.

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

/// A screenshot is asked for and not yet taken.
static ASKED: AtomicBool = AtomicBool::new(false);
/// The note's number, so that an older note's timer does not hide a newer one.
static NOTE: AtomicU64 = AtomicU64::new(0);

/// Asks for a screenshot of the next presented frame.
pub fn take() {
    ASKED.store(true, Ordering::Release);
    tracing::debug!("screenshot: asked for");
}

/// Whether the next present is to be read back for a screenshot.
pub(crate) fn wanted() -> bool {
    ASKED.load(Ordering::Acquire)
}

/// The folder screenshots go to.
pub fn folder() -> PathBuf {
    if let Some(f) = std::env::var_os("LARP_SCREENSHOTS").filter(|f| !f.is_empty()) {
        return PathBuf::from(f);
    }
    let exe = std::env::current_exe().ok();
    let base = exe
        .as_deref()
        .and_then(|e| e.parent())
        .map(|bin| if bin.file_name().is_some_and(|n| n.eq_ignore_ascii_case("bin")) { bin.parent().unwrap_or(bin) } else { bin })
        .map(PathBuf::from)
        .unwrap_or_default();
    base.join("screenshots")
}

/// The file name for a screenshot taken now, in local time.
fn name() -> String {
    let mut t: windows_sys::Win32::Foundation::SYSTEMTIME = unsafe { std::mem::zeroed() };
    // SAFETY: fills a plain structure.
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!(
        "GTA VI {:04}-{:02}-{:02} {:02}-{:02}-{:02}.{:03}.png",
        t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond, t.wMilliseconds
    )
}

/// Whether the format can be saved, and how: 8-bit RGBA, 8-bit BGRA or
/// 10-bit RGB.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Pixels {
    Rgba8,
    Bgra8,
    Rgb10,
}

fn pixels(format: DXGI_FORMAT) -> Option<Pixels> {
    match format {
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB | DXGI_FORMAT_R8G8B8A8_TYPELESS => Some(Pixels::Rgba8),
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB | DXGI_FORMAT_B8G8R8A8_TYPELESS => Some(Pixels::Bgra8),
        DXGI_FORMAT_R10G10B10A2_UNORM | DXGI_FORMAT_R10G10B10A2_TYPELESS => Some(Pixels::Rgb10),
        _ => None,
    }
}

/// PNG filter rows (filter byte 0, then 8-bit RGB) of `width` x `height`
/// pixels in `rows`, `pitch` bytes apart.
fn rgb_rows(width: u32, height: u32, pitch: usize, kind: Pixels, rows: &[u8]) -> Vec<u8> {
    let (w, h) = (width as usize, height as usize);
    let mut raw = Vec::with_capacity((w * 3 + 1) * h);
    for y in 0..h {
        raw.push(0);
        let row = &rows[y * pitch..][..w * 4];
        for p in row.chunks_exact(4) {
            match kind {
                Pixels::Rgba8 => raw.extend_from_slice(&p[..3]),
                Pixels::Bgra8 => raw.extend([p[2], p[1], p[0]]),
                Pixels::Rgb10 => {
                    let v = u32::from_le_bytes([p[0], p[1], p[2], p[3]]);
                    raw.extend([(v >> 2) as u8, (v >> 12) as u8, (v >> 22) as u8]);
                }
            }
        }
    }
    raw
}

/// Saves the frame read back into `buffer` (the copy has finished) as a
/// screenshot: the rows are taken here, the picture is compressed and
/// written by a thread of its own.
pub(crate) fn save(buffer: &ID3D12Resource, footprint: &D3D12_PLACED_SUBRESOURCE_FOOTPRINT) {
    ASKED.store(false, Ordering::Release);
    let f = footprint.Footprint;
    let Some(kind) = pixels(f.Format) else {
        tracing::warn!(format = f.Format.0, "screenshot: not saved; the picture is not 8- or 10-bit colour (HDR?)");
        toast(
            crate::overlay::ToastIcon::Camera,
            "Screenshot unavailable".into(),
            "HDR output format is not supported".into(),
            std::time::Duration::from_millis(2800),
        );
        return;
    };
    let mut data = std::ptr::null_mut();
    // SAFETY: the copy finished (the submission was waited for); the
    // mapping spans the footprint's rows.
    let raw = unsafe {
        if buffer.Map(0, None, Some(&mut data)).is_err() {
            return;
        }
        let len = f.RowPitch as usize * f.Height as usize;
        let rows = std::slice::from_raw_parts(data.cast::<u8>(), len);
        let raw = rgb_rows(f.Width, f.Height, f.RowPitch as usize, kind, rows);
        buffer.Unmap(0, None);
        raw
    };
    let (w, h) = (f.Width, f.Height);
    let folder = folder();
    let path = folder.join(name());
    let write = move || {
        let png = crate::capture::png(w, h, &raw, 1);
        let written = std::fs::create_dir_all(&folder).and_then(|()| std::fs::write(&path, png));
        match written {
            Ok(()) => {
                tracing::info!(path = %path.display(), "screenshot: saved");
                let shown = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                toast(
                    crate::overlay::ToastIcon::Camera,
                    "Screenshot saved".into(),
                    format!("screenshots\\{shown}"),
                    std::time::Duration::from_millis(2800),
                );
            }
            Err(e) => {
                tracing::warn!(error = %e, path = %path.display(), "screenshot: not saved");
                toast(
                    crate::overlay::ToastIcon::Camera,
                    "Screenshot failed".into(),
                    format!("{e}"),
                    std::time::Duration::from_millis(2800),
                );
            }
        }
    };
    if let Err(e) = std::thread::Builder::new().name("screenshot".into()).spawn(write) {
        tracing::warn!(error = %e, "screenshot: not saved; no thread for it");
    }
}

/// Shows a themed frosted-glass toast notification at top-center for `long`.
pub fn toast(icon: crate::overlay::ToastIcon, title: String, subtitle: String, long: std::time::Duration) {
    let number = NOTE.fetch_add(1, Ordering::AcqRel) + 1;
    crate::overlay::show_toast(crate::overlay::ToastView { icon, title, subtitle });
    let _ = std::thread::Builder::new().name("aetos note".into()).spawn(move || {
        std::thread::sleep(long);
        if NOTE.load(Ordering::Acquire) == number {
            crate::overlay::hide_top();
        }
    });
}

/// Shows `text` at the top of the screen for a few seconds.
pub fn note(text: String) {
    note_for(text, std::time::Duration::from_millis(2500));
}

/// Shows `text` at the top of the screen for `long`.
pub fn note_for(text: String, long: std::time::Duration) {
    toast(crate::overlay::ToastIcon::Info, "Aetos".into(), text, long);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_of_each_format() {
        let px = [10u8, 20, 30, 255];
        assert_eq!(rgb_rows(1, 1, 4, Pixels::Rgba8, &px), [0, 10, 20, 30]);
        assert_eq!(rgb_rows(1, 1, 4, Pixels::Bgra8, &px), [0, 30, 20, 10]);
        // 10-bit: r = 1023, g = 512, b = 0.
        let v: u32 = 1023 | (512 << 10);
        assert_eq!(rgb_rows(1, 1, 4, Pixels::Rgb10, &v.to_le_bytes()), [0, 255, 128, 0]);
    }

    #[test]
    fn rows_skip_the_pitch_padding() {
        let rows = [1, 2, 3, 4, 9, 9, 9, 9, 5, 6, 7, 8, 9, 9, 9, 9];
        assert_eq!(rgb_rows(1, 2, 8, Pixels::Rgba8, &rows), [0, 1, 2, 3, 0, 5, 6, 7]);
    }

    #[test]
    fn name_is_a_png_in_local_time() {
        let n = name();
        assert!(n.starts_with("GTA VI ") && n.ends_with(".png"), "{n}");
        assert!(!n.contains(':'));
    }
}
