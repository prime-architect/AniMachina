//! OCR find (fork spec section 4): Windows.Media.Ocr over a
//! screenshot or region; matches carry real-pixel coordinates.

use windows::core::Interface;
use windows::Graphics::Imaging::{BitmapPixelFormat, SoftwareBitmap};
use windows::Media::Ocr::OcrEngine;
use windows::Storage::Streams::Buffer;
use windows::Win32::System::WinRT::IBufferByteAccess;
use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};

pub struct TextMatch {
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl TextMatch {
    pub fn center_x(&self) -> f64 {
        self.x + self.width / 2.0
    }
    pub fn center_y(&self) -> f64 {
        self.y + self.height / 2.0
    }
}

fn ensure_winrt() {
    // RPC_E_CHANGED_MODE (already initialized differently) and
    // S_OK are both fine; ignore the result.
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
}

/// OCR an RGBA image, returning one match per line whose text
/// contains `query` (case-insensitive); word-level matches are
/// included when a single word contains the query but its line
/// does not. Coordinates are in the image's pixel space.
pub fn find_text(img: &image::RgbaImage, query: &str) -> Result<Vec<TextMatch>, String> {
    ensure_winrt();
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return Err("empty image".to_string());
    }
    // SoftwareBitmap wants BGRA8.
    let mut bgra = img.as_raw().clone();
    for px in bgra.chunks_exact_mut(4) {
        px.swap(0, 2);
    }
    let bitmap = make_bitmap(&bgra, w, h)?;
    let engine = OcrEngine::TryCreateFromUserProfileLanguages()
        .map_err(|e| format!("OCR engine unavailable (language pack?): {e}"))?;
    let op = engine
        .RecognizeAsync(&bitmap)
        .map_err(|e| format!("RecognizeAsync: {e}"))?;
    let result = op.join().map_err(|e| format!("OCR recognize: {e}"))?;
    let lines = result.Lines().map_err(|e| format!("OCR lines: {e}"))?;
    let q = query.to_lowercase();
    let mut matches = Vec::new();
    let n = lines.Size().map_err(|e| format!("OCR lines size: {e}"))?;
    for i in 0..n {
        let line = lines.GetAt(i).map_err(|e| format!("OCR line {i}: {e}"))?;
        let line_text = line.Text().map_err(|e| format!("OCR line text: {e}"))?.to_string();
        let words = line.Words().map_err(|e| format!("OCR words: {e}"))?;
        let wn = words.Size().map_err(|e| format!("OCR words size: {e}"))?;
        let mut word_matches: Vec<TextMatch> = Vec::new();
        let (mut lx, mut ly) = (f64::MAX, f64::MAX);
        let (mut rx, mut by) = (f64::MIN, f64::MIN);
        for j in 0..wn {
            let word = words.GetAt(j).map_err(|e| format!("OCR word {j}: {e}"))?;
            let rect = word.BoundingRect().map_err(|e| format!("OCR word rect: {e}"))?;
            let wt = word.Text().map_err(|e| format!("OCR word text: {e}"))?.to_string();
            lx = lx.min(rect.X as f64);
            ly = ly.min(rect.Y as f64);
            rx = rx.max(rect.X as f64 + rect.Width as f64);
            by = by.max(rect.Y as f64 + rect.Height as f64);
            if wt.to_lowercase().contains(&q) {
                word_matches.push(TextMatch {
                    text: wt,
                    x: rect.X as f64,
                    y: rect.Y as f64,
                    width: rect.Width as f64,
                    height: rect.Height as f64,
                });
            }
        }
        if line_text.to_lowercase().contains(&q) {
            if lx != f64::MAX {
                matches.push(TextMatch {
                    text: line_text,
                    x: lx,
                    y: ly,
                    width: (rx - lx).max(0.0),
                    height: (by - ly).max(0.0),
                });
            }
        } else {
            matches.extend(word_matches);
        }
    }
    Ok(matches)
}

fn make_bitmap(bgra: &[u8], w: u32, h: u32) -> Result<SoftwareBitmap, String> {
    let buffer = Buffer::Create(bgra.len() as u32).map_err(|e| format!("OCR buffer: {e}"))?;
    let access: IBufferByteAccess = buffer.cast().map_err(|e| format!("OCR buffer cast: {e}"))?;
    let ptr = unsafe { access.Buffer() }.map_err(|e| format!("OCR buffer ptr: {e}"))?;
    if ptr.is_null() {
        return Err("OCR buffer is null".to_string());
    }
    unsafe { std::ptr::copy_nonoverlapping(bgra.as_ptr(), ptr, bgra.len()) };
    buffer
        .SetLength(bgra.len() as u32)
        .map_err(|e| format!("OCR buffer length: {e}"))?;
    SoftwareBitmap::CreateCopyFromBuffer(&buffer, BitmapPixelFormat::Bgra8, w as i32, h as i32)
        .map_err(|e| format!("SoftwareBitmap: {e}"))
}
