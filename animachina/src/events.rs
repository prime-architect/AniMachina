//! Event subscriptions (C4): a client subscribes to topics and
//! the server pushes `winmuse/event` notifications through the
//! stored per-session Peer as desktop state changes, so the
//! client never polls captures to notice them. One background
//! watcher thread diffs cheap state snapshots at 2 Hz.

use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use serde_json::{json, Value};

use crate::state::Shared;

pub const KNOWN_TOPICS: [&str; 7] = [
    "window_opened",
    "window_closed",
    "foreground_changed",
    "layout_changed",
    "process_started",
    "process_exited",
    "region_changed",
];

#[derive(Clone, Debug)]
pub struct SubscriptionSet {
    pub topics: HashSet<String>,
    pub region: Option<[i32; 4]>,
    pub threshold: f64,
    /// Opt-in narration (D3): region_changed events for this set
    /// also carry a one-line vision-model description when the
    /// change is material (see narration_due).
    pub narrate: bool,
}

/// Narration gate (D3): only material changes, at most one
/// narration per region per interval. Pure.
pub fn narration_due(frac: f64, last: Option<Instant>, now: Instant) -> bool {
    frac >= 0.25
        && last
            .map(|t| now.duration_since(t) >= Duration::from_secs(15))
            .unwrap_or(true)
}

/// Region-change narration (section 14): the image decision
/// slot picks one category from the closed set (never free
/// prose from a decision model), and the server composes the
/// line from the category plus held facts. Low confidence or
/// something_else delivers the event undescribed. Runs on its
/// own thread so the watcher loop never blocks on the network.
/// Any failure is silent: the plain event already went out.
fn spawn_narration(
    shared: Arc<Shared>,
    img: image::RgbaImage,
    region: [i32; 4],
    frac: f64,
    sids: Vec<String>,
) {
    std::thread::spawn(move || {
        let cfg = shared.config.read().unwrap().clone();
        if !cfg.escalation_enabled
            || crate::escalation::slot_chain(
                &cfg,
                crate::escalation::SlotKind::DecisionImage,
            )
            .is_empty()
        {
            return;
        }
        if shared.op.lock().map(|op| op.esc_calls as u64).unwrap_or(0)
            >= cfg.escalation_max_calls_per_operation.max(1)
        {
            return;
        }
        let criteria = serde_json::json!({
            "dialog_appeared": "A dialog, popup, or blocking window appeared.",
            "text_changed": "Text content changed (typing, labels, values).",
            "content_changed": "Page or document content changed without a layout shift.",
            "media_changed": "Images or video changed (photo, playback, animation).",
            "layout_moved": "Elements moved or the layout reflowed.",
            "progress_changed": "A progress bar, spinner, or completion state changed.",
            "something_else": "None of the above categories describes the change."
        });
        let state = serde_json::json!([
            {"type": "text", "text": "Screenshot of a screen region after a change."},
            {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", crate::escalation::png_b64(&img))}},
        ]);
        let questions = serde_json::json!({"change": {"type": "choice", "instructions": "What changed in this screen region? Choose the single best category.", "criteria": criteria}});
        let Ok(out) = crate::escalation::decide_chain(
            &cfg,
            crate::escalation::SlotKind::DecisionImage,
            state,
            questions,
        ) else {
            return;
        };
        let tel = crate::escalation::take_telemetry();
        if tel.as_ref().map(|t| !t.cached).unwrap_or(false) {
            if let Ok(mut op) = shared.op.lock() {
                op.esc_calls += 1;
            }
        }
        let Some((cat, _probs, conf)) =
            crate::escalation::parse_choice(&out.response, "change")
        else {
            return;
        };
        if conf < 0.6 || cat == "something_else" {
            return;
        }
        let line = format!(
            "region change: {cat} ({:.0}% of region {}x{} at {},{})",
            frac * 100.0,
            region[2] - region[0],
            region[3] - region[1],
            region[0],
            region[1]
        );
        let params = json!({
            "event": "region_changed",
            "region": region,
            "changed_fraction": frac,
            "narration": line.clone(),
            "model_slot": tel.as_ref().map(|t| t.slot.clone()),
            "latency_ms": tel.as_ref().map(|t| t.latency_ms),
            "cached": tel.as_ref().map(|t| t.cached),
            "confidence": conf,
        });
        shared.event_log.append("region_changed", params.clone());
        for sid in sids {
            enqueue_event(&shared, &sid, params.clone());
        }
    });
}

/// Bounded per-session outbound event queue (subscription
/// backpressure, section 5.3): when events outpace a slow
/// consumer the oldest queued events are dropped and counted,
/// and the next delivery leads with a dropped-events notice.
/// Events never accumulate without bound.
pub const EVENT_QUEUE_CAP: usize = 256;

#[derive(Debug)]
pub struct EventQueue {
    pending: VecDeque<Value>,
    dropped: u64,
    draining: bool,
}

impl EventQueue {
    pub fn new() -> Self {
        EventQueue {
            pending: VecDeque::new(),
            dropped: 0,
            draining: false,
        }
    }

    /// Queue one event params payload, dropping the oldest
    /// queued event when the cap is reached.
    pub fn push(&mut self, params: Value) {
        if self.pending.len() >= EVENT_QUEUE_CAP {
            self.pending.pop_front();
            self.dropped += 1;
        }
        self.pending.push_back(params);
    }

    /// Take every pending event plus the dropped count (reset).
    /// Used by the drainer before sending.
    pub fn take_all(&mut self) -> (u64, Vec<Value>) {
        let dropped = self.dropped;
        self.dropped = 0;
        (dropped, self.pending.drain(..).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// Queue one event for a session and kick its drainer if none
/// is running. The drainer sends sequentially, leading with a
/// dropped-events notice (with count) whenever drops happened.
fn enqueue_event(shared: &Arc<Shared>, sid: &str, params: Value) {
    let Some(handle) = shared.tokio_handle() else {
        return;
    };
    let Some(peer) = shared.session_peer(sid) else {
        return;
    };
    let kick = {
        let mut qs = shared.event_queues.lock().unwrap();
        let q = qs.entry(sid.to_string()).or_insert_with(EventQueue::new);
        q.push(params);
        if q.draining {
            false
        } else {
            q.draining = true;
            true
        }
    };
    if !kick {
        return;
    }
    let shared2 = shared.clone();
    let sid2 = sid.to_string();
    handle.spawn(async move {
        loop {
            let (dropped, batch) = {
                let mut qs = shared2.event_queues.lock().unwrap();
                match qs.get_mut(&sid2) {
                    Some(q) => q.take_all(),
                    None => (0, Vec::new()),
                }
            };
            let mut seq: Vec<Value> = Vec::new();
            if dropped > 0 {
                seq.push(json!({
                    "event": "events_dropped",
                    "dropped_count": dropped,
                }));
            }
            seq.extend(batch);
            if seq.is_empty() {
                let more = {
                    let mut qs = shared2.event_queues.lock().unwrap();
                    match qs.get_mut(&sid2) {
                        Some(q) if !q.is_empty() => true,
                        Some(q) => {
                            q.draining = false;
                            false
                        }
                        None => false,
                    }
                };
                if !more {
                    break;
                }
                continue;
            }
            let mut failed = false;
            for params in seq {
                // "winmuse/event" is protocol-pinned (pre-rebrand name);
                // subscribed clients match on it. Do not rename.
                let notif = rmcp::model::ServerNotification::CustomNotification(
                    rmcp::model::CustomNotification::new(
                        "winmuse/event",
                        Some(params),
                    ),
                );
                if peer.send_notification(notif).await.is_err() {
                    failed = true;
                    break;
                }
            }
            if failed {
                {
                    let mut qs = shared2.event_queues.lock().unwrap();
                    if let Some(q) = qs.get_mut(&sid2) {
                        q.draining = false;
                    }
                }
                shared2.drop_subscription(&sid2);
                break;
            }
        }
    });
}

impl SubscriptionSet {
    pub fn topics_sorted(&self) -> Vec<String> {
        let mut t: Vec<String> = self.topics.iter().cloned().collect();
        t.sort();
        t
    }
}

pub fn diff_windows(
    prev: &HashMap<isize, String>,
    cur: &HashMap<isize, String>,
) -> (Vec<(isize, String)>, Vec<(isize, String)>) {
    let opened = cur
        .iter()
        .filter(|(h, _)| !prev.contains_key(h))
        .map(|(h, t)| (*h, t.clone()))
        .collect();
    let closed = prev
        .iter()
        .filter(|(h, _)| !cur.contains_key(h))
        .map(|(h, t)| (*h, t.clone()))
        .collect();
    (opened, closed)
}

pub fn diff_processes(
    prev: &HashMap<u32, String>,
    cur: &HashMap<u32, String>,
) -> (Vec<(u32, String)>, Vec<(u32, String)>) {
    let started = cur
        .iter()
        .filter(|(p, _)| !prev.contains_key(p))
        .map(|(p, n)| (*p, n.clone()))
        .collect();
    let exited = prev
        .iter()
        .filter(|(p, _)| !cur.contains_key(p))
        .map(|(p, n)| (*p, n.clone()))
        .collect();
    (started, exited)
}

/// Fraction of pixels that changed between two captures of the
/// same region (a pixel counts when any RGB channel moves by
/// more than 10). Different sizes count as fully changed.
pub fn region_changed_fraction(a: &image::RgbaImage, b: &image::RgbaImage) -> f64 {
    if a.dimensions() != b.dimensions() {
        return 1.0;
    }
    let (pa, pb) = (a.as_raw(), b.as_raw());
    let pixels = (pa.len() / 4).max(1);
    let mut changed = 0usize;
    for i in (0..pa.len()).step_by(4) {
        let d0 = (pa[i] as i32 - pb[i] as i32).abs();
        let d1 = (pa[i + 1] as i32 - pb[i + 1] as i32).abs();
        let d2 = (pa[i + 2] as i32 - pb[i + 2] as i32).abs();
        if d0 > 10 || d1 > 10 || d2 > 10 {
            changed += 1;
        }
    }
    changed as f64 / pixels as f64
}
/// Background watcher: diffs foreground, windows, processes,
/// display layout, and subscribed regions at 2 Hz and pushes
/// `winmuse/event` notifications to subscribed sessions.
/// Baselines advance every tick whether or not anyone is
/// subscribed, so subscriptions only see post-subscribe changes.
/// Bounded in-memory event log (Prompt 6): every watcher /
/// narration event also lands here with a monotonic sequence
/// number, so a client that was disconnected (or never
/// subscribed) can catch up with `events_since`. In-memory
/// only: it resets on server restart. Retention is bounded
/// (newest `EVENT_LOG_CAP` records); a cursor behind the
/// oldest retained record reports `truncated`.
pub const EVENT_LOG_CAP: usize = 1000;

#[derive(Clone, Debug)]
pub struct EventRecord {
    pub seq: u64,
    pub topic: String,
    pub params: Value,
}

struct EventLogInner {
    seq: u64,
    records: std::collections::VecDeque<EventRecord>,
}

pub struct EventLog {
    inner: std::sync::Mutex<EventLogInner>,
}

impl Default for EventLog {
    fn default() -> Self {
        Self::new()
    }
}

impl EventLog {
    pub fn new() -> Self {
        EventLog {
            inner: std::sync::Mutex::new(EventLogInner {
                seq: 0,
                records: std::collections::VecDeque::new(),
            }),
        }
    }

    /// Append one event; returns its sequence number (from 1).
    pub fn append(&self, topic: &str, params: Value) -> u64 {
        let mut inner = self.inner.lock().unwrap();
        inner.seq += 1;
        let seq = inner.seq;
        inner.records.push_back(EventRecord {
            seq,
            topic: topic.to_string(),
            params,
        });
        while inner.records.len() > EVENT_LOG_CAP {
            inner.records.pop_front();
        }
        seq
    }

    /// Records with seq > cursor, up to `limit` oldest first,
    /// plus the latest seq and whether records between the
    /// cursor and the oldest retained were dropped.
    pub fn since(&self, cursor: u64, limit: usize) -> (Vec<EventRecord>, u64, bool) {
        let inner = self.inner.lock().unwrap();
        let latest = inner.seq;
        let oldest = inner
            .records
            .front()
            .map(|r| r.seq)
            .unwrap_or(latest.saturating_add(1));
        let truncated = cursor + 1 < oldest;
        let recs: Vec<EventRecord> = inner
            .records
            .iter()
            .filter(|r| r.seq > cursor)
            .take(limit.max(1))
            .cloned()
            .collect();
        (recs, latest, truncated)
    }
}

pub fn spawn_events_watcher(shared: Arc<Shared>) {
    std::thread::spawn(move || {
        let mut prev_fg: Option<crate::presence::Presence> = None;
        let mut prev_windows: Option<HashMap<isize, String>> = None;
        let mut prev_procs: Option<HashMap<u32, String>> = None;
        let layout_sig: Mutex<Option<String>> = Mutex::new(None);
        let mut region_prev: HashMap<[i32; 4], image::RgbaImage> = HashMap::new();
        let mut narrate_last: HashMap<[i32; 4], Instant> = HashMap::new();
        let mut warned_no_handle = false;
        loop {
            std::thread::sleep(Duration::from_millis(500));
            let subs_snapshot = shared.subscriptions_snapshot_sets();
            let fg = crate::presence::sample();
            let windows: HashMap<isize, String> =
                crate::win::list_windows().into_iter().collect();
            let procs: HashMap<u32, String> =
                crate::waits::enum_processes().into_iter().collect();
            let mons = crate::monitors::list_monitors();
            let mut events: Vec<(String, Value, Option<[i32; 4]>)> = Vec::new();
            if let Some(prev) = &prev_fg {
                if prev.foreground_hwnd != fg.foreground_hwnd {
                    crate::recall::enqueue(
                        &shared.config.read().unwrap().clone(),
                        "foreground",
                        format!(
                            "{} {}",
                            fg.foreground_process.as_deref().unwrap_or(""),
                            fg.foreground_title.as_deref().unwrap_or("")
                        ),
                        fg.foreground_hwnd.map(|h| h as i64),
                        fg.foreground_title.clone(),
                    );
                    events.push((
                        "foreground_changed".to_string(),
                        json!({
                            "event": "foreground_changed",
                            "foreground": {"hwnd": fg.foreground_hwnd, "title": fg.foreground_title, "process": fg.foreground_process},
                            "previous": {"hwnd": prev.foreground_hwnd, "title": prev.foreground_title, "process": prev.foreground_process},
                        }),
                        None,
                    ));
                }
            }
            if let Some(prev) = &prev_windows {
                let (opened, closed) = diff_windows(prev, &windows);
                for (h, t) in opened {
                    crate::recall::enqueue(
                        &shared.config.read().unwrap().clone(),
                        "window",
                        t.clone(),
                        Some(h as i64),
                        Some(t.clone()),
                    );
                    events.push((
                        "window_opened".into(),
                        json!({"event": "window_opened", "window": {"hwnd": h, "title": t, "process": crate::win::process_name_of_hwnd_value(h)}}),
                        None,
                    ));
                }
                for (h, t) in closed {
                    events.push((
                        "window_closed".into(),
                        json!({"event": "window_closed", "window": {"hwnd": h, "title": t}}),
                        None,
                    ));
                }
            }
            if let Some(prev) = &prev_procs {
                let (started, exited) = diff_processes(prev, &procs);
                for (pid, name) in started {
                    events.push((
                        "process_started".into(),
                        json!({"event": "process_started", "process": {"pid": pid, "name": name}}),
                        None,
                    ));
                }
                for (pid, name) in exited {
                    events.push((
                        "process_exited".into(),
                        json!({"event": "process_exited", "process": {"pid": pid, "name": name}}),
                        None,
                    ));
                }
            }
            if crate::monitors::layout_changed(&layout_sig, &mons) {
                shared.refresh_launch_baseline();
                events.push((
                    "layout_changed".into(),
                    json!({"event": "layout_changed", "layout": crate::monitors::layout_json(&mons)}),
                    None,
                ));
            }
            let mut regions: Vec<[i32; 4]> = Vec::new();
            for (_, s) in &subs_snapshot {
                if s.topics.contains("region_changed") {
                    if let Some(r) = s.region {
                        if !regions.contains(&r) {
                            regions.push(r);
                        }
                    }
                }
            }
            for r in &regions {
                let (x, y, w, h) = (r[0], r[1], r[2], r[3]);
                if w <= 0 || h <= 0 || (w as i64) * (h as i64) > 8_000_000 {
                    continue;
                }
                if let Ok(img) = crate::capture::capture_region_rgba(x, y, w, h) {
                    if let Some(prev_img) = region_prev.get(r) {
                        let frac = region_changed_fraction(prev_img, &img);
                        let thr = subs_snapshot
                            .iter()
                            .filter(|(_, s)| s.region == Some(*r))
                            .map(|(_, s)| s.threshold)
                            .fold(0.05f64, f64::min);
                        if frac >= thr {
                            events.push((
                                "region_changed".into(),
                                json!({"event": "region_changed", "region": r, "changed_fraction": frac}),
                                Some(*r),
                            ));
                            // D3 narration (opt-in per subscription):
                            // material changes get a vision-slot
                            // one-liner as a follow-up event.
                            let narrate_sids: Vec<String> = subs_snapshot
                                .iter()
                                .filter(|(_, s)| {
                                    s.narrate
                                        && s.topics.contains("region_changed")
                                        && s.region == Some(*r)
                                })
                                .map(|(sid, _)| sid.clone())
                                .collect();
                            if !narrate_sids.is_empty() {
                                let now = Instant::now();
                                if narration_due(frac, narrate_last.get(r).copied(), now) {
                                    narrate_last.insert(*r, now);
                                    spawn_narration(
                                        shared.clone(),
                                        img.clone(),
                                        *r,
                                        frac,
                                        narrate_sids,
                                    );
                                }
                            }
                        }
                    }
                    region_prev.insert(*r, img);
                }
            }
            region_prev.retain(|r, _| regions.contains(r));
            if !events.is_empty() {
                // Always land events in the bounded log (catch-up
                // for late subscribers and the activity display
                // feed), even with no subscribers right now.
                for (topic, params, _region) in &events {
                    shared.event_log.append(topic, params.clone());
                }
                if !subs_snapshot.is_empty() {
                match shared.tokio_handle() {
                    Some(_) => {
                        for (topic, params, region) in &events {
                            for (sid, set) in &subs_snapshot {
                                if !set.topics.contains(topic) {
                                    continue;
                                }
                                if *topic == "region_changed" && set.region != *region {
                                    continue;
                                }
                                enqueue_event(&shared, sid, params.clone());
                            }
                        }
                    }
                    None => {
                        if !warned_no_handle {
                            warned_no_handle = true;
                            tracing::warn!("events: no tokio handle; notifications suppressed");
                        }
                    }
                }
                }
            }
            prev_fg = Some(fg);
            prev_windows = Some(windows);
            prev_procs = Some(procs);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn diff_cases() {
        let prev: HashMap<isize, String> =
            [(1, "a".into()), (2, "b".into())].into_iter().collect();
        let cur: HashMap<isize, String> =
            [(2, "b".into()), (3, "c".into())].into_iter().collect();
        let (opened, closed) = diff_windows(&prev, &cur);
        assert_eq!(opened, vec![(3, "c".to_string())]);
        assert_eq!(closed, vec![(1, "a".to_string())]);
        let pp: HashMap<u32, String> = [(10, "a.exe".into())].into_iter().collect();
        let cp: HashMap<u32, String> =
            [(10, "a.exe".into()), (11, "b.exe".into())].into_iter().collect();
        let (started, exited) = diff_processes(&pp, &cp);
        assert_eq!(started, vec![(11, "b.exe".to_string())]);
        assert!(exited.is_empty());
    }

    #[test]
    fn narration_due_cases() {
        let t0 = Instant::now();
        assert!(narration_due(0.25, None, t0));
        assert!(!narration_due(0.24, None, t0));
        assert!(!narration_due(0.9, Some(t0), t0));
        assert!(!narration_due(0.9, Some(t0), t0 + Duration::from_secs(14)));
        assert!(narration_due(0.9, Some(t0), t0 + Duration::from_secs(15)));
    }

    #[test]
    fn region_fraction_cases() {
        let a = image::RgbaImage::from_pixel(2, 2, image::Rgba([10, 10, 10, 255]));
        let mut b = a.clone();
        assert_eq!(region_changed_fraction(&a, &b), 0.0);
        b.put_pixel(0, 0, image::Rgba([200, 10, 10, 255]));
        assert_eq!(region_changed_fraction(&a, &b), 0.25);
        let c = image::RgbaImage::from_pixel(3, 3, image::Rgba([0, 0, 0, 255]));
        assert_eq!(region_changed_fraction(&a, &c), 1.0);
    }
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    #[test]
    fn queue_drops_oldest_and_counts() {
        let mut q = EventQueue::new();
        for i in 0..(EVENT_QUEUE_CAP + 5) {
            q.push(json!({"n": i}));
        }
        assert_eq!(q.pending.len(), EVENT_QUEUE_CAP);
        let (dropped, rest) = q.take_all();
        assert_eq!(dropped, 5);
        assert_eq!(rest.len(), EVENT_QUEUE_CAP);
        // Oldest five dropped: first surviving event is n=5.
        assert_eq!(rest[0]["n"], 5);
        assert_eq!(rest[EVENT_QUEUE_CAP - 1]["n"], EVENT_QUEUE_CAP + 4);
        // Dropped counter resets on take.
        let (d2, rest2) = q.take_all();
        assert_eq!(d2, 0);
        assert!(rest2.is_empty());
    }

    #[test]
    fn queue_under_cap_drops_nothing() {
        let mut q = EventQueue::new();
        q.push(json!({"event": "window_opened"}));
        let (dropped, rest) = q.take_all();
        assert_eq!(dropped, 0);
        assert_eq!(rest.len(), 1);
    }
}

#[cfg(test)]
mod event_log_tests {
    use super::*;

    #[test]
    fn since_cursor_and_truncation() {
        let log = EventLog::new();
        assert_eq!(log.append("a", json!({"n": 1})), 1);
        assert_eq!(log.append("b", json!({"n": 2})), 2);
        let (recs, latest, truncated) = log.since(0, 100);
        assert_eq!(recs.len(), 2);
        assert_eq!(latest, 2);
        assert!(!truncated);
        assert_eq!(recs[0].topic, "a");
        let (recs, latest, truncated) = log.since(2, 100);
        assert!(recs.is_empty());
        assert_eq!(latest, 2);
        assert!(!truncated);
        let (recs, _, _) = log.since(1, 1);
        assert_eq!(recs.len(), 1);
        assert_eq!(recs[0].seq, 2);
    }

    #[test]
    fn retention_bounds_and_truncates_old_cursor() {
        let log = EventLog::new();
        for i in 0..(EVENT_LOG_CAP + 5) {
            log.append("t", json!({"n": i}));
        }
        let (recs, latest, truncated) = log.since(0, 2000);
        assert_eq!(latest, (EVENT_LOG_CAP + 5) as u64);
        assert_eq!(recs.len(), EVENT_LOG_CAP);
        assert!(truncated);
        assert_eq!(recs[0].seq, 6);
        // A cursor at the oldest retained boundary is not truncated.
        let (_, _, truncated2) = log.since(5, 10);
        assert!(!truncated2);
    }
}
