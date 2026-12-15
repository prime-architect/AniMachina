//! Virtual desktops (fork spec section 4).
//!
//! Primary path: the undocumented internal manager
//! (ImmersiveShell QueryService -> IVirtualDesktopManagerInternal),
//! whose IIDs change per Windows build; a per-build IID table is
//! tried in order and any activation failure falls back to the
//! public IVirtualDesktopManager subset. The public API cannot
//! enumerate empty desktops or switch by index, and injected
//! Ctrl+Win+Arrow chords do not switch desktops on current
//! builds, so the internal API is what makes list/switch real.
//! - desktop_list: all desktops (internal) or those hosting a
//!   visible window (public fallback), current marked.
//! - desktop_switch: SwitchDesktop by index, or adjacent
//!   left/right (right creates a desktop at the end, like the OS
//!   shortcut); keyboard chord only as a last-resort fallback.
//! - desktop_move_window: internal MoveViewToDesktop (slot 4)
//!   with the window's IApplicationView, target resolved from
//!   desktop_list by GUID; public MoveWindowToDesktop fallback.

use windows::core::{Interface, GUID, HSTRING, IUnknown};
use windows::Win32::Foundation::HWND;
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, IServiceProvider, CLSCTX_ALL, CLSCTX_INPROC_SERVER,
    COINIT_MULTITHREADED,
};
use windows::Win32::UI::Shell::IVirtualDesktopManager;
use windows::Win32::UI::WindowsAndMessaging::{
    GetForegroundWindow, GetWindowThreadProcessId,
};

fn manager() -> Result<IVirtualDesktopManager, String> {
    // CLSID_VirtualDesktopManager = {AA509086-5CA9-4C25-8F95-589D3C07B48A}
    // (twinapi.dll; verified against this machine's registry).
    let clsid = GUID::from_u128(0xAA509086_5CA9_4C25_8F95_589D3C07B48A);
    // The dispatch thread may not have COM initialized yet.
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let mgr: IVirtualDesktopManager =
        unsafe { CoCreateInstance(&clsid, None, CLSCTX_INPROC_SERVER) }
            .map_err(|e| format!("VirtualDesktopManager coclass: {e}"))?;
    Ok(mgr)
}

fn guid_str(g: &GUID) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.data1, g.data2, g.data3, g.data4[0], g.data4[1], g.data4[2], g.data4[3], g.data4[4],
        g.data4[5], g.data4[6], g.data4[7]
    )
}

fn parse_guid(s: &str) -> Result<GUID, String> {
    let err = || format!("invalid desktop GUID '{s}'");
    let t = s.trim().trim_start_matches('{').trim_end_matches('}');
    let mut parts = t.split('-');
    let data1 = u32::from_str_radix(parts.next().ok_or_else(err)?, 16).map_err(|_| err())?;
    let data2 = u16::from_str_radix(parts.next().ok_or_else(err)?, 16).map_err(|_| err())?;
    let data3 = u16::from_str_radix(parts.next().ok_or_else(err)?, 16).map_err(|_| err())?;
    let p4 = parts.next().ok_or_else(err)?;
    let p5 = parts.next().ok_or_else(err)?;
    if parts.next().is_some() || p4.len() != 4 || p5.len() != 12 {
        return Err(err());
    }
    let b = |hex: &str| u8::from_str_radix(hex, 16).map_err(|_| err());
    let mut data4 = [0u8; 8];
    data4[0] = b(&p4[0..2])?;
    data4[1] = b(&p4[2..4])?;
    for i in 0..6 {
        data4[2 + i] = b(&p5[i * 2..i * 2 + 2])?;
    }
    Ok(GUID::from_values(data1, data2, data3, data4))
}

pub struct DesktopEntry {
    pub id: String,
    pub name: Option<String>,
    pub is_current: bool,
    pub window_count: usize,
}

pub fn list_desktops() -> Result<(Vec<DesktopEntry>, String), String> {
    match internal_list() {
        Ok(list) => Ok((list, "internal".to_string())),
        Err(e) => list_desktops_public()
            .map(|list| (list, format!("public-fallback ({e})"))),
    }
}

fn list_desktops_public() -> Result<Vec<DesktopEntry>, String> {
    let mgr = manager()?;
    let wins = crate::win::list_windows();
    let fg = unsafe { GetForegroundWindow() };
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    for (raw_hwnd, _title) in &wins {
        let hwnd = HWND(*raw_hwnd as *mut core::ffi::c_void);
        if let Ok(g) = unsafe { mgr.GetWindowDesktopId(hwnd) } {
            if g == GUID::zeroed() {
                continue; // not on any virtual desktop (shell/cloaked)
            }
            *counts.entry(guid_str(&g)).or_insert(0) += 1;
        }
    }
    let current_id = if fg.0.is_null() {
        None
    } else {
        unsafe { mgr.GetWindowDesktopId(fg) }.ok().map(|g| guid_str(&g))
    };
    if let Some(cur) = &current_id {
        counts.entry(cur.clone()).or_insert(0);
    }
    let mut out: Vec<DesktopEntry> = counts
        .into_iter()
        .map(|(id, window_count)| DesktopEntry {
            name: None,
            is_current: current_id.as_deref() == Some(id.as_str()),
            id,
            window_count,
        })
        .collect();
    out.sort_by(|a, b| b.is_current.cmp(&a.is_current).then(a.id.cmp(&b.id)));
    Ok(out)
}

pub fn current_desktop_id() -> Result<String, String> {
    if let Ok(id) = internal_current_id() {
        return Ok(id);
    }
    let mgr = manager()?;
    let fg = unsafe { GetForegroundWindow() };
    let g = unsafe { mgr.GetWindowDesktopId(fg) }
        .map_err(|e| format!("GetWindowDesktopId(foreground): {e}"))?;
    Ok(guid_str(&g))
}

pub fn move_window_to_desktop(hwnd_raw: isize, desktop_guid: &str) -> Result<(), String> {
    let guid = parse_guid(desktop_guid)?;
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    // Primary path: internal MoveViewToDesktop via the window's
    // IApplicationView. The public MoveWindowToDesktop returns
    // ACCESS_DENIED for windows owned by other processes on
    // current builds (verified live), so it is only a fallback.
    match internal_move_window(hwnd_raw, &guid) {
        Ok(()) => {
            if let Ok(mgr) = manager() {
                if let Ok(g) = unsafe { mgr.GetWindowDesktopId(hwnd) } {
                    if g != guid {
                        return Err(format!(
                            "MoveViewToDesktop did not take effect (window is on {}, wanted {})",
                            guid_str(&g),
                            guid_str(&guid)
                        ));
                    }
                }
            }
            Ok(())
        }
        Err(internal_err) => {
            let mgr = manager()?;
            unsafe { mgr.MoveWindowToDesktop(hwnd, &guid) }.map_err(|e| {
                format!("{internal_err}; public fallback also failed: MoveWindowToDesktop: {e}")
            })
        }
    }
}

pub fn is_on_current_desktop(hwnd_raw: isize) -> Result<bool, String> {
    let mgr = manager()?;
    let hwnd = HWND(hwnd_raw as *mut core::ffi::c_void);
    let b = unsafe { mgr.IsWindowOnCurrentVirtualDesktop(hwnd) }
        .map_err(|e| format!("IsWindowOnCurrentVirtualDesktop: {e}"))?;
    Ok(b.as_bool())
}

/// Switch desktop by index (internal API) or adjacent
/// direction. Returns a description of what was done. Falls back
/// to the OS keyboard shortcut only if the internal API is
/// unavailable, and verifies the switch actually happened.
pub fn switch(direction: &str, index: Option<i64>) -> Result<String, String> {
    if index.is_none() && direction.trim().is_empty() {
        return Err("desktop_switch requires direction or index".to_string());
    }
    match internal_switch(direction, index) {
        Ok(desc) => Ok(desc),
        Err(internal_err) => {
            if index.is_some() {
                return Err(format!(
                    "desktop_switch by index unavailable (internal API: {internal_err})"
                ));
            }
            let key = match direction.to_lowercase().as_str() {
                "left" => "ctrl+win+left",
                "right" => "ctrl+win+right",
                other => {
                    return Err(format!(
                        "desktop_switch: direction must be 'left' or 'right' (got '{other}')"
                    ))
                }
            };
            let before = current_desktop_id().ok();
            crate::input::key_chord_sequential(key)?;
            std::thread::sleep(std::time::Duration::from_millis(500));
            let after = current_desktop_id().ok();
            if before.is_some() && before == after {
                Err(format!(
                    "desktop_switch failed: internal API: {internal_err}; \
                     keyboard shortcut did not switch desktops on this build"
                ))
            } else {
                Ok(key.to_string())
            }
        }
    }
}

// ---------------------------------------------------------------------------
// Internal IVirtualDesktopManagerInternal (undocumented; per-build IIDs)
// Activation mirrors the community VirtualDesktop libraries:
// create ImmersiveShell, QueryService(CLSID_VirtualDesktopManagerInternal,
// IID_IVirtualDesktopManagerInternal). Vtable slots below count
// IUnknown as slots 0 (QueryInterface), 1 (AddRef), 2 (Release).
// Slot map for the 26100+ pair, verified empirically against a live
// build 26300 machine (2026-12-09): GetCount=3,
// MoveViewToDesktop=4, CanViewMoveDesktops=5, GetCurrentDesktop=6,
// GetDesktops=7, GetAdjacentDesktop=8, SwitchDesktop=9,
// SwitchDesktopAndMoveForegroundView=10, CreateDesktop=11,
// RemoveDesktop=13; IVirtualDesktop IsViewVisible=3, GetID=4,
// GetName=5; IObjectArray GetCount=3, GetAt=4. Direction
// switching resolves through the desktop list index instead of
// GetAdjacentDesktop, whose direction encoding could not be
// verified on this build. Moving a window goes through its
// IApplicationView (IApplicationViewCollection.GetViewForHwnd,
// slot 6; service and IID both 1841C6D7-4F9D-42C0-AF41-8747538F10E5
// on Windows 11) because the public MoveWindowToDesktop denies
// foreign-process windows.
// ---------------------------------------------------------------------------

type RawPtr = *mut core::ffi::c_void;

const CLSID_IMMERSIVE_SHELL: u128 = 0xC2F03A33_21F5_47FA_B4BB_156362A2F239;
const CLSID_MANAGER_INTERNAL: u128 = 0xC5E0CDCA_7B6E_41B2_9FC4_D93975CC467B;
const IID_APPLICATION_VIEW_COLLECTION: u128 = 0x1841C6D7_4F9D_42C0_AF41_8747538F10E5;
// (manager IID, desktop IID) per Windows build group, newest first.
const IID_PAIRS: [(u128, u128); 6] = [
    (0x4970BA3D_FD4E_4647_BEA3_D89076EF4B9C, 0x3F07F4BE_B107_441A_AF0F_39D82529072C), // 26100+
    (0x53F5CA0B_158F_4124_900C_057158060B27, 0x3F07F4BE_B107_441A_AF0F_39D82529072C), // 22631_3155
    (0xA3175F2D_239C_4BD2_8AA0_EEBA8B0B138E, 0x3F07F4BE_B107_441A_AF0F_39D82529072C), // 22631_2428
    (0xB2F925B9_5A0F_4D2E_9F4D_2B1507593C10, 0x536D3495_B208_4CC9_AE26_DE8111275BF8), // 22000
    (0x094AFE11_44F2_4BA0_976F_29A97E263EE0, 0x62FDF88B_11CA_4AFB_8BD8_2296DFAE49E2), // 20348
    (0xF31574D6_B682_4CDC_BD56_1827860ABEC6, 0xFF72FFDD_BE7E_43FC_9C03_AD81681E88E4), // <=19045
];

struct InternalMgr {
    ptr: RawPtr,
    desktop_iid: GUID,
}

impl Drop for InternalMgr {
    fn drop(&mut self) {
        unsafe { release_raw(self.ptr) }
    }
}

unsafe fn vfn<F: Copy>(ptr: RawPtr, slot: usize) -> F {
    // Read the vtable pointer, then index it as an array of pointers
    // (indexing a `*const c_void` directly would add bytes, not slots).
    let vtable = *(ptr as *const *const core::ffi::c_void) as *const *const core::ffi::c_void;
    let p: *mut core::ffi::c_void = *(vtable.add(slot) as *const *mut core::ffi::c_void);
    core::mem::transmute_copy(&p)
}

unsafe fn release_raw(ptr: RawPtr) {
    if !ptr.is_null() {
        let f: unsafe extern "system" fn(RawPtr) -> u32 = vfn(ptr, 2);
        f(ptr);
    }
}

fn hr_check(hr: windows::core::HRESULT, what: &str) -> Result<(), String> {
    if hr.is_ok() {
        Ok(())
    } else {
        Err(format!("{what}: {hr}"))
    }
}

fn internal_manager() -> Result<InternalMgr, String> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let clsid_shell = GUID::from_u128(CLSID_IMMERSIVE_SHELL);
    // ImmersiveShell is registered only with an AppID (no in-proc server
    // key), so it must be activated out-of-process; the internal
    // interfaces register a proxy/stub for cross-process marshaling.
    let unk: IUnknown = unsafe { CoCreateInstance(&clsid_shell, None, CLSCTX_ALL) }
        .map_err(|e| format!("ImmersiveShell coclass: {e}"))?;
    let sp: IServiceProvider = unk
        .cast()
        .map_err(|e| format!("ImmersiveShell IServiceProvider cast: {e}"))?;
    let sp_ptr = Interface::as_raw(&sp);
    let svc = GUID::from_u128(CLSID_MANAGER_INTERNAL);
    type QueryServiceFn = unsafe extern "system" fn(
        RawPtr,
        *const GUID,
        *const GUID,
        *mut RawPtr,
    ) -> windows::core::HRESULT;
    let vt = Interface::vtable(&sp);
    let f: QueryServiceFn = vt.QueryService;
    let mut last = String::new();
    for (mgr_iid_v, desk_iid_v) in IID_PAIRS {
        let mgr_iid = GUID::from_u128(mgr_iid_v);
        let mut out: RawPtr = core::ptr::null_mut();
        let hr = unsafe { f(sp_ptr, &svc, &mgr_iid, &mut out) };
        if hr.is_ok() && !out.is_null() {
            return Ok(InternalMgr {
                ptr: out,
                desktop_iid: GUID::from_u128(desk_iid_v),
            });
        }
        last = format!("QueryService mgr {mgr_iid:?}: {hr}");
    }
    Err(format!("internal desktop manager unavailable ({last})"))
}

/// IApplicationViewCollection from the same ImmersiveShell service
/// provider (service GUID == IID on Windows 11). Caller releases.
fn application_view_collection() -> Result<RawPtr, String> {
    let _ = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
    let clsid_shell = GUID::from_u128(CLSID_IMMERSIVE_SHELL);
    let unk: IUnknown = unsafe { CoCreateInstance(&clsid_shell, None, CLSCTX_ALL) }
        .map_err(|e| format!("ImmersiveShell coclass: {e}"))?;
    let sp: IServiceProvider = unk
        .cast()
        .map_err(|e| format!("ImmersiveShell IServiceProvider cast: {e}"))?;
    let sp_ptr = Interface::as_raw(&sp);
    type QueryServiceFn = unsafe extern "system" fn(
        RawPtr,
        *const GUID,
        *const GUID,
        *mut RawPtr,
    ) -> windows::core::HRESULT;
    let vt = Interface::vtable(&sp);
    let f: QueryServiceFn = vt.QueryService;
    let coll_iid = GUID::from_u128(IID_APPLICATION_VIEW_COLLECTION);
    let mut out: RawPtr = core::ptr::null_mut();
    hr_check(
        unsafe { f(sp_ptr, &coll_iid, &coll_iid, &mut out) },
        "QueryService(IApplicationViewCollection)",
    )?;
    if out.is_null() {
        return Err("QueryService(IApplicationViewCollection) returned null".to_string());
    }
    Ok(out)
}

fn view_for_hwnd(coll: RawPtr, hwnd_raw: isize) -> Result<RawPtr, String> {
    type F = unsafe extern "system" fn(RawPtr, RawPtr, *mut RawPtr) -> windows::core::HRESULT;
    let f: F = unsafe { vfn(coll, 6) };
    let mut view: RawPtr = core::ptr::null_mut();
    hr_check(
        unsafe { f(coll, hwnd_raw as RawPtr, &mut view) },
        "IApplicationViewCollection::GetViewForHwnd",
    )?;
    if view.is_null() {
        return Err("GetViewForHwnd returned null".to_string());
    }
    Ok(view)
}

/// First titled visible window of the same process as `hwnd_raw`
/// (fallback when the given HWND has no application view).
fn main_window_hwnd(hwnd_raw: isize) -> Option<isize> {
    let mut pid: u32 = 0;
    unsafe {
        GetWindowThreadProcessId(
            HWND(hwnd_raw as *mut core::ffi::c_void),
            Some(&mut pid),
        )
    };
    if pid == 0 {
        return None;
    }
    for (h, title) in crate::win::list_windows() {
        if title.is_empty() {
            continue;
        }
        let mut p2: u32 = 0;
        unsafe { GetWindowThreadProcessId(HWND(h as *mut core::ffi::c_void), Some(&mut p2)) };
        if p2 == pid {
            return Some(h);
        }
    }
    None
}

fn internal_move_window(hwnd_raw: isize, guid: &GUID) -> Result<(), String> {
    let mgr = internal_manager()?;
    let coll = application_view_collection()?;
    let result = (|| {
        let view = view_for_hwnd(coll, hwnd_raw).or_else(|e| {
            main_window_hwnd(hwnd_raw)
                .and_then(|mh| view_for_hwnd(coll, mh).ok())
                .ok_or(e)
        })?;
        let ptrs = unsafe { mgr_desktops(&mgr)? };
        let mut target: RawPtr = core::ptr::null_mut();
        for p in &ptrs {
            if unsafe { desk_id(*p) } == Ok(*guid) {
                target = *p;
                break;
            }
        }
        if target.is_null() {
            for p in ptrs {
                unsafe { release_raw(p) };
            }
            unsafe { release_raw(view) };
            return Err(format!("desktop {} not found in internal list", guid_str(guid)));
        }
        type MoveViewFn =
            unsafe extern "system" fn(RawPtr, RawPtr, RawPtr) -> windows::core::HRESULT;
        let f: MoveViewFn = unsafe { vfn(mgr.ptr, 4) };
        let hr = unsafe { f(mgr.ptr, view, target) };
        for p in ptrs {
            unsafe { release_raw(p) };
        }
        unsafe { release_raw(view) };
        hr_check(hr, "MoveViewToDesktop")?;
        Ok(())
    })();
    unsafe { release_raw(coll) };
    result
}

unsafe fn desk_id(ptr: RawPtr) -> Result<GUID, String> {
    type F = unsafe extern "system" fn(RawPtr, *mut GUID) -> windows::core::HRESULT;
    let f: F = vfn(ptr, 4);
    let mut g = GUID::zeroed();
    hr_check(f(ptr, &mut g), "IVirtualDesktop::GetID")?;
    Ok(g)
}

unsafe fn desk_name(ptr: RawPtr) -> Option<String> {
    type F = unsafe extern "system" fn(RawPtr, *mut RawPtr) -> windows::core::HRESULT;
    let f: F = vfn(ptr, 5);
    let mut raw: RawPtr = core::ptr::null_mut();
    if f(ptr, &mut raw).is_ok() && !raw.is_null() {
        // GetName returns an owned reference; adopting it as HSTRING and
        // dropping it after the copy releases that reference.
        let hs: HSTRING = unsafe { core::mem::transmute(raw) };
        Some(hs.to_string())
    } else {
        None
    }
}

unsafe fn mgr_desktops(mgr: &InternalMgr) -> Result<Vec<RawPtr>, String> {
    type GetDesktopsFn =
        unsafe extern "system" fn(RawPtr, *mut RawPtr) -> windows::core::HRESULT;
    let f: GetDesktopsFn = vfn(mgr.ptr, 7);
    let mut arr: RawPtr = core::ptr::null_mut();
    hr_check(f(mgr.ptr, &mut arr), "GetDesktops")?;
    if arr.is_null() {
        return Err("GetDesktops returned null".to_string());
    }
    type GetCountFn = unsafe extern "system" fn(RawPtr, *mut u32) -> windows::core::HRESULT;
    let fc: GetCountFn = vfn(arr, 3);
    let mut count: u32 = 0;
    let r = hr_check(fc(arr, &mut count), "IObjectArray::GetCount").map(|_| count);
    let mut out = Vec::new();
    if let Ok(count) = r {
        type GetAtFn = unsafe extern "system" fn(
            RawPtr,
            u32,
            *const GUID,
            *mut RawPtr,
        ) -> windows::core::HRESULT;
        let fg: GetAtFn = vfn(arr, 4);
        for i in 0..count {
            let mut item: RawPtr = core::ptr::null_mut();
            if fg(arr, i, &mgr.desktop_iid, &mut item).is_ok() && !item.is_null() {
                out.push(item);
            }
        }
    }
    release_raw(arr);
    Ok(out)
}

unsafe fn mgr_current(mgr: &InternalMgr) -> Result<RawPtr, String> {
    type F = unsafe extern "system" fn(RawPtr, *mut RawPtr) -> windows::core::HRESULT;
    let f: F = vfn(mgr.ptr, 6);
    let mut out: RawPtr = core::ptr::null_mut();
    hr_check(f(mgr.ptr, &mut out), "GetCurrentDesktop")?;
    if out.is_null() {
        return Err("GetCurrentDesktop returned null".to_string());
    }
    Ok(out)
}

fn internal_current_id() -> Result<String, String> {
    let mgr = internal_manager()?;
    let cur = unsafe { mgr_current(&mgr)? };
    let id = unsafe { desk_id(cur) };
    unsafe { release_raw(cur) };
    Ok(guid_str(&id?))
}

fn internal_list() -> Result<Vec<DesktopEntry>, String> {
    let mgr = internal_manager()?;
    let ptrs = unsafe { mgr_desktops(&mgr)? };
    let cur_ptr = unsafe { mgr_current(&mgr).ok() };
    let current_id = match cur_ptr {
        Some(p) => {
            let id = unsafe { desk_id(p).ok().map(|g| guid_str(&g)) };
            unsafe { release_raw(p) };
            id
        }
        None => None,
    };
    // Window counts per desktop via the public API.
    let mut counts: std::collections::HashMap<String, usize> = std::collections::HashMap::new();
    if let Ok(pubmgr) = manager() {
        for (raw_hwnd, _t) in crate::win::list_windows() {
            let hwnd = HWND(raw_hwnd as *mut core::ffi::c_void);
            if let Ok(g) = unsafe { pubmgr.GetWindowDesktopId(hwnd) } {
                if g != GUID::zeroed() {
                    *counts.entry(guid_str(&g)).or_insert(0) += 1;
                }
            }
        }
    }
    let mut out = Vec::new();
    for p in ptrs {
        let id = unsafe { desk_id(p) };
        let name = unsafe { desk_name(p) };
        unsafe { release_raw(p) };
        if let Ok(g) = id {
            let s = guid_str(&g);
            out.push(DesktopEntry {
                window_count: counts.get(&s).copied().unwrap_or(0),
                is_current: current_id.as_deref() == Some(s.as_str()),
                id: s,
                name: name.filter(|n| !n.is_empty()),
            });
        }
    }
    if out.is_empty() {
        return Err("internal desktop list is empty".to_string());
    }
    Ok(out)
}

fn internal_switch(direction: &str, index: Option<i64>) -> Result<String, String> {
    let mgr = internal_manager()?;
    type SwitchFn = unsafe extern "system" fn(RawPtr, RawPtr) -> windows::core::HRESULT;
    let switch_f: SwitchFn = unsafe { vfn(mgr.ptr, 9) };
    let target: RawPtr;
    let mut created = false;
    let desc;
    if let Some(idx) = index {
        if idx < 0 {
            return Err("desktop_switch index must be >= 0".to_string());
        }
        let ptrs = unsafe { mgr_desktops(&mgr)? };
        if (idx as usize) >= ptrs.len() {
            for p in ptrs {
                unsafe { release_raw(p) };
            }
            return Err(format!("desktop_switch index {idx} out of range"));
        }
        target = ptrs[idx as usize];
        for (i, p) in ptrs.into_iter().enumerate() {
            if i != idx as usize {
                unsafe { release_raw(p) };
            }
        }
        desc = format!("index {idx}");
    } else {
        // Direction is resolved to an index over the desktop list
        // (GetAdjacentDesktop's slot/signature varies by build and
        // could not be verified; list+switch slots are verified).
        let right = match direction.to_lowercase().as_str() {
            "left" => false,
            "right" => true,
            other => return Err(format!("desktop_switch: bad direction '{other}'")),
        };
        let ptrs = unsafe { mgr_desktops(&mgr)? };
        let cur = unsafe { mgr_current(&mgr)? };
        let cur_id = unsafe { desk_id(cur).ok().map(|g| guid_str(&g)) };
        unsafe { release_raw(cur) };
        let cur_idx = ptrs.iter().position(|p| {
            cur_id.as_deref()
                == unsafe { desk_id(*p) }
                    .ok()
                    .map(|g| guid_str(&g))
                    .as_deref()
        });
        let cur_idx = match cur_idx {
            Some(i) => i,
            None => {
                for p in ptrs {
                    unsafe { release_raw(p) };
                }
                return Err("current desktop not found in desktop list".to_string());
            }
        };
        let target_idx = if right {
            cur_idx + 1
        } else if cur_idx > 0 {
            cur_idx - 1
        } else {
            for p in ptrs {
                unsafe { release_raw(p) };
            }
            return Err("already on the leftmost desktop".to_string());
        };
        if target_idx < ptrs.len() {
            target = ptrs[target_idx];
            for (i, p) in ptrs.into_iter().enumerate() {
                if i != target_idx {
                    unsafe { release_raw(p) };
                }
            }
            desc = if right { "right".to_string() } else { "left".to_string() };
        } else {
            // Right at the end: create a new desktop, like Ctrl+Win+Right.
            for p in ptrs {
                unsafe { release_raw(p) };
            }
            type CreateFn =
                unsafe extern "system" fn(RawPtr, *mut RawPtr) -> windows::core::HRESULT;
            let cf: CreateFn = unsafe { vfn(mgr.ptr, 11) };
            let mut adj: RawPtr = core::ptr::null_mut();
            hr_check(unsafe { cf(mgr.ptr, &mut adj) }, "CreateDesktop")?;
            created = true;
            desc = "right (created)".to_string();
            target = adj;
        }
    }
    let target_id = unsafe { desk_id(target).ok().map(|g| guid_str(&g)) };
    let hr = unsafe { switch_f(mgr.ptr, target) };
    unsafe { release_raw(target) };
    hr_check(hr, "SwitchDesktop")?;
    std::thread::sleep(std::time::Duration::from_millis(300));
    let now = internal_current_id().ok();
    if let (Some(want), Some(got)) = (&target_id, &now) {
        if want != got {
            return Err(format!(
                "SwitchDesktop({desc}) did not take effect (current={got}, want={want}, created={created})"
            ));
        }
    }
    Ok(format!("internal switch-desktop {desc}"))
}
