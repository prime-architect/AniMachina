//! Action preview window (v1.2.0, modelled on Cua Driver's
//! experimental PiP preview): a small always-on-top window at the
//! bottom-right of the primary display that shows what the agent just
//! did — the post-action capture of the target window (or of the
//! screen for coordinate actions) plus a one-line label.
//!
//! The window never steals focus: it is WS_EX_NOACTIVATE, is shown
//! with SW_SHOWNOACTIVATE, and answers WM_MOUSEACTIVATE with
//! MA_NOACTIVATE. It is NOT click-through, because it carries two
//! buttons the user can click without activating it:
//!   [Bring to front]  raise the window the last action targeted
//!   [Close]           dismiss the preview until the next action
//!
//! Like the operation overlay, the window hides itself while the
//! screenshot tool captures (the op.suspend counter), so agent
//! screenshots never contain it. Frames are pushed from the
//! server's dispatch after each successful action tool call; text
//! input is labelled by character count only, never by content
//! (same rule as the audit log).

use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde_json::{Map, Value};
use windows::core::PCWSTR;
use windows::Win32::Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, SIZE, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateFontW, DeleteDC,
    DeleteObject, GetDC, GetTextExtentPoint32W, ReleaseDC, SelectObject, SetBkMode, SetTextColor,
    TextOutW, ANTIALIASED_QUALITY, BITMAPINFO, BITMAPINFOHEADER, BLENDFUNCTION,
    CLIP_DEFAULT_PRECIS, DEFAULT_CHARSET, DIB_RGB_COLORS, HFONT, HGDIOBJ, OUT_DEFAULT_PRECIS,
    TRANSPARENT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::{
    CreateWindowExW, DefWindowProcW, DispatchMessageW, LoadCursorW, PeekMessageW, RegisterClassExW,
    SetWindowPos, ShowWindow, TranslateMessage, UpdateLayeredWindow, HWND_TOPMOST, IDC_ARROW,
    MSG, PM_REMOVE, SWP_NOACTIVATE, SW_HIDE, SW_SHOWNOACTIVATE, ULW_ALPHA,
    WM_LBUTTONDOWN, WM_LBUTTONUP, WM_MOUSEACTIVATE, WNDCLASSEXW, WS_EX_LAYERED, WS_EX_NOACTIVATE,
    WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_POPUP,
};

use crate::capture;
use crate::state::Shared;
use crate::win;

pub const WIN_W: i32 = 460;
const PAD: i32 = 10;
const IMG_W: i32 = WIN_W - PAD * 2; // 440, matches capture::PREVIEW_W
const BAR_H: i32 = 46;
const HDR_H: i32 = 30;
const MARGIN: i32 = 16;

static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();
static DOWN_BTN: std::sync::Mutex<i32> = std::sync::Mutex::new(0); // 0 none, 1 front, 2 close

pub fn spawn(shared: Arc<Shared>) {
    let _ = SHARED.set(shared.clone());
    let worker_shared = shared.clone();
    std::thread::spawn(move || capture_worker(worker_shared));
    std::thread::spawn(move || run(shared));
}

/// Called by the server after a successful action tool call. Cheap
/// and non-blocking: it only records what happened (label + target
/// window). The capture worker performs the settle wait and the
/// actual capture off the response path, coalescing bursts of
/// actions into a single capture of the latest one.
pub fn queue_after_action(shared: &Arc<Shared>, name: &str, args: Option<&Map<String, Value>>) {
    if !shared.config.read().unwrap().preview_enabled {
        return;
    }
    let label = action_label(name, args);
    let target = target_hwnd(name, args);
    {
        let mut pv = shared.preview.lock().unwrap();
        pv.pending = Some(crate::state::PendingPreview {
            label,
            target_hwnd: target,
            at: std::time::Instant::now(),
        });
    }
    shared.preview_cv.notify_all();
}

/// RAII guard that keeps the preview window hidden while held.
/// Used around coordinate actions (click / drag / scroll): the
/// preview is not click-through (it carries buttons), so without
/// this it would absorb the agent's own input in the bottom-right
/// corner and trip the guided profile's point check (the window at
/// that point would be winmuse.exe itself).
pub struct SuspendGuard(Arc<Shared>);

impl SuspendGuard {
    pub fn new(shared: &Arc<Shared>) -> Self {
        {
            let mut pv = shared.preview.lock().unwrap();
            pv.suspend += 1;
        }
        // The preview thread polls every 40 ms; give it time to
        // actually hide the window before input is injected.
        std::thread::sleep(Duration::from_millis(70));
        Self(shared.clone())
    }
}

impl Drop for SuspendGuard {
    fn drop(&mut self) {
        let mut pv = self.0.preview.lock().unwrap();
        pv.suspend = pv.suspend.saturating_sub(1);
    }
}

/// Capture worker: waits for queued actions, lets the UI settle
/// for 120 ms after the latest one, then captures. For screen
/// frames (coordinate actions) the preview hides itself first, so
/// it never appears inside its own frame; PrintWindow captures of
/// a target window are unaffected either way.
fn capture_worker(shared: Arc<Shared>) {
    loop {
        let pending = {
            let mut pv = shared.preview.lock().unwrap();
            loop {
                if pv.pending.is_some() {
                    let elapsed = pv.pending.as_ref().unwrap().at.elapsed();
                    if elapsed >= Duration::from_millis(120) {
                        break pv.pending.take().unwrap();
                    }
                    let (guard, _) = shared
                        .preview_cv
                        .wait_timeout(pv, Duration::from_millis(120) - elapsed)
                        .unwrap();
                    pv = guard;
                } else {
                    pv = shared.preview_cv.wait(pv).unwrap();
                }
            }
        };
        let screen_frame = pending.target_hwnd == 0;
        if screen_frame {
            {
                let mut pv = shared.preview.lock().unwrap();
                pv.suspend += 1;
            }
            std::thread::sleep(Duration::from_millis(70));
        }
        let frame = capture::grab_preview_rgba(pending.target_hwnd);
        if screen_frame {
            let mut pv = shared.preview.lock().unwrap();
            pv.suspend = pv.suspend.saturating_sub(1);
        }
        if let Some((rgba, w, h)) = frame {
            // The operation may have ended while this capture was
            // in flight; never resurrect its frame afterwards.
            if !shared.op.lock().unwrap().active {
                continue;
            }
            let mut pv = shared.preview.lock().unwrap();
            pv.rgba = rgba;
            pv.w = w;
            pv.h = h;
            pv.label = pending.label;
            pv.target_hwnd = pending.target_hwnd;
            pv.seq += 1;
            pv.dismissed = false;
            // New frame: the timeout clock starts when this frame
            // is presented, not at the previous frame's show time.
            pv.shown_at = None;
        }
    }
}

fn arg_str(args: Option<&Map<String, Value>>, key: &str) -> String {
    args.and_then(|a| a.get(key))
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string()
}

fn arg_i64(args: Option<&Map<String, Value>>, key: &str, dflt: i64) -> i64 {
    args.and_then(|a| a.get(key))
        .and_then(|v| v.as_i64())
        .unwrap_or(dflt)
}

/// One-line, content-safe description of an action. Typed text is
/// described by length only — never by its content.
fn action_label(name: &str, args: Option<&Map<String, Value>>) -> String {
    match name {
        "click" => format!(
            "click ({}, {}) x{}",
            arg_i64(args, "x", 0),
            arg_i64(args, "y", 0),
            arg_i64(args, "clicks", 1)
        ),
        "mouse_move" => format!(
            "mouse_move ({}, {})",
            arg_i64(args, "x", 0),
            arg_i64(args, "y", 0)
        ),
        "drag" => format!(
            "drag ({}, {}) -> ({}, {})",
            arg_i64(args, "x1", 0),
            arg_i64(args, "y1", 0),
            arg_i64(args, "x2", 0),
            arg_i64(args, "y2", 0)
        ),
        "scroll" => format!("scroll {}", arg_i64(args, "amount", 0)),
        "key_press" => format!("key_press {}", arg_str(args, "keys")),
        "type_text" => format!(
            "type_text ({} chars)",
            arg_str(args, "text").chars().count()
        ),
        "focus_window" => format!("focus_window '{}'", arg_str(args, "title")),
        "invoke_element" => format!("invoke_element ({})", arg_str(args, "pattern")),
        "set_element_value" => format!(
            "set_element_value ({} chars)",
            arg_str(args, "value").chars().count()
        ),
        other => other.to_string(),
    }
}

/// The window an action acted on: the UIA ref's owner window for
/// element actions, the named window for focus_window, else the
/// foreground window (where coordinate/keyboard input landed).
fn target_hwnd(name: &str, args: Option<&Map<String, Value>>) -> isize {
    match name {
        "invoke_element" | "set_element_value" => {
            let r = arg_str(args, "ref");
            r.strip_prefix("uia:")
                .and_then(|rest| rest.split(':').next())
                .and_then(|h| h.parse::<isize>().ok())
                .unwrap_or(0)
        }
        "window_op" => {
            // The preview should name the window the action acted
            // on (e.g. a minimized window the Bring-to-front
            // button can restore), not whatever is foreground
            // after delivery.
            let h = arg_i64(args, "hwnd", 0);
            if h != 0 {
                h as isize
            } else {
                win::foreground_hwnd()
            }
        }
        "focus_window" => {
            let title = arg_str(args, "title").to_lowercase();
            if title.is_empty() {
                0
            } else {
                win::list_windows()
                    .into_iter()
                    .find(|(_, t)| t.to_lowercase().contains(&title))
                    .map(|(h, _)| h)
                    .unwrap_or(0)
            }
        }
        _ => win::foreground_hwnd(),
    }
}

// ---------- text helpers (GDI, coverage recovered like overlay) ----------

fn make_font(px: i32, weight: i32) -> HFONT {
    let face: Vec<u16> = "Yu Gothic\0".encode_utf16().collect();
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
            PCWSTR::from_raw(face.as_ptr()),
        )
    }
}

fn measure_text(text: &str, px: i32, weight: i32) -> i32 {
    let wide: Vec<u16> = text.encode_utf16().collect();
    unsafe {
        let screen_dc = GetDC(None);
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let tmp = CreateCompatibleBitmap(screen_dc, 1, 1);
        let old_bmp = SelectObject(mem_dc, HGDIOBJ(tmp.0));
        let f = make_font(px, weight);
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

/// Render one line of text into an RGBA buffer (straight alpha),
/// tinted with `rgb`; coverage comes from the brightest channel.
fn render_line(text: &str, px: i32, weight: i32, rgb: (u8, u8, u8)) -> Option<(Vec<u8>, u32, u32)> {
    if text.is_empty() {
        return None;
    }
    let wide: Vec<u16> = text.encode_utf16().collect();
    let bw = measure_text(text, px, weight).max(1) as u32;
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
        let f = make_font(px, weight);
        let of = SelectObject(mem_dc, HGDIOBJ(f.0));
        let _ = SetTextColor(mem_dc, COLORREF(0x00FF_FFFF));
        let _ = TextOutW(mem_dc, 0, 0, &wide);
        let _ = SelectObject(mem_dc, of);
        let src = std::slice::from_raw_parts(bits as *const u8, (bw * bh * 4) as usize);
        let mut out = vec![0u8; (bw * bh * 4) as usize];
        for i in 0..(bw * bh) as usize {
            let cov = src[i * 4 + 2]; // red channel of white text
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

fn over(dst: &mut [u8], sr: u8, sg: u8, sb: u8, sa: u8) {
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

fn sd_round_box(px: f32, py: f32, cx: f32, cy: f32, hw: f32, hh: f32, r: f32) -> f32 {
    let dx = (px - cx).abs() - (hw - r);
    let dy = (py - cy).abs() - (hh - r);
    let ax = dx.max(0.0);
    let ay = dy.max(0.0);
    (ax * ax + ay * ay).sqrt() + dx.max(dy).min(0.0) - r
}

fn blit(buf: &mut [u8], win_w: i32, win_h: i32, img: &[u8], iw: u32, ih: u32, x0: i32, y0: i32) {
    for ty in 0..ih as i32 {
        for tx in 0..iw as i32 {
            let si = ((ty * iw as i32 + tx) * 4) as usize;
            if si + 3 >= img.len() {
                continue;
            }
            let a = img[si + 3];
            if a == 0 {
                continue;
            }
            let (dx, dy) = (x0 + tx, y0 + ty);
            if dx < 0 || dy < 0 || dx >= win_w || dy >= win_h {
                continue;
            }
            let di = ((dy * win_w + dx) * 4) as usize;
            over(&mut buf[di..di + 4], img[si], img[si + 1], img[si + 2], a);
        }
    }
}

// ---------- rendering ----------

struct Frame {
    rgba: Vec<u8>,
    w: u32,
    h: u32,
    label: String,
}

/// Render the whole preview window bitmap; also reports the button
/// rectangles (window coordinates) for hit-testing.
fn render(frame: &Frame, ja: bool, shimmer: bool) -> (Vec<u8>, i32, i32, (i32, i32, i32, i32), (i32, i32, i32, i32)) {
    let front_txt = if ja { "前面に表示" } else { "Bring to front" };
    let close_txt = if ja { "閉じる" } else { "Close" };

    let img_h = frame.h as i32;
    let img_y = PAD + HDR_H + 4;
    let win_h = img_y + img_h + 10 + BAR_H + PAD;
    let mut buf = vec![0u8; (WIN_W * win_h * 4) as usize];

    // panel: rounded rect, dark fill + accent ring
    let cx = WIN_W as f32 / 2.0;
    let cy = win_h as f32 / 2.0;
    for y in 0..win_h {
        for x in 0..WIN_W {
            let d = sd_round_box(x as f32 + 0.5, y as f32 + 0.5, cx, cy, cx, cy, 14.0);
            if d < 1.0 {
                let i = ((y * WIN_W + x) * 4) as usize;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                over(&mut buf[i..i + 4], 24, 28, 38, (242.0 * cov) as u8);
                let ring = 1.0 - (d.abs() / 1.5).min(1.0);
                if ring > 0.0 {
                    over(&mut buf[i..i + 4], 96, 165, 250, (255.0 * ring) as u8);
                }
            }
        }
    }

    // header: status dot + Preview (overhaul Part D.3)
    let hdr_txt = if ja { "\u{30d7}\u{30ec}\u{30d3}\u{30e5}\u{30fc}" } else { "Preview" };
    let dot_cx = PAD + 6;
    let dot_cy = PAD + HDR_H / 2;
    for y in (dot_cy - 6)..(dot_cy + 6) {
        for x in (dot_cx - 6)..(dot_cx + 6) {
            let dx = x as f32 - dot_cx as f32;
            let dy = y as f32 - dot_cy as f32;
            let d = (dx * dx + dy * dy).sqrt() - 4.0;
            if d < 1.0 {
                let i = ((y * WIN_W + x) * 4) as usize;
                let cov = (0.5 - d).clamp(0.0, 1.0);
                over(&mut buf[i..i + 4], 59, 130, 246, (255.0 * cov) as u8);
            }
        }
    }
    if let Some((timg, tw, th)) = render_line(hdr_txt, 17, 600, (148, 163, 184)) {
        blit(&mut buf, WIN_W, win_h, &timg, tw, th, dot_cx + 12, PAD + (HDR_H - th as i32) / 2);
    }

    // captured frame, centred in the image area
    let img_x = PAD + (IMG_W - frame.w as i32) / 2;
    for ty in 0..frame.h as i32 {
        for tx in 0..frame.w as i32 {
            let si = ((ty * frame.w as i32 + tx) * 4) as usize;
            if si + 3 >= frame.rgba.len() {
                continue;
            }
            let (dx, dy) = (img_x + tx, img_y + ty);
            let di = ((dy * WIN_W + dx) * 4) as usize;
            buf[di] = frame.rgba[si];
            buf[di + 1] = frame.rgba[si + 1];
            buf[di + 2] = frame.rgba[si + 2];
            buf[di + 3] = 255;
        }
    }

    // bottom bar: buttons on the right, label ellipsised to fit
    // progress shimmer between the image and the bottom bar
    // while an action is in flight (overhaul Part D.3)
    if shimmer {
        let phase = (std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| (d.as_millis() % 1200) as i32)
            .unwrap_or(0) as f32)
            / 1200.0;
        let seg_w = 110.0f32;
        let seg_cx = PAD as f32 + phase * (IMG_W as f32 + seg_w) - seg_w / 2.0;
        let sy = img_y + img_h + 3;
        for x in PAD..(PAD + IMG_W) {
            let fall = 1.0 - ((x as f32 - seg_cx).abs() / seg_w).min(1.0);
            if fall > 0.0 {
                for yy in sy..(sy + 3) {
                    let i = ((yy * WIN_W + x) * 4) as usize;
                    over(&mut buf[i..i + 4], 96, 165, 250, (150.0 * fall) as u8);
                }
            }
        }
    }
    let bar_y = img_y + img_h + 10;
    let btn_h = 30;
    let btn_y = bar_y + (BAR_H - btn_h) / 2;
    let front_w = measure_text(front_txt, 18, 600) + 24;
    let close_w = measure_text(close_txt, 18, 600) + 24;
    let close_rect = (WIN_W - PAD - close_w, btn_y, close_w, btn_h);
    let front_rect = (close_rect.0 - 8 - front_w, btn_y, front_w, btn_h);

    for (rect, txt) in [(front_rect, front_txt), (close_rect, close_txt)] {
        let (bx, by, bw, bh) = rect;
        let bcx = bx as f32 + bw as f32 / 2.0;
        let bcy = by as f32 + bh as f32 / 2.0;
        for y in by..(by + bh) {
            for x in bx..(bx + bw) {
                let d = sd_round_box(x as f32 + 0.5, y as f32 + 0.5, bcx, bcy, bw as f32 / 2.0, bh as f32 / 2.0, 9.0);
                if d < 1.0 {
                    let i = ((y * WIN_W + x) * 4) as usize;
                    let cov = (0.5 - d).clamp(0.0, 1.0);
                    over(&mut buf[i..i + 4], 38, 44, 60, (255.0 * cov) as u8);
                    let ring = 1.0 - (d.abs() / 1.2).min(1.0);
                    if ring > 0.0 {
                        over(&mut buf[i..i + 4], 96, 165, 250, (230.0 * ring) as u8);
                    }
                }
            }
        }
        if let Some((timg, tw, th)) = render_line(txt, 18, 600, (255, 255, 255)) {
            blit(
                &mut buf,
                WIN_W,
                win_h,
                &timg,
                tw,
                th,
                bx + (bw - tw as i32) / 2,
                by + (bh - th as i32) / 2,
            );
        }
    }

    // label: shrink by ellipsis until it fits left of the buttons
    let avail = front_rect.0 - PAD - 10;
    let mut core = frame.label.clone();
    let mut label = core.clone();
    while !label.is_empty() && measure_text(&label, 19, 500) > avail {
        core.pop();
        label = if core.is_empty() {
            String::new()
        } else {
            format!("{core}…")
        };
    }
    if let Some((timg, tw, th)) = render_line(&label, 19, 500, (226, 232, 240)) {
        blit(
            &mut buf,
            WIN_W,
            win_h,
            &timg,
            tw,
            th,
            PAD + 2,
            bar_y + (BAR_H - th as i32) / 2,
        );
    }

    (buf, WIN_W, win_h, front_rect, close_rect)
}

/// Push an RGBA bitmap into the layered window at (x, y).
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
            BlendOp: 0,
            BlendFlags: 0,
            SourceConstantAlpha: 255,
            AlphaFormat: 1,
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

// ---------- window ----------

fn hit(rect: (i32, i32, i32, i32), x: i32, y: i32) -> bool {
    x >= rect.0 && x < rect.0 + rect.2 && y >= rect.1 && y < rect.1 + rect.3
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if msg == WM_MOUSEACTIVATE {
        return LRESULT(3); // MA_NOACTIVATE: take the click, never activate
    }
    if msg == WM_LBUTTONDOWN || msg == WM_LBUTTONUP {
        let x = (lparam.0 & 0xFFFF) as i16 as i32;
        let y = ((lparam.0 >> 16) & 0xFFFF) as i16 as i32;
        if let Some(shared) = SHARED.get() {
            let (front, close) = {
                let pv = shared.preview.lock().unwrap();
                (pv.btn_front, pv.btn_close)
            };
            let which = if hit(front, x, y) {
                1
            } else if hit(close, x, y) {
                2
            } else {
                0
            };
            if msg == WM_LBUTTONDOWN {
                *DOWN_BTN.lock().unwrap() = which;
            } else {
                let down = *DOWN_BTN.lock().unwrap();
                *DOWN_BTN.lock().unwrap() = 0;
                if which != 0 && which == down {
                    match which {
                        1 => {
                            let target = shared.preview.lock().unwrap().target_hwnd;
                            if target != 0 {
                                win::raise_window(target);
                            }
                        }
                        2 => {
                            shared.preview.lock().unwrap().dismissed = true;
                        }
                        _ => {}
                    }
                }
            }
        }
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wparam, lparam)
}


/// Preview auto-dismiss: true when a shown frame has been up at
/// least timeout_s seconds (0 disables the timeout).
fn preview_timed_out(
    shown_at: Option<std::time::Instant>,
    timeout_s: u64,
    now: std::time::Instant,
) -> bool {
    timeout_s > 0
        && shown_at.map_or(false, |t| now.duration_since(t).as_secs() >= timeout_s)
}

fn run(shared: Arc<Shared>) {
    let (sw, sh) = capture::screen_size();
    if sw <= 0 {
        return;
    }
    let hwnd = unsafe {
        let hinst = match GetModuleHandleW(None) {
            Ok(m) => HINSTANCE(m.0),
            Err(_) => return,
        };
        let class_name = windows::core::w!("WinmusePreview");
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: class_name,
            ..Default::default()
        };
        let _ = RegisterClassExW(&wc);
        // Layered (so our own captures exclude it) + topmost +
        // no-activate; deliberately NOT transparent, so the buttons
        // receive clicks.
        let exstyle = WS_EX_LAYERED | WS_EX_TOPMOST | WS_EX_NOACTIVATE | WS_EX_TOOLWINDOW;
        match CreateWindowExW(
            exstyle,
            class_name,
            windows::core::w!(""),
            WS_POPUP,
            0,
            0,
            WIN_W,
            200,
            None,
            None,
            Some(hinst),
            None,
        ) {
            Ok(h) => h,
            Err(_) => return,
        }
    };
    {
        let mut pv = shared.preview.lock().unwrap();
        pv.hwnd = hwnd.0 as isize;
    }
    let win_x = sw - WIN_W - MARGIN;

    let mut rendered_seq: u64 = 0;
    loop {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        // Snapshot each lock separately and never hold one while
        // taking another: the overlay thread historically took
        // op -> config while this thread took config -> op, which
        // (with the config watcher's write) could deadlock.
        let (want, frame, seq, ja, shimmer) = {
            let (preview_on, ja, timeout_s) = {
                let cfg = shared.config.read().unwrap();
                (
                    cfg.preview_enabled,
                    crate::config::os_is_japanese(),
                    cfg.preview_timeout_s,
                )
            };
            let (active, cancelled, op_suspend) = {
                let op = shared.op.lock().unwrap();
                (op.active, op.cancelled, op.suspend)
            };
            let mut pv = shared.preview.lock().unwrap();
            let timed_out = preview_timed_out(
                pv.shown_at,
                timeout_s,
                std::time::Instant::now(),
            );
            let shimmer = pv.pending.is_some()
                || pv.shown_at.map_or(false, |t| t.elapsed() < Duration::from_millis(900));
            if timed_out && !pv.dismissed {
                pv.dismissed = true;
            }
            let want = preview_on
                && active
                && !cancelled
                && op_suspend == 0
                && pv.suspend == 0
                && pv.seq > 0
                && !pv.dismissed
                && !timed_out;
            let frame = if want && (pv.seq != rendered_seq || shimmer) {
                Some(Frame {
                    rgba: pv.rgba.clone(),
                    w: pv.w,
                    h: pv.h,
                    label: pv.label.clone(),
                })
            } else {
                None
            };
            (want, frame, pv.seq, ja, shimmer)
        };
        let visible = shared.preview.lock().unwrap().visible;
        if !want {
            // Unconditional SW_HIDE: tracked visibility can desync
            // from the OS window (UpdateLayeredWindow presents
            // implicitly), and a hide gated on the tracked flag
            // then never fires, leaving the preview stuck on
            // screen with dead buttons. SW_HIDE on an already
            // hidden window is a no-op, so always reconcile.
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
            if visible {
                let mut pv = shared.preview.lock().unwrap();
                pv.visible = false;
            }
        } else if let Some(frame) = frame {
            let (buf, w, h, front, close) = render(&frame, ja, shimmer);
            {
                let mut pv = shared.preview.lock().unwrap();
                pv.btn_front = front;
                pv.btn_close = close;
            }
            let is_new_frame = seq != rendered_seq;
            let win_y = sh - h - MARGIN;
            if present(hwnd, &buf, w, h, win_x, win_y) {
                unsafe {
                    let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), win_x, win_y, w, h, SWP_NOACTIVATE);
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                }
                let mut pv = shared.preview.lock().unwrap();
                pv.visible = true;
                if is_new_frame { pv.shown_at = Some(std::time::Instant::now()); }
                rendered_seq = seq;
            } else {
                // Never leave an implicitly presented window
                // unaccounted: force hidden so tracked state and
                // the OS window agree, then retry next tick.
                unsafe {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                }
                shared.preview.lock().unwrap().visible = false;
            }
        } else if !visible {
            // Frame unchanged but the window was hidden (e.g. a new
            // operation after dismissal): re-present the last render
            // by forcing a re-render next tick.
            rendered_seq = 0;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_timeout_math() {
        let now = std::time::Instant::now();
        assert!(!preview_timed_out(None, 30, now));
        assert!(!preview_timed_out(Some(now), 30, now));
        assert!(preview_timed_out(
            Some(now - Duration::from_secs(31)),
            30,
            now
        ));
        assert!(!preview_timed_out(
            Some(now - Duration::from_secs(3600)),
            0,
            now
        ));
    }
}
