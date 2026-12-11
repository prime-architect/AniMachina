//! Event subscriptions (C4): a client subscribes to topics and
//! the server pushes `winmuse/event` notifications through the
//! stored per-session Peer as desktop state changes, so the
//! client never polls captures to notice them. One background
//! watcher thread diffs cheap state snapshots at 2 Hz.

use std::collections::{HashMap, HashSet};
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

/// Ask the vision slot for a one-line description of the changed
/// region image and push it as a follow-up region_changed event
/// to the narrating sessions. Runs on its own thread so the
/// watcher loop never blocks on the network. Any failure (no
/// model, provider error) is silent: the plain event already
/// went out with the changed fraction.
fn spawn_narration(
    shared: Arc<Shared>,
    img: image::RgbaImage,
    region: [i32; 4],
    frac: f64,
    sids: Vec<String>,
) {
    std::thread::spawn(move || {
        let cfg = shared.config.read().unwrap().clone();
        if !cfg.escalation_enabled || cfg.escalation_vision_model.trim().is_empty() {
            return;
        }
        let record =
            crate::escalation::get_capability_cached(&cfg.escalation_vision_model);
        let prompt = "Describe in one short line what changed in this screen region. Output only the one line, no JSON.";
        let Ok((content, _, _)) = crate::escalation::chat_once(
            &cfg,
            &cfg.escalation_vision_model,
            prompt,
            Some(&img),
            record.as_ref(),
        ) else {
            return;
        };
        let line: String = content.trim().chars().take(240).collect();
        if line.is_empty() {
            return;
        }
        let Some(handle) = shared.tokio_handle() else {
            return;
        };
        for sid in sids {
            let Some(peer) = shared.session_peer(&sid) else {
                continue;
            };
            let notif = rmcp::model::ServerNotification::CustomNotification(
                rmcp::model::CustomNotification::new(
                    "winmuse/event",
                    Some(json!({
                        "event": "region_changed",
                        "region": region,
                        "changed_fraction": frac,
                        "narration": line,
                    })),
                ),
            );
            let shared2 = shared.clone();
            let sid2 = sid.clone();
            handle.spawn(async move {
                if peer.send_notification(notif).await.is_err() {
                    shared2.drop_subscription(&sid2);
                }
            });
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
            if !events.is_empty() && !subs_snapshot.is_empty() {
                match shared.tokio_handle() {
                    Some(handle) => {
                        for (topic, params, region) in &events {
                            for (sid, set) in &subs_snapshot {
                                if !set.topics.contains(topic) {
                                    continue;
                                }
                                if *topic == "region_changed" && set.region != *region {
                                    continue;
                                }
                                let Some(peer) = shared.session_peer(sid) else {
                                    continue;
                                };
                                let notif = rmcp::model::ServerNotification::CustomNotification(
                                    rmcp::model::CustomNotification::new(
                                        "winmuse/event",
                                        Some(params.clone()),
                                    ),
                                );
                                let shared2 = shared.clone();
                                let sid2 = sid.clone();
                                handle.spawn(async move {
                                    if peer.send_notification(notif).await.is_err() {
                                        shared2.drop_subscription(&sid2);
                                    }
                                });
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