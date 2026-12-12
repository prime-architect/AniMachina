//! Window enumeration and focusing (EnumWindows / SetForegroundWindow).

use windows::core::{BOOL, PWSTR};
use windows::Win32::Foundation::{CloseHandle, HWND, LPARAM, POINT, WPARAM};
use windows::Win32::System::Threading::{
    AttachThreadInput, GetCurrentThreadId, OpenProcess, OpenProcessToken,
    QueryFullProcessImageNameW, PROCESS_NAME_FORMAT, PROCESS_QUERY_LIMITED_INFORMATION,
};
use windows::Win32::UI::WindowsAndMessaging::{
    BringWindowToTop, EnumWindows, GetAncestor, GetCursorPos, GetForegroundWindow,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
    IsWindowVisible, PostMessageW, SetForegroundWindow, SetWindowPos, ShowWindow, WindowFromPoint,
    GA_ROOT, SW_MAXIMIZE, SW_MINIMIZE, SW_RESTORE, SWP_NOACTIVATE, SWP_NOZORDER, WM_CLOSE,
};

pub fn cursor_pos() -> (i32, i32) {
    let mut pt = POINT::default();
    unsafe {
        let _ = GetCursorPos(&mut pt);
    }
    (pt.x, pt.y)
}

fn window_title(hwnd: HWND) -> Option<String> {
    unsafe {
        if !IsWindowVisible(hwnd).as_bool() {
            return None;
        }
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return None;
        }
        let mut buf = vec![0u16; (len + 1) as usize];
        let n = GetWindowTextW(hwnd, &mut buf);
        if n <= 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..n as usize]))
    }
}

/// All visible windows with non-empty titles: (hwnd, title).
pub fn list_windows() -> Vec<(isize, String)> {
    let mut out: Vec<(isize, String)> = Vec::new();
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let v = &mut *(lparam.0 as *mut Vec<(isize, String)>);
        if let Some(title) = window_title(hwnd) {
            v.push((hwnd.0 as isize, title));
        }
        BOOL::from(true)
    }
    unsafe {
        let _ = EnumWindows(Some(cb), LPARAM(&mut out as *mut _ as isize));
    }
    out
}

/// Bring the first visible window whose title contains `title`
/// (case-insensitive) to the foreground.
pub fn focus_window(title: &str) -> Result<String, String> {
    let needle = title.to_lowercase();
    let found = list_windows()
        .into_iter()
        .find(|(_, t)| t.to_lowercase().contains(&needle));
    let (raw, t) = found.ok_or_else(|| format!("no window matching '{title}'"))?;
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if SetForegroundWindow(hwnd).as_bool() {
            Ok(format!("focused '{t}' (hwnd {raw})"))
        } else {
            Err(format!(
                "SetForegroundWindow failed for '{t}' (Windows foreground lock); \
                 clicking a visible area of the window raises it instead"
            ))
        }
    }
}

/// Raw handle of the foreground window, or 0.
pub fn foreground_hwnd() -> isize {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            0
        } else {
            hwnd.0 as isize
        }
    }
}

/// Raise a window to the foreground (the preview window's "bring
/// to front" button). A background process normally loses the
/// foreground-lock race, so attach to the current foreground
/// thread's input queue for the duration of the call — the
/// standard workaround. Returns whether the target ended up
/// foreground.
pub fn raise_window(raw: isize) -> bool {
    unsafe {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        if raw == 0 || !IsWindow(Some(hwnd)).as_bool() {
            return false;
        }
        if IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        let fg = GetForegroundWindow();
        let cur = GetCurrentThreadId();
        let fg_thread = if fg.0.is_null() {
            0
        } else {
            GetWindowThreadProcessId(fg, None)
        };
        let attached =
            fg_thread != 0 && fg_thread != cur && AttachThreadInput(cur, fg_thread, true).as_bool();
        let _ = BringWindowToTop(hwnd);
        let ok = SetForegroundWindow(hwnd).as_bool();
        if attached {
            let _ = AttachThreadInput(cur, fg_thread, false);
        }
        ok || GetForegroundWindow() == hwnd
    }
}

/// Executable file name (e.g. "chrome.exe") of a process, or None.
fn process_name(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut buf = [0u16; 512];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(
            handle,
            PROCESS_NAME_FORMAT(0),
            PWSTR(buf.as_mut_ptr()),
            &mut size,
        );
        let _ = CloseHandle(handle);
        ok.ok()?;
        let path = String::from_utf16_lossy(&buf[..size as usize]);
        path.rsplit('\\').next().map(|s| s.to_string())
    }
}

/// Mandatory integrity RID of a process (0x1000 low,
/// 0x2000 medium, 0x3000 high, 0x4000 system), or None when
/// it cannot be read. Windows silently drops SendInput and
/// window messages addressed to a higher-integrity window
/// (UIPI), so callers compare levels to surface that failure
/// instead of reporting a silent miss (spec 9.2).
pub fn integrity_of_pid(pid: u32) -> Option<u32> {
    use windows::Win32::Security::{
        GetSidSubAuthority, GetSidSubAuthorityCount, GetTokenInformation,
        TokenIntegrityLevel, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    };
    if pid == 0 {
        return None;
    }
    unsafe {
        let process = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut token = windows::Win32::Foundation::HANDLE::default();
        let opened = OpenProcessToken(process, TOKEN_QUERY, &mut token).is_ok();
        let _ = CloseHandle(process);
        if !opened {
            return None;
        }
        let mut needed = 0u32;
        let _ = GetTokenInformation(token, TokenIntegrityLevel, None, 0, &mut needed);
        if needed == 0 {
            let _ = CloseHandle(token);
            return None;
        }
        let mut buf = vec![0u8; needed as usize];
        let ok = GetTokenInformation(
            token,
            TokenIntegrityLevel,
            Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
            needed,
            &mut needed,
        )
        .is_ok();
        let _ = CloseHandle(token);
        if !ok {
            return None;
        }
        let label = &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL);
        let count = *GetSidSubAuthorityCount(label.Label.Sid);
        if count == 0 {
            return None;
        }
        Some(*GetSidSubAuthority(label.Label.Sid, (count - 1) as u32))
    }
}

/// This process's integrity RID, read once.
pub fn self_integrity() -> u32 {
    static CACHE: std::sync::OnceLock<u32> = std::sync::OnceLock::new();
    *CACHE.get_or_init(|| integrity_of_pid(std::process::id()).unwrap_or(0x2000))
}

/// Integrity RID of the process owning a window, from the
/// raw handle value used in listings and UIA refs.
pub fn integrity_of_hwnd_value(hwnd: isize) -> Option<u32> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(
            HWND(hwnd as *mut core::ffi::c_void),
            Some(&mut pid),
        );
        integrity_of_pid(pid)
    }
}

/// Executable name of the process owning a window.
pub fn process_name_of_hwnd(hwnd: HWND) -> Option<String> {
    unsafe {
        let mut pid: u32 = 0;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        process_name(pid)
    }
}

/// Same, from the raw handle value used in window listings and
/// UIA element refs.
pub fn process_name_of_hwnd_value(hwnd: isize) -> Option<String> {
    process_name_of_hwnd(HWND(hwnd as *mut _))
}

/// Executable name of the process owning the top-level window under
/// a screen point (real pixels). The click-through overlay window is
/// skipped by WindowFromPoint itself.
pub fn process_name_at_point(x: i32, y: i32) -> Option<String> {
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        process_name_of_hwnd(if root.0.is_null() { hwnd } else { root })
    }
}

/// Root window at a real virtual-desktop point (the window a
/// click there would land on), if any.
pub fn window_at_point(x: i32, y: i32) -> Option<isize> {
    unsafe {
        let hwnd = WindowFromPoint(POINT { x, y });
        if hwnd.0.is_null() {
            return None;
        }
        let root = GetAncestor(hwnd, GA_ROOT);
        let h = if root.0.is_null() { hwnd } else { root };
        Some(h.0 as isize)
    }
}

pub fn window_title_of_hwnd(raw: isize) -> Option<String> {
    window_title(HWND(raw as *mut core::ffi::c_void))
}

/// Executable name of the process owning the foreground window —
/// where keyboard input would land.
pub fn foreground_process_name() -> Option<String> {
    unsafe {
        let hwnd = GetForegroundWindow();
        if hwnd.0.is_null() {
            return None;
        }
        process_name_of_hwnd(hwnd)
    }
}

/// Executable name of the process owning the first visible window
/// whose title contains `title` (the focus_window target).
pub fn process_name_of_window_title(title: &str) -> Option<String> {
    let needle = title.to_lowercase();
    let found = list_windows()
        .into_iter()
        .find(|(_, t)| t.to_lowercase().contains(&needle))?;
    process_name_of_hwnd(HWND(found.0 as *mut core::ffi::c_void))
}

/// Currently running apps that own a visible window:
/// (process name, a representative window title), sorted by name.
/// Used by the settings GUI's allowlist checklist.
pub fn running_apps() -> Vec<(String, String)> {
    let mut seen: Vec<(String, String)> = Vec::new();
    for (hwnd, title) in list_windows() {
        if let Some(proc) = process_name_of_hwnd(HWND(hwnd as *mut core::ffi::c_void)) {
            if !seen.iter().any(|(p, _)| p.eq_ignore_ascii_case(&proc)) {
                seen.push((proc, title));
            }
        }
    }
    seen.sort();
    seen
}

/// Resolve a window by exact HWND or by title substring
/// (case-insensitive, first match in enumeration order).
pub fn resolve_window(hwnd: Option<i64>, title: Option<&str>) -> Result<(isize, String), String> {
    if let Some(h) = hwnd {
        if h == 0 {
            return Err("hwnd 0 is not a window".to_string());
        }
        let raw = HWND(h as *mut core::ffi::c_void);
        if !unsafe { IsWindow(Some(raw)).as_bool() } {
            return Err(format!("window {h} does not exist"));
        }
        let t = list_windows()
            .into_iter()
            .find(|(w, _)| *w == h as isize)
            .map(|(_, t)| t)
            .unwrap_or_default();
        return Ok((h as isize, t));
    }
    let t = title.ok_or_else(|| "window_op requires hwnd or title".to_string())?;
    let needle = t.to_lowercase();
    list_windows()
        .into_iter()
        .find(|(_, title)| title.to_lowercase().contains(&needle))
        .ok_or_else(|| format!("no window matching title '{t}'"))
}

/// Window operations for the `window_op` tool (fork spec
/// section 4). Coordinates are real virtual-desktop pixels.
pub fn apply_window_op(
    raw: isize,
    op: &str,
    x: Option<i32>,
    y: Option<i32>,
    width: Option<i32>,
    height: Option<i32>,
) -> Result<String, String> {
    let hwnd = HWND(raw as *mut core::ffi::c_void);
    unsafe {
        if !IsWindow(Some(hwnd)).as_bool() {
            return Err(format!("window {raw} does not exist"));
        }
        let title_now = list_windows()
            .into_iter()
            .find(|(w, _)| *w == raw)
            .map(|(_, t)| t)
            .unwrap_or_default();
        match op {
            "minimize" => {
                let _ = ShowWindow(hwnd, SW_MINIMIZE);
            }
            "maximize" => {
                let _ = ShowWindow(hwnd, SW_MAXIMIZE);
            }
            "restore" => {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            "close" => {
                PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0))
                    .map_err(|e| format!("WM_CLOSE: {e}"))?;
            }
            "move" | "resize" | "move_resize" => {
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                    std::thread::sleep(std::time::Duration::from_millis(60));
                }
                let (cx, cy, cw, ch) = crate::capture::window_rect(raw)
                    .ok_or_else(|| format!("window {raw} has no geometry"))?;
                let nx = x.unwrap_or(cx);
                let ny = y.unwrap_or(cy);
                let nw = width.unwrap_or(cw).max(16);
                let nh = height.unwrap_or(ch).max(16);
                SetWindowPos(
                    hwnd,
                    None,
                    nx,
                    ny,
                    nw,
                    nh,
                    SWP_NOZORDER | SWP_NOACTIVATE,
                )
                .map_err(|e| format!("SetWindowPos: {e}"))?;
                return Ok(format!(
                    "{op} '{title_now}' (hwnd {raw}) to ({nx},{ny}) {nw}x{nh}"
                ));
            }
            "focus" => {
                return focus_window(&title_now).map_err(|e| {
                    if title_now.is_empty() {
                        format!("focus window {raw}: {e}")
                    } else {
                        e
                    }
                });
            }
            other => {
                return Err(format!(
                    "unknown window_op '{other}' (minimize|maximize|restore|close|move|resize|move_resize|focus)"
                ))
            }
        }
        Ok(format!("{op} '{title_now}' (hwnd {raw})"))
    }
}
