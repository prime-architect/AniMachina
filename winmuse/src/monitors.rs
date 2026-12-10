//! Runtime monitor enumeration (fork spec section 3).
//!
//! Nothing machine-shaped is baked in: the monitor list, each
//! output's geometry in virtual-desktop coordinates, and each
//! output's effective DPI are discovered at call time via
//! EnumDisplayMonitors / GetMonitorInfoW / GetDpiForMonitor.
//! Order is deterministic: primary first, then by top, then left.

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
