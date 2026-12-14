//! Operation overlay: a click-through, always-on-top layered window
//! showing a colored glow frame around each active display. The
//! frame is the whole indicator (Addendum 2 A6 amendment): there is
//! no toast or banner, and no toast text settings anywhere. ESC is
//! a real cancel: this thread watches it with GetAsyncKeyState,
//! flips the shared state to cancelled (the frame tints red for a
//! short flash), and action tools refuse until operation_begin
//! re-arms. F9 arms a waiting operation.
//!
//! Rendering is fully software-side: the glow is a per-pixel
//! function of the distance to the nearest screen edge. The buffer
//! is straight-alpha RGBA; it is premultiplied only when presented
//! through UpdateLayeredWindow. A preview PNG of each mode is
//! saved under %TEMP%\winmuse\. The controlling session is named
//! in tray text, never on screen.

use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, CreateSolidBrush, DeleteDC,
    DeleteObject, GetDC, ReleaseDC, SelectObject, SetBkMode, SetTextColor, BITMAPINFO,
    BITMAPINFOHEADER, BLENDFUNCTION, DIB_RGB_COLORS, HDC, HGDIOBJ, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, DestroyWindow, IsWindowVisible, PeekMessageW, RegisterClassExW,
    SetWindowPos, SetWindowTextW, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    HWND_TOPMOST, MSG, PM_REMOVE, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WNDCLASSEXW, WM_CTLCOLORSTATIC, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP, WS_VISIBLE,
};

use crate::state::{OverlayMode, Shared};

const VK_ESCAPE: i32 = 0x1B;
const VK_F9: i32 = 0x78;

pub fn spawn(shared: Arc<Shared>) {
    std::thread::spawn(move || run(shared));
}

fn lock_op(shared: &Shared) -> std::sync::MutexGuard<'_, crate::state::OpState> {
    shared.op.lock().unwrap_or_else(|e| e.into_inner())
}

fn read_cfg(shared: &Shared) -> std::sync::RwLockReadGuard<'_, crate::config::Config> {
    shared.config.read().unwrap_or_else(|e| e.into_inner())
}

fn frame_color(mode: OverlayMode) -> (u8, u8, u8) {
    match mode {
        OverlayMode::Active => (59, 130, 246),
        OverlayMode::Waiting => (245, 158, 11),
        OverlayMode::Cancelled => (248, 113, 113),
    }
}

/// Render the full-screen overlay bitmap (straight RGBA) for a mode,
/// and save a preview PNG under %TEMP%\winmuse\.
fn render_bitmap(mode: OverlayMode, w: i32, h: i32) -> Vec<u8> {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let (fr, fg, fb) = frame_color(mode);

    // --- glow frame: alpha falls off with distance from the edge ---
    for y in 0..h {
        for x in 0..w {
            let d = x.min(y).min(w - 1 - x).min(h - 1 - y) as f32;
            let mut a = if d < 78.0 {
                206.0 * (1.0 - d / 78.0).powf(1.7)
            } else {
                0.0
            };
            if (2.0..=4.0).contains(&d) {
                a = a.max(190.0); // crisp inner edge line
            }
            if a >= 1.0 {
                let i = ((y * w + x) * 4) as usize;
                buf[i] = fr;
                buf[i + 1] = fg;
                buf[i + 2] = fb;
                buf[i + 3] = a.round() as u8;
            }
        }
    }

    // preview copy for the owner / for muse to show what it looks like
    let dir = std::env::temp_dir().join("winmuse");
    if std::fs::create_dir_all(&dir).is_ok() {
        if let Some(img) = image::RgbaImage::from_raw(w as u32, h as u32, buf.clone()) {
            let _ = img.save(dir.join(format!("cu-overlay-preview-{}.png", mode.as_str())));
        }
    }
    buf
}

/// Push an RGBA bitmap into the layered window (premultiplied BGRA).
fn present(hwnd: HWND, rgba: &[u8], w: i32, h: i32, x: i32, y: i32) -> bool {
    let mut bgra = vec![0u8; rgba.len()];
    for (i, px) in rgba.chunks_exact(4).enumerate() {
        let a = px[3] as u32;
        bgra[i * 4] = (px[2] as u32 * a / 255) as u8;
        bgra[i * 4 + 1] = (px[1] as u32 * a / 255) as u8;
        bgra[i * 4 + 2] = (px[0] as u32 * a / 255) as u8;
        bgra[i * 4 + 3] = px[3];
    }
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = match CreateDIBSection(Some(screen_dc), &mut bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
            Ok(d) => d,
            Err(_) => {
                let _ = DeleteDC(mem_dc);
                ReleaseDC(None, screen_dc);
                return false;
            }
        };
        std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
        let old = SelectObject(mem_dc, HGDIOBJ(dib.0));
        let blend = BLENDFUNCTION {
            BlendOp: 0, // AC_SRC_OVER
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: 1, // AC_SRC_ALPHA
        };
        let ok = UpdateLayeredWindow(
            hwnd,
            Some(screen_dc),
            Some(&POINT { x, y }),
            Some(&SIZE { cx: w, cy: h }),
            Some(mem_dc),
            Some(&POINT { x: 0, y: 0 }),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )
        .is_ok();
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        ok
    }
}

unsafe extern "system" fn wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    DefWindowProcW(hwnd, msg, wparam, lparam)
}

/// Window proc for the operating popup: its static text
/// children draw white on the popup's dark background.
unsafe extern "system" fn popup_wndproc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    if msg == WM_CTLCOLORSTATIC {
        static BRUSH: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        let mut brush = BRUSH.load(std::sync::atomic::Ordering::Relaxed);
        if brush == 0 {
            brush = CreateSolidBrush(COLORREF(0x202020)).0 as usize;
            BRUSH.store(brush, std::sync::atomic::Ordering::Relaxed);
        }
        let dc = HDC(wparam.0 as *mut _);
        let _ = SetBkMode(dc, TRANSPARENT);
        let _ = SetTextColor(dc, COLORREF(0xFFFFFF));
        return LRESULT(brush as isize);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}


/// Render a configured hotkey chord for display ("ctrl+alt+f8"
/// -> "Ctrl+Alt+F8"); empty stays empty.
fn format_hotkey_display(hk: &str) -> String {
    hk.split('+')
        .map(|p| {
            let p = p.trim();
            let mut c = p.chars();
            match c.next() {
                Some(f) => f.to_uppercase().collect::<String>() + c.as_str(),
                None => String::new(),
            }
        })
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>()
        .join("+")
}

fn run(shared: Arc<Shared>) {
    let hinst = unsafe {
        match GetModuleHandleW(None) {
            Ok(m) => HINSTANCE(m.0),
            Err(_) => return,
        }
    };
    let class_name = windows::core::w!("WinmuseOverlay");
    unsafe {
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
    }
    struct OvWin {
        hwnd: HWND,
        device: String,
        left: i32,
        top: i32,
        w: i32,
        h: i32,
        visible: bool,
        shown: Option<OverlayMode>,
    }
    let exstyle = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_NOACTIVATE
        | WS_EX_TOOLWINDOW;
    let mut wins: Vec<OvWin> = Vec::new();
    let mut bitmaps: Vec<((OverlayMode, i32, i32), Vec<u8>)> = Vec::new();
    let mut esc_was_down = false;
    let mut f9_was_down = false;
    // Operating popup: a small no-activate toolwindow shown
    // while an operation runs, naming the controlling
    // session. Static children carry the text.
    let (popup, popup_title, popup_detail) = unsafe {
        let wc2 = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_wndproc),
            hInstance: hinst,
            lpszClassName: windows::core::w!("WinmuseOperatingPopup"),
            hbrBackground: CreateSolidBrush(COLORREF(0x202020)),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc2);
        let exstyle_pop =
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT;
        let ph = CreateWindowExW(
            exstyle_pop,
            windows::core::w!("WinmuseOperatingPopup"),
            windows::core::w!("winmuse operating"),
            WS_POPUP,
            0,
            0,
            340,
            64,
            None,
            None,
            Some(hinst),
            None,
        );
        match ph {
            Ok(ph) => {
                let th = CreateWindowExW(
                    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                    windows::core::w!("Static"),
                    windows::core::w!(""),
                    WS_CHILD | WS_VISIBLE,
                    8,
                    6,
                    324,
                    22,
                    Some(ph),
                    None,
                    Some(hinst),
                    None,
                );
                let dh = CreateWindowExW(
                    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                    windows::core::w!("Static"),
                    windows::core::w!(""),
                    WS_CHILD | WS_VISIBLE,
                    8,
                    32,
                    324,
                    22,
                    Some(ph),
                    None,
                    Some(hinst),
                    None,
                );
                (Some(ph), th.ok(), dh.ok())
            }
            Err(_) => (None, None, None),
        }
    };
    let (banner, banner_text) = unsafe {
        let wc3 = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_wndproc),
            hInstance: hinst,
            lpszClassName: windows::core::w!("WinmuseHintBanner"),
            hbrBackground: CreateSolidBrush(COLORREF(0x202020)),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc3);
        let exstyle_ban =
            WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT;
        let bh = CreateWindowExW(
            exstyle_ban,
            windows::core::w!("WinmuseHintBanner"),
            windows::core::w!("winmuse hint"),
            WS_POPUP,
            0,
            0,
            680,
            38,
            None,
            None,
            Some(hinst),
            None,
        );
        match bh {
            Ok(bh) => {
                let bt = CreateWindowExW(
                    windows::Win32::UI::WindowsAndMessaging::WINDOW_EX_STYLE(0),
                    windows::core::w!("Static"),
                    windows::core::w!(""),
                    WS_CHILD
                        | WS_VISIBLE
                        | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(0x1),
                    8,
                    8,
                    664,
                    22,
                    Some(bh),
                    None,
                    Some(hinst),
                    None,
                );
                (Some(bh), bt.ok())
            }
            Err(_) => (None, None),
        }
    };
    let mut banner_visible = false;
    let mut banner_text_cache = String::new();
    let mut banner_pos_cache: (i32, i32, i32) = (i32::MIN, i32::MIN, 0);
    let mut popup_visible = false;
    let mut popup_label_cache = String::new();
    let mut popup_detail_cache = String::new();
    loop {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let now = Instant::now();

        // --- ESC cancel (only while an operation is running) ---
        let ks = unsafe { GetAsyncKeyState(VK_ESCAPE) } as u16;
        let esc_down = ks & 0x8000 != 0;
        let esc_hit = esc_down || ks & 0x0001 != 0;
        // --- F9 arm (only while operation_begin waits for consent) ---
        let ks9 = unsafe { GetAsyncKeyState(VK_F9) } as u16;
        let f9_down = ks9 & 0x8000 != 0;
        let f9_hit = f9_down || ks9 & 0x0001 != 0;
        {
            let mut op = lock_op(&shared);
            if f9_hit && !f9_was_down && op.awaiting_arm {
                op.armed = true;
                op.awaiting_arm = false;
                op.active = true;
                op.last_call = Some(now);
            }
            if esc_hit && !esc_was_down && (op.active || op.awaiting_arm) && !op.cancelled {
                op.cancelled = true;
                op.awaiting_arm = false;
                op.armed = false;
                op.flash_until = Some(now + Duration::from_millis(1800));
            }
            // Idle/session auto-off is owned by the server watchdog
            // (state::reap_operation_at), not this UI thread.
        }
        f9_was_down = f9_down || f9_hit;
        esc_was_down = esc_down || esc_hit;

        let popup_on = read_cfg(&shared).operating_popup_enabled;
        // Prompt 12 glow policy: overlay_enabled=false wins in
        // every mode; overlay_mode=off never shows; "always" is
        // the legacy any-operation glow; "input_only" (default)
        // shows only while physical input is being delivered
        // (plus the brief red ESC flash that ends such an
        // operation). glow_intent ignores the capture suspend so
        // the hint banner still renders inside screenshots taken
        // during input; the frame itself stays suspend-hidden.
        let (want, glow_intent, banner_on) = {
            // Read config values BEFORE taking the op lock and
            // drop the guard at the semicolon: holding op while
            // taking config inverts the config -> op lock order
            // used elsewhere and can deadlock with the watcher.
            let (overlay_on, mode_str, banner_cfg) = {
                let c = read_cfg(&shared);
                (c.overlay_enabled, c.overlay_mode.clone(), c.input_hint_banner)
            };
            let op = lock_op(&shared);
            let flash = op.flash_until.map_or(false, |f| now < f);
            let base = if flash {
                Some(OverlayMode::Cancelled)
            } else if op.awaiting_arm {
                Some(OverlayMode::Waiting)
            } else if op.active && !op.cancelled {
                Some(OverlayMode::Active)
            } else {
                None
            };
            if !overlay_on || mode_str == "off" {
                (None, false, banner_cfg)
            } else if mode_str == "always" {
                let intent = base.is_some();
                (
                    if op.suspend > 0 { None } else { base },
                    intent,
                    banner_cfg,
                )
            } else {
                // input_only (and any unknown value read live).
                let intent = flash || op.input_active;
                let frame = if flash {
                    Some(OverlayMode::Cancelled)
                } else if op.input_active {
                    Some(OverlayMode::Active)
                } else {
                    None
                };
                (
                    if op.suspend > 0 { None } else { frame },
                    intent,
                    banner_cfg,
                )
            }
        };

        // Sync overlay windows to the live monitor layout (A6):
        // one layered window per enumerated display, created and
        // destroyed as displays come and go, never taking focus.
        let mons = crate::monitors::list_monitors();
        let mut kept: Vec<OvWin> = Vec::new();
        for win in wins.drain(..) {
            let alive = mons.iter().any(|m| {
                m.device_name == win.device
                    && m.left == win.left
                    && m.top == win.top
                    && m.width == win.w
                    && m.height == win.h
            });
            if alive {
                kept.push(win);
            } else {
                unsafe {
                    let _ = DestroyWindow(win.hwnd);
                }
            }
        }
        wins = kept;
        for m in &mons {
            if wins.iter().any(|w| w.device == m.device_name) {
                continue;
            }
            let hwnd = unsafe {
                match CreateWindowExW(
                    exstyle,
                    class_name,
                    windows::core::w!(""),
                    WS_POPUP,
                    m.left,
                    m.top,
                    m.width,
                    m.height,
                    None,
                    None,
                    Some(hinst),
                    None,
                ) {
                    Ok(h) => h,
                    Err(_) => continue,
                }
            };
            unsafe {
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), m.left, m.top, m.width, m.height, SWP_NOACTIVATE);
            }
            wins.push(OvWin {
                hwnd,
                device: m.device_name.clone(),
                left: m.left,
                top: m.top,
                w: m.width,
                h: m.height,
                visible: false,
                shown: None,
            });
        }

        for win in &mut wins {
            match want {
                None => {
                    let shown_now = unsafe { IsWindowVisible(win.hwnd).as_bool() };
                    if win.visible || shown_now {
                        unsafe {
                            let _ = ShowWindow(win.hwnd, SW_HIDE);
                        }
                        win.visible = false;
                        win.shown = None;
                    }
                }
                Some(mode) => {
                    let key = (mode, win.w, win.h);
                    let need = !win.visible
                        || win.shown != Some(mode)
                        || !unsafe { IsWindowVisible(win.hwnd).as_bool() }
                        || !bitmaps.iter().any(|(k, _)| *k == key);
                    if need {
                        if !bitmaps.iter().any(|(k, _)| *k == key) {
                            let bmp = render_bitmap(mode, win.w, win.h);
                            bitmaps.push((key, bmp));
                        }
                        let bmp = &bitmaps.iter().find(|(k, _)| *k == key).unwrap().1;
                        if present(win.hwnd, bmp, win.w, win.h, win.left, win.top) {
                            unsafe {
                                let _ = ShowWindow(win.hwnd, SW_SHOWNOACTIVATE);
                            }
                            win.visible = true;
                            win.shown = Some(mode);
                        }
                    }
                }
            }
        }
        {
            let primary_dev = mons.iter().find(|m| m.primary).map(|m| m.device_name.clone());
            let mut op = lock_op(&shared);
            let any_visible = wins.iter().any(|w| w.visible);
            op.visible = any_visible;
            op.shown_mode = if any_visible { want } else { None };
            op.hwnd = wins
                .iter()
                .find(|w| Some(&w.device) == primary_dev.as_ref())
                .or_else(|| wins.first())
                .map(|w| w.hwnd.0 as isize)
                .unwrap_or(0);
        }
        // Operating popup sync: shown while an operation
        // runs (any mode), naming the controlling session.
        if let (Some(ph), Some(th), Some(dh)) = (popup, popup_title, popup_detail) {
            let show = want.is_some() && popup_on;
            if show {
                let (label, detail) = {
                    let op = lock_op(&shared);
                    let label = if op.label.trim().is_empty() {
                        match want.unwrap() {
                            OverlayMode::Active => "Operating".to_string(),
                            OverlayMode::Waiting => "Waiting for F9".to_string(),
                            OverlayMode::Cancelled => "Cancelled".to_string(),
                        }
                    } else {
                        op.label.clone()
                    };
                    let detail = match want.unwrap() {
                        OverlayMode::Active => "ESC to cancel".to_string(),
                        OverlayMode::Waiting => "F9 to arm".to_string(),
                        OverlayMode::Cancelled => "Cancelled".to_string(),
                    };
                    (label, detail)
                };
                if label != popup_label_cache {
                    let wide: Vec<u16> =
                        label.encode_utf16().chain(std::iter::once(0)).collect();
                    unsafe {
                        let _ = SetWindowTextW(th, windows::core::PCWSTR(wide.as_ptr()));
                    }
                    popup_label_cache = label;
                }
                if detail != popup_detail_cache {
                    let wide: Vec<u16> =
                        detail.encode_utf16().chain(std::iter::once(0)).collect();
                    unsafe {
                        let _ = SetWindowTextW(dh, windows::core::PCWSTR(wide.as_ptr()));
                    }
                    popup_detail_cache = detail;
                }
                if !popup_visible {
                    let primary = mons.iter().find(|m| m.primary).or_else(|| mons.first());
                    if let Some(m) = primary {
                        let x = m.right() - 348;
                        let y = m.top + 8;
                        unsafe {
                            let _ = SetWindowPos(
                                ph,
                                Some(HWND_TOPMOST),
                                x,
                                y,
                                340,
                                64,
                                SWP_NOACTIVATE,
                            );
                            let _ = ShowWindow(ph, SW_SHOWNOACTIVATE);
                        }
                    }
                    popup_visible = true;
                }
            } else if popup_visible {
                unsafe {
                    let _ = ShowWindow(ph, SW_HIDE);
                }
                popup_visible = false;
            }
        }
        // Hint banner sync (Prompt 12): one click-through banner
        // at the top-centre of the primary screen, shown exactly
        // while the glow intent holds (and the toggle is on).
        // Re-centres whenever the primary geometry changes.
        let want_banner = glow_intent && banner_on;
        if let (Some(bh), Some(bt)) = (banner, banner_text) {
            if want_banner {
                let hk = read_cfg(&shared).operator_hotkey.clone();
                let hk_disp = format_hotkey_display(&hk);
                let text = if hk_disp.is_empty() {
                    "winmuse is using your mouse & keyboard \u{2014} Press ESC to cancel".to_string()
                } else {
                    format!(
                        "winmuse is using your mouse & keyboard \u{2014} Press ESC to cancel \u{2022} {hk_disp} to pause"
                    )
                };
                if text != banner_text_cache {
                    let wide: Vec<u16> =
                        text.encode_utf16().chain(std::iter::once(0)).collect();
                    unsafe {
                        let _ = SetWindowTextW(bt, windows::core::PCWSTR(wide.as_ptr()));
                    }
                    banner_text_cache = text;
                }
                if let Some(m) = mons.iter().find(|m| m.primary).or_else(|| mons.first()) {
                    let bw = (m.width - 16).min(680).max(200);
                    let x = m.left + (m.width - bw) / 2;
                    let y = m.top + 8;
                    if (x, y, bw) != banner_pos_cache {
                        unsafe {
                            let _ = SetWindowPos(
                                bh,
                                Some(HWND_TOPMOST),
                                x,
                                y,
                                bw,
                                38,
                                SWP_NOACTIVATE,
                            );
                        }
                        banner_pos_cache = (x, y, bw);
                    }
                }
                if !banner_visible {
                    unsafe {
                        let _ = ShowWindow(bh, SW_SHOWNOACTIVATE);
                    }
                    banner_visible = true;
                }
            } else if banner_visible {
                unsafe {
                    let _ = ShowWindow(bh, SW_HIDE);
                }
                banner_visible = false;
            }
        }
        {
            let mut op = lock_op(&shared);
            op.hint_banner_visible = banner_visible;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_only_corners_lit_center_clear() {
        // A6 amendment: the frame is the whole indicator. Edge
        // pixels are lit in the mode colour; the centre (where a
        // toast used to sit) stays fully transparent.
        let buf = render_bitmap(OverlayMode::Active, 400, 300);
        let px = |x: usize, y: usize| {
            let i = (y * 400 + x) * 4;
            [buf[i], buf[i + 1], buf[i + 2], buf[i + 3]]
        };
        assert!(px(0, 0)[3] > 0, "corner must be lit");
        assert_eq!(px(200, 150), [0, 0, 0, 0], "centre must stay clear");
        let cancelled = render_bitmap(OverlayMode::Cancelled, 64, 48);
        assert!(
            cancelled[0] > cancelled[1] && cancelled[0] > cancelled[2],
            "cancelled frame must tint red"
        );
    }

    #[test]
    fn hotkey_display_title_cases_chord() {
        assert_eq!(format_hotkey_display("ctrl+alt+f8"), "Ctrl+Alt+F8");
        assert_eq!(format_hotkey_display(""), "");
        assert_eq!(format_hotkey_display("alt+f4"), "Alt+F4");
    }
}