//! Runtime monitor enumeration (fork spec section 3).
//!
//! Nothing machine-shaped is baked in: the monitor list, each
//! output's geometry in virtual-desktop coordinates, and each
//! output's effective DPI are discovered at call time via
//! EnumDisplayMonitors / GetMonitorInfoW / GetDpiForMonitor.
//! Order is deterministic: primary first, then by top, then left.

use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayMonitors, GetMonitorInfoW, HDC, HMONITOR, MONITORINFOEXW,
};
use windows::Win32::UI::HiDpi::{GetDpiForMonitor, MDT_EFFECTIVE_DPI};

#[derive(Clone, Debug, PartialEq)]
pub struct MonitorInfo {
    /// Index in the list returned by `list_monitors` (0-based).
    /// This is the index `screenshot` accepts as its `monitor`
    /// target and the index `screen_info` reports.
    pub index: usize,
    /// Device name, e.g. `\\.\DISPLAY1`.
    pub device_name: String,
    /// Left edge in virtual-desktop pixels (may be negative).
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
    /// Effective DPI (physical pixels per inch at current scaling).
    pub dpi_x: u32,
    pub dpi_y: u32,
}

impl MonitorInfo {
    pub fn right(&self) -> i32 {
        self.left + self.width
    }
    pub fn bottom(&self) -> i32 {
        self.top + self.height
    }
    /// Display scaling factor relative to 96 DPI (1.0 = 100%).
    pub fn scale_factor(&self) -> f64 {
        (self.dpi_x as f64) / 96.0
    }
    pub fn rect(&self) -> RECT {
        RECT {
            left: self.left,
            top: self.top,
            right: self.right(),
            bottom: self.bottom(),
        }
    }
}

/// Stable fingerprint of a monitor layout (device, geometry,
/// primary flag, in enumeration order).
pub fn layout_signature(mons: &[MonitorInfo]) -> String {
    mons.iter()
        .map(|m| {
            format!(
                "{}:{}:{}:{}:{}:{}",
                m.device_name, m.left, m.top, m.width, m.height, m.primary as u8
            )
        })
        .collect::<Vec<_>>()
        .join(";")
}

/// Layout as JSON for results (`displays` on a layout change).
pub fn layout_json(mons: &[MonitorInfo]) -> serde_json::Value {
    serde_json::Value::Array(
        mons.iter()
            .map(|m| {
                serde_json::json!({
                    "index": m.index,
                    "device": m.device_name,
                    "left": m.left,
                    "top": m.top,
                    "width": m.width,
                    "height": m.height,
                    "primary": m.primary,
                })
            })
            .collect(),
    )
}

/// Compare `mons` against the stored signature, store the new
/// one, and report whether the layout changed. The first call
/// (no stored signature) only sets the baseline.
pub fn layout_changed(prev: &Mutex<Option<String>>, mons: &[MonitorInfo]) -> bool {
    let sig = layout_signature(mons);
    let mut guard = prev.lock().unwrap_or_else(|e| e.into_inner());
    let changed = matches!(&*guard, Some(old) if *old != sig);
    *guard = Some(sig);
    changed
}

/// All monitors in the virtual desktop, primary first.
pub fn list_monitors() -> Vec<MonitorInfo> {
    let mut handles: Vec<HMONITOR> = Vec::new();
    unsafe extern "system" fn cb(hmonitor: HMONITOR, _hdc: HDC, _rect: *mut RECT, lparam: LPARAM) -> windows::core::BOOL {
        let v = &mut *(lparam.0 as *mut Vec<HMONITOR>);
        v.push(hmonitor);
        windows::core::BOOL::from(true)
    }
    unsafe {
        let _ = EnumDisplayMonitors(
            None,
            None,
            Some(cb),
            LPARAM(&mut handles as *mut _ as isize),
        );
    }
    let mut out: Vec<MonitorInfo> = Vec::new();
    for h in handles {
        let mut info = MONITORINFOEXW::default();
        info.monitorInfo.cbSize = std::mem::size_of::<MONITORINFOEXW>() as u32;
        let ok = unsafe { GetMonitorInfoW(h, &mut info.monitorInfo as *mut _) }.as_bool();
        if !ok {
            continue;
        }
        let rc = info.monitorInfo.rcMonitor;
        let (mut dpi_x, mut dpi_y) = (96u32, 96u32);
        let _ = unsafe { GetDpiForMonitor(h, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y) };
        if dpi_x == 0 {
            dpi_x = 96;
        }
        if dpi_y == 0 {
            dpi_y = 96;
        }
        let name_end = info.szDevice.iter().position(|c| *c == 0).unwrap_or(info.szDevice.len());
        out.push(MonitorInfo {
            index: 0,
            device_name: String::from_utf16_lossy(&info.szDevice[..name_end]),
            left: rc.left,
            top: rc.top,
            width: rc.right - rc.left,
            height: rc.bottom - rc.top,
            primary: info.monitorInfo.dwFlags & 1 != 0, // MONITOR_DEFAULTTOPRIMARY
            dpi_x,
            dpi_y,
        });
    }
    out.sort_by(|a, b| {
        b.primary
            .cmp(&a.primary)
            .then(a.top.cmp(&b.top))
            .then(a.left.cmp(&b.left))
    });
    for (i, m) in out.iter_mut().enumerate() {
        m.index = i;
    }
    out
}

pub fn primary_monitor() -> Option<MonitorInfo> {
    list_monitors().into_iter().find(|m| m.primary)
}

/// The bounding rectangle of the whole virtual desktop:
/// (left, top, width, height) in virtual-desktop pixels.
pub fn virtual_desktop_rect(monitors: &[MonitorInfo]) -> (i32, i32, i32, i32) {
    if monitors.is_empty() {
        return (0, 0, 0, 0);
    }
    let left = monitors.iter().map(|m| m.left).min().unwrap_or(0);
    let top = monitors.iter().map(|m| m.top).min().unwrap_or(0);
    let right = monitors.iter().map(|m| m.right()).max().unwrap_or(0);
    let bottom = monitors.iter().map(|m| m.bottom()).max().unwrap_or(0);
    (left, top, (right - left).max(0), (bottom - top).max(0))
}
#[cfg(test)]
mod tests {
    use super::*;

    fn mon(device: &str, left: i32, top: i32, w: i32, h: i32, primary: bool) -> MonitorInfo {
        MonitorInfo {
            index: 0,
            device_name: device.to_string(),
            left,
            top,
            width: w,
            height: h,
            primary,
            dpi_x: 96,
            dpi_y: 96,
        }
    }

    #[test]
    fn signature_stable_and_sensitive() {
        let a = vec![
            mon("DISPLAY1", 0, 0, 1920, 1080, true),
            mon("DISPLAY2", 1920, 0, 1920, 1080, false),
        ];
        assert_eq!(layout_signature(&a), layout_signature(&a.clone()));
        let mut resized = a.clone();
        resized[1].width = 1280;
        assert_ne!(layout_signature(&a), layout_signature(&resized));
        let mut removed = a.clone();
        removed.pop();
        assert_ne!(layout_signature(&a), layout_signature(&removed));
        let mut moved = a.clone();
        moved[1].left = 2560;
        assert_ne!(layout_signature(&a), layout_signature(&moved));
    }

    #[test]
    fn changed_flag_lifecycle() {
        let prev = Mutex::new(None);
        let a = vec![mon("DISPLAY1", 0, 0, 1920, 1080, true)];
        assert!(!layout_changed(&prev, &a));
        assert!(!layout_changed(&prev, &a));
        let b = vec![mon("DISPLAY1", 0, 0, 2560, 1440, true)];
        assert!(layout_changed(&prev, &b));
        assert!(!layout_changed(&prev, &b));
    }
}