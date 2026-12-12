//! Capture lifecycle (C10): captures live in memory by default
//! and are never written to disk in the normal path. The rare
//! file-backed ones (explicit `file_backed` screenshots, marked
//! captures) live in one dedicated cache directory, governed by
//! delete-on-acknowledge, TTL expiry, an LRU size cap, and a
//! startup sweep. The audit log's A4 frames are the one
//! deliberate exception, under their own retention cap.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime};

#[derive(Clone, Debug)]
pub struct CaptureEntry {
    pub id: String,
    pub path: PathBuf,
    pub created: SystemTime,
    pub bytes: u64,
    pub kind: String,
}

pub fn cache_dir() -> PathBuf {
    crate::config::data_dir().join("captures")
}

static NEXT_ID: AtomicU64 = AtomicU64::new(0);

fn new_id() -> String {
    let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let mix = nanos
        ^ ((std::process::id() as u64) << 32)
        ^ seq.wrapping_mul(0x9E37_79B9_7F4A_7C15);
    format!("cap-{seq:06}-{mix:016x}")
}

pub struct CaptureCache {
    dir: PathBuf,
    entries: Mutex<HashMap<String, CaptureEntry>>,
}

impl CaptureCache {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            entries: Mutex::new(HashMap::new()),
        }
    }

    pub fn dir(&self) -> &Path {
        &self.dir
    }

    /// Write bytes into the cache and register the capture.
    pub fn register(&self, bytes: &[u8], kind: &str) -> Result<(String, PathBuf), String> {
        self.register_at(bytes, kind, SystemTime::now())
    }

    pub fn register_at(
        &self,
        bytes: &[u8],
        kind: &str,
        created: SystemTime,
    ) -> Result<(String, PathBuf), String> {
        std::fs::create_dir_all(&self.dir).map_err(|e| format!("captures dir: {e}"))?;
        let id = new_id();
        let path = self.dir.join(format!("{id}.png"));
        std::fs::write(&path, bytes)
            .map_err(|e| format!("write capture {}: {e}", path.display()))?;
        let entry = CaptureEntry {
            id: id.clone(),
            path: path.clone(),
            created,
            bytes: bytes.len() as u64,
            kind: kind.to_string(),
        };
        self.entries.lock().unwrap().insert(id.clone(), entry);
        Ok((id, path))
    }

    /// Delete-on-acknowledge: remove file and entry.
    /// False when the id is unknown.
    pub fn discard(&self, id: &str) -> bool {
        let entry = self.entries.lock().unwrap().remove(id);
        match entry {
            Some(e) => {
                let _ = std::fs::remove_file(&e.path);
                true
            }
            None => false,
        }
    }

    /// Remove every cached capture (memory and disk).
    /// Returns how many entries were dropped.
    pub fn clear_all(&self) -> usize {
        let entries: Vec<CaptureEntry> = {
            let mut guard = self.entries.lock().unwrap();
            guard.drain().map(|(_, e)| e).collect()
        };
        let n = entries.len();
        for e in entries {
            let _ = std::fs::remove_file(&e.path);
        }
        n
    }

    pub fn get(&self, id: &str) -> Option<CaptureEntry> {
        self.entries.lock().unwrap().get(id).cloned()
    }

    /// (count, total_bytes, oldest_age_secs)
    pub fn stats(&self) -> (usize, u64, u64) {
        let now = SystemTime::now();
        let map = self.entries.lock().unwrap();
        let total: u64 = map.values().map(|e| e.bytes).sum();
        let oldest = map
            .values()
            .map(|e| {
                now.duration_since(e.created)
                    .unwrap_or_default()
                    .as_secs()
            })
            .max()
            .unwrap_or(0);
        (map.len(), total, oldest)
    }

    /// Delete expired entries, drop entries whose files vanished,
    /// then LRU-evict (oldest first) while over the size cap.
    /// Returns how many were deleted.
    pub fn sweep(&self, ttl: Duration, max_bytes: u64, now: SystemTime) -> usize {
        let mut doomed: Vec<(String, PathBuf)> = Vec::new();
        {
            let mut map = self.entries.lock().unwrap();
            for (id, e) in map.iter() {
                let expired = now.duration_since(e.created).unwrap_or_default() > ttl;
                if expired || !e.path.exists() {
                    doomed.push((id.clone(), e.path.clone()));
                }
            }
            let skip: Vec<String> = doomed.iter().map(|(id, _)| id.clone()).collect();
            let mut live: Vec<(String, SystemTime, u64)> = map
                .iter()
                .filter(|(id, _)| !skip.contains(id))
                .map(|(id, e)| (id.clone(), e.created, e.bytes))
                .collect();
            live.sort_by_key(|(_, created, _)| *created);
            let mut total: u64 = live.iter().map(|(_, _, b)| *b).sum();
            for (id, _, b) in &live {
                if total <= max_bytes {
                    break;
                }
                if let Some(e) = map.get(id) {
                    doomed.push((id.clone(), e.path.clone()));
                }
                total = total.saturating_sub(*b);
            }
            for (id, _) in &doomed {
                map.remove(id);
            }
        }
        let mut n = 0;
        for (_, path) in &doomed {
            if std::fs::remove_file(path).is_ok() {
                n += 1;
            }
        }
        n
    }

    /// Startup sweep: register surviving files, delete expired
    /// ones, so a crashed server leaves no permanent archive.
    /// Returns (kept, deleted).
    pub fn startup_sweep(&self, ttl: Duration) -> (usize, usize) {
        let now = SystemTime::now();
        let mut kept = 0;
        let mut deleted = 0;
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for ent in rd.flatten() {
                let path = ent.path();
                let meta = match ent.metadata() {
                    Ok(m) => m,
                    Err(_) => continue,
                };
                let created = meta.modified().unwrap_or(now);
                if now.duration_since(created).unwrap_or_default() > ttl {
                    if std::fs::remove_file(&path).is_ok() {
                        deleted += 1;
                    }
                    continue;
                }
                let id = path
                    .file_stem()
                    .map(|s| s.to_string_lossy().into_owned())
                    .unwrap_or_default();
                if id.is_empty() {
                    continue;
                }
                self.entries.lock().unwrap().insert(
                    id.clone(),
                    CaptureEntry {
                        id,
                        path,
                        created,
                        bytes: meta.len(),
                        kind: "unknown".to_string(),
                    },
                );
                kept += 1;
            }
        }
        (kept, deleted)
    }
}

pub fn spawn_sweeper(shared: std::sync::Arc<crate::state::Shared>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(5));
        let (ttl_s, max_b) = {
            let cfg = shared.config.read().unwrap();
            (cfg.captures_ttl_s.max(1), cfg.captures_max_bytes)
        };
        shared
            .captures
            .sweep(Duration::from_secs(ttl_s), max_b, SystemTime::now());
    });
}
#[cfg(test)]
mod tests {
    use super::*;

    fn temp_cache(tag: &str) -> (CaptureCache, PathBuf) {
        let dir = std::env::temp_dir().join(format!(
            "winmuse-captures-test-{tag}-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        (CaptureCache::new(dir.clone()), dir)
    }

    #[test]
    fn register_discard_and_ttl_sweep() {
        let (cache, dir) = temp_cache("lifecycle");
        let now = SystemTime::now();
        let (id1, p1) = cache.register(b"one", "screenshot").unwrap();
        let (_id2, p2) = cache
            .register_at(b"two-two", "screenshot", now - Duration::from_secs(2000))
            .unwrap();
        assert!(p1.exists() && p2.exists());
        let (count, total, _) = cache.stats();
        assert_eq!(count, 2);
        assert_eq!(total, 10);
        assert!(cache.discard(&id1));
        assert!(!p1.exists());
        assert!(!cache.discard(&id1));
        // TTL sweep removes the expired second entry.
        let deleted = cache.sweep(Duration::from_secs(900), u64::MAX, now);
        assert_eq!(deleted, 1);
        assert!(!p2.exists());
        assert_eq!(cache.stats().0, 0);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lru_evicts_oldest_first() {
        let (cache, dir) = temp_cache("lru");
        let now = SystemTime::now();
        let (a, pa) = cache
            .register_at(b"aaaa", "screenshot", now - Duration::from_secs(30))
            .unwrap();
        let (_b, pb) = cache
            .register_at(b"bbbb", "screenshot", now - Duration::from_secs(20))
            .unwrap();
        let (_c, pc) = cache
            .register_at(b"cccc", "screenshot", now - Duration::from_secs(10))
            .unwrap();
        // Cap holds only two of the three 4-byte captures.
        let deleted = cache.sweep(Duration::from_secs(3600), 8, now);
        assert_eq!(deleted, 1);
        assert!(!pa.exists());
        assert!(pb.exists() && pc.exists());
        assert!(cache.get(&a).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}