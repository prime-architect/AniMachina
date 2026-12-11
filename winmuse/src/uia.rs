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

/// How long an issued ref stays valid.
const REF_TTL: Duration = Duration::from_secs(120);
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
    GetText {
        r: String,
        reply: Sender<Result<String, String>>,
    },
    Invoke {
        r: String,
        pattern: String,
        reply: Sender<Result<String, String>>,
    },
    SetValue {
        r: String,
        value: String,
        reply: Sender<Result<String, String>>,
    },
    ResolveRef {
        r: String,
        reply: Sender<Result<ResolvedRef, String>>,
    },
    ClickPoint {
        x: i32,
        y: i32,
        reply: Sender<Result<String, String>>,
    },
    ClickRef {
        r: String,
        reply: Sender<Result<String, String>>,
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
        .name("winmuse-uia".to_string())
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

pub fn get_element_text(r: &str) -> Result<String, String> {
    let r = r.to_string();
    roundtrip(|reply| Req::GetText { r, reply }, CALL_TIMEOUT)
}

pub fn invoke_element(r: &str, pattern: &str) -> Result<String, String> {
    let (r, pattern) = (r.to_string(), pattern.to_string());
    roundtrip(|reply| Req::Invoke { r, pattern, reply }, CALL_TIMEOUT)
}

pub fn set_element_value(r: &str, value: &str) -> Result<String, String> {
    let (r, value) = (r.to_string(), value.to_string());
    roundtrip(|reply| Req::SetValue { r, value, reply }, CALL_TIMEOUT)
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
pub fn resolve_ref_point(r: &str) -> Result<ResolvedRef, String> {
    let r = r.to_string();
    roundtrip(|reply| Req::ResolveRef { r, reply }, CALL_TIMEOUT)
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
pub fn click_ref(r: &str) -> Result<String, String> {
    let r = r.to_string();
    roundtrip(|reply| Req::ClickRef { r, reply }, CALL_TIMEOUT)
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

#[cfg(windows)]
struct CacheEntry {
    el: IUIAutomationElement,
    issued: Instant,
    automation_id: String,
    control_type: i32,
    rect: [i32; 4],
}

#[cfg(windows)]
struct Worker {
    automation: IUIAutomation,
    walker: IUIAutomationTreeWalker,
    cache: HashMap<String, CacheEntry>,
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
        Ok((automation, walker)) => Worker { automation, walker, cache: HashMap::new(), seq: 0 },
        Err(e) => {
            // Answer every request with the init error, forever.
            let msg = format!("UI Automation is unavailable on this PC: {e}");
            for req in rx {
                match req {
                    Req::List { reply, .. } => {
                        let _ = reply.send(Err(msg.clone()));
                    }
                    Req::GetText { reply, .. }
                    | Req::Invoke { reply, .. }
                    | Req::SetValue { reply, .. }
                    | Req::ClickPoint { reply, .. }
                    | Req::ClickRef { reply, .. }
                    | Req::ReadWindow { reply, .. }
                    | Req::Ping { reply, .. } => {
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
            Req::GetText { r, reply } => {
                let _ = reply.send(w.get_text(&r));
            }
            Req::Invoke { r, pattern, reply } => {
                let _ = reply.send(w.invoke(&r, &pattern));
            }
            Req::SetValue { r, value, reply } => {
                let _ = reply.send(w.set_value(&r, &value));
            }
            Req::ResolveRef { r, reply } => {
                let _ = reply.send(w.resolve_ref(&r));
            }
            Req::ClickPoint { x, y, reply } => {
                let _ = reply.send(w.click_point(x, y));
            }
            Req::ClickRef { r, reply } => {
                let _ = reply.send(w.click_ref(&r));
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
            Req::ClearCache => w.cache.clear(),
        }
    }
}

#[cfg(windows)]
impl Worker {
    fn prune_expired(&mut self) {
        let now = Instant::now();
        self.cache.retain(|_, e| now.duration_since(e.issued) < REF_TTL);
    }

    fn lookup(&mut self, r: &str) -> Result<IUIAutomationElement, String> {
        Ok(self.lookup_verified(r)?.0)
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

    fn resolve_ref(&mut self, r: &str) -> Result<ResolvedRef, String> {
        let (el, rect, moved) = self.lookup_verified(r)?;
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
        let (name, control_type, rect, enabled, native) = unsafe {
            (
                el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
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
        text_out: &mut Vec<String>,
        text_total: &mut usize,
    ) -> Value {
        *budget = budget.saturating_sub(1);
        self.seq += 1;
        let r = format!("uia:{hwnd}:{}", self.seq);

        let (name, automation_id, control_type, rect, enabled, offscreen) = unsafe {
            (
                el.CurrentName().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentAutomationId().map(|b| b.to_string()).unwrap_or_default(),
                el.CurrentControlType().unwrap_or(UIA_CONTROLTYPE_ID(0)),
                el.CurrentBoundingRectangle().unwrap_or(RECT::default()),
                el.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(false),
                el.CurrentIsOffscreen().map(|b| b.as_bool()).unwrap_or(false),
            )
        };
        self.cache.insert(
            r.clone(),
            CacheEntry {
                el: el.clone(),
                issued: Instant::now(),
                automation_id: automation_id.clone(),
                control_type: control_type.0,
                rect: [rect.left, rect.top, rect.right, rect.bottom],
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
            "control_type": control_type_name(control_type),
            "rect": [rect.left, rect.top, rect.right, rect.bottom],
            "enabled": enabled,
            "offscreen": offscreen,
            "patterns": patterns,
            "children": children,
            "truncated": truncated,
        })
    }

    fn get_text(&mut self, r: &str) -> Result<String, String> {
        let el = self.lookup(r)?;
        unsafe {
            if el.CurrentIsPassword().map(|b| b.as_bool()).unwrap_or(false) {
                return Ok("This element is a password field; its value is never returned.".to_string());
            }
            if let Some(vp) = pattern::<IUIAutomationValuePattern>(&el, UIA_ValuePatternId) {
                let v = vp.CurrentValue().map(|b| b.to_string()).unwrap_or_default();
                return Ok(truncate_text(&v));
            }
            if let Some(tp) = pattern::<IUIAutomationTextPattern>(&el, UIA_TextPatternId) {
                if let Ok(range) = tp.DocumentRange() {
                    let v = range.GetText(8192).map(|b| b.to_string()).unwrap_or_default();
                    return Ok(truncate_text(&v));
                }
            }
        }
        Err("element exposes neither a Value nor a Text pattern; read its Name via list_elements instead".to_string())
    }

    fn invoke(&mut self, r: &str, pattern: &str) -> Result<String, String> {
        let el = self.lookup(r)?;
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
        Ok(format!("{pattern} applied to {desc}"))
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

    fn click_ref(&mut self, r: &str) -> Result<String, String> {
        let (el, _, _) = self.lookup_verified(r)?;
        self.click_at(&el)
    }

    fn set_value(&mut self, r: &str, value: &str) -> Result<String, String> {
        let el = self.lookup(r)?;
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
        Ok(format!("value set ({} chars)", value.chars().count()))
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
