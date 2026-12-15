//! User-presence handoff prompt (first-input gate).
//!
//! When animachina is about to deliver its first input of an
//! operation and the PC user is present and active, a animachina
//! prompt window asks on screen whether to hand control over.
//! Approval or timeout proceeds; an explicit Cancel fails the
//! input call with a typed error and marks the operation
//! declined. operation_begin itself never prompts.
//! The prompt reuses the same presence signal as the presence
//! tool (presence::idle_seconds / session_locked); no second
//! input tracker is added.

use std::time::{Duration, Instant};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    BeginPaint, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreatePen, CreateSolidBrush,
    DeleteDC, DeleteObject, EndPaint, FillRect, FrameRect, GdiFlush, InvalidateRect, RoundRect,
    GetTextExtentPoint32W, SelectObject, SetBkMode, SetTextColor,
    TextOutW, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS,
    ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, HFONT, HGDIOBJ,
    OUT_DEFAULT_PRECIS, PS_SOLID, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{SetFocus, VK_ESCAPE, VK_RETURN};
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DestroyWindow, DispatchMessageW, GetWindowLongPtrW,
    GetWindowRect, LoadCursorW, PeekMessageW, PostQuitMessage, RegisterClassExW,
    SetForegroundWindow, SetTimer, SetWindowLongPtrW, ShowWindow, TranslateMessage,
    UpdateLayeredWindow, GWLP_USERDATA, IDC_ARROW, MSG, PM_REMOVE, SPI_GETWORKAREA, SW_SHOW,
    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, ULW_ALPHA, WM_CLOSE, WM_DESTROY, WM_ERASEBKGND, WM_KEYDOWN,
    WM_LBUTTONDOWN, WM_PAINT, WM_TIMER, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_TOPMOST, WS_POPUP,
    WS_VISIBLE,
};

use crate::config::Config;
use crate::state::Shared;

/// What the gate decided before any prompt was considered.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffDecision {
    /// handoff_prompt = "off": never prompt (legacy behaviour).
    Disabled,
    /// No prompt needed: user idle, session locked, idle state
    /// unknown, or an approval happened within the cooldown.
    NotRequired,
    /// Show the prompt and wait for the answer or the timeout.
    Prompt,
}

/// Pure gate decision. The user counts as active when the idle
/// reading is below `threshold_s`; unknown idle state cannot
/// prove activity, so it never prompts (silence must not
/// deadlock a remote-driven agent).
pub fn decide(
    disabled: bool,
    locked: bool,
    idle_seconds: Option<f64>,
    threshold_s: u64,
    cooldown_active: bool,
) -> HandoffDecision {
    if disabled {
        return HandoffDecision::Disabled;
    }
    if locked || cooldown_active {
        return HandoffDecision::NotRequired;
    }
    match idle_seconds {
        Some(idle) if idle < threshold_s as f64 => HandoffDecision::Prompt,
        _ => HandoffDecision::NotRequired,
    }
}

/// How the user answered the prompt (or the wait timed out).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HandoffAnswer {
    Approved,
    Declined,
    Timeout,
}

/// Outcome of one gated operation_begin, for status and audit.
pub struct GateOutcome {
    pub result: &'static str,
    pub shown: bool,
    pub idle_seconds: Option<f64>,
}

/// Run the handoff gate at an operation's first input-class
/// call under guided or full: record the shared status
/// snapshot, audit the decision (with `trigger` recorded as
/// the resolving tool), and show the prompt when required.
/// The caller fails the input call when the outcome is
/// "declined". `trigger` is the tool whose call resolved the
/// gate: a physical input tool, or "input_batch".
pub fn run_gate(
    shared: &Shared,
    cfg: &Config,
    profile: &str,
    label: &str,
    trigger: &str,
) -> GateOutcome {
    let idle = crate::presence::idle_seconds();
    let locked = crate::presence::session_locked();
    let cooldown_active = shared.handoff_cooldown_active(cfg.handoff_cooldown_s);
    let decision = decide(
        cfg.handoff_prompt == "off",
        locked,
        idle,
        cfg.handoff_idle_threshold_s,
        cooldown_active,
    );
    let (result, shown, approved) = match decision {
        HandoffDecision::Disabled => ("disabled", false, false),
        HandoffDecision::NotRequired => ("not_required", false, false),
        HandoffDecision::Prompt => {
            // While the prompt is on screen, a concurrent input
            // call (the operator answering via a second call)
            // delivers without re-entering the gate.
            shared
                .handoff_prompt_active
                .store(true, std::sync::atomic::Ordering::Relaxed);
            let (answer, shown) =
                prompt_user(Duration::from_secs(cfg.handoff_timeout_s));
            shared
                .handoff_prompt_active
                .store(false, std::sync::atomic::Ordering::Relaxed);
            let (r, ap) = match answer {
                HandoffAnswer::Approved => ("approved", true),
                HandoffAnswer::Declined => ("declined", false),
                HandoffAnswer::Timeout => ("timeout", shown),
            };
            (r, shown, ap)
        }
    };
    let idle_r = idle.map(|v| (v * 10.0).round() / 10.0);
    shared.handoff_record(shown, result, idle_r, approved);
    if cfg.audit_enabled {
        crate::audit::log_full(
            &shared.audit_path,
            trigger,
            profile,
            &format!("handoff_{result}"),
            &serde_json::json!({
                "trigger_tool": trigger,
                "label": label,
                "handoff_result": result,
                "handoff_prompt_shown": shown,
                "handoff_idle_seconds": idle_r,
                "handoff_idle_threshold_s": cfg.handoff_idle_threshold_s,
                "handoff_timeout_s": cfg.handoff_timeout_s,
                "handoff_cooldown_s": cfg.handoff_cooldown_s,
                "handoff_prompt": cfg.handoff_prompt,
                "handoff_cooldown_active": cooldown_active,
                "session_locked": locked,
            }),
            None,
            result == "declined",
        );
    }
    GateOutcome {
        result,
        shown,
        idle_seconds: idle_r,
    }
}

/// Show the prompt on a dedicated thread and wait for the
/// answer. Returns the answer and whether the window was
/// actually shown. The window enforces the timeout itself; the
/// recv deadline is only a backstop against a wedged thread.
pub fn prompt_user(timeout: Duration) -> (HandoffAnswer, bool) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let v = run_prompt(timeout);
        let _ = tx.send(v);
    });
    match rx.recv_timeout(timeout + Duration::from_secs(10)) {
        Ok(v) => v,
        Err(_) => (HandoffAnswer::Timeout, false),
    }
}

// ---------- prompt window ----------

const CLIENT_W: i32 = 560;
const CLIENT_H: i32 = 240;
const BTN_Y: i32 = 176;
const BTN_H: i32 = 40;
const BTN_W: i32 = 200;
/// Transparent margin around the card, for the drop shadow.
const SHADOW: i32 = 18;
const WIN_W: i32 = CLIENT_W + 2 * SHADOW;
const WIN_H: i32 = CLIENT_H + 2 * SHADOW;
const CARD_R: f32 = 16.0;

/// (x, y, w, h) window rects: (Proceed, Cancel).
fn button_rects() -> ((i32, i32, i32, i32), (i32, i32, i32, i32)) {
    (
        (SHADOW + 320, SHADOW + BTN_Y, BTN_W, BTN_H),
        (SHADOW + 40, SHADOW + BTN_Y, BTN_W, BTN_H),
    )
}

fn hit(rect: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    x >= rect.0 && x < rect.0 + rect.2 && y >= rect.1 && y < rect.1 + rect.3
}

struct PromptState {
    deadline: Instant,
    answer: Option<HandoffAnswer>,
}

fn make_font(px: i32, weight: i32) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            PCWSTR::from_raw(face.as_ptr()),
        )
    }
}

fn run_prompt(timeout: Duration) -> (HandoffAnswer, bool) {
    unsafe {
        let hinst = match GetModuleHandleW(None) {
            Ok(m) => HINSTANCE(m.0),
            Err(_) => return (HandoffAnswer::Timeout, false),
        };
        let class_name = windows::core::w!("AniMachinaHandoffPrompt");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let state_ptr = Box::into_raw(Box::new(PromptState {
            deadline: Instant::now() + timeout,
            answer: None,
        }));
        // Borderless box: the window IS the card (plus the
        // transparent shadow margin); there is no title bar,
        // no system menu, and no resize border.
        let (ow, oh) = (WIN_W, WIN_H);
        let mut wa = RECT::default();
        let _ = windows::Win32::UI::WindowsAndMessaging::SystemParametersInfoW(
            SPI_GETWORKAREA,
            0,
            Some((&mut wa as *mut RECT).cast()),
            SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
        );
        let x = wa.left + (((wa.right - wa.left) - ow) / 2).max(0);
        let y = wa.top + (((wa.bottom - wa.top) - oh) / 2).max(0);
        let hwnd = match CreateWindowExW(
            WS_EX_TOPMOST | WS_EX_LAYERED,
            class_name,
            windows::core::w!(""),
            WS_POPUP | WS_VISIBLE,
            x,
            y,
            ow,
            oh,
            None,
            None,
            Some(hinst),
            None,
        ) {
            Ok(h) => h,
            Err(_) => {
                drop(Box::from_raw(state_ptr));
                return (HandoffAnswer::Timeout, false);
            }
        };
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, state_ptr as isize);
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
        let _ = SetFocus(Some(hwnd));
        let _ = SetTimer(Some(hwnd), 1, 200, None);
        let mut last_remaining: i64 = -1;
        loop {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
            let st = &mut *state_ptr;
            if st.answer.is_none() && Instant::now() >= st.deadline {
                st.answer = Some(HandoffAnswer::Timeout);
            }
            if st.answer.is_some() {
                break;
            }
            let remaining = st
                .deadline
                .saturating_duration_since(Instant::now())
                .as_secs_f64()
                .ceil() as i64;
            if remaining != last_remaining {
                last_remaining = remaining;
                let full = RECT {
                    left: 0,
                    top: 0,
                    right: WIN_W,
                    bottom: WIN_H,
                };
                let _ = InvalidateRect(Some(hwnd), Some(&full as *const RECT), true);
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        let _ = DestroyWindow(hwnd);
        let st = Box::from_raw(state_ptr);
        (st.answer.unwrap_or(HandoffAnswer::Timeout), true)
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let state_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut PromptState;
    if state_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    match msg {
        WM_KEYDOWN => {
            let key = wparam.0 as u16;
            if key == VK_RETURN.0 {
                (*state_ptr).answer = Some(HandoffAnswer::Approved);
                let _ = DestroyWindow(hwnd);
            } else if key == VK_ESCAPE.0 {
                (*state_ptr).answer = Some(HandoffAnswer::Declined);
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let x = (lparam.0 & 0xFFFF) as i16 as i32;
            let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
            let (proceed, cancel) = button_rects();
            if hit(proceed, x, y) {
                (*state_ptr).answer = Some(HandoffAnswer::Approved);
                let _ = DestroyWindow(hwnd);
            } else if hit(cancel, x, y) {
                (*state_ptr).answer = Some(HandoffAnswer::Declined);
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        // No chrome-level dismiss: Alt+F4 / system close is
        // swallowed. The prompt resolves only via Proceed,
        // Cancel, the keyboard answers, or the timeout.
        WM_CLOSE => LRESULT(0),
        WM_TIMER => {
            let _ = InvalidateRect(Some(hwnd), None, true);
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_PAINT => {
            paint(hwnd, &*state_ptr);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

unsafe fn draw_centered(
    dc: windows::Win32::Graphics::Gdi::HDC,
    text: &str,
    center_x: i32,
    y: i32,
) {
    use windows::Win32::Foundation::SIZE;
    let wide: Vec<u16> = text.encode_utf16().collect();
    let mut sz = SIZE::default();
    let _ = GetTextExtentPoint32W(dc, &wide, &mut sz);
    let _ = TextOutW(dc, center_x - sz.cx / 2, y, &wide);
}

unsafe fn paint(hwnd: HWND, st: &PromptState) {
    let mut ps = windows::Win32::Graphics::Gdi::PAINTSTRUCT::default();
    let paint_dc = BeginPaint(hwnd, &mut ps);
    // Render into an offscreen 32bpp DIB and present layered:
    // per-pixel alpha gives the borderless card its rounded
    // corners and soft drop shadow. The card content below is
    // drawn into `dc` (the memory DC), offset by the shadow
    // margin, exactly as the old client-area paint did.
    let mem = CreateCompatibleDC(Some(paint_dc));
    let mut bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: WIN_W,
            biHeight: -WIN_H,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: 0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
    let dib = match CreateDIBSection(Some(paint_dc), &mut bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
        Ok(d) => d,
        Err(_) => {
            let _ = DeleteDC(mem);
            let _ = EndPaint(hwnd, &ps);
            return;
        }
    };
    let old_bmp = SelectObject(mem, HGDIOBJ(dib.0));
    let dc = mem;
    let card = RECT {
        left: SHADOW,
        top: SHADOW,
        right: SHADOW + CLIENT_W,
        bottom: SHADOW + CLIENT_H,
    };
    let bg = CreateSolidBrush(COLORREF(0x0030241F));
    let _ = FillRect(dc, &card, bg);
    let _ = DeleteObject(HGDIOBJ(bg.0));
    // accent inner frame (overhaul Part D.2 pill family)
    let inner = RECT {
        left: card.left + 6,
        top: card.top + 6,
        right: card.right - 6,
        bottom: card.bottom - 6,
    };
    let fb = CreateSolidBrush(COLORREF(0x00FAA560));
    let _ = FrameRect(dc, &inner, fb);
    let _ = DeleteObject(HGDIOBJ(fb.0));
    let _ = SetBkMode(dc, TRANSPARENT);
    let cx = SHADOW + CLIENT_W / 2;
    let heading = make_font(22, 700);
    let body = make_font(16, 400);
    let btn = make_font(16, 700);
    let old = SelectObject(dc, HGDIOBJ(heading.0));
    let _ = SetTextColor(dc, COLORREF(0x00FFFFFF));
    draw_centered(dc, "animachina is about to take control", cx, card.top + 24);
    let _ = SelectObject(dc, old);
    let old = SelectObject(dc, HGDIOBJ(body.0));
    let _ = SetTextColor(dc, COLORREF(0x00CCC0B8));
    draw_centered(
        dc,
        "Hand control of this machine over to the waiting agent?",
        cx,
        card.top + 68,
    );
    draw_centered(
        dc,
        "Click Proceed or press Enter to hand over control.",
        cx,
        card.top + 94,
    );
    draw_centered(
        dc,
        "Click Cancel or press Esc to refuse.",
        cx,
        card.top + 120,
    );
    let remaining = st
        .deadline
        .saturating_duration_since(Instant::now())
        .as_secs_f64()
        .ceil() as i64;
    draw_centered(
        dc,
        &format!("If nobody answers, control proceeds automatically in {remaining}s."),
        cx,
        card.top + 146,
    );
    let _ = SelectObject(dc, old);
    let (proceed, cancel) = button_rects();
    for (rect, rgb, brgb, label) in [
        (proceed, 0x00F6823Bu32, 0x00FAA560u32, "Proceed (Enter)"),
        (cancel, 0x003C3C96u32, 0x0096968Cu32, "Cancel (Esc)"),
    ] {
        let r = RECT {
            left: rect.0,
            top: rect.1,
            right: rect.0 + rect.2,
            bottom: rect.1 + rect.3,
        };
        let brush = CreateSolidBrush(COLORREF(rgb));
        let pen = CreatePen(PS_SOLID, 1, COLORREF(brgb));
        let old_b = SelectObject(dc, HGDIOBJ(brush.0));
        let old_p = SelectObject(dc, HGDIOBJ(pen.0));
        let _ = RoundRect(dc, r.left, r.top, r.right, r.bottom, 24, 24);
        let _ = SelectObject(dc, old_b);
        let _ = SelectObject(dc, old_p);
        let _ = DeleteObject(HGDIOBJ(brush.0));
        let _ = DeleteObject(HGDIOBJ(pen.0));
        let old = SelectObject(dc, HGDIOBJ(btn.0));
        let _ = SetTextColor(dc, COLORREF(0x00FFFFFF));
        draw_centered(dc, label, rect.0 + rect.2 / 2, rect.1 + 10);
        let _ = SelectObject(dc, old);
    }
    let _ = DeleteObject(HGDIOBJ(heading.0));
    let _ = DeleteObject(HGDIOBJ(body.0));
    let _ = DeleteObject(HGDIOBJ(btn.0));
    // Per-pixel alpha: opaque inside the rounded card, a soft
    // shadow outside it, transparent beyond the shadow's reach.
    let _ = GdiFlush();
    let px = std::slice::from_raw_parts_mut(bits as *mut u8, (WIN_W * WIN_H * 4) as usize);
    let (ccx, ccy) = (
        card.left as f32 + CLIENT_W as f32 / 2.0,
        card.top as f32 + CLIENT_H as f32 / 2.0,
    );
    let (hw, hh) = (CLIENT_W as f32 / 2.0 - CARD_R, CLIENT_H as f32 / 2.0 - CARD_R);
    for y in 0..WIN_H {
        for x in 0..WIN_W {
            let d = sd_round_box(x as f32 + 0.5 - ccx, y as f32 + 0.5 - ccy, hw, hh, CARD_R);
            let idx = ((y * WIN_W + x) * 4) as usize;
            if d <= 0.0 {
                let cov = if d < -1.0 { 1.0 } else { 0.5 - d };
                px[idx + 3] = (255.0 * cov) as u8;
            } else {
                let a = 115.0 * (-d / 8.0).exp();
                if a >= 1.0 {
                    px[idx] = 14;
                    px[idx + 1] = 17;
                    px[idx + 2] = 22;
                    px[idx + 3] = a as u8;
                } else {
                    px[idx + 3] = 0;
                }
            }
        }
    }
    let blend = BLENDFUNCTION {
        BlendOp: 0, // AC_SRC_OVER
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: 1, // AC_SRC_ALPHA
    };
    let mut wr = RECT::default();
    let _ = GetWindowRect(hwnd, &mut wr);
    let dst = POINT { x: wr.left, y: wr.top };
    let size = SIZE { cx: WIN_W, cy: WIN_H };
    let _ = UpdateLayeredWindow(
        hwnd,
        Some(paint_dc),
        Some(&dst),
        Some(&size),
        Some(dc),
        Some(&POINT { x: 0, y: 0 }),
        COLORREF(0),
        Some(&blend),
        ULW_ALPHA,
    );
    let _ = SelectObject(dc, old_bmp);
    let _ = DeleteObject(HGDIOBJ(dib.0));
    let _ = DeleteDC(dc);
    let _ = EndPaint(hwnd, &ps);
}

/// Signed distance to a rounded box centred on the origin
/// (negative inside): the straight-section half extents are
/// reduced by the corner radius, as in the overlay pill SDF.
fn sd_round_box(px: f32, py: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let qx = px.abs() - hw;
    let qy = py.abs() - hh;
    let ax = qx.max(0.0);
    let ay = qy.max(0.0);
    (ax * ax + ay * ay).sqrt() + qx.max(qy).min(0.0) - r
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn decide_off_never_prompts() {
        assert_eq!(
            decide(true, false, Some(0.0), 60, false),
            HandoffDecision::Disabled
        );
    }

    #[test]
    fn decide_locked_never_prompts() {
        assert_eq!(
            decide(false, true, Some(0.0), 60, false),
            HandoffDecision::NotRequired
        );
    }

    #[test]
    fn decide_idle_at_or_above_threshold_not_required() {
        assert_eq!(
            decide(false, false, Some(60.0), 60, false),
            HandoffDecision::NotRequired
        );
        assert_eq!(
            decide(false, false, Some(61.5), 60, false),
            HandoffDecision::NotRequired
        );
    }

    #[test]
    fn decide_idle_below_threshold_prompts() {
        assert_eq!(
            decide(false, false, Some(59.9), 60, false),
            HandoffDecision::Prompt
        );
        assert_eq!(
            decide(false, false, Some(0.0), 60, false),
            HandoffDecision::Prompt
        );
    }

    #[test]
    fn decide_unknown_idle_not_required() {
        assert_eq!(
            decide(false, false, None, 60, false),
            HandoffDecision::NotRequired
        );
    }

    #[test]
    fn decide_cooldown_suppresses_prompt() {
        assert_eq!(
            decide(false, false, Some(1.0), 60, true),
            HandoffDecision::NotRequired
        );
    }

    #[test]
    fn button_hit_regions() {
        let (proceed, cancel) = button_rects();
        assert!(hit(proceed, 420, 196));
        assert!(hit(cancel, 140, 196));
        assert!(!hit(proceed, 280, 196));
        assert!(!hit(cancel, 280, 196));
        assert!(!hit(proceed, 0, 0));
        assert!(!hit(cancel, 420, 100));
    }
}
