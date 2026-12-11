//! Server configuration: `%LOCALAPPDATA%\winmuse\config.toml`
//! (override with the WINMUSE_CONFIG environment variable).
//!
//! There is NO silent default profile: a missing file or an unset
//! `profile` means the server runs in `observe` and says so. The
//! file is watched by mtime and hot-reloaded; an invalid edit is
//! rejected and the previous configuration stays in force.
//! See the "Permission profiles" section of the README.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use serde::Deserialize;

use crate::state::Shared;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Profile {
    Observe,
    Guided,
    Full,
}

impl Profile {
    pub fn as_str(&self) -> &'static str {
        match self {
            Profile::Observe => "observe",
            Profile::Guided => "guided",
            Profile::Full => "full",
        }
    }
}

/// Presence gate (fork spec section 5): a dimension alongside the
/// profiles. While the gate is active, GUI action tools refuse
/// with `GATED:` so the agent falls back to non-GUI tools.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum GuiGate {
    /// Refuse while the session is locked, or while the user has
    /// been active within `gate_idle_seconds`.
    Auto,
    /// Always refuse GUI actions.
    On,
    /// Refuse unless the caller explicitly confirms takeover
    /// (`confirm_takeover=true`).
    AlwaysConfirm,
    /// Never refuse for presence reasons.
    Off,
}

impl GuiGate {
    pub fn as_str(&self) -> &'static str {
        match self {
            GuiGate::Auto => "auto",
            GuiGate::On => "on",
            GuiGate::AlwaysConfirm => "always_confirm",
            GuiGate::Off => "off",
        }
    }
}

/// Operator override scope (A3): what the suspend hotkey blocks.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum SuspendScope {
    /// Only GUI input tools refuse while suspended; read-only
    /// tools (capture, UIA, waits) keep working.
    Input,
    /// Every tool except the operation-state tools refuses.
    AllActions
}

impl SuspendScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            SuspendScope::Input => "input",
            SuspendScope::AllActions => "all_actions",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub profile: Profile,
    /// False when the file is missing or `profile` is unset (the
    /// server is in observe because nobody chose otherwise).
    pub profile_chosen: bool,
    /// Lowercased process names input may land in (guided only).
    pub allow_processes: Vec<String>,
    pub block_win_keys: bool,
    pub require_local_arm: bool,
    pub audit_enabled: bool,
    /// [audit] before/after JPEG frames on action entries (A4);
    /// default true. Read-only calls never log frames.
    pub audit_frames: bool,
    /// [audit] retention cap: newest N frame pairs kept.
    pub audit_frame_max: usize,
    /// Optional bearer token; when set, the HTTP server requires
    /// `Authorization: Bearer <token>` on every request.
    pub auth_token: Option<String>,
    /// [server] overrides; None = auto (tailnet address, port 18081).
    pub server_host: Option<String>,
    pub server_port: Option<u16>,
    /// [server] loopback_only: explicit opt-in to serve on
    /// 127.0.0.1 without a bearer token (fork spec section 6).
    /// Default false: a token is mandatory outside loopback-only.
    pub loopback_only: bool,
    /// [overlay] presentation settings.
    pub overlay_enabled: bool,
    /// [preview] action preview window (top-right, no focus steal).
    pub preview_enabled: bool,
    /// [files] jail roots for read_file/write_file/list_dir, in
    /// addition to the default root (the user profile).
    pub file_roots: Vec<PathBuf>,
    /// Presence gate mode (`gui_gate`); default `auto`.
    pub gui_gate: GuiGate,
    /// Idle threshold in seconds for `gui_gate = "auto"`;
    /// default 60.
    pub gate_idle_seconds: u64,
    /// [operator] global hotkey toggling suspension (A3);
    /// "" disables the hotkey (the tray menu still works).
    pub operator_hotkey: String,
    /// [operator] what suspension blocks; default `input`.
    pub suspend_scope: SuspendScope,
    /// [input] default delivery method when neither the call nor
    /// a per-app profile names one (B2): sendinput|uia|message.
    pub default_input_method: String,
    /// [input] per-app preferred method by lowercased process
    /// name (B2). Explicit per-call method wins over this.
    pub input_method_profiles: HashMap<String, String>,
    /// [capture] backend preference (B6): auto|dxgi|gdi.
    pub capture_backend: String,
    /// [operator] stuck-input failsafe silence window (C1).
    pub failsafe_silence_s: u64,
    /// [operator] control-lock idle expiry (C2), seconds. Backstop
    /// only: the lock normally releases at operation_end and when
    /// an action call completes. Default 20.
    pub control_idle_s: u64,
    /// [protected] walled-garden settings (C9).
    pub protected_tier1_hard_deny: bool,
    pub protected_quarantine: bool,
    pub protected_operator_tier0: Vec<PathBuf>,
    pub protected_operator_tier1: Vec<PathBuf>,
    pub protected_mass_count: u64,
    pub protected_mass_bytes: u64,
    /// [captures] cache TTL and size cap (C10).
    pub captures_ttl_s: u64,
    pub captures_max_bytes: u64,
    /// [transfer] default read chunk and resume window (C8).
    pub transfer_chunk_bytes: u64,
    pub transfer_resume_window_s: u64,
    /// [escalation] unified cloud escalation (Addendum 2 B8
    /// rewrite): four model slots behind one master switch,
    /// off by default. The old standalone [vision] section is
    /// discarded entirely; a legacy section in the file is
    /// ignored. The API key is never stored here; it lives in
    /// the escalation Credential Manager entry (escalation.rs).
    pub escalation_enabled: bool,
    pub escalation_provider: String,
    pub escalation_vision_model: String,
    pub escalation_decision_text_model: String,
    pub escalation_decision_image_model: String,
    pub escalation_embedding_model: String,
    pub escalation_region_only: bool,
    pub escalation_triggers: Vec<String>,
    /// [escalation] oversized-result trimming threshold in
    /// characters; 0 disables trimming except per-call force.
    pub escalation_trim_threshold_chars: u64,
    /// [escalation] route trimming through the vision slot model
    /// instead of deterministic trimming (fallback: deterministic).
    pub escalation_trim_via_vision: bool,
    /// [browser] D1 browser module (CDP, attach-only): a settings
    /// opt-in to attach to an operator-launched Chromium debug
    /// endpoint. The server never launches a browser with
    /// debugging enabled; when nothing answers on the port the
    /// module reports itself unavailable and GUI tools take over.
    pub browser_cdp_enabled: bool,
    pub browser_cdp_port: u16,
    /// Human-readable note about the config source, for status.
    pub source_note: String,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            profile: Profile::Observe,
            profile_chosen: false,
            allow_processes: Vec::new(),
            block_win_keys: true,
            require_local_arm: false,
            audit_enabled: true,
            audit_frames: true,
            audit_frame_max: 400,
            auth_token: None,
            server_host: None,
            server_port: None,
            loopback_only: false,
            // Fork change (spec section 2): overlay and preview are
            // retained but default OFF; the app lives in the tray
            // unless the user opens it.
            overlay_enabled: false,
            preview_enabled: false,
            file_roots: Vec::new(),
            gui_gate: GuiGate::Auto,
            gate_idle_seconds: 60,
            operator_hotkey: "ctrl+alt+f8".to_string(),
            suspend_scope: SuspendScope::Input,
            default_input_method: "sendinput".to_string(),
            input_method_profiles: HashMap::new(),
            capture_backend: "auto".to_string(),
            failsafe_silence_s: 10,
            control_idle_s: 20,
            protected_tier1_hard_deny: false,
            protected_quarantine: false,
            protected_operator_tier0: Vec::new(),
            protected_operator_tier1: Vec::new(),
            protected_mass_count: 1000,
            protected_mass_bytes: 1_073_741_824,
            captures_ttl_s: 900,
            captures_max_bytes: 536_870_912,
            transfer_chunk_bytes: 4 * 1024 * 1024,
            transfer_resume_window_s: 3600,
            escalation_enabled: false,
            escalation_provider: "https://openrouter.ai/api/v1".to_string(),
            escalation_vision_model: String::new(),
            escalation_decision_text_model: String::new(),
            escalation_decision_image_model: String::new(),
            escalation_embedding_model: String::new(),
            escalation_region_only: true,
            escalation_triggers: vec!["find_miss".to_string()],
            escalation_trim_threshold_chars: 12000,
            escalation_trim_via_vision: false,
            browser_cdp_enabled: false,
            browser_cdp_port: 9222,
            source_note: "no config file; running in observe".to_string(),
        }
    }
}

impl Config {
    pub fn allows(&self, process_name: &str) -> bool {
        let name = process_name.to_lowercase();
        self.allow_processes.iter().any(|p| *p == name)
    }

    /// True when a non-empty bearer token is configured.
    pub fn has_token(&self) -> bool {
        self.auth_token
            .as_deref()
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false)
    }

    /// Fork spec section 6: requests must authenticate when a
    /// token is set, and also when loopback-only mode is off
    /// (in which case a missing token refuses serving outright).
    /// Only loopback-only mode without a token serves openly.
    pub fn auth_required(&self) -> bool {
        self.has_token() || !self.loopback_only
    }
}

#[derive(Deserialize, Default)]
struct RawConfig {
    profile: Option<String>,
    auth_token: Option<String>,
    gui_gate: Option<String>,
    gui_gate_idle_seconds: Option<u64>,
    guided: Option<RawGuided>,
    consent: Option<RawConsent>,
    audit: Option<RawAudit>,
    server: Option<RawServer>,
    overlay: Option<RawOverlay>,
    preview: Option<RawPreview>,
    files: Option<RawFiles>,
    operator: Option<RawOperator>,
    input: Option<RawInput>,
    capture: Option<RawCapture>,
    protected: Option<RawProtected>,
    captures: Option<RawCaptures>,
    transfer: Option<RawTransfers>,
    escalation: Option<RawEscalation>,
    browser: Option<RawBrowser>,
}

#[derive(Deserialize, Default)]
struct RawFiles {
    roots: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
struct RawPreview {
    enabled: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawServer {
    host: Option<String>,
    port: Option<u16>,
    loopback_only: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawOverlay {
    enabled: Option<bool>,
    // Legacy toast keys (lang/title/sub) have no fields here and
    // are ignored on load: the A6 amendment removed the toast
    // and every toast text setting.
}

#[derive(Deserialize, Default)]
struct RawGuided {
    allow_processes: Option<Vec<String>>,
    block_win_keys: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawConsent {
    require_local_arm: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawAudit {
    enabled: Option<bool>,
    frames_enabled: Option<bool>,
    frame_max_count: Option<usize>,
}

#[derive(Deserialize, Default)]
struct RawOperator {
    hotkey: Option<String>,
    suspend_scope: Option<String>,
    failsafe_silence_seconds: Option<u64>,
    control_idle_expiry_seconds: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RawInput {
    default_method: Option<String>,
    methods: Option<HashMap<String, String>>,
}

#[derive(Deserialize, Default)]
struct RawCapture {
    backend: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawProtected {
    tier1_hard_deny: Option<bool>,
    quarantine: Option<bool>,
    operator_tier0: Option<Vec<String>>,
    operator_tier1: Option<Vec<String>>,
    mass_count: Option<u64>,
    mass_bytes: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RawCaptures {
    ttl_seconds: Option<u64>,
    max_bytes: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RawTransfers {
    chunk_bytes: Option<u64>,
    resume_window_seconds: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RawEscalation {
    enabled: Option<bool>,
    provider: Option<String>,
    vision_model: Option<String>,
    decision_text_model: Option<String>,
    decision_image_model: Option<String>,
    embedding_model: Option<String>,
    region_only: Option<bool>,
    triggers: Option<Vec<String>>,
    trim_threshold_chars: Option<u64>,
    trim_via_vision: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawBrowser {
    enabled: Option<bool>,
    port: Option<u16>,
}

/// The winmuse data directory: %LOCALAPPDATA%\winmuse.
pub fn data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("winmuse")
    } else if let Ok(home) = std::env::var("USERPROFILE") {
        PathBuf::from(home).join("AppData").join("Local").join("winmuse")
    } else {
        PathBuf::from("winmuse")
    }
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("WINMUSE_CONFIG") {
        PathBuf::from(p)
    } else {
        data_dir().join("config.toml")
    }
}

pub fn audit_path() -> PathBuf {
    data_dir().join("audit.jsonl")
}

/// Load and parse the config file. A missing file is not an error:
/// it yields the observe default with an explanatory note.
pub fn load(path: &PathBuf) -> Result<Config, String> {
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(Config::default());
        }
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let raw: RawConfig =
        toml::from_str(&text).map_err(|e| format!("invalid config {}: {e}", path.display()))?;
    let mut cfg = Config {
        source_note: format!("loaded from {}", path.display()),
        ..Default::default()
    };
    match raw.profile.as_deref() {
        None => {
            cfg.source_note = format!(
                "{} sets no profile; running in observe",
                path.display()
            );
        }
        Some("observe") => {
            cfg.profile = Profile::Observe;
            cfg.profile_chosen = true;
        }
        Some("guided") => {
            cfg.profile = Profile::Guided;
            cfg.profile_chosen = true;
        }
        Some("full") => {
            cfg.profile = Profile::Full;
            cfg.profile_chosen = true;
        }
        Some(other) => {
            return Err(format!(
                "unknown profile '{other}' in {} (expected observe|guided|full)",
                path.display()
            ));
        }
    }
    if let Some(g) = raw.guided {
        if let Some(list) = g.allow_processes {
            cfg.allow_processes =
                list.iter().map(|s| s.trim().to_lowercase()).collect();
        }
        if let Some(b) = g.block_win_keys {
            cfg.block_win_keys = b;
        }
    }
    if let Some(c) = raw.consent {
        if let Some(b) = c.require_local_arm {
            cfg.require_local_arm = b;
        }
    }
    if let Some(a) = raw.audit {
        if let Some(b) = a.enabled {
            cfg.audit_enabled = b;
        }
        if let Some(b) = a.frames_enabled {
            cfg.audit_frames = b;
        }
        if let Some(n) = a.frame_max_count {
            cfg.audit_frame_max = n;
        }
    }
    if let Some(t) = raw.auth_token {
        let t = t.trim().to_string();
        if !t.is_empty() {
            cfg.auth_token = Some(t);
        }
    }
    if let Some(sv) = raw.server {
        cfg.server_host = sv.host.filter(|h| !h.trim().is_empty());
        cfg.server_port = sv.port;
        if let Some(b) = sv.loopback_only {
            cfg.loopback_only = b;
        }
    }
    if let Some(ov) = raw.overlay {
        if let Some(b) = ov.enabled {
            cfg.overlay_enabled = b;
        }
    }
    if let Some(pv) = raw.preview {
        if let Some(b) = pv.enabled {
            cfg.preview_enabled = b;
        }
    }
    if let Some(f) = raw.files {
        if let Some(roots) = f.roots {
            cfg.file_roots = roots
                .into_iter()
                .map(|s| s.trim().to_string())
                .filter(|s| !s.is_empty())
                .map(PathBuf::from)
                .collect();
        }
    }
    match raw.gui_gate.as_deref() {
        None => {}
        Some("auto") => cfg.gui_gate = GuiGate::Auto,
        Some("on") => cfg.gui_gate = GuiGate::On,
        Some("always_confirm") => cfg.gui_gate = GuiGate::AlwaysConfirm,
        Some("off") => cfg.gui_gate = GuiGate::Off,
        Some(other) => {
            return Err(format!(
                "unknown gui_gate '{other}' in {} (expected auto|on|off)",
                path.display()
            ));
        }
    }
    if let Some(n) = raw.gui_gate_idle_seconds {
        cfg.gate_idle_seconds = n;
    }
    if let Some(op) = raw.operator {
        if let Some(h) = op.hotkey {
            cfg.operator_hotkey = h.trim().to_string();
        }
        if let Some(n) = op.failsafe_silence_seconds {
            cfg.failsafe_silence_s = n;
        }
        if let Some(n) = op.control_idle_expiry_seconds {
            cfg.control_idle_s = n;
        }
        match op.suspend_scope.as_deref() {
            None => {}
            Some("input") => cfg.suspend_scope = SuspendScope::Input,
            Some("all_actions") => cfg.suspend_scope = SuspendScope::AllActions,
            Some(other) => {
                return Err(format!(
                    "unknown suspend_scope '{other}' in {} (expected input|all_actions)",
                    path.display()
                ));
            }
        }
    }
    if let Some(inp) = raw.input {
        if let Some(m) = inp.default_method {
            let m = m.trim().to_lowercase();
            match m.as_str() {
                "sendinput" | "uia" | "message" => cfg.default_input_method = m,
                other => {
                    return Err(format!(
                        "unknown input default_method '{other}' in {} (expected sendinput|uia|message)",
                        path.display()
                    ));
                }
            }
        }
        if let Some(map) = inp.methods {
            for (proc, m) in map {
                let m = m.trim().to_lowercase();
                match m.as_str() {
                    "sendinput" | "uia" | "message" => {
                        cfg.input_method_profiles
                            .insert(proc.trim().to_lowercase(), m);
                    }
                    other => {
                        return Err(format!(
                            "unknown input method '{other}' for '{proc}' in {} (expected sendinput|uia|message)",
                            path.display()
                        ));
                    }
                }
            }
        }
    }
    if let Some(cap) = raw.capture {
        if let Some(b) = cap.backend {
            let b = b.trim().to_lowercase();
            match crate::capture::BackendPref::parse(&b) {
                Some(_) => cfg.capture_backend = b,
                None => {
                    return Err(format!(
                        "unknown capture backend '{b}' in {} (expected auto|dxgi|gdi)",
                        path.display()
                    ));
                }
            }
        }
    }
    if let Some(p) = raw.protected {
        if let Some(b) = p.tier1_hard_deny {
            cfg.protected_tier1_hard_deny = b;
        }
        if let Some(b) = p.quarantine {
            cfg.protected_quarantine = b;
        }
        if let Some(list) = p.operator_tier0 {
            cfg.protected_operator_tier0 = list
                .into_iter()
                .map(|s| PathBuf::from(s.trim()))
                .filter(|s| !s.as_os_str().is_empty())
                .collect();
        }
        if let Some(list) = p.operator_tier1 {
            cfg.protected_operator_tier1 = list
                .into_iter()
                .map(|s| PathBuf::from(s.trim()))
                .filter(|s| !s.as_os_str().is_empty())
                .collect();
        }
        if let Some(n) = p.mass_count {
            cfg.protected_mass_count = n;
        }
        if let Some(n) = p.mass_bytes {
            cfg.protected_mass_bytes = n;
        }
    }
    if let Some(c) = raw.captures {
        if let Some(n) = c.ttl_seconds {
            cfg.captures_ttl_s = n;
        }
        if let Some(n) = c.max_bytes {
            cfg.captures_max_bytes = n;
        }
    }
    if let Some(t) = raw.transfer {
        if let Some(n) = t.chunk_bytes {
            cfg.transfer_chunk_bytes = n.clamp(64 * 1024, 16 * 1024 * 1024);
        }
        if let Some(n) = t.resume_window_seconds {
            cfg.transfer_resume_window_s = n;
        }
    }
    if let Some(v) = raw.escalation {
        if let Some(b) = v.enabled {
            cfg.escalation_enabled = b;
        }
        if let Some(s) = v.provider {
            cfg.escalation_provider = s;
        }
        if let Some(s) = v.vision_model {
            cfg.escalation_vision_model = s;
        }
        if let Some(s) = v.decision_text_model {
            cfg.escalation_decision_text_model = s;
        }
        if let Some(s) = v.decision_image_model {
            cfg.escalation_decision_image_model = s;
        }
        if let Some(s) = v.embedding_model {
            cfg.escalation_embedding_model = s;
        }
        if let Some(b) = v.region_only {
            cfg.escalation_region_only = b;
        }
        if let Some(list) = v.triggers {
            cfg.escalation_triggers = list
                .into_iter()
                .map(|s| s.trim().to_ascii_lowercase())
                .filter(|s| !s.is_empty())
                .collect();
        }
        if let Some(n) = v.trim_threshold_chars {
            cfg.escalation_trim_threshold_chars = n;
        }
        if let Some(b) = v.trim_via_vision {
            cfg.escalation_trim_via_vision = b;
        }
    }
    if let Some(v) = raw.browser {
        if let Some(b) = v.enabled {
            cfg.browser_cdp_enabled = b;
        }
        if let Some(n) = v.port {
            cfg.browser_cdp_port = n.max(1);
        }
    }
    Ok(cfg)
}

/// Serialize a Config back to TOML (used by the settings GUI).
/// Fields the GUI does not edit are written back unchanged.
pub fn save(path: &PathBuf, cfg: &Config) -> std::io::Result<()> {
    // Full TOML basic-string escaping: a value containing a
    // newline or other control character (a pasted token, a custom
    // toast) must still serialize to valid TOML.
    let esc = |s: &str| {
        let mut out = String::with_capacity(s.len());
        for c in s.chars() {
            match c {
                '\\' => out.push_str("\\\\"),
                '"' => out.push_str("\\\""),
                '\n' => out.push_str("\\n"),
                '\r' => out.push_str("\\r"),
                '\t' => out.push_str("\\t"),
                c if (c as u32) < 0x20 => {
                    out.push_str(&format!("\\u{:04X}", c as u32));
                }
                c => out.push(c),
            }
        }
        out
    };
    let mut out = String::new();
    out.push_str("# winmuse configuration\n");
    out.push_str("# Written by the settings GUI; the resident process hot-reloads this file.\n\n");
    out.push_str(&format!("profile = \"{}\"\n", cfg.profile.as_str()));
    if let Some(t) = &cfg.auth_token {
        out.push_str(&format!("auth_token = \"{}\"\n", esc(t)));
    }
    out.push_str(&format!(
        "\ngui_gate = \"{}\"\ngui_gate_idle_seconds = {}\n",
        cfg.gui_gate.as_str(),
        cfg.gate_idle_seconds
    ));
    out.push_str("\n[guided]\nallow_processes = [");
    out.push_str(
        &cfg.allow_processes
            .iter()
            .map(|p| format!("\"{}\"", esc(p)))
            .collect::<Vec<_>>()
            .join(", "),
    );
    out.push_str("]\n");
    out.push_str(&format!("block_win_keys = {}\n", cfg.block_win_keys));
    out.push_str(&format!("\n[consent]\nrequire_local_arm = {}\n", cfg.require_local_arm));
    out.push_str(&format!("\n[audit]\nenabled = {}\n", cfg.audit_enabled));
    out.push_str(&format!("frames_enabled = {}\n", cfg.audit_frames));
    out.push_str(&format!("frame_max_count = {}\n", cfg.audit_frame_max));
    if cfg.server_host.is_some() || cfg.server_port.is_some() || cfg.loopback_only {
        out.push_str("\n[server]\n");
        if let Some(h) = &cfg.server_host {
            out.push_str(&format!("host = \"{}\"\n", esc(h)));
        }
        if let Some(p) = cfg.server_port {
            out.push_str(&format!("port = {p}\n"));
        }
        if cfg.loopback_only {
            out.push_str("loopback_only = true\n");
        }
    }
    out.push_str("\n[overlay]\n");
    out.push_str(&format!("enabled = {}\n", cfg.overlay_enabled));
    out.push_str("\n[preview]\n");
    out.push_str(&format!("enabled = {}\n", cfg.preview_enabled));
    out.push_str("\n[operator]\n");
    out.push_str(&format!("hotkey = \"{}\"\n", esc(&cfg.operator_hotkey)));
    out.push_str(&format!("suspend_scope = \"{}\"\n", cfg.suspend_scope.as_str()));
    out.push_str(&format!(
        "failsafe_silence_seconds = {}\n",
        cfg.failsafe_silence_s
    ));
    out.push_str(&format!(
        "control_idle_expiry_seconds = {}\n",
        cfg.control_idle_s
    ));
    out.push_str("\n[input]\n");
    out.push_str(&format!("default_method = \"{}\"\n", esc(&cfg.default_input_method)));
    if !cfg.input_method_profiles.is_empty() {
        let mut pairs: Vec<(String, String)> = cfg
            .input_method_profiles
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        pairs.sort();
        let inner = pairs
            .iter()
            .map(|(k, v)| format!("\"{}\" = \"{}\"", esc(k), esc(v)))
            .collect::<Vec<_>>()
            .join(", ");
        out.push_str(&format!("methods = {{ {inner} }}\n"));
    }
    out.push_str("\n[capture]\n");
    out.push_str(&format!("backend = \"{}\"\n", esc(&cfg.capture_backend)));
    out.push_str("\n[captures]\n");
    out.push_str(&format!("ttl_seconds = {}\n", cfg.captures_ttl_s));
    out.push_str(&format!("max_bytes = {}\n", cfg.captures_max_bytes));
    out.push_str("\n[transfer]\n");
    out.push_str(&format!("chunk_bytes = {}\n", cfg.transfer_chunk_bytes));
    out.push_str(&format!("resume_window_seconds = {}\n", cfg.transfer_resume_window_s));
    out.push_str("\n[escalation]\n");
    out.push_str(&format!("enabled = {}\n", cfg.escalation_enabled));
    out.push_str(&format!("provider = \"{}\"\n", esc(&cfg.escalation_provider)));
    out.push_str(&format!("vision_model = \"{}\"\n", esc(&cfg.escalation_vision_model)));
    out.push_str(&format!("decision_text_model = \"{}\"\n", esc(&cfg.escalation_decision_text_model)));
    out.push_str(&format!("decision_image_model = \"{}\"\n", esc(&cfg.escalation_decision_image_model)));
    out.push_str(&format!("embedding_model = \"{}\"\n", esc(&cfg.escalation_embedding_model)));
    out.push_str(&format!("region_only = {}\n", cfg.escalation_region_only));
    out.push_str(&format!(
        "trim_threshold_chars = {}\n",
        cfg.escalation_trim_threshold_chars
    ));
    out.push_str(&format!(
        "trim_via_vision = {}\n",
        cfg.escalation_trim_via_vision
    ));
    out.push_str(&format!(
        "triggers = [{}]\n",
        cfg.escalation_triggers
            .iter()
            .map(|t| format!("\"{}\"", esc(t)))
            .collect::<Vec<_>>()
            .join(", ")
    ));
    out.push_str("\n[browser]\n");
    out.push_str(&format!("enabled = {}\n", cfg.browser_cdp_enabled));
    out.push_str(&format!("port = {}\n", cfg.browser_cdp_port));
    out.push_str("\n[protected]\n");
    out.push_str(&format!("tier1_hard_deny = {}\n", cfg.protected_tier1_hard_deny));
    out.push_str(&format!("quarantine = {}\n", cfg.protected_quarantine));
    out.push_str(&format!("mass_count = {}\n", cfg.protected_mass_count));
    out.push_str(&format!("mass_bytes = {}\n", cfg.protected_mass_bytes));
    if !cfg.protected_operator_tier0.is_empty() {
        out.push_str("operator_tier0 = [");
        out.push_str(
            &cfg
                .protected_operator_tier0
                .iter()
                .map(|p| format!("\"{}\"", esc(&p.to_string_lossy())))
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push_str("]\n");
    }
    if !cfg.protected_operator_tier1.is_empty() {
        out.push_str("operator_tier1 = [");
        out.push_str(
            &cfg
                .protected_operator_tier1
                .iter()
                .map(|p| format!("\"{}\"", esc(&p.to_string_lossy())))
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push_str("]\n");
    }
    if !cfg.file_roots.is_empty() {
        out.push_str("\n[files]\nroots = [");
        out.push_str(
            &cfg.file_roots
                .iter()
                .map(|p| format!("\"{}\"", esc(&p.to_string_lossy())))
                .collect::<Vec<_>>()
                .join(", "),
        );
        out.push_str("]\n");
    }
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)?;
    }
    std::fs::write(path, out)
}

/// True when the Windows UI language is Japanese.
pub fn os_is_japanese() -> bool {
    // GetUserDefaultUILanguage: primary language id 0x11 = Japanese.
    let langid = unsafe { windows::Win32::Globalization::GetUserDefaultUILanguage() };
    langid & 0x3FF == 0x11
}


fn mtime_of(path: &PathBuf) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

/// Poll the config file every 2 s and hot-reload on change. Invalid
/// edits are logged and rejected; the running config is kept.
pub fn spawn_watcher(shared: Arc<Shared>, path: PathBuf) {
    std::thread::spawn(move || {
        let mut last = mtime_of(&path);
        let mut attempts = 0;
        loop {
            std::thread::sleep(Duration::from_secs(2));
            let now = mtime_of(&path);
            if now != last {
                match load(&path) {
                    Ok(cfg) => {
                        tracing::info!(
                            "config reloaded: profile={} ({})",
                            cfg.profile.as_str(),
                            cfg.source_note
                        );
                        let pref = crate::capture::BackendPref::parse(&cfg.capture_backend)
                            .unwrap_or(crate::capture::BackendPref::Auto);
                        *shared.config.write().unwrap() = cfg;
                        crate::capture::set_backend_pref(pref);
                        last = now;
                        attempts = 0;
                    }
                    Err(e) => {
                        // A failed load must not consume the change:
                        // the file may only be momentarily locked by
                        // whatever wrote it (scp, an editor). Retry a
                        // few times, then give up on this version
                        // until it changes again.
                        attempts += 1;
                        if attempts <= 3 {
                            tracing::warn!("config reload failed, will retry: {e}");
                        }
                        if attempts >= 5 {
                            tracing::warn!("config reload rejected, keeping previous: {e}");
                            last = now;
                            attempts = 0;
                        }
                    }
                }
            }
        }
    });
}
