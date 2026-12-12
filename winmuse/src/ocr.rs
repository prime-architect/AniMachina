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
    /// True when the match was exact (case-insensitive), false
    /// when it matched only through confusable folding. The
    /// vision quality gate adjudicates fuzzy-only matches.
    pub exact: bool,
}

impl TextMatch {
    pub fn center_x(&self) -> f64 {
        self.x + self.width / 2.0
    }
    pub fn center_y(&self) -> f64 {
        self.y + self.height / 2.0
    }
}

/// Fold OCR-confusable characters and drop separators, for the
/// fuzzy fallback match: `1`, `l`, `i`, and `|` all fold to `l`,
/// `0` folds to `o`, and hyphens, underscores, and whitespace are
/// removed, so "hello-wait-a1" and "hello wait al" compare equal.
/// Pure function (unit-tested without WinRT).
pub fn fold_for_fuzzy(s: &str) -> String {
    s.to_lowercase()
        .chars()
        .filter_map(|c| match c {
            '1' | 'l' | 'i' | '|' => Some('l'),
            '0' => Some('o'),
            '-' | '\u{2013}' | '\u{2014}' | '_' | ' ' | '\t' => None,
            other => Some(other),
        })
        .collect()
}

/// Fuzzy containment behind the exact match: the folded haystack
/// must contain the folded needle. Queries whose folded form is
/// shorter than 4 characters stay exact-only, so short probes
/// cannot false-positive on folded text. `needle_folded` is
/// `fold_for_fuzzy(query)`, computed once by the caller.
pub fn fuzzy_contains(haystack: &str, needle_folded: &str) -> bool {
    needle_folded.chars().count() >= 4 && fold_for_fuzzy(haystack).contains(needle_folded)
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
///
/// Matching is exact first, then a confusable-folding fuzzy
/// fallback (`fuzzy_contains`): OCR routinely reads `1` as `l`,
/// which must not fail a wait for text that is on screen. The
/// third return value carries every recognized line, so wait
/// timeouts can show what OCR actually saw.
pub fn find_text_full(
    img: &image::RgbaImage,
    query: &str,
) -> Result<(Vec<TextMatch>, usize, Vec<String>), String> {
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
    let q_folded = fold_for_fuzzy(query);
    let mut matches = Vec::new();
    let mut line_texts: Vec<String> = Vec::new();
    let mut total_words = 0usize;
    let n = lines.Size().map_err(|e| format!("OCR lines size: {e}"))?;
    for i in 0..n {
        let line = lines.GetAt(i).map_err(|e| format!("OCR line {i}: {e}"))?;
        let line_text = line.Text().map_err(|e| format!("OCR line text: {e}"))?.to_string();
        line_texts.push(line_text.clone());
        let words = line.Words().map_err(|e| format!("OCR words: {e}"))?;
        let wn = words.Size().map_err(|e| format!("OCR words size: {e}"))?;
        let mut word_matches: Vec<TextMatch> = Vec::new();
        let (mut lx, mut ly) = (f64::MAX, f64::MAX);
        let (mut rx, mut by) = (f64::MIN, f64::MIN);
        for j in 0..wn {
            let word = words.GetAt(j).map_err(|e| format!("OCR word {j}: {e}"))?;
            let rect = word.BoundingRect().map_err(|e| format!("OCR word rect: {e}"))?;
            let wt = word.Text().map_err(|e| format!("OCR word text: {e}"))?.to_string();
            total_words += 1;
            lx = lx.min(rect.X as f64);
            ly = ly.min(rect.Y as f64);
            rx = rx.max(rect.X as f64 + rect.Width as f64);
            by = by.max(rect.Y as f64 + rect.Height as f64);
            let exact_w = wt.to_lowercase().contains(&q);
            if exact_w || fuzzy_contains(&wt, &q_folded) {
                word_matches.push(TextMatch {
                    text: wt,
                    x: rect.X as f64,
                    y: rect.Y as f64,
                    width: rect.Width as f64,
                    height: rect.Height as f64,
                    exact: exact_w,
                });
            }
        }
        let exact_l = line_text.to_lowercase().contains(&q);
        if exact_l || fuzzy_contains(&line_text, &q_folded) {
            if lx != f64::MAX {
                matches.push(TextMatch {
                    text: line_text,
                    x: lx,
                    y: ly,
                    width: (rx - lx).max(0.0),
                    height: (by - ly).max(0.0),
                    exact: exact_l,
                });
            }
        } else {
            matches.extend(word_matches);
        }
    }
    Ok((matches, total_words, line_texts))
}

/// Matches plus word count (the shape find_text uses).
pub fn find_text_with_stats(
    img: &image::RgbaImage,
    query: &str,
) -> Result<(Vec<TextMatch>, usize), String> {
    let (matches, total_words, _) = find_text_full(img, query)?;
    Ok((matches, total_words))
}

/// Matches only (the original shape).
pub fn find_text(img: &image::RgbaImage, query: &str) -> Result<Vec<TextMatch>, String> {
    Ok(find_text_with_stats(img, query)?.0)
}

/// Heuristic for the vision quality gate: does this image
/// look like it contains text (pixel variance well above a
/// flat field)? Pure.
pub fn image_text_like(img: &image::RgbaImage) -> bool {
    let (w, h) = (img.width(), img.height());
    if w == 0 || h == 0 {
        return false;
    }
    let step_x = (w / 64).max(1);
    let step_y = (h / 64).max(1);
    let (mut sum, mut sumsq, mut n) = (0f64, 0f64, 0f64);
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            let p = img.get_pixel(x, y);
            let g = (p[0] as f64 + p[1] as f64 + p[2] as f64) / 3.0;
            sum += g;
            sumsq += g * g;
            n += 1.0;
            x += step_x;
        }
        y += step_y;
    }
    if n == 0.0 {
        return false;
    }
    let mean = sum / n;
    let var = (sumsq / n - mean * mean).max(0.0);
    var.sqrt() > 12.0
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_text_like_cases() {
        let flat = image::RgbaImage::from_pixel(64, 64, image::Rgba([10, 10, 10, 255]));
        assert!(!image_text_like(&flat));
        let mut checker = image::RgbaImage::new(64, 64);
        for y in 0..64 {
            for x in 0..64 {
                let v = if (x + y) % 2 == 0 { 240u8 } else { 15u8 };
                checker.put_pixel(x, y, image::Rgba([v, v, v, 255]));
            }
        }
        assert!(image_text_like(&checker));
    }

    #[test]
    fn fold_confusables_cases() {
        assert_eq!(fold_for_fuzzy("A1"), "al");
        assert_eq!(fold_for_fuzzy("O0"), "oo");
        // The reported live misread: OCR wrote the probe's trailing
        // 1 as the letter l. Folded forms must compare equal.
        assert_eq!(
            fold_for_fuzzy("hello-wait-a1"),
            fold_for_fuzzy("hello-wait-al")
        );
        // Separator drift (hyphen vs space) must also compare equal.
        assert_eq!(
            fold_for_fuzzy("hello wait a1"),
            fold_for_fuzzy("hello-wait-a1")
        );
    }

    #[test]
    fn fuzzy_contains_cases() {
        let needle = fold_for_fuzzy("hello-wait-a1");
        // Misread line still matches through the fuzzy path.
        assert!(fuzzy_contains("hello-wait-al", &needle));
        assert!(fuzzy_contains("say HELLO-WAIT-A1 now", &needle));
        // Unrelated text must not match.
        assert!(!fuzzy_contains("unrelated text here", &needle));
        // Short queries stay exact-only: folded length below 4
        // never fuzzy-matches, even when the folded forms agree.
        assert!(!fuzzy_contains("al", &fold_for_fuzzy("a1")));
        assert!(!fuzzy_contains("a1", &fold_for_fuzzy("al")));
    }
}

