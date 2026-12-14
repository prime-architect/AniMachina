//! Screen capture (fork spec section 3).
//!
//! Primary engine: DXGI Desktop Duplication, one duplication per
//! output, enumerated at runtime. Coordinates are real
//! virtual-desktop pixels. A downscaled copy may be returned for
//! token economy (on by default), but the returned metadata states
//! the target, its real-pixel origin, and the scale explicitly, and
//! mouse-coordinate mapping is per-target (see `state.rs`).
//!
//! Per-window capture keeps using PrintWindow (works on covered
//! windows, unlike duplication). If DXGI fails for an output, an
//! equivalent GDI BitBlt region capture is used as a fallback so a
//! capture failure never hard-fails where the old engine worked.

use std::sync::{Arc, Mutex};

use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, DIB_RGB_COLORS, HGDIOBJ, SRCCOPY,
};
use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    GetSystemMetrics, GetWindowRect, IsIconic, IsWindow, SM_CXSCREEN, SM_CYSCREEN,
};

use crate::monitors::{list_monitors, MonitorInfo};
use crate::state::Shared;

pub const MAX_WIDTH: u32 = 1280;
/// Pixel ceiling for downscaled captures (response-size
/// discipline, section 4): tall windows and virtual-desktop
/// stitches shrink even when already under MAX_WIDTH.
pub const MAX_PIXELS: u64 = 2_073_600; // 1920 x 1080

/// Combined downscale factor: width cap and pixel cap,
/// whichever binds harder. 1.0 = no downscale. Pure.
fn capped_scale(w: u32, h: u32) -> f64 {
    let mut s = 1.0f64;
    if w > MAX_WIDTH {
        s = s.min(MAX_WIDTH as f64 / w as f64);
    }
    let px = w as u64 * h as u64;
    if px > MAX_PIXELS {
        s = s.min((MAX_PIXELS as f64 / px as f64).sqrt());
    }
    s
}

/// Serializes DXGI work: one device/context pair at a time.
use std::sync::atomic::{AtomicU8, Ordering};

/// Capture backend preference (B6): auto tries DXGI first and
/// falls back to GDI; dxgi/gdi force one backend. Set from
/// config at startup and on every config reload.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BackendPref {
    Auto,
    Dxgi,
    Gdi
}

impl BackendPref {
    pub fn as_str(&self) -> &'static str {
        match self {
            BackendPref::Auto => "auto",
            BackendPref::Dxgi => "dxgi",
            BackendPref::Gdi => "gdi",
        }
    }

    pub fn parse(s: &str) -> Option<BackendPref> {
        match s.trim().to_lowercase().as_str() {
            "auto" => Some(BackendPref::Auto),
            "dxgi" => Some(BackendPref::Dxgi),
            "gdi" => Some(BackendPref::Gdi),
            _ => None,
        }
    }
}

static BACKEND_PREF: AtomicU8 = AtomicU8::new(0);

pub fn set_backend_pref(p: BackendPref) {
    BACKEND_PREF.store(
        match p {
            BackendPref::Auto => 0,
            BackendPref::Dxgi => 1,
            BackendPref::Gdi => 2,
        },
        Ordering::SeqCst,
    );
}

pub fn backend_pref() -> BackendPref {
    match BACKEND_PREF.load(Ordering::SeqCst) {
        1 => BackendPref::Dxgi,
        2 => BackendPref::Gdi,
        _ => BackendPref::Auto,
    }
}

/// Outcome of the most recent monitor capture attempt (B6).
#[derive(Clone, Debug)]
pub struct BackendRecord {
    pub backend: &'static str,
    pub ok: bool,
    pub error: Option<String>,
}

static LAST_BACKEND: Mutex<Option<BackendRecord>> = Mutex::new(None);

pub fn last_backend() -> Option<BackendRecord> {
    LAST_BACKEND.lock().map(|g| g.clone()).ok().flatten()
}

fn record_backend(backend: &'static str, ok: bool, error: Option<String>) {
    if let Ok(mut g) = LAST_BACKEND.lock() {
        *g = Some(BackendRecord { backend, ok, error });
    }
}

static DXGI_LOCK: Mutex<()> = Mutex::new(());

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CaptureTarget {
    Primary,
    Monitor(usize),
    Window(isize),
    VirtualDesktop,
    /// Real virtual-desktop pixel rect (Prompt 4); clipped to
    /// the virtual desktop at grab time.
    Region { x: i32, y: i32, width: i32, height: i32 },
}

/// Clip a requested region to the virtual desktop, returning
/// the actual `(x, y, width, height)` or None when fully
/// outside. Pure (unit-tested).
pub fn clip_region(
    vl: i32,
    vt: i32,
    vw: i32,
    vh: i32,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> Option<(i32, i32, i32, i32)> {
    let cx = x.max(vl);
    let cy = y.max(vt);
    let cx2 = x.saturating_add(width).min(vl.saturating_add(vw));
    let cy2 = y.saturating_add(height).min(vt.saturating_add(vh));
    if cx2 <= cx || cy2 <= cy {
        None
    } else {
        Some((cx, cy, cx2 - cx, cy2 - cy))
    }
}

impl CaptureTarget {
    pub fn describe(&self) -> String {
        match self {
            CaptureTarget::Primary => "primary".to_string(),
            CaptureTarget::Monitor(i) => format!("monitor:{i}"),
            CaptureTarget::Window(h) => format!("window:{h}"),
            CaptureTarget::VirtualDesktop => "virtual_desktop".to_string(),
            CaptureTarget::Region { x, y, width, height } => {
                format!("region:{x},{y},{width}x{height}")
            }
        }
    }
}

pub struct Screenshot {
    pub png: Vec<u8>,
    pub target: String,
    pub origin_x: i32,
    pub origin_y: i32,
    pub real_w: u32,
    pub real_h: u32,
    pub scaled_w: u32,
    pub scaled_h: u32,
    pub scale: f64,
    /// Frame-honesty flag (section 22.4): Some(reason) when the
    /// picture is all-black (protected content) or stale
    /// (minimized window), never an ordinary desktop picture.
    pub degraded: Option<String>,
}

/// Primary display size (kept for callers that only need the size).
pub fn screen_size() -> (i32, i32) {
    if let Some(m) = crate::monitors::primary_monitor() {
        return (m.width, m.height);
    }
    unsafe { (GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)) }
}

fn resolve_monitor(target: &CaptureTarget) -> Result<MonitorInfo, String> {
    let monitors = list_monitors();
    match target {
        CaptureTarget::Primary => monitors
            .into_iter()
            .find(|m| m.primary)
            .ok_or_else(|| "no primary monitor".to_string()),
        CaptureTarget::Monitor(i) => {
            let n = monitors.len();
            monitors.into_iter().nth(*i).ok_or_else(|| {
                format!("monitor index {i} out of range ({n} monitors)")
            })
        }
        _ => Err("not a monitor target".to_string()),
    }
}

/// Full-resolution RGBA capture of a target plus its real-pixel
/// origin (virtual-desktop coordinates of the image's top-left)
/// and an optional frame-honesty degradation reason (section
/// 22.4). No scaling, no shared-state updates.
pub fn grab_fullres(
    target: &CaptureTarget,
) -> Result<(image::RgbaImage, i32, i32, Option<String>), String> {
    match target {
        CaptureTarget::Window(hwnd) => {
            let (img, degraded) = match capture_window_rgba(*hwnd) {
                WindowGrab::Image(img) => (img, None),
                WindowGrab::Degraded(img, why) => (img, Some(why.to_string())),
                WindowGrab::Gone => {
                    return Err(format!(
                        "window {hwnd} capture failed (gone, degenerate, or blank)"
                    ));
                }
            };
            let (l, t, _, _) = window_rect(*hwnd).ok_or_else(|| format!("window {hwnd} is gone"))?;
            Ok((img, l, t, degraded))
        }
        CaptureTarget::VirtualDesktop => {
            let monitors = list_monitors();
            if monitors.is_empty() || monitors.iter().all(|m| m.width <= 0 || m.height <= 0) {
                return Err("no displays".to_string());
            }
            let (vl, vt, vw, vh) = crate::monitors::virtual_desktop_rect(&monitors);
            let mut canvas = image::RgbaImage::new(vw as u32, vh as u32);
            for px in canvas.pixels_mut() {
                px[3] = 255; // gaps between outputs stay opaque black
            }
            for m in &monitors {
                if m.width <= 0 || m.height <= 0 {
                    continue;
                }
                let img = grab_monitor(m)?;
                let dx = (m.left - vl) as u32;
                let dy = (m.top - vt) as u32;
                let raw = img.as_raw();
                let src_w = img.width() as usize;
                let dst_w = vw as usize;
                let rows = img.height().min((vh as u32).saturating_sub(dy));
                let cols = img.width().min((vw as u32).saturating_sub(dx));
                for y in 0..rows as usize {
                    let src_off = y * src_w * 4;
                    let dst_off = ((dy as usize + y) * dst_w + dx as usize) * 4;
                    canvas.as_mut()[dst_off..dst_off + cols as usize * 4]
                        .copy_from_slice(&raw[src_off..src_off + cols as usize * 4]);
                }
            }
            let degraded = if image_is_black(&canvas) {
                Some("all-black: protected content".to_string())
            } else {
                None
            };
            Ok((canvas, vl, vt, degraded))
        }
        CaptureTarget::Region { x, y, width, height } => {
            let monitors = list_monitors();
            let (vl, vt, vw, vh) = crate::monitors::virtual_desktop_rect(&monitors);
            let (cx, cy, cw, ch) = clip_region(vl, vt, vw, vh, *x, *y, *width, *height)
                .ok_or_else(|| {
                    format!(
                        "region {x},{y} {width}x{height} is entirely outside the virtual desktop ({vl},{vt} {vw}x{vh})"
                    )
                })?;
            let img = capture_region_rgba(cx, cy, cw, ch)?;
            let degraded = if image_is_black(&img) {
                Some("all-black: protected content".to_string())
            } else {
                None
            };
            Ok((img, cx, cy, degraded))
        }
        _ => {
            let m = resolve_monitor(target)?;
            let img = grab_monitor(&m)?;
            let degraded = if image_is_black(&img) {
                Some("all-black: protected content".to_string())
            } else {
                None
            };
            Ok((img, m.left, m.top, degraded))
        }
    }
}

fn grab_monitor(m: &MonitorInfo) -> Result<image::RgbaImage, String> {
    match backend_pref() {
        BackendPref::Gdi => {
            match capture_region_rgba(m.left, m.top, m.width, m.height) {
                Ok(img) => {
                    record_backend("gdi", true, None);
                    Ok(img)
                }
                Err(e) => {
                    record_backend("gdi", false, Some(e.clone()));
                    Err(format!("monitor {} capture failed (GDI forced: {e})", m.index))
                }
            }
        }
        BackendPref::Dxgi => match dxgi_grab_monitor(m) {
            Ok(img) => {
                record_backend("dxgi", true, None);
                Ok(img)
            }
            Err(e) => {
                record_backend("dxgi", false, Some(e.clone()));
                Err(format!("monitor {} capture failed (DXGI forced: {e})", m.index))
            }
        },
        BackendPref::Auto => match dxgi_grab_monitor(m) {
            Ok(img) => {
                record_backend("dxgi", true, None);
                Ok(img)
            }
            Err(dxgi_err) => {
                tracing::warn!(
                    "DXGI capture failed for monitor {} ({}): {dxgi_err}; falling back to GDI",
                    m.index,
                    m.device_name
                );
                match capture_region_rgba(m.left, m.top, m.width, m.height) {
                    Ok(img) => {
                        record_backend(
                            "gdi",
                            true,
                            Some(format!("dxgi failed: {dxgi_err}")),
                        );
                        Ok(img)
                    }
                    Err(gdi_err) => {
                        record_backend(
                            "gdi",
                            false,
                            Some(format!("dxgi: {dxgi_err}; gdi: {gdi_err}")),
                        );
                        Err(format!(
                            "monitor {} capture failed (DXGI: {dxgi_err}; GDI: {gdi_err})",
                            m.index
                        ))
                    }
                }
            }
        },
    }
}

/// One monitor capture probe result for the health report (B6).
#[derive(Clone, Debug)]
pub struct MonitorProbe {
    pub index: usize,
    pub device_name: String,
    pub identity: String,
    pub identity_certain: bool,
    pub adapter: String,
    pub left: i32,
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub primary: bool,
    pub backend: &'static str,
    pub ok: bool,
    pub error: Option<String>,
}

/// Live per-monitor capture probe (B6): tries each enumerated
/// monitor once through the normal capture path and reports
/// the backend and outcome per monitor. Frames are discarded.
pub fn probe_monitors() -> Vec<MonitorProbe> {
    let monitors = list_monitors();
    let mut out = Vec::new();
    for m in &monitors {
        let r = grab_monitor(m);
        let rec = last_backend().unwrap_or(BackendRecord {
            backend: "none",
            ok: false,
            error: Some("no attempt recorded".to_string()),
        });
        let (ok, error) = match r {
            Ok(_) => (true, rec.error.clone()),
            Err(e) => (false, Some(e)),
        };
        out.push(MonitorProbe {
            index: m.index,
            device_name: m.device_name.clone(),
            identity: m.identity.clone(),
            identity_certain: m.identity_certain,
            adapter: m.adapter.clone(),
            left: m.left,
            top: m.top,
            width: m.width,
            height: m.height,
            primary: m.primary,
            backend: rec.backend,
            ok,
            error,
        });
    }
    out
}

/// Scaled PNG capture for the `screenshot` tool. Updates the shared
/// per-target scale state so subsequent mouse coordinates (given in
/// this image's pixel space) map back to real pixels exactly.
pub fn grab(shared: &Arc<Shared>, target: &CaptureTarget, scale_down: bool) -> Result<Screenshot, String> {
    let (img, ox, oy, degraded) = grab_fullres(target)?;
    let (w, h) = (img.width(), img.height());
    let s = if scale_down { capped_scale(w, h) } else { 1.0 };
    let (sw, sh, scale) = if s < 1.0 {
        (
            ((w as f64 * s).round().max(1.0)) as u32,
            ((h as f64 * s).round().max(1.0)) as u32,
            s,
        )
    } else {
        (w, h, 1.0)
    };
    let out = if scale != 1.0 {
        image::imageops::resize(&img, sw, sh, image::imageops::FilterType::Lanczos3)
    } else {
        img
    };
    let desc = target.describe();
    {
        let mut st = shared.scale.lock().unwrap();
        st.scale = scale;
        st.real_w = w;
        st.real_h = h;
        st.scaled_w = sw;
        st.scaled_h = sh;
        st.origin_x = ox;
        st.origin_y = oy;
        st.target = desc.clone();
    }
    let mut buf = std::io::Cursor::new(Vec::new());
    image::DynamicImage::ImageRgba8(out)
        .write_to(&mut buf, image::ImageFormat::Png)
        .map_err(|e| format!("png encode: {e}"))?;
    Ok(Screenshot {
        png: buf.into_inner(),
        target: desc,
        origin_x: ox,
        origin_y: oy,
        real_w: w,
        real_h: h,
        scaled_w: sw,
        scaled_h: sh,
        scale,
        degraded,
    })
}

/// Real-pixel window rect: (left, top, width, height).
pub fn window_rect(raw: isize) -> Option<(i32, i32, i32, i32)> {
    unsafe {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        let mut rect = RECT::default();
        GetWindowRect(hwnd, &mut rect).ok()?;
        Some((rect.left, rect.top, rect.right - rect.left, rect.bottom - rect.top))
    }
}

// ---------------------------------------------------------------------------
// DXGI Desktop Duplication
// ---------------------------------------------------------------------------

fn dxgi_grab_monitor(mon: &MonitorInfo) -> Result<image::RgbaImage, String> {
    unsafe { dxgi_grab_monitor_unsafe(mon) }
}

// SAFETY: every COM call below is issued on interfaces obtained from
// CreateDXGIFactory1/D3D11CreateDevice with valid arguments; the
// unsafe surface is the `windows` crate's `unsafe fn` COM methods.
unsafe fn dxgi_grab_monitor_unsafe(mon: &MonitorInfo) -> Result<image::RgbaImage, String> {
    use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIFactory1};
    let _lock = DXGI_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let factory: IDXGIFactory1 =
        CreateDXGIFactory1().map_err(|e| format!("CreateDXGIFactory1: {e}"))?;
    let mut last_err = String::new();
    // Prefer the adapter the output belongs to, but try every
    // adapter/output pairing before giving up: on hybrid-GPU
    // systems the device and the output must come from adapters
    // that share the same LUID, and enumeration order does not say
    // which pairing that is. Collect outputs first, then devices.
    let mut outputs: Vec<(u32, String, windows::Win32::Graphics::Dxgi::IDXGIOutput)> = Vec::new();
    let mut adapters: Vec<windows::Win32::Graphics::Dxgi::IDXGIAdapter1> = Vec::new();
    for ai in 0..8u32 {
        let adapter = match factory.EnumAdapters1(ai) {
            Ok(a) => a,
            Err(_) => break,
        };
        adapters.push(adapter);
    }
    for (ai, adapter) in adapters.iter().enumerate() {
        for oi in 0..16u32 {
            let output = match adapter.EnumOutputs(oi) {
                Ok(o) => o,
                Err(_) => break,
            };
            let desc = match output.GetDesc() {
                Ok(d) => d,
                Err(_) => continue,
            };
            let rc = desc.DesktopCoordinates;
            let name_end = desc.DeviceName.iter().position(|c| *c == 0).unwrap_or(desc.DeviceName.len());
            let name = String::from_utf16_lossy(&desc.DeviceName[..name_end]);
            let rect_match = rc.left == mon.left && rc.top == mon.top
                && (rc.right - rc.left) == mon.width && (rc.bottom - rc.top) == mon.height;
            tracing::debug!(
                "DXGI candidate adapter={ai} output={oi} name={name} rc=({},{})-({},{}) attached={} want={} ({},{}) {}x{} primary={}",
                rc.left, rc.top, rc.right, rc.bottom,
                desc.AttachedToDesktop.as_bool(),
                mon.device_name, mon.left, mon.top, mon.width, mon.height, mon.primary
            );
            if rect_match || name == mon.device_name {
                outputs.push((ai as u32, name, output));
            }
        }
    }
    // The device must be created on the output's own adapter:
    // duplication rejects a device from another adapter with
    // E_INVALIDARG (multi-GPU systems). One attempt per matched
    // output, each on its own adapter.
    for (target_ai, target_name, target_output) in &outputs {
        let adapter: windows::Win32::Graphics::Dxgi::IDXGIAdapter = {
            use windows::core::Interface;
            match adapters[*target_ai as usize].cast() {
                Ok(a) => a,
                Err(e) => {
                    last_err = format!("adapter {target_ai} cast: {e}");
                    continue;
                }
            }
        };
        let (device, context) = match dxgi_create_device(&adapter) {
            Ok(pair) => pair,
            Err(e) => {
                last_err = format!("adapter {target_ai} device: {e}");
                continue;
            }
        };
        match dxgi_grab_output(&device, &context, target_output) {
            Ok(img) => return Ok(img),
            Err(e) => {
                last_err = format!("adapter {target_ai} output ({target_name}): {e}");
                tracing::warn!("DXGI grab failed: {last_err}");
            }
        }
    }
    if last_err.is_empty() {
        Err(format!("no DXGI output matched {} ({})", mon.device_name, mon.index))
    } else {
        Err(last_err)
    }
}

fn dxgi_create_device(
    adapter: &windows::Win32::Graphics::Dxgi::IDXGIAdapter,
) -> Result<
    (
        windows::Win32::Graphics::Direct3D11::ID3D11Device,
        windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    ),
    String,
> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_UNKNOWN, D3D_FEATURE_LEVEL_11_0, D3D_FEATURE_LEVEL_11_1,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
        ID3D11Device, ID3D11DeviceContext,
    };
    use windows::Win32::Graphics::Dxgi::IDXGIDevice;

    let mut device: Option<ID3D11Device> = None;
    let mut context: Option<ID3D11DeviceContext> = None;
    let feature_levels = [D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0];
    unsafe {
        // An explicit adapter requires DRIVER_TYPE_UNKNOWN;
        // HARDWARE with an adapter, or the default adapter for
        // an output on another GPU, fails duplication.
        D3D11CreateDevice(
            Some(adapter),
            D3D_DRIVER_TYPE_UNKNOWN,
            windows::Win32::Foundation::HMODULE::default(),
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            Some(&feature_levels),
            D3D11_SDK_VERSION,
            Some(&mut device),
            None,
            Some(&mut context),
        )
        .map_err(|e| e.to_string())?;
    }
    let device =
        device.ok_or_else(|| "D3D11CreateDevice returned no device".to_string())?;
    let context =
        context.ok_or_else(|| "D3D11CreateDevice returned no context".to_string())?;
    let dxgi_device: IDXGIDevice = device
        .clone()
        .cast()
        .map_err(|e| e.to_string())?;
    let _ = dxgi_device;
    Ok((device, context))
}

fn dxgi_grab_output(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    output: &windows::Win32::Graphics::Dxgi::IDXGIOutput,
) -> Result<image::RgbaImage, String> {
    unsafe { dxgi_grab_output_unsafe(device, context, output) }
}

// SAFETY: the duplication is acquired once per call, every acquired
// frame is released before return, and ACCESS_LOST recreates the
// duplication at most once.
unsafe fn dxgi_grab_output_unsafe(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    output: &windows::Win32::Graphics::Dxgi::IDXGIOutput,
) -> Result<image::RgbaImage, String> {
    use windows::core::Interface;
    use windows::Win32::Graphics::Dxgi::{
        DXGI_ERROR_ACCESS_LOST, DXGI_ERROR_WAIT_TIMEOUT, DXGI_OUTDUPL_FRAME_INFO, IDXGIOutput1,
        IDXGIOutput5, IDXGIOutputDuplication, IDXGIResource,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    };
    let out1: IDXGIOutput1 = output
        .cast()
        .map_err(|e| format!("IDXGIOutput1 cast: {e}"))?;
    // DuplicateOutput1 (on IDXGIOutput5) lists the formats we
    // accept (B8G8R8A8 is the duplication default); some drivers
    // reject the plain call, so try it whenever available.
    let formats = [
        DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_UNORM_SRGB,
        DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    ];
    let out5: Option<IDXGIOutput5> = output.cast().ok();
    let make_dup = |device: &windows::Win32::Graphics::Direct3D11::ID3D11Device| {
        if let Some(ref o5) = out5 {
            if let Ok(d) = o5.DuplicateOutput1(device, 0, &formats) {
                return Ok(d);
            }
        }
        out1
            .DuplicateOutput(device)
            .map_err(|e| format!("DuplicateOutput: {e}"))
    };
    let mut dup: IDXGIOutputDuplication = make_dup(device)?;
    let mut timeouts = 0u32;
    let mut recreated = false;
    // Some drivers deliver an all-black first frame right after
    // DuplicateOutput, before the next compositor present. Accept
    // a few more frames when the sampled image is all black; if
    // it stays black, fail so the caller falls back to GDI instead
    // of returning a black screenshot.
    let mut black_frames = 0u32;
    loop {
        let mut info = DXGI_OUTDUPL_FRAME_INFO::default();
        let mut resource: Option<IDXGIResource> = None;
        match dup.AcquireNextFrame(250, &mut info, &mut resource) {
            Ok(()) => {
                tracing::debug!(
                    "DXGI frame accumulated={} metadata={}",
                    info.AccumulatedFrames,
                    info.TotalMetadataBufferSize
                );
                let tex_res = resource
                    .ok_or_else(|| "AcquireNextFrame returned no resource".to_string())?;
                let tex: windows::Win32::Graphics::Direct3D11::ID3D11Texture2D = tex_res
                    .cast()
                    .map_err(|e| format!("desktop texture cast: {e}"))?;
                let img = dxgi_copy_texture(device, context, &tex);
                let _ = dup.ReleaseFrame();
                let img = img?;
                if image_is_black(&img) {
                    black_frames += 1;
                    if black_frames <= 4 {
                        timeouts = 0;
                        continue;
                    }
                    return Err("DXGI frame is all black".to_string());
                }
                return Ok(img);
            }
            Err(e) => {
                if e.code() == DXGI_ERROR_WAIT_TIMEOUT {
                    timeouts += 1;
                    if timeouts > 8 {
                        return Err("DXGI frame timeout (no new frame in ~2s)".to_string());
                    }
                    continue;
                }
                if e.code() == DXGI_ERROR_ACCESS_LOST && !recreated {
                    recreated = true;
                    timeouts = 0;
                    dup = make_dup(device)
                        .map_err(|e| format!("DuplicateOutput (retry after ACCESS_LOST): {e}"))?;
                    continue;
                }
                return Err(format!("AcquireNextFrame: {e}"));
            }
        }
    }
}

/// True when every sampled pixel is (near-)black in RGB. Alpha is
/// ignored: duplication textures may carry meaningless alpha.
fn image_is_black(img: &image::RgbaImage) -> bool {
    for px in img.as_raw().chunks_exact(4).step_by(997) {
        if px[0] > 8 || px[1] > 8 || px[2] > 8 {
            return false;
        }
    }
    true
}

fn dxgi_copy_texture(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    tex: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
) -> Result<image::RgbaImage, String> {
    // In windows 0.62 GetDesc is an unsafe out-param method; the
    // staging / Map work lives in dxgi_copy_texture_unsafe.
    let mut desc = windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC::default();
    unsafe { tex.GetDesc(&mut desc) };
    let (w, h) = (desc.Width, desc.Height);
    if w == 0 || h == 0 {
        return Err("DXGI texture is empty".to_string());
    }
    unsafe { dxgi_copy_texture_unsafe(device, context, tex, desc, w, h) }
}

unsafe fn dxgi_copy_texture_unsafe(
    device: &windows::Win32::Graphics::Direct3D11::ID3D11Device,
    context: &windows::Win32::Graphics::Direct3D11::ID3D11DeviceContext,
    tex: &windows::Win32::Graphics::Direct3D11::ID3D11Texture2D,
    desc: windows::Win32::Graphics::Direct3D11::D3D11_TEXTURE2D_DESC,
    w: u32,
    h: u32,
) -> Result<image::RgbaImage, String> {
    use windows::Win32::Graphics::Direct3D11::{
        ID3D11Texture2D, D3D11_MAP_READ, D3D11_MAPPED_SUBRESOURCE, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_B8G8R8A8_UNORM_SRGB, DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_R8G8B8A8_UNORM_SRGB,
    };
    let mut staging_desc = desc;
    staging_desc.Usage = D3D11_USAGE_STAGING;
    staging_desc.BindFlags = 0;
    staging_desc.CPUAccessFlags = 0x20000; // D3D11_CPU_ACCESS_READ
    staging_desc.MiscFlags = 0;
    staging_desc.MipLevels = 1;
    staging_desc.ArraySize = 1;
    let mut staging: Option<ID3D11Texture2D> = None;
    device
        .CreateTexture2D(&staging_desc, None, Some(&mut staging))
        .map_err(|e| format!("staging texture: {e}"))?;
    let staging = staging.ok_or_else(|| "staging texture is null".to_string())?;
    context.CopyResource(&staging, tex);
    let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
    context
        .Map(&staging, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
        .map_err(|e| format!("staging Map: {e}"))?;
    let row_pitch = mapped.RowPitch as usize;
    let row_bytes = (w as usize) * 4;
    let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
    for y in 0..h as usize {
        std::ptr::copy_nonoverlapping(
            (mapped.pData as *const u8).add(y * row_pitch),
            buf.as_mut_ptr().add(y * row_bytes),
            row_bytes,
        );
    }
    context.Unmap(&staging, 0);
    match desc.Format {
        DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM_SRGB => {
            for px in buf.chunks_exact_mut(4) {
                px.swap(0, 2); // BGRA -> RGBA
            }
        }
        DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_R8G8B8A8_UNORM_SRGB => {}
        other => {
            return Err(format!("unsupported DXGI format {}", other.0));
        }
    }
    image::RgbaImage::from_raw(w, h, buf)
        .ok_or_else(|| "frame buffer size mismatch".to_string())
}

// ---------------------------------------------------------------------------
// GDI fallback + per-window PrintWindow capture + preview frames
// ---------------------------------------------------------------------------

/// GDI BitBlt of one virtual-desktop region (no CAPTUREBLT flag, so
/// layered windows — including our own overlay — never appear).
pub fn capture_region_rgba(left: i32, top: i32, w: i32, h: i32) -> Result<image::RgbaImage, String> {
    if w <= 0 || h <= 0 {
        return Err(format!("bad region {w}x{h}"));
    }
    unsafe {
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return Err("GetDC failed".into());
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        let blit = BitBlt(mem_dc, 0, 0, w, h, Some(screen_dc), left, top, SRCCOPY);
        let mut result = Err("BitBlt failed".to_string());
        if blit.is_ok() {
            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h, // top-down
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: 0, // BI_RGB
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if lines > 0 {
                for px in buf.chunks_exact_mut(4) {
                    px.swap(0, 2); // BGRA -> RGBA
                }
                result = image::RgbaImage::from_raw(w as u32, h as u32, buf)
                    .ok_or_else(|| "frame buffer size mismatch".to_string());
            } else {
                result = Err("GetDIBits failed".into());
            }
        }
        SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        result
    }
}

/// Outcome of one window capture attempt (frame honesty,
/// section 22.4): a real picture, a picture that must be
/// flagged degraded, or no picture at all.
pub(crate) enum WindowGrab {
    Image(image::RgbaImage),
    Degraded(image::RgbaImage, &'static str),
    Gone,
}

/// Capture one window's own content with PrintWindow
/// (PW_RENDERFULLCONTENT), which reads the window even while it is
/// behind others.
pub(crate) fn capture_window_rgba(raw: isize) -> WindowGrab {
    unsafe {
        let hwnd = HWND(raw as *mut core::ffi::c_void);
        if !IsWindow(Some(hwnd)).as_bool() {
            return WindowGrab::Gone;
        }
        let mut rect = RECT::default();
        if GetWindowRect(hwnd, &mut rect).is_err() {
            return WindowGrab::Gone;
        }
        let (w, h) = (rect.right - rect.left, rect.bottom - rect.top);
        if w <= 0 || h <= 0 || w > 8192 || h > 8192 {
            return WindowGrab::Gone;
        }
        let minimized = IsIconic(hwnd).as_bool();
        let screen_dc = GetDC(None);
        if screen_dc.is_invalid() {
            return WindowGrab::Gone;
        }
        let mem_dc = CreateCompatibleDC(Some(screen_dc));
        let bmp = CreateCompatibleBitmap(screen_dc, w, h);
        let old = SelectObject(mem_dc, HGDIOBJ(bmp.0));
        let ok = PrintWindow(hwnd, mem_dc, PRINT_WINDOW_FLAGS(2)).as_bool();
        let mut result = WindowGrab::Gone;
        if ok {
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
            let mut buf = vec![0u8; (w as usize) * (h as usize) * 4];
            let lines = GetDIBits(
                mem_dc,
                bmp,
                0,
                h as u32,
                Some(buf.as_mut_ptr() as *mut core::ffi::c_void),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if lines > 0 {
                for px in buf.chunks_exact_mut(4) {
                    px.swap(0, 2); // BGRA -> RGBA
                    px[3] = 255;
                }
                if let Some(img) = image::RgbaImage::from_raw(w as u32, h as u32, buf) {
                    result = if minimized {
                        WindowGrab::Degraded(img, "stale: window minimized")
                    } else if image_is_black(&img) {
                        WindowGrab::Degraded(img, "all-black: protected content")
                    } else {
                        WindowGrab::Image(img)
                    };
                }
            }
        }
        SelectObject(mem_dc, old);
        let _ = DeleteObject(HGDIOBJ(bmp.0));
        let _ = DeleteDC(mem_dc);
        ReleaseDC(None, screen_dc);
        result
    }
}

/// Preview frames fit inside this box (the preview window's image
/// area is 440 px wide; see preview.rs).
pub const PREVIEW_W: u32 = 440;
pub const PREVIEW_H: u32 = 300;

fn fit_preview(img: image::RgbaImage) -> (Vec<u8>, u32, u32) {
    let (w, h) = (img.width(), img.height());
    let s = (PREVIEW_W as f64 / w as f64)
        .min(PREVIEW_H as f64 / h as f64)
        .min(1.0);
    if s < 1.0 {
        let nw = ((w as f64 * s).round() as u32).max(1);
        let nh = ((h as f64 * s).round() as u32).max(1);
        let out = image::imageops::resize(&img, nw, nh, image::imageops::FilterType::Triangle);
        (out.into_raw(), nw, nh)
    } else {
        (img.into_raw(), w, h)
    }
}

/// Capture for the action preview window: the target window's own
/// content when a target is known (UIA actions), else the primary
/// monitor. Does NOT touch the shared scale state.
/// Bounded window capture for the preview path: PrintWindow is
/// a synchronous WM_PRINT to the target's thread and can block
/// indefinitely on a busy browser window, which would wedge the
/// single preview capture worker (no further previews, ever).
/// On timeout the capture reports Gone (screen fallback) and
/// the stuck thread is abandoned to the OS.
fn capture_window_rgba_timed(raw: isize, timeout: std::time::Duration) -> WindowGrab {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(capture_window_rgba(raw));
    });
    rx.recv_timeout(timeout).unwrap_or(WindowGrab::Gone)
}

pub fn grab_preview_rgba(target_hwnd: isize) -> Option<(Vec<u8>, u32, u32)> {
    if target_hwnd != 0 {
        match capture_window_rgba_timed(target_hwnd, std::time::Duration::from_secs(2)) {
            WindowGrab::Image(img) | WindowGrab::Degraded(img, _) => {
                return Some(fit_preview(img));
            }
            WindowGrab::Gone => {}
        }
    }
    let (img, _, _, _) = grab_fullres(&CaptureTarget::Primary).ok()?;
    Some(fit_preview(img))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn backend_pref_parse_cases() {
        assert_eq!(BackendPref::parse("auto"), Some(BackendPref::Auto));
        assert_eq!(BackendPref::parse("DXGI"), Some(BackendPref::Dxgi));
        assert_eq!(BackendPref::parse(" gdi "), Some(BackendPref::Gdi));
        assert_eq!(BackendPref::parse("wgc"), None);
        assert_eq!(BackendPref::parse(""), None);
        assert_eq!(BackendPref::Gdi.as_str(), "gdi");
    }

    #[test]
    fn capped_scale_cases() {
        // Under both caps (and at the width cap): no downscale.
        assert_eq!(capped_scale(1280, 720), 1.0);
        assert_eq!(capped_scale(800, 600), 1.0);
        // Width cap binds on a wide image.
        let s = capped_scale(3840, 2160);
        assert!((s - 1280.0 / 3840.0).abs() < 1e-9, "s={s}");
        // Pixel cap binds on a tall narrow image under MAX_WIDTH.
        let s = capped_scale(800, 4000);
        assert!((s - (2_073_600f64 / 3_200_000f64).sqrt()).abs() < 1e-9, "s={s}");
        // Both caps exceeded: the harder binding wins.
        let s = capped_scale(2560, 1440);
        assert!((s - 0.5).abs() < 1e-9, "s={s}");
    }

    #[test]
    fn image_is_black_cases() {
        let black = image::RgbaImage::from_pixel(8, 8, image::Rgba([0, 0, 0, 255]));
        assert!(image_is_black(&black));
        // Boundary: channel value 8 is still black, 9 is not.
        let edge8 = image::RgbaImage::from_pixel(8, 8, image::Rgba([8, 8, 8, 255]));
        assert!(image_is_black(&edge8));
        // Sampling always includes pixel 0.
        let mut lit = image::RgbaImage::from_pixel(40, 40, image::Rgba([0, 0, 0, 255]));
        lit.put_pixel(0, 0, image::Rgba([9, 0, 0, 255]));
        assert!(!image_is_black(&lit));
    }
}

#[cfg(test)]
mod region_clip_tests {
    use super::*;

    #[test]
    fn clip_cases() {
        // Fully inside.
        assert_eq!(clip_region(0, 0, 100, 100, 20, 30, 10, 10), Some((20, 30, 10, 10)));
        // Partially outside top-left: clipped to the corner.
        assert_eq!(clip_region(0, 0, 100, 100, -10, -5, 30, 20), Some((0, 0, 20, 15)));
        // Partially outside bottom-right.
        assert_eq!(clip_region(0, 0, 100, 100, 90, 90, 30, 30), Some((90, 90, 10, 10)));
        // Non-zero virtual-desktop origin.
        assert_eq!(
            clip_region(-1920, 10, 3840, 1080, -2000, 0, 200, 50),
            Some((-1920, 10, 120, 40))
        );
        // Fully outside and degenerate requests.
        assert_eq!(clip_region(0, 0, 100, 100, 200, 0, 10, 10), None);
        assert_eq!(clip_region(0, 0, 100, 100, 10, 10, 0, 10), None);
    }
}
