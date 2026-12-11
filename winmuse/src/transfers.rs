//! Transfer integrity and resume (C8).
//!
//! Chunked reads/writes carry a per-chunk SHA-256 (the client's
//! acknowledgement token for that chunk) and, on completion, a
//! whole-file SHA-256 computed by the server. This registry
//! tracks, per client-chosen transfer id, how far a transfer
//! has provably progressed (the highest contiguous end offset
//! served or written for the same path+total), so an
//! interrupted transfer resumes from the last acknowledged
//! chunk instead of restarting. Entries expire after the
//! configured resume window.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

#[derive(Clone, Debug)]
struct TransferState {
    path: PathBuf,
    acked: u64,
    total: u64,
    touched: Instant,
}

/// In-flight chunked transfers by client-chosen id.
pub struct TransferRegistry {
    map: Mutex<HashMap<String, TransferState>>,
    seq: std::sync::atomic::AtomicU64,
}

impl TransferRegistry {
    pub fn new() -> Self {
        TransferRegistry {
            map: Mutex::new(HashMap::new()),
            seq: std::sync::atomic::AtomicU64::new(0),
        }
    }

    /// Fresh server-issued id when the client did not supply one.
    pub fn fresh_id(&self) -> String {
        let n = self.seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
        format!("xfer-{n}")
    }

    fn prune(map: &mut HashMap<String, TransferState>, window: Duration) {
        let now = Instant::now();
        map.retain(|_, st| now.duration_since(st.touched) <= window);
    }

    /// Record progress to `end` (exclusive) for this transfer and
    /// return the acknowledged offset. Progress for a different
    /// path or total under the same id starts over.
    pub fn note(
        &self,
        id: &str,
        path: &Path,
        start: u64,
        end: u64,
        total: u64,
        window: Duration,
    ) -> u64 {
        let mut map = self.map.lock().unwrap();
        Self::prune(&mut map, window);
        let st = map.entry(id.to_string()).or_insert_with(|| TransferState {
            path: path.to_path_buf(),
            acked: 0,
            total,
            touched: Instant::now(),
        });
        // A chunk at offset 0 (or a different path/total)
        // under a reused id starts the transfer over.
        if start == 0 || st.path != path || st.total != total {
            st.path = path.to_path_buf();
            st.total = total;
            st.acked = end;
        } else if end > st.acked {
            st.acked = end;
        }
        st.touched = Instant::now();
        st.acked
    }

    /// The resume offset for a transfer, if still in window.
    pub fn acked(&self, id: &str, window: Duration) -> Option<u64> {
        let mut map = self.map.lock().unwrap();
        Self::prune(&mut map, window);
        map.get(id).map(|st| st.acked)
    }

    /// Live transfers (after pruning), for health reporting.
    pub fn active_count(&self, window: Duration) -> usize {
        let mut map = self.map.lock().unwrap();
        Self::prune(&mut map, window);
        map.len()
    }
}

impl Default for TransferRegistry {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;

    fn p(s: &str) -> PathBuf {
        PathBuf::from(s)
    }

    #[test]
    fn note_advances_and_resumes() {
        let r = TransferRegistry::new();
        let w = Duration::from_secs(3600);
        assert_eq!(r.acked("t1", w), None);
        assert_eq!(r.note("t1", &p("a.bin"), 0, 100, 1000, w), 100);
        assert_eq!(r.note("t1", &p("a.bin"), 50, 100, 1000, w), 100);
        assert_eq!(r.note("t1", &p("a.bin"), 100, 250, 1000, w), 250);
        assert_eq!(r.acked("t1", w), Some(250));
    }

    #[test]
    fn offset_zero_restarts_reused_id() {
        let r = TransferRegistry::new();
        let w = Duration::from_secs(3600);
        assert_eq!(r.note("t1", &p("a.bin"), 0, 500, 1000, w), 500);
        assert_eq!(r.note("t1", &p("a.bin"), 0, 100, 1000, w), 100);
    }

    #[test]
    fn different_path_or_total_resets() {
        let r = TransferRegistry::new();
        let w = Duration::from_secs(3600);
        r.note("t1", &p("a.bin"), 0, 500, 1000, w);
        assert_eq!(r.note("t1", &p("b.bin"), 0, 10, 1000, w), 10);
        assert_eq!(r.note("t1", &p("b.bin"), 10, 20, 2000, w), 20);
    }

    #[test]
    fn expired_entries_are_pruned() {
        let r = TransferRegistry::new();
        r.note("t1", &p("a.bin"), 0, 100, 1000, Duration::from_secs(3600));
        std::thread::sleep(Duration::from_millis(5));
        assert_eq!(r.acked("t1", Duration::from_nanos(1)), None);
        assert_eq!(r.active_count(Duration::from_nanos(1)), 0);
    }

    #[test]
    fn fresh_ids_are_unique() {
        let r = TransferRegistry::new();
        assert_ne!(r.fresh_id(), r.fresh_id());
    }
}