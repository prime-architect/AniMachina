//! Presence signals (fork spec sections 4-5): generic Windows
//! signals only — seconds since last input, session lock state,
//! foreground window/process. No machine-specific heuristics.

use windows::Win32::Foundation::HWND;
use windows::Win32::Foundation::HANDLE;
use windows::Win32::System::StationsAndDesktops::{
    CloseDesktop, GetThreadDesktop, GetUserObjectInformationW, OpenInputDesktop,
    DESKTOP_CONTROL_FLAGS, DESKTOP_READOBJECTS, HDESK, UOI_NAME,
};
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Input::KeyboardAndMouse::{GetLastInputInfo, LASTINPUTINFO};
use windows::Win32::UI::WindowsAndMessaging::GetForegroundWindow;

pub struct Presence {
    pub idle_seconds: f64,
    pub session_locked: bool,
    pub foreground_hwnd: Option<isize>,
    pub foreground_title: Option<String>,
    pub foreground_process: Option<String>,
}

/// Seconds since the last keyboard/mouse input (system-wide,
/// via LASTINPUTINFO + tick count).
pub fn idle_seconds() -> Option<f64> {
    let mut info = LASTINPUTINFO {
        cbSize: std::mem::size_of::<LASTINPUTINFO>() as u32,
        dwTime: 0,
    };
    let ok = unsafe { GetLastInputInfo(&mut info) }.as_bool();
    if !ok {
        return None;
    }
    let now = unsafe { windows::Win32::System::SystemInformation::GetTickCount() };
    let elapsed_ms = now.wrapping_sub(info.dwTime);
    Some(elapsed_ms as f64 / 1000.0)
}

fn desktop_name(h: HDESK) -> Option<String> {
    let mut buf = vec![0u16; 512];
    let mut needed: u32 = 0;
    let ok = unsafe {
        GetUserObjectInformationW(
            HANDLE(h.0),
            UOI_NAME,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            (buf.len() * 2) as u32,
            Some(&mut needed),
        )
    }
    .is_ok();
    if !ok {
        return None;
    }
    let len = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    Some(String::from_utf16_lossy(&buf[..len]))
}

/// True when the interactive session is locked (input desktop is
/// the secure desktop, not this thread's desktop — compared by
/// desktop name, since distinct opens yield distinct handles) or
/// the input desktop cannot be opened.
pub fn session_locked() -> bool {
    let thread_id = unsafe { GetCurrentThreadId() };
    let thread_desk = unsafe { GetThreadDesktop(thread_id) };
    let input_desk =
        unsafe { OpenInputDesktop(DESKTOP_CONTROL_FLAGS(0), false, DESKTOP_READOBJECTS) };
    match input_desk {
        Ok(h) => {
            let locked = match &thread_desk {
                Ok(t) => match (desktop_name(*t), desktop_name(h)) {
                    (Some(a), Some(b)) => !a.eq_ignore_ascii_case(&b),
                    _ => t.0 != h.0,
                },
                Err(_) => true,
            };
            let _ = unsafe { CloseDesktop(h) };
            locked
        }
        Err(_) => true,
    }
}

/// Presence-gate decision (fork spec section 5). Returns `Some`
/// with a human-readable reason when GUI action tools must refuse
/// with `GATED:`; `None` when they may proceed. Read tools are
/// never gated (the caller applies this only to action tools).
/// Unknown idle state fails closed in `auto` mode.
pub fn gate_reason(
    mode: crate::config::GuiGate,
    idle_threshold_seconds: u64,
) -> Option<String> {
    use crate::config::GuiGate;
    match mode {
        GuiGate::Off => None,
        GuiGate::On => Some("gui_gate is on".to_string()),
        GuiGate::AlwaysConfirm => Some(
            "always_confirm: explicit takeover confirmation required".to_string(),
        ),
        GuiGate::Auto => {
            if session_locked() {
                return Some("session is locked".to_string());
            }
            match idle_seconds() {
                Some(idle) if idle < idle_threshold_seconds as f64 => Some(format!(
                    "user_active: user active {idle:.0}s ago (idle threshold {idle_threshold_seconds}s)"
                )),
                Some(_) => None,
                None => Some("last-input state unavailable".to_string()),
            }
        }
    }
}

pub fn sample() -> Presence {
    let fg = unsafe { GetForegroundWindow() };
    let (title, process, hwnd) = if fg == HWND::default() || fg.0.is_null() {
        (None, None, None)
    } else {
        let raw = fg.0 as isize;
        let title = crate::win::list_windows()
            .into_iter()
            .find(|(h, _)| *h == raw)
            .map(|(_, t)| t);
        let process = crate::win::process_name_of_hwnd_value(raw);
        (title, process, Some(raw))
    };
    Presence {
        idle_seconds: idle_seconds().unwrap_or(-1.0),
        session_locked: session_locked(),
        foreground_hwnd: hwnd,
        foreground_title: title,
        foreground_process: process,
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::GuiGate;

    #[test]
    fn gate_modes_deterministic() {
        assert!(gate_reason(GuiGate::Off, 60).is_none());
        assert!(gate_reason(GuiGate::On, 60).unwrap().contains("gui_gate is on"));
        assert!(gate_reason(GuiGate::AlwaysConfirm, 60)
            .unwrap()
            .contains("always_confirm"));
    }
}