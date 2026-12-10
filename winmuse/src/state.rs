use std::path::PathBuf;
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::time::Instant;

use crate::config::Config;

/// Screenshot scale state (fork spec section 3): mouse coordinates
/// arrive in the most recent screenshot's pixel space and are
/// converted back to real virtual-desktop pixels with that capture's
/// explicit per-target origin and scale:
/// `real = origin + coord / scale`. The target description is kept
/// so `screen_info` can report exactly which capture coordinates
/// currently refer to.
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

/// Operation session state (the Python server's `_op` dict).
pub struct OpState {
    pub active: bool,    // an operation session is in progress
    pub cancelled: bool, // ESC pressed during the operation
    pub armed: bool,        // F9 pressed (only used with require_local_arm)
    pub awaiting_arm: bool, // operation_begin is waiting for F9
    pub last_call: Option<Instant>,
    pub flash_until: Option<Instant>, // show the "cancelled" toast until then
    pub suspend: u32,                 // >0 while a screenshot is being captured
    pub hwnd: isize,
    pub visible: bool,
    pub shown_mode: Option<OverlayMode>,
    pub label: String,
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
        }
    }
}

pub const CANCELLED_MSG: &str = "CANCELLED: the user pressed ESC and stopped the operation. \
Do not retry any action. Report the cancellation to the user; \
call operation_begin only for a new, user-approved operation.";

pub const IDLE_TIMEOUT_S: f64 = 600.0; // auto-end an operation after 10 idle minutes

/// Start/stop control for the HTTP server, flipped from the tray
/// menu and executed by the supervisor task in main.
pub struct ServerControl {
    pub desired: AtomicBool,
    pub running: AtomicBool,
}

impl Default for ServerControl {
    fn default() -> Self {
        Self {
            desired: AtomicBool::new(true),
            running: AtomicBool::new(false),
        }
    }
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
    /// Persistent named shell sessions (fork spec section 4).
    pub shells: crate::exec::ShellMap,
}

impl Shared {
    pub fn new(config: Config, audit_path: PathBuf) -> Self {
        Self {
            scale: Mutex::new(ScaleState::default()),
            op: Mutex::new(OpState::default()),
            preview: Mutex::new(PreviewState::default()),
            preview_cv: Condvar::new(),
            config: RwLock::new(config),
            audit_path,
            control: ServerControl::default(),
            listen: RwLock::new(None),
            shells: Arc::new(Mutex::new(std::collections::HashMap::new())),
        }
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

    /// Mark activity; auto-begin an operation on any tool call
    /// (unless the user has cancelled — only operation_begin
    /// re-arms — or local arming is required and has not happened).
    pub fn op_touch(&self) {
        let require_arm = self.config.read().unwrap().require_local_arm;
        let mut op = self.op.lock().unwrap();
        op.last_call = Some(Instant::now());
        if !op.cancelled && (!require_arm || op.armed) {
            op.active = true;
        }
    }

    /// Touch, then return the cancellation message if the user has
    /// cancelled with ESC.
    pub fn op_gate(&self) -> Option<&'static str> {
        self.op_touch();
        let op = self.op.lock().unwrap();
        if op.cancelled {
            Some(CANCELLED_MSG)
        } else {
            None
        }
    }
}
