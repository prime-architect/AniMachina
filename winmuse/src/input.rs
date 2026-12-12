//! Mouse and keyboard input via Win32 SendInput (the same mechanism
//! pyautogui uses), plus clipboard paste for Unicode text.

use std::thread::sleep;
use std::time::Duration;

use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, VkKeyScanW, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT,
    KEYBD_EVENT_FLAGS, KEYEVENTF_KEYUP, MOUSEINPUT, MOUSE_EVENT_FLAGS, MOUSEEVENTF_ABSOLUTE,
    MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP,
    MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, MOUSEEVENTF_VIRTUALDESK,
    MOUSEEVENTF_WHEEL, MOUSEEVENTF_XUP, VIRTUAL_KEY,
    VK_BACK, VK_CAPITAL, VK_CONTROL, VK_DELETE, VK_DOWN, VK_END, VK_ESCAPE, VK_F1, VK_HOME,
    VK_INSERT, VK_LEFT, VK_LWIN, VK_MENU, VK_NEXT, VK_PRIOR, VK_RETURN, VK_RIGHT, VK_SHIFT,
    VK_LCONTROL, VK_LMENU, VK_LSHIFT, VK_RCONTROL, VK_RMENU, VK_RSHIFT, VK_RWIN,
    VK_SNAPSHOT, VK_SPACE, VK_TAB, VK_UP,
    KEYEVENTF_UNICODE,
};
use windows::Win32::Foundation::{HWND, LPARAM, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::ScreenToClient;
use windows::Win32::UI::WindowsAndMessaging::{
    PostMessageW, WindowFromPoint, WM_CHAR, WM_KEYDOWN, WM_KEYUP,
    WM_LBUTTONDBLCLK, WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MBUTTONDOWN, WM_MBUTTONUP,
    WM_MOUSEMOVE, WM_MOUSEWHEEL, WM_RBUTTONDOWN, WM_RBUTTONUP,
};

use crate::monitors;

fn send(inputs: &[INPUT]) -> Result<(), String> {
    let n = unsafe {
        SendInput(inputs, std::mem::size_of::<INPUT>() as i32)
    };
    if n as usize != inputs.len() {
        return Err(format!("SendInput sent {n} of {}", inputs.len()));
    }
    Ok(())
}

fn mouse_input(dx: i32, dy: i32, data: u32, flags: MOUSE_EVENT_FLAGS) -> INPUT {
    INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dx,
                dy,
                mouseData: data,
                dwFlags: flags,
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn key_input(vk: VIRTUAL_KEY, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: vk,
                wScan: 0,
                dwFlags: if up {
                    KEYEVENTF_KEYUP
                } else {
                    KEYBD_EVENT_FLAGS(0)
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

/// Convert a real virtual-desktop pixel to SendInput's 0..=65535
/// absolute space over the whole virtual desktop (the
/// MOUSEEVENTF_VIRTUALDESK mapping). Computed in i64 and clamped:
/// an out-of-range coordinate from a client must not overflow.
fn to_abs(x: i32, y: i32) -> (i32, i32) {
    let monitors = monitors::list_monitors();
    let (vx, vy, vw, vh) = monitors::virtual_desktop_rect(&monitors);
    let nx = if vw > 1 {
        (((x as i64 - vx as i64) * 65535) / (vw as i64 - 1)).clamp(0, 65535) as i32
    } else {
        0
    };
    let ny = if vh > 1 {
        (((y as i64 - vy as i64) * 65535) / (vh as i64 - 1)).clamp(0, 65535) as i32
    } else {
        0
    };
    (nx, ny)
}

pub fn move_to(x: i32, y: i32) -> Result<(), String> {
    let (ax, ay) = to_abs(x, y);
    send(&[mouse_input(
        ax,
        ay,
        0,
        MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
    )])
}

fn button_flags(button: &str, down: bool) -> Result<MOUSE_EVENT_FLAGS, String> {
    match (button, down) {
        ("left", true) => Ok(MOUSEEVENTF_LEFTDOWN),
        ("left", false) => Ok(MOUSEEVENTF_LEFTUP),
        ("right", true) => Ok(MOUSEEVENTF_RIGHTDOWN),
        ("right", false) => Ok(MOUSEEVENTF_RIGHTUP),
        ("middle", true) => Ok(MOUSEEVENTF_MIDDLEDOWN),
        ("middle", false) => Ok(MOUSEEVENTF_MIDDLEUP),
        _ => Err(format!("unknown button '{button}'")),
    }
}

pub fn click(x: i32, y: i32, button: &str, clicks: i64) -> Result<(), String> {
    move_to(x, y)?;
    let down = button_flags(button, true)?;
    let up = button_flags(button, false)?;
    for _ in 0..clicks.clamp(1, 10) {
        send(&[mouse_input(0, 0, 0, down)])?;
        sleep(Duration::from_millis(30));
        send(&[mouse_input(0, 0, 0, up)])?;
        sleep(Duration::from_millis(30));
    }
    Ok(())
}

pub fn drag(x1: i32, y1: i32, x2: i32, y2: i32, duration_s: f64) -> Result<(), String> {
    let duration_s = duration_s.clamp(0.0, 30.0);
    move_to(x1, y1)?;
    send(&[mouse_input(0, 0, 0, MOUSEEVENTF_LEFTDOWN)])?;
    let steps = 20;
    let step_ms = ((duration_s * 1000.0) / steps as f64) as u64;
    for i in 1..=steps {
        let x = (x1 as i64 + (x2 as i64 - x1 as i64) * i as i64 / steps as i64) as i32;
        let y = (y1 as i64 + (y2 as i64 - y1 as i64) * i as i64 / steps as i64) as i32;
        move_to(x, y)?;
        if step_ms > 0 {
            sleep(Duration::from_millis(step_ms));
        }
    }
    send(&[mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP)])
}

/// Emergency release of every physically held input (C1):
/// mouse buttons (left/right/middle/X1/X2) and all modifier
/// keys go up. Safe to call when nothing is held. Returns a
/// short human-readable summary; never fails the caller.
pub fn release_all_physical() -> String {
    let mut inputs: Vec<INPUT> = Vec::new();
    inputs.push(mouse_input(0, 0, 0, MOUSEEVENTF_LEFTUP));
    inputs.push(mouse_input(0, 0, 0, MOUSEEVENTF_RIGHTUP));
    inputs.push(mouse_input(0, 0, 0, MOUSEEVENTF_MIDDLEUP));
    inputs.push(mouse_input(0, 0, 1, MOUSEEVENTF_XUP));
    inputs.push(mouse_input(0, 0, 2, MOUSEEVENTF_XUP));
    let mods = [
        VK_SHIFT,
        VK_CONTROL,
        VK_MENU,
        VK_LWIN,
        VK_RWIN,
        VK_LSHIFT,
        VK_RSHIFT,
        VK_LCONTROL,
        VK_RCONTROL,
        VK_LMENU,
        VK_RMENU,
    ];
    for vk in mods {
        inputs.push(key_input(vk, true));
    }
    let n = inputs.len();
    match send(&inputs) {
        Ok(()) => format!("released all held inputs ({n} events sent)"),
        Err(e) => format!("release_all_physical send failed: {e}"),
    }
}

pub fn scroll(amount: i64, at: Option<(i32, i32)>) -> Result<(), String> {
    if let Some((x, y)) = at {
        move_to(x, y)?;
    }
    // WHEEL_DELTA (120) per notch; positive = up, matching pyautogui.
    let data = (amount.clamp(-1000, 1000) * 120) as u32;
    send(&[mouse_input(0, 0, data, MOUSEEVENTF_WHEEL)])
}

fn vk_for(name: &str) -> Option<VIRTUAL_KEY> {
    let v = match name {
        "ctrl" | "control" => VK_CONTROL,
        "shift" => VK_SHIFT,
        "alt" => VK_MENU,
        "win" | "windows" | "cmd" | "command" | "meta" => VK_LWIN,
        "enter" | "return" => VK_RETURN,
        "esc" | "escape" => VK_ESCAPE,
        "tab" => VK_TAB,
        "space" => VK_SPACE,
        "backspace" => VK_BACK,
        "delete" | "del" => VK_DELETE,
        "insert" => VK_INSERT,
        "home" => VK_HOME,
        "end" => VK_END,
        "pageup" => VK_PRIOR,
        "pagedown" => VK_NEXT,
        "up" => VK_UP,
        "down" => VK_DOWN,
        "left" => VK_LEFT,
        "right" => VK_RIGHT,
        "capslock" => VK_CAPITAL,
        "printscreen" => VK_SNAPSHOT,
        _ => {
            if let Some(rest) = name.strip_prefix('f') {
                if let Ok(n) = rest.parse::<u16>() {
                    if (1..=24).contains(&n) {
                        return Some(VIRTUAL_KEY(VK_F1.0 + n - 1));
                    }
                }
            }
            let mut chars = name.chars();
            if let (Some(c), None) = (chars.next(), chars.next()) {
                if c.is_ascii_alphanumeric() {
                    return Some(VIRTUAL_KEY(c.to_ascii_uppercase() as u16));
                }
                let scan = unsafe { VkKeyScanW(c as u16) };
                if scan != -1 {
                    return Some(VIRTUAL_KEY((scan & 0xff) as u16));
                }
            }
            return None;
        }
    };
    Some(v)
}

/// Press a key or shortcut: 'enter', 'ctrl+c', 'alt+tab', ...
/// Modifiers go down in order and come up in reverse (pyautogui
/// hotkey semantics). Returns the normalized combo.
fn parse_vks(spec: &str) -> Result<(Vec<String>, Vec<VIRTUAL_KEY>), String> {
    let parts: Vec<String> = spec
        .split('+')
        .map(|p| p.trim().to_lowercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err("no keys given".into());
    }
    let mut vks = Vec::new();
    for p in &parts {
        vks.push(vk_for(p).ok_or_else(|| format!("unknown key '{p}'"))?);
    }
    Ok((parts, vks))
}

pub fn key_press(spec: &str) -> Result<String, String> {
    let (parts, vks) = parse_vks(spec)?;
    if vks.len() > 1 {
        // Chords go out as sequential SendInput calls: a single
        // batched call is missed by some targets (notably edit
        // controls consuming Ctrl+A).
        return key_chord_sequential(spec);
    }
    let mut inputs: Vec<INPUT> = vks.iter().map(|&vk| key_input(vk, false)).collect();
    inputs.extend(vks.iter().rev().map(|&vk| key_input(vk, true)));
    send(&inputs)?;
    Ok(parts.join("+"))
}

/// Press a chord as separate sequential key events with small
/// delays (shell shortcuts such as Ctrl+Win+Arrow are missed
/// when the whole chord arrives in a single SendInput batch).
pub fn key_chord_sequential(spec: &str) -> Result<String, String> {
    let (parts, vks) = parse_vks(spec)?;
    for &vk in &vks {
        send(&[key_input(vk, false)])?;
        sleep(Duration::from_millis(80));
    }
    for &vk in vks.iter().rev() {
        send(&[key_input(vk, true)])?;
        sleep(Duration::from_millis(80));
    }
    Ok(parts.join("+"))
}

/// Paste text via the clipboard (Ctrl+V), like the Python server:
/// Unicode-safe. Fork spec section 4: the prior clipboard text
/// contents are restored afterwards only if the clipboard still
/// holds what we put there (sequence-number guard, section 8.3;
/// a non-text prior clipboard is left replaced; best-effort
/// otherwise). This backs paste_text (B3);
/// type_text below is true keystroke-by-keystroke typing.
pub fn paste_text(text: &str) -> Result<usize, String> {
    let prior: Option<String> = arboard::Clipboard::new()
        .ok()
        .and_then(|mut cb| cb.get_text().ok());
    {
        let mut cb = arboard::Clipboard::new().map_err(|e| format!("clipboard: {e}"))?;
        cb.set_text(text.to_string())
            .map_err(|e| format!("clipboard set: {e}"))?;
    }
    // Restore guard (section 8.3): record the sequence number
    // of our own write; restore the prior clipboard only if
    // the clipboard still holds exactly that write.
    let ours = crate::clipboard::clipboard_sequence();
    sleep(Duration::from_millis(40));
    let pasted = key_press("ctrl+v");
    sleep(Duration::from_millis(40));
    if let Some(prior_text) = prior {
        if should_restore(ours, crate::clipboard::clipboard_sequence()) {
            if let Ok(mut cb) = arboard::Clipboard::new() {
                let _ = cb.set_text(prior_text);
            }
        }
    }
    pasted?;
    Ok(text.chars().count())
}

/// Clipboard restore guard (section 8.3): restore the prior
/// clipboard only when the sequence number is unchanged
/// since our own write. 0 (unavailable) never restores. Pure.
fn should_restore(ours: u32, now: u32) -> bool {
    ours != 0 && ours == now
}

fn unicode_input(unit: u16, up: bool) -> INPUT {
    INPUT {
        r#type: INPUT_KEYBOARD,
        Anonymous: INPUT_0 {
            ki: KEYBDINPUT {
                wVk: VIRTUAL_KEY(0),
                wScan: unit,
                dwFlags: if up {
                    KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
                } else {
                    KEYEVENTF_UNICODE
                },
                time: 0,
                dwExtraInfo: 0,
            },
        },
    }
}

fn unicode_inputs(text: &str) -> Vec<INPUT> {
    let mut v = Vec::with_capacity(text.len() * 2);
    for u in text.encode_utf16() {
        v.push(unicode_input(u, false));
        v.push(unicode_input(u, true));
    }
    v
}

/// Type text keystroke by keystroke via SendInput Unicode
/// events (B3): every UTF-16 code unit, so Japanese text and
/// emoji (surrogate pairs) land exactly as given. The clipboard
/// is not touched.
pub fn type_text(text: &str) -> Result<usize, String> {
    let inputs = unicode_inputs(text);
    for chunk in inputs.chunks(1024) {
        send(chunk)?;
    }
    Ok(text.chars().count())
}

/// Read the clipboard as text (empty string when it holds no text).
pub fn clipboard_get_text() -> Result<String, String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| format!("clipboard: {e}"))?;
    cb.get_text().map_err(|e| format!("clipboard get: {e}"))
}

/// Replace the clipboard contents with text.
pub fn clipboard_set_text(text: &str) -> Result<(), String> {
    let mut cb = arboard::Clipboard::new().map_err(|e| format!("clipboard: {e}"))?;
    cb.set_text(text.to_string())
        .map_err(|e| format!("clipboard set: {e}"))
}

// ---------------------------------------------------------------------------
// Message delivery (B2): window messages posted to a target
// window instead of SendInput. No cursor move, no focus change;
// many apps accept mouse/key messages addressed to them directly.
// ---------------------------------------------------------------------------

/// Pack client coordinates into a mouse-message lParam.
pub fn pack_lparam(x: i32, y: i32) -> i32 {
    (((y as u32) & 0xFFFF) << 16 | ((x as u32) & 0xFFFF)) as i32
}

fn post(hwnd: isize, msg: u32, w: usize, l: i32) -> bool {
    unsafe {
        PostMessageW(
            Some(HWND(hwnd as *mut _)),
            msg,
            WPARAM(w),
            LPARAM(l as isize),
        )
        .is_ok()
    }
}

/// The actual (child) window at a real screen point plus the
/// point in its client coordinates. None when no window is there.
pub fn client_at_point(x: i32, y: i32) -> Option<(isize, i32, i32)> {
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return None;
        }
        to_client(hwnd.0 as isize, x, y).map(|(cx, cy)| (hwnd.0 as isize, cx, cy))
    }
}

/// Convert a real screen point into client coordinates of hwnd.
pub fn to_client(hwnd: isize, x: i32, y: i32) -> Option<(i32, i32)> {
    unsafe {
        let mut pt = POINT { x, y };
        if ScreenToClient(HWND(hwnd as *mut _), &mut pt).as_bool() {
            Some((pt.x, pt.y))
        } else {
            None
        }
    }
}

pub fn click_message(
    hwnd: isize,
    cx: i32,
    cy: i32,
    button: &str,
    clicks: i64,
 ) -> Result<(), String> {
    let (down_msg, up_msg) = match button {
        "left" => (WM_LBUTTONDOWN, WM_LBUTTONUP),
        "right" => (WM_RBUTTONDOWN, WM_RBUTTONUP),
        "middle" => (WM_MBUTTONDOWN, WM_MBUTTONUP),
        _ => return Err(format!("unknown button '{button}'")),
    };
    let lp = pack_lparam(cx, cy);
    post(hwnd, WM_MOUSEMOVE, 0, lp);
    let n = clicks.clamp(1, 10);
    for i in 0..n {
        if i == 1 && button == "left" {
            post(hwnd, WM_LBUTTONDBLCLK, 1, lp);
        } else {
            post(hwnd, down_msg, 1, lp);
        }
        sleep(Duration::from_millis(30));
        post(hwnd, up_msg, 0, lp);
        sleep(Duration::from_millis(30));
    }
    Ok(())
}

pub fn move_message(hwnd: isize, cx: i32, cy: i32) {
    post(hwnd, WM_MOUSEMOVE, 0, pack_lparam(cx, cy));
}

pub fn drag_message(
    hwnd: isize,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    duration_s: f64,
 ) {
    let duration_s = duration_s.clamp(0.0, 30.0);
    post(hwnd, WM_MOUSEMOVE, 0, pack_lparam(x1, y1));
    post(hwnd, WM_LBUTTONDOWN, 1, pack_lparam(x1, y1));
    let steps = 20i64;
    let step_ms = ((duration_s * 1000.0) / steps as f64) as u64;
    for i in 1..=steps {
        let x = (x1 as i64 + (x2 as i64 - x1 as i64) * i / steps) as i32;
        let y = (y1 as i64 + (y2 as i64 - y1 as i64) * i / steps) as i32;
        post(hwnd, WM_MOUSEMOVE, 1, pack_lparam(x, y));
        if step_ms > 0 {
            sleep(Duration::from_millis(step_ms));
        }
    }
    post(hwnd, WM_LBUTTONUP, 0, pack_lparam(x2, y2));
}

/// WM_MOUSEWHEEL: wParam carries the delta, lParam the SCREEN
/// point (per the Win32 contract for this message).
pub fn scroll_message(hwnd: isize, screen_x: i32, screen_y: i32, amount: i64) {
    let delta = (amount.clamp(-1000, 1000) * 120) as i32;
    let w = (((delta as u32) & 0xFFFF) << 16) as usize;
    post(hwnd, WM_MOUSEWHEEL, w, pack_lparam(screen_x, screen_y));
}

pub fn key_message(hwnd: isize, spec: &str) -> Result<String, String> {
    let (parts, vks) = parse_vks(spec)?;
    // A single printable character goes out as WM_CHAR only: a
    // posted WM_KEYDOWN is also translated by the receiver queue
    // into WM_CHAR, and edit controls that consume the keydown
    // would insert the character twice.
    if vks.len() == 1 {
        let vk = vks[0].0;
        let ch = match vk {
            0x41..=0x5A => Some((vk as u8).to_ascii_lowercase() as usize),
            0x30..=0x39 => Some(vk as usize),
            0x20 => Some(0x20usize),
            _ => None,
        };
        if let Some(c) = ch {
            post(hwnd, WM_CHAR, c, 0);
            return Ok(parts.join("+"));
        }
    }
    for vk in &vks {
        post(hwnd, WM_KEYDOWN, vk.0 as usize, 0);
    }
    for vk in vks.iter().rev() {
        post(hwnd, WM_KEYUP, vk.0 as usize, 0);
    }
    Ok(parts.join("+"))
}

/// Type text as WM_CHAR messages (one per UTF-16 code unit).
pub fn type_message(hwnd: isize, text: &str) -> usize {
    for u in text.encode_utf16() {
        post(hwnd, WM_CHAR, u as usize, 0);
    }
    text.chars().count()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pack_lparam_cases() {
        assert_eq!(pack_lparam(0, 0), 0);
        assert_eq!(pack_lparam(1, 2), (2 << 16) | 1);
        assert_eq!(pack_lparam(-1, -1), -1);
        assert_eq!(pack_lparam(0x12345, 0x2), (2 << 16) | 0x2345);
    }

    #[test]
    fn unicode_inputs_cover_surrogate_pairs() {
        let v = unicode_inputs("a😀");
        assert_eq!(v.len(), 6);
        unsafe {
            assert_eq!(v[0].Anonymous.ki.wScan, 0x61);
            assert_eq!(v[2].Anonymous.ki.wScan, 0xD83D);
            assert_eq!(v[4].Anonymous.ki.wScan, 0xDE00);
            assert_eq!(
                v[1].Anonymous.ki.dwFlags,
                KEYEVENTF_UNICODE | KEYEVENTF_KEYUP
            );
        }
    }
}

#[cfg(test)]
mod paste_guard_tests {
    use super::should_restore;

    #[test]
    fn restore_only_when_sequence_unchanged() {
        assert!(should_restore(7, 7));
        assert!(!should_restore(7, 8));
        assert!(!should_restore(7, 6));
        // Unavailable sequence (0) never restores, even if both sides are 0.
        assert!(!should_restore(0, 0));
        assert!(!should_restore(0, 9));
    }
}
