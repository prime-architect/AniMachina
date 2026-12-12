//! D1 browser module: Chromium control over the Chrome DevTools
//! Protocol, attach-only.
//!
//! The module attaches to a Chromium instance that already exposes a
//! debug port (the operator launched it that way, e.g.
//! `--remote-debugging-port=9222`) or does nothing. It never launches,
//! relaunches, restarts, or reconfigures a browser. When no
//! debug-enabled instance answers, callers report the module
//! unavailable and browser work silently falls back to the standard
//! GUI tools.
//!
//! Transport is hand-rolled: plain HTTP for /json/* discovery and a
//! minimal RFC 6455 WebSocket client over std sockets for page
//! sessions (no extra crates, blocking calls with deadlines).

use std::io::{Read, Write};
use std::process::{Command, Stdio};
use std::net::TcpStream;
use std::time::{Duration, Instant};

use base64::Engine as _;
use serde_json::{json, Map, Value};
use std::collections::HashMap;

/// One page target from /json/list.
#[derive(Clone, Debug)]
pub struct TabInfo {
    pub id: String,
    pub title: String,
    pub url: String,
    pub ws_url: String,
}

fn http_request(port: u16, method: &str, path: &str, timeout: Duration) -> Result<String, String> {
    let addr = format!("127.0.0.1:{port}");
    let mut stream =
        TcpStream::connect(&addr).map_err(|e| format!("connect {addr} failed: {e}"))?;
    stream
        .set_read_timeout(Some(timeout))
        .map_err(|e| format!("set timeout: {e}"))?;
    let req = format!(
        "{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nAccept: application/json\r\n\r\n"
    );
    stream
        .write_all(req.as_bytes())
        .map_err(|e| format!("write failed: {e}"))?;
    let raw = read_http_response(&mut stream, timeout)?;
    let text = String::from_utf8_lossy(&raw).to_string();
    let (head, body) = match text.split_once("\r\n\r\n") {
        Some((h, b)) => (h.to_string(), b.to_string()),
        None => (text.clone(), String::new()),
    };
    let status = head.lines().next().unwrap_or("");
    if !status.contains(" 200") && !status.contains(" 201") {
        return Err(format!("HTTP {status} for {method} {path}"));
    }
    if head.to_lowercase().contains("transfer-encoding: chunked") {
        Ok(decode_chunked(&body))
    } else {
        Ok(body)
    }
}

/// Read one HTTP response with proper framing: the devtools server
/// may keep the socket open (keep-alive), so waiting for EOF would
/// stall until the read timeout. Stops early once Content-Length is
/// satisfied or the terminal chunk arrives; EOF and the deadline
/// remain fallbacks.
fn read_http_response(stream: &mut TcpStream, timeout: Duration) -> Result<Vec<u8>, String> {
    let deadline = Instant::now() + timeout;
    let mut raw: Vec<u8> = Vec::new();
    loop {
        if http_response_complete(&raw) {
            break;
        }
        if Instant::now() >= deadline {
            if raw.is_empty() {
                return Err("read timed out".to_string());
            }
            break;
        }
        let mut chunk = [0u8; 8192];
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => raw.extend_from_slice(&chunk[..n]),
            Err(e)
                if e.kind() == std::io::ErrorKind::WouldBlock
                    || e.kind() == std::io::ErrorKind::TimedOut =>
            {
                continue;
            }
            Err(e) => return Err(format!("read failed: {e}")),
        }
    }
    Ok(raw)
}

fn http_response_complete(raw: &[u8]) -> bool {
    if raw.is_empty() {
        return false;
    }
    let text = String::from_utf8_lossy(raw);
    let Some((head, body)) = text.split_once("\r\n\r\n") else {
        return false;
    };
    let head_low = head.to_lowercase();
    if head_low.contains("transfer-encoding: chunked") {
        return body.ends_with("0\r\n\r\n") || body.ends_with("0\r\n");
    }
    for line in head_low.lines() {
        if let Some(v) = line.strip_prefix("content-length:") {
            if let Ok(cl) = v.trim().parse::<usize>() {
                return body.len() >= cl;
            }
        }
    }
    false
}

fn decode_chunked(body: &str) -> String {
    let mut out = String::new();
    let mut rest = body;
    loop {
        let Some(nl) = rest.find("\r\n") else { break };
        let size_str = rest[..nl].trim();
        let Ok(size) = usize::from_str_radix(size_str, 16) else {
            break;
        };
        if size == 0 {
            break;
        }
        let start = nl + 2;
        let end = (start + size).min(rest.len());
        out.push_str(&rest[start..end]);
        rest = &rest[end.min(rest.len())..];
        if let Some(stripped) = rest.strip_prefix("\r\n") {
            rest = stripped;
        }
    }
    out
}

/// Percent-encode a URL query value (everything reserved is encoded;
/// the devtools HTTP server decodes it back).
pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b':' | b'/' => {
                out.push(b as char)
            }
            _ => out.push_str(&format!("%{b:02X}")),
        }
    }
    out
}

/// Probe the debug endpoint: the page targets at /json/list.
pub fn list_tabs(port: u16) -> Result<Vec<TabInfo>, String> {
    let body = http_request(port, "GET", "/json/list", Duration::from_millis(1500))?;
    let v: Value =
        serde_json::from_str(&body).map_err(|e| format!("bad /json/list response: {e}"))?;
    let arr = v.as_array().cloned().unwrap_or_default();
    let mut tabs = Vec::new();
    for t in &arr {
        if t.get("type").and_then(|x| x.as_str()) != Some("page") {
            continue;
        }
        tabs.push(TabInfo {
            id: t
                .get("id")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            title: t
                .get("title")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            url: t
                .get("url")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
            ws_url: t
                .get("webSocketDebuggerUrl")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
        });
    }
    Ok(tabs)
}

/// Browser product string from /json/version ("Chrome/131.0.0.0").
pub fn browser_version(port: u16) -> Option<String> {
    let body = http_request(port, "GET", "/json/version", Duration::from_millis(1500)).ok()?;
    let v: Value = serde_json::from_str(&body).ok()?;
    v.get("Browser")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
}

/// One attached Chromium instance identity (section 4.9): the
/// browser product from /json/version plus the listening
/// process's --user-data-dir. profile_dir is "" when the process
/// command line cannot be read.
#[derive(Clone, Debug)]
pub struct BrowserInstance {
    pub browser: String,
    pub profile_dir: String,
    pub port: u16,
    pub reachable: bool,
}

/// Scoped runtime grant (section 4.9): task grants end with the
/// operation; session grants end with the client session.
/// Permanent ("always") policy is Settings-only, never a grant.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BrowserGrantScope {
    Task,
    Session,
}

impl BrowserGrantScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            BrowserGrantScope::Task => "task",
            BrowserGrantScope::Session => "session",
        }
    }
}

/// Which channel browser work may use for one instance.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Channel {
    Gui,
    Cdp,
}

/// Effective channel (section 4.9): CDP preferred needs no grant;
/// attach needs an active grant; GUI only never yields CDP at
/// runtime. Unreachable always means GUI fallback.
pub fn effective_channel(
    mode: crate::config::BrowserPolicyMode,
    has_grant: bool,
    reachable: bool,
) -> Channel {
    use crate::config::BrowserPolicyMode as M;
    if !reachable {
        return Channel::Gui;
    }
    match mode {
        M::GuiOnly => Channel::Gui,
        M::Attach => {
            if has_grant {
                Channel::Cdp
            } else {
                Channel::Gui
            }
        }
        M::CdpPreferred => Channel::Cdp,
    }
}

/// What a browser_authorize call may do for one policy mode.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GrantOutcome {
    Granted,
    NotNeeded,
    RefusedGuiOnly,
}

pub fn authorize_decision(mode: crate::config::BrowserPolicyMode) -> GrantOutcome {
    use crate::config::BrowserPolicyMode as M;
    match mode {
        M::GuiOnly => GrantOutcome::RefusedGuiOnly,
        M::Attach => GrantOutcome::Granted,
        M::CdpPreferred => GrantOutcome::NotNeeded,
    }
}

/// Extract --user-data-dir from a process command line. Handles
/// `--user-data-dir=PATH`, `--user-data-dir PATH`, and quoted
/// paths containing spaces. "" when absent. Pure.
pub fn parse_user_data_dir(cmdline: &str) -> String {
    let flag = "--user-data-dir";
    let Some(start) = cmdline.find(flag) else {
        return String::new();
    };
    let rest = &cmdline[start + flag.len()..];
    let rest = rest.strip_prefix('=').unwrap_or(rest).trim_start();
    if let Some(quoted) = rest.strip_prefix('"') {
        return quoted.split('"').next().unwrap_or_default().to_string();
    }
    rest.split_whitespace().next().unwrap_or_default().to_string()
}

/// Whether a process command line targets the given debug port
/// (--remote-debugging-port=PORT or space form). Pure.
pub fn cmdline_targets_port(cmdline: &str, port: u16) -> bool {
    let flag = "--remote-debugging-port";
    let mut search_from = 0usize;
    while search_from < cmdline.len() {
        let Some(rel) = cmdline[search_from..].find(flag) else {
            break;
        };
        let after = &cmdline[search_from + rel + flag.len()..];
        let after = after.strip_prefix('=').unwrap_or(after).trim_start();
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        if !digits.is_empty()
            && digits.parse::<u16>().map(|p| p == port).unwrap_or(false)
        {
            return true;
        }
        search_from += rel + flag.len();
    }
    false
}

static PROFILE_DIR_CACHE: std::sync::Mutex<Option<(Instant, u16, String)>> =
    std::sync::Mutex::new(None);

/// --user-data-dir of the process listening with the given debug
/// port, found through CIM (Win32_Process command lines). Cached
/// for 10 seconds per port; "" when not found. Best-effort: any
/// failure simply yields "".
fn profile_dir_for_port(port: u16) -> String {
    {
        let guard = PROFILE_DIR_CACHE.lock().unwrap();
        if let Some((at, p, dir)) = guard.as_ref() {
            if *p == port && at.elapsed() < Duration::from_secs(10) {
                return dir.clone();
            }
        }
    }
    let dir = profile_dir_for_port_uncached(port);
    if let Ok(mut guard) = PROFILE_DIR_CACHE.lock() {
        *guard = Some((Instant::now(), port, dir.clone()));
    }
    dir
}

fn profile_dir_for_port_uncached(port: u16) -> String {
    let mut cmd = Command::new("powershell");
    cmd.args([
        "-NoProfile",
        "-Command",
        "(Get-CimInstance Win32_Process -Filter \"Name like '%chrome%' OR Name like '%msedge%'\" | Select-Object -ExpandProperty CommandLine) -join \"`n\"",
    ]);
    cmd.stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    }
    let out = match cmd.output() {
        Ok(o) => o,
        Err(_) => return String::new(),
    };
    let text = String::from_utf8_lossy(&out.stdout);
    for line in text.lines() {
        if cmdline_targets_port(line, port) {
            return parse_user_data_dir(line);
        }
    }
    String::new()
}

/// Identify the instance behind a debug port: product string from
/// /json/version (before '/'), listening process profile dir, and
/// reachability via /json/list.
pub fn probe_instance(port: u16) -> BrowserInstance {
    let reachable = list_tabs(port).is_ok();
    let browser = browser_version(port)
        .map(|v| v.split('/').next().unwrap_or("").trim().to_string())
        .unwrap_or_default();
    let profile_dir = if reachable {
        profile_dir_for_port(port)
    } else {
        String::new()
    };
    BrowserInstance {
        browser,
        profile_dir,
        port,
        reachable,
    }
}

/// Resolve a tab selector (target id string, or 0-based index into the
/// page list) to a tab. None selects the first page.
pub fn resolve_tab<'a>(tabs: &'a [TabInfo], sel: Option<&Value>) -> Result<&'a TabInfo, String> {
    if tabs.is_empty() {
        return Err("no page targets on the debug endpoint".to_string());
    }
    match sel {
        None => Ok(&tabs[0]),
        Some(Value::Number(n)) => {
            let idx = n.as_i64().unwrap_or(-1);
            if idx < 0 || idx as usize >= tabs.len() {
                Err(format!(
                    "tab index {idx} out of range ({} page(s) open)",
                    tabs.len()
                ))
            } else {
                Ok(&tabs[idx as usize])
            }
        }
        Some(Value::String(s)) => {
            if let Some(t) = tabs.iter().find(|t| t.id == *s) {
                return Ok(t);
            }
            if let Ok(idx) = s.trim().parse::<usize>() {
                if idx < tabs.len() {
                    return Ok(&tabs[idx]);
                }
            }
            Err(format!("no tab with id '{s}'"))
        }
        Some(_) => Err("tab selector must be a target id string or an index".to_string()),
    }
}

/// Open a URL in a new tab (PUT /json/new) and return the new target.
pub fn open_tab(port: u16, url: &str) -> Result<TabInfo, String> {
    let path = format!("/json/new?{}", url_encode(url));
    let body = http_request(port, "PUT", &path, Duration::from_secs(5))?;
    let v: Value =
        serde_json::from_str(&body).map_err(|e| format!("bad /json/new response: {e}"))?;
    Ok(TabInfo {
        id: v
            .get("id")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        title: v
            .get("title")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        url: v
            .get("url")
            .and_then(|x| x.as_str())
            .unwrap_or(url)
            .to_string(),
        ws_url: v
            .get("webSocketDebuggerUrl")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
    })
}

pub fn activate_tab(port: u16, id: &str) -> Result<(), String> {
    http_request(
        port,
        "GET",
        &format!("/json/activate/{id}"),
        Duration::from_secs(5),
    )?;
    Ok(())
}

pub fn close_tab(port: u16, id: &str) -> Result<(), String> {
    http_request(
        port,
        "GET",
        &format!("/json/close/{id}"),
        Duration::from_secs(5),
    )?;
    Ok(())
}
// ---------- minimal WebSocket (RFC 6455) ----------

/// Encode one client text frame (FIN set, masked).
fn encode_frame(payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
    let mut out = Vec::with_capacity(payload.len() + 14);
    out.push(0x81); // FIN + text
    let len = payload.len();
    if len < 126 {
        out.push(0x80 | len as u8);
    } else if len <= 0xFFFF {
        out.push(0x80 | 126);
        out.extend_from_slice(&(len as u16).to_be_bytes());
    } else {
        out.push(0x80 | 127);
        out.extend_from_slice(&(len as u64).to_be_bytes());
    }
    out.extend_from_slice(&mask);
    for (i, &b) in payload.iter().enumerate() {
        out.push(b ^ mask[i % 4]);
    }
    out
}

/// Decode one frame from the front of `buf`.
/// Returns (fin, opcode, payload, consumed) or None if incomplete.
fn decode_frame(buf: &[u8]) -> Option<(bool, u8, Vec<u8>, usize)> {
    if buf.len() < 2 {
        return None;
    }
    let fin = buf[0] & 0x80 != 0;
    let opcode = buf[0] & 0x0F;
    let masked = buf[1] & 0x80 != 0;
    let mut len = (buf[1] & 0x7F) as usize;
    let mut pos = 2usize;
    if len == 126 {
        if buf.len() < pos + 2 {
            return None;
        }
        len = u16::from_be_bytes([buf[pos], buf[pos + 1]]) as usize;
        pos += 2;
    } else if len == 127 {
        if buf.len() < pos + 8 {
            return None;
        }
        let mut b = [0u8; 8];
        b.copy_from_slice(&buf[pos..pos + 8]);
        len = u64::from_be_bytes(b) as usize;
        pos += 8;
    }
    let mask = if masked {
        if buf.len() < pos + 4 {
            return None;
        }
        let m = [buf[pos], buf[pos + 1], buf[pos + 2], buf[pos + 3]];
        pos += 4;
        Some(m)
    } else {
        None
    };
    if buf.len() < pos + len {
        return None;
    }
    let mut payload = buf[pos..pos + len].to_vec();
    if let Some(m) = mask {
        for (i, b) in payload.iter_mut().enumerate() {
            *b ^= m[i % 4];
        }
    }
    Some((fin, opcode, payload, pos + len))
}

fn random_bytes(n: usize) -> Vec<u8> {
    use rand::RngCore as _;
    let mut b = vec![0u8; n];
    rand::thread_rng().fill_bytes(&mut b);
    b
}

/// A CDP page session over one WebSocket connection.
pub struct Cdp {
    stream: TcpStream,
    buf: Vec<u8>,
    next_id: i64,
    stashed_events: Vec<Value>,
}

impl Cdp {
    /// Connect to a page target's webSocketDebuggerUrl
    /// (ws://127.0.0.1:PORT/devtools/page/ID).
    pub fn connect(ws_url: &str) -> Result<Self, String> {
        let rest = ws_url
            .strip_prefix("ws://")
            .ok_or_else(|| format!("unsupported websocket url: {ws_url}"))?;
        let (hostport, path) = match rest.find('/') {
            Some(i) => (&rest[..i], &rest[i..]),
            None => (rest, "/"),
        };
        let mut stream =
            TcpStream::connect(hostport).map_err(|e| format!("connect {hostport} failed: {e}"))?;
        stream
            .set_read_timeout(Some(Duration::from_millis(200)))
            .map_err(|e| format!("set timeout: {e}"))?;
        let key = base64::engine::general_purpose::STANDARD.encode(random_bytes(16));
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {hostport}\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Key: {key}\r\nSec-WebSocket-Version: 13\r\n\r\n"
        );
        stream
            .write_all(req.as_bytes())
            .map_err(|e| format!("handshake write failed: {e}"))?;
        // Read headers until the blank line.
        let mut head = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if head.windows(4).any(|w| w == b"\r\n\r\n") {
                break;
            }
            if Instant::now() > deadline {
                return Err("websocket handshake timed out".to_string());
            }
            let mut chunk = [0u8; 1024];
            match stream.read(&mut chunk) {
                Ok(0) => return Err("websocket handshake: connection closed".to_string()),
                Ok(n) => head.extend_from_slice(&chunk[..n]),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock || e.kind() == std::io::ErrorKind::TimedOut => continue,
                Err(e) => return Err(format!("handshake read failed: {e}")),
            }
        }
        let head_text = String::from_utf8_lossy(&head);
        if !head_text.contains("101") {
            let first = head_text.lines().next().unwrap_or("");
            return Err(format!("websocket handshake refused: {first}"));
        }
        // Any bytes past the header belong to the frame stream.
        let split = head
            .windows(4)
            .position(|w| w == b"\r\n\r\n")
            .map(|i| i + 4)
            .unwrap_or(head.len());
        let leftover = head[split..].to_vec();
        Ok(Self {
            stream,
            buf: leftover,
            next_id: 1,
            stashed_events: Vec::new(),
        })
    }

    fn send_frame(&mut self, opcode: u8, payload: &[u8]) -> Result<(), String> {
        let mut mask = [0u8; 4];
        mask.copy_from_slice(&random_bytes(4));
        let mut frame = encode_frame(payload, mask);
        frame[0] = 0x80 | opcode;
        self.stream
            .write_all(&frame)
            .map_err(|e| format!("websocket write failed: {e}"))
    }

    fn send_text(&mut self, text: &str) -> Result<(), String> {
        self.send_frame(1, text.as_bytes())
    }

    /// Read one complete message (reassembling fragments, answering
    /// pings). Returns None on deadline expiry.
    fn read_message(&mut self, deadline: Instant) -> Result<Option<String>, String> {
        let mut assembled: Vec<u8> = Vec::new();
        loop {
            if let Some((fin, opcode, payload, consumed)) = decode_frame(&self.buf) {
                self.buf.drain(..consumed);
                match opcode {
                    9 => {
                        // ping -> pong with the same payload
                        self.send_frame(10, &payload)?;
                        continue;
                    }
                    8 => return Err("websocket closed by peer".to_string()),
                    1 | 2 | 0 => {
                        assembled.extend_from_slice(&payload);
                        if fin {
                            return Ok(Some(
                                String::from_utf8_lossy(&assembled).to_string(),
                            ));
                        }
                        continue;
                    }
                    _ => continue,
                }
            }
            if Instant::now() >= deadline {
                return Ok(None);
            }
            let mut chunk = [0u8; 16384];
            match self.stream.read(&mut chunk) {
                Ok(0) => return Err("websocket: connection closed".to_string()),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e)
                    if e.kind() == std::io::ErrorKind::WouldBlock
                        || e.kind() == std::io::ErrorKind::TimedOut =>
                {
                    continue;
                }
                Err(e) => return Err(format!("websocket read failed: {e}")),
            }
        }
    }

    /// One CDP command; returns the `result` object. Events arriving
    /// meanwhile are stashed for wait_event.
    pub fn call(&mut self, method: &str, params: Value, timeout: Duration) -> Result<Value, String> {
        let id = self.next_id;
        self.next_id += 1;
        let msg = json!({"id": id, "method": method, "params": params});
        self.send_text(&msg.to_string())?;
        let deadline = Instant::now() + timeout;
        loop {
            let Some(text) = self.read_message(deadline)? else {
                return Err(format!("{method}: timed out after {}s", timeout.as_secs()));
            };
            let v: Value = serde_json::from_str(&text)
                .map_err(|e| format!("{method}: bad response: {e}"))?;
            if v.get("id").and_then(|x| x.as_i64()) == Some(id) {
                if let Some(err) = v.get("error") {
                    return Err(format!("{method}: {}", err));
                }
                return Ok(v.get("result").cloned().unwrap_or(Value::Null));
            }
            if v.get("method").is_some() {
                self.stashed_events.push(v);
                if self.stashed_events.len() > 64 {
                    self.stashed_events.remove(0);
                }
            }
        }
    }

    /// Wait until an event with this method arrives (stash first).
    pub fn wait_event(&mut self, method: &str, timeout: Duration) -> bool {
        if let Some(pos) = self
            .stashed_events
            .iter()
            .position(|e| e.get("method").and_then(|m| m.as_str()) == Some(method))
        {
            self.stashed_events.remove(pos);
            return true;
        }
        let deadline = Instant::now() + timeout;
        loop {
            match self.read_message(deadline) {
                Ok(Some(text)) => {
                    if let Ok(v) = serde_json::from_str::<Value>(&text) {
                        if v.get("method").and_then(|m| m.as_str()) == Some(method) {
                            return true;
                        }
                        if v.get("method").is_some() {
                            self.stashed_events.push(v);
                            if self.stashed_events.len() > 64 {
                                self.stashed_events.remove(0);
                            }
                        }
                    }
                }
                Ok(None) => return false,
                Err(_) => return false,
            }
        }
    }
}
// ---------- page operations ----------

fn enable(cdp: &mut Cdp, domain: &str) {
    let _ = cdp.call(&format!("{domain}.enable"), json!({}), Duration::from_secs(5));
}

pub fn navigate(cdp: &mut Cdp, url: &str) -> Result<(), String> {
    enable(cdp, "Page");
    let r = cdp.call("Page.navigate", json!({"url": url}), Duration::from_secs(15))?;
    if let Some(e) = r.get("errorText").and_then(|x| x.as_str()) {
        return Err(format!("navigation failed: {e}"));
    }
    Ok(())
}

pub fn history_step(cdp: &mut Cdp, delta: i64) -> Result<(), String> {
    enable(cdp, "Page");
    let h = cdp.call("Page.getNavigationHistory", json!({}), Duration::from_secs(10))?;
    let cur = h.get("currentIndex").and_then(|x| x.as_i64()).unwrap_or(0);
    let target = cur + delta;
    let entries = h
        .get("entries")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    let Some(entry) = entries.get(target.max(0) as usize) else {
        return Err("no history entry in that direction".to_string());
    };
    if target < 0 || target as usize >= entries.len() {
        return Err("no history entry in that direction".to_string());
    }
    let id = entry.get("id").cloned().unwrap_or(Value::Null);
    cdp.call(
        "Page.navigateToHistoryEntry",
        json!({"entryId": id}),
        Duration::from_secs(15),
    )?;
    Ok(())
}

pub fn reload(cdp: &mut Cdp) -> Result<(), String> {
    enable(cdp, "Page");
    cdp.call("Page.reload", json!({}), Duration::from_secs(15))?;
    Ok(())
}

/// document.body.innerText of the page.
pub fn page_text(cdp: &mut Cdp) -> Result<String, String> {
    let r = cdp.call(
        "Runtime.evaluate",
        json!({
            "expression": "document.body ? document.body.innerText : ''",
            "returnByValue": true
        }),
        Duration::from_secs(15),
    )?;
    if let Some(e) = r
        .pointer("/exceptionDetails/text")
        .and_then(|x| x.as_str())
    {
        return Err(format!("page text evaluation failed: {e}"));
    }
    Ok(r.pointer("/result/value")
        .and_then(|x| x.as_str())
        .unwrap_or_default()
        .to_string())
}

fn ready_state(cdp: &mut Cdp) -> String {
    let r = cdp.call(
        "Runtime.evaluate",
        json!({"expression": "document.readyState", "returnByValue": true}),
        Duration::from_secs(5),
    );
    match r {
        Ok(v) => v
            .pointer("/result/value")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
        Err(_) => String::new(),
    }
}

/// Wait for the page load to finish: readyState complete now, or the
/// next Page.loadEventFired within the timeout.
pub fn wait_loaded(cdp: &mut Cdp, timeout: Duration) -> (bool, u64) {
    let start = Instant::now();
    enable(cdp, "Page");
    enable(cdp, "Runtime");
    if ready_state(cdp) == "complete" {
        return (true, 0);
    }
    if cdp.wait_event("Page.loadEventFired", timeout) {
        // Confirm readiness; the event can precede readyState flips
        // by a few ms on slow pages.
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            if ready_state(cdp) == "complete" || Instant::now() >= deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        return (true, start.elapsed().as_millis() as u64);
    }
    (ready_state(cdp) == "complete", start.elapsed().as_millis() as u64)
}

const INTERACTIVE_ROLES: [&str; 13] = [
    "button", "link", "textbox", "searchbox", "combobox", "checkbox", "radio", "switch",
    "tab", "menuitem", "option", "slider", "spinbutton",
];

/// Flatten an Accessibility.getFullAXTree result into reference
/// entries in tree order. Returns (entries, refs) where refs maps
/// each assigned ref id to its backendDOMNodeId.
pub fn flatten_ax_tree(
    tree: &Value,
) -> (Vec<Value>, HashMap<String, i64>) {
    let nodes = tree
        .get("nodes")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    let mut by_id: HashMap<String, Value> = HashMap::new();
    let mut child_of: HashMap<String, String> = HashMap::new();
    for n in &nodes {
        if let Some(id) = n.get("nodeId").and_then(|x| x.as_str()) {
            by_id.insert(id.to_string(), n.clone());
            if let Some(kids) = n.get("childIds").and_then(|x| x.as_array()) {
                for k in kids {
                    if let Some(ks) = k.as_str() {
                        child_of.insert(ks.to_string(), id.to_string());
                    }
                }
            }
        }
    }
    let mut entries: Vec<Value> = Vec::new();
    let mut refs: HashMap<String, i64> = HashMap::new();
    let mut counter = 0usize;
    let mut stack: Vec<Value> = nodes
        .iter()
        .filter(|n| {
            n.get("nodeId")
                .and_then(|x| x.as_str())
                .map(|id| !child_of.contains_key(id))
                .unwrap_or(false)
        })
        .cloned()
        .collect();
    stack.reverse();
    let mut visited = 0usize;
    while let Some(node) = stack.pop() {
        visited += 1;
        if visited > 10000 {
            break;
        }
        let role = node
            .pointer("/role/value")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        let name = node
            .pointer("/name/value")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string();
        let backend = node.get("backendDOMNodeId").and_then(|x| x.as_i64());
        let interesting = backend.is_some()
            && (!name.trim().is_empty() || INTERACTIVE_ROLES.contains(&role.as_str()));
        if interesting {
            counter += 1;
            let r = format!("b{counter}");
            let mut shown_name: String = name.chars().take(160).collect();
            if backend.is_some() {
                if let Some(b) = backend {
                    refs.insert(r.clone(), b);
                }
            }
            if shown_name.len() > 160 {
                shown_name.truncate(160);
            }
            entries.push(json!({"ref": r, "role": role, "name": shown_name}));
            if entries.len() >= 400 {
                break;
            }
        }
        if let Some(kids) = node.get("childIds").and_then(|x| x.as_array()) {
            let mut kid_nodes: Vec<Value> = kids
                .iter()
                .filter_map(|k| {
                    k.as_str()
                        .and_then(|ks| by_id.get(ks).cloned())
                })
                .collect();
            kid_nodes.reverse();
            stack.extend(kid_nodes);
        }
    }
    (entries, refs)
}

/// Accessibility snapshot of the page with reference ids.
pub fn page_snapshot(cdp: &mut Cdp) -> Result<(Vec<Value>, HashMap<String, i64>), String> {
    enable(cdp, "Accessibility");
    let tree = cdp.call(
        "Accessibility.getFullAXTree",
        json!({}),
        Duration::from_secs(15),
    )?;
    Ok(flatten_ax_tree(&tree))
}

fn resolve_object(cdp: &mut Cdp, backend_node_id: i64) -> Result<String, String> {
    let r = cdp.call(
        "DOM.resolveNode",
        json!({"backendNodeId": backend_node_id}),
        Duration::from_secs(10),
    )?;
    r.pointer("/object/objectId")
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "DOM.resolveNode returned no objectId (element gone?)".to_string())
}

/// Click the element behind a snapshot reference.
pub fn click_backend(cdp: &mut Cdp, backend_node_id: i64) -> Result<(), String> {
    enable(cdp, "DOM");
    enable(cdp, "Runtime");
    let object_id = resolve_object(cdp, backend_node_id)?;
    let r = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function(){ try { this.scrollIntoView({block:'center', inline:'center'}); } catch(e) {} if (this.focus) this.focus(); this.click(); return true; }",
            "returnByValue": true
        }),
        Duration::from_secs(10),
    )?;
    if let Some(e) = r.pointer("/exceptionDetails/text").and_then(|x| x.as_str()) {
        return Err(format!("click failed: {e}"));
    }
    Ok(())
}

/// Type into the element behind a snapshot reference; optionally
/// press Enter afterwards.
pub fn type_backend(cdp: &mut Cdp, backend_node_id: i64, text: &str, submit: bool) -> Result<(), String> {
    enable(cdp, "DOM");
    enable(cdp, "Runtime");
    enable(cdp, "Input");
    let object_id = resolve_object(cdp, backend_node_id)?;
    let r = cdp.call(
        "Runtime.callFunctionOn",
        json!({
            "objectId": object_id,
            "functionDeclaration": "function(){ if (this.focus) this.focus(); if (typeof this.select === 'function') { try { this.select(); } catch(e) {} } return true; }",
            "returnByValue": true
        }),
        Duration::from_secs(10),
    )?;
    if let Some(e) = r.pointer("/exceptionDetails/text").and_then(|x| x.as_str()) {
        return Err(format!("focus failed: {e}"));
    }
    cdp.call(
        "Input.insertText",
        json!({"text": text}),
        Duration::from_secs(10),
    )?;
    if submit {
        let _ = cdp.call(
            "Input.dispatchKeyEvent",
            json!({"type": "keyDown", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}),
            Duration::from_secs(5),
        );
        let _ = cdp.call(
            "Input.dispatchKeyEvent",
            json!({"type": "keyUp", "key": "Enter", "code": "Enter", "windowsVirtualKeyCode": 13}),
            Duration::from_secs(5),
        );
    }
    Ok(())
}

/// JSON object for a tab, for tool results.
pub fn tab_json(tab: &TabInfo, index: usize) -> Value {
    json!({
        "index": index,
        "id": tab.id,
        "title": tab.title,
        "url": tab.url,
    })
}

/// Metadata object for health/status style results.
pub fn describe(tab: &TabInfo) -> Map<String, Value> {
    let mut m = Map::new();
    m.insert("id".to_string(), json!(tab.id));
    m.insert("title".to_string(), json!(tab.title));
    m.insert("url".to_string(), json!(tab.url));
    m
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frame_round_trip_lengths() {
        for len in [0usize, 5, 125, 126, 1000, 70000] {
            let payload: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
            let frame = encode_frame(&payload, [9, 8, 7, 6]);
            let Some((fin, opcode, decoded, consumed)) = decode_frame(&frame) else {
                panic!("incomplete frame len={len}");
            };
            assert!(fin);
            assert_eq!(opcode, 1);
            assert_eq!(decoded, payload, "len={len}");
            assert_eq!(consumed, frame.len());
            // Incomplete input must not decode.
            assert!(decode_frame(&frame[..frame.len().saturating_sub(1)]).is_none() || len == 0);
        }
    }

    #[test]
    fn url_encoding_reserved() {
        assert_eq!(url_encode("https://example.com/a?b=1&c=2"), "https://example.com/a%3Fb%3D1%26c%3D2");
        assert_eq!(url_encode("a b"), "a%20b");
    }

    #[test]
    fn ax_flatten_assigns_refs() {
        let tree = json!({"nodes": [
            {"nodeId": "1", "role": {"value": "WebArea"}, "name": {"value": "Page"}, "childIds": ["2", "3", "4"]},
            {"nodeId": "2", "role": {"value": "link"}, "name": {"value": "Docs"}, "backendDOMNodeId": 10, "childIds": ["5"]},
            {"nodeId": "3", "role": {"value": "staticText"}, "name": {"value": "hello"}, "backendDOMNodeId": 11},
            {"nodeId": "4", "role": {"value": "button"}, "name": {"value": ""}},
            {"nodeId": "5", "role": {"value": "textbox"}, "name": {"value": "Search"}, "backendDOMNodeId": 12}
        ]});
        let (entries, refs) = flatten_ax_tree(&tree);
        // DFS: link(10) -> textbox child(12) -> staticText(11); the
        // button has no backend id and is skipped.
        assert_eq!(entries.len(), 3);
        assert_eq!(refs.get("b1"), Some(&10));
        assert_eq!(refs.get("b2"), Some(&12));
        assert_eq!(refs.get("b3"), Some(&11));
        assert_eq!(entries[0]["role"], "link");
    }

    #[test]
    fn tab_resolve_by_index_and_id() {
        let tabs = vec![
            TabInfo { id: "AAA".into(), title: "One".into(), url: "https://a".into(), ws_url: String::new() },
            TabInfo { id: "BBB".into(), title: "Two".into(), url: "https://b".into(), ws_url: String::new() },
        ];
        assert_eq!(resolve_tab(&tabs, None).unwrap().id, "AAA");
        assert_eq!(resolve_tab(&tabs, Some(&json!(1))).unwrap().id, "BBB");
        assert_eq!(resolve_tab(&tabs, Some(&json!("BBB"))).unwrap().id, "BBB");
        assert!(resolve_tab(&tabs, Some(&json!(7))).is_err());
    }
}

#[cfg(test)]
mod policy_tests {
    use super::*;
    use crate::config::BrowserPolicyMode as M;

    #[test]
    fn effective_channel_table() {
        // GUI only: never CDP, grant or not.
        assert_eq!(effective_channel(M::GuiOnly, false, true), Channel::Gui);
        assert_eq!(effective_channel(M::GuiOnly, true, true), Channel::Gui);
        // Attach: CDP only with a grant.
        assert_eq!(effective_channel(M::Attach, false, true), Channel::Gui);
        assert_eq!(effective_channel(M::Attach, true, true), Channel::Cdp);
        // CDP preferred: always CDP when reachable.
        assert_eq!(effective_channel(M::CdpPreferred, false, true), Channel::Cdp);
        assert_eq!(effective_channel(M::CdpPreferred, true, true), Channel::Cdp);
        // Unreachable: GUI fallback in every mode.
        for mode in [M::GuiOnly, M::Attach, M::CdpPreferred] {
            assert_eq!(effective_channel(mode, true, false), Channel::Gui);
            assert_eq!(effective_channel(mode, false, false), Channel::Gui);
        }
    }

    #[test]
    fn authorize_decision_table() {
        assert_eq!(authorize_decision(M::GuiOnly), GrantOutcome::RefusedGuiOnly);
        assert_eq!(authorize_decision(M::Attach), GrantOutcome::Granted);
        assert_eq!(authorize_decision(M::CdpPreferred), GrantOutcome::NotNeeded);
    }

    #[test]
    fn parse_user_data_dir_cases() {
        assert_eq!(
            parse_user_data_dir(r#"chrome.exe --user-data-dir=C:\Profiles\Agent --flag"#),
            r"C:\Profiles\Agent"
        );
        assert_eq!(
            parse_user_data_dir(r#"chrome.exe --user-data-dir C:\Profiles\Agent --flag"#),
            r"C:\Profiles\Agent"
        );
        assert_eq!(
            parse_user_data_dir(r#"chrome.exe --user-data-dir="C:\My Profiles\Agent" --flag"#),
            r"C:\My Profiles\Agent"
        );
        assert_eq!(parse_user_data_dir("chrome.exe --other=1"), "");
        assert_eq!(parse_user_data_dir(""), "");
    }

    #[test]
    fn cmdline_targets_port_cases() {
        assert!(cmdline_targets_port("chrome --remote-debugging-port=9222", 9222));
        assert!(cmdline_targets_port("chrome --remote-debugging-port 9222", 9222));
        assert!(!cmdline_targets_port("chrome --remote-debugging-port=9222", 9223));
        // Port prefix trap: 92220 must not match 9222.
        assert!(!cmdline_targets_port("chrome --remote-debugging-port=92220", 9222));
        assert!(!cmdline_targets_port("chrome --other", 9222));
    }
}
