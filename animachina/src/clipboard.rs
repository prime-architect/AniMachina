//! Rich clipboard (B7): text, image (PNG), and file-list formats
//! through the Win32 clipboard API. Getting enumerates every
//! format present and decodes the supported payloads; setting
//! writes exactly one payload kind (text via arboard in input.rs,
//! image as CF_DIBV5 plus the registered PNG format, files as
//! CF_HDROP).

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GlobalFree, HANDLE, HGLOBAL};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, DeleteDC, GetDC, GetDIBits, GetObjectW, ReleaseDC, SelectObject,
    BITMAP, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HBITMAP, HDC,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, EnumClipboardFormats, GetClipboardData,
    GetClipboardFormatNameW, GetClipboardSequenceNumber, OpenClipboard, RegisterClipboardFormatW, SetClipboardData,

};
use windows::Win32::System::Memory::{
    GlobalAlloc, GlobalLock, GlobalSize, GlobalUnlock, GMEM_MOVEABLE,
};
use windows::Win32::Graphics::Gdi::HGDIOBJ;

// Clipboard format ids (CLIPBOARD_FORMAT values).
const CF_TEXT: u32 = 1;
const CF_BITMAP: u32 = 2;
const CF_OEMTEXT: u32 = 7;
const CF_DIB: u32 = 8;
const CF_UNICODETEXT: u32 = 13;
const CF_HDROP: u32 = 15;
const CF_DIBV5: u32 = 17;

#[derive(Clone, Debug, Default)]
pub struct ClipboardSnapshot {
    /// (format id, friendly name) for every format present.
    pub formats: Vec<(u32, String)>,
    pub text: Option<String>,
    pub files: Option<Vec<String>>,
    pub image_png: Option<Vec<u8>>,
}

/// Current clipboard sequence number: increments on every
/// clipboard change system-wide. 0 means unavailable. Used
/// by the paste restore guard (section 8.3).
pub fn clipboard_sequence() -> u32 {
    unsafe { GetClipboardSequenceNumber() }
}

struct OpenGuard;

impl OpenGuard {
    fn open() -> Result<Self, String> {
        unsafe { OpenClipboard(None) }.map_err(|e| format!("clipboard open: {e}"))?;
        Ok(Self)
    }
}

impl Drop for OpenGuard {
    fn drop(&mut self) {
        unsafe {
            let _ = CloseClipboard();
        }
    }
}

fn wide_nul(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn registered_png_format() -> u32 {
    let w = wide_nul("PNG");
    unsafe { RegisterClipboardFormatW(PCWSTR(w.as_ptr())) }
}

pub fn format_name(id: u32) -> String {
    let known = match id {
        x if x == CF_TEXT => "CF_TEXT",
        x if x == CF_OEMTEXT => "CF_OEMTEXT",
        x if x == CF_UNICODETEXT => "CF_UNICODETEXT",
        x if x == CF_DIB => "CF_DIB",
        x if x == CF_DIBV5 => "CF_DIBV5",
        x if x == CF_BITMAP => "CF_BITMAP",
        x if x == CF_HDROP => "CF_HDROP",
        _ => "",
    };
    if !known.is_empty() {
        return known.to_string();
    }
    if id >= 0xC000 {
        let mut buf = vec![0u16; 256];
        let n = unsafe { GetClipboardFormatNameW(id, &mut buf) };
        if n > 0 {
            buf.truncate(n as usize);
            return String::from_utf16_lossy(&buf);
        }
    }
    format!("format-{id}")
}

/// Copy one format's clipboard data out (while the clipboard is
/// open). CF_BITMAP is excluded: it is handled via HBITMAP.
fn format_bytes(fmt: u32) -> Option<Vec<u8>> {
    unsafe {
        let h = GetClipboardData(fmt).ok()?;
        if h.0.is_null() {
            return None;
        }
        let hg = HGLOBAL(h.0);
        let size = GlobalSize(hg);
        if size == 0 {
            return Some(Vec::new());
        }
        let p = GlobalLock(hg);
        if p.is_null() {
            return None;
        }
        let bytes = std::slice::from_raw_parts(p as *const u8, size).to_vec();
        let _ = GlobalUnlock(hg);
        Some(bytes)
    }
}

fn decode_unicode_text(bytes: &[u8]) -> Option<String> {
    let units: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let end = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    Some(String::from_utf16_lossy(&units[..end]))
}

/// Parse a DROPFILES payload (CF_HDROP) into paths.
fn parse_dropfiles(bytes: &[u8]) -> Vec<String> {
    if bytes.len() < 20 {
        return Vec::new();
    }
    let offset = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let wide = u32::from_le_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]) != 0;
    if offset >= bytes.len() {
        return Vec::new();
    }
    let mut out = Vec::new();
    if wide {
        let units: Vec<u16> = bytes[offset..]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        let mut i = 0;
        while i < units.len() {
            if units[i] == 0 {
                break;
            }
            let start = i;
            while i < units.len() && units[i] != 0 {
                i += 1;
            }
            if start < i {
                out.push(String::from_utf16_lossy(&units[start..i]));
            }
            i += 1;
        }
    } else {
        let mut i = offset;
        while i < bytes.len() {
            if bytes[i] == 0 {
                break;
            }
            let start = i;
            while i < bytes.len() && bytes[i] != 0 {
                i += 1;
            }
            if start < i {
                out.push(String::from_utf8_lossy(&bytes[start..i]).into_owned());
            }
            i += 1;
        }
    }
    out
}
fn u32le(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

fn i32le(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes([b[at], b[at + 1], b[at + 2], b[at + 3]])
}

/// Convert a CF_DIB / CF_DIBV5 payload to PNG bytes.
fn dib_bytes_to_png(data: &[u8]) -> Result<Vec<u8>, String> {
    if data.len() < 40 {
        return Err("dib too small".to_string());
    }
    let header_size = u32le(data, 0) as usize;
    let width = i32le(data, 4);
    let raw_height = i32le(data, 8);
    let bpp = u16::from_le_bytes([data[14], data[15]]) as usize;
    let compression = u32le(data, 16);
    if width <= 0 || raw_height == 0 {
        return Err(format!("dib bad dimensions {width}x{raw_height}"));
    }
    let top_down = raw_height < 0;
    let height = raw_height.unsigned_abs() as usize;
    let width = width as usize;
    let mut pixel_offset = header_size;
    if compression == 3 {
        pixel_offset += 12; // BI_BITFIELDS masks follow the header
    }
    if pixel_offset > data.len() {
        return Err("dib truncated before pixels".to_string());
    }
    let row_size = ((width * bpp + 31) / 32) * 4;
    let palette: &[u8] = if bpp == 8 {
        let colors = if data.len() >= 36 {
            let n = u32le(data, 32);
            if n == 0 { 256 } else { n as usize }
        } else {
            256
        };
        let start = header_size;
        let end = (start + colors * 4).min(data.len());
        &data[start..end]
    } else {
        &[]
    };
    let mut img = image::RgbaImage::new(width as u32, height as u32);
    let mut any_alpha = false;
    for y in 0..height {
        let src_row = if top_down { y } else { height - 1 - y };
        let row_at = pixel_offset + src_row * row_size;
        for x in 0..width {
            let px: [u8; 4] = match bpp {
                32 => {
                    let at = row_at + x * 4;
                    if at + 3 >= data.len() {
                        return Err("dib truncated in pixels".to_string());
                    }
                    [data[at + 2], data[at + 1], data[at], data[at + 3]]
                }
                24 => {
                    let at = row_at + x * 3;
                    if at + 2 >= data.len() {
                        return Err("dib truncated in pixels".to_string());
                    }
                    [data[at + 2], data[at + 1], data[at], 255]
                }
                8 => {
                    let at = row_at + x;
                    if at >= data.len() {
                        return Err("dib truncated in pixels".to_string());
                    }
                    let idx = data[at] as usize * 4;
                    if idx + 2 >= palette.len() {
                        [0, 0, 0, 255]
                    } else {
                        [palette[idx + 2], palette[idx + 1], palette[idx], 255]
                    }
                }
                _ => return Err(format!("dib unsupported bpp {bpp}")),
            };
            if px[3] != 0 {
                any_alpha = true;
            }
            img.put_pixel(x as u32, y as u32, image::Rgba(px));
        }
    }
    if !any_alpha {
        for p in img.pixels_mut() {
            p.0[3] = 255;
        }
    }
    let mut out = std::io::Cursor::new(Vec::new());
    #[allow(unused_imports)] use image::ImageEncoder;
    let encoder = image::codecs::png::PngEncoder::new(&mut out);
    img.write_with_encoder(encoder)
        .map_err(|e| format!("png encode: {e}"))?;
    Ok(out.into_inner())
}

/// Convert a clipboard HBITMAP to PNG bytes via GetDIBits.
fn hbmp_to_png(handle: HANDLE) -> Result<Vec<u8>, String> {
    unsafe {
        let mut bm = BITMAP::default();
        let n = GetObjectW(
            HGDIOBJ(handle.0),
            std::mem::size_of::<BITMAP>() as i32,
            Some(&mut bm as *mut BITMAP as *mut std::ffi::c_void),
        );
        if n == 0 || bm.bmWidth <= 0 || bm.bmHeight <= 0 {
            return Err("bitmap object query failed".to_string());
        }
        let (w, h) = (bm.bmWidth as u32, bm.bmHeight as u32);
        let screen: HDC = GetDC(None);
        let memdc = CreateCompatibleDC(Some(screen));
        if memdc.is_invalid() {
            let _ = ReleaseDC(None, screen);
            return Err("compatible DC failed".to_string());
        }
        let old = SelectObject(memdc, HGDIOBJ(handle.0));
        let mut info = BITMAPINFO::default();
        info.bmiHeader.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
        info.bmiHeader.biWidth = w as i32;
        info.bmiHeader.biHeight = -(h as i32);
        info.bmiHeader.biPlanes = 1;
        info.bmiHeader.biBitCount = 32;
        info.bmiHeader.biCompression = 0;
        let mut buf = vec![0u8; (w * h * 4) as usize];
        let rows = GetDIBits(
            memdc,
            HBITMAP(handle.0),
            0,
            h,
            Some(buf.as_mut_ptr() as *mut std::ffi::c_void),
            &mut info,
            DIB_RGB_COLORS,
        );
        let _ = SelectObject(memdc, old);
        let _ = DeleteDC(memdc);
        let _ = ReleaseDC(None, screen);
        if rows == 0 {
            return Err("GetDIBits failed".to_string());
        }
        let dib = dib_bytes_to_png(&buf).unwrap_or_else(|_| {
            // buf is raw top-down BGRA pixels, not a full DIB: wrap
            // it in a minimal header and retry.
            let mut wrapped = Vec::with_capacity(40 + buf.len());
            wrapped.extend_from_slice(&40u32.to_le_bytes());
            wrapped.extend_from_slice(&(w as i32).to_le_bytes());
            wrapped.extend_from_slice(&(-(h as i32)).to_le_bytes());
            wrapped.extend_from_slice(&1u16.to_le_bytes());
            wrapped.extend_from_slice(&32u16.to_le_bytes());
            wrapped.extend_from_slice(&0u32.to_le_bytes());
            wrapped.extend_from_slice(&0u32.to_le_bytes());
            wrapped.extend_from_slice(&[0u8; 16]);
            wrapped.extend_from_slice(&buf);
            dib_bytes_to_png(&wrapped).unwrap_or_default()
        });
        if dib.is_empty() {
            return Err("bitmap pixel conversion failed".to_string());
        }
        Ok(dib)
    }
}

/// Read the clipboard: every format present, plus decoded text,
/// file list, and image (PNG) when available.
pub fn get() -> Result<ClipboardSnapshot, String> {
    let _guard = OpenGuard::open()?;
    let mut ids = Vec::new();
    let mut fmt = 0u32;
    loop {
        fmt = unsafe { EnumClipboardFormats(fmt) };
        if fmt == 0 {
            break;
        }
        ids.push(fmt);
    }
    let mut snap = ClipboardSnapshot {
        formats: ids.iter().map(|&id| (id, format_name(id))).collect(),
        ..Default::default()
    };
    if ids.contains(&CF_UNICODETEXT) {
        if let Some(bytes) = format_bytes(CF_UNICODETEXT) {
            snap.text = decode_unicode_text(&bytes);
        }
    } else if ids.contains(&CF_TEXT) {
        if let Some(bytes) = format_bytes(CF_TEXT) {
            snap.text = Some(String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_string());
        }
    } else if ids.contains(&CF_OEMTEXT) {
        if let Some(bytes) = format_bytes(CF_OEMTEXT) {
            snap.text = Some(String::from_utf8_lossy(&bytes).trim_end_matches('\0').to_string());
        }
    }
    if ids.contains(&CF_HDROP) {
        if let Some(bytes) = format_bytes(CF_HDROP) {
            let files = parse_dropfiles(&bytes);
            if !files.is_empty() {
                snap.files = Some(files);
            }
        }
    }
    let png_id = registered_png_format();
    if png_id != 0 && ids.contains(&png_id) {
        if let Some(bytes) = format_bytes(png_id) {
            if bytes.starts_with(&[0x89, b'P', b'N', b'G']) {
                snap.image_png = Some(bytes);
            }
        }
    }
    if snap.image_png.is_none() {
        for fmt in [CF_DIBV5, CF_DIB] {
            if ids.contains(&fmt) {
                if let Some(bytes) = format_bytes(fmt) {
                    if let Ok(png) = dib_bytes_to_png(&bytes) {
                        snap.image_png = Some(png);
                        break;
                    }
                }
            }
        }
    }
    if snap.image_png.is_none() && ids.contains(&CF_BITMAP) {
        if let Ok(h) = unsafe { GetClipboardData(CF_BITMAP) } {
            if !h.0.is_null() {
                if let Ok(png) = hbmp_to_png(h) {
                    snap.image_png = Some(png);
                }
            }
        }
    }
    Ok(snap)
}
/// Replace the clipboard with the given format payloads. On
/// success the system owns the allocated handles.
fn set_clipboard_payloads(payloads: &[(u32, Vec<u8>)]) -> Result<(), String> {
    let _guard = OpenGuard::open()?;
    unsafe {
        EmptyClipboard().map_err(|e| format!("clipboard empty: {e}"))?;
    }
    let mut owned: Vec<HGLOBAL> = Vec::new();
    let mut result: Result<(), String> = Ok(());
    for (fmt, bytes) in payloads {
        unsafe {
            let hg = match GlobalAlloc(GMEM_MOVEABLE, bytes.len().max(1)) {
                Ok(h) => h,
                Err(e) => {
                    result = Err(format!("clipboard alloc: {e}"));
                    break;
                }
            };
            let p = GlobalLock(hg);
            if p.is_null() {
                let _ = GlobalFree(Some(hg));
                result = Err("clipboard lock failed".to_string());
                break;
            }
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), p as *mut u8, bytes.len());
            let _ = GlobalUnlock(hg);
            match SetClipboardData(*fmt, Some(HANDLE(hg.0))) {
                Ok(_) => owned.push(hg),
                Err(e) => {
                    let _ = GlobalFree(Some(hg));
                    result = Err(format!("clipboard set format {fmt}: {e}"));
                    break;
                }
            }
        }
    }
    if result.is_err() {
        for hg in owned {
            unsafe {
                let _ = GlobalFree(Some(hg));
            }
        }
    }
    result
}

/// Set the clipboard image from PNG bytes: writes CF_DIBV5 plus
/// the registered PNG format. Returns (width, height).
pub fn set_image_png(png_bytes: &[u8]) -> Result<(u32, u32), String> {
    let img = image::load_from_memory(png_bytes)
        .map_err(|e| format!("image decode: {e}"))?
        .to_rgba8();
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("image has zero dimension".to_string());
    }
    // BITMAPV5HEADER (124 bytes) + bottom-up BGRA pixels.
    let mut dib: Vec<u8> = Vec::with_capacity(124 + (w * h * 4) as usize);
    macro_rules! field32 { ($v:expr) => { dib.extend_from_slice(&($v as u32).to_le_bytes()) }; }
    field32!(124);
    field32!(w);
    field32!(h);
    dib.extend_from_slice(&1u16.to_le_bytes());
    dib.extend_from_slice(&32u16.to_le_bytes());
    field32!(0); // BI_RGB
    field32!(w * h * 4);
    field32!(0);
    field32!(0);
    field32!(0);
    field32!(0);
    field32!(0x00FF_0000); // R mask
    field32!(0x0000_FF00); // G mask
    field32!(0x0000_00FF); // B mask
    field32!(0xFF00_0000); // A mask
    dib.extend_from_slice(b"sRGB"); // bV5CSType = LCS_sRGB
    dib.resize(124, 0);
    for y in (0..h).rev() {
        for x in 0..w {
            let p = img.get_pixel(x, y);
            dib.extend_from_slice(&[p[2], p[1], p[0], p[3]]);
        }
    }
    let mut payloads = vec![(CF_DIBV5, dib)];
    let png_id = registered_png_format();
    if png_id != 0 {
        payloads.push((png_id, png_bytes.to_vec()));
    }
    set_clipboard_payloads(&payloads)?;
    Ok((w, h))
}

/// Set the clipboard file list (CF_HDROP, wide paths).
pub fn set_files(paths: &[String]) -> Result<(), String> {
    let mut bytes: Vec<u8> = Vec::new();
    bytes.extend_from_slice(&20u32.to_le_bytes()); // pFiles offset
    bytes.extend_from_slice(&0i32.to_le_bytes()); // pt.x
    bytes.extend_from_slice(&0i32.to_le_bytes()); // pt.y
    bytes.extend_from_slice(&0u32.to_le_bytes()); // fNC
    bytes.extend_from_slice(&1u32.to_le_bytes()); // fWide
    for path in paths {
        for u in path.encode_utf16() {
            bytes.extend_from_slice(&u.to_le_bytes());
        }
        bytes.extend_from_slice(&0u16.to_le_bytes());
    }
    bytes.extend_from_slice(&0u16.to_le_bytes());
    set_clipboard_payloads(&[(CF_HDROP, bytes)])
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dropfiles_wide(paths: &[&str]) -> Vec<u8> {
        let mut b: Vec<u8> = Vec::new();
        b.extend_from_slice(&20u32.to_le_bytes());
        b.extend_from_slice(&[0u8; 8]);
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&1u32.to_le_bytes());
        for p in paths {
            for u in p.encode_utf16() {
                b.extend_from_slice(&u.to_le_bytes());
            }
            b.extend_from_slice(&0u16.to_le_bytes());
        }
        b.extend_from_slice(&0u16.to_le_bytes());
        b
    }

    #[test]
    fn dropfiles_wide_roundtrip() {
        let bytes = dropfiles_wide(&[r"C:\a\b.txt", r"D:\x y.png"]);
        assert_eq!(
            parse_dropfiles(&bytes),
            vec![r"C:\a\b.txt".to_string(), r"D:\x y.png".to_string()]
        );
    }

    #[test]
    fn dropfiles_ansi_parse() {
        let mut b: Vec<u8> = Vec::new();
        b.extend_from_slice(&20u32.to_le_bytes());
        b.extend_from_slice(&[0u8; 8]);
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(&0u32.to_le_bytes());
        b.extend_from_slice(b"C:\\one.txt\0");
        b.extend_from_slice(b"\0");
        assert_eq!(parse_dropfiles(&b), vec!["C:\\one.txt".to_string()]);
    }

    #[test]
    fn dib_to_png_pixels() {
        // 2x1 32bpp BI_RGB DIB, bottom-up (one row): B,G,R,A per pixel.
        let mut dib: Vec<u8> = Vec::new();
        dib.extend_from_slice(&40u32.to_le_bytes());
        dib.extend_from_slice(&2i32.to_le_bytes());
        dib.extend_from_slice(&1i32.to_le_bytes());
        dib.extend_from_slice(&1u16.to_le_bytes());
        dib.extend_from_slice(&32u16.to_le_bytes());
        dib.extend_from_slice(&0u32.to_le_bytes());
        dib.extend_from_slice(&8u32.to_le_bytes());
        dib.extend_from_slice(&[0u8; 16]);
        dib.extend_from_slice(&[10, 20, 30, 0, 40, 50, 60, 0]);
        let png = dib_bytes_to_png(&dib).expect("dib converts");
        let img = image::load_from_memory(&png).expect("png decodes").to_rgba8();
        assert_eq!((img.width(), img.height()), (2, 1));
        assert_eq!(img.get_pixel(0, 0).0, [30, 20, 10, 255]);
        assert_eq!(img.get_pixel(1, 0).0, [60, 50, 40, 255]);
    }
}