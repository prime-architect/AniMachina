use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::{Duration, Instant};

use crate::config::Config;

use rmcp::service::Peer;
use rmcp::RoleServer;

/// Screenshot scale state (fork spec section 3): mouse coordinates
/// arrive in the most recent screenshot's pixel space and are
/// converted back to real virtual-desktop pixels with that capture's
/// explicit per-target origin and scale:
/// `real = origin + coord / scale`. The target description is kept
/// so `screen_info` can report exactly which capture coordinates
/// currently refer to.
/// ISO-8601 UTC timestamp for a SystemTime (no chrono in this
/// crate): `YYYY-MM-DDTHH:MM:SSZ`.
pub fn iso8601_time(t: std::time::SystemTime) -> String {
    let secs = t
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

pub fn iso8601_now() -> String {
    iso8601_time(std::time::SystemTime::now())
}

/// Days since 1970-01-01 -> (year, month, day), Howard
/// Hinnant's civil-from-days algorithm.
fn civil_from_days(z_in: i64) -> (i64, u32, u32) {
    let z = z_in + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

#[derive(Default)]
pub struct ScaleState {
    pub scale: f64, // 0.0 = no screenshot taken yet
    pub real_w: u32,
    pub real_h: u32,
    pub scaled_w: u32,
    pub scaled_h: u32,
    /// Real virtual-desktop pixel coordinates of the captured
    /// image's top-left corner.
    pub origin_x: i32,
    pub origin_y: i32,
    /// e.g. "primary", "monitor:2", "window:1234", "virtual_desktop".
    pub target: String,
    /// Prompt 2: the pinnable capture_id of that capture.
    pub capture_id: String,
}

/// What the operation overlay is currently showing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum OverlayMode {
    Active,
    Waiting,
    Cancelled,
}

impl OverlayMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            OverlayMode::Active => "active",
            OverlayMode::Waiting => "waiting",
            OverlayMode::Cancelled => "cancelled",
        }
    }
}

/// Why an operation ended. Recorded on the state so status can
/// report it, and written to the audit log for server-initiated
/// ends (explicit ends are already audit-logged as tool calls).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OpEndReason {
    Explicit,
    IdleTimeout,
    SessionClosed,
    EscCancelled,
    OperatorSuspend,
}

impl OpEndReason {
    pub fn as_str(&self) -> &'static str {
        match self {
            OpEndReason::Explicit => "explicit_end",
            OpEndReason::IdleTimeout => "idle_timeout",
            OpEndReason::SessionClosed => "session_closed",
            OpEndReason::EscCancelled => "esc_cancelled",
            OpEndReason::OperatorSuspend => "operator_suspend",
        }
    }

    /// Auto ends (idle/session-close/suspend) latch `ended` only
    /// until the next acting call, which starts a fresh implicit
    /// operation. An explicit end (and ESC) latch until the next
    /// operation_begin, preserving the original semantics.
    fn is_auto(&self) -> bool {
        matches!(
            self,
            OpEndReason::IdleTimeout
                | OpEndReason::SessionClosed
                | OpEndReason::OperatorSuspend
        )
    }
}

/// Operation session state (the Python server's `_op` dict).
/// Exactly one session owns the operation at a time: the session
/// that began it (operation_begin) or most recently drove it with
/// an acting call. The server ends the operation on its own when
/// the owner closes or goes idle -- clients never have to
/// cooperate for cleanup.
pub struct OpState {
    pub active: bool,    // an operation session is in progress
    pub cancelled: bool, // ESC pressed during the operation
    pub armed: bool,        // F9 pressed (only used with require_local_arm)
    pub awaiting_arm: bool, // operation_begin is waiting for F9
    pub last_call: Option<Instant>,
    pub flash_until: Option<Instant>, // show the cancelled frame tint until then
    pub suspend: u32,                 // >0 while a screenshot is being captured
    pub hwnd: isize,
    pub visible: bool,
    pub shown_mode: Option<OverlayMode>,
    pub label: String,
    pub ended: bool, // operation_end latched off until next operation_begin
    pub owner: Option<String>, // session key that owns this operation
    pub end_reason: Option<OpEndReason>,
    pub esc_calls: u32, // model-backed escalation calls this operation (P11)
    pub input_active: bool, // physical input is being delivered now (P12 glow)
    pub hint_banner_visible: bool, // hint banner window is up (P12, overlay thread)

}

impl Default for OpState {
    fn default() -> Self {
        Self {
            active: false,
            cancelled: false,
            armed: false,
            awaiting_arm: false,
            last_call: None,
            flash_until: None,
            suspend: 0,
            hwnd: 0,
            visible: false,
            shown_mode: None,
            label: String::new(),
            ended: false,
            owner: None,
            end_reason: None,
            esc_calls: 0,
            input_active: false,
            hint_banner_visible: false,
        }
    }
}

/// A queued preview capture (see preview.rs). queue_after_action
/// stores the latest action here; the capture worker takes it
/// after a short settle delay, coalescing bursts of actions into
/// one capture of the most recent one.
pub struct PendingPreview {
    pub label: String,
    pub target_hwnd: isize,
    pub at: std::time::Instant,
}

/// Latest action-preview frame (see preview.rs). The server pushes
/// a frame after each successful action; the preview thread renders
/// it into the small top-right window.
pub struct PreviewState {
    pub rgba: Vec<u8>, // straight-alpha RGBA, w x h
    pub w: u32,
    pub h: u32,
    pub label: String,
    pub target_hwnd: isize, // window the last action acted on
    pub seq: u64,           // bumped on every push
    pub dismissed: bool,    // user clicked Close; hide until next push
    pub pending: Option<PendingPreview>,
    pub suspend: u32, // >0: keep hidden (coordinate action in flight / worker screen capture)
    pub hwnd: isize,
    pub visible: bool,
    pub btn_front: (i32, i32, i32, i32), // x, y, w, h, window coords
    pub btn_close: (i32, i32, i32, i32),
    pub shown_at: Option<std::time::Instant>, // last present time (timeout)
}

impl Default for PreviewState {
    fn default() -> Self {
        Self {
            rgba: Vec::new(),
            w: 0,
            h: 0,
            label: String::new(),
            target_hwnd: 0,
            seq: 0,
            dismissed: false,
            pending: None,
            suspend: 0,
            hwnd: 0,
            visible: false,
            btn_front: (0, 0, 0, 0),
            btn_close: (0, 0, 0, 0),
            shown_at: None,
        }
    }
}

pub const CANCELLED_MSG: &str = "CANCELLED: the user pressed ESC and stopped the operation. \
Do not retry any action. Report the cancellation to the user; \
call operation_begin only for a new, user-approved operation.";

// Operation auto-off is governed by [operator]
// control_idle_expiry_seconds (cfg.control_idle_s), enforced by
// Shared::reap_operation_at from the failsafe watchdog -- not by
// the overlay UI thread.

/// Client sessions idle longer than this are forgotten.
pub const SESSION_PRUNE_AGE: Duration = Duration::from_secs(600);

/// Stuck-input failsafe watchdog (C1): a session with an input
/// operation in flight that has been silent longer than the
/// configured window gets every held input released, with the
/// release written to the audit log. Also prunes stale sessions.
pub fn spawn_failsafe_watchdog(shared: Arc<Shared>) {
    std::thread::spawn(move || loop {
        std::thread::sleep(Duration::from_secs(1));
        let (silence_s, audit_on) = {
            let cfg = shared.config.read().unwrap();
            (cfg.failsafe_silence_s.max(1), cfg.audit_enabled)
        };
        let silence = Duration::from_secs(silence_s);
        let now = Instant::now();
        // Operation lifecycle (server-owned): end operations whose
        // owning session closed or went idle past control_idle_s.
        shared.reap_operation_at(now);
        let targets: Vec<String> = {
            let ops = shared.active_ops.lock().unwrap();
            let sessions = shared.sessions.lock().unwrap();
            ops.iter()
                .filter(|(id, op)| {
                    let idle = sessions
                        .get(*id)
                        .map(|s| now.duration_since(s.last_seen))
                        .unwrap_or_else(|| now.duration_since(op.started));
                    idle >= silence
                })
                .map(|(id, _)| id.clone())
                .collect()
        };
        for id in targets {
            let detail = crate::input::release_all_physical();
            if audit_on {
                if let Ok(cfg) = shared.config.read() {
                    crate::audit::log_full(
                        &shared.audit_path,
                        "failsafe_release",
                        cfg.profile.as_str(),
                        "failsafe",
                        &serde_json::json!({"session": id, "detail": detail}),
                        None,
                        false,
                    );
                }
            }
            shared.untrack_op(&id);
        }
        if let Ok(mut m) = shared.sessions.lock() {
            m.retain(|_, s| now.duration_since(s.last_seen) < SESSION_PRUNE_AGE);
        }
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_touch_and_prune() {
        let sh = Shared::new(
            crate::config::Config::default(),
            std::path::PathBuf::from("audit.jsonl"),
        );
        let t0 = Instant::now();
        let k = sh.touch_session_at(Some("s1".into()), "c@1".into(), None, t0);
        assert_eq!(k, "s1");
        assert_eq!(sh.session_label("s1").as_deref(), Some("c@1"));
        let ka = sh.touch_session_at(None, "d@2".into(), None, t0);
        assert!(ka.starts_with("anon-"));
        let t1 = t0 + Duration::from_secs(601);
        sh.touch_session_at(Some("s2".into()), "e@3".into(), None, t1);
        assert!(sh.session_label("s1").is_none());
        assert_eq!(sh.session_label("s2").as_deref(), Some("e@3"));
    }

    #[test]
    fn op_guard_tracks_and_clears() {
        let sh = Shared::new(
            crate::config::Config::default(),
            std::path::PathBuf::from("audit.jsonl"),
        );
        {
            let _g = sh.guard_op("s1", "drag");
            assert!(sh.active_ops.lock().unwrap().contains_key("s1"));
        }
        assert!(!sh.active_ops.lock().unwrap().contains_key("s1"));
    }

    #[test]
    fn control_lease_expiry_detected_for_holder() {
        let sh = Shared::new(
            crate::config::Config::default(),
            std::path::PathBuf::from("audit.jsonl"),
        );
        let t0 = Instant::now();
        let exp = Duration::from_secs(120);
        assert!(sh.control_acquire_at("a", "A@1", exp, t0).is_ok());
        assert!(!sh.control_expired_for("a", exp, t0));
        assert!(!sh.control_expired_for("b", exp, t0));
        let t1 = t0 + Duration::from_secs(121);
        assert!(sh.control_expired_for("a", exp, t1));
        assert!(!sh.control_expired_for("b", exp, t1));
        // Another session taking over ends the expired lease.
        assert!(sh.control_acquire_at("b", "B@1", exp, t1).is_ok());
        assert!(!sh.control_expired_for("a", exp, t1));
    }

    #[test]
    fn control_lock_arbitration() {
        let sh = Shared::new(
            crate::config::Config::default(),
            std::path::PathBuf::from("audit.jsonl"),
        );
        let t0 = Instant::now();
        let exp = Duration::from_secs(120);
        assert!(sh.control_acquire_at("a", "A@1", exp, t0).is_ok());
        let err = sh.control_acquire_at("b", "B@1", exp, t0).unwrap_err();
        assert_eq!(err, ("a".to_string(), "A@1".to_string()));
        assert!(!sh.control_release("b"));
        assert!(sh.control_release("a"));
        // Release ends the lock at once: the next session takes
        // it on the same tick, with no idle wait (the completed-
        // use release rule).
        assert!(sh.control_acquire_at("b", "B@1", exp, t0).is_ok());
        assert!(sh.control_release("b"));
        assert!(sh.control_acquire_at("a", "A@1", exp, t0).is_ok());
        // After idle expiry the lock can be taken by another.
        let t1 = t0 + Duration::from_secs(121);
        assert!(sh.control_acquire_at("a", "A@1", exp, t1).is_ok());
    }
}

/// Start/stop control for the HTTP server, flipped from the tray
/// menu and executed by the supervisor task in main.
pub struct ServerControl {
    pub desired: AtomicBool,
    pub running: AtomicBool,
    /// Operator override (A3): while true, input dispatch refuses.
    pub suspended: AtomicBool,
}

impl Default for ServerControl {
    fn default() -> Self {
        Self {
            desired: AtomicBool::new(true),
            running: AtomicBool::new(false),
            suspended: AtomicBool::new(false),
        }
    }
}

/// One connected MCP client session, recorded on every tool
/// call from the transport session id and the client_info
/// label. The Peer clone lets background watchers push
/// notifications to this client (C4).
#[derive(Clone)]
pub struct SessionInfo {
    pub id: String,
    pub label: String,
    pub last_seen: Instant,
    pub peer: Option<Peer<RoleServer>>,
}

/// The most recent user-presence handoff decision.
#[derive(Clone, Debug)]
pub struct HandoffRecord {
    pub shown: bool,
    pub result: String,
    pub idle_seconds: Option<f64>,
}

pub struct Shared {
    pub scale: Mutex<ScaleState>,
    pub op: Mutex<OpState>,
    pub preview: Mutex<PreviewState>,
    pub preview_cv: Condvar,
    pub config: RwLock<Config>,
    pub audit_path: PathBuf,
    pub control: ServerControl,
    /// The address the server is currently bound to, for status.
    pub listen: RwLock<Option<String>>,
    /// Layout signature of the last capture/report, per
    /// session (B4): one client's capture must not consume
    /// another client's layout-change notice (spec 9.1).
    pub last_layout_sig: Mutex<std::collections::HashMap<String, String>>,
    /// Launch topology baseline (spec 9.1): per-display test
    /// capture results recorded at startup and re-recorded on
    /// layout change, served in the health report.
    pub launch_baseline: Mutex<Option<String>>,
    /// Most recent tool call (name + time) for the A3 tray display.
    pub last_action: Mutex<Option<(String, Instant)>>,
    /// Monotonic sequence for audit frame file names (A4).
    pub audit_seq: AtomicU64,
    /// Persistent named shell sessions (fork spec section 4).
    pub shells: crate::exec::ShellMap,
    /// Connected client sessions by transport session id.
    pub sessions: Mutex<std::collections::HashMap<String, SessionInfo>>,
    /// In-flight input operations by session (C1 failsafe).
    pub active_ops: Mutex<std::collections::HashMap<String, ActiveOp>>,
    /// Session holding the input lock, if any (C2).
    pub control_lock: Mutex<Option<ControlHolder>>,
    /// File-backed capture cache (C10).
    pub captures: crate::captures::CaptureCache,
    pub jobs: Arc<crate::jobs::Jobs>,
    pub event_log: Arc<crate::events::EventLog>,
    /// Most recent marked capture per session (C3).
    pub last_marks: Mutex<std::collections::HashMap<String, MarksState>>,
    /// Event subscriptions by session (C4).
    pub subscriptions:
        Mutex<std::collections::HashMap<String, crate::events::SubscriptionSet>>,
    /// Bounded per-session outbound event queues (subscription
    /// backpressure, section 5.3).
    pub event_queues:
        Mutex<std::collections::HashMap<String, crate::events::EventQueue>>,
    /// Scoped browser runtime grants (section 4.9): keyed by
    /// (session, browser lower, profile lower). Task grants
    /// end at operation_end; session grants at subscription drop.
    pub browser_grants: Mutex<
        std::collections::HashMap<(String, String, String), crate::browser::BrowserGrantScope>,
    >,
    /// Last UI snapshot per session for diffing (C5).
    pub snapshots:
        Mutex<std::collections::HashMap<String, SnapshotState>>,
    /// Tokio runtime handle for pushing notifications (C4).
    pub tokio_handle: Mutex<Option<tokio::runtime::Handle>>,
    /// In-flight chunked transfers (C8).
    pub transfers: crate::transfers::TransferRegistry,
    /// Scoped client token store (C7).
    pub tokens: crate::tokens::TokenStore,
    /// OAuth clients and issued tokens (integrated MCP OAuth).
    pub oauth: crate::oauth::OAuthStore,
    /// Fallback session counter when no transport id is visible.
    pub anon_seq: AtomicU64,
    /// Raw texts of trimmed tool results by result id, with the
    /// instant stored (fetch_raw_result TTL, capped count).
    pub trim_store: Mutex<std::collections::HashMap<String, (Instant, String)>>,
    pub trim_seq: AtomicU64,
    /// Last browser snapshot references (D1): ref id -> CDP
    /// backendDOMNodeId. Replaced wholesale by each browser_snapshot.
    pub browser_refs: Mutex<std::collections::HashMap<String, (String, i64)>>,
    /// Last handoff gate decision at operation_begin (see handoff.rs).
    pub handoff_last: Mutex<Option<HandoffRecord>>,
    /// When the handoff was last approved (explicitly or by
    /// timeout); prompts are suppressed for the cooldown window.
    pub handoff_approved_at: Mutex<Option<Instant>>,
    /// True while the handoff prompt window is on screen. A
    /// concurrent input call (the operator answering through a
    /// second call) delivers without re-entering the gate.
    pub handoff_prompt_active: AtomicBool,
}

/// One flattened snapshot node kept for diffing (C5).
#[derive(Clone, Debug, PartialEq)]
pub struct SnapNode {
    pub ref_id: String,
    pub name: String,
    pub control_type: String,
    pub automation_id: String,
    pub rect: [i32; 4],
    pub enabled: bool,
    pub offscreen: bool,
}

/// A session's last UI snapshot for diffing (C5).
#[derive(Clone, Debug)]
pub struct SnapshotState {
    pub base_id: String,
    pub nodes: std::collections::HashMap<String, SnapNode>,
}

/// One numbered mark from a set-of-marks capture (C3).
#[derive(Clone, Debug)]
pub struct MarkEntry {
    pub mark: usize,
    pub ref_id: String,
    pub name: String,
    pub role: String,
    pub rect: [i32; 4],
}

/// A session's most recent marked capture (C3).
#[derive(Clone, Debug)]
pub struct MarksState {
    pub capture_id: String,
    pub marks: Vec<MarkEntry>,
}

/// An input operation currently in flight for a session (C1).
#[derive(Clone, Debug)]
pub struct ActiveOp {
    pub tool: String,
    pub started: Instant,
}

/// Drop guard clearing a session's in-flight op record (C1).
pub struct OpGuard<'a> {
    shared: &'a Shared,
    session: String,
}

impl Drop for OpGuard<'_> {
    fn drop(&mut self) {
        self.shared.untrack_op(&self.session);
    }
}


/// RAII marker for physical-input delivery (Prompt 12): sets
/// OpState.input_active for the guard's lifetime so the overlay
/// thread shows the glow (input_only mode) exactly while a
/// mouse/keyboard tool is delivering. Drop clears it on every
/// return path, so the glow can never leak.
pub struct InputActiveGuard<'a> {
    shared: &'a Shared,
}

impl Drop for InputActiveGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut op) = self.shared.op.lock() {
            op.input_active = false;
        }
    }
}

/// The session currently holding the input lock (C2).
#[derive(Clone, Debug)]
pub struct ControlHolder {
    pub session: String,
    pub label: String,
    pub since: Instant,
    pub last_input: Instant,
}

impl Shared {
    pub fn new(config: Config, audit_path: PathBuf) -> Self {
        crate::audit::set_max_bytes(config.audit_max_bytes);
        crate::capture::set_backend_pref(
            crate::capture::BackendPref::parse(&config.capture_backend)
                .unwrap_or(crate::capture::BackendPref::Auto),
        );
        let ttl_s = config.captures_ttl_s.max(1);
        let sh = Self {
            scale: Mutex::new(ScaleState::default()),
            op: Mutex::new(OpState::default()),
            preview: Mutex::new(PreviewState::default()),
            preview_cv: Condvar::new(),
            config: RwLock::new(config),
            audit_path,
            control: ServerControl::default(),
            listen: RwLock::new(None),
            last_layout_sig: Mutex::new(Default::default()),
            launch_baseline: Mutex::new(None),
            last_action: Mutex::new(None),
            audit_seq: AtomicU64::new(0),
            shells: Arc::new(Mutex::new(std::collections::HashMap::new())),
            sessions: Mutex::new(Default::default()),
            active_ops: Mutex::new(Default::default()),
            control_lock: Mutex::new(None),
            captures: crate::captures::CaptureCache::new(crate::captures::cache_dir()),
            jobs: Arc::new(crate::jobs::Jobs::new()),
            event_log: Arc::new(crate::events::EventLog::new()),
            last_marks: Mutex::new(Default::default()),
            subscriptions: Mutex::new(Default::default()),
            event_queues: Mutex::new(Default::default()),
            browser_grants: Mutex::new(Default::default()),
            snapshots: Mutex::new(Default::default()),
            tokio_handle: Mutex::new(None),
            transfers: crate::transfers::TransferRegistry::new(),
            tokens: crate::tokens::TokenStore::new(crate::tokens::store_path()),
            oauth: crate::oauth::OAuthStore::new(crate::oauth::store_path()),
            anon_seq: AtomicU64::new(0),
            trim_store: Mutex::new(Default::default()),
            trim_seq: AtomicU64::new(0),
            browser_refs: Mutex::new(Default::default()),
            handoff_last: Mutex::new(None),
            handoff_approved_at: Mutex::new(None),
            handoff_prompt_active: AtomicBool::new(false),
        };
        let (kept, deleted) =
            sh.captures.startup_sweep(std::time::Duration::from_secs(ttl_s));
        if kept > 0 || deleted > 0 {
            tracing::info!("capture cache startup sweep: cleared {deleted} crash leftovers");
        }
        sh
    }

    pub fn to_real(&self, x: i64, y: i64) -> (i32, i32) {
        self.to_real_explicit(x, y, false)
    }

    /// Map a tool coordinate to a real virtual-desktop pixel. With
    /// `real_coordinates`, (x, y) already are real pixels and pass
    /// through unchanged; otherwise they are in the most recent
    /// screenshot's pixel space for its explicit target.
    pub fn to_real_explicit(&self, x: i64, y: i64, real_coordinates: bool) -> (i32, i32) {
        if real_coordinates {
            return (x.clamp(i32::MIN as i64, i32::MAX as i64) as i32,
                    y.clamp(i32::MIN as i64, i32::MAX as i64) as i32);
        }
        let st = self.scale.lock().unwrap();
        if st.scale > 0.0 {
            let s = st.scale;
            (
                st.origin_x + (x as f64 / s).round() as i32,
                st.origin_y + (y as f64 / s).round() as i32,
            )
        } else {
            // No screenshot yet: coordinates are real pixels in the
            // primary monitor's space.
            let (ox, oy) = crate::monitors::primary_monitor()
                .map(|m| (m.left, m.top))
                .unwrap_or((0, 0));
            (ox + x as i32, oy + y as i32)
        }
    }

    /// Record the handoff decision for operation_status and, on
    /// approval (explicit or by timeout), start the cooldown.
    pub fn handoff_record(
        &self,
        shown: bool,
        result: &str,
        idle_seconds: Option<f64>,
        approved: bool,
    ) {
        *self.handoff_last.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(HandoffRecord {
                shown,
                result: result.to_string(),
                idle_seconds,
            });
        if approved {
            *self.handoff_approved_at.lock().unwrap_or_else(|e| e.into_inner()) =
                Some(Instant::now());
        }
    }

    pub fn handoff_snapshot(&self) -> Option<HandoffRecord> {
        self.handoff_last
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn handoff_cooldown_active(&self, cooldown_s: u64) -> bool {
        self.handoff_approved_at
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .map_or(false, |t| t.elapsed() < Duration::from_secs(cooldown_s))
    }

    /// Settle an unevaluated gate at operation end: a pending
    /// snapshot becomes "not_required" (no prompt was shown and
    /// no audit entry is written - the gate never resolved).
    pub fn handoff_settle_unresolved(&self) {
        let mut last = self.handoff_last.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(rec) = last.as_mut() {
            if rec.result == "pending" {
                rec.result = "not_required".to_string();
                rec.shown = false;
            }
        }
    }

    /// Compare the current layout with this session's last
    /// capture/report signature, store the new one, and report
    /// whether it changed (supplement B4). The first call for a
    /// session only sets its baseline.
    pub fn note_layout(&self, session: &str, mons: &[crate::monitors::MonitorInfo]) -> bool {
        let sig = crate::monitors::layout_signature(mons);
        let mut guard = self.last_layout_sig.lock().unwrap_or_else(|e| e.into_inner());
        let changed = matches!(guard.get(session), Some(old) if *old != sig);
        guard.insert(session.to_string(), sig);
        changed
    }

    /// Probe every display once and store the result as the
    /// launch/topology baseline (spec 9.1 launch verification).
    pub fn refresh_launch_baseline(&self) {
        let probes = crate::capture::probe_monitors();
        let value = serde_json::json!({
            "at": crate::audit::now_iso8601(),
            "monitors": probes.iter().map(|p| serde_json::json!({
                "index": p.index, "device": p.device_name,
                "identity": p.identity, "identity_certain": p.identity_certain,
                "ok": p.ok, "backend": p.backend, "error": p.error,
            })).collect::<Vec<_>>(),
        });
        *self.launch_baseline.lock().unwrap_or_else(|e| e.into_inner()) =
            Some(value.to_string());
    }

    /// Record the most recent tool call for the tray tooltip and
    /// menu (A3). Best-effort: contention drops the note.
    pub fn note_action(&self, name: &str) {
        if let Ok(mut last) = self.last_action.try_lock() {
            *last = Some((name.to_string(), Instant::now()));
        }
    }

    /// Register/touch a client session and return its key.
    /// Sessions idle longer than the prune age are dropped
    /// lazily here; the C1 watchdog also prunes on a timer.
    pub fn touch_session(
        &self,
        id: Option<String>,
        label: String,
        peer: Option<Peer<RoleServer>>,
    ) -> String {
        self.touch_session_at(id, label, peer, Instant::now())
    }

    pub fn touch_session_at(
        &self,
        id: Option<String>,
        label: String,
        peer: Option<Peer<RoleServer>>,
        now: Instant,
    ) -> String {
        let key = match id {
            Some(i) if !i.is_empty() => i,
            _ => format!(
                "anon-{}",
                self.anon_seq
                    .fetch_add(1, std::sync::atomic::Ordering::Relaxed)
            ),
        };
        if let Ok(mut map) = self.sessions.lock() {
            map.retain(|_, s| now.duration_since(s.last_seen) < SESSION_PRUNE_AGE);
            let entry = map.entry(key.clone()).or_insert(SessionInfo {
                id: key.clone(),
                label: label.clone(),
                last_seen: now,
                peer: None,
            });
            entry.label = label;
            entry.last_seen = now;
            if peer.is_some() {
                entry.peer = peer;
            }
        }
        if let Ok(mut snaps) = self.snapshots.lock() {
            if let Ok(sessions) = self.sessions.lock() {
                snaps.retain(|id, _| sessions.contains_key(id));
            }
        }
        key
    }

    pub fn session_label(&self, id: &str) -> Option<String> {
        self.sessions
            .lock()
            .ok()
            .and_then(|m| m.get(id).map(|s| s.label.clone()))
    }

    /// (id, label, idle seconds) for every live session,
    /// least idle first.
    pub fn sessions_snapshot(&self) -> Vec<(String, String, u64)> {
        let now = Instant::now();
        // Prune aged-out sessions for real (not just from the
        // listing) and evict their per-session state.
        let (mut out, evicted): (Vec<(String, String, u64)>, Vec<String>) =
            match self.sessions.lock() {
                Ok(mut m) => {
                    let mut evicted = Vec::new();
                    m.retain(|id, s| {
                        let live = now.duration_since(s.last_seen) < SESSION_PRUNE_AGE;
                        if !live {
                            evicted.push(id.clone());
                        }
                        live
                    });
                    (
                        m.values()
                            .map(|s| {
                                (
                                    s.id.clone(),
                                    s.label.clone(),
                                    now.duration_since(s.last_seen).as_secs(),
                                )
                            })
                            .collect(),
                        evicted,
                    )
                }
                Err(_) => (Vec::new(), Vec::new()),
            };
        for id in &evicted {
            self.drop_subscription(id);
        }
        out.sort_by_key(|(_, _, idle)| *idle);
        out
    }

    pub fn session_peer(&self, id: &str) -> Option<Peer<RoleServer>> {
        self.sessions
            .lock()
            .ok()
            .and_then(|m| m.get(id).and_then(|s| s.peer.clone()))
    }

    pub fn set_marks(&self, session: &str, state: MarksState) {
        if let Ok(mut m) = self.last_marks.lock() {
            m.insert(session.to_string(), state);
        }
    }

    pub fn mark_entry(&self, session: &str, mark: usize) -> Option<MarkEntry> {
        self.last_marks
            .lock()
            .ok()
            .and_then(|m| m.get(session).cloned())
            .and_then(|s| s.marks.into_iter().find(|e| e.mark == mark))
    }

    pub fn mark_ref(&self, session: &str, mark: usize) -> Option<String> {
        self.mark_entry(session, mark).map(|e| e.ref_id)
    }

    /// Delete-on-acknowledge for a marked capture (C10/C3):
    /// the file goes away once a mark action lands; the
    /// in-memory map stays until the next marked capture.
    pub fn ack_mark_capture(&self, session: &str) {
        let cap_id = {
            let mut m = match self.last_marks.lock() {
                Ok(m) => m,
                Err(_) => return,
            };
            match m.get_mut(session) {
                Some(s) if !s.capture_id.is_empty() => std::mem::take(&mut s.capture_id),
                _ => String::new(),
            }
        };
        if !cap_id.is_empty() {
            self.captures.discard(&cap_id);
        }
    }

    /// Store a trimmed result's raw text for later retrieval
    /// (fetch_raw_result). Returns the result id. Expired and
    /// excess entries are pruned on store.
    pub fn store_raw_result(&self, text: String, ttl: Duration) -> String {
        let seq = self.trim_seq.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let id = format!("raw-{seq}-{nanos}");
        let now = Instant::now();
        if let Ok(mut m) = self.trim_store.lock() {
            m.retain(|_, (at, _)| now.duration_since(*at) < ttl);
            while m.len() >= 64 {
                let oldest = m
                    .iter()
                    .min_by_key(|(_, (at, _))| *at)
                    .map(|(k, _)| k.clone());
                match oldest {
                    Some(k) => {
                        m.remove(&k);
                    }
                    None => break,
                }
            }
            m.insert(id.clone(), (now, text));
        }
        id
    }

    /// Retrieve a stored raw result within its TTL.
    pub fn fetch_raw_result(&self, id: &str, ttl: Duration) -> Option<String> {
        if let Ok(mut m) = self.trim_store.lock() {
            let hit = m
                .get(id)
                .filter(|(at, _)| Instant::now().duration_since(*at) < ttl)
                .map(|(_, t)| t.clone());
            if hit.is_none() {
                m.remove(id);
            }
            hit
        } else {
            None
        }
    }

    /// Merge a subscription into the session's set (C4);
    /// returns the resulting topics, sorted.
    pub fn subscribe(
        &self,
        session: &str,
        set: crate::events::SubscriptionSet,
    ) -> Vec<String> {
        if let Ok(mut m) = self.subscriptions.lock() {
            let entry = m.entry(session.to_string()).or_insert(
                crate::events::SubscriptionSet {
                    topics: Default::default(),
                    region: None,
                    threshold: 0.05,
                    narrate: false,
                },
            );
            entry.topics.extend(set.topics);
            entry.narrate = entry.narrate || set.narrate;
            if set.region.is_some() {
                entry.region = set.region;
            }
            entry.threshold = set.threshold;
            entry.topics_sorted()
        } else {
            Vec::new()
        }
    }

    /// Remove topics (all when None) from a session's
    /// subscription; returns what remains.
    pub fn unsubscribe(&self, session: &str, topics: Option<Vec<String>>) -> Vec<String> {
        if let Ok(mut m) = self.subscriptions.lock() {
            match topics {
                None => {
                    m.remove(session);
                    Vec::new()
                }
                Some(ts) => {
                    if let Some(s) = m.get_mut(session) {
                        for t in &ts {
                            s.topics.remove(t);
                        }
                        if s.topics.is_empty() {
                            m.remove(session);
                            return Vec::new();
                        }
                        return s.topics_sorted();
                    }
                    Vec::new()
                }
            }
        } else {
            Vec::new()
        }
    }

    /// Active browser grant scope for (session, instance), if any.
    pub fn browser_grant(
        &self,
        session: &str,
        browser: &str,
        profile_dir: &str,
    ) -> Option<crate::browser::BrowserGrantScope> {
        let key = (
            session.to_string(),
            browser.to_lowercase(),
            profile_dir.to_lowercase(),
        );
        self.browser_grants
            .lock()
            .ok()
            .and_then(|m| m.get(&key).copied())
    }

    pub fn set_browser_grant(
        &self,
        session: &str,
        browser: &str,
        profile_dir: &str,
        scope: crate::browser::BrowserGrantScope,
    ) {
        if let Ok(mut m) = self.browser_grants.lock() {
            m.insert(
                (
                    session.to_string(),
                    browser.to_lowercase(),
                    profile_dir.to_lowercase(),
                ),
                scope,
            );
        }
    }

    /// End every task-scoped browser grant for a session
    /// (called at operation_end).
    pub fn clear_task_grants(&self, session: &str) {
        use crate::browser::BrowserGrantScope;
        if let Ok(mut m) = self.browser_grants.lock() {
            m.retain(|(s, _, _), scope| !(s == session && *scope == BrowserGrantScope::Task));
        }
    }

    /// End every browser grant for a session (subscription drop).
    pub fn clear_session_grants(&self, session: &str) {
        if let Ok(mut m) = self.browser_grants.lock() {
            m.retain(|(s, _, _), _| s != session);
        }
    }

    pub fn drop_subscription(&self, session: &str) {
        // A finished session takes its operation with it.
        self.end_operation_if_owner(session, OpEndReason::SessionClosed);
        if let Ok(mut m) = self.subscriptions.lock() {
            m.remove(session);
        }
        if let Ok(mut q) = self.event_queues.lock() {
            q.remove(session);
        }
        self.clear_session_grants(session);
        // Called on dead-peer send failure (and by the age
        // prune): the session itself is finished, evict it.
        if let Ok(mut s) = self.sessions.lock() {
            s.remove(session);
        }
        if let Ok(mut marks) = self.last_marks.lock() {
            marks.remove(session);
        }
    }

    pub fn subscriptions_snapshot_sets(
        &self,
    ) -> Vec<(String, crate::events::SubscriptionSet)> {
        match self.subscriptions.lock() {
            Ok(m) => m.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            Err(_) => Vec::new(),
        }
    }

    /// (session, label, topics) for the health report.
    pub fn subscriptions_snapshot(&self) -> Vec<(String, String, Vec<String>)> {
        self.subscriptions_snapshot_sets()
            .into_iter()
            .map(|(id, s)| {
                let label = self.session_label(&id).unwrap_or_else(|| id.clone());
                (id, label, s.topics_sorted())
            })
            .collect()
    }

    pub fn get_snapshot(&self, session: &str) -> Option<SnapshotState> {
        self.snapshots
            .lock()
            .ok()
            .and_then(|m| m.get(session).cloned())
    }

    pub fn set_snapshot(&self, session: &str, state: SnapshotState) {
        if let Ok(mut m) = self.snapshots.lock() {
            m.insert(session.to_string(), state);
        }
    }

    pub fn set_tokio_handle(&self, h: tokio::runtime::Handle) {
        if let Ok(mut g) = self.tokio_handle.lock() {
            *g = Some(h);
        }
    }

    pub fn tokio_handle(&self) -> Option<tokio::runtime::Handle> {
        self.tokio_handle
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    /// Mark an input operation in flight for a session (C1);
    /// the returned guard untracks it on drop.
    pub fn guard_input_active(&self) -> InputActiveGuard<'_> {
        if let Ok(mut op) = self.op.lock() {
            op.input_active = true;
        }
        InputActiveGuard { shared: self }
    }

    pub fn guard_op<'a>(&'a self, session: &str, tool: &str) -> OpGuard<'a> {
        self.track_op(session, tool);
        OpGuard {
            shared: self,
            session: session.to_string(),
        }
    }

    pub fn track_op(&self, session: &str, tool: &str) {
        if let Ok(mut m) = self.active_ops.lock() {
            m.insert(
                session.to_string(),
                ActiveOp {
                    tool: tool.to_string(),
                    started: Instant::now(),
                },
            );
        }
    }

    pub fn untrack_op(&self, session: &str) {
        if let Ok(mut m) = self.active_ops.lock() {
            m.remove(session);
        }
    }

    /// Try to acquire/refresh the input lock for a session (C2).
    /// Ok(()) = caller holds it; Err((holder session, holder
    /// label)) = another live session holds it. An expired
    /// holder is replaced silently.
    pub fn control_acquire(
        &self,
        session: &str,
        label: &str,
        expiry: Duration,
    ) -> Result<(), (String, String)> {
        self.control_acquire_at(session, label, expiry, Instant::now())
    }

    pub fn control_acquire_at(
        &self,
        session: &str,
        label: &str,
        expiry: Duration,
        now: Instant,
    ) -> Result<(), (String, String)> {
        let mut lock = self.control_lock.lock().unwrap();
        match &mut *lock {
            Some(h) if h.session == session => {
                h.last_input = now;
                Ok(())
            }
            Some(h) if now.duration_since(h.last_input) <= expiry => {
                Err((h.session.clone(), h.label.clone()))
            }
            _ => {
                *lock = Some(ControlHolder {
                    session: session.to_string(),
                    label: label.to_string(),
                    since: now,
                    last_input: now,
                });
                Ok(())
            }
        }
    }

    /// Release the input lock if the caller holds it.
    pub fn control_release(&self, session: &str) -> bool {
        let mut lock = self.control_lock.lock().unwrap();
        match &*lock {
            Some(h) if h.session == session => {
                *lock = None;
                true
            }
            _ => false,
        }
    }

    /// Current holder as (session, label, idle seconds); None
    /// when free or expired.
    pub fn control_holder(&self, expiry: Duration) -> Option<(String, String, u64)> {
        let now = Instant::now();
        let lock = self.control_lock.lock().unwrap();
        match &*lock {
            Some(h) if now.duration_since(h.last_input) <= expiry => Some((
                h.session.clone(),
                h.label.clone(),
                now.duration_since(h.last_input).as_secs(),
            )),
            _ => None,
        }
    }

    /// True when `session` still records the lock but its
    /// idle time exceeded the expiry (the lease lapsed and
    /// the next acquire by anyone silently replaces it).
    pub fn control_expired_for(
        &self,
        session: &str,
        expiry: Duration,
        now: Instant,
    ) -> bool {
        let lock = self.control_lock.lock().unwrap();
        match &*lock {
            Some(h) if h.session == session => {
                now.duration_since(h.last_input) > expiry
            }
            _ => false,
        }
    }

    /// Mark activity; auto-begin an operation on any tool call
    /// (unless the user has cancelled — only operation_begin
    /// re-arms — or local arming is required and has not happened).
    /// Mark activity from `session`; auto-begin (or adopt) an
    /// operation on an acting call. The calling session becomes
    /// the owner: it is the session now driving the overlay. An
    /// auto-ended operation (idle/session-close/suspend) re-arms
    /// implicitly here; an explicit end or ESC cancellation still
    /// latches until the next operation_begin.
    pub fn op_touch_session(&self, session: &str) {
        let fresh = {
            let require_arm = self.config.read().unwrap().require_local_arm;
            let mut op = self.op.lock().unwrap();
            op.last_call = Some(Instant::now());
            if op.cancelled {
                return;
            }
            if op.ended {
                match op.end_reason {
                    Some(r) if r.is_auto() => {
                        op.ended = false;
                        op.end_reason = None;
                    }
                    _ => return,
                }
            }
            if require_arm && !op.armed {
                if op.owner.is_none() && op.awaiting_arm {
                    op.owner = Some(session.to_string());
                }
                return;
            }
            let fresh = !op.active;
            op.active = true;
            op.esc_calls = 0;
            op.input_active = false;
            op.owner = Some(session.to_string());
            fresh
        };
        // A fresh (implicitly begun) operation re-arms the
        // handoff gate; the record happens after the op lock is
        // released to keep lock ordering one-way.
        if fresh {
            self.handoff_record(false, "pending", None, false);
        }
    }

    /// Touch, then return the cancellation message if the user has
    /// cancelled with ESC.
    pub fn op_gate(&self, session: &str) -> Option<&'static str> {
        self.op_touch_session(session);
        let op = self.op.lock().unwrap();
        if op.cancelled {
            Some(CANCELLED_MSG)
        } else {
            None
        }
    }

    /// End the current operation (if any) for `reason`, clearing
    /// the overlay/preview drivers (active/awaiting), the owner's
    /// control lock and task-scoped browser grants. Server-
    /// initiated ends are audit-logged with the reason. Returns
    /// the (owner, label) that ended, or None if nothing was
    /// active. `expected_last_call`, when given, only ends the
    /// operation if nobody drove it since the caller looked
    /// (watchdog race guard).
    pub fn end_operation_inner(
        &self,
        reason: OpEndReason,
        expected_last_call: Option<Option<Instant>>,
    ) -> Option<(Option<String>, String)> {
        let (owner, label) = {
            let mut op = self.op.lock().unwrap();
            if !op.active && !op.awaiting_arm {
                return None;
            }
            if let Some(exp) = expected_last_call {
                if op.last_call != exp {
                    return None;
                }
            }
            let owner = op.owner.take();
            let label = std::mem::take(&mut op.label);
            op.active = false;
            op.esc_calls = 0;
            op.input_active = false;
            op.awaiting_arm = false;
            op.armed = false;
            op.ended = true;
            op.end_reason = Some(reason);
            op.flash_until = None;
            (owner, label)
        };
        // An operation that ended with the handoff gate never
        // evaluated settles to "not_required" (no audit entry).
        self.handoff_settle_unresolved();
        if let Some(o) = &owner {
            self.control_release(o);
            self.clear_task_grants(o);
            if reason == OpEndReason::SessionClosed {
                self.clear_session_grants(o);
            }
        }
        {
            let mut pv = self.preview.lock().unwrap();
            pv.seq = 0;
            pv.rgba.clear();
            pv.pending = None;
            pv.dismissed = false;
            pv.visible = false;
        }
        if reason != OpEndReason::Explicit {
            let (profile, audit_on) = {
                let cfg = self.config.read().unwrap();
                (cfg.profile.as_str().to_string(), cfg.audit_enabled)
            };
            if audit_on {
                crate::audit::log_full(
                    &self.audit_path,
                    "operation_end",
                    &profile,
                    reason.as_str(),
                    &serde_json::json!({
                        "reason": reason.as_str(),
                        "owner_session": owner,
                        "label": label,
                    }),
                    None,
                    false,
                );
            }
        }
        Some((owner, label))
    }

    /// End the operation only if `session` owns it.
    pub fn end_operation_if_owner(
        &self,
        session: &str,
        reason: OpEndReason,
    ) -> bool {
        let owned = {
            let op = self.op.lock().unwrap();
            (op.active || op.awaiting_arm)
                && op.owner.as_deref() == Some(session)
        };
        owned && self.end_operation_inner(reason, None).is_some()
    }

    /// End whatever operation is live (operator suspend path).
    pub fn end_operation_any(&self, reason: OpEndReason) -> bool {
        self.end_operation_inner(reason, None).is_some()
    }

    /// Owner conflict for operation_end: Some(owner) when a live
    /// operation belongs to a different session.
    pub fn op_owner_conflict(&self, session: &str) -> Option<String> {
        let op = self.op.lock().unwrap();
        if op.active || op.awaiting_arm {
            if let Some(o) = &op.owner {
                if o != session {
                    return Some(o.clone());
                }
            }
        }
        None
    }

    /// Forget a session's tracking entry (health listing) without
    /// touching its grants, so a returning session re-touches
    /// under the same transport id with grants intact.
    fn forget_session_tracking(&self, session: &str) {
        if let Ok(mut m) = self.sessions.lock() {
            m.remove(session);
        }
        if let Ok(mut m) = self.snapshots.lock() {
            m.remove(session);
        }
    }

    /// Full teardown for a closed transport session: end its
    /// operation (session_closed) and drop all per-session state.
    pub fn on_session_closed(&self, session: &str) {
        self.drop_subscription(session);
    }

    /// Server-owned operation auto-off. Ends the live operation
    /// when the owning session is gone (session_closed) or no
    /// acting call has arrived for control_idle_s (idle_timeout);
    /// an ESC-cancelled operation ends once its flash passes
    /// (esc_cancelled). Called from the watchdog tick and lazily
    /// before operation_status/operation_end read state. Returns
    /// true when an operation ended.
    pub fn reap_operation_at(&self, now: Instant) -> bool {
        let (active, awaiting, cancelled, flash_until, owner, last_call) = {
            let op = self.op.lock().unwrap();
            (
                op.active,
                op.awaiting_arm,
                op.cancelled,
                op.flash_until,
                op.owner.clone(),
                op.last_call,
            )
        };
        if !active && !awaiting {
            return false;
        }
        if cancelled {
            let flash_done = flash_until.map_or(true, |f| now >= f);
            if flash_done {
                return self
                    .end_operation_inner(
                        OpEndReason::EscCancelled,
                        Some(last_call),
                    )
                    .is_some();
            }
            return false;
        }
        if let Some(o) = &owner {
            let owner_alive = self
                .sessions
                .lock()
                .map(|m| m.contains_key(o))
                .unwrap_or(true);
            if !owner_alive {
                return self
                    .end_operation_inner(OpEndReason::SessionClosed, Some(last_call))
                    .is_some();
            }
        }
        let idle_limit =
            Duration::from_secs(self.config.read().unwrap().control_idle_s.max(1));
        if let Some(lc) = last_call {
            if now.duration_since(lc) >= idle_limit {
                let ended = self
                    .end_operation_inner(OpEndReason::IdleTimeout, Some(last_call))
                    .is_some();
                if ended {
                    if let Some(o) = &owner {
                        self.forget_session_tracking(o);
                    }
                }
                return ended;
            }
        }
        false
    }
}
#[cfg(test)]
mod op_tests {
    use super::*;

    fn shared() -> Shared {
        let mut cfg = crate::config::Config::default();
        cfg.require_local_arm = false;
        cfg.control_idle_s = 5;
        Shared::new(cfg, std::env::temp_dir().join(format!("animachina-op-test-{}.jsonl", std::process::id())))
    }

    fn touch_at(s: &Shared, session: &str, at: Instant) {
        s.touch_session_at(Some(session.to_string()), "c@1".to_string(), None, at);
        s.op_touch_session(session);
        s.op.lock().unwrap().last_call = Some(at);
    }

    #[test]
    fn touch_autobegins_until_ended_latch() {
        let s = shared();
        s.op_touch_session("s1");
        assert!(s.op.lock().unwrap().active);
        {
            let mut op = s.op.lock().unwrap();
            op.active = false;
            op.ended = true;
            op.end_reason = Some(OpEndReason::Explicit);
        }
        s.op_touch_session("s1");
        assert!(!s.op.lock().unwrap().active);
        {
            let mut op = s.op.lock().unwrap();
            op.ended = false;
            op.cancelled = false;
        }
        s.op_touch_session("s1");
        assert!(s.op.lock().unwrap().active);
    }

    #[test]
    fn touch_respects_cancelled_latch() {
        let s = shared();
        {
            let mut op = s.op.lock().unwrap();
            op.cancelled = true;
        }
        s.op_touch_session("s1");
        assert!(!s.op.lock().unwrap().active);
    }

    // (a) Explicit begin -> end hides overlay/preview drivers.
    #[test]
    fn explicit_end_clears_operation_and_preview() {
        let s = shared();
        s.touch_session_at(Some("s1".into()), "c@1".into(), None, Instant::now());
        s.op_touch_session("s1");
        {
            let mut pv = s.preview.lock().unwrap();
            pv.seq = 3;
            pv.visible = true;
            pv.rgba = vec![1, 2, 3];
        }
        assert!(s.control_acquire("s1", "c@1", Duration::from_secs(30)).is_ok());
        assert!(s.end_operation_if_owner("s1", OpEndReason::Explicit));
        let op = s.op.lock().unwrap();
        assert!(!op.active && op.ended && op.owner.is_none());
        assert_eq!(op.end_reason, Some(OpEndReason::Explicit));
        drop(op);
        let pv = s.preview.lock().unwrap();
        assert_eq!(pv.seq, 0);
        assert!(!pv.visible && pv.rgba.is_empty());
        assert!(s.control_holder(Duration::from_secs(30)).is_none());
    }

    // (b) Implicit operation from an acting tool auto-ends when
    // the owning session closes.
    #[test]
    fn implicit_operation_ends_on_session_close() {
        let s = shared();
        s.touch_session_at(Some("s1".into()), "c@1".into(), None, Instant::now());
        s.op_touch_session("s1");
        assert!(s.op.lock().unwrap().active);
        s.on_session_closed("s1");
        let op = s.op.lock().unwrap();
        assert!(!op.active && op.ended && op.owner.is_none());
        assert_eq!(op.end_reason, Some(OpEndReason::SessionClosed));
        drop(op);
        assert!(s.session_label("s1").is_none());
    }

    // (c) Operation auto-ends after control_idle_s with no calls.
    #[test]
    fn operation_auto_ends_after_idle() {
        let s = shared();
        let t0 = Instant::now() - Duration::from_secs(30);
        touch_at(&s, "s1", t0);
        assert!(s.op.lock().unwrap().active);
        let now = t0 + Duration::from_secs(4);
        assert!(!s.reap_operation_at(now));
        assert!(s.op.lock().unwrap().active);
        let now = t0 + Duration::from_secs(6);
        assert!(s.reap_operation_at(now));
        let op = s.op.lock().unwrap();
        assert!(!op.active && op.ended);
        assert_eq!(op.end_reason, Some(OpEndReason::IdleTimeout));
        drop(op);
        // Owner tracking forgotten; a fresh acting call re-arms
        // implicitly (auto-end latch does not stick).
        s.touch_session_at(Some("s1".into()), "c@1".into(), None, Instant::now());
        s.op_touch_session("s1");
        assert!(s.op.lock().unwrap().active);
    }

    // Owner session gone from tracking -> session_closed reap,
    // even before the idle window passes.
    #[test]
    fn reap_ends_operation_of_gone_session() {
        let s = shared();
        let t0 = Instant::now();
        touch_at(&s, "s1", t0);
        s.sessions.lock().unwrap().remove("s1");
        assert!(s.reap_operation_at(t0 + Duration::from_secs(1)));
        let op = s.op.lock().unwrap();
        assert!(!op.active);
        assert_eq!(op.end_reason, Some(OpEndReason::SessionClosed));
    }

    // (d) A second session cannot end, and is not stuck with,
    // the first session's operation.
    #[test]
    fn second_session_cannot_end_firsts_operation() {
        let s = shared();
        s.touch_session_at(Some("s1".into()), "c@1".into(), None, Instant::now());
        s.op_touch_session("s1");
        assert_eq!(s.op_owner_conflict("s2"), Some("s1".to_string()));
        assert!(!s.end_operation_if_owner("s2", OpEndReason::Explicit));
        assert!(s.op.lock().unwrap().active);
        // First session dies: its operation ends; second session
        // starts clean and owns its own.
        s.on_session_closed("s1");
        s.touch_session_at(Some("s2".into()), "d@2".into(), None, Instant::now());
        s.op_touch_session("s2");
        {
            let op = s.op.lock().unwrap();
            assert!(op.active);
            assert_eq!(op.owner.as_deref(), Some("s2"));
        }
        assert!(s.end_operation_if_owner("s2", OpEndReason::Explicit));
    }

    // (e) A same-session sequence with gaps shorter than
    // control_idle_s is not killed mid-sequence.
    #[test]
    fn sequence_with_short_gaps_survives() {
        let s = shared();
        let t0 = Instant::now() - Duration::from_secs(60);
        touch_at(&s, "s1", t0);
        for i in 1..6u64 {
            let at = t0 + Duration::from_secs(i * 4);
            assert!(!s.reap_operation_at(at));
            touch_at(&s, "s1", at);
            assert!(s.op.lock().unwrap().active, "killed at step {i}");
        }
        // Only a full idle window after the last action ends it.
        let last = t0 + Duration::from_secs(20);
        assert!(s.reap_operation_at(last + Duration::from_secs(5)));
        assert!(!s.op.lock().unwrap().active);
    }

    // ESC-cancelled operations end for real after the flash, so
    // status cannot report cancelled-but-active forever.
    #[test]
    fn esc_cancelled_operation_reaps_after_flash() {
        let s = shared();
        let t0 = Instant::now();
        touch_at(&s, "s1", t0);
        {
            let mut op = s.op.lock().unwrap();
            op.cancelled = true;
            op.flash_until = Some(t0 + Duration::from_millis(1800));
        }
        assert!(!s.reap_operation_at(t0 + Duration::from_secs(1)));
        assert!(s.reap_operation_at(t0 + Duration::from_secs(2)));
        let op = s.op.lock().unwrap();
        assert!(!op.active && op.ended && op.cancelled);
        assert_eq!(op.end_reason, Some(OpEndReason::EscCancelled));
    }
}

#[cfg(test)]
mod iso_tests {
    use super::*;

    #[test]
    fn iso8601_known_instants() {
        assert_eq!(
            iso8601_time(std::time::UNIX_EPOCH),
            "1970-01-01T00:00:00Z"
        );
        // 2025-01-01T00:00:00Z and a leap-day instant.
        assert_eq!(
            iso8601_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_735_689_600)),
            "2025-01-01T00:00:00Z"
        );
        assert_eq!(
            iso8601_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_709_164_800)),
            "2024-02-29T00:00:00Z"
        );
    }
}
