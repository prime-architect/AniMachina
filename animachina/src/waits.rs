//! Server-side wait primitives (supplement A1): poll a condition
//! on the host so a client agent never polls screenshots in a loop.
//! The poll loop is probe-closure driven so the satisfied, timeout,
//! and cancelled paths are unit-testable without Win32.

use std::time::{Duration, Instant};

use serde_json::{Map, Value};

/// Outcome of a poll loop.
pub enum WaitOutcome<T> {
    Satisfied(T),
    Timeout,
    Cancelled,
}

#[derive(Debug, Clone, Copy)]
pub struct WaitStats {
    pub polls: u32,
    pub elapsed_ms: u64,
}

/// Poll `probe` until it returns `Some`, the timeout elapses, or
/// `cancel` reports true. The probe always runs at least once, so
/// an already-true condition satisfies even with a zero timeout.
pub fn poll_until<T>(
    timeout: Duration,
    interval: Duration,
    cancel: &dyn Fn() -> bool,
    mut probe: impl FnMut() -> Option<T>,
) -> (WaitOutcome<T>, WaitStats) {
    let start = Instant::now();
    let mut polls: u32 = 0;
    loop {
        if cancel() {
            return (
                WaitOutcome::Cancelled,
                WaitStats { polls, elapsed_ms: start.elapsed().as_millis() as u64 },
            );
        }
        polls += 1;
        if let Some(v) = probe() {
            return (
                WaitOutcome::Satisfied(v),
                WaitStats { polls, elapsed_ms: start.elapsed().as_millis() as u64 },
            );
        }
        let elapsed = start.elapsed();
        if elapsed >= timeout {
            return (
                WaitOutcome::Timeout,
                WaitStats { polls, elapsed_ms: elapsed.as_millis() as u64 },
            );
        }
        std::thread::sleep(interval.min(timeout - elapsed));
    }
}

/// Lowercase basename with any `.exe` suffix removed, so process
/// matching accepts "Notepad", "notepad.exe", or a full path.
pub fn normalize_process_name(name: &str) -> String {
    let base = name
        .rsplit(|c| c == '\\' || c == '/')
        .next()
        .unwrap_or(name)
        .to_lowercase();
    match base.strip_suffix(".exe") { Some(s) => s.to_string(), None => base }
}

/// True when a window title and process satisfy every filter
/// that was given. Title matching is a case-insensitive substring;
/// process matching goes through `normalize_process_name`.
pub fn window_matches(
    title: &str,
    process: Option<&str>,
    want_title: Option<&str>,
    want_process: Option<&str>,
) -> bool {
    if let Some(w) = want_title {
        if !title.to_lowercase().contains(&w.to_lowercase()) {
            return false;
        }
    }
    if let Some(w) = want_process {
        match process {
            Some(p) if normalize_process_name(p) == normalize_process_name(w) => {}
            _ => return false,
        }
    }
    true
}

/// Mean absolute per-byte difference between two sampled frames.
/// Frames of different lengths are treated as maximally different.
pub fn mean_abs_diff(a: &[u8], b: &[u8]) -> f64 {
    if a.len() != b.len() {
        return f64::MAX;
    }
    if a.is_empty() {
        return 0.0;
    }
    let sum: u64 = a
        .iter()
        .zip(b.iter())
        .map(|(x, y)| (*x as i64 - *y as i64).unsigned_abs())
        .sum();
    sum as f64 / a.len() as f64
}

/// Sample an RGBA image down to RGB bytes at a stride that keeps
/// at most roughly 320 sampled columns and rows, for cheap
/// frame comparison.
pub fn downsample_rgba(img: &image::RgbaImage) -> Vec<u8> {
    let (w, h) = (img.width(), img.height());
    let step_x = (w / 320).max(1);
    let step_y = (h / 320).max(1);
    let raw = img.as_raw();
    let mut out = Vec::new();
    let mut y = 0;
    while y < h {
        let mut x = 0;
        while x < w {
            let i = ((y * w + x) * 4) as usize;
            out.extend_from_slice(&raw[i..i + 3]);
            x += step_x;
        }
        y += step_y;
    }
    out
}

/// Snapshot of running processes as (pid, exe name) via the
/// ToolHelp snapshot API. Empty on any API failure.
pub fn enum_processes() -> Vec<(u32, String)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut out = Vec::new();
    unsafe {
        let snap = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(s) => s,
            Err(_) => return out,
        };
        let mut entry = PROCESSENTRY32W::default();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        let mut r = Process32FirstW(snap, &mut entry);
        while r.is_ok() {
            let end = entry
                .szExeFile
                .iter()
                .position(|c| *c == 0)
                .unwrap_or(entry.szExeFile.len());
            out.push((
                entry.th32ProcessID,
                String::from_utf16_lossy(&entry.szExeFile[..end]),
            ));
            r = Process32NextW(snap, &mut entry);
        }
        let _ = CloseHandle(snap);
    }
    out
}

/// True when any element name or automation id in a UIA snapshot
/// tree of `hwnd` contains `query` (case-insensitive), or when a
/// text/value-pattern candidate element's text contains it.
pub fn uia_contains(hwnd: isize, query: &str) -> bool {
    let Ok(s) = crate::uia::list_elements(hwnd, 8, 500, true) else {
        return false;
    };
    let Ok(v) = serde_json::from_str::<Value>(&s) else {
        return false;
    };
    let q = query.to_lowercase();
    if tree_name_contains(&v, &q) {
        return true;
    }
    for r in candidate_refs(&v).iter().take(12) {
        if let Ok((t, _)) = crate::uia::get_element_text(r, false) {
            if t.to_lowercase().contains(&q) {
                return true;
            }
        }
    }
    false
}

fn tree_name_contains(v: &Value, q: &str) -> bool {
    match v {
        Value::Object(m) => {
            for k in ["name", "automation_id"] {
                if let Some(s) = m.get(k).and_then(|x| x.as_str()) {
                    if s.to_lowercase().contains(q) {
                        return true;
                    }
                }
            }
            m.values().any(|x| tree_name_contains(x, q))
        }
        Value::Array(a) => a.iter().any(|x| tree_name_contains(x, q)),
        _ => false,
    }
}

/// Refs of elements whose text is worth reading directly:
/// text/value pattern carriers and Edit/Document controls.
fn candidate_refs(v: &Value) -> Vec<String> {
    fn collect(v: &Value, out: &mut Vec<String>) {
        match v {
            Value::Object(m) => {
                let pats = m.get("patterns").and_then(|p| p.as_array());
                let has_text_pat = pats
                    .map(|p| p.iter().any(|x| matches!(x.as_str(), Some("text") | Some("value"))))
                    .unwrap_or(false);
                let ct = m.get("control_type").and_then(|x| x.as_str()).unwrap_or("");
                if has_text_pat || ct == "Edit" || ct == "Document" {
                    if let Some(r) = m.get("ref").and_then(|x| x.as_str()) {
                        out.push(r.to_string());
                    }
                }
                for x in m.values() {
                    collect(x, out);
                }
            }
            Value::Array(a) => {
                for x in a {
                    collect(x, out);
                }
            }
            _ => {}
        }
    }
    let mut out = Vec::new();
    collect(v, &mut out);
    out
}

/// Crop `img` (whose top-left sits at real-pixel origin
/// `(ox, oy)`) to a real-pixel region {x,y,width,height}.
/// Returns the crop plus its offset inside `img`, or None when
/// the region is empty or outside the image.
pub fn crop_real_region(
    img: &image::RgbaImage,
    ox: i32,
    oy: i32,
    region: &Map<String, Value>,
) -> Option<(image::RgbaImage, i32, i32)> {
    let ri = |k: &str, d: i64| region.get(k).and_then(|v| v.as_i64()).unwrap_or(d);
    let rx = ri("x", ox as i64);
    let ry = ri("y", oy as i64);
    let rw = ri("width", 0).max(0);
    let rh = ri("height", 0).max(0);
    let ix = (rx - ox as i64).clamp(0, img.width() as i64);
    let iy = (ry - oy as i64).clamp(0, img.height() as i64);
    let iw = rw.min(img.width() as i64 - ix).max(0);
    let ih = rh.min(img.height() as i64 - iy).max(0);
    if iw <= 0 || ih <= 0 {
        return None;
    }
    let crop = image::imageops::crop_imm(img, ix as u32, iy as u32, iw as u32, ih as u32).to_image();
    Some((crop, ix as i32, iy as i32))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::Arc;

    #[test]
    fn poll_satisfies_immediately() {
        let (outcome, stats) = poll_until(
            Duration::from_secs(5),
            Duration::from_millis(1),
            &|| false,
            || Some(42),
        );
        assert!(matches!(outcome, WaitOutcome::Satisfied(42)));
        assert_eq!(stats.polls, 1);
    }

    #[test]
    fn poll_satisfies_after_retries() {
        let n = Arc::new(AtomicU32::new(0));
        let n2 = n.clone();
        let (outcome, stats) = poll_until(
            Duration::from_secs(5),
            Duration::from_millis(1),
            &|| false,
            move || {
                let c = n2.fetch_add(1, Ordering::SeqCst);
                if c >= 2 { Some(c) } else { None }
            },
        );
        assert!(matches!(outcome, WaitOutcome::Satisfied(2)));
        assert_eq!(stats.polls, 3);
    }

    #[test]
    fn poll_times_out() {
        let (outcome, stats) = poll_until(
            Duration::from_millis(25),
            Duration::from_millis(5),
            &|| false,
            || None::<u32>,
        );
        assert!(matches!(outcome, WaitOutcome::Timeout));
        assert!(stats.polls >= 2);
    }

    #[test]
    fn poll_honors_cancellation() {
        let flag = Arc::new(AtomicBool::new(false));
        let f2 = flag.clone();
        let count = Arc::new(AtomicU32::new(0));
        let c2 = count.clone();
        let (outcome, stats) = poll_until(
            Duration::from_secs(30),
            Duration::from_millis(1),
            &move || flag.load(Ordering::SeqCst),
            move || {
                if c2.fetch_add(1, Ordering::SeqCst) >= 1 {
                    f2.store(true, Ordering::SeqCst);
                }
                None::<u32>
            },
        );
        assert!(matches!(outcome, WaitOutcome::Cancelled));
        assert_eq!(stats.polls, 2);
    }

    #[test]
    fn normalize_process_names() {
        assert_eq!(normalize_process_name("Notepad.EXE"), "notepad");
        assert_eq!(normalize_process_name("C:\\Windows\\System32\\notepad.exe"), "notepad");
        assert_eq!(normalize_process_name("animachina"), "animachina");
        assert_eq!(normalize_process_name("/usr/bin/Code"), "code");
    }

    #[test]
    fn window_match_rules() {
        assert!(window_matches("Settings - App", Some("app.exe"), Some("settings"), None));
        assert!(window_matches("Other", Some("C:\\x\\app.exe"), None, Some("app")));
        assert!(window_matches("Other", Some("app.exe"), Some("other"), Some("APP.EXE")));
        assert!(!window_matches("Other", Some("app.exe"), Some("missing"), None));
        assert!(!window_matches("Other", Some("app.exe"), None, Some("different")));
        assert!(!window_matches("Other", None, None, Some("app")));
        assert!(window_matches("Anything", None, None, None));
    }

    #[test]
    fn diff_rules() {
        assert_eq!(mean_abs_diff(&[1, 2, 3], &[1, 2, 3]), 0.0);
        assert_eq!(mean_abs_diff(&[], &[]), 0.0);
        assert_eq!(mean_abs_diff(&[0, 0], &[255, 255]), 255.0);
        assert_eq!(mean_abs_diff(&[0], &[0, 0]), f64::MAX);
    }

    #[test]
    fn downsample_reduces_large_frames() {
        let small = image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255]));
        assert_eq!(downsample_rgba(&small).len(), 8 * 8 * 3);
        let big = image::RgbaImage::from_pixel(640, 480, image::Rgba([0, 0, 0, 255]));
        let ds = downsample_rgba(&big);
        assert_eq!(ds.len(), 320 * 480 * 3);
        assert_eq!(mean_abs_diff(&ds, &ds), 0.0);
    }

    #[test]
    fn tree_name_search_matches_nested_names() {
        let v = serde_json::json!({"tree": {"name": "root", "children": [{"name": "Save As"}]}});
        assert!(tree_name_contains(&v, "save as"));
        assert!(!tree_name_contains(&v, "missing"));
    }

    #[test]
    fn candidate_refs_pick_text_carriers_only() {
        let v = serde_json::json!({"tree": [
            {"ref": "uia:1:1", "control_type": "Button", "patterns": ["invoke"]},
            {"ref": "uia:1:2", "control_type": "Document", "patterns": ["text"]},
            {"ref": "uia:1:3", "control_type": "Edit", "patterns": []},
            {"ref": "uia:1:4", "control_type": "Text", "patterns": ["value"]}
        ]});
        assert_eq!(candidate_refs(&v), vec!["uia:1:2", "uia:1:3", "uia:1:4"]);
    }
    #[test]
    fn crop_region_maps_real_pixels() {
        let img = image::RgbaImage::from_pixel(100, 80, image::Rgba([0, 0, 0, 255]));
        let region: Map<String, Value> = serde_json::json!({
            "x": 1010, "y": 590, "width": 20, "height": 10
        })
        .as_object()
        .unwrap()
        .clone();
        let (crop, cx, cy) = crop_real_region(&img, 1000, 580, &region).unwrap();
        assert_eq!((crop.width(), crop.height()), (20, 10));
        assert_eq!((cx, cy), (10, 10));
        let outside: Map<String, Value> = serde_json::json!({
            "x": 5000, "y": 5000, "width": 10, "height": 10
        })
        .as_object()
        .unwrap()
        .clone();
        assert!(crop_real_region(&img, 1000, 580, &outside).is_none());
    }
}