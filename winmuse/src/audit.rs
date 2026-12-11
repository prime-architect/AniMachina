//! Append-only audit log: one JSONL line per tool call at
//! `%LOCALAPPDATA%\winmuse\audit.jsonl` (never in temp — an audit
//! trail Disk Cleanup can erase is not an audit trail).
//!
//! `type_text` and `set_element_value` are logged as length + a
//! short SHA-256 prefix, never the raw text. Screenshots are logged
//! as calls, never stored.

use std::io::Write;
use std::path::PathBuf;

use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};

/// Current UTC time as ISO 8601 with milliseconds,
/// e.g. 2026-11-26T15:04:05.123Z. (Civil-from-days after
/// Howard Hinnant's algorithm; no date crate needed.)
pub fn now_iso8601() -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap_or_default();
    let secs = now.as_secs() as i64;
    let ms = now.subsec_millis();
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (hh, mm, ss) = (rem / 3600, (rem % 3600) / 60, rem % 60);
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let mut y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    if m <= 2 {
        y += 1;
    }
    format!("{y:04}-{m:02}-{d:02}T{hh:02}:{mm:02}:{ss:02}.{ms:03}Z")
}

/// The argument summary written to the log. Everything is logged as
/// given (coordinates, key combos, paths) except text-bearing
/// arguments — typed text, element values, exec/shell commands,
/// clipboard text, file payloads, OCR queries — which are reduced
/// to a character count and a SHA-256 prefix, never raw text.
/// Element/clipboard text read back is a tool *result*, never an
/// argument, so it never lands here.
pub fn summarize_args(tool: &str, args: Option<&Map<String, Value>>) -> Value {
    // (tool, argument key) pairs whose raw text must never be logged.
    let redact: Option<(&str, &str)> = match tool {
        "type_text" => Some(("text", "text")),
        "paste_text" => Some(("text", "text")),
        "set_element_value" => Some(("value", "value")),
        "exec" => Some(("command", "command")),
        "shell_send" => Some(("input", "input")),
        "clipboard_set" => Some(("text", "text")),
        "write_file" => Some(("data", "data")),
        "find_text" => Some(("text", "text")),
        "wait_for_text" => Some(("text", "text")),
        _ => None,
    };
    if let Some((key, label)) = redact {
        let text = args
            .and_then(|a| a.get(key))
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let digest = Sha256::digest(text.as_bytes());
        let prefix: String = digest.iter().take(4).map(|b| format!("{b:02x}")).collect();
        let mut summary = json!({label: {"chars": text.chars().count(), "sha256_8": prefix}});
        // Keep the non-secret context (which element/file/session).
        for keep in ["ref", "path", "offset", "name", "shell", "timeout_s", "confirm_protected", "recursive"] {
            if let Some(v) = args.and_then(|a| a.get(keep)) {
                summary[keep] = v.clone();
            }
        }
        return summary;
    }
    match args {
        Some(a) => Value::Object(a.clone()),
        None => json!({}),
    }
}

/// Frame file references recorded on an action entry (A4): the
/// before/after JPEG pair stored next to the log.
#[derive(Clone, Debug)]
pub struct FrameRefs {
    pub seq: u64,
    pub before: String,
    pub after: String,
}

/// Append one line. Failures are swallowed: the audit log must
/// never break the tool call it records.
pub fn log(path: &PathBuf, tool: &str, profile: &str, decision: &str, args: &Value) {
    log_full(path, tool, profile, decision, args, None, false);
}

/// Append one line with optional frame references and the result
/// error flag (A4). Failures are swallowed, as in `log`.
pub fn log_full(
    path: &PathBuf,
    tool: &str,
    profile: &str,
    decision: &str,
    args: &Value,
    frames: Option<&FrameRefs>,
    error: bool,
 ) {
    let mut entry = json!({
        "ts": now_iso8601(),
        "tool": tool,
        "profile": profile,
        "decision": decision,
        "args": args,
    });
    if error {
        entry["error"] = json!(true);
    }
    if let Some(fr) = frames {
        entry["frames"] = json!({
            "seq": fr.seq,
            "before": fr.before,
            "after": fr.after,
        });
    }
    let line = entry.to_string();
    if let Some(parent) = path.parent() {
        let _ = std::fs::create_dir_all(parent);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "{line}");
    }
}

/// Directory holding frame JPEGs: audit-frames/ next to the log.
pub fn frames_dir(log_path: &PathBuf) -> PathBuf {
    let parent = log_path.parent().unwrap_or_else(|| std::path::Path::new("."));
    parent.join("audit-frames")
}

/// Downscale an RGBA frame to at most `max_w` pixels wide and
/// JPEG-encode it. Returns None on encode failure.
pub fn encode_frame_jpeg(img: &image::RgbaImage, max_w: u32) -> Option<Vec<u8>> {
    let img = if img.width() > max_w {
        let h = ((img.height() as u64 * max_w as u64) / img.width() as u64).max(1) as u32;
        image::imageops::resize(img, max_w, h, image::imageops::FilterType::Lanczos3)
    } else {
        img.clone()
    };
    let dynimg = image::DynamicImage::ImageRgba8(img);
    let mut buf = Vec::new();
    dynimg
        .write_to(&mut std::io::Cursor::new(&mut buf), image::ImageFormat::Jpeg)
        .ok()?;
    Some(buf)
}

/// Retention cap (A4): keep only the newest `max_entries` frame
/// pairs in `dir`; delete both files of older pairs.
pub fn prune_frames(dir: &std::path::Path, max_entries: usize) {
    let Ok(rd) = std::fs::read_dir(dir) else { return };
    let mut stems: Vec<String> = Vec::new();
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        if let Some(stem) = name
            .strip_suffix("-before.jpg")
            .or_else(|| name.strip_suffix("-after.jpg"))
        {
            if !stems.iter().any(|s| s == stem) {
                stems.push(stem.to_string());
            }
        }
    }
    stems.sort();
    let excess = stems.len().saturating_sub(max_entries);
    for stem in stems.iter().take(excess) {
        let _ = std::fs::remove_file(dir.join(format!("{stem}-before.jpg")));
        let _ = std::fs::remove_file(dir.join(format!("{stem}-after.jpg")));
    }
}

pub fn html_escape(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            _ => out.push(c),
        }
    }
    out
}

/// Render the audit log as a single self-contained HTML replay
/// (A4): frames inlined as base64 JPEGs. Writes `<out_name>` next
/// to the log and returns (path, entries rendered, frames inlined).
/// Only the newest `limit` entries are rendered.
pub fn export_html(
    log_path: &PathBuf,
    limit: usize,
    out_name: &str,
 ) -> Result<(PathBuf, usize, usize), String> {
    let text = std::fs::read_to_string(log_path)
        .map_err(|e| format!("cannot read audit log {}: {e}", log_path.display()))?;
    let mut entries: Vec<Value> = text
        .lines()
        .filter_map(|l| serde_json::from_str(l).ok())
        .collect();
    let total = entries.len();
    if entries.len() > limit {
        entries = entries.split_off(entries.len() - limit);
    }
    let base = total - entries.len();
    let dir = frames_dir(log_path);
    let mut frames_included = 0usize;
    let mut rows = String::new();
    for (i, e) in entries.iter().enumerate() {
        let ts = e.get("ts").and_then(|v| v.as_str()).unwrap_or("");
        let tool = e.get("tool").and_then(|v| v.as_str()).unwrap_or("");
        let decision = e.get("decision").and_then(|v| v.as_str()).unwrap_or("");
        let err_mark = if e.get("error").and_then(|v| v.as_bool()).unwrap_or(false) {
            " (error)"
        } else {
            ""
        };
        let args = e.get("args").map(|v| v.to_string()).unwrap_or_default();
        let mut pair = String::new();
        if let Some(fr) = e.get("frames") {
            for (label, key) in [("Before", "before"), ("After", "after")] {
                match fr.get(key).and_then(|v| v.as_str()) {
                    Some(name) => match std::fs::read(dir.join(name)) {
                        Ok(bytes) => {
                            frames_included += 1;
                            let b64 = base64::Engine::encode(
                                &base64::engine::general_purpose::STANDARD,
                                &bytes,
                            );
                            pair.push_str(&format!(
                                "<figure><figcaption>{label}</figcaption><img alt=\"{label} frame\" src=\"data:image/jpeg;base64,{b64}\"></figure>"
                            ));
                        }
                        Err(_) => pair.push_str(&format!(
                            "<figure><figcaption>{label}</figcaption><p class=\"missing\">frame file missing (pruned)</p></figure>"
                        )),
                    },
                    None => {}
                }
            }
        }
        rows.push_str(&format!(
            "<section><h2>#{} {} - {} <span class=\"dec\">{}{}</span></h2><p class=\"args\">{}</p><div class=\"pair\">{}</div></section>",
            base + i + 1,
            html_escape(ts),
            html_escape(tool),
            html_escape(decision),
            err_mark,
            html_escape(&args),
            pair
        ));
    }
    let head = r#"<!DOCTYPE html>
<html><head><meta charset="utf-8"><title>winmuse audit replay</title>
<style>body{font-family:system-ui,sans-serif;margin:2rem;background:#0b1220;color:#e5e7eb}section{border-top:1px solid #334155;padding:1rem 0}h2{font-size:1rem}.dec{color:#93c5fd}.args{font-family:ui-monospace,monospace;font-size:.8rem;color:#9ca3af;word-break:break-all}.pair{display:flex;gap:1rem;flex-wrap:wrap}figure{margin:0}figcaption{font-size:.8rem;color:#9ca3af}img{max-width:480px;border:1px solid #334155}.missing{color:#f87171}</style>
</head><body><h1>winmuse audit replay</h1>"#;
    let html = format!("{head}{rows}</body></html>");
    let parent = log_path.parent().unwrap_or_else(|| std::path::Path::new("."));
    let out = parent.join(out_name);
    if let Some(p) = out.parent() {
        let _ = std::fs::create_dir_all(p);
    }
    std::fs::write(&out, html).map_err(|e| format!("cannot write {}: {e}", out.display()))?;
    Ok((out, entries.len(), frames_included))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir()
            .join(format!("winmuse-audit-test-{}-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn prune_keeps_newest_pairs() {
        let dir = temp_dir("prune");
        for i in 0..5 {
            std::fs::write(dir.join(format!("000000{i}-before.jpg")), b"x").unwrap();
            std::fs::write(dir.join(format!("000000{i}-after.jpg")), b"x").unwrap();
        }
        prune_frames(&dir, 2);
        let mut names: Vec<String> = std::fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .map(|e| e.file_name().to_string_lossy().to_string())
            .collect();
        names.sort();
        assert_eq!(
            names,
            vec![
                "0000003-after.jpg",
                "0000003-before.jpg",
                "0000004-after.jpg",
                "0000004-before.jpg",
            ]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn encode_frame_downscales_and_marks_jpeg() {
        let img = image::RgbaImage::from_pixel(1000, 10, image::Rgba([200, 30, 30, 255]));
        let jpg = encode_frame_jpeg(&img, 480).expect("jpeg encode");
        assert!(jpg.starts_with(&[0xFF, 0xD8, 0xFF]));
        let back = image::load_from_memory(&jpg).expect("jpeg decode");
        assert_eq!(back.width(), 480);
    }

    #[test]
    fn log_full_records_frames_and_error() {
        let dir = temp_dir("log");
        let path = dir.join("audit.jsonl");
        let fr = FrameRefs {
            seq: 7,
            before: "0000007-before.jpg".to_string(),
            after: "0000007-after.jpg".to_string(),
        };
        log_full(&path, "click", "full", "ok", &json!({"x": 1}), Some(&fr), true);
        let text = std::fs::read_to_string(&path).unwrap();
        let v: Value = serde_json::from_str(text.lines().next().unwrap()).unwrap();
        assert_eq!(v["frames"]["seq"], 7);
        assert_eq!(v["frames"]["before"], "0000007-before.jpg");
        assert_eq!(v["error"], true);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn html_escape_covers_specials() {
        assert_eq!(html_escape("<a>&\"x\""), "&lt;a&gt;&amp;&quot;x&quot;");
    }

    #[test]
    fn export_inlines_frames() {
        let dir = temp_dir("export");
        let log_path = dir.join("audit.jsonl");
        let fdir = frames_dir(&log_path);
        std::fs::create_dir_all(&fdir).unwrap();
        let img = image::RgbaImage::from_pixel(8, 8, image::Rgba([10, 20, 30, 255]));
        let jpg = encode_frame_jpeg(&img, 480).unwrap();
        std::fs::write(fdir.join("0000001-before.jpg"), &jpg).unwrap();
        std::fs::write(fdir.join("0000001-after.jpg"), &jpg).unwrap();
        let fr = FrameRefs {
            seq: 1,
            before: "0000001-before.jpg".to_string(),
            after: "0000001-after.jpg".to_string(),
        };
        log_full(&log_path, "click", "full", "ok", &json!({"x": 1}), Some(&fr), false);
        log(&log_path, "screenshot", "full", "ok", &json!({}));
        let (out, entries, frames) = export_html(&log_path, 10, "audit-export.html").unwrap();
        assert_eq!(entries, 2);
        assert_eq!(frames, 2);
        let html = std::fs::read_to_string(&out).unwrap();
        assert!(html.contains("data:image/jpeg;base64,"));
        assert!(html.contains("click"));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
