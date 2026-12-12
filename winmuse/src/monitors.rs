//! Runtime monitor enumeration (fork spec section 3).
//!
//! Nothing machine-shaped is baked in: the monitor list, each
//! output's geometry in virtual-desktop coordinates, and each
//! output's effective DPI are discovered at call time via
//! EnumDisplayMonitors / GetMonitorInfoW / GetDpiForMonitor.
//! Order is deterministic: primary first, then by top, then left.

use std::collections::HashMap;
use std::sync::Mutex;

use windows::Win32::Foundation::{LPARAM, RECT};
use windows::core::{PCWSTR, PWSTR};
use windows::Win32::Graphics::Gdi::{
    EnumDisplayDevicesW, EnumDisplayMonitors, GetMonitorInfoW, DISPLAY_DEVICEW, HDC,
    HMONITOR, MONITORINFOEXW,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY,
    HKEY_LOCAL_MACHINE,
    KEY_READ,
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
    /// Stable EDID-derived identity (manufacturer, product,
    /// serial), unaffected by DISPLAY renumbering across
    /// reboots and replugs. Falls back to the device-id
    /// vendor instance, then the device name, when no EDID
    /// record is reachable.
    pub identity: String,
    /// False when the identity is only the device name or is
    /// duplicated across displays (cloned/spoofed EDID, KVMs):
    /// the spec asks for uncertainty to be reported instead of
    /// pretending stability (section 9.1).
    pub identity_certain: bool,
    /// Source adapter description, best effort (empty when the
    /// OS does not name one for this output).
    pub adapter: String,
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

/// Parse a stable identity from an EDID block: manufacturer
/// letters, product code, and the serial-number descriptor
/// (0xFF), else the numeric serial field, else the name
/// descriptor (0xFC). Pure.
pub fn parse_edid_identity(edid: &[u8]) -> Option<String> {
    if edid.len() < 72 || edid[0] != 0 || edid[1] != 0xFF {
        return None;
    }
    let bits = u16::from_be_bytes([edid[8], edid[9]]);
    let (c1, c2, c3) = (
        ((bits >> 10) & 0x1F) as u8,
        ((bits >> 5) & 0x1F) as u8,
        (bits & 0x1F) as u8,
    );
    if !(1..=26).contains(&c1) || !(1..=26).contains(&c2) || !(1..=26).contains(&c3) {
        return None;
    }
    let mfr: String = [c1, c2, c3]
        .iter()
        .map(|v| char::from(b'A' + v - 1))
        .collect();
    let product = u16::from_le_bytes([edid[10], edid[11]]);
    let serial_num = u32::from_le_bytes([edid[12], edid[13], edid[14], edid[15]]);
    let desc_text = |b: &[u8]| -> String {
        String::from_utf8_lossy(b)
            .trim_end_matches(|c| c == ' ' || c == '\0' || c == '\n')
            .trim()
            .to_string()
    };
    let mut serial_text: Option<String> = None;
    let mut name_text: Option<String> = None;
    for i in 0..4 {
        let off = 54 + i * 18;
        if off + 18 > edid.len() {
            break;
        }
        let blk = &edid[off..off + 18];
        if blk[0] != 0 || blk[1] != 0 || blk[2] != 0 {
            continue;
        }
        match blk[3] {
            0xFF => {
                let t = desc_text(&blk[5..18]);
                if !t.is_empty() {
                    serial_text = Some(t);
                }
            }
            0xFC => {
                let t = desc_text(&blk[5..18]);
                if !t.is_empty() && name_text.is_none() {
                    name_text = Some(t);
                }
            }
            _ => {}
        }
    }
    let suffix = serial_text
        .or_else(|| {
            if serial_num != 0 {
                Some(serial_num.to_string())
            } else {
                None
            }
        })
        .or(name_text);
    Some(match suffix {
        Some(s) => format!("{mfr}{product:04X}-{s}"),
        None => format!("{mfr}{product:04X}"),
    })
}

/// Split a monitor DISPLAY_DEVICE DeviceID into hardware
/// id and instance tail. Two shapes occur in the wild:
/// `MONITOR\<hw>\{guid}\<tail>` and `MONITOR\<hw>\<tail>`.
/// The tail is the registry instance segment under
/// Enum\DISPLAY\<hw>. Adapter DeviceIDs (PCI...) are not
/// monitor ids and return None. Pure.
fn parse_device_id(device_id: &str) -> Option<(String, String)> {
    let parts: Vec<&str> = device_id.split('\\').collect();
    if parts.len() >= 4 {
        Some((parts[1].to_string(), parts[3].to_string()))
    } else if parts.len() == 3 && parts[0].eq_ignore_ascii_case("MONITOR") {
        Some((parts[1].to_string(), parts[2].to_string()))
    } else {
        None
    }
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|c| *c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Read the EDID blob for one display instance from the
/// Enum\DISPLAY registry tree. Best-effort: None on any
/// failure (caller falls back to the device-id identity).
fn edid_for_device(hw_id: &str, tail: &str) -> Option<Vec<u8>> {
    let wide = |s: &str| -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    };
    let base = format!(r"SYSTEM\CurrentControlSet\Enum\DISPLAY\{hw_id}");
    let base_w = wide(&base);
    let mut hkey = HKEY::default();
    let rc = unsafe {
        RegOpenKeyExW(
            HKEY_LOCAL_MACHINE,
            PCWSTR(base_w.as_ptr()),
            None,
            KEY_READ,
            &mut hkey,
        )
    };
    if rc.0 != 0 {
        return None;
    }
    let mut found: Option<Vec<u8>> = None;
    for idx in 0..16u32 {
        let mut name_buf = [0u16; 256];
        let mut name_len = name_buf.len() as u32;
        let rc = unsafe {
            RegEnumKeyExW(
                hkey,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                None,
                None,
                None,
            )
        };
        if rc.0 != 0 {
            break;
        }
        let sub = String::from_utf16_lossy(&name_buf[..name_len as usize]);
        if !(sub == tail || sub.ends_with(&format!("&{tail}")) || sub.ends_with(tail)) {
            continue;
        }
        let sub_path = format!("{base}\\{sub}\\Device Parameters");
        let sub_w = wide(&sub_path);
        let mut sub_key = HKEY::default();
        let rc_open = unsafe {
            RegOpenKeyExW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(sub_w.as_ptr()),
                None,
                KEY_READ,
                &mut sub_key,
            )
        };
        if rc_open.0 == 0 {
            let val_w = wide("EDID");
            let mut buf = [0u8; 512];
            let mut len = buf.len() as u32;
            let rc2 = unsafe {
                RegQueryValueExW(
                    sub_key,
                    PCWSTR(val_w.as_ptr()),
                    None,
                    None,
                    Some(buf.as_mut_ptr()),
                    Some(&mut len),
                )
            };
            let _ = unsafe { RegCloseKey(sub_key) };
            if rc2.0 == 0 && len > 0 {
                found = Some(buf[..len as usize].to_vec());
                break;
            }
        }
    }
    let _ = unsafe { RegCloseKey(hkey) };
    found
}

/// GDI device name -> (EDID hardware id, registry instance)
/// from the DisplayConfig target device path
/// (`\\\\?\\DISPLAY#<hw>#<instance>#{guid}`). This is the
/// mapping EnumDisplayDevices cannot give: it ties a GDI
/// name (\\.\\DISPLAY11) to the exact Enum\\DISPLAY
/// instance whose EDID belongs to that physical output, so
/// two identical panels stay distinct.
fn display_config_instances() -> HashMap<String, (String, String)> {
    use windows::Win32::Devices::Display::{
        DisplayConfigGetDeviceInfo, GetDisplayConfigBufferSizes, QueryDisplayConfig,
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME, DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
        DISPLAYCONFIG_DEVICE_INFO_HEADER, DISPLAYCONFIG_MODE_INFO, DISPLAYCONFIG_PATH_INFO,
        DISPLAYCONFIG_SOURCE_DEVICE_NAME, DISPLAYCONFIG_TARGET_DEVICE_NAME,
        QDC_ONLY_ACTIVE_PATHS,
    };
    let mut out = HashMap::new();
    unsafe {
        let (mut n_paths, mut n_modes) = (0u32, 0u32);
        if GetDisplayConfigBufferSizes(
            QDC_ONLY_ACTIVE_PATHS,
            &mut n_paths,
            &mut n_modes,
        )
        .0 != 0
        {
            return out;
        }
        let mut paths = vec![DISPLAYCONFIG_PATH_INFO::default(); n_paths as usize];
        let mut modes = vec![DISPLAYCONFIG_MODE_INFO::default(); n_modes as usize];
        if QueryDisplayConfig(
            QDC_ONLY_ACTIVE_PATHS,
            &mut n_paths,
            paths.as_mut_ptr(),
            &mut n_modes,
            modes.as_mut_ptr(),
            None,
        )
        .0 != 0
        {
            return out;
        }
        paths.truncate(n_paths as usize);
        for path in &paths {
            let mut src = DISPLAYCONFIG_SOURCE_DEVICE_NAME::default();
            src.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_SOURCE_DEVICE_NAME>() as u32,
                adapterId: path.sourceInfo.adapterId,
                id: path.sourceInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut src.header) != 0 {
                continue;
            }
            let gdi_name = wide_to_string(&src.viewGdiDeviceName);
            let mut tgt = DISPLAYCONFIG_TARGET_DEVICE_NAME::default();
            tgt.header = DISPLAYCONFIG_DEVICE_INFO_HEADER {
                r#type: DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME,
                size: std::mem::size_of::<DISPLAYCONFIG_TARGET_DEVICE_NAME>() as u32,
                adapterId: path.targetInfo.adapterId,
                id: path.targetInfo.id,
            };
            if DisplayConfigGetDeviceInfo(&mut tgt.header) != 0 {
                continue;
            }
            let device_path = wide_to_string(&tgt.monitorDevicePath);
            // \\?\DISPLAY#SAM76DF#5&26ab65c&0&UID4609#{guid}
            let segs: Vec<&str> = device_path.split('#').collect();
            if segs.len() >= 3 && !gdi_name.is_empty() {
                out.insert(
                    gdi_name,
                    (segs[1].to_string(), segs[2].to_string()),
                );
            }
        }
    }
    out
}

/// Device name -> (stable identity, adapter description)
/// for every enumerated display. Monitors are enumerated
/// through their adapter (EnumDisplayDevicesW with the
/// adapter name), because only the monitor-level DeviceID
/// carries the MONITOR\\<hw>\\<instance> identity the EDID
/// registry lookup keys on; adapter-level DeviceIDs are PCI
/// ids and never resolve to an EDID identity.
fn device_identities() -> HashMap<String, (String, String)> {
    let mut map = HashMap::new();
    let dc_instances = display_config_instances();
    let mut i = 0u32;
    loop {
        let mut dd = DISPLAY_DEVICEW::default();
        dd.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
        let ok = unsafe {
            EnumDisplayDevicesW(
                PCWSTR::null(),
                i,
                &mut dd,
                0,
            )
            .as_bool()
        };
        if !ok {
            break;
        }
        i += 1;
        let name = wide_to_string(&dd.DeviceName);
        if name.is_empty() {
            continue;
        }
        let adapter_desc = wide_to_string(&dd.DeviceString);
        // Exact instance from DisplayConfig when available.
        if let Some((hw, instance)) = dc_instances.get(&name) {
            let identity = edid_for_device(hw, instance)
                .and_then(|edid| parse_edid_identity(&edid))
                .unwrap_or_else(|| format!("{hw}\\{instance}"));
            map.insert(name, (identity, adapter_desc));
            continue;
        }
        // Monitor level for this adapter (fallback).
        let name_w: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        let mut j = 0u32;
        let mut identity: Option<String> = None;
        loop {
            let mut md = DISPLAY_DEVICEW::default();
            md.cb = std::mem::size_of::<DISPLAY_DEVICEW>() as u32;
            let mok = unsafe {
                EnumDisplayDevicesW(
                    PCWSTR(name_w.as_ptr()),
                    j,
                    &mut md,
                    0,
                )
                .as_bool()
            };
            if !mok {
                break;
            }
            j += 1;
            let did = wide_to_string(&md.DeviceID);
            if did.is_empty() {
                continue;
            }
            identity = parse_device_id(&did).and_then(|(hw, tail)| {
                edid_for_device(&hw, &tail)
                    .and_then(|edid| parse_edid_identity(&edid))
                    .or_else(|| Some(format!("{hw}\\{tail}")))
            });
            if identity.is_some() {
                break;
            }
        }
        let identity = identity.unwrap_or_else(|| name.clone());
        map.insert(name, (identity, adapter_desc));
    }
    map
}

/// Stable fingerprint of a monitor layout (identity, geometry,
/// primary flag, in enumeration order).
pub fn layout_signature(mons: &[MonitorInfo]) -> String {
    mons.iter()
        .map(|m| {
            format!(
                "{}:{}:{}:{}:{}:{}",
                m.identity, m.left, m.top, m.width, m.height, m.primary as u8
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
                    "identity": m.identity,
                    "identity_certain": m.identity_certain,
                    "adapter": m.adapter,
                    "orientation": if m.width >= m.height { "landscape" } else { "portrait" },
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
    let identities = device_identities();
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
        let device_name = String::from_utf16_lossy(&info.szDevice[..name_end]);
        let (identity, adapter) = identities
            .get(&device_name)
            .cloned()
            .unwrap_or_else(|| (device_name.clone(), String::new()));
        let identity_certain = identity != device_name;
        out.push(MonitorInfo {
            index: 0,
            device_name,
            identity,
            identity_certain,
            adapter,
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
    // Identical identities on two displays cannot both be
    // certain (cloned EDID): mark every duplicate uncertain.
    let mut counts: HashMap<String, usize> = HashMap::new();
    for m in &out {
        *counts.entry(m.identity.to_ascii_lowercase()).or_default() += 1;
    }
    for m in &mut out {
        if counts.get(&m.identity.to_ascii_lowercase()).copied().unwrap_or(0) > 1 {
            m.identity_certain = false;
        }
    }
    out
}

pub fn primary_monitor() -> Option<MonitorInfo> {
    list_monitors().into_iter().find(|m| m.primary)
}

/// Resolve a monitor by stable EDID identity (preferred)
/// or by device name. Case-insensitive exact match.
pub fn find_by_identity(mons: &[MonitorInfo], id: &str) -> Option<MonitorInfo> {
    let needle = id.trim();
    mons.iter()
        .find(|m| m.identity.eq_ignore_ascii_case(needle))
        .or_else(|| mons.iter().find(|m| m.device_name.eq_ignore_ascii_case(needle)))
        .cloned()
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
            identity: device.to_string(),
            identity_certain: true,
            adapter: String::new(),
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
    fn edid_identity_parses_serial_descriptor() {
        let mut edid = vec![0u8; 128];
        edid[1] = 0xFF;
        // "DEL" manufacturer bits.
        edid[8] = 0x10;
        edid[9] = 0xAC;
        // Product code LE 0xA140.
        edid[10] = 0x40;
        edid[11] = 0xA1;
        // Serial descriptor at block 0 (offset 54).
        edid[54 + 3] = 0xFF;
        let serial = b"ABC1235";
        edid[54 + 5..54 + 5 + serial.len()].copy_from_slice(serial);
        assert_eq!(
            parse_edid_identity(&edid).as_deref(),
            Some("DELA140-ABC1235")
        );
        // Numeric serial fallback when no descriptor.
        let mut edid2 = edid.clone();
        edid2[54 + 3] = 0xFD;
        edid2[12] = 0x78;
        edid2[13] = 0x56;
        assert_eq!(
            parse_edid_identity(&edid2).as_deref(),
            Some("DELA140-22136")
        );
        // Bad header rejected.
        assert!(parse_edid_identity(&[0u8; 128]).is_none());
    }

    #[test]
    fn find_by_identity_prefers_stable_id() {
        let mut a = mon("DISPLAY1", 0, 0, 1920, 1080, true);
        a.identity = "DELA140-SER1".to_string();
        let b = mon("DISPLAY2", 1920, 0, 1920, 1080, false);
        let mons = vec![a, b];
        assert_eq!(
            find_by_identity(&mons, "dela140-ser1").map(|m| m.device_name),
            Some("DISPLAY1".to_string())
        );
        assert_eq!(
            find_by_identity(&mons, "DISPLAY2")
                .map(|m| m.index),
            Some(0)
        );
        assert!(find_by_identity(&mons, "NOPE").is_none());
    }

    #[test]
    fn duplicate_identities_are_uncertain() {
        // list_monitors marks duplicates; emulate its rule here.
        let mut a = mon("DISPLAY1", 0, 0, 1920, 1080, true);
        let mut b = mon("DISPLAY2", 1920, 0, 1920, 1080, false);
        a.identity = "SAME-EDID".to_string();
        b.identity = "SAME-EDID".to_string();
        let mut mons = vec![a, b];
        let mut counts: HashMap<String, usize> = HashMap::new();
        for m in &mons {
            *counts.entry(m.identity.to_ascii_lowercase()).or_default() += 1;
        }
        for m in &mut mons {
            if counts.get(&m.identity.to_ascii_lowercase()).copied().unwrap_or(0) > 1 {
                m.identity_certain = false;
            }
        }
        assert!(mons.iter().all(|m| !m.identity_certain));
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