//! MCP server: ServerHandler implementation and tool dispatch.
//! Tool names, arguments and result shapes mirror the Python server.

use std::sync::Arc;

use base64::Engine;
use rmcp::model::{
    CallToolRequestParams, CallToolResponse, CallToolResult, ContentBlock, Implementation,
    ListToolsResult, PaginatedRequestParams, ServerCapabilities, ServerConfig, Tool,
};
use rmcp::service::RequestContext;
use rmcp::{ErrorData as McpError, RoleServer, ServerHandler};
use serde_json::{json, Map, Value};

use crate::audit;
use crate::capture;
use crate::config::{Config, Profile};
use crate::input;
use crate::state::Shared;
use crate::uia;
use crate::win;

#[derive(Clone)]
pub struct CuServer {
    shared: Arc<Shared>,
}

impl CuServer {
    pub fn new(shared: Arc<Shared>) -> Self {
        Self { shared }
    }

    fn tools() -> Vec<Tool> {
        let schema = |v: Value| v.as_object().unwrap().clone();
        let empty = || schema(json!({"type": "object", "properties": {}}));
        vec![
            Tool::new(
                "operation_begin",
                "Begin an operation session: clears any ESC cancellation and shows the on-screen overlay (blue glow frame + toast) so the user can see that muse is operating. Call before a run of actions.",
                schema(json!({"type": "object", "properties": {
                    "label": {"type": "string", "default": ""}}})),
            ),
            Tool::new(
                "operation_end",
                "End the operation session and hide the overlay.",
                empty(),
            ),
            Tool::new(
                "operation_status",
                "Operation/overlay state: active, cancelled, overlay visible.",
                empty(),
            ),
            Tool::new(
                "screenshot",
                "Capture a monitor, a window, or the full virtual desktop. Targets: `monitor` (0-based index from screen_info; default primary), `hwnd` (from list_windows; captured with PrintWindow, works on covered windows), or `virtual_desktop: true` (all monitors stitched). Returns a PNG plus a text line stating the target, its real-pixel origin in virtual-desktop coordinates, real and scaled sizes, and scale. A downscaled copy (at most 1280 px wide) is returned by default for token economy; set `scale_down: false` for full resolution. Give mouse coordinates in the returned image's pixel space; they map back via that capture's explicit target/origin/scale (or set `real_coordinates: true` on mouse tools to pass real virtual-desktop pixels directly).",
                schema(json!({"type": "object", "properties": {
                    "monitor": {"type": "integer"},
                    "hwnd": {"type": "integer"},
                    "virtual_desktop": {"type": "boolean", "default": false},
                    "scale_down": {"type": "boolean", "default": true}}})),
            ),
            Tool::new(
                "screen_info",
                "All monitors (index, device, virtual-desktop position/size, DPI scale, primary flag), the virtual-desktop bounding rect, the most recent screenshot's explicit target/origin/scale, and the cursor's real position.",
                empty(),
            ),
            Tool::new(
                "mouse_move",
                "Move the cursor to (x, y) in the most recent screenshot's pixel space (or real virtual-desktop pixels with `real_coordinates: true`).",
                schema(json!({"type": "object", "properties": {
                    "x": {"type": "integer"}, "y": {"type": "integer"},
                    "real_coordinates": {"type": "boolean", "default": false}},
                    "required": ["x", "y"]})),
            ),
            Tool::new(
                "click",
                "Click at (x, y) in the most recent screenshot's pixel space (or real virtual-desktop pixels with `real_coordinates: true`).",
                schema(json!({"type": "object", "properties": {
                    "x": {"type": "integer"}, "y": {"type": "integer"},
                    "button": {"type": "string", "default": "left"},
                    "clicks": {"type": "integer", "default": 1},
                    "real_coordinates": {"type": "boolean", "default": false}},
                    "required": ["x", "y"]})),
            ),
            Tool::new(
                "drag",
                "Drag from (x1, y1) to (x2, y2) in the most recent screenshot's pixel space (or real virtual-desktop pixels with `real_coordinates: true`).",
                schema(json!({"type": "object", "properties": {
                    "x1": {"type": "integer"}, "y1": {"type": "integer"},
                    "x2": {"type": "integer"}, "y2": {"type": "integer"},
                    "duration": {"type": "number", "default": 0.5},
                    "real_coordinates": {"type": "boolean", "default": false}},
                    "required": ["x1", "y1", "x2", "y2"]})),
            ),
            Tool::new(
                "scroll",
                "Scroll the wheel. Positive amount scrolls up, negative down. Optionally move to (x, y) first (most recent screenshot coordinates, or real pixels with `real_coordinates: true`).",
                schema(json!({"type": "object", "properties": {
                    "amount": {"type": "integer"},
                    "x": {"type": "integer", "default": -1},
                    "y": {"type": "integer", "default": -1},
                    "real_coordinates": {"type": "boolean", "default": false}},
                    "required": ["amount"]})),
            ),
            Tool::new(
                "key_press",
                "Press a key or shortcut, e.g. 'enter', 'ctrl+c', 'alt+tab', 'win+r', 'ctrl+shift+esc'. Key names follow pyautogui conventions. Note: pressing ESC also triggers the user's cancel, by design.",
                schema(json!({"type": "object", "properties": {
                    "keys": {"type": "string"}}, "required": ["keys"]})),
            ),
            Tool::new(
                "type_text",
                "Type text at the current focus. Pasted via the clipboard (Ctrl+V), so Japanese and other Unicode text works. Note: this replaces the clipboard contents.",
                schema(json!({"type": "object", "properties": {
                    "text": {"type": "string"}}, "required": ["text"]})),
            ),
            Tool::new(
                "list_windows",
                "List visible windows with non-empty titles (hwnd + title).",
                empty(),
            ),
            Tool::new(
                "focus_window",
                "Bring the first visible window whose title contains `title` (case-insensitive) to the foreground.",
                schema(json!({"type": "object", "properties": {
                    "title": {"type": "string"}}, "required": ["title"]})),
            ),
            Tool::new(
                "list_elements",
                "Read a window's UI Automation control tree (no screenshot needed). Give `hwnd` from list_windows, or a `title` substring. Each element has a `ref` (valid ~2 minutes) usable with get_element_text / invoke_element / set_element_value, its name, control type, real-pixel rect, and the patterns it supports. Works on background windows. Large trees are capped by max_depth / max_items; prune drops anonymous non-actionable leaves.",
                schema(json!({"type": "object", "properties": {
                    "hwnd": {"type": "integer"},
                    "title": {"type": "string"},
                    "max_depth": {"type": "integer", "default": 8},
                    "max_items": {"type": "integer", "default": 500},
                    "prune": {"type": "boolean", "default": true}}})),
            ),
            Tool::new(
                "get_element_text",
                "Read an element's text via its Value or Text pattern. Password elements never return their value.",
                schema(json!({"type": "object", "properties": {
                    "ref": {"type": "string"}}, "required": ["ref"]})),
            ),
            Tool::new(
                "invoke_element",
                "Act on an element without moving the mouse or focusing its window: pattern is one of invoke (default), toggle, select, expand, collapse — whichever the element listed in list_elements.",
                schema(json!({"type": "object", "properties": {
                    "ref": {"type": "string"},
                    "pattern": {"type": "string", "default": "invoke"}},
                    "required": ["ref"]})),
            ),
            Tool::new(
                "set_element_value",
                "Set an element's text via its Value pattern. Does not use the clipboard and does not focus the window. Refused for password and read-only elements.",
                schema(json!({"type": "object", "properties": {
                    "ref": {"type": "string"},
                    "value": {"type": "string"}},
                    "required": ["ref", "value"]})),
            ),
            Tool::new(
                "exec",
                "Run a one-shot command in cmd or PowerShell (no window). Returns exit_code, stdout, stderr (each capped, tail kept) and timed_out. `shell` is 'cmd' (default) or 'powershell'. observe refuses; guided refuses.",
                schema(json!({"type": "object", "properties": {
                    "command": {"type": "string"},
                    "shell": {"type": "string", "default": "cmd"},
                    "timeout_s": {"type": "number", "default": 60}},
                    "required": ["command"]})),
            ),
            Tool::new(
                "shell_open",
                "Open a persistent named shell session ('cmd' default or 'powershell') in the interactive session. State persists across shell_send calls.",
                schema(json!({"type": "object", "properties": {
                    "name": {"type": "string"},
                    "shell": {"type": "string", "default": "cmd"}},
                    "required": ["name"]})),
            ),
            Tool::new(
                "shell_send",
                "Send input (one or more lines) to a persistent shell session and collect output until it goes quiet (quiet window ~400 ms) or timeout_s elapses.",
                schema(json!({"type": "object", "properties": {
                    "name": {"type": "string"},
                    "input": {"type": "string"},
                    "timeout_s": {"type": "number", "default": 15}},
                    "required": ["name", "input"]})),
            ),
            Tool::new(
                "shell_list",
                "List persistent shell sessions (name, shell, pid, uptime, alive).",
                empty(),
            ),
            Tool::new(
                "shell_close",
                "Close a persistent shell session and terminate its process.",
                schema(json!({"type": "object", "properties": {
                    "name": {"type": "string"}}, "required": ["name"]})),
            ),
            Tool::new(
                "read_file",
                "Read a file inside the jail (user profile + [files] roots in config) as base64, chunked by offset+length (default chunk 4 MiB, max 16 MiB). Returns path, offset, data_b64, bytes_read, total_size, eof. Paths outside the jail are hard errors. Relative paths resolve under the user profile.",
                schema(json!({"type": "object", "properties": {
                    "path": {"type": "string"},
                    "offset": {"type": "integer", "default": 0},
                    "length": {"type": "integer"}},
                    "required": ["path"]})),
            ),
            Tool::new(
                "write_file",
                "Write base64 data to a file inside the jail at byte offset (default 0), creating parent directories. Chunked writes at successive offsets transfer multi-MB files byte-exact. Paths outside the jail are hard errors.",
                schema(json!({"type": "object", "properties": {
                    "path": {"type": "string"},
                    "data": {"type": "string"},
                    "offset": {"type": "integer", "default": 0}},
                    "required": ["path", "data"]})),
            ),
            Tool::new(
                "list_dir",
                "List a directory inside the file jail (default: user profile). Entries carry name, type and size.",
                schema(json!({"type": "object", "properties": {
                    "path": {"type": "string"}}})),
            ),
            Tool::new(
                "clipboard_get",
                "Read the clipboard as text.",
                empty(),
            ),
            Tool::new(
                "clipboard_set",
                "Set the clipboard text.",
                schema(json!({"type": "object", "properties": {
                    "text": {"type": "string"}}, "required": ["text"]})),
            ),
            Tool::new(
                "find_text",
                "OCR search (Windows.Media.Ocr) for `text` over a screenshot or region. Targets as in screenshot (monitor/hwnd/virtual_desktop), plus optional `region` {x,y,width,height} in real virtual-desktop pixels. Returns matches with text and real-pixel rect/center coordinates.",
                schema(json!({"type": "object", "properties": {
                    "text": {"type": "string"},
                    "monitor": {"type": "integer"},
                    "hwnd": {"type": "integer"},
                    "virtual_desktop": {"type": "boolean", "default": false},
                    "region": {"type": "object", "properties": {
                        "x": {"type": "integer"}, "y": {"type": "integer"},
                        "width": {"type": "integer"}, "height": {"type": "integer"}}}},
                    "required": ["text"]})),
            ),
            Tool::new(
                "window_list",
                "Alias of list_windows: visible windows with hwnd and title.",
                empty(),
            ),
            Tool::new(
                "window_op",
                "Operate on a window addressed by `hwnd` or `title` substring: op is minimize|maximize|restore|close|move|resize|move_resize|focus. move/resize take real-pixel x/y/width/height (omitted values keep current geometry).",
                schema(json!({"type": "object", "properties": {
                    "op": {"type": "string"},
                    "hwnd": {"type": "integer"},
                    "title": {"type": "string"},
                    "x": {"type": "integer"}, "y": {"type": "integer"},
                    "width": {"type": "integer"}, "height": {"type": "integer"}},
                    "required": ["op"]})),
            ),
            Tool::new(
                "desktop_list",
                "All virtual desktops with GUID ids, names, is_current and window counts; `source` says whether the internal manager or the public-API fallback answered.",
                empty(),
            ),
            Tool::new(
                "desktop_switch",
                "Switch virtual desktop: by `index` (position in desktop_list) or by adjacent `direction` (left|right; right at the end creates a new desktop, like the OS shortcut).",
                schema(json!({"type": "object", "properties": {
                    "direction": {"type": "string"},
                    "index": {"type": "integer"}}})),
            ),
            Tool::new(
                "desktop_move_window",
                "Move a window (by hwnd or title) to a virtual desktop given by `desktop_id` (from desktop_list) or `desktop_index` (position in the desktop_list snapshot).",
                schema(json!({"type": "object", "properties": {
                    "hwnd": {"type": "integer"},
                    "title": {"type": "string"},
                    "desktop_id": {"type": "string"},
                    "desktop_index": {"type": "integer"}}})),
            ),
            Tool::new(
                "presence",
                "Generic presence signals: seconds since last input, session lock state, foreground window/process, cursor position. Never gated.",
                empty(),
            ),
        ]
    }

    /// Screenshot with the operation overlay briefly suspended, so
    /// captures never contain the frame/toast.
    fn grab_clean(
        &self,
        target: &capture::CaptureTarget,
        scale_down: bool,
    ) -> Result<capture::Screenshot, String> {
        {
            let mut op = self.shared.op.lock().unwrap();
            op.suspend += 1;
        }
        std::thread::sleep(std::time::Duration::from_millis(180));
        let result = capture::grab(&self.shared, target, scale_down);
        {
            let mut op = self.shared.op.lock().unwrap();
            op.suspend = op.suspend.saturating_sub(1);
        }
        result
    }

    /// Resolve `screenshot`/`find_text` target arguments to a
    /// CaptureTarget. Precedence: virtual_desktop > hwnd > monitor
    /// > primary.
    fn capture_target(a: &Map<String, Value>) -> capture::CaptureTarget {
        let gb = |k: &str, d: bool| a.get(k).and_then(|v| v.as_bool()).unwrap_or(d);
        let gi = |k: &str| a.get(k).and_then(|v| v.as_i64());
        if gb("virtual_desktop", false) {
            capture::CaptureTarget::VirtualDesktop
        } else if let Some(h) = gi("hwnd") {
            if h != 0 {
                return capture::CaptureTarget::Window(h as isize);
            }
            capture::CaptureTarget::Primary
        } else if let Some(m) = gi("monitor") {
            capture::CaptureTarget::Monitor(m.clamp(0, i64::MAX) as usize)
        } else {
            capture::CaptureTarget::Primary
        }
    }

    /// The decision pipeline every call passes through:
    /// operation tools handle themselves; read-only tools just mark
    /// activity; action tools face, in order, the ESC cancel
    /// (CANCELLED:), the local-arm gate and the permission profile
    /// (REFUSED:). Every call is audit-logged with its decision.
    fn dispatch(&self, name: &str, args: Option<&Map<String, Value>>) -> CallToolResult {
        let cfg = self.shared.config.read().unwrap().clone();
        let summary = audit::summarize_args(name, args);
        let log = |decision: &str| {
            if cfg.audit_enabled {
                audit::log(
                    &self.shared.audit_path,
                    name,
                    cfg.profile.as_str(),
                    decision,
                    &summary,
                );
            }
        };
        const READ_ONLY: [&str; 13] = [
            "screenshot", "screen_info", "list_windows", "window_list", "list_elements",
            "get_element_text", "read_file", "list_dir", "clipboard_get", "find_text",
            "presence", "desktop_list", "shell_list",
        ];
        if matches!(name, "operation_begin" | "operation_end" | "operation_status") {
            let (result, decision) = self.dispatch_op(name, args, &cfg);
            log(decision);
            return result;
        }
        if READ_ONLY.contains(&name) {
            self.shared.op_touch();
            let result = self.dispatch_body(name, args);
            log("ok");
            return result;
        }
        // Action tools.
        if let Some(msg) = self.shared.op_gate() {
            log("cancelled");
            return CallToolResult::success(vec![ContentBlock::text(msg)]);
        }
        if cfg.require_local_arm && !self.shared.op.lock().unwrap().armed {
            log("refused");
            return CallToolResult::success(vec![ContentBlock::text(
                "REFUSED: local arm required \u{2014} the PC user must press F9 after operation_begin before input is accepted",
            )]);
        }
        // Coordinate actions: keep the preview window hidden for
        // the whole check + action. The preview is not
        // click-through (it carries buttons) and is invisible in
        // the agent's own screenshots, so without this the agent's
        // clicks in the top-right corner would land on the preview
        // itself — and the guided point check would see
        // 'winmuse.exe' there and refuse.
        let _pv_guard = if matches!(name, "click" | "drag" | "scroll") {
            Some(crate::preview::SuspendGuard::new(&self.shared))
        } else {
            None
        };
        if let Some(reason) = self.profile_check(name, args, &cfg) {
            log("refused");
            return CallToolResult::success(vec![ContentBlock::text(format!(
                "REFUSED: {reason}"
            ))]);
        }
        // Presence gate (fork spec section 5): GUI actions only.
        // Non-GUI tools (exec, shells, files) stay available as the
        // fallback the spec intends; read tools never reach here.
        const GATED_TOOLS: [&str; 13] = [
            "mouse_move", "click", "drag", "scroll", "key_press", "type_text",
            "focus_window", "invoke_element", "set_element_value",
            "clipboard_set", "window_op", "desktop_switch", "desktop_move_window",
        ];
        if GATED_TOOLS.contains(&name) {
            if let Some(reason) =
                crate::presence::gate_reason(cfg.gui_gate, cfg.gate_idle_seconds)
            {
                log("gated");
                return CallToolResult::success(vec![ContentBlock::text(format!(
                    "GATED: {reason} \u{2014} GUI actions are paused while the user may be present; non-GUI tools (exec, shell, files) still work"
                ))]);
            }
        }
        let result = self.dispatch_body(name, args);
        log("ok");
        if result.is_error != Some(true) {
            crate::preview::queue_after_action(&self.shared, name, args);
        }
        result
    }

    fn dispatch_body(&self, name: &str, args: Option<&Map<String, Value>>) -> CallToolResult {
        let empty_map = Map::new();
        let a = args.unwrap_or(&empty_map);
        let gi = |k: &str, dflt: i64| a.get(k).and_then(|v| v.as_i64()).unwrap_or(dflt);
        let gf = |k: &str, dflt: f64| a.get(k).and_then(|v| v.as_f64()).unwrap_or(dflt);
        let gs = |k: &str, dflt: &str| {
            a.get(k).and_then(|v| v.as_str()).unwrap_or(dflt).to_string()
        };
        let gb = |k: &str, dflt: bool| a.get(k).and_then(|v| v.as_bool()).unwrap_or(dflt);
        let text = |s: String| CallToolResult::success(vec![ContentBlock::text(s)]);
        let err = |s: String| CallToolResult::error(vec![ContentBlock::text(s)]);

        match name {
            "screenshot" => {
                let target = Self::capture_target(a);
                let scale_down = gb("scale_down", true);
                match self.grab_clean(&target, scale_down) {
                    Ok(shot) => {
                        let info = format!(
                            "target={} origin=({},{}) real={}x{} scaled={}x{} scale={:.4} \
                             (mouse coordinates are in this image's pixel space; \
                             real = origin + coord/scale, or set real_coordinates=true \
                             on mouse tools for real virtual-desktop pixels)",
                            shot.target,
                            shot.origin_x,
                            shot.origin_y,
                            shot.real_w,
                            shot.real_h,
                            shot.scaled_w,
                            shot.scaled_h,
                            shot.scale
                        );
                        let b64 = base64::engine::general_purpose::STANDARD.encode(&shot.png);
                        CallToolResult::success(vec![ContentBlock::image(b64, "image/png"), ContentBlock::text(info)])
                    }
                    Err(e) => err(format!("screenshot failed: {e}")),
                }
            }
            "screen_info" => {
                let monitors = crate::monitors::list_monitors();
                let (vl, vt, vw, vh) = crate::monitors::virtual_desktop_rect(&monitors);
                let primary = monitors.iter().find(|m| m.primary);
                let st = self.shared.scale.lock().unwrap();
                let (cx, cy) = win::cursor_pos();
                let last_capture = if st.scale > 0.0 {
                    json!({
                        "target": st.target,
                        "origin_x": st.origin_x,
                        "origin_y": st.origin_y,
                        "real_width": st.real_w,
                        "real_height": st.real_h,
                        "scaled_width": st.scaled_w,
                        "scaled_height": st.scaled_h,
                        "scale": st.scale,
                    })
                } else {
                    Value::Null
                };
                text(json!({
                    "monitors": monitors.iter().map(|m| json!({
                        "index": m.index,
                        "device": m.device_name,
                        "left": m.left,
                        "top": m.top,
                        "width": m.width,
                        "height": m.height,
                        "primary": m.primary,
                        "dpi_x": m.dpi_x,
                        "dpi_y": m.dpi_y,
                        "scale_factor": m.scale_factor(),
                    })).collect::<Vec<_>>(),
                    "virtual_desktop": {"left": vl, "top": vt, "width": vw, "height": vh},
                    "primary_index": primary.map(|m| m.index),
                    "real_width": primary.map(|m| m.width).unwrap_or(0),
                    "real_height": primary.map(|m| m.height).unwrap_or(0),
                    "last_capture": last_capture,
                    "scale": if st.scale > 0.0 { st.scale } else { 1.0 },
                    "cursor_real": [cx, cy],
                })
                .to_string())
            }
            "mouse_move" => {
                let (rx, ry) = self.shared.to_real_explicit(gi("x", 0), gi("y", 0), gb("real_coordinates", false));
                match input::move_to(rx, ry) {
                    Ok(()) => text(format!("cursor at real ({rx}, {ry})")),
                    Err(e) => err(e),
                }
            }
            "click" => {
                let (rx, ry) = self.shared.to_real_explicit(gi("x", 0), gi("y", 0), gb("real_coordinates", false));
                let button = gs("button", "left");
                let clicks = gi("clicks", 1);
                match input::click(rx, ry, &button, clicks) {
                    Ok(()) => text(format!("clicked {button} x{clicks} at real ({rx}, {ry})")),
                    Err(e) => err(e),
                }
            }
            "drag" => {
                let real = gb("real_coordinates", false);
                let (rx1, ry1) = self.shared.to_real_explicit(gi("x1", 0), gi("y1", 0), real);
                let (rx2, ry2) = self.shared.to_real_explicit(gi("x2", 0), gi("y2", 0), real);
                match input::drag(rx1, ry1, rx2, ry2, gf("duration", 0.5)) {
                    Ok(()) => text(format!("dragged real ({rx1}, {ry1}) -> ({rx2}, {ry2})")),
                    Err(e) => err(e),
                }
            }
            "scroll" => {
                let (x, y) = (gi("x", -1), gi("y", -1));
                let at = if x >= 0 && y >= 0 {
                    Some(self.shared.to_real_explicit(x, y, gb("real_coordinates", false)))
                } else {
                    None
                };
                let amount = gi("amount", 0);
                match input::scroll(amount, at) {
                    Ok(()) => text(format!("scrolled {amount}")),
                    Err(e) => err(e),
                }
            }
            "key_press" => match input::key_press(&gs("keys", "")) {
                Ok(joined) => text(format!("pressed {joined}")),
                Err(e) => err(e),
            },
            "type_text" => match input::type_text(&gs("text", "")) {
                Ok(n) => text(format!("pasted {n} chars")),
                Err(e) => err(e),
            },
            "list_windows" => {
                let list: Vec<Value> = win::list_windows()
                    .into_iter()
                    .map(|(hwnd, title)| json!({"hwnd": hwnd, "title": title}))
                    .collect();
                text(Value::Array(list).to_string())
            }
            "focus_window" => match win::focus_window(&gs("title", "")) {
                Ok(msg) => text(msg),
                Err(e) => err(e),
            },
            "list_elements" => {
                let hwnd = if a.get("hwnd").and_then(|v| v.as_i64()).is_some() {
                    gi("hwnd", 0) as isize
                } else {
                    let title = gs("title", "");
                    match win::list_windows()
                        .into_iter()
                        .find(|(_, t)| t.to_lowercase().contains(&title.to_lowercase()) && !title.is_empty())
                    {
                        Some((h, _)) => h,
                        None => {
                            return err(format!(
                                "no window with a title containing '{title}' (or pass hwnd from list_windows)"
                            ))
                        }
                    }
                };
                let max_depth = gi("max_depth", 8).clamp(1, 32) as usize;
                let max_items = gi("max_items", 500).clamp(1, 5000) as usize;
                let prune = a.get("prune").and_then(|v| v.as_bool()).unwrap_or(true);
                match uia::list_elements(hwnd, max_depth, max_items, prune) {
                    Ok(s) => text(s),
                    Err(e) => err(e),
                }
            }
            "get_element_text" => match uia::get_element_text(&gs("ref", "")) {
                Ok(s) => text(s),
                Err(e) => err(e),
            },
            "invoke_element" => match uia::invoke_element(&gs("ref", ""), &gs("pattern", "invoke")) {
                Ok(s) => text(s),
                Err(e) => err(e),
            },
            "set_element_value" => match uia::set_element_value(&gs("ref", ""), &gs("value", "")) {
                Ok(s) => text(s),
                Err(e) => err(e),
            },
            "exec" => match crate::exec::exec_oneshot(
                &gs("command", ""),
                &gs("shell", "cmd"),
                gf("timeout_s", 60.0),
            ) {
                Ok((code, stdout, stderr, timed_out)) => text(json!({
                    "exit_code": code,
                    "stdout": stdout,
                    "stderr": stderr,
                    "timed_out": timed_out,
                })
                .to_string()),
                Err(e) => err(e),
            },
            "shell_open" => match crate::exec::shell_open(
                &self.shared.shells,
                &gs("name", ""),
                &gs("shell", "cmd"),
            ) {
                Ok(s) => text(s),
                Err(e) => err(e),
            },
            "shell_send" => match crate::exec::shell_send(
                &self.shared.shells,
                &gs("name", ""),
                &gs("input", ""),
                gf("timeout_s", 15.0),
                400,
            ) {
                Ok(s) => text(json!({"output": s}).to_string()),
                Err(e) => err(e),
            },
            "shell_list" => {
                let list: Vec<Value> = crate::exec::shell_list(&self.shared.shells)
                    .into_iter()
                    .map(|(name, shell, pid, uptime_s, alive)| {
                        json!({"name": name, "shell": shell, "pid": pid,
                               "uptime_s": (uptime_s * 10.0).round() / 10.0, "alive": alive})
                    })
                    .collect();
                text(Value::Array(list).to_string())
            }
            "shell_close" => match crate::exec::shell_close(&self.shared.shells, &gs("name", "")) {
                Ok(s) => text(s),
                Err(e) => err(e),
            },
            "read_file" => {
                let cfg = self.shared.config.read().unwrap().clone();
                let length = a
                    .get("length")
                    .and_then(|v| v.as_i64())
                    .map(|l| l.max(0) as u64);
                match crate::files::read_file(&cfg, &gs("path", ""), gi("offset", 0).max(0) as u64, length) {
                    Ok(r) => text(json!({
                        "path": r.path.display().to_string(),
                        "offset": r.offset,
                        "data_b64": base64::engine::general_purpose::STANDARD.encode(&r.data),
                        "bytes_read": r.data.len(),
                        "total_size": r.total_size,
                        "eof": r.eof,
                    })
                    .to_string()),
                    Err(e) => err(e),
                }
            }
            "write_file" => {
                let cfg = self.shared.config.read().unwrap().clone();
                match crate::files::write_file(
                    &cfg,
                    &gs("path", ""),
                    &gs("data", ""),
                    gi("offset", 0).max(0) as u64,
                ) {
                    Ok((path, wrote, total)) => text(json!({
                        "path": path.display().to_string(),
                        "wrote": wrote,
                        "offset": gi("offset", 0).max(0),
                        "total_size": total,
                    })
                    .to_string()),
                    Err(e) => err(e),
                }
            }
            "list_dir" => {
                let cfg = self.shared.config.read().unwrap().clone();
                let p = a.get("path").and_then(|v| v.as_str());
                match crate::files::list_dir(&cfg, p) {
                    Ok((path, entries)) => {
                        let list: Vec<Value> = entries
                            .into_iter()
                            .map(|(name, is_dir, size)| {
                                json!({"name": name, "type": if is_dir { "dir" } else { "file" }, "size": size})
                            })
                            .collect();
                        text(json!({"path": path.display().to_string(), "entries": list}).to_string())
                    }
                    Err(e) => err(e),
                }
            }
            "clipboard_get" => match input::clipboard_get_text() {
                Ok(t) => text(json!({"text": t}).to_string()),
                Err(e) => err(e),
            },
            "clipboard_set" => {
                let t = gs("text", "");
                match input::clipboard_set_text(&t) {
                    Ok(()) => text(format!("clipboard set ({} chars)", t.chars().count())),
                    Err(e) => err(e),
                }
            }
            "find_text" => {
                let query = gs("text", "");
                if query.trim().is_empty() {
                    err("find_text requires non-empty text".to_string())
                } else {
                    let target = Self::capture_target(a);
                    match capture::grab_fullres(&target) {
                        Ok((img, ox, oy)) => {
                            let (mut work, mut crop_ox, mut crop_oy) = (img, 0i32, 0i32);
                            if let Some(r) = a.get("region").and_then(|v| v.as_object()) {
                                let ri = |obj: &Map<String, Value>, k: &str, d: i64| {
                                    obj.get(k).and_then(|v| v.as_i64()).unwrap_or(d)
                                };
                                let rx = ri(r, "x", ox as i64 + 0);
                                let ry = ri(r, "y", oy as i64 + 0);
                                let rw = ri(r, "width", 0).max(0);
                                let rh = ri(r, "height", 0).max(0);
                                let ix = (rx - ox as i64).clamp(0, work.width() as i64);
                                let iy = (ry - oy as i64).clamp(0, work.height() as i64);
                                let iw = rw.min(work.width() as i64 - ix).max(0);
                                let ih = rh.min(work.height() as i64 - iy).max(0);
                                if iw <= 0 || ih <= 0 {
                                    return err("find_text region is empty or outside the capture".to_string());
                                }
                                work = image::imageops::crop_imm(
                                    &work, ix as u32, iy as u32, iw as u32, ih as u32,
                                )
                                .to_image();
                                crop_ox = ix as i32;
                                crop_oy = iy as i32;
                            }
                            match crate::ocr::find_text(&work, &query) {
                                Ok(matches) => {
                                    let list: Vec<Value> = matches
                                        .iter()
                                        .map(|m| {
                                            let x = ox as f64 + crop_ox as f64 + m.x;
                                            let y = oy as f64 + crop_oy as f64 + m.y;
                                            let r1 = |v: f64| (v * 10.0).round() / 10.0;
                                            json!({
                                                "text": m.text,
                                                "x": r1(x), "y": r1(y),
                                                "width": r1(m.width), "height": r1(m.height),
                                                "center_x": r1(m.center_x() + ox as f64 + crop_ox as f64),
                                                "center_y": r1(m.center_y() + oy as f64 + crop_oy as f64),
                                            })
                                        })
                                        .collect();
                                    text(json!({
                                        "query": query,
                                        "target": target.describe(),
                                        "origin_x": ox, "origin_y": oy,
                                        "matches": list,
                                    })
                                    .to_string())
                                }
                                Err(e) => err(e),
                            }
                        }
                        Err(e) => err(format!("find_text capture failed: {e}")),
                    }
                }
            }
            "window_list" => {
                let list: Vec<Value> = win::list_windows()
                    .into_iter()
                    .map(|(hwnd, title)| json!({"hwnd": hwnd, "title": title}))
                    .collect();
                text(Value::Array(list).to_string())
            }
            "window_op" => {
                let hwnd_opt = a.get("hwnd").and_then(|v| v.as_i64());
                let title_opt = a.get("title").and_then(|v| v.as_str());
                let oi = |k: &str| a.get(k).and_then(|v| v.as_i64()).map(|v| v as i32);
                match win::resolve_window(hwnd_opt, title_opt) {
                    Ok((raw, _)) => match win::apply_window_op(
                        raw,
                        &gs("op", ""),
                        oi("x"),
                        oi("y"),
                        oi("width"),
                        oi("height"),
                    ) {
                        Ok(s) => text(s),
                        Err(e) => err(e),
                    },
                    Err(e) => err(e),
                }
            }
            "desktop_list" => match crate::desktops::list_desktops() {
                Ok((list, source)) => {
                    let items: Vec<Value> = list
                        .iter()
                        .enumerate()
                        .map(|(i, d)| {
                            json!({"index": i, "id": d.id, "name": d.name, "is_current": d.is_current,
                                   "window_count": d.window_count})
                        })
                        .collect();
                    text(json!({"desktops": items, "source": source}).to_string())
                }
                Err(e) => err(e),
            },
            "desktop_switch" => match crate::desktops::switch(
                &gs("direction", ""),
                a.get("index").and_then(|v| v.as_i64()),
            ) {
                Ok(via) => {
                    std::thread::sleep(std::time::Duration::from_millis(350));
                    let current = crate::desktops::current_desktop_id().ok();
                    text(json!({"switched_via": via, "current_desktop_id": current}).to_string())
                }
                Err(e) => err(e),
            },
            "desktop_move_window" => {
                let hwnd_opt = a.get("hwnd").and_then(|v| v.as_i64());
                let title_opt = a.get("title").and_then(|v| v.as_str());
                let resolved = win::resolve_window(hwnd_opt, title_opt);
                match resolved {
                    Ok((raw, _)) => {
                        let guid = if let Some(g) = a.get("desktop_id").and_then(|v| v.as_str()) {
                            if g.trim().is_empty() {
                                None
                            } else {
                                Some(g.to_string())
                            }
                        } else {
                            None
                        };
                        let guid = match guid {
                            Some(g) => Ok(g),
                            None => match a.get("desktop_index").and_then(|v| v.as_i64()) {
                                Some(idx) => match crate::desktops::list_desktops() {
                                    Ok((list, _source)) => list
                                        .get(idx.max(0) as usize)
                                        .map(|d| d.id.clone())
                                        .ok_or_else(|| {
                                            format!(
                                                "desktop_index {idx} out of range ({} desktops listed)",
                                                list.len()
                                            )
                                        }),
                                    Err(e) => Err(e),
                                },
                                None => Err(
                                    "desktop_move_window requires desktop_id or desktop_index"
                                        .to_string(),
                                ),
                            },
                        };
                        match guid {
                            Ok(g) => match crate::desktops::move_window_to_desktop(raw, &g) {
                                Ok(()) => text(json!({
                                    "hwnd": raw,
                                    "desktop_id": g,
                                    "on_current_desktop": crate::desktops::is_on_current_desktop(raw).ok(),
                                })
                                .to_string()),
                                Err(e) => err(e),
                            },
                            Err(e) => err(e),
                        }
                    }
                    Err(e) => err(e),
                }
            }
            "presence" => {
                let p = crate::presence::sample();
                let (cx, cy) = win::cursor_pos();
                text(json!({
                    "idle_seconds": if p.idle_seconds >= 0.0 {
                        Value::from((p.idle_seconds * 10.0).round() / 10.0)
                    } else {
                        Value::Null
                    },
                    "session_locked": p.session_locked,
                    "foreground": {
                        "hwnd": p.foreground_hwnd,
                        "title": p.foreground_title,
                        "process": p.foreground_process,
                    },
                    "cursor_real": [cx, cy],
                })
                .to_string())
            }
            _ => err(format!("unknown tool '{name}'")),
        }
    }
}

impl CuServer {
    fn dispatch_op(
        &self,
        name: &str,
        args: Option<&Map<String, Value>>,
        cfg: &Config,
    ) -> (CallToolResult, &'static str) {
        let text = |s: String| CallToolResult::success(vec![ContentBlock::text(s)]);
        match name {
            "operation_begin" => {
                if cfg.profile == Profile::Observe {
                    return (
                        text("REFUSED: profile 'observe' is read-only; operation_begin is not allowed".to_string()),
                        "refused",
                    );
                }
                let label = args
                    .and_then(|a| a.get("label"))
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                if cfg.require_local_arm {
                    let mut op = self.shared.op.lock().unwrap();
                    op.cancelled = false;
                    op.active = false;
                    op.armed = false;
                    op.awaiting_arm = true;
                    op.flash_until = None;
                    op.last_call = Some(std::time::Instant::now());
                    op.label = label;
                    (
                        text("operation begun; waiting for the PC user to press F9 to arm (ESC denies)".to_string()),
                        "ok",
                    )
                } else {
                    let mut op = self.shared.op.lock().unwrap();
                    op.cancelled = false;
                    op.active = true;
                    op.flash_until = None;
                    op.last_call = Some(std::time::Instant::now());
                    op.label = label;
                    (
                        text("operation begun; overlay shown; ESC cancels".to_string()),
                        "ok",
                    )
                }
            }
            "operation_end" => {
                uia::clear_cache();
                let was_cancelled = {
                    let mut op = self.shared.op.lock().unwrap();
                    op.active = false;
                    op.awaiting_arm = false;
                    op.armed = false;
                    op.cancelled
                };
                {
                    // Clear the preview frame, so the next operation
                    // does not resurrect the previous one's last
                    // action before its own first action lands.
                    let mut pv = self.shared.preview.lock().unwrap();
                    pv.seq = 0;
                    pv.rgba.clear();
                    pv.pending = None;
                    pv.dismissed = false;
                }
                if was_cancelled {
                    (text("operation ended (was cancelled)".to_string()), "ok")
                } else {
                    (text("operation ended; overlay hidden".to_string()), "ok")
                }
            }
            _ => {
                // operation_status
                let op = self.shared.op.lock().unwrap();
                let pv = self.shared.preview.lock().unwrap();
                (
                    text(json!({
                        "active": op.active,
                        "cancelled": op.cancelled,
                        "armed": op.armed,
                        "awaiting_arm": op.awaiting_arm,
                        "overlay_visible": op.visible,
                        "shown_mode": op.shown_mode.map(|m| m.as_str()),
                        "hwnd": op.hwnd,
                        "label": op.label,
                        "preview_visible": pv.visible,
                        "preview_label": pv.label,
                        "preview_enabled": cfg.preview_enabled,
                        "seconds_since_last_call": op.last_call.map(|t| (t.elapsed().as_secs_f64() * 10.0).round() / 10.0),
                        "profile": cfg.profile.as_str(),
                        "profile_chosen": cfg.profile_chosen,
                        "allow_processes": cfg.allow_processes,
                        "require_local_arm": cfg.require_local_arm,
                        "config_note": cfg.source_note,
                    })
                    .to_string()),
                    "ok",
                )
            }
        }
    }

    /// None = allowed; Some(reason) = refuse (guided/observe rules).
    fn profile_check(
        &self,
        name: &str,
        args: Option<&Map<String, Value>>,
        cfg: &Config,
    ) -> Option<String> {
        match cfg.profile {
            Profile::Full => None,
            Profile::Observe => Some(format!(
                "profile 'observe' is read-only; input tool '{name}' is not allowed"
            )),
            Profile::Guided => {
                let empty_map = Map::new();
                let a = args.unwrap_or(&empty_map);
                let gi = |k: &str, dflt: i64| a.get(k).and_then(|v| v.as_i64()).unwrap_or(dflt);
                if name == "key_press" && cfg.block_win_keys {
                    let keys = a
                        .get("keys")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    // Every alias input.rs maps to the Windows key
                    // must be blocked, not just "win" — and Ctrl+Esc
                    // opens the Start menu too.
                    let parts: Vec<String> = keys
                        .split('+')
                        .map(|p| p.trim().to_lowercase())
                        .collect();
                    let has_win = parts.iter().any(|p| {
                        matches!(
                            p.as_str(),
                            "win" | "windows" | "cmd" | "command" | "meta" | "super"
                                | "lwin" | "rwin"
                        )
                    });
                    let has_ctrl = parts
                        .iter()
                        .any(|p| matches!(p.as_str(), "ctrl" | "control"));
                    let has_esc = parts
                        .iter()
                        .any(|p| matches!(p.as_str(), "esc" | "escape"));
                    if has_win || (has_ctrl && has_esc) {
                        return Some(
                            "Windows-key shortcuts are blocked in guided mode (block_win_keys)"
                                .to_string(),
                        );
                    }
                }
                match name {
                    "mouse_move" => None,
                    "click" => self.check_point(gi("x", 0), gi("y", 0), cfg, "click"),
                    "drag" => self
                        .check_point(gi("x1", 0), gi("y1", 0), cfg, "drag start")
                        .or_else(|| {
                            self.check_point(gi("x2", 0), gi("y2", 0), cfg, "drag end")
                        }),
                    "scroll" => {
                        let (x, y) = (gi("x", -1), gi("y", -1));
                        if x >= 0 && y >= 0 {
                            self.check_point(x, y, cfg, "scroll")
                        } else {
                            self.check_foreground(cfg, "scroll")
                        }
                    }
                    "key_press" | "type_text" | "clipboard_set" | "desktop_switch" => {
                        self.check_foreground(cfg, name)
                    }
                    // Command execution is full-profile only: in
                    // guided mode it would bypass the allowlist
                    // entirely. shell_close merely ends a session
                    // this server opened, so it stays allowed.
                    "exec" | "shell_open" | "shell_send" => Some(
                        "command execution is not available in guided mode; use the full profile"
                            .to_string(),
                    ),
                    "shell_close" | "write_file" => None,
                    "window_op" | "desktop_move_window" => {
                        let hwnd_opt = a.get("hwnd").and_then(|v| v.as_i64());
                        let title_opt = a.get("title").and_then(|v| v.as_str());
                        let proc = match hwnd_opt {
                            Some(h) => win::process_name_of_hwnd_value(h as isize),
                            None => title_opt
                                .and_then(|t| win::process_name_of_window_title(t)),
                        };
                        match proc {
                            Some(p) if cfg.allows(&p) => None,
                            Some(p) => Some(format!(
                                "target window belongs to '{p}', which is not in the guided allowlist"
                            )),
                            None => None,
                        }
                    }
                    "focus_window" => {
                        let title = a
                            .get("title")
                            .and_then(|v| v.as_str())
                            .unwrap_or("");
                        match win::process_name_of_window_title(title) {
                            Some(p) if cfg.allows(&p) => None,
                            Some(p) => Some(format!(
                                "window '{title}' belongs to '{p}', which is not in the guided allowlist"
                            )),
                            None => None, // no such window; the tool itself reports it
                        }
                    }
                    // UIA actions are judged by the process that owns
                    // the element's window — never by the foreground
                    // app, since background operation is the point.
                    "invoke_element" | "set_element_value" => {
                        let r = a.get("ref").and_then(|v| v.as_str()).unwrap_or("");
                        match uia::hwnd_of_ref(r)
                            .and_then(|h| win::process_name_of_hwnd_value(h))
                        {
                            Some(p) if cfg.allows(&p) => None,
                            Some(p) => Some(format!(
                                "element belongs to '{p}', which is not in the guided allowlist"
                            )),
                            None => Some(format!(
                                "could not determine the process owning ref '{r}'; refusing in guided mode"
                            )),
                        }
                    }
                    _ => None,
                }
            }
        }
    }

    fn check_point(&self, x: i64, y: i64, cfg: &Config, what: &str) -> Option<String> {
        let (rx, ry) = self.shared.to_real(x, y);
        match win::process_name_at_point(rx, ry) {
            Some(p) if cfg.allows(&p) => None,
            Some(p) => Some(format!(
                "{what} would land in '{p}', which is not in the guided allowlist"
            )),
            None => Some(format!(
                "could not determine the process under the {what} point; refusing in guided mode"
            )),
        }
    }

    fn check_foreground(&self, cfg: &Config, what: &str) -> Option<String> {
        match win::foreground_process_name() {
            Some(p) if cfg.allows(&p) => None,
            Some(p) => Some(format!(
                "{what} would go to the foreground app '{p}', which is not in the guided allowlist"
            )),
            None => Some(format!(
                "could not determine the foreground app for {what}; refusing in guided mode"
            )),
        }
    }
}

impl ServerHandler for CuServer {
    fn get_info(&self) -> ServerConfig {
        let mut config = ServerConfig::default();
        config.capabilities = ServerCapabilities::builder().enable_tools().build();
        // from_build_env() would report rmcp's own name/version (the
        // env! macros expand in rmcp's crate), so set ours explicitly.
        let mut info = Implementation::default();
        info.name = "winmuse".to_string();
        info.version = env!("CARGO_PKG_VERSION").to_string();
        config.server_info = info;
        config.instructions = Some(
            "Computer Use for this Windows PC. Screenshots may target a monitor, a window, or the full virtual desktop (see screen_info); each capture states its explicit target, real-pixel origin, and scale. Give mouse coordinates in the returned image's pixel space, or pass real_coordinates=true with real virtual-desktop pixels."
                .to_string(),
        );
        config
    }

    async fn list_tools(
        &self,
        _request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListToolsResult, McpError> {
        let mut result = ListToolsResult::default();
        result.tools = Self::tools();
        Ok(result)
    }

    async fn call_tool(
        &self,
        request: CallToolRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<CallToolResponse, McpError> {
        // dispatch performs blocking Win32 work (input injection,
        // captures, UIA round-trips with multi-second timeouts), so
        // run it on the blocking pool instead of an async worker.
        let server = self.clone();
        let name = request.name.to_string();
        let arguments = request.arguments.clone();
        let result = tokio::task::spawn_blocking(move || {
            server.dispatch(&name, arguments.as_ref())
        })
        .await
        .map_err(|e| McpError::internal_error(format!("dispatch task failed: {e}"), None))?;
        Ok(CallToolResponse::Complete(result))
    }
}

// ---------------------------------------------------------------------------
// Transport: bind detection, router construction, bearer-token auth.
// ---------------------------------------------------------------------------

use rmcp::transport::streamable_http_server::{
    session::local::LocalSessionManager, StreamableHttpServerConfig, StreamableHttpService,
};

/// The first IPv4 address in the tailnet CGNAT range
/// (100.64.0.0/10) among this machine's adapters, if any.
pub fn tailnet_ipv4() -> Option<String> {
    use windows::Win32::NetworkManagement::IpHelper::{
        GetAdaptersAddresses, GAA_FLAG_SKIP_ANYCAST, GAA_FLAG_SKIP_DNS_SERVER,
        GAA_FLAG_SKIP_MULTICAST, IP_ADAPTER_ADDRESSES_LH,
    };
    use windows::Win32::Networking::WinSock::ADDRESS_FAMILY;
    unsafe {
        let flags = GAA_FLAG_SKIP_ANYCAST | GAA_FLAG_SKIP_MULTICAST | GAA_FLAG_SKIP_DNS_SERVER;
        let mut size: u32 = 0;
        let rc = GetAdaptersAddresses(
            2u32, // AF_INET
            flags,
            None,
            None,
            &mut size,
        );
        if rc != 111 || size == 0 {
            return None; // not ERROR_BUFFER_OVERFLOW: no adapters?
        }
        let mut buf = vec![0usize; (size as usize).div_ceil(8)];
        let rc = GetAdaptersAddresses(
            2u32,
            flags,
            None,
            Some(buf.as_mut_ptr() as *mut IP_ADAPTER_ADDRESSES_LH),
            &mut size,
        );
        if rc != 0 {
            return None;
        }
        let mut adapter = buf.as_ptr() as *const IP_ADAPTER_ADDRESSES_LH;
        while !adapter.is_null() {
            // Skip adapters that are not up: a down virtual NIC or
            // another CGNAT-facing adapter must not win over the
            // real Tailscale one.
            if (*adapter).OperStatus.0 != 1 {
                adapter = (*adapter).Next;
                continue;
            }
            let mut ua = (*adapter).FirstUnicastAddress;
            while !ua.is_null() {
                let sockaddr = (*ua).Address.lpSockaddr;
                if !sockaddr.is_null() && (*sockaddr).sa_family == ADDRESS_FAMILY(2) {
                    let sin = sockaddr as *const windows::Win32::Networking::WinSock::SOCKADDR_IN;
                    // S_addr holds the address in network byte
                    // order; on little-endian Windows its LE byte
                    // representation is the dotted-quad order.
                    let octets = (*sin).sin_addr.S_un.S_addr.to_le_bytes();
                    if octets[0] == 100 && (octets[1] & 0xC0) == 0x40 {
                        return Some(format!(
                            "{}.{}.{}.{}",
                            octets[0], octets[1], octets[2], octets[3]
                        ));
                    }
                }
                ua = (*ua).Next;
            }
            adapter = (*adapter).Next;
        }
        None
    }
}

/// Fork spec section 6: only loopback and the Tailscale CGNAT
/// range (100.64.0.0/10) may ever be bound. Never 0.0.0.0, never
/// a LAN address, whatever env/config asks for.
fn bind_allowed(host: &str) -> bool {
    if matches!(host, "127.0.0.1" | "localhost" | "::1") {
        return true;
    }
    match host.parse::<std::net::Ipv4Addr>() {
        Ok(ip) => {
            let o = ip.octets();
            o[0] == 100 && (64..=127).contains(&o[1])
        }
        Err(_) => false,
    }
}

/// Where to bind: WINMUSE_HOST/WINMUSE_PORT env, then the config's
/// [server] section, then the auto-detected tailnet address on the
/// default port 18081 (loopback if no tailnet address exists).
/// Loopback-only mode always binds 127.0.0.1. Disallowed hosts
/// (LAN, 0.0.0.0) are refused with a warning and fall back to the
/// tailnet address or loopback.
pub fn detect_bind(cfg: &Config) -> (String, u16) {
    let port = std::env::var("WINMUSE_PORT")
        .ok()
        .and_then(|p| p.parse().ok())
        .or(cfg.server_port)
        .unwrap_or(18081);
    if cfg.loopback_only {
        return ("127.0.0.1".to_string(), port);
    }
    let mut host = std::env::var("WINMUSE_HOST")
        .ok()
        .filter(|h| !h.is_empty())
        .or_else(|| cfg.server_host.clone())
        .or_else(|| tailnet_ipv4())
        .unwrap_or_else(|| "127.0.0.1".to_string());
    if !bind_allowed(&host) {
        tracing::warn!(
            "refusing disallowed bind host '{host}': only loopback and the Tailscale \
             100.64.0.0/10 range are permitted; falling back"
        );
        host = tailnet_ipv4().unwrap_or_else(|| "127.0.0.1".to_string());
    }
    (host, port)
}

/// Constant-time byte comparison for the bearer token, so the
/// check does not leak how much of a guessed token was right.
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

async fn auth(
    axum::extract::State(shared): axum::extract::State<Arc<Shared>>,
    req: axum::http::Request<axum::body::Body>,
    next: axum::middleware::Next,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    // Fork spec section 6: a bearer token is mandatory outside
    // the explicit loopback-only opt-in. (Serving itself already
    // refuses to start without a token; this also covers a token
    // removed by a hot-reloaded config while running.)
    let (token, required) = {
        let cfg = shared.config.read().unwrap();
        (
            cfg.auth_token
                .clone()
                .filter(|t| !t.trim().is_empty()),
            cfg.auth_required(),
        )
    };
    if required {
        let Some(t) = token.as_deref() else {
            return (
                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                "server misconfigured: no auth_token is set (refusing unauthenticated requests)\n",
            )
                .into_response();
        };
        let expected = format!("Bearer {t}");
        let ok = req
            .headers()
            .get(axum::http::header::AUTHORIZATION)
            .and_then(|v| v.to_str().ok())
            .map_or(false, |v| ct_eq(v.as_bytes(), expected.as_bytes()));
        if !ok {
            return (
                axum::http::StatusCode::UNAUTHORIZED,
                "unauthorized: a bearer token is required\n",
            )
                .into_response();
        }
    }
    next.run(req).await
}

/// Build the axum app for one serving run (fresh MCP sessions per
/// run; clients re-initialize after a stop/start).
pub fn build_router(shared: Arc<Shared>, host: &str, port: u16) -> axum::Router {
    let mut http_config = StreamableHttpServerConfig::default();
    // rmcp defaults Host validation to loopback only; winmuse is
    // meant to be reachable at the tailnet address.
    http_config.allowed_hosts = vec![
        host.to_string(),
        format!("{host}:{port}"),
        "localhost".to_string(),
        format!("localhost:{port}"),
        "127.0.0.1".to_string(),
        format!("127.0.0.1:{port}"),
    ];
    let factory_shared = shared.clone();
    let service = StreamableHttpService::new(
        move || Ok(CuServer::new(factory_shared.clone())),
        Arc::new(LocalSessionManager::default()),
        http_config,
    );
    axum::Router::new()
        .nest_service("/mcp", service)
        .layer(axum::middleware::from_fn_with_state(shared, auth))
}
