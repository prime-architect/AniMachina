//! Oversized tool-result trimming (Addendum 2 D2 as revised by
//! the follow-up design): a built-in deterministic server feature,
//! not a model slot. Results over the configured character
//! threshold are trimmed before returning, the trimmed form is
//! marked, and the raw text stays retrievable by `result_id`
//! through `fetch_raw_result` for the capture retention window.
//! An optional setting routes trimming through the vision slot
//! instead (see server.rs `trim_one`); the pure functions here
//! are the deterministic default and its fallback.
use serde_json::Value;

/// Keep the first `head` and last `tail` characters with an
/// elision marker between. Char-safe.
pub fn elide_middle(text: &str, head: usize, tail: usize) -> String {
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= head + tail {
        return text.to_string();
    }
    let dropped = chars.len() - head - tail;
    let head_s: String = chars.iter().take(head).collect();
    let tail_s: String = chars.iter().skip(chars.len() - tail).collect();
    format!("{head_s}\n[... {dropped} chars trimmed ...]\n{tail_s}")
}

/// Trim plain (non-JSON) text: many-line output keeps its head
/// and tail lines; a single long line elides in the middle.
pub fn trim_plain_text(text: &str, threshold: usize) -> String {
    if text.chars().count() <= threshold {
        return text.to_string();
    }
    let lines: Vec<&str> = text.lines().collect();
    if lines.len() > 120 {
        let dropped = lines.len() - 120;
        let mut out = String::new();
        for l in &lines[..80] {
            out.push_str(l);
            out.push('\n');
        }
        out.push_str(&format!("[... {dropped} lines trimmed ...]\n"));
        out.extend(lines[lines.len() - 40..].iter().map(|l| l.to_string() + "\n"));
        out
    } else {
        elide_middle(text, threshold * 3 / 5, threshold * 2 / 5)
    }
}

/// Recursively trim a JSON value: over-long strings elide in the
/// middle, arrays cap at 80 items with a marker object appended.
/// Returns whether anything changed. Pure.
pub fn trim_json_value(v: &mut Value, threshold: usize) -> bool {
    match v {
        Value::String(s) => {
            if s.chars().count() > threshold {
                *s = elide_middle(s, threshold * 3 / 5, threshold * 2 / 5);
                true
            } else {
                false
            }
        }
        Value::Array(a) => {
            let mut changed = false;
            for item in a.iter_mut() {
                changed |= trim_json_value(item, threshold);
            }
            if a.len() > 80 {
                let dropped = a.len() - 80;
                a.truncate(80);
                a.push(serde_json::json!({"trimmed_items": dropped}));
                changed = true;
            }
            changed
        }
        Value::Object(m) => {
            let mut changed = false;
            for val in m.values_mut() {
                changed |= trim_json_value(val, threshold);
            }
            changed
        }
        _ => false,
    }
}

/// Trim one result text block (JSON-aware, plain-text fallback).
/// Returns the trimmed form without any marking; callers mark it
/// via `mark_trimmed` once the raw text is stored.
pub fn trim_block(text: &str, threshold: usize) -> String {
    if let Ok(mut v) = serde_json::from_str::<Value>(text) {
        if trim_json_value(&mut v, threshold) {
            return v.to_string();
        }
        return text.to_string();
    }
    trim_plain_text(text, threshold)
}

/// Mark a trimmed block so clients can see trimming happened and
/// retrieve the raw text: JSON objects gain trimmed/result_id/
/// raw_chars/trim_source keys, JSON arrays gain a marker object,
/// plain text gains a trailing marker line.
pub fn mark_trimmed(trimmed: &str, raw: &str, result_id: &str, source: &str) -> String {
    let raw_chars = raw.chars().count();
    if let Ok(mut v) = serde_json::from_str::<Value>(trimmed) {
        match &mut v {
            Value::Object(m) => {
                m.insert("trimmed".to_string(), Value::Bool(true));
                m.insert("result_id".to_string(), Value::String(result_id.to_string()));
                m.insert("raw_chars".to_string(), Value::from(raw_chars));
                m.insert("trim_source".to_string(), Value::String(source.to_string()));
                return v.to_string();
            }
            Value::Array(a) => {
                a.push(serde_json::json!({
                    "trimmed": true,
                    "result_id": result_id,
                    "raw_chars": raw_chars,
                    "trim_source": source,
                }));
                return v.to_string();
            }
            _ => {}
        }
    }
    format!(
        "{trimmed}\n[trimmed ({source}): {raw_chars} chars -> {} chars, result_id={result_id}; call fetch_raw_result for the raw text]",
        trimmed.chars().count()
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn elide_middle_cases() {
        let s = "a".repeat(100);
        let out = elide_middle(&s, 10, 10);
        assert!(out.starts_with(&"a".repeat(10)));
        assert!(out.contains("80 chars trimmed"));
        assert!(out.ends_with(&"a".repeat(10)));
        assert_eq!(elide_middle("short", 10, 10), "short");
    }

    #[test]
    fn trim_plain_lines_cases() {
        let text: Vec<String> = (0..300).map(|i| format!("line {i}")).collect();
        let joined = text.join("\n");
        let out = trim_plain_text(&joined, 100);
        assert!(out.starts_with("line 0\n"), "head kept: {}", &out[..40.min(out.len())]);
        assert!(out.contains("180 lines trimmed"));
        assert!(out.trim_end().ends_with("line 299"), "tail kept");
        // Under threshold: unchanged.
        assert_eq!(trim_plain_text("hello", 100), "hello");
    }

    #[test]
    fn trim_json_cases() {
        let mut v: Value = serde_json::json!({
            "stdout": "x".repeat(5000),
            "items": (0..200).collect::<Vec<_>>(),
            "keep": "yes",
        });
        assert!(trim_json_value(&mut v, 1000));
        assert_eq!(v["keep"], "yes");
        assert!(v["stdout"].as_str().unwrap().chars().count() < 1500);
        let items = v["items"].as_array().unwrap();
        assert_eq!(items.len(), 81);
        assert_eq!(items[80]["trimmed_items"], 120);
    }

    #[test]
    fn mark_trimmed_cases() {
        let obj = mark_trimmed("{\"a\":1}", "{\"a\":1,\"b\":\"raw\"}", "raw-1", "deterministic");
        let v: Value = serde_json::from_str(&obj).unwrap();
        assert_eq!(v["trimmed"], true);
        assert_eq!(v["result_id"], "raw-1");
        assert_eq!(v["trim_source"], "deterministic");
        let arr = mark_trimmed("[1,2]", "[1,2,3]", "raw-2", "vision");
        let v: Value = serde_json::from_str(&arr).unwrap();
        assert_eq!(v.as_array().unwrap().len(), 3);
        assert_eq!(v[2]["result_id"], "raw-2");
        let plain = mark_trimmed("hello", "hello world raw", "raw-3", "deterministic");
        assert!(plain.contains("result_id=raw-3"), "{plain}");
        assert!(plain.starts_with("hello\n[trimmed (deterministic)"), "{plain}");
    }
}
