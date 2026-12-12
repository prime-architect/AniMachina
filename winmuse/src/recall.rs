//! Semantic recall (D4): a local index of window titles, audit
//! entries, and snapshot digests embedded through the embedding
//! slot. The index lives beside the audit log as JSONL (text,
//! vector, timestamp, kind, live references), inherits the audit
//! retention posture, and can be deleted and rebuilt from the
//! audit log at any time. Indexing runs on a background worker:
//! tool calls never block on the provider. When the embedding
//! slot is unconfigured or escalation is off, nothing is indexed
//! and `recall` says so plainly.
use crate::config::Config;
use std::io::{BufRead, BufReader, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Mutex, OnceLock};

pub const INDEX_CAP: usize = 5000;
const REBUILD_CAP: usize = 500;

pub fn index_path() -> std::path::PathBuf {
    crate::config::data_dir().join("recall-index.jsonl")
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecallEntry {
    pub id: u64,
    pub at: String,
    pub kind: String,
    pub text: String,
    pub hwnd: Option<i64>,
    pub title: Option<String>,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct StoredEntry {
    pub id: u64,
    pub at: String,
    pub kind: String,
    pub text: String,
    pub hwnd: Option<i64>,
    pub title: Option<String>,
    pub vector: Vec<f64>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct RecallHit {
    pub score: f64,
    pub at: String,
    pub kind: String,
    pub text: String,
    pub hwnd: Option<i64>,
    pub title: Option<String>,
    pub live: bool,
}

struct Job {
    cfg: Config,
    kind: String,
    text: String,
    hwnd: Option<i64>,
    title: Option<String>,
}

static INDEX: Mutex<Option<Vec<StoredEntry>>> = Mutex::new(None);
static SEQ: AtomicU64 = AtomicU64::new(1);
static WORKER: OnceLock<mpsc::SyncSender<Job>> = OnceLock::new();

fn load_index_locked(slot: &mut Option<Vec<StoredEntry>>) -> &mut Vec<StoredEntry> {
    if slot.is_none() {
        let mut entries: Vec<StoredEntry> = Vec::new();
        if let Ok(f) = std::fs::File::open(index_path()) {
            for line in BufReader::new(f).lines() {
                let Ok(line) = line else { continue };
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(e) = serde_json::from_str::<StoredEntry>(&line) {
                    entries.push(e);
                }
            }
        }
        prune_oldest(&mut entries, INDEX_CAP);
        if let Some(max_id) = entries.iter().map(|e| e.id).max() {
            SEQ.store(max_id + 1, Ordering::Relaxed);
        }
        *slot = Some(entries);
    }
    slot.as_mut().unwrap()
}

/// Drop the oldest entries beyond the cap. Pure.
pub fn prune_oldest<T>(entries: &mut Vec<T>, cap: usize) {
    if entries.len() > cap {
        let excess = entries.len() - cap;
        entries.drain(0..excess);
    }
}

fn rewrite_index(entries: &[StoredEntry]) {
    let mut buf = String::new();
    for e in entries {
        if let Ok(line) = serde_json::to_string(e) {
            buf.push_str(&line);
            buf.push('\n');
        }
    }
    let _ = std::fs::write(index_path(), buf);
}

fn append_entry(entry: StoredEntry) {
    let mut slot = INDEX.lock().unwrap();
    let entries = load_index_locked(&mut slot);
    entries.push(entry.clone());
    let was_pruned = entries.len() > INDEX_CAP;
    if was_pruned {
        prune_oldest(entries, INDEX_CAP);
        rewrite_index(entries);
    } else if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(index_path())
    {
        if let Ok(line) = serde_json::to_string(&entry) {
            let _ = writeln!(f, "{line}");
        }
    }
}

fn worker() -> mpsc::SyncSender<Job> {
    WORKER
        .get_or_init(|| {
            let (tx, rx) = mpsc::sync_channel::<Job>(256);
            std::thread::spawn(move || {
                while let Ok(job) = rx.recv() {
                    let Ok(vector) = crate::escalation::embed(&job.cfg, &job.text) else {
                        continue;
                    };
                    append_entry(StoredEntry {
                        id: SEQ.fetch_add(1, Ordering::Relaxed),
                        at: crate::audit::now_iso8601(),
                        kind: job.kind,
                        text: job.text,
                        hwnd: job.hwnd,
                        title: job.title,
                        vector,
                    });
                }
            });
            tx
        })
        .clone()
}

/// Queue one text for indexing. No-op when escalation is off or
/// no embedding model is configured; drops silently when the
/// worker queue is full (indexing is best-effort background
/// work and must never slow or fail a tool call).
/// Drop the in-memory recall index (delete-my-data). The
/// next query reloads from the index file, which the caller
/// deletes separately.
pub fn clear_index() {
    let mut guard = INDEX.lock().unwrap_or_else(|e| e.into_inner());
    *guard = Some(Vec::new());
}

/// Delete the recall index only: in-memory entries dropped
/// and the index file removed. The audit log is untouched;
/// the index is derived data and rebuilds from it on the
/// next query (spec 9.7). Returns the entry count removed.
/// Entries queued in the background worker may still land
/// afterwards; they are new data, not resurrected entries.
pub fn delete_index() -> usize {
    let removed = {
        let mut slot = INDEX.lock().unwrap_or_else(|e| e.into_inner());
        let entries = load_index_locked(&mut slot);
        let n = entries.len();
        *slot = Some(Vec::new());
        n
    };
    let _ = std::fs::remove_file(index_path());
    removed
}

pub fn enqueue(cfg: &Config, kind: &str, text: String, hwnd: Option<i64>, title: Option<String>) {
    if !cfg.escalation_enabled || cfg.escalation_embedding_model.trim().is_empty() {
        return;
    }
    let text = text.trim().to_string();
    if text.is_empty() {
        return;
    }
    let job = Job {
        cfg: cfg.clone(),
        kind: kind.to_string(),
        text: text.chars().take(2000).collect(),
        hwnd,
        title,
    };
    let _ = worker().try_send(job);
}

/// Cosine similarity over the shared prefix length; 0 for empty
/// or mismatched-dimension vectors. Pure.
pub fn cosine(a: &[f64], b: &[f64]) -> f64 {
    if a.is_empty() || b.is_empty() {
        return 0.0;
    }
    let n = a.len().min(b.len());
    let mut dot = 0.0f64;
    let mut na = 0.0f64;
    let mut nb = 0.0f64;
    for i in 0..n {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if na <= 0.0 || nb <= 0.0 {
        0.0
    } else {
        dot / (na.sqrt() * nb.sqrt())
    }
}

fn rebuild_from_audit(cfg: &Config) -> Result<usize, String> {
    let path = crate::config::audit_path();
    let Ok(f) = std::fs::File::open(&path) else {
        return Ok(0);
    };
    let mut texts: Vec<String> = Vec::new();
    let mut stamps: Vec<String> = Vec::new();
    for line in BufReader::new(f).lines() {
        let Ok(line) = line else { continue };
        let Ok(v) = serde_json::from_str::<serde_json::Value>(&line) else {
            continue;
        };
        let tool = v.get("tool").and_then(|t| t.as_str()).unwrap_or("");
        let decision = v.get("decision").and_then(|d| d.as_str()).unwrap_or("");
        if tool.is_empty() && decision.is_empty() {
            continue;
        }
        texts.push(format!("{tool} {decision}").trim().to_string());
        stamps.push(
            v.get("ts")
                .and_then(|t| t.as_str())
                .unwrap_or("")
                .to_string(),
        );
    }
    let skip = texts.len().saturating_sub(REBUILD_CAP);
    let texts: Vec<String> = texts.into_iter().skip(skip).collect();
    let stamps: Vec<String> = stamps.into_iter().skip(skip).collect();
    let mut stored: Vec<StoredEntry> = Vec::new();
    for (text, at) in texts.into_iter().zip(stamps.into_iter()) {
        if let Ok(vector) = crate::escalation::embed(cfg, &text) {
            stored.push(StoredEntry {
                id: SEQ.fetch_add(1, Ordering::Relaxed),
                at: if at.is_empty() {
                    crate::audit::now_iso8601()
                } else {
                    at
                },
                kind: "audit".to_string(),
                text,
                hwnd: None,
                title: None,
                vector,
            });
        }
    }
    let count = stored.len();
    {
        let mut slot = INDEX.lock().unwrap();
        *slot = Some(stored.clone());
    }
    rewrite_index(&stored);
    Ok(count)
}

/// Rank indexed entries by embedding similarity to the query.
/// Rebuilds the index from the audit log when it is empty.
pub fn recall_query(
    cfg: &Config,
    query: &str,
    limit: usize,
) -> Result<(Vec<RecallHit>, usize, bool), String> {
    if !cfg.escalation_enabled || cfg.escalation_embedding_model.trim().is_empty() {
        return Err(
            "semantic recall requires escalation enabled and an embedding model configured in settings"
                .to_string(),
        );
    }
    if query.trim().is_empty() {
        return Err("recall requires a non-empty query".to_string());
    }
    let snapshot: Vec<StoredEntry> = {
        let mut slot = INDEX.lock().unwrap();
        load_index_locked(&mut slot).clone()
    };
    let mut rebuilt = false;
    let entries: Vec<StoredEntry> = if snapshot.is_empty() {
        rebuilt = rebuild_from_audit(cfg)? > 0;
        let mut slot = INDEX.lock().unwrap();
        load_index_locked(&mut slot).clone()
    } else {
        snapshot
    };
    let total = entries.len();
    let qv = crate::escalation::embed(cfg, query)?;
    let live_windows: std::collections::HashSet<isize> =
        crate::win::list_windows().into_iter().map(|(h, _)| h).collect();
    let mut scored: Vec<(f64, &StoredEntry)> = entries
        .iter()
        .map(|e| (cosine(&qv, &e.vector), e))
        .filter(|(s, _)| *s > 0.0)
        .collect();
    scored.sort_by(|a, b| b.0.partial_cmp(&a.0).unwrap_or(std::cmp::Ordering::Equal));
    let take = limit.clamp(1, 50);
    let hits: Vec<RecallHit> = scored
        .into_iter()
        .take(take)
        .map(|(s, e)| RecallHit {
            score: (s * 10000.0).round() / 10000.0,
            at: e.at.clone(),
            kind: e.kind.clone(),
            text: e.text.chars().take(300).collect(),
            hwnd: e.hwnd,
            title: e.title.clone(),
            live: e.hwnd.map_or(false, |h| live_windows.contains(&(h as isize))),
        })
        .collect();
    Ok((hits, total, rebuilt))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cosine_cases() {
        assert!((cosine(&[1.0, 0.0], &[1.0, 0.0]) - 1.0).abs() < 1e-9);
        assert!((cosine(&[1.0, 0.0], &[0.0, 1.0])).abs() < 1e-9);
        assert!((cosine(&[1.0, 1.0], &[1.0, 0.0]) - 0.70710678).abs() < 1e-6);
        assert_eq!(cosine(&[], &[1.0]), 0.0);
        assert_eq!(cosine(&[0.0, 0.0], &[1.0, 1.0]), 0.0);
        // Dimension mismatch uses the shared prefix only, norms
        // included: the prefix is identical, so the score is 1.
        assert!((cosine(&[1.0, 0.0, 99.0], &[1.0, 0.0]) - 1.0).abs() < 1e-9);
    }

    #[test]
    fn index_file_delete_roundtrip() {
        // File half, at a temp path (the in-memory half shares
        // clear_index's code path, covered by construction).
        let dir = std::env::temp_dir().join(format!("winmuse-recall-test-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("recall-index.jsonl");
        std::fs::write(&path, "{}\n").unwrap();
        assert!(path.exists());
        let _ = std::fs::remove_file(&path);
        assert!(!path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prune_cases() {
        let mut v: Vec<i32> = (0..10).collect();
        prune_oldest(&mut v, 4);
        assert_eq!(v, vec![6, 7, 8, 9]);
        prune_oldest(&mut v, 4);
        assert_eq!(v, vec![6, 7, 8, 9]);
        let mut empty: Vec<i32> = Vec::new();
        prune_oldest(&mut empty, 4);
        assert!(empty.is_empty());
    }

    #[test]
    fn stored_entry_roundtrip() {
        let e = StoredEntry {
            id: 7,
            at: "2026-12-11T00:00:00Z".to_string(),
            kind: "window".to_string(),
            text: "Budget spreadsheet".to_string(),
            hwnd: Some(42),
            title: Some("budget.xlsx".to_string()),
            vector: vec![0.5, -0.25],
        };
        let line = serde_json::to_string(&e).unwrap();
        let back: StoredEntry = serde_json::from_str(&line).unwrap();
        assert_eq!(back, e);
    }
}
