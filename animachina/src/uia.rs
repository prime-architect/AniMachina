//! UI Automation (UIA) access: a second control path next to the
//! coordinate/SendInput tools. Elements are addressed by refs issued
//! from `list_elements`; actions run against the element itself, so
//! the target window does NOT need to be in the foreground and the
//! user's cursor and focus are left alone.
//!
//! All COM work happens on one dedicated STA thread that owns the
//! `IUIAutomation` instance and the element cache. The server side
//! talks to it over an mpsc channel; refs look like `uia:{hwnd}:{seq}`
//! so the owning window (and its process, for the guided profile
//! check) can be recovered from the ref string alone.
//!
//! Password elements never yield their value, here or anywhere else.

use std::collections::HashMap;
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::RwLock;
use std::time::{Duration, Instant};

use serde_json::{json, Value};

#[cfg(windows)]
use windows::core::Interface;
#[cfg(windows)]
use windows::Win32::Foundation::{HWND, POINT, RECT};
#[cfg(windows)]
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED,
};
#[cfg(windows)]
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern, IUIAutomationTextPattern,
    IUIAutomationTogglePattern, IUIAutomationTreeWalker, IUIAutomationValuePattern,
    UIA_ExpandCollapsePatternId, UIA_InvokePatternId, UIA_SelectionItemPatternId,
    UIA_TextPatternId, UIA_TogglePatternId, UIA_ValuePatternId, UIA_CONTROLTYPE_ID,
};
#[cfg(windows)]
use windows::Win32::UI::WindowsAndMessaging::GetDesktopWindow;

/// How long an issued ref stays valid against the live cache
/// before it is served by identity re-resolution instead
/// (see `lookup_verified` / `reresolve`).
const REF_TTL: Duration = Duration::from_secs(900);
/// Reply wait bounds: a wedged UIA target must not hang the server.
const LIST_TIMEOUT: Duration = Duration::from_secs(20);
const CALL_TIMEOUT: Duration = Duration::from_secs(10);
/// Enumeration deadline (C3): a rect walk returns partial results
/// after this long instead of running to the caller timeout. It
/// cannot interrupt a COM call already blocked on a hung window;
/// the roundtrip timeout respawns the worker for that case.
const ENUM_DEADLINE: Duration = Duration::from_secs(8);

enum Req {
    List {
        hwnd: isize,
        max_depth: usize,
        max_items: usize,
        prune: bool,
        reply: Sender<Result<String, String>>,
    },
    Find {
        hwnd: isize,
        query: FindQuery,
        reply: Sender<Result<String, String>>,
    },
    GetText {
        r: String,
        allow_re_resolve: bool,
        reply: Sender<Result<(String, Option<String>), String>>,
    },
    Invoke {
        r: String,
        pattern: String,
        allow_re_resolve: bool,
        reply: Sender<Result<(String, Option<String>), String>>,
    },
    SetValue {
        r: String,
        value: String,
        allow_re_resolve: bool,
        reply: Sender<Result<(String, Option<String>), String>>,
    },
    ResolveRef {
        r: String,
        allow_re_resolve: bool,
        reply: Sender<Result<ResolvedRef, String>>,
    },
    ClickPoint {
        x: i32,
        y: i32,
        reply: Sender<Result<String, String>>,
    },
    ClickRef {
        r: String,
        allow_re_resolve: bool,
        reply: Sender<Result<(String, Option<String>), String>>,
    },
    ReadWindow {
        hwnd: isize,
        max_depth: usize,
        max_items: usize,
        reply: Sender<Result<String, String>>,
    },
    Ping {
        reply: Sender<Result<String, String>>,
    },
    FocusedPassword {
        region: Option<[i32; 4]>,
        reply: Sender<Result<bool, String>>,
    },
    EnumerateRect {
        rect: [i32; 4],
        hwnds: Option<Vec<isize>>,
        max_items: usize,
        reply: Sender<Result<EnumerateResult, String>>,
    },
    FocusedHwnd {
        reply: Sender<Result<isize, String>>,
    },
    ClearCache,
}

static WORKER: RwLock<Option<Sender<Req>>> = RwLock::new(None);

fn spawn_worker() -> Sender<Req> {
    let (tx, rx) = channel::<Req>();
    std::thread::Builder::new()
        .name("animachina-uia".to_string())
        .spawn(move || run_worker(rx))
        .expect("spawn UIA worker thread");
    tx
}

fn worker() -> Sender<Req> {
    if let Some(tx) = WORKER.read().unwrap().clone() {
        return tx;
    }
    let tx = spawn_worker();
    let mut slot = WORKER.write().unwrap();
    // Another caller may have spawned while this lock was free.
    slot.get_or_insert_with(|| tx.clone()).clone()
}

/// Replace a wedged worker (stuck in a COM call to a hung app)
/// with a fresh STA thread. The old thread is abandoned: when
/// its stuck call eventually returns, its reply receiver is gone
/// and its request channel sender is dropped, so it exits.
/// Cached refs die with the old worker; their next use resolves
/// as STALE_REF, which tells the caller to list elements again.
fn respawn_worker() {
    let tx = spawn_worker();
    *WORKER.write().unwrap() = Some(tx);
}

fn roundtrip<T>(make: impl FnOnce(Sender<Result<T, String>>) -> Req, timeout: Duration) -> Result<T, String>
where
    T: Send + 'static,
{
    let (tx, rx) = channel::<Result<T, String>>();
    worker()
        .send(make(tx))
        .map_err(|_| "UIA worker is not running".to_string())?;
    match rx.recv_timeout(timeout) {
        Ok(r) => r,
        Err(std::sync::mpsc::RecvTimeoutError::Timeout) => {
            // The worker is wedged inside a COM call (typically a
            // hung target window) and would queue every later call
            // behind the wedge forever. Restart it; the caller of
            // this call still gets a timeout error.
            respawn_worker();
            Err(
                "UIA call timed out (the target app may be busy or hung); \
                 worker restarted, cached refs are stale - call list_elements again"
                    .to_string(),
            )
        }
        Err(std::sync::mpsc::RecvTimeoutError::Disconnected) => {
            respawn_worker();
            Err("UIA worker restarted; retry the call".to_string())
        }
    }
}

/// The window a ref belongs to, recovered from the ref string.
pub fn hwnd_of_ref(r: &str) -> Option<isize> {
    let mut parts = r.split(':');
    if parts.next()? != "uia" {
        return None;
    }
    parts.next()?.parse::<isize>().ok()
}

pub fn list_elements(hwnd: isize, max_depth: usize, max_items: usize, prune: bool) -> Result<String, String> {
    roundtrip(
        |reply| Req::List { hwnd, max_depth, max_items, prune, reply },
        LIST_TIMEOUT,
    )
}

pub fn get_element_text(
    r: &str,
    allow_re_resolve: bool,
) -> Result<(String, Option<String>), String> {
    let r = r.to_string();
    roundtrip(
        |reply| Req::GetText { r, allow_re_resolve, reply },
        CALL_TIMEOUT,
    )
}

pub fn invoke_element(
    r: &str,
    pattern: &str,
    allow_re_resolve: bool,
) -> Result<(String, Option<String>), String> {
    let (r, pattern) = (r.to_string(), pattern.to_string());
    roundtrip(
        |reply| Req::Invoke { r, pattern, allow_re_resolve, reply },
        CALL_TIMEOUT,
    )
}

pub fn set_element_value(
    r: &str,
    value: &str,
    allow_re_resolve: bool,
) -> Result<(String, Option<String>), String> {
    let (r, value) = (r.to_string(), value.to_string());
    roundtrip(
        |reply| Req::SetValue { r, value, allow_re_resolve, reply },
        CALL_TIMEOUT,
    )
}

/// Identity retained for an expired ref (Prompt 3), enough to
/// re-resolve the same element in a fresh tree walk.
#[derive(Clone, Debug, PartialEq)]
pub struct ReIdentity {
    pub hwnd: isize,
    pub automation_id: String,
    pub control_type: String,
    pub control_type_id: i32,
    pub name: String,
    pub tree_path: Vec<(String, String)>,
    pub rect: [i32; 4],
    pub issued: Instant,
}

/// One candidate element's identity during re-resolution.
#[derive(Clone, Debug, PartialEq)]
pub struct ReCandidate {
    pub automation_id: String,
    pub control_type: String,
    pub name: String,
    pub tree_path: Vec<(String, String)>,
    pub rect: [i32; 4],
}

/// Outcome of identity matching (Prompt 3): act only on Unique.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RePick {
    Unique(usize),
    None,
    Ambiguous,
}

/// Rect tolerance (real pixels, per axis on centers) for the
/// name+type+rect re-resolution stage.
pub const RERESOLVE_RECT_TOLERANCE_PX: i32 = 32;

/// Pick the re-resolution candidate by AutomationId, then tree
/// path, then name+control type+approximate rect. A stage with
/// exactly one match wins; zero or many falls through to the
/// next stage, and ambiguity overall is never guessed between.
/// Pure (unit-tested).
pub fn pick_reresolution(id: &ReIdentity, cands: &[ReCandidate]) -> RePick {
    let mut saw_ambiguous = false;
    if !id.automation_id.is_empty() {
        let hits: Vec<usize> = cands
            .iter()
            .enumerate()
            .filter(|(_, c)| c.automation_id == id.automation_id)
            .map(|(i, _)| i)
            .collect();
        if hits.len() == 1 {
            return RePick::Unique(hits[0]);
        }
        if hits.len() > 1 {
            saw_ambiguous = true;
        }
    }
    if !id.tree_path.is_empty() {
        let hits: Vec<usize> = cands
            .iter()
            .enumerate()
            .filter(|(_, c)| c.tree_path == id.tree_path)
            .map(|(i, _)| i)
            .collect();
        if hits.len() == 1 {
            return RePick::Unique(hits[0]);
        }
        if hits.len() > 1 {
            saw_ambiguous = true;
        }
    }
    let hits: Vec<usize> = cands
        .iter()
        .enumerate()
        .filter(|(_, c)| {
            if c.name != id.name || c.control_type != id.control_type {
                return false;
            }
            let (cx1, cy1) = rect_center(c.rect);
            let (cx2, cy2) = rect_center(id.rect);
            (cx1 - cx2).abs() <= RERESOLVE_RECT_TOLERANCE_PX
                && (cy1 - cy2).abs() <= RERESOLVE_RECT_TOLERANCE_PX
        })
        .map(|(i, _)| i)
        .collect();
    if hits.len() == 1 {
        return RePick::Unique(hits[0]);
    }
    if hits.len() > 1 {
        saw_ambiguous = true;
    }
    if saw_ambiguous {
        RePick::Ambiguous
    } else {
        RePick::None
    }
}

/// A ref resolved against the live element at action time (B1):
/// current center point, current rect, and whether it moved
/// since the ref was issued.
#[derive(Clone, Debug)]
pub struct ResolvedRef {
    pub center: (i32, i32),
    pub rect: [i32; 4],
    pub moved: bool,
    pub name: String,
    /// True when the ref had expired and was re-resolved by
    /// identity (Prompt 3); `new_ref` is the fresh live ref.
    pub re_resolved: bool,
    pub new_ref: Option<String>,
}

/// Server-side element search criteria for `find_element`
/// (Prompt 1). All present criteria combine with AND; at
/// least one of name/control_type/automation_id/class_name
/// must be set (enforced by the tool layer via
/// `find_query_has_criteria`).
#[derive(Clone, Debug, Default)]
pub struct FindQuery {
    pub name: Option<String>,
    pub name_exact: bool,
    pub control_type: Option<String>,
    pub automation_id: Option<String>,
    pub class_name: Option<String>,
    pub enabled_only: bool,
    pub visible_only: bool,
    pub max_depth: usize,
    pub limit: usize,
}

/// True when at least one real query criterion is present.
pub fn find_query_has_criteria(q: &FindQuery) -> bool {
    q.name.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
        || q.control_type.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
        || q.automation_id.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
        || q.class_name.as_deref().map(|s| !s.is_empty()).unwrap_or(false)
}

/// Pure query predicate for one visited element (unit-tested
/// against fixture rows): substring name match is
/// case-insensitive, `name_exact` switches it to a whole-name
/// case-insensitive equality, control_type is a case-insensitive
/// exact match on the UIA control-type name, automation_id is
/// exact, class_name is a case-insensitive substring, and the
/// boolean flags filter on enabled / not-offscreen.
pub fn element_matches(
    q: &FindQuery,
    name: &str,
    control_type: &str,
    automation_id: &str,
    class_name: &str,
    enabled: bool,
    offscreen: bool,
) -> bool {
    if let Some(want) = q.name.as_deref().filter(|s| !s.is_empty()) {
        let hit = if q.name_exact {
            name.eq_ignore_ascii_case(want)
        } else {
            name.to_lowercase().contains(&want.to_lowercase())
        };
        if !hit {
            return false;
        }
    }
    if let Some(want) = q.control_type.as_deref().filter(|s| !s.is_empty()) {
        if !control_type.eq_ignore_ascii_case(want) {
            return false;
        }
    }
    if let Some(want) = q.automation_id.as_deref().filter(|s| !s.is_empty()) {
        if automation_id != want {
            return false;
        }
    }
    if let Some(want) = q.class_name.as_deref().filter(|s| !s.is_empty()) {
        if !class_name.to_lowercase().contains(&want.to_lowercase()) {
            return false;
        }
    }
    if q.enabled_only && !enabled {
        return false;
    }
    if q.visible_only && offscreen {
        return false;
    }
    true
}

/// Search one window's UIA tree server-side for elements
/// matching `query` (Prompt 1): one walk caches a live ref
/// for every visited element (same snapshot machinery as
/// `list_elements`) and returns only the matches.
pub fn find_element(hwnd: isize, query: FindQuery) -> Result<String, String> {
    roundtrip(
        |reply| Req::Find { hwnd, query, reply },
        LIST_TIMEOUT,
    )
}

/// One element found by a rect enumeration (C3 set-of-marks).
#[derive(Clone, Debug)]
pub struct MarkCandidate {
    pub ref_id: String,
    pub name: String,
    pub control_type: String,
    pub rect: [i32; 4],
    pub enabled: bool,
}

/// Result of a rect enumeration (C3 set-of-marks): the candidates
/// found, whether the deadline or budget cut the walk short, and
/// which scope produced them ("window" or "desktop").
#[derive(Clone, Debug)]
pub struct EnumerateResult {
    pub candidates: Vec<MarkCandidate>,
    pub truncated: bool,
    pub scope: &'static str,
}

pub fn rect_center(rect: [i32; 4]) -> (i32, i32) {
    ((rect[0] + rect[2]) / 2, (rect[1] + rect[3]) / 2)
}

/// True when two [left, top, right, bottom] rects overlap with
/// positive area. Pure (unit-tested).
pub fn rect_intersects(a: [i32; 4], b: [i32; 4]) -> bool {
    a[2] > b[0] && a[0] < b[2] && a[3] > b[1] && a[1] < b[3] && a[2] > a[0] && a[3] > a[1]
}

/// Control types whose Name is meaningful document text for the
/// aggregated read_window text (B5).
pub fn is_textual_leaf(control_type_name: &str) -> bool {
    matches!(
        control_type_name,
        "Button"
            | "CheckBox"
            | "RadioButton"
            | "ListItem"
            | "TabItem"
            | "Text"
            | "Header"
            | "TreeItem"
            | "MenuItem"
            | "Hyperlink"
            | "ComboBox"
    )
}

/// Push one text chunk into the read_window aggregation:
/// trimmed, non-empty, de-duplicated, and capped.
pub fn push_text_line(out: &mut Vec<String>, total: &mut usize, s: &str) {
    const MAX_TOTAL: usize = 20000;
    let t = s.trim();
    if t.is_empty() || *total >= MAX_TOTAL {
        return;
    }
    if out.iter().any(|x| x == t) {
        return;
    }
    *total += t.len();
    out.push(t.to_string());
}

/// Identity drift that makes a cached ref stale (B1): the control
/// type changed, or a non-empty AutomationId changed. Name drift
/// alone is tolerated (dynamic labels); a changed rect is a move,
/// not drift, and resolves at the new position.
pub fn identity_changed(
    snap_control_type: i32,
    snap_automation_id: &str,
    cur_control_type: i32,
    cur_automation_id: &str,
 ) -> bool {
    snap_control_type != cur_control_type
        || (!snap_automation_id.is_empty() && snap_automation_id != cur_automation_id)
}

fn stale_unknown(r: &str) -> String {
    format!("STALE_REF: ref '{r}' is unknown or expired; call list_elements again")
}

fn stale_gone(r: &str, why: &str) -> String {
    format!("STALE_REF: ref '{r}' no longer resolves ({why}); call list_elements again")
}

/// Re-resolve a ref against the live element (B1): verifies the
/// element still exists with the same identity, refreshes its
/// rect, and returns its current center. A moved element resolves
/// at its new position; a vanished or changed one is STALE_REF.
pub fn resolve_ref_point(r: &str, allow_re_resolve: bool) -> Result<ResolvedRef, String> {
    let r = r.to_string();
    roundtrip(
        |reply| Req::ResolveRef { r, allow_re_resolve, reply },
        CALL_TIMEOUT,
    )
}

/// Read a whole window through UIA (B5): tree plus aggregated
/// text content. Works when the window is fully covered by
/// another window; no pixel capture is involved.
pub fn read_window(hwnd: isize, max_depth: usize, max_items: usize) -> Result<String, String> {
    roundtrip(
        |reply| {
            Req::ReadWindow {
                hwnd,
                max_depth,
                max_items,
                reply,
            }
        },
        LIST_TIMEOUT,
    )
}

/// Click by UIA default action at a real screen point (B2): the
/// topmost element there (or its nearest ancestor with a
/// pattern) is invoked; no cursor move, no focus change.
pub fn click_at_point(x: i32, y: i32) -> Result<String, String> {
    roundtrip(
        |reply| Req::ClickPoint { x, y, reply },
        CALL_TIMEOUT,
    )
}

/// Click by UIA default action on a cached ref element (B2).
pub fn click_ref(r: &str, allow_re_resolve: bool) -> Result<(String, Option<String>), String> {
    let r = r.to_string();
    roundtrip(
        |reply| Req::ClickRef { r, allow_re_resolve, reply },
        CALL_TIMEOUT,
    )
}

/// Native window handle of the UIA focused element, 0 when it
/// has none (B2: message-mode typing goes to the focused
/// control, not the root window).
pub fn focused_native_hwnd() -> Result<isize, String> {
    roundtrip(|reply| Req::FocusedHwnd { reply }, CALL_TIMEOUT)
}

/// Liveness probe for the health report (B6): a real UIA round-trip.
pub fn ping() -> Result<String, String> {
    roundtrip(|reply| Req::Ping { reply }, Duration::from_secs(3))
}

/// P11 privacy guard: is the focused element a password field
/// (optionally restricted to a screen region)? Err means the
/// answer is unknown and callers must fail closed.
pub fn focused_password(region: Option<[i32; 4]>) -> Result<bool, String> {
    roundtrip(
        |reply| Req::FocusedPassword { region, reply },
        Duration::from_secs(3),
    )
}

/// Enumerate desktop elements intersecting a real-pixel rect
/// (C3 set-of-marks): one bounded, deadline-limited walk from
/// the desktop root, issuing a ref per candidate.
pub fn enumerate_rect(rect: [i32; 4], max_items: usize) -> Result<EnumerateResult, String> {
    enumerate_rect_scoped(rect, None, max_items)
}

/// Scoped rect enumeration (C3): when `hwnds` is given, walk only
/// those windows (the fast path for window and monitor captures);
/// otherwise walk the desktop. Returns partial results with
/// `truncated` set when the deadline or budget cuts the walk.
pub fn enumerate_rect_scoped(
    rect: [i32; 4],
    hwnds: Option<Vec<isize>>,
    max_items: usize,
) -> Result<EnumerateResult, String> {
    roundtrip(
        |reply| Req::EnumerateRect {
            rect,
            hwnds,
            max_items,
            reply,
        },
        LIST_TIMEOUT,
    )
}

pub fn clear_cache() {
    let _ = worker().send(Req::ClearCache);
}

// ---------------------------------------------------------------------------
// Worker thread (Windows only; the whole module is inert elsewhere)
// ---------------------------------------------------------------------------

#[cfg(not(windows))]
fn run_worker(_rx: Receiver<Req>) {}

/// Result of a cache lookup, possibly via re-resolution.
#[cfg(windows)]
struct LookupOut {
    el: IUIAutomationElement,
    rect: [i32; 4],
    moved: bool,
    re_resolved: bool,
    new_ref: Option<String>,
}

/// One re-resolution walk candidate (worker-internal).
#[cfg(windows)]
struct Cand {
    el: IUIAutomationElement,
    ct_id: i32,
    class_name: String,
    info: ReCandidate,
}

#[cfg(windows)]
struct CacheEntry {
    el: IUIAutomationElement,
    issued: Instant,
    automation_id: String,
    control_type: i32,
    rect: [i32; 4],
    /// Identity kept for re-resolution after expiry (Prompt 3).
    name: String,
    class_name: String,
    tree_path: Vec<(String, String)>,
    hwnd: isize,
}

#[cfg(windows)]
/// Expired-ref identities retained for re-resolution.
#[cfg(windows)]
const MAX_IDENTITIES: usize = 1000;

struct Worker {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    cache: HashMap<String, CacheEntry>,
    identities: HashMap<String, ReIdentity>,
    seq: u64,
}

#[cfg(windows)]
fn run_worker(rx: Receiver<Req>) {
    let init = unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)
            .and_then(|automation: IUIAutomation| {
                let walker = automation.ControlViewWalker()?;
                Ok((automation, walker))
            })
    };
    let mut w = match init {
        Ok((automation, walker)) => Worker {
            automation,
            walker,
            cache: HashMap::new(),
            identities: HashMap::new(),
            seq: 0,
        },
        Err(e) => {
            // Answer every request with the init error, forever.
            let msg = format!("UI Automation is unavailable on this PC: {e}");
            for req in rx {
                match req {
                    Req::List { reply, .. } => {
                        let _ = reply.send(Err(msg.clone()));
                    }
                    Req::Find { reply, .. }
                    | Req::ClickPoint { reply, .. }
                    | Req::ReadWindow { reply, .. }
                    | Req::Ping { reply, .. } => {
                        let _ = reply.send(Err(msg.clone()));
                    }
                    Req::GetText { reply, .. }
                    | Req::Invoke { reply, .. }
                    | Req::SetValue { reply, .. }
                    | Req::ClickRef { reply, .. } => {
                        let _ = reply.send(Err(msg.clone()));
                    }
                    Req::ResolveRef { reply, .. } => {
                        let _ = reply.send(Err(msg.clone()));
                    }
                    Req::EnumerateRect { reply, .. } => {
                        let _ = reply.send(Err(msg.clone()));
                    }
                    Req::FocusedHwnd { reply } => {
                        let _ = reply.send(Err(msg.clone()));
                    }
                    Req::FocusedPassword { reply, .. } => {
                        let _ = reply.send(Err(msg.clone()));
                    }
                    Req::ClearCache => {}
                }
            }
            return;
        }
    };
    for req in rx {
        match req {
            Req::List { hwnd, max_depth, max_items, prune, reply } => {
                let _ = reply.send(w.list(hwnd, max_depth, max_items, prune));
            }
            Req::Find { hwnd, query, reply } => {
                let _ = reply.send(w.find(hwnd, &query));
            }
            Req::GetText { r, allow_re_resolve, reply } => {
                let _ = reply.send(w.get_text(&r, allow_re_resolve));
            }
            Req::Invoke { r, pattern, allow_re_resolve, reply } => {
                let _ = reply.send(w.invoke(&r, &pattern, allow_re_resolve));
            }
            Req::SetValue { r, value, allow_re_resolve, reply } => {
                let _ = reply.send(w.set_value(&r, &value, allow_re_resolve));
            }
            Req::ResolveRef { r, allow_re_resolve, reply } => {
                let _ = reply.send(w.resolve_ref(&r, allow_re_resolve));
            }
            Req::ClickPoint { x, y, reply } => {
                let _ = reply.send(w.click_point(x, y));
            }
            Req::ClickRef { r, allow_re_resolve, reply } => {
                let _ = reply.send(w.click_ref(&r, allow_re_resolve));
            }
            Req::ReadWindow {
                hwnd,
                max_depth,
                max_items,
                reply,
            } => {
                let _ = reply.send(w.read_window(hwnd, max_depth, max_items));
            }
            Req::EnumerateRect {
                rect,
                hwnds,
                max_items,
                reply,
            } => {
                let _ = reply.send(w.enumerate_rect(rect, hwnds.as_deref(), max_items));
            }
            Req::Ping { reply } => {
                let _ = reply.send(w.ping());
            }
            Req::FocusedHwnd { reply } => {
                let _ = reply.send(w.focused_hwnd());
            }
            Req::FocusedPassword { region, reply } => {
                let _ = reply.send(w.focused_password(&region));
            }
            Req::ClearCache => w.clear_cache(),
        }
    }
}

#[cfg(windows)]
impl Worker {
    fn remember_identity(&mut self, ref_id: &str, e: &CacheEntry) {
        self.identities.insert(
            ref_id.to_string(),
            ReIdentity {
                hwnd: e.hwnd,
                automation_id: e.automation_id.clone(),
                control_type: control_type_name(UIA_CONTROLTYPE_ID(e.control_type)),
                control_type_id: e.control_type,
                name: e.name.clone(),
                tree_path: e.tree_path.clone(),
                rect: e.rect,
                issued: e.issued,
            },
        );
        while self.identities.len() > MAX_IDENTITIES {
            let oldest = self
                .identities
                .iter()
                .min_by_key(|(_, id)| id.issued)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => {
                    self.identities.remove(&k);
                }
                None => break,
            }
        }
    }

    fn prune_expired(&mut self) {
        let now = Instant::now();
        let doomed: Vec<String> = self
            .cache
            .iter()
            .filter(|(_, e)| now.duration_since(e.issued) >= REF_TTL)
            .map(|(k, _)| k.clone())
            .collect();
        for id in doomed {
            if let Some(e) = self.cache.remove(&id) {
                self.remember_identity(&id, &e);
            }
        }
    }

    fn clear_cache(&mut self) {
        let ids: Vec<String> = self.cache.keys().cloned().collect();
        for id in ids {
            if let Some(e) = self.cache.remove(&id) {
                self.remember_identity(&id, &e);
            }
        }
    }

    fn lookup(&mut self, r: &str, allow_re_resolve: bool) -> Result<LookupOut, String> {
        self.lookup_verified_allow(r, allow_re_resolve)
    }

    fn lookup_verified_allow(
        &mut self,
        r: &str,
        allow_re_resolve: bool,
    ) -> Result<LookupOut, String> {
        self.prune_expired();
        if self.cache.contains_key(r) {
            return self.lookup_verified(r).map(|(el, rect, moved)| LookupOut {
                el,
                rect,
                moved,
                re_resolved: false,
                new_ref: None,
            });
        }
        if allow_re_resolve {
            if let Some(id) = self.identities.get(r).cloned() {
                return self.reresolve(r, &id);
            }
        }
        Err(stale_unknown(r))
    }

    /// Re-resolve one expired ref by identity in a fresh walk
    /// of its window (Prompt 3): act only on a unique pick;
    /// zero or ambiguous matches are STALE_REF, never a guess.
    fn reresolve(&mut self, r: &str, id: &ReIdentity) -> Result<LookupOut, String> {
        if id.hwnd == 0 {
            return Err(stale_unknown(r));
        }
        let root = match unsafe {
            self.automation
                .ElementFromHandle(HWND(id.hwnd as *mut _))
        } {
            Ok(root) => root,
            Err(_) => return Err(stale_unknown(r)),
        };
        let mut budget: usize = 100_000;
        let mut cands: Vec<Cand> = Vec::new();
        self.collect_candidates(&root, 0, 32, &[], &mut budget, &mut cands);
        let infos: Vec<ReCandidate> = cands
            .iter()
            .map(|c| c.info.clone())
            .collect();
        match pick_reresolution(id, &infos) {
            RePick::Unique(i) => {
                let cand = &cands[i];
                // Live identity verification of the pick.
                let (cur_ct, cur_auto) = unsafe {
                    let ct = cand
                        .el
                        .CurrentControlType()
                        .map_err(|e| stale_gone(r, &format!("element is gone: {e}")))?;
                    let auto = cand
                        .el
                        .CurrentAutomationId()
                        .map_err(|e| stale_gone(r, &format!("element is gone: {e}")))?;
                    (ct.0, auto.to_string())
                };
                if identity_changed(
                    id.control_type_id,
                    &id.automation_id,
                    cur_ct,
                    &cur_auto,
                ) {
                    return Err(stale_gone(r, "element identity changed"));
                }
                self.seq += 1;
                let new_ref = format!("uia:{}:{}", id.hwnd, self.seq);
                let rect = cand.info.rect;
                self.cache.insert(
                    new_ref.clone(),
                    CacheEntry {
                        el: cand.el.clone(),
                        issued: Instant::now(),
                        automation_id: cand.info.automation_id.clone(),
                        control_type: cand.ct_id,
                        rect,
                        name: cand.info.name.clone(),
                        class_name: cand.class_name.clone(),
                        tree_path: cand.info.tree_path.clone(),
                        hwnd: id.hwnd,
                    },
                );
                Ok(LookupOut {
                    el: cand.el.clone(),
                    rect,
                    moved: rect != id.rect,
                    re_resolved: true,
                    new_ref: Some(new_ref),
                })
            }
            RePick::Ambiguous => Err(format!(
                "STALE_REF: ref '{r}' is ambiguous after expiry (multiple elements match its identity); call list_elements again"
            )),
            RePick::None => Err(stale_unknown(r)),
        }
    }

    fn collect_candidates(
        &mut self,
        el: &IUIAutomationElement,
        depth: usize,
        max_depth: usize,
        path: &[(String, String)],
        budget: &mut usize,
        out: &mut Vec<Cand>,
    ) {
        if *budget == 0 {
            return;
        }
        *budget = budget.saturating_sub(1);
        let (name, automation_id, class_name, control_type, rect) = unsafe {
            (
                el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentClassName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)),
                el.CurrentBoundingRectangle().unwrap_or(RECT::default()),
            )
        };
        let mut cur_path: Vec<(String, String)> = path.to_vec();
        cur_path.push((control_type_name(control_type).to_string(), name.clone()));
        out.push(Cand {
            el: el.clone(),
            ct_id: control_type.0,
            class_name,
            info: ReCandidate {
                automation_id,
                control_type: control_type_name(control_type),
                name,
                tree_path: cur_path.clone(),
                rect: [rect.left, rect.top, rect.right, rect.bottom],
            },
        });
        if depth < max_depth {
            let mut child = unsafe { self.walker.GetFirstChildElement(el) };
            while let Ok(c) = child {
                if *budget == 0 {
                    break;
                }
                self.collect_candidates(&c, depth + 1, max_depth, &cur_path, budget, out);
                child = unsafe { self.walker.GetNextSiblingElement(&c) };
            }
        }
    }

    /// Cache lookup plus live identity verification (B1): the
    /// element must still answer UIA reads with the same control
    /// type (and AutomationId when it had one). Returns the
    /// element, its current rect, and whether it moved since the
    /// ref was issued (the cached rect is refreshed on a move).
    fn lookup_verified(
        &mut self,
        r: &str,
    ) -> Result<(IUIAutomationElement, [i32; 4], bool), String> {
        self.prune_expired();
        let (el, snap_auto, snap_ct, snap_rect) = match self.cache.get(r) {
            Some(e) => (
                e.el.clone(),
                e.automation_id.clone(),
                e.control_type,
                e.rect,
            ),
            None => return Err(stale_unknown(r)),
        };
        let (cur_ct, cur_auto, rect) = unsafe {
            let ct = el
                .CurrentControlType()
                .map_err(|e| stale_gone(r, &format!("element is gone: {e}")))?;
            let auto = el
                .CurrentAutomationId()
                .map_err(|e| stale_gone(r, &format!("element is gone: {e}")))?;
            let rect = el
                .CurrentBoundingRectangle()
                .map_err(|e| stale_gone(r, &format!("element is gone: {e}")))?;
            (ct.0, auto.to_string(), rect)
        };
        if identity_changed(snap_ct, &snap_auto, cur_ct, &cur_auto) {
            return Err(stale_gone(r, "element identity changed"));
        }
        let cur_rect = [rect.left, rect.top, rect.right, rect.bottom];
        let moved = cur_rect != snap_rect;
        if moved {
            if let Some(e) = self.cache.get_mut(r) {
                e.rect = cur_rect;
            }
        }
        Ok((el, cur_rect, moved))
    }

    fn resolve_ref(&mut self, r: &str, allow_re_resolve: bool) -> Result<ResolvedRef, String> {
        let out = self.lookup_verified_allow(r, allow_re_resolve)?;
        let (el, rect, moved) = (out.el.clone(), out.rect, out.moved);
        if rect[2] <= rect[0] || rect[3] <= rect[1] {
            return Err(stale_gone(r, "element has a degenerate rect"));
        }
        let name = unsafe {
            el.CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default()
        };
        Ok(ResolvedRef {
            center: rect_center(rect),
            rect,
            moved,
            name,
            re_resolved: out.re_resolved,
            new_ref: out.new_ref.clone(),
        })
    }

    fn enumerate_rect(
        &mut self,
        rect: [i32; 4],
        hwnds: Option<&[isize]>,
        max_items: usize,
    ) -> Result<EnumerateResult, String> {
        self.prune_expired();
        let deadline = Instant::now() + ENUM_DEADLINE;
        let mut budget = max_items.max(1);
        let mut out: Vec<MarkCandidate> = Vec::new();
        let mut truncated = false;
        let scope: &'static str;
        match hwnds {
            Some(list) if !list.is_empty() => {
                scope = "window";
                for hwnd in list {
                    if truncated || budget == 0 || Instant::now() >= deadline {
                        truncated = true;
                        break;
                    }
                    let Ok(root) = (unsafe {
                        self.automation.ElementFromHandle(HWND(*hwnd as *mut _))
                    }) else {
                        continue;
                    };
                    let rrect = unsafe {
                        root.CurrentBoundingRectangle()
                            .map(|r| [r.left, r.top, r.right, r.bottom])
                            .unwrap_or_default()
                    };
                    if !rect_intersects(rrect, rect) {
                        continue;
                    }
                    self.collect_rect(
                        &root,
                        rect,
                        &mut budget,
                        &mut out,
                        0,
                        deadline,
                        &mut truncated,
                    );
                }
            }
            _ => {
                scope = "desktop";
                let root = unsafe {
                    self.automation
                        .ElementFromHandle(GetDesktopWindow())
                        .map_err(|e| format!("desktop element: {e}"))?
                };
                // Walk top-level windows one by one so the deadline
                // and budget break between windows, not only inside
                // a subtree. A hung window can still wedge the
                // worker mid-subtree; the caller roundtrip timeout
                // then respawns the worker (see roundtrip).
                unsafe {
                    let mut child = self.walker.GetFirstChildElement(&root);
                    while let Ok(c) = child {
                        if truncated || budget == 0 || Instant::now() >= deadline {
                            truncated = true;
                            break;
                        }
                        self.collect_rect(
                            &c,
                            rect,
                            &mut budget,
                            &mut out,
                            1,
                            deadline,
                            &mut truncated,
                        );
                        if truncated {
                            break;
                        }
                        child = self.walker.GetNextSiblingElement(&c);
                    }
                }
            }
        }
        Ok(EnumerateResult {
            candidates: out,
            truncated,
            scope,
        })
    }

    fn collect_rect(
        &mut self,
        el: &IUIAutomationElement,
        target: [i32; 4],
        budget: &mut usize,
        out: &mut Vec<MarkCandidate>,
        depth: usize,
        deadline: Instant,
        truncated: &mut bool,
    ) {
        if *budget == 0 || depth > 24 || *truncated {
            return;
        }
        if Instant::now() >= deadline {
            *truncated = true;
            return;
        }
        *budget = budget.saturating_sub(1);
        self.seq += 1;
        let (name, class_name, control_type, rect, enabled, native) = unsafe {
            (
                el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentClassName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)),
                el.CurrentBoundingRectangle().unwrap_or(RECT::default()),
                el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                el.CurrentNativeWindowHandle()
                    .map(|v| v.0 as isize)
                    .unwrap_or(0),
            )
        };
        let r = format!("uia:{native}:{}", self.seq);
        let crect = [rect.left, rect.top, rect.right, rect.bottom];
        self.cache.insert(
            r.clone(),
            CacheEntry {
                el: el.clone(),
                issued: Instant::now(),
                automation_id: String::new(),
                control_type: control_type.0,
                rect: crect,
                name: name.clone(),
                class_name,
                tree_path: Vec::new(),
                hwnd: native,
            },
        );
        let intersects = rect_intersects(crect, target);
        if depth > 0 && intersects {
            out.push(MarkCandidate {
                ref_id: r,
                name,
                control_type: control_type_name(control_type),
                rect: crect,
                enabled,
            });
        }
        if !intersects && depth > 1 {
            return;
        }
        unsafe {
            let mut child = self.walker.GetFirstChildElement(el);
            while let Ok(c) = child {
                self.collect_rect(&c, target, budget, out, depth + 1, deadline, truncated);
                if *budget == 0 || *truncated {
                    break;
                }
                child = self.walker.GetNextSiblingElement(&c);
            }
        }
    }

    fn list(&mut self, hwnd: isize, max_depth: usize, max_items: usize, prune: bool) -> Result<String, String> {
        self.prune_expired();
        let root = unsafe {
            self.automation
                .ElementFromHandle(HWND(hwnd as *mut _))
                .map_err(|e| format!("UIA could not read window {hwnd}: {e}"))?
        };
        let mut budget = max_items.max(1);
        let mut text_out: Vec<String> = Vec::new();
        let mut text_total = 0usize;
        let node = self.walk(
            hwnd,
            &root,
            0,
            max_depth.max(1),
            &mut budget,
            prune,
            &[],
            &mut text_out,
            &mut text_total,
        );
        let out = json!({
            "hwnd": hwnd,
            "count_returned_capped": budget == 0,
            "tree": node,
        });
        Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
    }

    /// Whole-window UIA read (B5): the same cached-ref tree as
    /// list, plus aggregated text. Pure UIA, so occlusion by
    /// other windows does not matter.
    fn read_window(
        &mut self,
        hwnd: isize,
        max_depth: usize,
        max_items: usize,
    ) -> Result<String, String> {
        self.prune_expired();
        let root = unsafe {
            self.automation
                .ElementFromHandle(HWND(hwnd as *mut _))
                .map_err(|e| format!("UIA could not read window {hwnd}: {e}"))?
        };
        let mut budget = max_items.max(1);
        let mut text_out: Vec<String> = Vec::new();
        let mut text_total = 0usize;
        let node = self.walk(
            hwnd,
            &root,
            0,
            max_depth.max(1),
            &mut budget,
            true,
            &[],
            &mut text_out,
            &mut text_total,
        );
        let text = text_out.join("\n");
        let out = json!({
            "hwnd": hwnd,
            "count_returned_capped": budget == 0,
            "text_lines": text_out.len(),
            "text": text,
            "tree": node,
        });
        Ok(serde_json::to_string_pretty(&out).unwrap_or_else(|_| out.to_string()))
    }

    /// Recursive control-view walk. Every visited element is cached
    /// under a fresh ref so later calls can act on it.
    fn walk(
        &mut self,
        hwnd: isize,
        el: &IUIAutomationElement,
        depth: usize,
        max_depth: usize,
        budget: &mut usize,
        prune: bool,
        path: &[(String, String)],
        text_out: &mut Vec<String>,
        text_total: &mut usize,
    ) -> Value {
        *budget = budget.saturating_sub(1);
        self.seq += 1;
        let r = format!("uia:{hwnd}:{}", self.seq);

        let (name, automation_id, class_name, control_type, rect, enabled, offscreen) = unsafe {
            (
                el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentClassName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)),
                el.CurrentBoundingRectangle().unwrap_or(RECT::default()),
                el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false),
            )
        };
        let mut cur_path: Vec<(String, String)> = path.to_vec();
        cur_path.push((control_type_name(control_type).to_string(), name.clone()));
        self.cache.insert(
            r.clone(),
            CacheEntry {
                el: el.clone(),
                issued: Instant::now(),
                automation_id: automation_id.clone(),
                control_type: control_type.0,
                rect: [rect.left, rect.top, rect.right, rect.bottom],
                name: name.clone(),
                class_name: class_name.clone(),
                tree_path: cur_path.clone(),
                hwnd,
            },
        );
        let patterns = pattern_names(el);
        // Aggregated window text for read_window (B5): field
        // values first, then document text, then leaf names.
        // Password values are never collected.
        let ct_name = control_type_name(control_type);
        unsafe {
            let is_password = el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false);
            if !is_password {
                if let Some(vp) = pattern::<IUIAutomationValuePattern>(el, UIA_ValuePatternId) {
                    let v = vp.CurrentValue().map(|b| b.to_string()).unwrap_or_default();
                    push_text_line(text_out, text_total, &v);
                }
                if ct_name == "Document" {
                    if let Some(tp) = pattern::<IUIAutomationTextPattern>(el, UIA_TextPatternId) {
                        if let Ok(range) = tp.DocumentRange() {
                            let v = range
                                .GetText(4000)
                                .map(|b| b.to_string())
                                .unwrap_or_default();
                            push_text_line(text_out, text_total, &v);
                        }
                    }
                }
            }
            if is_textual_leaf(&ct_name) {
                push_text_line(text_out, text_total, &name);
            }
        }

        let mut children = Vec::new();
        let mut truncated = false;
        if depth < max_depth {
            let mut child = unsafe { self.walker.GetFirstChildElement(el) };
            while let Ok(c) = child {
                if *budget == 0 {
                    truncated = true;
                    break;
                }
                let node = self.walk(
                    hwnd,
                    &c,
                    depth + 1,
                    max_depth,
                    budget,
                    prune,
                    &cur_path,
                    text_out,
                    text_total,
                );
                let empty_leaf = node["children"].as_array().map(|a| a.is_empty()).unwrap_or(true)
                    && node["name"].as_str().unwrap_or("").is_empty()
                    && node["automation_id"].as_str().unwrap_or("").is_empty()
                    && node["patterns"].as_array().map(|a| a.is_empty()).unwrap_or(true);
                if !(prune && empty_leaf) {
                    children.push(node);
                }
                child = unsafe { self.walker.GetNextSiblingElement(&c) };
            }
        } else if unsafe { self.walker.GetFirstChildElement(el) }.is_ok() {
            truncated = true;
        }

        json!({
            "ref": r,
            "name": name,
            "automation_id": automation_id,
            "class_name": class_name,
            "control_type": control_type_name(control_type),
            "tree_path": cur_path
                .iter()
                .map(|(ct, nm)| json!({"control_type": ct, "name": nm}))
                .collect::<Vec<_>>(),
            "rect": [rect.left, rect.top, rect.right, rect.bottom],
            "enabled": enabled,
            "offscreen": offscreen,
            "patterns": patterns,
            "children": children,
            "truncated": truncated,
        })
    }

    /// Server-side search (Prompt 1): one walk caches refs
    /// for every visited element exactly like `list`, but
    /// returns only query matches (flat, same entry shape).
    fn find(&mut self, hwnd: isize, q: &FindQuery) -> Result<String, String> {
        self.prune_expired();
        let root = unsafe {
            self.automation
                .ElementFromHandle(HWND(hwnd as *mut _))
                .map_err(|e| format!("UIA could not read window {hwnd}: {e}"))?
        };
        let mut budget: usize = 100_000;
        let mut visited: usize = 0;
        let mut total: usize = 0;
        let mut out: Vec<Value> = Vec::new();
        self.collect_find(
            hwnd,
            &root,
            0,
            q.max_depth.max(1),
            &[],
            q,
            &mut budget,
            &mut visited,
            &mut total,
            &mut out,
        );
        let out_json = json!({
            "hwnd": hwnd,
            "matches": out,
            "match_count": total,
            "searched_count": visited,
            "truncated": total > q.limit || budget == 0,
        });
        Ok(serde_json::to_string_pretty(&out_json).unwrap_or_else(|_| out_json.to_string()))
    }

    #[allow(clippy::too_many_arguments)]
    fn collect_find(
        &mut self,
        hwnd: isize,
        el: &IUIAutomationElement,
        depth: usize,
        max_depth: usize,
        path: &[(String, String)],
        q: &FindQuery,
        budget: &mut usize,
        visited: &mut usize,
        total: &mut usize,
        out: &mut Vec<Value>,
    ) {
        if *budget == 0 {
            return;
        }
        *budget = budget.saturating_sub(1);
        *visited += 1;
        self.seq += 1;
        let r = format!("uia:{hwnd}:{}", self.seq);
        let (name, automation_id, class_name, control_type, rect, enabled, offscreen) = unsafe {
            (
                el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentClassName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)),
                el.CurrentBoundingRectangle().unwrap_or(RECT::default()),
                el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false),
            )
        };
        let ct_name = control_type_name(control_type);
        let mut cur_path: Vec<(String, String)> = path.to_vec();
        cur_path.push((ct_name.to_string(), name.clone()));
        self.cache.insert(
            r.clone(),
            CacheEntry {
                el: el.clone(),
                issued: Instant::now(),
                automation_id: automation_id.clone(),
                control_type: control_type.0,
                rect: [rect.left, rect.top, rect.right, rect.bottom],
                name: name.clone(),
                class_name: class_name.clone(),
                tree_path: cur_path.clone(),
                hwnd,
            },
        );
        if element_matches(q, &name, &ct_name, &automation_id, &class_name, enabled, offscreen) {
            *total += 1;
            if out.len() < q.limit {
                let patterns = pattern_names(el);
                out.push(json!({
                    "ref": r,
                    "name": name,
                    "automation_id": automation_id,
                    "class_name": class_name,
                    "control_type": ct_name,
                    "tree_path": cur_path
                        .iter()
                        .map(|(ct, nm)| json!({"control_type": ct, "name": nm}))
                        .collect::<Vec<_>>(),
                    "rect": [rect.left, rect.top, rect.right, rect.bottom],
                    "enabled": enabled,
                    "offscreen": offscreen,
                    "patterns": patterns,
                    "children": [],
                }));
            }
        }
        if depth < max_depth {
            let mut child = unsafe { self.walker.GetFirstChildElement(el) };
            while let Ok(c) = child {
                if *budget == 0 {
                    break;
                }
                self.collect_find(
                    hwnd,
                    &c,
                    depth + 1,
                    max_depth,
                    &cur_path,
                    q,
                    budget,
                    visited,
                    total,
                    out,
                );
                child = unsafe { self.walker.GetNextSiblingElement(&c) };
            }
        }
    }

    fn get_text(
        &mut self,
        r: &str,
        allow_re_resolve: bool,
    ) -> Result<(String, Option<String>), String> {
        let out = self.lookup(r, allow_re_resolve)?;
        let new_ref = out.new_ref.clone();
        let el = out.el;
        unsafe {
            if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                return Ok((
                    "This element is a password field; its value is never returned.".to_string(),
                    new_ref,
                ));
            }
            if let Some(vp) = pattern::<IUIAutomationValuePattern>(&el, UIA_ValuePatternId) {
                let v = vp.CurrentValue().map(|b| b.to_string()).unwrap_or_default();
                return Ok((truncate_text(&v), new_ref));
            }
            if let Some(tp) = pattern::<IUIAutomationTextPattern>(&el, UIA_TextPatternId) {
                if let Ok(range) = tp.DocumentRange() {
                    let v = range.GetText(8192).map(|b| b.to_string()).unwrap_or_default();
                    return Ok((truncate_text(&v), new_ref));
                }
            }
        }
        Err("element exposes neither a Value nor a Text pattern; read its Name via list_elements instead".to_string())
    }

    fn invoke(
        &mut self,
        r: &str,
        pattern: &str,
        allow_re_resolve: bool,
    ) -> Result<(String, Option<String>), String> {
        let out = self.lookup(r, allow_re_resolve)?;
        let new_ref = out.new_ref.clone();
        let el = out.el;
        let (name, ct) = unsafe {
            (
                el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentControlType().map(control_type_name).unwrap_or_default(),
            )
        };
        let desc = if name.is_empty() { ct.clone() } else { format!("{ct} '{name}'") };
        unsafe {
            match pattern {
                "invoke" => {
                    let p = pattern_as::<IUIAutomationInvokePattern>(&el, UIA_InvokePatternId, "Invoke")?;
                    p.Invoke().map_err(|e| format!("Invoke failed on {desc}: {e}"))?;
                }
                "toggle" => {
                    let p = pattern_as::<IUIAutomationTogglePattern>(&el, UIA_TogglePatternId, "Toggle")?;
                    p.Toggle().map_err(|e| format!("Toggle failed on {desc}: {e}"))?;
                }
                "select" => {
                    let p = pattern_as::<IUIAutomationSelectionItemPattern>(&el, UIA_SelectionItemPatternId, "SelectionItem")?;
                    p.Select().map_err(|e| format!("Select failed on {desc}: {e}"))?;
                }
                "expand" => {
                    let p = pattern_as::<IUIAutomationExpandCollapsePattern>(&el, UIA_ExpandCollapsePatternId, "ExpandCollapse")?;
                    p.Expand().map_err(|e| format!("Expand failed on {desc}: {e}"))?;
                }
                "collapse" => {
                    let p = pattern_as::<IUIAutomationExpandCollapsePattern>(&el, UIA_ExpandCollapsePatternId, "ExpandCollapse")?;
                    p.Collapse().map_err(|e| format!("Collapse failed on {desc}: {e}"))?;
                }
                other => return Err(format!("unknown pattern '{other}' (use invoke, toggle, select, expand or collapse)")),
            }
        }
        Ok((format!("{pattern} applied to {desc}"), new_ref))
    }

    /// Run the element default action (B2): first available of
    /// Invoke, Toggle, SelectionItem Select, ExpandCollapse
    /// Expand, LegacyIAccessible DoDefaultAction.
    fn click_at(&self, el: &IUIAutomationElement) -> Result<String, String> {
        let (name, ct) = unsafe {
            (
                el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentControlType()
                    .map(control_type_name)
                    .unwrap_or_default(),
            )
        };
        let desc = if name.is_empty() {
            ct.clone()
        } else {
            format!("{ct} '{name}'")
        };
        unsafe {
            if let Ok(p) = pattern_as::<IUIAutomationInvokePattern>(el, UIA_InvokePatternId, "Invoke") {
                p.Invoke()
                    .map_err(|e| format!("Invoke failed on {desc}: {e}"))?;
                return Ok(format!("invoke on {desc}"));
            }
            if let Ok(p) = pattern_as::<IUIAutomationTogglePattern>(el, UIA_TogglePatternId, "Toggle") {
                p.Toggle()
                    .map_err(|e| format!("Toggle failed on {desc}: {e}"))?;
                return Ok(format!("toggle on {desc}"));
            }
            if let Ok(p) = pattern_as::<IUIAutomationSelectionItemPattern>(
                el,
                UIA_SelectionItemPatternId,
                "SelectionItem",
            ) {
                p.Select()
                    .map_err(|e| format!("Select failed on {desc}: {e}"))?;
                return Ok(format!("select on {desc}"));
            }
            if let Ok(p) = pattern_as::<IUIAutomationExpandCollapsePattern>(
                el,
                UIA_ExpandCollapsePatternId,
                "ExpandCollapse",
            ) {
                p.Expand()
                    .map_err(|e| format!("Expand failed on {desc}: {e}"))?;
                return Ok(format!("expand on {desc}"));
            }

        }
        Err(format!("no default-action pattern on {desc}"))
    }

    fn click_point(&self, x: i32, y: i32) -> Result<String, String> {
        let mut el = unsafe {
            self.automation
                .ElementFromPoint(POINT { x, y })
                .map_err(|e| format!("no UIA element at ({x}, {y}): {e}"))?
        };
        for _ in 0..12 {
            match self.click_at(&el) {
                Ok(d) => return Ok(d),
                Err(e) => {
                    if !e.starts_with("no default-action pattern") {
                        return Err(e);
                    }
                    match unsafe { self.walker.GetParentElement(&el) } {
                        Ok(parent) => el = parent,
                        Err(_) => break,
                    }
                }
            }
        }
        Err(format!("no UIA pattern at ({x}, {y}) or above it"))
    }

    fn ping(&self) -> Result<String, String> {
        // Real COM round-trip: the focused element must be
        // readable through the worker automation instance.
        match unsafe { self.automation.GetFocusedElement() } {
            Ok(_) => Ok("ok".to_string()),
            Err(e) => Err(format!("GetFocusedElement failed: {e}")),
        }
    }

    fn focused_hwnd(&self) -> Result<isize, String> {
        let el = unsafe {
            self.automation
                .GetFocusedElement()
                .map_err(|e| format!("GetFocusedElement failed: {e}"))?
        };
        let h = unsafe {
            el.CurrentNativeWindowHandle()
                .map_err(|e| format!("focused element has no native handle: {e}"))?
        };
        Ok(h.0 as isize)
    }

    fn focused_password(&self, region: &Option<[i32; 4]>) -> Result<bool, String> {
        let el = unsafe {
            self.automation
                .GetFocusedElement()
                .map_err(|e| format!("GetFocusedElement failed: {e}"))?
        };
        let is_pw = unsafe {
            el.CurrentIsPassword()
                .map_err(|e| format!("IsPassword failed: {e}"))?
        };
        if !is_pw.as_bool() {
            return Ok(false);
        }
        match region {
            None => Ok(true),
            Some(r) => {
                let rect = unsafe {
                    el.CurrentBoundingRectangle()
                        .map_err(|e| format!("focused rect failed: {e}"))?
                };
                Ok(rect.left < r[2]
                    && rect.right > r[0]
                    && rect.top < r[3]
                    && rect.bottom > r[1])
            }
        }
    }

    fn click_ref(
        &mut self,
        r: &str,
        allow_re_resolve: bool,
    ) -> Result<(String, Option<String>), String> {
        let out = self.lookup_verified_allow(r, allow_re_resolve)?;
        let desc = self.click_at(&out.el)?;
        Ok((desc, out.new_ref.clone()))
    }

    fn set_value(
        &mut self,
        r: &str,
        value: &str,
        allow_re_resolve: bool,
    ) -> Result<(String, Option<String>), String> {
        let out = self.lookup(r, allow_re_resolve)?;
        let new_ref = out.new_ref.clone();
        let el = out.el;
        unsafe {
            if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                return Err("refusing to set a value on a password field via UIA".to_string());
            }
            let p = pattern_as::<IUIAutomationValuePattern>(&el, UIA_ValuePatternId, "Value")?;
            if p.CurrentIsReadOnly().map(|b| b.as_bool()).unwrap_or(false) {
                return Err("element is read-only".to_string());
            }
            p.SetValue(&windows::core::BSTR::from(value))
                .map_err(|e| format!("SetValue failed: {e}"))?;
        }
        Ok((format!("value set ({} chars)", value.chars().count()), new_ref))
    }
}

#[cfg(windows)]
fn pattern<T: Interface>(
    el: &IUIAutomationElement,
    id: windows::Win32::UI::Accessibility::UIA_PATTERN_ID,
) -> Option<T> {
    // GetCurrentPattern can succeed with a null interface for
    // unsupported patterns; never cast a null pointer.
    let unk = unsafe { el.GetCurrentPattern(id) }.ok()?;
    if unk.as_raw().is_null() {
        return None;
    }
    unk.cast::<T>().ok()
}

#[cfg(windows)]
fn pattern_as<T: Interface>(
    el: &IUIAutomationElement,
    id: windows::Win32::UI::Accessibility::UIA_PATTERN_ID,
    name: &str,
) -> Result<T, String> {
    pattern::<T>(el, id).ok_or_else(|| format!("element does not expose the {name} pattern"))
}

#[cfg(windows)]
fn pattern_names(el: &IUIAutomationElement) -> Vec<&'static str> {
    let mut out = Vec::new();
    let checks: [(windows::Win32::UI::Accessibility::UIA_PATTERN_ID, &str); 6] = [
        (UIA_InvokePatternId, "invoke"),
        (UIA_ValuePatternId, "value"),
        (UIA_TextPatternId, "text"),
        (UIA_TogglePatternId, "toggle"),
        (UIA_SelectionItemPatternId, "select"),
        (UIA_ExpandCollapsePatternId, "expandcollapse"),
    ];
    for (id, name) in checks {
        let present = match unsafe { el.GetCurrentPattern(id) } {
            Ok(u) => !u.as_raw().is_null(),
            Err(_) => false,
        };
        if present {
            out.push(name);
        }
    }
    out
}

fn truncate_text(v: &str) -> String {
    const MAX: usize = 2000;
    if v.chars().count() > MAX {
        let cut: String = v.chars().take(MAX).collect();
        format!("{cut}\n[text truncated at {MAX} chars]")
    } else {
        v.to_string()
    }
}

#[cfg(windows)]
fn control_type_name(ct: UIA_CONTROLTYPE_ID) -> String {
    let name = match ct.0 {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        50039 => "SemanticZoom",
        50040 => "AppBar",
        _ => "",
    };
    if name.is_empty() {
        format!("ControlType({})", ct.0)
    } else {
        name.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rect_center_cases() {
        assert_eq!(rect_center([0, 0, 100, 50]), (50, 25));
        assert_eq!(rect_center([10, 10, 11, 11]), (10, 10));
        assert_eq!(rect_center([-20, -20, 10, 10]), (-5, -5));
    }

    #[test]
    fn identity_changed_cases() {
        assert!(!identity_changed(50000, "ok", 50000, "ok"));
        assert!(identity_changed(50000, "ok", 50001, "ok"));
        assert!(identity_changed(50000, "ok", 50000, "cancel"));
        assert!(!identity_changed(50000, "", 50000, "anything"));
    }

    #[test]
    fn stale_messages_start_with_stale_ref() {
        assert!(stale_unknown("uia:1:2").starts_with("STALE_REF:"));
        assert!(stale_gone("uia:1:2", "gone").starts_with("STALE_REF:"));
        assert_eq!(hwnd_of_ref("uia:123:4"), Some(123));
        assert_eq!(hwnd_of_ref("bogus"), None);
    }

    #[test]
    fn textual_leaf_cases() {
        assert!(is_textual_leaf("Button"));
        assert!(is_textual_leaf("Text"));
        assert!(!is_textual_leaf("Document"));
        assert!(!is_textual_leaf("Pane"));
        assert!(!is_textual_leaf("Edit"));
    }

    #[test]
    fn push_text_line_dedupes_and_caps() {
        let mut out: Vec<String> = Vec::new();
        let mut total = 0usize;
        push_text_line(&mut out, &mut total, "  hello  ");
        push_text_line(&mut out, &mut total, "hello");
        push_text_line(&mut out, &mut total, "   ");
        push_text_line(&mut out, &mut total, "world");
        assert_eq!(out, vec!["hello".to_string(), "world".to_string()]);
        assert_eq!(total, 10);
    }

    #[test]
    fn rect_intersects_cases() {
        assert!(rect_intersects([0, 0, 100, 100], [50, 50, 150, 150]));
        assert!(rect_intersects([0, 0, 100, 100], [0, 0, 100, 100]));
        assert!(rect_intersects([-100, -100, 0, 0], [-50, -50, 50, 50]));
        // Touching edges do not overlap.
        assert!(!rect_intersects([0, 0, 100, 100], [100, 0, 200, 100]));
        assert!(!rect_intersects([0, 0, 100, 100], [0, 100, 100, 200]));
        // Degenerate rects never intersect.
        assert!(!rect_intersects([0, 0, 0, 100], [0, 0, 100, 100]));
        assert!(!rect_intersects([10, 10, 10, 10], [0, 0, 100, 100]));
    }
}

#[cfg(test)]
mod find_query_tests {
    use super::*;

    // (name, control_type, automation_id, class_name, enabled, offscreen)
    const ROWS: [(&str, &str, &str, &str, bool, bool); 5] = [
        ("Save File", "Button", "btnSave", "Button", true, false),
        ("Save As...", "MenuItem", "", "MenuItem", true, false),
        ("Name", "Edit", "txtName", "Edit", true, false),
        ("Hidden Button", "Button", "btnHidden", "Button", false, true),
        ("Other", "Text", "", "Static", true, true),
    ];

    fn hits(q: &FindQuery) -> Vec<usize> {
        ROWS.iter()
            .enumerate()
            .filter(|(_, r)| element_matches(q, r.0, r.1, r.2, r.3, r.4, r.5))
            .map(|(i, _)| i)
            .collect()
    }

    fn q() -> FindQuery {
        FindQuery { max_depth: 16, limit: 25, ..Default::default() }
    }

    #[test]
    fn name_substring_and_exact() {
        let mut query = q();
        query.name = Some("save".into());
        assert_eq!(hits(&query), vec![0, 1]);
        query.name_exact = true;
        assert!(hits(&query).is_empty());
        query.name = Some("save file".into());
        assert_eq!(hits(&query), vec![0]);
    }

    #[test]
    fn control_type_automation_class_and_flags() {
        let mut query = q();
        query.control_type = Some("button".into());
        assert_eq!(hits(&query), vec![0, 3]);
        let mut query = q();
        query.automation_id = Some("btnSave".into());
        assert_eq!(hits(&query), vec![0]);
        let mut query = q();
        query.class_name = Some("sta".into());
        assert_eq!(hits(&query), vec![4]);
        let mut query = q();
        query.enabled_only = true;
        assert_eq!(hits(&query), vec![0, 1, 2, 4]);
        let mut query = q();
        query.visible_only = true;
        assert_eq!(hits(&query), vec![0, 1, 2]);
    }

    #[test]
    fn combined_criteria_and_has_criteria() {
        assert!(!find_query_has_criteria(&q()));
        let mut query = q();
        query.name = Some("save".into());
        query.control_type = Some("MenuItem".into());
        assert!(find_query_has_criteria(&query));
        assert_eq!(hits(&query), vec![1]);
        let mut only_flags = q();
        only_flags.enabled_only = true;
        assert!(!find_query_has_criteria(&only_flags));
    }
}

#[cfg(test)]
mod reresolve_tests {
    use super::*;

    fn ident(auto: &str, ct: &str, name: &str, rect: [i32; 4]) -> ReIdentity {
        ReIdentity {
            hwnd: 1,
            automation_id: auto.into(),
            control_type: ct.into(),
            control_type_id: 50000,
            name: name.into(),
            tree_path: vec![
                ("Window".into(), "W".into()),
                (ct.into(), name.into()),
            ],
            rect,
            issued: Instant::now(),
        }
    }

    fn cand(id: &ReIdentity) -> ReCandidate {
        ReCandidate {
            automation_id: id.automation_id.clone(),
            control_type: id.control_type.clone(),
            name: id.name.clone(),
            tree_path: id.tree_path.clone(),
            rect: id.rect,
        }
    }

    #[test]
    fn by_automation_id() {
        let id = ident("btn1", "Button", "Save", [0, 0, 10, 10]);
        let mut other = cand(&id);
        other.automation_id = "btn2".into();
        other.name = "Other".into();
        other.tree_path = vec![("Window".into(), "W".into())];
        assert_eq!(
            pick_reresolution(&id, &[other.clone(), cand(&id)]),
            RePick::Unique(1)
        );
        let _ = other;
    }

    #[test]
    fn by_tree_path_when_no_automation_id() {
        let id = ident("", "Button", "Save", [0, 0, 10, 10]);
        let mut twin = cand(&id);
        twin.tree_path = vec![("Window".into(), "W".into()), ("Button".into(), "Cancel".into())];
        assert_eq!(pick_reresolution(&id, &[twin, cand(&id)]), RePick::Unique(1));
    }

    #[test]
    fn by_name_type_rect_within_tolerance() {
        let mut id = ident("", "Button", "Save", [100, 100, 120, 120]);
        id.tree_path = vec![("Window".into(), "W".into())];
        let mut moved = cand(&id);
        moved.tree_path = vec![("Window".into(), "Different".into())];
        moved.rect = [115, 140, 135, 160];
        // Center moved (15, 40): y exceeds tolerance -> no match
        // by rect, and tree_path differs, so None overall.
        assert_eq!(pick_reresolution(&id, &[moved.clone()]), RePick::None);
        moved.rect = [112, 118, 132, 138];
        assert_eq!(pick_reresolution(&id, &[moved]), RePick::Unique(0));
    }

    #[test]
    fn ambiguous_and_gone() {
        let id = ident("btn1", "Button", "Save", [0, 0, 10, 10]);
        let a = cand(&id);
        let b = cand(&id);
        assert_eq!(pick_reresolution(&id, &[a, b]), RePick::Ambiguous);
        let mut gone = cand(&id);
        gone.automation_id = "nope".into();
        gone.name = "Nope".into();
        gone.tree_path = vec![("Window".into(), "W".into())];
        gone.rect = [500, 500, 510, 510];
        assert_eq!(pick_reresolution(&id, &[gone]), RePick::None);
    }

    #[test]
    fn automation_ambiguous_falls_through_to_path() {
        let id = ident("dup", "Button", "Save", [0, 0, 10, 10]);
        let a = cand(&id);
        let mut b = cand(&id);
        b.tree_path = vec![("Window".into(), "Other".into()), ("Button".into(), "Save".into())];
        b.rect = [500, 500, 510, 510];
        b.name = "Save".into();
        assert_eq!(pick_reresolution(&id, &[a, b]), RePick::Unique(0));
    }
}
