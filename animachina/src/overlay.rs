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
//! saved under %TEMP%\animachina\. The controlling session is named
//! in tray text, never on screen.

use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, CreateSolidBrush, DeleteDC,
    DeleteObject, GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject, SetBkMode, SetTextColor, TextOutW, BITMAPINFO,
    BITMAPINFOHEADER, BLENDFUNCTION, ANTIALIASED_QUALITY, CLIP_DEFAULT_PRECIS, DIB_RGB_COLORS, DEFAULT_CHARSET, HFONT, HDC, HGDIOBJ, OUT_DEFAULT_PRECIS, TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::GetAsyncKeyState;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, DestroyWindow, IsWindowVisible, PeekMessageW, RegisterClassExW,
    SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow,
    HWND_TOPMOST, MSG, PM_REMOVE, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WNDCLASSEXW, WM_CTLCOLORSTATIC, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT, WS_POPUP,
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
/// and save a preview PNG under %TEMP%\animachina\.
fn render_bitmap(mode: OverlayMode, w: i32, h: i32) -> Vec<u8> {
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let (fr, fg, fb) = frame_color(mode);

    // --- glow frame: alpha falls off with distance from the edge ---
    for y in 0..h {
        for x in 0..w {
            let d = x.min(y).min(w - 1 - x).min(h - 1 - y) as f32;
            // Thin, even frame (overhaul Part D.1): a short inset
            // gap, a solid band, then a brief soft falloff.
            let mut a = if d < 2.0 {
                0.0
            } else if d < 9.0 {
                232.0
            } else if d < 22.0 {
                232.0 * (1.0 - (d - 9.0) / 13.0).powf(1.6)
            } else {
                0.0
            };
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
    let dir = std::env::temp_dir().join("animachina");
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


// ---------- pill rendering (overhaul Part D.2) ----------

struct PillLine {
    text: String,
    px: i32,
    weight: i32,
    rgb: (u8, u8, u8),
}

fn make_font_pill(px: i32, weight: i32) -> HFONT {
    let face: Vec<u16> = "Segoe UI\0".encode_utf16().collect();
    unsafe {
        CreateFontW(
            -px,
            0,
            0,
            0,
            weight,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            0,
            windows::core::PCWSTR::from_raw(face.as_ptr()),
        )
    }
}

fn measure_text_pill(text: &str, px: i32, weight: i32) -> i32 {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let tmp = CreateCompatibleBitmap(screen_dc, 1, 1);
        let old_bmp = SelectObject(mem_dc, HGDIOBJ(tmp.0));
        let f = make_font_pill(px, weight);
        let old_font = SelectObject(mem_dc, HGDIOBJ(f.0));
        let mut sz = SIZE::default();
        let _ = GetTextExtentPoint32W(mem_dc, &wide, &mut sz);
        let _ = SelectObject(mem_dc, old_font);
        let _ = DeleteObject(HGDIOBJ(f.0));
        let _ = SelectObject(mem_dc, old_bmp);
        let _ = DeleteObject(HGDIOBJ(tmp.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        sz.cx
    }
}

fn render_text_px(text: &str, px: i32, weight: i32, rgb: (u8, u8, u8)) -> Option<(Vec<u8>, u32, u32)> {
    if text.is_empty() {
        return None;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let bw = measure_text_pill(text, px, weight).max(1) as u32;
    let bh = (px as f32 * 1.45) as u32;
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: bw as i32,
                biHeight: -(bh as i32),
                biPlanes: 1,
                biBitCount: 32,
                biCompression: 0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(screen_dc), &mut bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        std::ptr::write_bytes(bits as *mut u8, 0, (bw * bh * 4) as usize);
        let old = SelectObject(mem_dc, HGDIOBJ(dib.0));
        let _ = SetBkMode(mem_dc, TRANSPARENT);
        let f = make_font_pill(px, weight);
        let of = SelectObject(mem_dc, HGDIOBJ(f.0));
        let _ = SetTextColor(mem_dc, COLORREF(0x00FF_FFFF));
        let _ = TextOutW(mem_dc, 0, 0, &wide);
        let _ = SelectObject(mem_dc, of);
        let src = std::slice::from_raw_parts(bits as *const u8, (bw * bh * 4) as usize);
        let mut out = vec![0u8; (bw * bh * 4) as usize];
        for i in 0..(bw * bh) as usize {
            let cov = src[i * 4 + 2];
            if cov > 0 {
                out[i * 4] = rgb.0;
                out[i * 4 + 1] = rgb.1;
                out[i * 4 + 2] = rgb.2;
                out[i * 4 + 3] = cov;
            }
        }
        let _ = SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteObject(HGDIOBJ(f.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        Some((out, bw, bh))
    }
}

fn over_px(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: u8) {
    if sa == 0 {
        return;
    }
    if sa == 255 {
        dst[0] = sr;
        dst[1] = sg;
        dst[2] = sb;
        dst[3] = 255;
        return;
    }
    let s = sa as f32 / 255.0;
    let da = dst[3] as f32 / 255.0;
    let out_a = s + da * (1.0 - s);
    if out_a <= 0.0 {
        return;
    }
    let src = [sr, sg, sb];
    for i in 0..3 {
        let sc = src[i] as f32 / 255.0;
        let dc = dst[i] as f32 / 255.0;
        dst[i] = (((sc * s + dc * da * (1.0 - s)) / out_a) * 255.0).round() as u8;
    }
    dst[3] = (out_a * 255.0).round() as u8;
}

fn sd_round_box_px(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let dx = (px - cx).abs() - (hw - r);
    let dy = (py - cy).abs() - (hh - r);
    let ax = dx.max(0.0);
    let ay = dy.max(0.0);
    (ax * ax + ay * ay).sqrt() + dx.max(dy).min(0.0) - r
}

/// Render dark-glass pill lines with an optional status dot.
/// Returns straight RGBA plus width and height.
fn render_pill(lines: &[PillLine], dot: Option<(u8, u8, u8)>, max_w: i32, radius: f32) -> (Vec<u8>, i32, i32) {
    let pad_x = 18i32;
    let pad_y = 10i32;
    let dot_w = if dot.is_some() { 22 } else { 0 };
    let avail = (max_w - pad_x * 2 - dot_w).max(10);
    let mut rendered: Vec<(Vec<u8>, u32, u32)> = Vec::new();
    for line in lines {
        let mut core = line.text.clone();
        let mut fitted = core.clone();
        while !fitted.is_empty() && measure_text_pill(&fitted, line.px, line.weight) > avail {
            core.pop();
            fitted = if core.is_empty() {
                String::new()
            } else {
                format!("{core}\u{2026}")
            };
        }
        match render_text_px(&fitted, line.px, line.weight, line.rgb) {
            Some(r) => rendered.push(r),
            None => rendered.push((Vec::new(), 0, 0)),
        }
    }
    let content_w = rendered.iter().map(|r| r.1 as i32).max().unwrap_or(0);
    let gap = if rendered.len() > 1 { 2 } else { 0 };
    let content_h: i32 = rendered.iter().map(|r| r.2 as i32).sum::<i32>()
        + gap * (rendered.len().saturating_sub(1) as i32);
    let w = content_w + pad_x * 2 + dot_w;
    let h = content_h + pad_y * 2;
    let mut buf = vec![0u8; (w * h * 4) as usize];
    let cx = w as f32 / 2.0;
    let cy = h as f32 / 2.0;
    let r = radius.min(h as f32 / 2.0);
    for y in 0..h {
        for x in 0..w {
            let d = sd_round_box_px(x as f32 + 0.5, y as f32 + 0.5, cx, cy, cx, cy, r);
            if d < 1.5 {
                let i = ((y * w + x) * 4) as usize;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                over_px(&mut buf[i..i + 4], 24, 28, 38, (238.0 * cov) as u8);
                let ring = 1.0 - (d.abs() / 1.2).min(1.0);
                if ring > 0.0 {
                    over_px(&mut buf[i..i + 4], 96, 165, 250, (120.0 * ring) as u8);
                }
            }
        }
    }
    if let Some((dr, dg, db)) = dot {
        let dcx = pad_x as f32 + 5.0;
        let dcy = h as f32 / 2.0;
        for y in 0..h {
            for x in 0..w {
                let dx = x as f32 + 0.5 - dcx;
                let dy = y as f32 + 0.5 - dcy;
                let d = (dx * dx + dy * dy).sqrt() - 5.0;
                if d < 1.0 {
                    let i = ((y * w + x) * 4) as usize;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    over_px(&mut buf[i..i + 4], dr, dg, db, (255.0 * cov) as u8);
                }
            }
        }
    }
    let mut yy = pad_y;
    for (img, iw, ih) in &rendered {
        for ty in 0..*ih as i32 {
            for tx in 0..*iw as i32 {
                let si = ((ty * *iw as i32 + tx) * 4) as usize;
                if si + 3 >= img.len() {
                    continue;
                }
                let a = img[si + 3];
                if a == 0 {
                    continue;
                }
                let (dx, dy) = (pad_x + dot_w + tx, yy + ty);
                if dx < 0 || dy < 0 || dx >= w || dy >= h {
                    continue;
                }
                let di = ((dy * w + dx) * 4) as usize;
                over_px(&mut buf[di..di + 4], img[si], img[si + 1], img[si + 2], a);
            }
        }
        yy += *ih as i32 + gap;
    }
    (buf, w, h)
}

fn run(shared: Arc<Shared>) {
    let hinst = unsafe {
        match GetModuleHandleW(None) {
            Ok(m) => HINSTANCE(m.0),
            Err(_) => return,
        }
    };
    let class_name = windows::core::w!("AniMachinaOverlay");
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
    let popup = unsafe {
        let wc2 = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_wndproc),
            hInstance: hinst,
            lpszClassName: windows::core::w!("AniMachinaOperatingPopup"),
            hbrBackground: CreateSolidBrush(COLORREF(0x30241F)),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc2);
        let exstyle_pop =
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT;
        CreateWindowExW(
            exstyle_pop,
            windows::core::w!("AniMachinaOperatingPopup"),
            windows::core::w!("animachina operating"),
            WS_POPUP,
            0,
            0,
            340,
            64,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()
    };
    let banner = unsafe {
        let wc3 = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(popup_wndproc),
            hInstance: hinst,
            lpszClassName: windows::core::w!("AniMachinaHintBanner"),
            hbrBackground: CreateSolidBrush(COLORREF(0x30241F)),
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc3);
        let exstyle_ban =
            WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW | WS_EX_TRANSPARENT;
        CreateWindowExW(
            exstyle_ban,
            windows::core::w!("AniMachinaHintBanner"),
            windows::core::w!("animachina hint"),
            WS_POPUP,
            0,
            0,
            680,
            46,
            None,
            None,
            Some(hinst),
            None,
        )
        .ok()
    };
    let mut banner_visible = false;
    let mut banner_cache: Option<(String, (u8, u8, u8), i32, i32, i32)> = None;
    let mut popup_visible = false;
    let mut popup_cache: Option<(String, String, (u8, u8, u8), i32, i32, i32, i32)> = None;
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
        // Rendered as a dark-glass pill (overhaul Part D.2);
        // re-renders only when its content or the primary
        // geometry changes.
        if let Some(ph) = popup {
            let show = want.is_some() && popup_on;
            if show {
                let mode = want.unwrap();
                let (label, detail) = {
                    let op = lock_op(&shared);
                    let label = if op.label.trim().is_empty() {
                        match mode {
                            OverlayMode::Active => "Operating".to_string(),
                            OverlayMode::Waiting => "Waiting for F9".to_string(),
                            OverlayMode::Cancelled => "Cancelled".to_string(),
                        }
                    } else {
                        op.label.clone()
                    };
                    let detail = match mode {
                        OverlayMode::Active => "ESC to cancel".to_string(),
                        OverlayMode::Waiting => "F9 to arm".to_string(),
                        OverlayMode::Cancelled => "Cancelled".to_string(),
                    };
                    (label, detail)
                };
                if let Some(m) = mons.iter().find(|m| m.primary).or_else(|| mons.first()) {
                    let dot = frame_color(mode);
                    let key = (label.clone(), detail.clone(), dot, m.left, m.top, m.width, m.height);
                    if popup_cache.as_ref() != Some(&key) {
                        let (buf, bw, bh) = render_pill(
                            &[
                                PillLine { text: label, px: 20, weight: 600, rgb: (255, 255, 255) },
                                PillLine { text: detail, px: 17, weight: 400, rgb: (148, 163, 184) },
                            ],
                            Some(dot),
                            420,
                            14.0,
                        );
                        let x = m.right() - bw - 8;
                        let y = m.top + 8;
                        if present(ph, &buf, bw, bh, x, y) {
                            popup_cache = Some(key);
                        }
                    }
                    if !popup_visible {
                        unsafe {
                            let _ = ShowWindow(ph, SW_SHOWNOACTIVATE);
                        }
                        popup_visible = true;
                    }
                }
            } else if popup_visible {
                unsafe {
                    let _ = ShowWindow(ph, SW_HIDE);
                }
                popup_visible = false;
                popup_cache = None;
            }
        }
        // Hint banner sync (Prompt 12): one click-through
        // dark-glass pill at the top-centre of the primary
        // screen, shown exactly while the glow intent holds
        // (and the toggle is on). The text is unchanged;
        // overhaul Part D.2 only restyles its rendering.
        // Re-renders whenever the text, dot colour, or the
        // primary geometry changes.
        let want_banner = glow_intent && banner_on;
        if let Some(bh) = banner {
            if want_banner {
                let hk = read_cfg(&shared).operator_hotkey.clone();
                let hk_disp = format_hotkey_display(&hk);
                let line1 =
                    "animachina is using your mouse & keyboard \u{2014} Press ESC to cancel".to_string();
                let mut text = line1.clone();
                if !hk_disp.is_empty() {
                    text = format!("{line1} \u{2022} {hk_disp} to pause");
                }
                if let Some(m) = mons.iter().find(|m| m.primary).or_else(|| mons.first()) {
                    let dot = frame_color(want.unwrap_or(OverlayMode::Active));
                    let key = (text.clone(), dot, m.left, m.top, m.width);
                    if banner_cache.as_ref() != Some(&key) {
                            let mut pill_lines = vec![PillLine {
                                text: line1.clone(),
                                px: 19,
                                weight: 500,
                                rgb: (255, 255, 255),
                            }];
                            if !hk_disp.is_empty() {
                                // Second line so the pause hint never ellipsises
                                // away at narrow pill widths.
                                pill_lines.push(PillLine {
                                    text: format!("{hk_disp} to pause"),
                                    px: 17,
                                    weight: 400,
                                    rgb: (148, 163, 184),
                                });
                            }
                        let (buf, bw, bh_px) = render_pill(
                            &pill_lines,
                            Some(dot),
                            ((m.width - 32).min(920)).max(240),
                            20.0,
                        );
                        let x = m.left + (m.width - bw) / 2;
                        let y = m.top + 8;
                        if present(bh, &buf, bw, bh_px, x, y) {
                            banner_cache = Some(key);
                        }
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
                banner_cache = None;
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
        assert!(px(5, 150)[3] > 200, "frame band must be lit");
        assert_eq!(px(200, 150), [0, 0, 0, 0], "centre must stay clear");
        let cancelled = render_bitmap(OverlayMode::Cancelled, 64, 48);
            let ci = (10 * 64 + 5) * 4;            assert!(                cancelled[ci] > cancelled[ci + 1] && cancelled[ci] > cancelled[ci + 2],            "cancelled frame must tint red"
        );
    }

    #[test]
    fn hotkey_display_title_cases_chord() {
        assert_eq!(format_hotkey_display("ctrl+alt+f8"), "Ctrl+Alt+F8");
        assert_eq!(format_hotkey_display(""), "");
        assert_eq!(format_hotkey_display("alt+f4"), "Alt+F4");
    }
}