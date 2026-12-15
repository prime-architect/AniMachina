//! System tray icon: the resident process's always-visible
//! presence, and the owner's local control surface.
//!
//! Hand-rolled Shell_NotifyIcon on its own thread with a hidden
//! window (the architecture's fallback route, taken deliberately to
//! keep the dependency count at zero). The icon shows a white W on a disc
//! whose color mirrors the operation state; the right-click menu opens Settings, starts /
//! stops serving, opens the audit log and the config folder, and
//! quits. Double-click opens Settings.

use std::sync::atomic::Ordering;
use std::sync::{Arc, OnceLock};

use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, POINT, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateBitmap, CreateDIBSection, DeleteObject, GetDC, ReleaseDC, BITMAPINFO, BITMAPINFOHEADER,
    DIB_RGB_COLORS, HGDIOBJ,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    RegisterHotKey, UnregisterHotKey, HOT_KEY_MODIFIERS,
};
use windows::Win32::UI::Shell::{
    Shell_NotifyIconW, NIM_ADD, NIM_DELETE, NIM_MODIFY, NIM_SETVERSION, NIF_ICON, NIF_MESSAGE,
    NIF_TIP, NOTIFYICONDATAW,
};
use windows::Win32::UI::WindowsAndMessaging::{
    AppendMenuW, CreateIconIndirect, CreatePopupMenu, CreateWindowExW, DefWindowProcW,
    DestroyIcon, DestroyMenu, DispatchMessageW, GetCursorPos, GetMessageW, KillTimer,
    PostQuitMessage, RegisterClassExW, RegisterWindowMessageW, SetForegroundWindow, SetTimer,
    TrackPopupMenu, TranslateMessage,
    HICON, ICONINFO, MSG, MF_GRAYED, MF_SEPARATOR, MF_STRING, TPM_RIGHTBUTTON, WNDCLASSEXW,
    WM_COMMAND, WM_DESTROY, WM_LBUTTONDBLCLK, WM_RBUTTONUP, WM_TIMER,
};

use crate::state::Shared;
use crate::status::op_state_name;

const CALLBACK_MSG: u32 = 0x8001; // WM_APP + 1
const TIMER_ID: usize = 1;
const ID_SETTINGS: usize = 1001;
const ID_TOGGLE: usize = 1002;
const ID_AUDIT: usize = 1003;
const ID_FOLDER: usize = 1004;
const ID_QUIT: usize = 1005;
const ID_SUSPEND: usize = 1006;
const HOTKEY_ID: i32 = 1;
const WM_HOTKEY_MSG: u32 = 0x0312;
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const WM_CONTEXTMENU_MSG: u32 = 0x007B;

struct Ctx {
    shared: Arc<Shared>,
    icon: HICON,
    state_key: String,
    /// Whether the shell currently holds our icon. False at
    /// cold logon until Explorer's notification area accepts
    /// the ADD; refresh_icon retries until it does.
    icon_added: bool,
    /// Configured hotkey spec currently registered (A3), if any.
    hotkey_str: Option<String>,
    hotkey_registered: bool,
}

// The tray icon handle is only touched while holding the Ctx
// mutex, from the tray thread's message handlers.
unsafe impl Send for Ctx {}
unsafe impl Sync for Ctx {}

static CTX: OnceLock<std::sync::Mutex<Ctx>> = OnceLock::new();

static TASKBAR_CREATED: OnceLock<u32> = OnceLock::new();

/// The Explorer "TaskbarCreated" broadcast, registered once.
/// Explorer sends it after (re)creating the taskbar; every tray
/// icon is dropped at that point and must be re-added.
fn taskbar_created_msg() -> u32 {
    *TASKBAR_CREATED.get_or_init(|| unsafe {
        RegisterWindowMessageW(windows::core::w!("TaskbarCreated"))
    })
}

fn ctx() -> std::sync::MutexGuard<'static, Ctx> {
    CTX.get().unwrap().lock().unwrap()
}

fn state_color(state: &str, serving: bool) -> (u8, u8, u8) {
    if !serving {
        (107, 114, 128) // stopped: gray
    } else {
        match state {
            "operating" => (59, 130, 246),
            "waiting" => (245, 158, 11),
            "cancelled" => (248, 113, 113),
            "suspended" => (168, 85, 247),
            _ => (34, 197, 94), // idle: green
        }
    }
}

fn state_label(state: &str, serving: bool) -> &'static str {
    let ja = crate::config::os_is_japanese();
    if !serving {
        if ja { "停止中" } else { "Stopped" }
    } else {
        match (state, ja) {
            ("operating", true) => "操作中",
            ("operating", false) => "Operating",
            ("waiting", true) => "許可待ち",
            ("waiting", false) => "Waiting for OK",
            ("cancelled", true) => "キャンセル済み",
            ("cancelled", false) => "Cancelled",
            ("suspended", true) => "一時停止中（操作者）",
            ("suspended", false) => "Suspended (operator)",
            (_, true) => "待機中",
            (_, false) => "Idle",
        }
    }
}

fn tip_text(state: &str, serving: bool, profile: &str, last: Option<&str>, holder: Option<&str>, setup_complete: bool) -> String {
    let ja = crate::config::os_is_japanese();
    let mut tip = if ja {
        format!(
            "AniMachina — {} ・ 権限: {}",
            state_label(state, serving),
            profile
        )
    } else {
        format!(
            "AniMachina — {} - Profile: {}",
            state_label(state, serving),
            profile
        )
    };
    if let Some(holder) = holder {
        if ja {
            tip.push_str(&format!(" ãƒ»åˆ¶å¾¡è€…: {holder}"));
        } else {
            tip.push_str(&format!(" - Controller: {holder}"));
        }
    }
    if let Some(last) = last {
        if ja {
            tip.push_str(&format!(" ・ 最終操作: {last}"));
        } else {
            tip.push_str(&format!(" - Last action: {last}"));
        }
    }
    if !setup_complete {
        if ja {
            tip.push_str(" ・ セットアップ未完了（設定を開く）");
        } else {
            tip.push_str(" - Setup incomplete (open Settings)");
        }
    }
    tip
}

const ICON_SIZE: usize = 32;

/// Distance from a point to a line segment, in pixels.
fn dist_to_segment(px: f32, py: f32, a: (f32, f32), b: (f32, f32)) -> f32 {
    let (vx, vy) = (b.0 - a.0, b.1 - a.1);
    let len2 = vx * vx + vy * vy;
    let t = if len2 == 0.0 {
        0.0
    } else {
        (((px - a.0) * vx + (py - a.1) * vy) / len2).clamp(0.0, 1.0)
    };
    let dx = px - (a.0 + t * vx);
    let dy = py - (a.1 + t * vy);
    (dx * dx + dy * dy).sqrt()
}

/// Render the tray icon as BGRA pixels: a filled disc in the state
/// color with a white "A" letterform, so the icon is recognizable
/// in the notification-area overflow instead of a plain dot.
fn render_icon_pixels(rgb: (u8, u8, u8)) -> Vec<u8> {
    const STROKE: f32 = 1.6;
    const A_PTS: [(f32, f32); 3] = [(8.0, 22.0), (16.0, 10.0), (24.0, 22.0)];
    const A_BAR: [(f32, f32); 2] = [(11.4, 17.0), (20.6, 17.0)];
    let s = ICON_SIZE;
    let mut px = vec![0u8; s * s * 4];
    for y in 0..s {
        for x in 0..s {
            let dx = x as f32 - 15.5;
            let dy = y as f32 - 15.5;
            let dist = (dx * dx + dy * dy).sqrt();
            let a = ((14.5 - dist).clamp(0.0, 1.0) * 255.0) as u8;
            let on_w = (0..A_PTS.len() - 1)
                .any(|i| dist_to_segment(x as f32, y as f32, A_PTS[i], A_PTS[i + 1]) <= STROKE)
                || dist_to_segment(x as f32, y as f32, A_BAR[0], A_BAR[1]) <= STROKE;
            let (r, g, b) = if on_w && a > 0 { (255, 255, 255) } else { rgb };
            let i = (y * s + x) * 4;
            px[i] = b;
            px[i + 1] = g;
            px[i + 2] = r;
            px[i + 3] = a;
        }
    }
    px
}

/// Build a 1bpp icon mask (1 = transparent) from per-pixel alpha,
/// rows bottom-up with each row padded to a 32-bit boundary, as
/// CreateIconIndirect expects for hbmMask.
fn render_mask_bytes(alpha: &[u8]) -> Vec<u8> {
    let s = ICON_SIZE;
    let row_bytes = (s + 31) / 32 * 4;
    let mut out = vec![0u8; row_bytes * s];
    for row in 0..s {
        let image_y = (s - 1) - row;
        for x in 0..s {
            if alpha[image_y * s + x] == 0 {
                out[row * row_bytes + x / 8] |= 0x80 >> (x % 8);
            }
        }
    }
    out
}

/// Render a filled-circle icon in the state color, with a white
/// "A" so animachina is findable in the notification area.
fn make_icon(rgb: (u8, u8, u8)) -> HICON {
    let s = ICON_SIZE as i32;
    let pixels = render_icon_pixels(rgb);
    let alpha: Vec<u8> = pixels.iter().skip(3).step_by(4).copied().collect();
    let mask_bytes = render_mask_bytes(&alpha);
    unsafe {
        let screen_dc = GetDC(None);
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: s,
                biHeight: -s,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let color = match CreateDIBSection(Some(screen_dc), &mut bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(b) if !bits.is_null() => b,
            _ => {
                tracing::error!("tray: color DIBSection creation failed");
                ReleaseDC(None, screen_dc);
                return HICON::default();
            }
        };
        std::ptr::copy_nonoverlapping(pixels.as_ptr(), bits as *mut u8, pixels.len());
        // The mask is a monochrome compatible bitmap built from
        // raw 1bpp rows (bottom-up, WORD-aligned). CreateBitmap
        // needs no color table, unlike a 1bpp DIBSection whose
        // BITMAPINFO would require two palette entries after the
        // header while windows-rs carries only one.
        let mask = CreateBitmap(s, s, 1, 1, Some(mask_bytes.as_ptr() as *const core::ffi::c_void));
        if mask.0.is_null() {
            tracing::error!("tray: mask CreateBitmap failed");
            let _ = DeleteObject(HGDIOBJ(color.0));
            ReleaseDC(None, screen_dc);
            return HICON::default();
        }
        let info = ICONINFO {
            fIcon: windows::core::BOOL(1),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: mask,
            hbmColor: color,
        };
        let icon = CreateIconIndirect(&info).unwrap_or_default();
        if icon.0.is_null() {
            tracing::error!("tray: CreateIconIndirect failed");
        }
        let _ = DeleteObject(HGDIOBJ(color.0));
        let _ = DeleteObject(HGDIOBJ(mask.0));
        ReleaseDC(None, screen_dc);
        icon
    }
}
fn notify_data(hwnd: HWND, icon: HICON, tip: &str) -> NOTIFYICONDATAW {
    let mut data = NOTIFYICONDATAW::default();
    data.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
    data.hWnd = hwnd;
    data.uID = 1;
    data.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
    data.uCallbackMessage = CALLBACK_MSG;
    data.hIcon = icon;
    for (i, u) in tip.encode_utf16().take(127).enumerate() {
        data.szTip[i] = u;
    }
    data
}

fn last_action_display(shared: &Shared) -> Option<String> {
    let guard = shared.last_action.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .as_ref()
        .map(|(n, at)| format!("{n} ({}s ago)", at.elapsed().as_secs()))
}

fn last_action_name(shared: &Shared) -> Option<String> {
    let guard = shared.last_action.lock().unwrap_or_else(|e| e.into_inner());
    guard.as_ref().map(|(n, _)| n.clone())
}

/// Parse a hotkey spec like "ctrl+alt+f8" into (Win32 modifier
/// bits, virtual-key code). Modifiers: ctrl/control, alt, shift,
/// win/meta. Keys: a-z, 0-9, f1-f24, and common named keys.
fn parse_hotkey(spec: &str) -> Option<(u32, u32)> {
    let mut mods: u32 = 0;
    let mut vk: Option<u32> = None;
    for part in spec.split('+') {
        let t = part.trim().to_ascii_lowercase();
        if t.is_empty() {
            return None;
        }
        match t.as_str() {
            "ctrl" | "control" => mods |= 0x0002,
            "alt" => mods |= 0x0001,
            "shift" => mods |= 0x0004,
            "win" | "meta" | "super" => mods |= 0x0008,
            _ => {
                if vk.is_some() {
                    return None;
                }
                vk = Some(key_vk(&t)?);
            }
        }
    }
    Some((mods, vk?))
}

fn key_vk(t: &str) -> Option<u32> {
    let bytes = t.as_bytes();
    if bytes.len() == 1 {
        let c = bytes[0];
        return match c {
            b'a'..=b'z' => Some((c - b'a' + 0x41) as u32),
            b'0'..=b'9' => Some((c - b'0' + 0x30) as u32),
            _ => None,
        };
    }
    if let Some(rest) = t.strip_prefix('f') {
        if let Ok(n) = rest.parse::<u32>() {
            if (1..=24).contains(&n) {
                return Some(0x70 + n - 1);
            }
        }
        return None;
    }
    Some(match t {
        "pause" | "break" => 0x13,
        "space" => 0x20,
        "enter" | "return" => 0x0D,
        "escape" | "esc" => 0x1B,
        "tab" => 0x09,
        "backspace" => 0x08,
        "insert" => 0x2D,
        "delete" | "del" => 0x2E,
        "home" => 0x24,
        "end" => 0x23,
        "pageup" => 0x21,
        "pagedown" => 0x22,
        "left" => 0x25,
        "up" => 0x26,
        "right" => 0x27,
        "down" => 0x28,
        "capslock" => 0x14,
        "numlock" => 0x90,
        "scrolllock" => 0x91,
        "printscreen" => 0x2C,
        _ => return None,
    })
}

/// Keep the tray window hotkey (A3) in sync with the config:
/// re-register when the configured spec changes, so hot-reloads
/// take effect without a restart. A failed registration is
/// remembered and not retried until the spec changes.
fn sync_hotkey(hwnd: HWND) {
    let want = {
        let c = ctx();
        let cfg = c.shared.config.read().unwrap_or_else(|e| e.into_inner());
        cfg.operator_hotkey.clone()
    };
    let want = want.trim().to_string();
    let current = { ctx().hotkey_str.clone() };
    if want.is_empty() {
        if current.is_some() {
            unsafe {
                let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
            }
            let mut c = ctx();
            c.hotkey_str = None;
            c.hotkey_registered = false;
        }
        return;
    }
    if current.as_deref() == Some(want.as_str()) {
        return;
    }
    unsafe {
        let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
    }
    match parse_hotkey(&want) {
        Some((mods, vk)) => {
            // MOD_NOREPEAT (0x4000): key-down repeats must not
            // toggle suspension repeatedly.
            let ok = unsafe {
                RegisterHotKey(Some(hwnd), HOTKEY_ID, HOT_KEY_MODIFIERS(mods | 0x4000), vk)
                    .is_ok()
            };
            {
                let mut c = ctx();
                c.hotkey_str = Some(want.clone());
                c.hotkey_registered = ok;
            }
            if ok {
                tracing::warn!("tray: suspend hotkey registered: {want}");
            } else {
                tracing::error!("tray: RegisterHotKey failed for '{want}' (already in use by another app?)");
            }
        }
        None => {
            tracing::error!("tray: invalid operator_hotkey '{want}' in config; hotkey disabled");
            let mut c = ctx();
            c.hotkey_str = Some(want.clone());
            c.hotkey_registered = false;
        }
    }
}

/// The next Shell_NotifyIcon operation for the current state:
/// ADD until the shell holds the icon, MODIFY only after that.
/// A failed ADD (notification area not ready at logon) or a
/// failed MODIFY (Explorer restarted and dropped the icon)
/// flips the state back to ADD on the next refresh, and
/// TaskbarCreated does the same immediately.
#[derive(Debug, PartialEq, Eq)]
enum IconOp {
    Add,
    Modify,
}

fn icon_op(added: bool) -> IconOp {
    if added {
        IconOp::Modify
    } else {
        IconOp::Add
    }
}

fn refresh_icon(hwnd: HWND) {
    sync_hotkey(hwnd);
    let (key, icon, tip, added) = {
        let c = ctx();
        let serving = c.shared.control.running.load(Ordering::Relaxed);
        let state = op_state_name(&c.shared);
        let profile = c.shared.config.read().unwrap().profile.as_str().to_string();
        let setup_complete = c.shared.config.read().unwrap().setup_complete();
        let last = last_action_display(&c.shared);
        let holder = {
            let expiry = std::time::Duration::from_secs(
                c.shared.config.read().unwrap().control_idle_s.max(1),
            );
            c.shared
                .control_holder(expiry)
                .map(|(_, l, _)| l)
        };
        let key = format!(
            "{serving}|{state}|{profile}|{}|{}|{setup_complete}",
            last_action_name(&c.shared).unwrap_or_default(),
            holder.as_deref().unwrap_or("")
        );
        if key == c.state_key && c.icon_added {
            return;
        }
        let added = c.icon_added;
        let icon = make_icon(state_color(state, serving));
        let tip = tip_text(state, serving, &profile, last.as_deref(), holder.as_deref(), setup_complete);
        (key, icon, tip, added)
    };
    let data = notify_data(hwnd, icon, &tip);
    unsafe {
        match icon_op(added) {
            IconOp::Add => {
                let ok = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
                if ok {
                    let mut vdata = notify_data(hwnd, icon, &tip);
                    vdata.Anonymous.uVersion = 4; // NOTIFYICON_VERSION_4
                    let _ = Shell_NotifyIconW(NIM_SETVERSION, &vdata);
                    tracing::warn!("tray: icon added after retry");
                    ctx().icon_added = true;
                } else if Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                    // ADD refused because the shell already holds
                    // this icon (duplicate add attempt): the probe
                    // MODIFY both detects that and refreshes it.
                    ctx().icon_added = true;
                } else {
                    tracing::error!("tray: Shell_NotifyIconW(NIM_ADD) failed; will retry");
                    ctx().icon_added = false;
                }
            }
            IconOp::Modify => {
                if !Shell_NotifyIconW(NIM_MODIFY, &data).as_bool() {
                    // The shell dropped the icon (Explorer
                    // restart) or never held it: re-add next tick.
                    tracing::error!("tray: Shell_NotifyIconW(NIM_MODIFY) failed; will re-add");
                    ctx().icon_added = false;
                }
            }
        }
    }
    let mut c = ctx();
    let old = std::mem::replace(&mut c.icon, icon);
    c.state_key = key;
    if !old.0.is_null() {
        unsafe {
            let _ = DestroyIcon(old);
        }
    }
}

pub fn launch_settings() {
    if let Ok(exe) = std::env::current_exe() {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new(exe)
            .arg("settings")
            .creation_flags(CREATE_NO_WINDOW)
            .spawn();
    }
}

fn show_menu(hwnd: HWND) {
    unsafe {
        let menu = match CreatePopupMenu() {
            Ok(m) => m,
            Err(_) => return,
        };
        let running = ctx().shared.control.running.load(Ordering::Relaxed);
        let item = |id: usize, text: &str| {
            let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let _ = AppendMenuW(
                menu,
                MF_STRING,
                id,
                windows::core::PCWSTR::from_raw(wide.as_ptr()),
            );
        };
        let ja = crate::config::os_is_japanese();
        item(ID_SETTINGS, if ja { "設定を開く…" } else { "Open settings…" });
        item(
            ID_TOGGLE,
            match (running, ja) {
                (true, true) => "サーバーを停止",
                (true, false) => "Stop server",
                (false, true) => "サーバーを開始",
                (false, false) => "Start server",
            },
        );
        let suspended = ctx().shared.control.suspended.load(Ordering::Relaxed);
        item(
            ID_SUSPEND,
            match (suspended, ja) {
                (true, true) => "入力を再開",
                (true, false) => "Resume input",
                (false, true) => "入力を一時停止",
                (false, false) => "Suspend input",
            },
        );
        if let Some(last) = last_action_display(&ctx().shared) {
            let text = if ja {
                format!("最終操作: {last}")
            } else {
                format!("Last action: {last}")
            };
            let wide: Vec<u16> = text.encode_utf16().chain([0]).collect();
            let _ = AppendMenuW(
                menu,
                MF_STRING | MF_GRAYED,
                0,
                windows::core::PCWSTR::from_raw(wide.as_ptr()),
            );
        }
        item(ID_AUDIT, if ja { "監査ログを開く" } else { "Open audit log" });
        item(ID_FOLDER, if ja { "設定フォルダを開く" } else { "Open config folder" });
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, windows::core::PCWSTR::null());
        item(ID_QUIT, if ja { "終了" } else { "Quit" });
        let _ = SetForegroundWindow(hwnd);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        let _ = TrackPopupMenu(menu, TPM_RIGHTBUTTON, pt.x, pt.y, None, hwnd, None);
        let _ = DestroyMenu(menu);
    }
}

fn on_command(hwnd: HWND, id: usize) {
    match id {
        ID_SETTINGS => launch_settings(),
        ID_TOGGLE => {
            let c = ctx();
            let want = c.shared.control.desired.load(Ordering::Relaxed);
            c.shared.control.desired.store(!want, Ordering::Relaxed);
        }
        ID_SUSPEND => {
            let c = ctx();
            let was = c.shared.control.suspended.fetch_xor(true, Ordering::Relaxed);
            if !was {
                // Suspending is an operator stop: end any live
                // operation so overlay/preview hide with it.
                c.shared.end_operation_any(crate::state::OpEndReason::OperatorSuspend);
            }
            tracing::warn!("tray: agent input {} by operator (menu)", if was { "resumed" } else { "suspended" });
        }
        ID_AUDIT => {
            let path = ctx().shared.audit_path.clone();
            if let Some(parent) = path.parent() {
                let _ = std::fs::create_dir_all(parent);
            }
            if !path.exists() {
                let _ = std::fs::write(&path, "");
            }
            let _ = std::process::Command::new("notepad.exe").arg(&path).spawn();
        }
        ID_FOLDER => {
            let dir = crate::config::data_dir();
            let _ = std::fs::create_dir_all(&dir);
            let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
        }
        ID_QUIT => {
            // process::exit skips the message loop's exit path, so
            // remove the icon here — otherwise a ghost icon stays
            // in the notification area.
            let data = notify_data(hwnd, HICON::default(), "");
            unsafe {
                let _ = Shell_NotifyIconW(NIM_DELETE, &data);
            }
            std::process::exit(0);
        }
        _ => {}
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    match msg {
        WM_TIMER => {
            refresh_icon(hwnd);
            LRESULT(0)
        }
        x if x != 0 && x == taskbar_created_msg() => {
            // Explorer (re)created the taskbar: every tray icon
            // was dropped with the old shell. Force a re-add
            // even if nothing else about the icon changed.
            {
                let mut c = ctx();
                c.icon_added = false;
                c.state_key.clear();
            }
            refresh_icon(hwnd);
            LRESULT(0)
        }
        x if x == CALLBACK_MSG => {
            // NOTIFYICON_VERSION_4 packs the event in the low word
            // of lparam and the icon id in the high word.
            let event = lparam.0 as u32 & 0xFFFF;
            match event {
                WM_RBUTTONUP | WM_CONTEXTMENU_MSG => show_menu(hwnd),
                WM_LBUTTONDBLCLK => launch_settings(),
                _ => {}
            }
            LRESULT(0)
        }
        x if x == WM_HOTKEY_MSG => {
            if wparam.0 as i32 == HOTKEY_ID {
                let c = ctx();
                let was = c.shared.control.suspended.fetch_xor(true, Ordering::Relaxed);
                if !was {
                    c.shared.end_operation_any(crate::state::OpEndReason::OperatorSuspend);
                }
                tracing::warn!("tray: agent input {} by operator (hotkey)", if was { "resumed" } else { "suspended" });
            }
            LRESULT(0)
        }
        WM_COMMAND => {
            on_command(hwnd, wparam.0 & 0xFFFF);
            LRESULT(0)
        }
        WM_DESTROY => {
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn spawn(shared: Arc<Shared>) {
    let _ = CTX.set(std::sync::Mutex::new(Ctx {
        shared,
        icon: HICON::default(),
        state_key: String::new(),
        icon_added: false,
        hotkey_str: None,
        hotkey_registered: false,
    }));
    std::thread::spawn(move || unsafe {
        let hinst = match GetModuleHandleW(None) {
            Ok(m) => HINSTANCE(m.0),
            Err(e) => { tracing::error!("tray: GetModuleHandleW failed: {e}"); return; },
        };
        let class_name = windows::core::w!("AniMachinaTray");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        let hwnd = match CreateWindowExW(
            Default::default(),
            class_name,
            windows::core::w!("animachina"),
            Default::default(),
            0,
            0,
            0,
            0,
            None,
            None,
            Some(hinst),
            None,
        ) {
            Ok(h) => h,
            Err(e) => { tracing::error!("tray: CreateWindowExW failed: {e}"); return; },
        };
        // Initial icon.
        let (icon, tip) = {
            let c = ctx();
            let serving = c.shared.control.running.load(Ordering::Relaxed);
            let state = op_state_name(&c.shared);
            let profile = c.shared.config.read().unwrap().profile.as_str().to_string();
            let setup_complete = c.shared.config.read().unwrap().setup_complete();
            let icon = make_icon(state_color(state, serving));
            let holder = {
                let expiry = std::time::Duration::from_secs(
                    c.shared.config.read().unwrap().control_idle_s.max(1),
                );
                c.shared
                    .control_holder(expiry)
                    .map(|(_, l, _)| l)
            };
            let tip = tip_text(
                state,
                serving,
                &profile,
                last_action_display(&c.shared).as_deref(),
                holder.as_deref(),
                setup_complete,
            );
            (icon, tip)
        };
        {
            let mut c = ctx();
            c.icon = icon;
        }
        let data = notify_data(hwnd, icon, &tip);
        let added = Shell_NotifyIconW(NIM_ADD, &data).as_bool();
        if added {
            // Version 4 behavior (event packed in the low word of
            // lparam), matching the modern notification area.
            let mut vdata = notify_data(hwnd, icon, &tip);
            vdata.Anonymous.uVersion = 4; // NOTIFYICON_VERSION_4
            let _ = Shell_NotifyIconW(NIM_SETVERSION, &vdata);
            ctx().icon_added = true;
        } else {
            // Explorer's notification area may not exist yet at
            // cold logon. refresh_icon retries the ADD on its
            // timer and on TaskbarCreated, so the miss self-heals
            // instead of leaving the tray without an icon (and
            // without its Stop/Start control) for the session.
            tracing::error!("tray: Shell_NotifyIconW(NIM_ADD) failed; will retry");
        }
        let _ = SetTimer(Some(hwnd), TIMER_ID, 500, None);
        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        let _ = KillTimer(Some(hwnd), TIMER_ID);
        let data = notify_data(hwnd, HICON::default(), "");
        let _ = Shell_NotifyIconW(NIM_DELETE, &data);
    });
}


#[cfg(test)]
mod tests {
    use super::*;

    fn px(p: &[u8], x: usize, y: usize) -> [u8; 4] {
        let i = (y * ICON_SIZE + x) * 4;
        [p[i], p[i + 1], p[i + 2], p[i + 3]]
    }

    #[test]
    fn icon_op_adds_until_shell_accepts() {
        // Cold logon: the first ADD can fail because Explorer's
        // notification area is not ready yet. The state must
        // keep retrying ADD, never settle into MODIFY-only.
        assert_eq!(icon_op(false), IconOp::Add);
        assert_eq!(icon_op(true), IconOp::Modify);
    }

    #[test]
    fn corners_are_transparent() {
        let p = render_icon_pixels((34, 197, 94));
        assert_eq!(px(&p, 0, 0)[3], 0);
        assert_eq!(px(&p, 31, 31)[3], 0);
    }

    #[test]
    fn disc_uses_state_color_in_bgra_order() {
        let p = render_icon_pixels((34, 197, 94));
        // (4, 16) is inside the disc and away from the A strokes.
        assert_eq!(px(&p, 4, 16), [94, 197, 34, 255]);
    }

    #[test]
    fn a_letter_is_white_over_disc() {
        let p = render_icon_pixels((34, 197, 94));
        // Apex of the A, and its bottom-left foot.
        assert_eq!(px(&p, 16, 10), [255, 255, 255, 255]);
        assert_eq!(px(&p, 8, 22), [255, 255, 255, 255]);
    }

    #[test]
    fn mask_marks_outside_transparent_and_inside_opaque() {
        let p = render_icon_pixels((34, 197, 94));
        let alpha: Vec<u8> = p.iter().skip(3).step_by(4).copied().collect();
        let mask = render_mask_bytes(&alpha);
        assert_eq!(mask.len(), 128);
        // Stored row 0 is image row 31 (bottom): x=0 is outside.
        assert_ne!(mask[0] & 0x80, 0);
        // Image row 16 is stored row 15; x=16 is inside the disc.
        assert_eq!(mask[15 * 4 + 2] & 0x80, 0);
    }
}

#[cfg(test)]
mod hotkey_tests {
    use super::*;

    #[test]
    fn parse_hotkey_cases() {
        assert_eq!(parse_hotkey("ctrl+alt+f8"), Some((0x0003, 0x77)));
        assert_eq!(parse_hotkey("CTRL + SHIFT + a"), Some((0x0006, 0x41)));
        assert_eq!(parse_hotkey("win+9"), Some((0x0008, 0x39)));
        assert_eq!(parse_hotkey("f12"), Some((0, 0x7B)));
        assert_eq!(parse_hotkey("alt+delete"), Some((0x0001, 0x2E)));
        assert_eq!(parse_hotkey(""), None);
        assert_eq!(parse_hotkey("ctrl+"), None);
        assert_eq!(parse_hotkey("ctrl+alt"), None);
        assert_eq!(parse_hotkey("ctrl+alt+f8+x"), None);
        assert_eq!(parse_hotkey("meta+scrolllock"), Some((0x0008, 0x91)));
    }
}
