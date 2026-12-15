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

/// Coordinate frame of one capture (Prompt 2): everything a
/// pointer tool needs to interpret x/y in that capture's pixel
/// space, regardless of captures taken since. Frames are
/// server-global (usable from any later session) and expire
/// with the captures TTL.
#[derive(Clone, Debug)]
pub struct CaptureFrame {
    pub id: String,
    pub target: String,
    pub origin_x: i32,
    pub origin_y: i32,
    pub real_w: u32,
    pub real_h: u32,
    pub scaled_w: u32,
    pub scaled_h: u32,
    pub scale: f64,
    pub created: SystemTime,
}

/// Map a point in a capture's pixel space to real
/// virtual-desktop pixels: `real = origin + coord / scale`.
/// Pure (unit-tested for downscaled, window-origin, and
/// portrait-DPI frames).
pub fn frame_to_real(f: &CaptureFrame, x: i64, y: i64) -> (i32, i32) {
    let s = if f.scale > 0.0 { f.scale } else { 1.0 };
    (
        f.origin_x + (x as f64 / s).round() as i32,
        f.origin_y + (y as f64 / s).round() as i32,
    )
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
    frames: Mutex<HashMap<String, CaptureFrame>>,
}

/// Newest coordinate frames kept per server process.
const MAX_FRAMES: usize = 128;

impl CaptureCache {
    pub fn new(dir: PathBuf) -> Self {
        Self {
            dir,
            entries: Mutex::new(HashMap::new()),
            frames: Mutex::new(HashMap::new()),
        }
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

    /// Register a coordinate frame (Prompt 2) and return its id.
    pub fn register_frame(
        &self,
        target: &str,
        origin_x: i32,
        origin_y: i32,
        real_w: u32,
        real_h: u32,
        scaled_w: u32,
        scaled_h: u32,
        scale: f64,
    ) -> String {
        let id = new_id();
        self.register_frame_at(id.clone(), target, origin_x, origin_y, real_w, real_h, scaled_w, scaled_h, scale, SystemTime::now());
        id
    }

    /// Register a frame under a caller-chosen id (a file-backed
    /// capture's cache id doubles as its frame id, so
    /// `discard_capture` retires both at once).
    pub fn register_frame_with_id(
        &self,
        id: String,
        target: &str,
        origin_x: i32,
        origin_y: i32,
        real_w: u32,
        real_h: u32,
        scaled_w: u32,
        scaled_h: u32,
        scale: f64,
    ) {
        self.register_frame_at(id, target, origin_x, origin_y, real_w, real_h, scaled_w, scaled_h, scale, SystemTime::now());
    }

    pub fn register_frame_at(
        &self,
        id: String,
        target: &str,
        origin_x: i32,
        origin_y: i32,
        real_w: u32,
        real_h: u32,
        scaled_w: u32,
        scaled_h: u32,
        scale: f64,
        created: SystemTime,
    ) {
        let mut frames = self.frames.lock().unwrap();
        frames.insert(
            id.clone(),
            CaptureFrame {
                id,
                target: target.to_string(),
                origin_x,
                origin_y,
                real_w,
                real_h,
                scaled_w,
                scaled_h,
                scale,
                created,
            },
        );
        while frames.len() > MAX_FRAMES {
            let oldest = frames
                .iter()
                .min_by_key(|(_, f)| f.created)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    frames.remove(&k);
                }
                None => break,
            }
        }
    }

    /// The frame for `id`, unless it has expired (removed then).
    pub fn frame(&self, id: &str, ttl: Duration) -> Option<CaptureFrame> {
        let mut frames = self.frames.lock().unwrap();
        match frames.get(id) {
            Some(f) if SystemTime::now().duration_since(f.created).unwrap_or_default() <= ttl => {
                Some(f.clone())
            }
            Some(_) => {
                frames.remove(id);
                None
            }
            None => None,
        }
    }

    /// Delete-on-acknowledge: remove file and entry.
    /// False when the id is unknown.
    pub fn discard(&self, id: &str) -> bool {
        self.frames.lock().unwrap().remove(id);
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
        self.frames.lock().unwrap().clear();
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
        {
            let mut frames = self.frames.lock().unwrap();
            frames.retain(|_, f| now.duration_since(f.created).unwrap_or_default() <= ttl);
            while frames.len() > MAX_FRAMES {
                let oldest = frames
                    .iter()
                    .min_by_key(|(_, f)| f.created)
                    .map(|(k, _)| k.clone());
                match oldest {
                    Some(k) => {
                        frames.remove(&k);
                    }
                    None => break,
                }
            }
        }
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

    /// Startup sweep: delete every leftover file. Anything
    /// in the cache at startup is a crash leftover - the IDs
    /// that could acknowledge it died with the process, so
    /// nothing is kept (spec 9.6). Returns (kept, deleted),
    /// with kept always 0.
    pub fn startup_sweep(&self, _ttl: Duration) -> (usize, usize) {
        let mut deleted = 0;
        if let Ok(rd) = std::fs::read_dir(&self.dir) {
            for ent in rd.flatten() {
                if std::fs::remove_file(ent.path()).is_ok() {
                    deleted += 1;
                }
            }
        }
        (0, deleted)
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
            "animachina-captures-test-{tag}-{}",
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
    fn startup_sweep_clears_all_leftovers() {
        let (cache, dir) = temp_cache("startup");
        let (_a, pa) = cache.register(b"aaaa", "screenshot").unwrap();
        let (_b, pb) = cache.register(b"bbbb", "screenshot").unwrap();
        let fresh = CaptureCache::new(dir.clone());
        let (kept, deleted) = fresh.startup_sweep(Duration::from_secs(900));
        assert_eq!(kept, 0);
        assert_eq!(deleted, 2);
        assert!(!pa.exists() && !pb.exists());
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

#[cfg(test)]
mod frame_tests {
    use super::*;

    fn frame(scale: f64, ox: i32, oy: i32) -> CaptureFrame {
        CaptureFrame {
            id: "t".into(),
            target: "primary".into(),
            origin_x: ox,
            origin_y: oy,
            real_w: 1920,
            real_h: 1080,
            scaled_w: 1280,
            scaled_h: 720,
            scale,
            created: SystemTime::now(),
        }
    }

    #[test]
    fn frame_mapping_downscaled_and_window_origin() {
        // Downscaled monitor capture: coord/scale + origin.
        let f = frame(0.5, 100, 200);
        assert_eq!(frame_to_real(&f, 10, 20), (120, 240));
        // Window capture with non-zero origin at native scale.
        let f = frame(1.0, 500, 300);
        assert_eq!(frame_to_real(&f, 7, 9), (507, 309));
    }

    #[test]
    fn frame_mapping_portrait_dpi() {
        // Portrait monitor, DPI scale != 1 capture scale 2/3.
        let f = frame(2.0 / 3.0, -1080, 0);
        assert_eq!(frame_to_real(&f, 30, 60), (-1035, 90));
    }

    #[test]
    fn frame_expiry_and_cross_id_lookup() {
        let dir = std::env::temp_dir().join(format!(
            "animachina-captures-frame-test-{}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&dir);
        let cache = CaptureCache::new(dir.clone());
        let now = SystemTime::now();
        cache.register_frame_at(
            "fresh".into(), "primary", 0, 0, 100, 100, 100, 100, 1.0, now,
        );
        cache.register_frame_at(
            "old".into(), "primary", 0, 0, 100, 100, 100, 100, 1.0,
            now - Duration::from_secs(7200),
        );
        let ttl = Duration::from_secs(900);
        assert!(cache.frame("fresh", ttl).is_some());
        assert!(cache.frame("old", ttl).is_none());
        assert!(cache.frame("never-registered", ttl).is_none());
        // Discard retires the frame too.
        assert!(cache.discard("fresh") || cache.frame("fresh", ttl).is_none());
        assert!(cache.frame("fresh", ttl).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
