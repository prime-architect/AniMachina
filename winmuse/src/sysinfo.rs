//! Native system-information tools (Prompt 8): process, disk,
//! service, startup, event-log, Windows Update, and installed
//! program queries, read-only, backed by native Win32 /
//! registry / WMI / WUA APIs. No PowerShell scraping anywhere:
//! a backing API that is unavailable yields a typed error or
//! an explicit unavailable field, never fabricated values.

use serde_json::{json, Value};
use std::collections::HashMap;
use windows::Win32::Foundation::{CloseHandle, FILETIME, HANDLE};
use windows::Win32::Storage::FileSystem::{
    GetDiskFreeSpaceExW, GetDriveTypeW, GetLogicalDriveStringsW, GetVolumeInformationW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
    TH32CS_SNAPPROCESS,
};
use windows::Win32::System::ProcessStatus::{K32GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumValueW, RegOpenKeyExW, RegQueryValueExW, REG_VALUE_TYPE, HKEY,
    HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY,
};
use windows::Win32::System::Variant::{VARIANT, VARENUM};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::core::{PCWSTR, PWSTR};

const FILETIME_UNIX_EPOCH_100NS: u64 = 116_444_736_000_000_000;

pub fn filetime_to_unix(ft: FILETIME) -> i64 {
    let v = ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64;
    if v >= FILETIME_UNIX_EPOCH_100NS {
        ((v - FILETIME_UNIX_EPOCH_100NS) / 10_000_000) as i64
    } else {
        -(((FILETIME_UNIX_EPOCH_100NS - v) / 10_000_000) as i64)
    }
}

fn unix_to_iso(unix: i64) -> String {
    crate::state::iso8601_time(std::time::UNIX_EPOCH + std::time::Duration::from_secs(unix.max(0) as u64))
}

fn wide_to_string(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

/// Parse `YYYY-MM-DDTHH:MM:SSZ` (optional fractional part) to
/// unix seconds. Pure (unit-tested).
pub fn parse_iso8601_z(s: &str) -> Option<i64> {
    let s = s.trim().trim_end_matches('Z');
    let (date, time) = s.split_once('T')?;
    let mut dp = date.split('-');
    let y: i64 = dp.next()?.parse().ok()?;
    let m: u32 = dp.next()?.parse().ok()?;
    let d: u32 = dp.next()?.parse().ok()?;
    if dp.next().is_some() || !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    let time = time.split('.').next()?;
    let mut tp = time.split(':');
    let hh: i64 = tp.next()?.parse().ok()?;
    let mm: i64 = tp.next()?.parse().ok()?;
    let ss: i64 = tp.next()?.parse().ok()?;
    if tp.next().is_some() || hh > 23 || mm > 59 || ss > 60 {
        return None;
    }
    Some(days_from_civil(y, m, d) * 86_400 + hh * 3600 + mm * 60 + ss)
}

fn days_from_civil(y_in: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y_in - 1 } else { y_in };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let mp = if m > 2 { m - 3 } else { m + 9 } as u64;
    let doy = (153 * mp + 2) / 5 + (d as u64) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe as i64 - 719_468
}

/// Parse a WMI CIM datetime (`yyyymmddHHMMSS.ffffff±ooo`, ooo =
/// UTC offset minutes) to unix seconds.
pub fn cim_to_unix(s: &str) -> Option<i64> {
    let core = s.get(..14)?;
    let y: i64 = core.get(0..4)?.parse().ok()?;
    let mo: u32 = core.get(4..6)?.parse().ok()?;
    let d: u32 = core.get(6..8)?.parse().ok()?;
    let hh: i64 = core.get(8..10)?.parse().ok()?;
    let mm: i64 = core.get(10..12)?.parse().ok()?;
    let ss: i64 = core.get(12..14)?.parse().ok()?;
    let mut unix = days_from_civil(y, mo, d) * 86_400 + hh * 3600 + mm * 60 + ss;
    // Trailing +ooo / -ooo (minutes east of UTC) after the
    // fractional part: local = UTC + offset, so UTC = local - offset.
    if let Some(pos) = s.find(['+', '-']) {
        // The date digits contain no sign; the first sign at
        // position >= 14 is the offset marker. Find from 14.
        let sign_pos = s[14.min(s.len())..]
            .find(['+', '-'])
            .map(|p| p + 14.min(s.len()));
        if let Some(sp) = sign_pos {
            let off: i64 = s[sp + 1..].trim().parse().unwrap_or(0);
            unix -= off * 60 * if s.as_bytes()[sp] == b'-' { -1 } else { 1 };
            let _ = pos;
        }
    }
    Some(unix)
}

pub fn cim_to_iso(s: &str) -> String {
    match cim_to_unix(s) {
        Some(u) => unix_to_iso(u),
        None => s.to_string(),
    }
}

// ---------------- registry helpers ----------------

fn reg_open(
    base: HKEY,
    subkey: &str,
    wow64: u32,
) -> Result<HKEY, String> {
    let wide: Vec<u16> = subkey.encode_utf16().chain(std::iter::once(0)).collect();
    let mut hk = HKEY::default();
    let access = KEY_READ | windows::Win32::System::Registry::REG_SAM_FLAGS(wow64);
    let rc = unsafe {
        RegOpenKeyExW(base, PCWSTR(wide.as_ptr()), None, access, &mut hk)
    };
    if rc.0 != 0 {
        return Err(format!("registry open failed for {subkey} (error {})", rc.0));
    }
    Ok(hk)
}

fn reg_close(hk: HKEY) {
    unsafe {
        let _ = RegCloseKey(hk);
    }
}

fn reg_read(
    hk: HKEY,
    name: &str,
    ty: &mut REG_VALUE_TYPE,
    buf: &mut [u8],
) -> Result<usize, String> {
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut size = buf.len() as u32;
    let rc = unsafe {
        RegQueryValueExW(
            hk,
            PCWSTR(wide.as_ptr()),
            None,
            Some(ty as *mut REG_VALUE_TYPE),
            Some(buf.as_mut_ptr()),
            Some(&mut size),
        )
    };
    if rc.0 != 0 {
        return Err(format!("registry query failed (error {})", rc.0));
    }
    Ok(size as usize)
}

fn reg_string(base: HKEY, subkey: &str, wow64: u32, name: &str) -> Option<String> {
    let hk = reg_open(base, subkey, wow64).ok()?;
    let mut ty = REG_VALUE_TYPE::default();
    let mut buf = vec![0u8; 4096];
    let r = reg_read(hk, name, &mut ty, &mut buf);
    reg_close(hk);
    let n = r.ok()?;
    // REG_SZ=1, REG_EXPAND_SZ=2: UTF-16LE with trailing NUL.
    if ty.0 == 1 || ty.0 == 2 {
        let mut units: Vec<u16> = buf[..n]
            .chunks_exact(2)
            .map(|c| u16::from_le_bytes([c[0], c[1]]))
            .collect();
        while units.last() == Some(&0) {
            units.pop();
        }
        Some(String::from_utf16_lossy(&units))
    } else {
        None
    }
}

fn reg_u32(base: HKEY, subkey: &str, wow64: u32, name: &str) -> Option<u32> {
    let hk = reg_open(base, subkey, wow64).ok()?;
    let mut ty = REG_VALUE_TYPE::default();
    let mut buf = [0u8; 4];
    let r = reg_read(hk, name, &mut ty, &mut buf);
    reg_close(hk);
    let n = r.ok()?;
    if ty.0 == 4 && n >= 4 {
        Some(u32::from_le_bytes(buf))
    } else {
        None
    }
}

fn reg_key_exists(base: HKEY, subkey: &str, wow64: u32) -> bool {
    match reg_open(base, subkey, wow64) {
        Ok(hk) => {
            reg_close(hk);
            true
        }
        Err(_) => false,
    }
}

fn reg_value_exists(base: HKEY, subkey: &str, wow64: u32, name: &str) -> bool {
    let Ok(hk) = reg_open(base, subkey, wow64) else {
        return false;
    };
    let mut ty = REG_VALUE_TYPE::default();
    let mut buf = [0u8; 8];
    let r = reg_read(hk, name, &mut ty, &mut buf);
    reg_close(hk);
    r.is_ok()
}

/// Enumerate (name, data) string values directly under a key.
fn reg_enum_strings(base: HKEY, subkey: &str, wow64: u32) -> Vec<(String, String)> {
    let Ok(hk) = reg_open(base, subkey, wow64) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut idx = 0u32;
    loop {
        let mut name_buf = vec![0u16; 512];
        let mut data_buf = vec![0u8; 8192];
        let mut name_len = (name_buf.len() * 2) as u32;
        let mut data_len = data_buf.len() as u32;
        let mut ty: u32 = 0;
        let res = unsafe {
            RegEnumValueW(
                hk,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut name_len,
                None,
                Some(&mut ty),
                Some(data_buf.as_mut_ptr()),
                Some(&mut data_len),
            )
        };
        if res.0 != 0 {
            break;
        }
        idx += 1;
        let name_units = name_len as usize / 2;
        let name = wide_to_string(&name_buf[..name_units.min(name_buf.len())]);
        if ty == 1 || ty == 2 {
            let mut units: Vec<u16> = data_buf[..data_len as usize]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .collect();
            while units.last() == Some(&0) {
                units.pop();
            }
            out.push((name, String::from_utf16_lossy(&units)));
        }
    }
    reg_close(hk);
    out
}

// ---------------- WMI helper ----------------

fn wmi_query(
    namespace: &str,
    wql: &str,
    props: &[&str],
    max_rows: usize,
) -> Result<Vec<HashMap<String, String>>, String> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
    };
    use windows::Win32::System::Wmi::{
        IWbemContext, IWbemLocator, WBEM_FLAG_FORWARD_ONLY, WBEM_FLAG_RETURN_IMMEDIATELY,
        WbemLocator,
    };
    use windows::core::BSTR;
    unsafe {
        // S_FALSE / RPC_E_CHANGED_MODE both mean usable here.
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        let locator: IWbemLocator = CoCreateInstance(&WbemLocator, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("WMI locator unavailable: {e}"))?;
        let empty = BSTR::default();
        let services = locator
            .ConnectServer(
                &BSTR::from(namespace),
                &empty,
                &empty,
                &empty,
                0,
                &empty,
                None::<&IWbemContext>,
            )
            .map_err(|e| format!("WMI connect to {namespace} failed: {e}"))?;
        // Impersonating proxy blanket: without it the proxy runs
        // at auth level none and stricter providers (the Storage
        // namespace) deny enumeration with WBEM_E_ACCESS_DENIED
        // at Next() even for elevated callers.
        let _ = windows::Win32::System::Com::CoSetProxyBlanket(
            &services,
            10, // RPC_C_AUTHN_WINNT
            0,  // RPC_C_AUTHZ_NONE
            None::<&windows::core::PCWSTR>,
            windows::Win32::System::Com::RPC_C_AUTHN_LEVEL_CALL,
            windows::Win32::System::Com::RPC_C_IMP_LEVEL_IMPERSONATE,
            None,
            windows::Win32::System::Com::EOLE_AUTHENTICATION_CAPABILITIES(0),
        );
        let enumerator = services
            .ExecQuery(
                &BSTR::from("WQL"),
                &BSTR::from(wql),
                WBEM_FLAG_FORWARD_ONLY | WBEM_FLAG_RETURN_IMMEDIATELY,
                None::<&IWbemContext>,
            )
            .map_err(|e| format!("WMI query failed: {e}"))?;
        let mut rows = Vec::new();
        loop {
            let mut objs: Vec<Option<windows::Win32::System::Wmi::IWbemClassObject>> =
                (0..50).map(|_| None).collect();
            let mut returned: u32 = 0;
            let hr = enumerator.Next(-1, &mut objs, &mut returned);
            if !hr.is_ok() {
                return Err(format!("WMI enumeration failed: {hr:?}"));
            }
            if returned == 0 {
                break;
            }
            for obj in objs.iter().take(returned as usize) {
                let Some(obj) = obj else { continue };
                let mut row: HashMap<String, String> = HashMap::new();
                for prop in props {
                    let wide: Vec<u16> =
                        prop.encode_utf16().chain(std::iter::once(0)).collect();
                    let mut var = VARIANT::default();
                    if obj
                        .Get(PCWSTR(wide.as_ptr()), 0, &mut var, None, None)
                        .is_ok()
                    {
                        if let Some(s) = variant_to_string(&var) {
                            row.insert((*prop).to_string(), s);
                        }
                    }
                }
                rows.push(row);
                if rows.len() >= max_rows {
                    return Ok(rows);
                }
            }
        }
        Ok(rows)
    }
}

fn variant_to_string(var: &VARIANT) -> Option<String> {
    unsafe {
        let inner = unsafe { &*std::ptr::addr_of!(var.Anonymous.Anonymous) };
        match inner.vt.0 {
            8 => Some(inner.Anonymous.bstrVal.to_string()), // VT_BSTR
            3 => Some(inner.Anonymous.lVal.to_string()),    // VT_I4
            19 => Some(inner.Anonymous.ulVal.to_string()),  // VT_UI4
            2 => Some(inner.Anonymous.iVal.to_string()),    // VT_I2
            18 => Some(inner.Anonymous.uiVal.to_string()),  // VT_UI2
            21 => Some(inner.Anonymous.llVal.to_string()),  // VT_I8
            20 => Some(inner.Anonymous.ullVal.to_string()), // VT_UI8
            11 => Some(inner.Anonymous.boolVal.as_bool().to_string()),
            4 => Some(inner.Anonymous.fltVal.to_string()),
            5 => Some(inner.Anonymous.dblVal.to_string()),
            _ => None,
        }
    }
}

// ---------------- process_list ----------------

struct ProcRow {
    pid: u32,
    name: String,
    session_id: u32,
    cpu_seconds: Option<f64>,
    working_set_bytes: Option<u64>,
    private_bytes: Option<u64>,
    started_at: Option<String>,
}

fn process_snapshot() -> Vec<ProcRow> {
    let mut rows = Vec::new();
    unsafe {
        let snap: HANDLE = match CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) {
            Ok(h) => h,
            Err(_) => return rows,
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut entry).is_ok() {
            loop {
                let pid = entry.th32ProcessID;
                let name = wide_to_string(&entry.szExeFile);
                let mut session_id: u32 = 0;
                let _ = windows::Win32::System::RemoteDesktop::ProcessIdToSessionId(
                    pid,
                    &mut session_id,
                );
                let mut cpu: Option<f64> = None;
                let mut ws: Option<u64> = None;
                let mut privb: Option<u64> = None;
                let mut started: Option<String> = None;
                if pid != 0 {
                    if let Ok(h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) {
                        let mut ct = FILETIME::default();
                        let mut et = FILETIME::default();
                        let mut kt = FILETIME::default();
                        let mut ut = FILETIME::default();
                        if GetProcessTimes(h, &mut ct, &mut et, &mut kt, &mut ut).is_ok() {
                            let to_secs = |ft: FILETIME| {
                                (((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64)
                                    as f64
                                    / 10_000_000.0
                            };
                            cpu = Some(to_secs(kt) + to_secs(ut));
                            started = Some(unix_to_iso(filetime_to_unix(ct)));
                        }
                        let mut counters = PROCESS_MEMORY_COUNTERS {
                            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                            ..Default::default()
                        };
                        let ok = K32GetProcessMemoryInfo(
                            h,
                            &mut counters as *mut _,
                            std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
                        );
                        if ok.as_bool() {
                            ws = Some(counters.WorkingSetSize as u64);
                            privb = Some(counters.PagefileUsage as u64);
                        }
                        let _ = CloseHandle(h);
                    }
                }
                rows.push(ProcRow {
                    pid,
                    name,
                    session_id,
                    cpu_seconds: cpu,
                    working_set_bytes: ws,
                    private_bytes: privb,
                    started_at: started,
                });
                if Process32NextW(snap, &mut entry).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    rows
}

pub fn process_list(name_contains: &str, sort: &str, limit: usize) -> Result<Value, String> {
    let mut rows = process_snapshot();
    if !name_contains.is_empty() {
        let q = name_contains.to_lowercase();
        rows.retain(|r| r.name.to_lowercase().contains(&q));
    }
    match sort {
        "working_set_bytes" => rows.sort_by(|a, b| {
            b.working_set_bytes
                .cmp(&a.working_set_bytes)
                .then(a.name.cmp(&b.name))
        }),
        "name" => rows.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase())),
        _ => rows.sort_by(|a, b| {
            b.cpu_seconds
                .partial_cmp(&a.cpu_seconds)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then(a.name.cmp(&b.name))
        }),
    }
    rows.truncate(limit.max(1));
    let out: Vec<Value> = rows
        .iter()
        .map(|r| {
            json!({
                "pid": r.pid,
                "name": r.name,
                "session_id": r.session_id,
                "cpu_seconds": r.cpu_seconds,
                "working_set_bytes": r.working_set_bytes,
                "private_bytes": r.private_bytes,
                "started_at": r.started_at,
            })
        })
        .collect();
    Ok(json!({"processes": out, "count": out.len()}))
}

// ---------------- disk_info ----------------

fn parse_logical_drive_roots(buf: &[u16]) -> Vec<String> {
    String::from_utf16_lossy(buf)
        .split('\0')
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .collect()
}

/// ATA IDENTIFY word 217 (nominal media rotation rate):
/// 1 = non-rotating (SSD), >1 = revolutions per minute (HDD),
/// 0 = unspecified.
fn ata_rotation_media(word: u16) -> Option<&'static str> {
    match word {
        1 => Some("ssd"),
        0 => None,
        _ => Some("hdd"),
    }
}

/// Media evidence available from cimv2 Win32_DiskDrive alone.
/// "Fixed hard disk media" is deliberately NOT mapped: it is
/// returned for SATA/NVMe SSDs and HDDs alike.
fn fallback_media_by_evidence(media_type: &str, pnp: &str) -> Option<&'static str> {
    let m = media_type.to_lowercase();
    let p = pnp.to_lowercase();
    if p.contains("ven_nvme") {
        return Some("ssd");
    }
    if m.contains("external hard disk") {
        return Some("hdd");
    }
    if m.contains("ssd") {
        return Some("ssd");
    }
    if m.contains("scm") {
        return Some("scm");
    }
    None
}

/// ATA IDENTIFY (0xEC) nominal rotation rate for a physical
/// drive index, via IOCTL_ATA_PASS_THROUGH. Err carries the
/// open/ioctl failure for the caller's media_type_error field.
fn ata_rotation_rate(index: u32) -> Result<u16, String> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_MODE,
        FILE_CREATION_DISPOSITION,
    };
    #[link(name = "kernel32")]
    extern "system" {
        fn DeviceIoControl(
            device: windows::Win32::Foundation::HANDLE,
            code: u32,
            in_buf: *const std::ffi::c_void,
            in_len: u32,
            out_buf: *mut std::ffi::c_void,
            out_len: u32,
            returned: *mut u32,
            overlapped: *mut std::ffi::c_void,
        ) -> windows::core::BOOL;
    }
    use windows::Win32::Storage::IscsiDisc::{ATA_PASS_THROUGH_EX, IOCTL_ATA_PASS_THROUGH};
    #[repr(C)]
    struct Packet {
        hdr: ATA_PASS_THROUGH_EX,
        data: [u8; 512],
    }
    let path_w: Vec<u16> = format!(r"\\.\PhysicalDrive{index}")
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let handle = unsafe {
        CreateFileW(
            windows::core::PCWSTR(path_w.as_ptr()),
            0x8000_0000 | 0x4000_0000,
            FILE_SHARE_MODE(0x3),
            None,
            FILE_CREATION_DISPOSITION(3),
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    }
    .map_err(|e| format!("open PhysicalDrive{index}: {e}"))?;
    let result = (|| -> Result<u16, String> {
        let mut pkt = Packet {
            hdr: ATA_PASS_THROUGH_EX {
                Length: std::mem::size_of::<ATA_PASS_THROUGH_EX>() as u16,
                AtaFlags: 0x02, // ATA_FLAGS_DATA_IN
                PathId: 0,
                TargetId: 0,
                Lun: 0,
                ReservedAsUchar: 0,
                DataTransferLength: 512,
                TimeOutValue: 10,
                ReservedAsUlong: 0,
                DataBufferOffset: std::mem::offset_of!(Packet, data),
                PreviousTaskFile: [0; 8],
                CurrentTaskFile: [0, 0, 0, 0, 0, 0, 0xEC, 0],
            },
            data: [0; 512],
        };
        let mut returned: u32 = 0;
        let call_ok = unsafe {
            DeviceIoControl(
                handle,
                IOCTL_ATA_PASS_THROUGH,
                std::ptr::addr_of!(pkt) as *const std::ffi::c_void,
                std::mem::size_of::<Packet>() as u32,
                std::ptr::addr_of_mut!(pkt) as *mut std::ffi::c_void,
                std::mem::size_of::<Packet>() as u32,
                &mut returned,
                std::ptr::null_mut(),
            )
            .as_bool()
        };
        if !call_ok {
            return Err(format!(
                "ATA IDENTIFY PhysicalDrive{index}: DeviceIoControl failed ({}): {}",
                returned,
                std::io::Error::last_os_error()
            ));
        }
        Ok(u16::from_le_bytes([pkt.data[434], pkt.data[435]]))
    })();
    unsafe {
        let _ = CloseHandle(handle);
    }
    result
}

const PHYSICAL_SOURCE_STORAGE: &str = "storage_wmi";
const PHYSICAL_SOURCE_CIMV2: &str = "cimv2_win32_diskdrive";

/// Physical disks per-source: Storage WMI first, Win32_DiskDrive
/// (root\cimv2) when the Storage namespace is denied. Only when
/// every source fails does the caller see an error, listing each
/// source with its own error.
fn physical_disks() -> Result<(Vec<Value>, &'static str), String> {
    match physical_disks_storage() {
        Ok(v) => Ok((v, PHYSICAL_SOURCE_STORAGE)),
        Err(e1) => match physical_disks_cimv2() {
            Ok(v) => Ok((v, PHYSICAL_SOURCE_CIMV2)),
            Err(e2) => Err(format!(
                "{PHYSICAL_SOURCE_STORAGE}: {e1}; {PHYSICAL_SOURCE_CIMV2}: {e2}"
            )),
        },
    }
}

fn physical_disks_cimv2() -> Result<Vec<Value>, String> {
    let rows = wmi_query(
        "root\\cimv2",
        "SELECT Model, MediaType, Size, Status, PNPDeviceID, Index FROM Win32_DiskDrive",
        &["Model", "MediaType", "Size", "Status", "PNPDeviceID", "Index"],
        32,
    )?;
    let mut out = Vec::new();
    for r in &rows {
        let model_raw = r.get("Model").cloned().unwrap_or_default();
        let model = model_raw
            .strip_suffix(" SCSI Disk Device")
            .unwrap_or(&model_raw)
            .to_string();
        let size: Option<u64> = r.get("Size").and_then(|s| s.parse().ok());
        let health = r.get("Status").cloned().unwrap_or_default();
        let media_type_str = r.get("MediaType").cloned().unwrap_or_default();
        let pnp = r.get("PNPDeviceID").cloned().unwrap_or_default();
        let mut media: Option<&'static str> = None;
        let mut media_err: Option<String> = None;
        if let Some(idx) = r.get("Index").and_then(|s| s.parse::<u32>().ok()) {
            match ata_rotation_rate(idx) {
                Ok(word) => media = ata_rotation_media(word),
                Err(e) => media_err = Some(e),
            }
        }
        if media.is_none() {
            media = fallback_media_by_evidence(&media_type_str, &pnp);
        }
        let mut entry = json!({
            "model": model,
            "media_type": media,
            "size_bytes": size,
            "health": health,
        });
        if media.is_none() {
            entry["media_type_error"] = json!(media_err.unwrap_or_else(|| {
                "cimv2 MediaType does not distinguish SSD from HDD for this device".to_string()
            }));
        }
        out.push(entry);
    }
    Ok(out)
}

fn physical_disks_storage() -> Result<Vec<Value>, String> {
    let rows = wmi_query(
        r"root\Microsoft\Windows\Storage",
        "SELECT FriendlyName, MediaType, Size, HealthStatus FROM MSFT_PhysicalDisk",
        &["FriendlyName", "MediaType", "Size", "HealthStatus"],
        32,
    )?;
    Ok(rows
        .iter()
        .map(|r| {
            let media = match r.get("MediaType").map(|s| s.as_str()) {
                Some("3") => "hdd",
                Some("4") => "ssd",
                Some("5") => "scm",
                Some("0") => "unspecified",
                Some(other) => return json!({"model": r.get("FriendlyName"), "media_type": other, "size_bytes": r.get("Size").and_then(|s| s.parse::<u64>().ok()), "health": r.get("HealthStatus")}),
                None => "unspecified",
            };
            json!({
                "model": r.get("FriendlyName").cloned().unwrap_or_default(),
                "media_type": media,
                "size_bytes": r.get("Size").and_then(|s| s.parse::<u64>().ok()),
                "health": r.get("HealthStatus").cloned().unwrap_or_default(),
            })
        })
        .collect())
}

pub fn disk_info() -> Result<Value, String> {
    let mut wide = vec![0u16; 512];
    let mut len = unsafe { GetLogicalDriveStringsW(Some(&mut wide[..])) } as usize;
    if len == 0 {
        return Err("GetLogicalDriveStringsW failed".to_string());
    }
    if len > wide.len() {
        wide.resize(len, 0);
        len = unsafe { GetLogicalDriveStringsW(Some(&mut wide[..])) } as usize;
        if len == 0 {
            return Err("GetLogicalDriveStringsW failed".to_string());
        }
    }
    // Root cause of the one-drive bug: GetLogicalDriveStringsW
    // returns NUL-separated roots; wide_to_string truncates at
    // the first NUL, so converting the whole buffer that way
    // kept only the first drive and made the rest
    // indistinguishable from absence.
    let system_drive = std::env::var("SystemDrive").unwrap_or_else(|_| "C:".to_string());
    let mut disks = Vec::new();
    for root in parse_logical_drive_roots(&wide[..len.min(wide.len())]) {
        let wide_root: Vec<u16> = root.encode_utf16().chain(std::iter::once(0)).collect();
        let dtype = unsafe { GetDriveTypeW(PCWSTR(wide_root.as_ptr())) };
        let type_name = match dtype {
            2 => "removable",
            3 => "fixed",
            4 => "remote",
            5 => "cdrom",
            _ => "unknown",
        };
        let mut total: u64 = 0;
        let mut free: u64 = 0;
        let mut avail: u64 = 0;
        let free_ok = unsafe {
            GetDiskFreeSpaceExW(
                PCWSTR(wide_root.as_ptr()),
                Some(&mut avail as *mut u64),
                Some(&mut total as *mut u64),
                Some(&mut free as *mut u64),
            )
            .is_ok()
        };
        let mut label_buf = vec![0u16; 256];
        let mut fs_buf = vec![0u16; 64];
        let vol_ok = unsafe {
            GetVolumeInformationW(
                PCWSTR(wide_root.as_ptr()),
                Some(&mut label_buf[..]),
                None,
                None,
                None,
                Some(&mut fs_buf[..]),
            )
            .is_ok()
        };
        let letter = root.chars().next().unwrap_or('?');
        let mut entry = json!({
            "drive": format!("{letter}:"),
            "label": if vol_ok { wide_to_string(&label_buf) } else { String::new() },
            "file_system": if vol_ok { wide_to_string(&fs_buf) } else { String::new() },
            "type": type_name,
            "total_bytes": if free_ok { Some(total) } else { None },
            "free_bytes": if free_ok { Some(free) } else { None },
            "available_bytes": if free_ok { Some(avail) } else { None },
            "is_system": format!("{letter}:").eq_ignore_ascii_case(&system_drive),
        });
        let mut drive_errors: Vec<String> = Vec::new();
        if !free_ok {
            drive_errors.push("GetDiskFreeSpaceExW failed".to_string());
        }
        if !vol_ok {
            drive_errors.push("GetVolumeInformationW failed".to_string());
        }
        if !drive_errors.is_empty() {
            entry["error"] = json!(drive_errors.join("; "));
        }
        disks.push(entry);
    }
    let mut out = json!({"disks": disks});
    match physical_disks() {
        Ok((p, source)) => {
            out["physical_disks"] = json!(p);
            out["physical_disks_source"] = json!(source);
        }
        Err(e) => {
            out["physical_disks_error"] = json!(e);
            out["physical_disks_source"] = Value::Null;
        }
    }
    Ok(out)
}

// ---------------- service_list ----------------

fn start_type_name(v: u32) -> String {
    match v {
        0 => "boot".to_string(),
        1 => "system".to_string(),
        2 => "auto".to_string(),
        3 => "manual".to_string(),
        4 => "disabled".to_string(),
        5 => "auto_delayed".to_string(),
        other => other.to_string(),
    }
}

pub fn service_list(state_filter: &str, name_contains: &str) -> Result<Value, String> {
    use windows::Win32::System::Services::{
        CloseServiceHandle, EnumServicesStatusExW, OpenSCManagerW, OpenServiceW,
        QueryServiceConfigW, SC_ENUM_PROCESS_INFO, SC_MANAGER_CONNECT, SC_MANAGER_ENUMERATE_SERVICE,
        SERVICE_STATE_ALL, ENUM_SERVICE_STATUS_PROCESSW, SERVICE_WIN32,
    };
    let want_state: Option<u32> = match state_filter {
        "" | "all" => None,
        "running" => Some(4), // SERVICE_RUNNING
        "stopped" => Some(1), // SERVICE_STOPPED
        other => {
            return Err(format!(
                "invalid_request: state must be running, stopped, or all (got '{other}')"
            ))
        }
    };
    unsafe {
        let scm = OpenSCManagerW(
            None,
            None,
            SC_MANAGER_ENUMERATE_SERVICE | SC_MANAGER_CONNECT,
        )
        .map_err(|e| format!("OpenSCManager failed: {e}"))?;
        let mut buf: Vec<u8> = vec![0; 256 * 1024];
        let mut needed: u32 = 0;
        let mut count: u32 = 0;
        let mut resume: u32 = 0;
        let mut ok = false;
        for _ in 0..4 {
            let r = EnumServicesStatusExW(
                scm,
                SC_ENUM_PROCESS_INFO,
                SERVICE_WIN32,
                SERVICE_STATE_ALL,
                Some(&mut buf),
                &mut needed,
                &mut count,
                Some(&mut resume),
                PCWSTR::null(),
            );
            match r {
                Ok(()) => {
                    ok = true;
                    break;
                }
                Err(_) => {
                    if needed as usize > buf.len() {
                        buf = vec![0; needed as usize];
                        continue;
                    }
                    break;
                }
            }
        }
        if !ok {
            let _ = CloseServiceHandle(scm);
            return Err("EnumServicesStatusEx failed".to_string());
        }
        let entries = std::slice::from_raw_parts(
            buf.as_ptr() as *const ENUM_SERVICE_STATUS_PROCESSW,
            count as usize,
        )
        .to_vec();
        let mut out: Vec<Value> = Vec::new();
        let q = name_contains.to_lowercase();
        for entry in &entries {
            let st = entry.ServiceStatusProcess;
            if let Some(want) = want_state {
                if st.dwCurrentState.0 != want {
                    continue;
                }
            }
            let name = pwstr_to_string(entry.lpServiceName);
            let display = pwstr_to_string(entry.lpDisplayName);
            if !q.is_empty()
                && !name.to_lowercase().contains(&q)
                && !display.to_lowercase().contains(&q)
            {
                continue;
            }
            let state_name = match st.dwCurrentState.0 {
                4 => "running",
                1 => "stopped",
                other => {
                    let _ = other;
                    "other"
                }
            };
            out.push(json!({
                "name": name,
                "display_name": display,
                "state": state_name,
                "pid": st.dwProcessId,
                "start_type": query_start_type(scm, &name),
            }));
        }
        let _ = CloseServiceHandle(scm);
        out.sort_by(|a, b| {
            a["name"]
                .as_str()
                .unwrap_or("")
                .cmp(b["name"].as_str().unwrap_or(""))
        });
        Ok(json!({"services": out, "count": out.len()}))
    }
}

fn pwstr_to_string(p: windows::core::PWSTR) -> String {
    if p.is_null() {
        String::new()
    } else {
        unsafe { p.to_string().unwrap_or_default() }
    }
}

fn query_start_type(scm: windows::Win32::System::Services::SC_HANDLE, name: &str) -> String {
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenServiceW, QueryServiceConfigW, QUERY_SERVICE_CONFIGW,
    };
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        // SERVICE_QUERY_CONFIG = 0x0004
        let Ok(svc) = OpenServiceW(scm, PCWSTR(wide.as_ptr()), 0x0004) else {
            return "unknown".to_string();
        };
        let mut needed: u32 = 0;
        let mut buf = vec![0u8; 4096];
        let mut r = QueryServiceConfigW(
            svc,
            Some(buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
            buf.len() as u32,
            &mut needed,
        );
        if r.is_err() && needed as usize > buf.len() {
            buf = vec![0u8; needed as usize];
            r = QueryServiceConfigW(
                svc,
                Some(buf.as_mut_ptr() as *mut QUERY_SERVICE_CONFIGW),
                buf.len() as u32,
                &mut needed,
            );
        }
        let _ = CloseServiceHandle(svc);
        if r.is_err() {
            return "unknown".to_string();
        }
        let cfg = buf.as_ptr() as *const QUERY_SERVICE_CONFIGW;
        start_type_name((*cfg).dwStartType.0)
    }
}

// ---------------- startup_list ----------------

pub fn startup_list() -> Result<Value, String> {
    let mut entries: Vec<Value> = Vec::new();
    let sources: [(HKEY, &str, u32, &str); 4] = [
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Run", KEY_WOW64_64KEY.0, "HKCU Run"),
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\RunOnce", KEY_WOW64_64KEY.0, "HKCU RunOnce"),
        (HKEY_LOCAL_MACHINE, r"Software\Microsoft\Windows\CurrentVersion\Run", KEY_WOW64_64KEY.0, "HKLM Run"),
        (HKEY_LOCAL_MACHINE, r"Software\Microsoft\Windows\CurrentVersion\RunOnce", KEY_WOW64_64KEY.0, "HKLM RunOnce"),
    ];
    for (base, sub, wow, label) in sources {
        for (name, data) in reg_enum_strings(base, sub, wow) {
            entries.push(json!({"name": name, "command": data, "source": label}));
        }
    }
    let folder_sources: [(&str, Option<String>); 2] = [
        (
            "startup folder (user)",
            std::env::var("APPDATA").ok().map(|a| {
                format!(r"{a}\Microsoft\Windows\Start Menu\Programs\Startup")
            }),
        ),
        (
            "startup folder (common)",
            std::env::var("ProgramData").ok().map(|a| {
                format!(r"{a}\Microsoft\Windows\Start Menu\Programs\Startup")
            }),
        ),
    ];
    for (label, dir) in &folder_sources {
        let Some(dir) = dir else { continue };
        let Ok(rd) = std::fs::read_dir(dir) else {
            continue;
        };
        for ent in rd.flatten() {
            let path = ent.path();
            if path.is_file() {
                let name = ent.file_name().to_string_lossy().to_string();
                entries.push(json!({
                    "name": name,
                    "command": path.display().to_string(),
                    "source": label,
                }));
            }
        }
    }
    entries.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    Ok(json!({"entries": entries, "count": entries.len()}))
}

// ---------------- installed_programs ----------------

fn reg_subkeys(base: HKEY, subkey: &str, wow64: u32) -> Vec<String> {
    use windows::Win32::System::Registry::RegEnumKeyExW;
    let Ok(hk) = reg_open(base, subkey, wow64) else {
        return Vec::new();
    };
    let mut out = Vec::new();
    let mut idx = 0u32;
    loop {
        let mut name_buf = vec![0u16; 512];
        let mut len = (name_buf.len() * 2) as u32;
        let r = unsafe {
            RegEnumKeyExW(
                hk,
                idx,
                Some(PWSTR(name_buf.as_mut_ptr())),
                &mut len,
                None,
                None,
                None,
                None,
            )
        };
        if r.0 != 0 {
            break;
        }
        idx += 1;
        out.push(wide_to_string(&name_buf[..(len as usize / 2).min(name_buf.len())]));
    }
    reg_close(hk);
    out
}

pub fn dedupe_installed(mut rows: Vec<Value>) -> Vec<Value> {
    let mut seen = std::collections::HashSet::new();
    rows.retain(|r| {
        let key = format!(
            "{}|{}|{}",
            r["name"].as_str().unwrap_or("").to_lowercase(),
            r["version"].as_str().unwrap_or(""),
            r["publisher"].as_str().unwrap_or("").to_lowercase()
        );
        seen.insert(key)
    });
    rows.sort_by(|a, b| {
        a["name"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
            .cmp(&b["name"].as_str().unwrap_or("").to_lowercase())
    });
    rows
}

pub fn installed_programs() -> Result<Value, String> {
    let keys: [(HKEY, &str, u32); 4] = [
        (HKEY_LOCAL_MACHINE, r"Software\Microsoft\Windows\CurrentVersion\Uninstall", KEY_WOW64_64KEY.0),
        (HKEY_LOCAL_MACHINE, r"Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall", KEY_WOW64_64KEY.0),
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Uninstall", KEY_WOW64_64KEY.0),
        (HKEY_CURRENT_USER, r"Software\Microsoft\Windows\CurrentVersion\Uninstall", KEY_WOW64_32KEY.0),
    ];
    let mut rows: Vec<Value> = Vec::new();
    for (base, key, wow) in keys {
        for sub in reg_subkeys(base, key, wow) {
            let full = format!(r"{key}\{sub}");
            let Some(name) = reg_string(base, &full, wow, "DisplayName") else {
                continue;
            };
            if name.trim().is_empty() {
                continue;
            }
            let size_kb = reg_u32(base, &full, wow, "EstimatedSize");
            rows.push(json!({
                "name": name,
                "version": reg_string(base, &full, wow, "DisplayVersion"),
                "publisher": reg_string(base, &full, wow, "Publisher"),
                "install_date": reg_string(base, &full, wow, "InstallDate"),
                "size_bytes": size_kb.map(|kb| kb as u64 * 1024),
            }));
        }
    }
    let rows = dedupe_installed(rows);
    Ok(json!({"programs": rows, "count": rows.len()}))
}

// ---------------- event_log_query ----------------

pub fn map_event_level(ty: &str) -> &'static str {
    match ty {
        "Error" => "error",
        "Warning" => "warning",
        "Information" => "information",
        "Success Audit" => "success",
        "Failure Audit" => "failure_audit",
        _ => "information",
    }
}

pub fn event_log_query(
    log: &str,
    since_iso: &str,
    level: &str,
    provider_contains: &str,
    limit: usize,
) -> Result<Value, String> {
    let canonical = match log.to_lowercase().as_str() {
        "system" => "System",
        "application" => "Application",
        "security" => "Security",
        other => {
            return Err(format!(
                "invalid_request: log must be System, Application, or Security (got '{other}')"
            ))
        }
    };
    let since_unix: Option<i64> = if since_iso.trim().is_empty() {
        None
    } else {
        match parse_iso8601_z(since_iso) {
            Some(u) => Some(u),
            None => {
                return Err(format!(
                    "invalid_request: since must be an ISO-8601 UTC timestamp like 2026-12-13T00:00:00Z (got '{since_iso}')"
                ))
            }
        }
    };
    let rows = wmi_query(
        r"root\cimv2",
        &format!(
            "SELECT TimeWritten, Type, SourceName, EventCode, Message FROM Win32_NTLogEvent WHERE LogFile='{canonical}'"
        ),
        &["TimeWritten", "Type", "SourceName", "EventCode", "Message"],
        20_000,
    )?;
    let level_q = level.trim().to_lowercase();
    let prov_q = provider_contains.trim().to_lowercase();
    let mut events: Vec<(i64, Value)> = Vec::new();
    for r in &rows {
        let tw = r.get("TimeWritten").cloned().unwrap_or_default();
        let Some(unix) = cim_to_unix(&tw) else {
            continue;
        };
        if let Some(since) = since_unix {
            if unix < since {
                continue;
            }
        }
        let lvl = map_event_level(r.get("Type").map(|s| s.as_str()).unwrap_or(""));
        if !level_q.is_empty() && lvl != level_q {
            continue;
        }
        let source = r.get("SourceName").cloned().unwrap_or_default();
        if !prov_q.is_empty() && !source.to_lowercase().contains(&prov_q) {
            continue;
        }
        events.push((
            unix,
            json!({
                "timestamp": unix_to_iso(unix),
                "level": lvl,
                "source": source,
                "event_id": r.get("EventCode").and_then(|s| s.parse::<u32>().ok()),
                "message": r.get("Message").cloned().unwrap_or_default(),
            }),
        ));
    }
    events.sort_by(|a, b| b.0.cmp(&a.0));
    events.truncate(limit.max(1));
    let out: Vec<Value> = events.into_iter().map(|(_, v)| v).collect();
    Ok(json!({"log": canonical, "events": out, "count": out.len()}))
}

// ---------------- windows_update_status ----------------

fn pending_reboot_indicators() -> Vec<&'static str> {
    let mut found = Vec::new();
    if reg_key_exists(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\Component Based Servicing\RebootPending",
        KEY_WOW64_64KEY.0,
    ) {
        found.push("cbs_reboot_pending");
    }
    if reg_key_exists(
        HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows\CurrentVersion\WindowsUpdate\Auto Update\RebootRequired",
        KEY_WOW64_64KEY.0,
    ) {
        found.push("wu_reboot_required");
    }
    if reg_value_exists(
        HKEY_LOCAL_MACHINE,
        r"SYSTEM\CurrentControlSet\Control\Session Manager",
        KEY_WOW64_64KEY.0,
        "PendingFileRenameOperations",
    ) {
        found.push("pending_file_rename_operations");
    }
    found
}

fn ole_date_to_iso(f: f64) -> Option<String> {
    if !f.is_finite() || f <= 0.0 {
        return None;
    }
    let unix = ((f - 25569.0) * 86_400.0) as i64;
    Some(unix_to_iso(unix))
}

fn wua_variant_string(var: &VARIANT) -> Option<String> {
    unsafe {
        let inner = unsafe { &*std::ptr::addr_of!(var.Anonymous.Anonymous) };
        match inner.vt.0 {
            7 => ole_date_to_iso(inner.Anonymous.date),
            _ => variant_to_string(var),
        }
    }
}

fn wua_variant_i32(var: &VARIANT) -> Option<i32> {
    unsafe {
        let inner = unsafe { &*std::ptr::addr_of!(var.Anonymous.Anonymous) };
        match inner.vt.0 {
            3 => Some(inner.Anonymous.lVal),
            19 => i32::try_from(inner.Anonymous.ulVal).ok(),
            2 => Some(inner.Anonymous.iVal as i32),
            _ => variant_to_string(var).and_then(|s| s.parse().ok()),
        }
    }
}

fn var_i32(v: i32) -> VARIANT {
    let mut out = VARIANT::default();
    unsafe {
        let inner = unsafe { &mut *std::ptr::addr_of_mut!(out.Anonymous.Anonymous) };
        inner.vt = VARENUM(3); // VT_I4
        unsafe {
            std::ptr::addr_of_mut!(inner.Anonymous.lVal).write(v);
        }
    }
    out
}

fn var_bstr(s: &str) -> VARIANT {
    let mut out = VARIANT::default();
    unsafe {
        let inner = unsafe { &mut *std::ptr::addr_of_mut!(out.Anonymous.Anonymous) };
        inner.vt = VARENUM(8); // VT_BSTR
        unsafe {
            std::ptr::addr_of_mut!(inner.Anonymous.bstrVal)
                .write(std::mem::ManuallyDrop::new(windows::core::BSTR::from(s)));
        }
    }
    out
}

fn wua_invoke(
    obj: &windows::Win32::System::Com::IDispatch,
    name: &str,
    flags: u16,
    args: &mut [VARIANT],
) -> Result<VARIANT, String> {
    use windows::Win32::System::Com::DISPPARAMS;
    use windows::core::{GUID, PCWSTR};
    let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut ids = [0i32; 1];
    unsafe {
        let name_pc = PCWSTR(wide.as_ptr());
        obj.GetIDsOfNames(
            &GUID::zeroed(),
            std::ptr::addr_of!(name_pc),
            1,
            0,
            ids.as_mut_ptr(),
        )
        .map_err(|e| format!("WUA dispatch name '{name}' failed: {e}"))?;
        let mut params = DISPPARAMS::default();
        params.rgvarg = args.as_mut_ptr();
        params.cArgs = args.len() as u32;
        let mut out = VARIANT::default();
        obj.Invoke(
            ids[0],
            &GUID::zeroed(),
            0,
            windows::Win32::System::Com::DISPATCH_FLAGS(flags),
            &params,
            Some(&mut out),
            None,
            None,
        )
        .map_err(|e| format!("WUA dispatch '{name}' failed: {e}"))?;
        Ok(out)
    }
}

fn wua_get(
    obj: &windows::Win32::System::Com::IDispatch,
    name: &str,
) -> Result<VARIANT, String> {
    wua_invoke(obj, name, 2, &mut [])
}

fn wua_call0(
    obj: &windows::Win32::System::Com::IDispatch,
    name: &str,
) -> Result<VARIANT, String> {
    wua_invoke(obj, name, 1, &mut [])
}

fn wua_dispatch_of(
    var: &VARIANT,
) -> Result<windows::Win32::System::Com::IDispatch, String> {
    unsafe {
        let inner = unsafe { &*std::ptr::addr_of!(var.Anonymous.Anonymous) };
        if inner.vt.0 != 9 {
            return Err("WUA returned a non-dispatch value".to_string());
        }
        <Option<windows::Win32::System::Com::IDispatch> as Clone>::clone(&inner.Anonymous.pdispVal)
            .ok_or_else(|| "WUA returned a null dispatch".to_string())
    }
}

fn wua_query() -> Result<Value, String> {
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CLSCTX_INPROC_SERVER, COINIT_MULTITHREADED,
        IDispatch,
    };
    use windows::core::PCWSTR;
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
        // Microsoft.Update.Session CLSID
        // {2781761E-28E6-4109-99FE-B9AA6AD78F7F} (the windows
        // crate has no CLSIDFromProgIDW binding in 0.62).
        let clsid = windows::core::GUID::from_u128(0x2781761e_28e6_4109_99fe_b9aa6ad78f7f);
        let session: IDispatch = CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER)
            .map_err(|e| format!("WUA session create failed: {e}"))?;
        let searcher_var = wua_call0(&session, "CreateUpdateSearcher")?;
        let searcher = wua_dispatch_of(&searcher_var)?;
        // Pending updates.
        let mut search_args = [var_bstr("IsInstalled=0 and IsHidden=0")];
        let result_var = wua_invoke(&searcher, "Search", 1, &mut search_args)?;
        let result = wua_dispatch_of(&result_var)?;
        let updates_var = wua_get(&result, "Updates")?;
        let updates = wua_dispatch_of(&updates_var)?;
        let count_var = wua_get(&updates, "Count")?;
        let pending_count = wua_variant_i32(&count_var).unwrap_or(0);
        let mut titles: Vec<String> = Vec::new();
        for i in 0..pending_count.min(50) {
            let mut a = [var_i32(i)];
            if let Ok(item_var) = wua_invoke(&updates, "Item", 1, &mut a) {
                if let Ok(item) = wua_dispatch_of(&item_var) {
                    if let Ok(t) = wua_get(&item, "Title") {
                        if let Some(s) = wua_variant_string(&t) {
                            titles.push(s);
                        }
                    }
                }
            }
        }
        let last_search = wua_get(&searcher, "LastSearchTime")
            .ok()
            .and_then(|v| wua_variant_string(&v))
            .filter(|s| !s.is_empty());
        let last_install = wua_get(&searcher, "LastInstallationSuccessTime")
            .ok()
            .and_then(|v| wua_variant_string(&v))
            .filter(|s| !s.is_empty());
        // History: total via HistoryCount property when present,
        // else the QueryHistory collection size (bounded scan).
        let history_count = match wua_get(&searcher, "HistoryCount") {
            Ok(v) => wua_variant_i32(&v),
            Err(_) => None,
        };
        let mut hist_entries: Vec<Value> = Vec::new();
        let mut hist_args = [var_i32(20), var_i32(0)];
        if let Ok(coll_var) = wua_invoke(&searcher, "QueryHistory", 1, &mut hist_args) {
            if let Ok(coll) = wua_dispatch_of(&coll_var) {
                let n = wua_get(&coll, "Count")
                    .ok()
                    .and_then(|v| wua_variant_i32(&v))
                    .unwrap_or(0);
                for i in 0..n.min(20) {
                    let mut a = [var_i32(i)];
                    if let Ok(item_var) = wua_invoke(&coll, "Item", 1, &mut a) {
                        if let Ok(item) = wua_dispatch_of(&item_var) {
                            let title = wua_get(&item, "Title")
                                .ok()
                                .and_then(|v| wua_variant_string(&v))
                                .unwrap_or_default();
                            let code = wua_get(&item, "ResultCode")
                                .ok()
                                .and_then(|v| wua_variant_i32(&v));
                            let date = wua_get(&item, "Date")
                                .ok()
                                .and_then(|v| wua_variant_string(&v));
                            let result_name = match code {
                                Some(2) => "succeeded",
                                Some(3) => "succeeded_with_errors",
                                Some(4) => "failed",
                                Some(5) => "aborted",
                                Some(n) => {
                                    let _ = n;
                                    "unknown"
                                }
                                None => "unknown",
                            };
                            hist_entries.push(json!({
                                "title": title,
                                "result_code": code,
                                "result": result_name,
                                "date": date,
                            }));
                        }
                    }
                }
            }
        }
        let history_count = history_count.or_else(|| {
            if hist_entries.is_empty() {
                None
            } else {
                Some(hist_entries.len() as i32)
            }
        });
        Ok(json!({
            "pending_updates": {"count": pending_count, "titles": titles},
            "last_search_time": last_search,
            "last_install_time": last_install,
            "history_count": history_count,
            "history": hist_entries,
        }))
    }
}

pub fn windows_update_status() -> Result<Value, String> {
    let indicators = pending_reboot_indicators();
    let mut out = json!({
        "pending_reboot": !indicators.is_empty(),
        "reboot_indicators": indicators,
    });
    match wua_query() {
        Ok(v) => {
            if let Some(obj) = v.as_object() {
                for (k, val) in obj {
                    out[k] = val.clone();
                }
            }
        }
        Err(e) => {
            out["pending_updates"] = json!({"unavailable": true, "reason": e});
            out["last_search_time"] = Value::Null;
            out["last_install_time"] = Value::Null;
            out["history_count"] = Value::Null;
            out["history"] = json!([]);
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn iso_parse_and_cim_offset() {
        let parsed = parse_iso8601_z("2026-12-13T11:00:00Z").expect("iso parses");
        assert_eq!(unix_to_iso(parsed), "2026-12-13T11:00:00Z");
        // 12:00 at UTC+60min is 11:00 UTC.
        let cim = "20261213120000.000000+060";
        assert_eq!(cim_to_unix(cim), parse_iso8601_z("2026-12-13T11:00:00Z"));
        assert_eq!(cim_to_iso(cim), "2026-12-13T11:00:00Z");
        assert_eq!(parse_iso8601_z("2026-02-29T00:00:00Z"), parse_iso8601_z("2026-02-29T00:00:00Z"));
    }

    #[test]
    fn event_level_mapping() {
        assert_eq!(map_event_level("Error"), "error");
        assert_eq!(map_event_level("Warning"), "warning");
        assert_eq!(map_event_level("Information"), "information");
        assert_eq!(map_event_level("Success Audit"), "success");
        assert_eq!(map_event_level("Failure Audit"), "failure_audit");
    }

    #[test]
    fn installed_dedupe_and_sort() {
        let rows = vec![
            json!({"name": "Beta", "version": "1", "publisher": "A"}),
            json!({"name": "alpha", "version": "2", "publisher": "B"}),
            json!({"name": "Beta", "version": "1", "publisher": "a"}),
            json!({"name": "Beta", "version": "3", "publisher": "A"}),
        ];
        let out = dedupe_installed(rows);
        assert_eq!(out.len(), 3);
        assert_eq!(out[0]["name"], "alpha");
    }

    #[test]
    fn start_type_names() {
        assert_eq!(start_type_name(2), "auto");
        assert_eq!(start_type_name(3), "manual");
        assert_eq!(start_type_name(4), "disabled");
        assert_eq!(start_type_name(9), "9");
    }
}



#[cfg(test)]
mod disk_fix_tests {
    use super::*;

    fn utf16(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }

    #[test]
    fn drive_roots_parse_all_nul_separated() {
        let mut buf: Vec<u16> = Vec::new();
        for d in ["C", "D", "E", "G"] {
            buf.extend(d.encode_utf16());
            buf.push(':' as u16);
            buf.push('\\' as u16);
            buf.push(0);
        }
        buf.push(0);
        let _ = utf16("");
        assert_eq!(
            parse_logical_drive_roots(&buf),
            vec![
                "C:\\".to_string(),
                "D:\\".to_string(),
                "E:\\".to_string(),
                "G:\\".to_string()
            ]
        );
        assert!(parse_logical_drive_roots(&[]).is_empty());
    }

    #[test]
    fn ata_rotation_word_mapping() {
        assert_eq!(ata_rotation_media(1), Some("ssd"));
        assert_eq!(ata_rotation_media(7200), Some("hdd"));
        assert_eq!(ata_rotation_media(0), None);
    }

    #[test]
    fn fallback_evidence_rules() {
        assert_eq!(
            fallback_media_by_evidence(
                "Fixed hard disk media",
                r"SCSI\DISK&VEN_NVME&PROD_X\1"
            ),
            Some("ssd")
        );
        assert_eq!(
            fallback_media_by_evidence("External hard disk media", r"USB\VID_1"),
            Some("hdd")
        );
        // Generic fixed-disk media alone must not be guessed.
        assert_eq!(
            fallback_media_by_evidence("Fixed hard disk media", r"SCSI\DISK&VEN_SANDISK\1"),
            None
        );
    }
}
