//! Server configuration: `%LOCALAPPDATA%\AniMachina\config.toml`
//! (override with the ANIMACHINA_CONFIG environment variable).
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

/// Per-instance browser policy (section 4.9): how the CDP
/// channel may be used for one browser + profile directory.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum BrowserPolicyMode {
    /// CDP never usable; runtime grants refused. GUI tools only.
    GuiOnly,
    /// CDP usable only under an active task/session grant.
    Attach,
    /// CDP usable without a grant (the preferred channel).
    CdpPreferred,
}

impl BrowserPolicyMode {
    pub fn as_str(&self) -> &'static str {
        match self {
            BrowserPolicyMode::GuiOnly => "gui_only",
            BrowserPolicyMode::Attach => "attach",
            BrowserPolicyMode::CdpPreferred => "cdp_preferred",
        }
    }

    pub fn parse(s: &str) -> Option<Self> {
        match s.trim().to_lowercase().as_str() {
            "gui_only" | "gui-only" => Some(BrowserPolicyMode::GuiOnly),
            "attach" | "attach_when_available" => Some(BrowserPolicyMode::Attach),
            "cdp_preferred" | "cdp-preferred" => Some(BrowserPolicyMode::CdpPreferred),
            _ => None,
        }
    }
}

/// One persisted per-instance browser policy entry, keyed by
/// browser product + profile directory (section 4.9).
#[derive(Clone, Debug, PartialEq)]
pub struct BrowserPolicy {
    pub browser: String,
    pub profile_dir: String,
    pub mode: BrowserPolicyMode,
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

/// One fallback entry in a slot's model chain (Addendum 3
/// section 21): its own model id and optional custom endpoint.
/// The entry's API key, when its endpoint is custom, lives in
/// Credential Manager under the entry's numbered target.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct EscalationFallback {
    pub model: String,
    pub endpoint: String,
    /// Custom-endpoint opt-in for this fallback (parity with
    /// the slot toggle): when true the fallback reads only its
    /// own endpoint and key; when false its boxes are ignored
    /// and it inherits the slot resolution. Legacy entries
    /// without the key derive it from a non-empty endpoint.
    pub custom: bool,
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
    /// [audit] audit file size cap in bytes; oldest lines
    /// rotate out past it (spec 9.6). 0 disables the cap.
    pub audit_max_bytes: u64,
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
    /// [server] serve_loopback: also bind 127.0.0.1 alongside the
    /// primary (tailnet/custom) address, so local clients and
    /// `tailscale serve` (which needs a loopback backend) work while
    /// the tailnet address keeps working. Default true. Ignored when
    /// loopback_only is set or the primary is already loopback/any.
    pub serve_loopback: bool,
    /// [server] refs_allow_re_resolve: server-wide default for
    /// ref-consuming tools' `allow_re_resolve` argument
    /// (Prompt 3). True (default) re-resolves an expired ref by
    /// identity on use; false keeps the strict legacy contract
    /// (expired ref = STALE_REF, no attempt).
    pub refs_allow_re_resolve: bool,
    /// [server] public_url: canonical public base URL used for MCP
    /// OAuth discovery (issuer and protected-resource metadata),
    /// e.g. https://home.tail0.ts.net. None = derive it: the
    /// Tailscale DNS name over HTTPS when present, else the
    /// primary bind address.
    pub server_public_url: Option<String>,
    /// [overlay] presentation settings.
    pub overlay_enabled: bool,
    pub operating_popup_enabled: bool,
    /// [overlay] when the glow may show (Prompt 12):
    /// "input_only" (default: only while physical input is
    /// delivered), "always" (legacy: any operation), or "off"
    /// (never). Precedence: overlay_enabled = false wins over
    /// every mode (no glow, no banner); overlay_mode then
    /// gates the glow; input_hint_banner only toggles the
    /// cancel/pause hint banner that accompanies the glow.
    pub overlay_mode: String,
    /// [overlay] show the top-centre hint banner while the
    /// glow is on (Prompt 12); default true.
    pub input_hint_banner: bool,
    /// [overlay] user-presence handoff prompt at operation_begin:
    /// "auto" (default: prompt when the PC user is active) or
    /// "off" (never prompt; legacy behaviour).
    pub handoff_prompt: String,
    /// [overlay] idle threshold in seconds: the user counts as
    /// active below it. Default 60.
    pub handoff_idle_threshold_s: u64,
    /// [overlay] seconds the handoff prompt waits for an answer
    /// before proceeding (timeout = consent). Default 30.
    pub handoff_timeout_s: u64,
    /// [overlay] seconds after an approval (explicit or by
    /// timeout) during which further prompts are suppressed.
    /// Default 300.
    pub handoff_cooldown_s: u64,
    /// [preview] action preview window (top-right, no focus steal).
    pub preview_enabled: bool,
    /// [preview] auto-dismiss seconds after a frame is shown;
    /// 0 = never time out. Default 30.
    pub preview_timeout_s: u64,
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
    /// [operator] idle expiry (C2), seconds: how long the input
    /// control lock may sit idle before another session may take
    /// it (backstop only; the lock normally releases at
    /// operation_end and when an action call completes) AND how
    /// long an operation may go without an acting call before the
    /// server auto-ends it (overlay/preview hidden, audit-logged).
    /// Default 20.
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
    pub escalation_decision_model: String,
    pub escalation_image_decision_model: String,
    pub escalation_embedding_model: String,
    pub escalation_region_only: bool,
    pub escalation_triggers: Vec<String>,
    /// [escalation] oversized-result trimming threshold in
    /// characters; 0 disables trimming except per-call force.
    pub escalation_trim_threshold_chars: u64,
    /// [escalation] route trimming through the vision slot model
    /// instead of deterministic trimming (fallback: deterministic).
    pub escalation_assist_trimming: bool,
    /// Per-slot custom endpoints (Addendum 3 section 1): empty
    /// means the shared provider base URL. A slot with a custom
    /// endpoint uses its own Credential Manager key.
    pub escalation_vision_endpoint: String,
    pub escalation_decision_endpoint: String,
    pub escalation_image_decision_endpoint: String,
    pub escalation_embedding_endpoint: String,
    /// Custom-endpoint opt-in per slot: when false the slot
    /// ignores its custom endpoint and key entirely and uses
    /// the shared primary endpoint and key. When true the slot
    /// reads only its custom endpoint and key boxes.
    pub escalation_vision_custom: bool,
    pub escalation_decision_custom: bool,
    pub escalation_image_decision_custom: bool,
    pub escalation_embedding_custom: bool,
    /// Fallback chains (Addendum 3 section 21): ordered extra
    /// models per slot, tried when the primary fails, times out,
    /// or (decision slots) answers below the fallthrough threshold.
    pub escalation_vision_fallbacks: Vec<EscalationFallback>,
    pub escalation_decision_fallbacks: Vec<EscalationFallback>,
    pub escalation_image_decision_fallbacks: Vec<EscalationFallback>,
    pub escalation_embedding_fallbacks: Vec<EscalationFallback>,
    pub escalation_cache_ttl_s: u64,
    pub escalation_cache_max_entries: usize,
    pub escalation_max_calls_per_minute: u64,
    pub escalation_max_calls_per_operation: u64,
    /// [browser] D1 browser module (CDP, attach-only): a settings
    /// opt-in to attach to an operator-launched Chromium debug
    /// endpoint. The server never launches a browser with
    /// debugging enabled; when nothing answers on the port the
    /// module reports itself unavailable and GUI tools take over.
    pub browser_cdp_enabled: bool,
    pub browser_cdp_port: u16,
    /// Per-instance browser policies (section 4.9), persisted
    /// as [[browser.policy]] entries. Instances with no entry
    /// default to Attach (the grantable state).
    pub browser_policies: Vec<BrowserPolicy>,
    /// [setup] first-run setup progress (D2/D6). The server must
    /// not bind non-loopback until `bind_gate_open` passes;
    /// `setup_done` flips when the first client connects.
    pub serving_started: bool,
    /// [setup] token auth explicitly disabled (OAuth-only use):
    /// satisfies the bind gate's credential arm without a token.
    pub oauth_only: bool,
    /// [setup] chosen network path: "loopback" | "lan" | "mesh".
    /// None = legacy auto (tailnet-derived, pre-setup installs).
    pub network_path: Option<String>,
    /// [setup] mesh provider when the path is "mesh":
    /// "tailscale" | "zerotier" | "netbird".
    pub mesh_provider: Option<String>,
    pub setup_done: bool,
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
            audit_max_bytes: 104_857_600,
            auth_token: None,
            server_host: None,
            server_port: None,
            loopback_only: false,
            serve_loopback: true,
            refs_allow_re_resolve: true,
            server_public_url: None,
            // Fork change (spec section 2): overlay and preview are
            // retained but default OFF; the app lives in the tray
            // unless the user opens it.
            overlay_enabled: false,
            operating_popup_enabled: true,
            overlay_mode: "input_only".to_string(),
            input_hint_banner: true,
            handoff_prompt: "auto".to_string(),
            handoff_idle_threshold_s: 60,
            handoff_timeout_s: 30,
            handoff_cooldown_s: 300,
            preview_enabled: false,
            preview_timeout_s: 30,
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
            escalation_decision_model: String::new(),
            escalation_image_decision_model: String::new(),
            escalation_embedding_model: String::new(),
            escalation_region_only: true,
            escalation_triggers: vec!["find_miss".to_string()],
            escalation_trim_threshold_chars: 12000,
            escalation_assist_trimming: false,
            escalation_vision_endpoint: String::new(),
            escalation_decision_endpoint: String::new(),
            escalation_image_decision_endpoint: String::new(),
            escalation_embedding_endpoint: String::new(),
            escalation_vision_custom: false,
            escalation_decision_custom: false,
            escalation_image_decision_custom: false,
            escalation_embedding_custom: false,
            escalation_vision_fallbacks: Vec::new(),
            escalation_decision_fallbacks: Vec::new(),
            escalation_image_decision_fallbacks: Vec::new(),
            escalation_embedding_fallbacks: Vec::new(),
            escalation_cache_ttl_s: 300,
            escalation_cache_max_entries: 128,
            escalation_max_calls_per_minute: 60,
            escalation_max_calls_per_operation: 50,
            browser_cdp_enabled: false,
            browser_cdp_port: 9222,
            browser_policies: Vec::new(),
            serving_started: false,
            oauth_only: false,
            network_path: None,
            mesh_provider: None,
            setup_done: false,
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
    /// Effective policy for one instance key (browser + profile
    /// directory, case-insensitive). No entry = Attach, the
    /// grantable default (section 4.9).
    pub fn policy_for(&self, browser: &str, profile_dir: &str) -> BrowserPolicyMode {
        for p in &self.browser_policies {
            if p.browser.eq_ignore_ascii_case(browser)
                && p.profile_dir.eq_ignore_ascii_case(profile_dir)
            {
                return p.mode;
            }
        }
        BrowserPolicyMode::Attach
    }

    pub fn auth_required(&self) -> bool {
        self.has_token() || !self.loopback_only
    }

    /// Bind gate (D2): no non-loopback bind until a profile was
    /// chosen, a credential is in place (token set, or token auth
    /// explicitly disabled for OAuth-only use), and the operator
    /// pressed "Start serving". Before that: loopback only.
    pub fn bind_gate_open(&self) -> bool {
        self.profile_chosen
            && (self.has_token() || self.oauth_only)
            && self.serving_started
    }

    /// Setup-complete (D6): the persisted flag, or any registered
    /// OAuth client exists (the first client has connected).
    pub fn setup_complete(&self) -> bool {
        self.setup_done || crate::oauth::registered_client_count() > 0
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
    setup: Option<RawSetup>,
}

#[derive(Deserialize, Default)]
struct RawSetup {
    serving_started: Option<bool>,
    oauth_only: Option<bool>,
    network_path: Option<String>,
    mesh_provider: Option<String>,
    setup_done: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawFiles {
    roots: Option<Vec<String>>,
}

#[derive(Deserialize, Default)]
struct RawPreview {
    enabled: Option<bool>,
    timeout_seconds: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RawServer {
    host: Option<String>,
    port: Option<u16>,
    loopback_only: Option<bool>,
    serve_loopback: Option<bool>,
    refs_allow_re_resolve: Option<bool>,
    public_url: Option<String>,
}

#[derive(Deserialize, Default)]
struct RawOverlay {
    enabled: Option<bool>,
    operating_popup: Option<bool>,
    mode: Option<String>,
    input_hint_banner: Option<bool>,
    handoff_prompt: Option<String>,
    handoff_idle_threshold_s: Option<u64>,
    handoff_timeout_s: Option<u64>,
    handoff_cooldown_s: Option<u64>,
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
    max_bytes: Option<u64>,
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
    decision_model: Option<String>,
    decision_text_model: Option<String>,
    image_decision_model: Option<String>,
    decision_image_model: Option<String>,
    embedding_model: Option<String>,
    region_only: Option<bool>,
    triggers: Option<Vec<String>>,
    trim_threshold_chars: Option<u64>,
    assist_trimming: Option<bool>,
    trim_via_vision: Option<bool>,
    vision_endpoint: Option<String>,
    decision_endpoint: Option<String>,
    decision_text_endpoint: Option<String>,
    image_decision_endpoint: Option<String>,
    decision_image_endpoint: Option<String>,
    embedding_endpoint: Option<String>,
    vision_custom: Option<bool>,
    decision_custom: Option<bool>,
    image_decision_custom: Option<bool>,
    embedding_custom: Option<bool>,
    vision_fallbacks: Option<Vec<RawEscalationFallback>>,
    decision_fallbacks: Option<Vec<RawEscalationFallback>>,
    decision_text_fallbacks: Option<Vec<RawEscalationFallback>>,
    image_decision_fallbacks: Option<Vec<RawEscalationFallback>>,
    decision_image_fallbacks: Option<Vec<RawEscalationFallback>>,
    embedding_fallbacks: Option<Vec<RawEscalationFallback>>,
    cache_ttl_seconds: Option<u64>,
    cache_max_entries: Option<u64>,
    max_calls_per_minute: Option<u64>,
    max_calls_per_operation: Option<u64>,
}

#[derive(Deserialize, Default)]
struct RawEscalationFallback {
    model: Option<String>,
    endpoint: Option<String>,
    custom: Option<bool>,
}

#[derive(Deserialize, Default)]
struct RawBrowser {
    enabled: Option<bool>,
    port: Option<u16>,
    #[serde(default)]
    policy: Vec<RawBrowserPolicy>,
}

#[derive(Deserialize, Default)]
struct RawBrowserPolicy {
    browser: Option<String>,
    profile_dir: Option<String>,
    mode: Option<String>,
}

/// The AniMachina data directory: %LOCALAPPDATA%\AniMachina.
pub fn data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("AniMachina")
    } else if let Ok(home) = std::env::var("USERPROFILE") {
        PathBuf::from(home).join("AppData").join("Local").join("AniMachina")
    } else {
        PathBuf::from("AniMachina")
    }
}

/// Legacy winmuse data directory (pre-rebrand installs).
pub fn legacy_data_dir() -> PathBuf {
    if let Ok(local) = std::env::var("LOCALAPPDATA") {
        PathBuf::from(local).join("winmuse")
    } else if let Ok(home) = std::env::var("USERPROFILE") {
        PathBuf::from(home).join("AppData").join("Local").join("winmuse")
    } else {
        PathBuf::from("winmuse")
    }
}

/// One-time first-run import from a legacy winmuse install: when the
/// AniMachina data dir is absent and the winmuse one exists, copy the
/// config, audit log, OAuth registrations, and token store across
/// (as files; contents are never read or printed). No-op afterwards.
pub fn import_legacy_data_once() {
    if std::env::var("ANIMACHINA_CONFIG").is_ok() {
        return;
    }
    let dir = data_dir();
    if dir.exists() {
        return;
    }
    let legacy = legacy_data_dir();
    if !legacy.is_dir() {
        return;
    }
    if let Err(e) = std::fs::create_dir_all(&dir) {
        tracing::warn!("legacy data import: cannot create {}: {e}", dir.display());
        return;
    }
    for name in ["config.toml", "audit.jsonl", "oauth.toml", "tokens.toml"] {
        let src = legacy.join(name);
        if src.is_file() {
            if let Err(e) = std::fs::copy(&src, dir.join(name)) {
                tracing::warn!("legacy data import: cannot copy {name}: {e}");
            }
        }
    }
    tracing::info!("imported legacy winmuse data into {}", dir.display());
}

pub fn config_path() -> PathBuf {
    if let Ok(p) = std::env::var("ANIMACHINA_CONFIG") {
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
        if let Some(n) = a.max_bytes {
            cfg.audit_max_bytes = n;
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
        if let Some(b) = sv.serve_loopback {
            cfg.serve_loopback = b;
        }
        if let Some(b) = sv.refs_allow_re_resolve {
            cfg.refs_allow_re_resolve = b;
        }
        cfg.server_public_url = sv
            .public_url
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty());
    }
    // [setup] mapping runs after profile/token so the legacy
    // inference below can see both. A pre-setup install (profile
    // chosen, token set, no serving_started key) was already
    // serving and stays serving; an explicit false is honored.
    let legacy_serving = cfg.profile_chosen && cfg.has_token();
    if let Some(su) = raw.setup {
        cfg.oauth_only = su.oauth_only.unwrap_or(false);
        cfg.network_path = su
            .network_path
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        cfg.mesh_provider = su
            .mesh_provider
            .map(|s| s.trim().to_ascii_lowercase())
            .filter(|s| !s.is_empty());
        cfg.setup_done = su.setup_done.unwrap_or(false);
        cfg.serving_started = su.serving_started.unwrap_or(legacy_serving);
    } else {
        cfg.serving_started = legacy_serving;
    }
    if let Some(ov) = raw.overlay {
        if let Some(b) = ov.enabled {
            cfg.overlay_enabled = b;
        }
        if let Some(b) = ov.operating_popup {
            cfg.operating_popup_enabled = b;
        }
        if let Some(m) = ov.mode {
            match m.trim().to_lowercase().as_str() {
                "input_only" | "always" | "off" => {
                    cfg.overlay_mode = m.trim().to_lowercase();
                }
                other => {
                    return Err(format!(
                        "unknown overlay mode '{other}' in {} (expected input_only|always|off)",
                        path.display()
                    ));
                }
            }
        }
        if let Some(b) = ov.input_hint_banner {
            cfg.input_hint_banner = b;
        }
        if let Some(m) = ov.handoff_prompt {
            match m.trim().to_lowercase().as_str() {
                "auto" | "off" => {
                    cfg.handoff_prompt = m.trim().to_lowercase();
                }
                other => {
                    return Err(format!(
                        "unknown handoff_prompt '{other}' in {} (expected auto|off)",
                        path.display()
                    ));
                }
            }
        }
        if let Some(n) = ov.handoff_idle_threshold_s {
            cfg.handoff_idle_threshold_s = n;
        }
        if let Some(n) = ov.handoff_timeout_s {
            if n == 0 {
                return Err(format!(
                    "handoff_timeout_s must be at least 1 in {}",
                    path.display()
                ));
            }
            cfg.handoff_timeout_s = n;
        }
        if let Some(n) = ov.handoff_cooldown_s {
            cfg.handoff_cooldown_s = n;
        }
    }
    if let Some(pv) = raw.preview {
        if let Some(b) = pv.enabled {
            cfg.preview_enabled = b;
        }
        if let Some(n) = pv.timeout_seconds {
            cfg.preview_timeout_s = n;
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
        // Spec names (section 9.5) win; the pre-spec names are
        // accepted as legacy aliases so existing config files
        // keep their values across the rename.
        if let Some(s) = v.decision_text_model.or(v.decision_model) {
            cfg.escalation_decision_model = s;
        }
        if let Some(s) = v.decision_image_model.or(v.image_decision_model) {
            cfg.escalation_image_decision_model = s;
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
        if let Some(b) = v.trim_via_vision.or(v.assist_trimming) {
            cfg.escalation_assist_trimming = b;
        }
        if let Some(s) = v.vision_endpoint {
            cfg.escalation_vision_endpoint = s;
        }
        if let Some(s) = v.decision_text_endpoint.or(v.decision_endpoint) {
            cfg.escalation_decision_endpoint = s;
        }
        if let Some(s) = v.decision_image_endpoint.or(v.image_decision_endpoint) {
            cfg.escalation_image_decision_endpoint = s;
        }
        if let Some(s) = v.embedding_endpoint {
            cfg.escalation_embedding_endpoint = s;
        }
        if let Some(b) = v.vision_custom {
            cfg.escalation_vision_custom = b;
        }
        if let Some(b) = v.decision_custom {
            cfg.escalation_decision_custom = b;
        }
        if let Some(b) = v.image_decision_custom {
            cfg.escalation_image_decision_custom = b;
        }
        // The *_text/*_image custom toggles share the fields above.
        if let Some(b) = v.embedding_custom {
            cfg.escalation_embedding_custom = b;
        }
        let fb = |list: Vec<RawEscalationFallback>| -> Vec<EscalationFallback> {
            list.into_iter()
                .map(|f| {
                    let endpoint = f.endpoint.unwrap_or_default().trim().to_string();
                    // Legacy default: a set endpoint meant custom.
                    let custom = f.custom.unwrap_or_else(|| !endpoint.is_empty());
                    EscalationFallback {
                        model: f.model.unwrap_or_default().trim().to_string(),
                        custom,
                        endpoint,
                    }
                })
                // No empty-model filtering: row positions are
                // credential indices and must stay stable.
                .collect()
        };
        if let Some(l) = v.vision_fallbacks {
            cfg.escalation_vision_fallbacks = fb(l);
        }
        if let Some(l) = v.decision_text_fallbacks.or(v.decision_fallbacks) {
            cfg.escalation_decision_fallbacks = fb(l);
        }
        if let Some(l) = v.decision_image_fallbacks.or(v.image_decision_fallbacks) {
            cfg.escalation_image_decision_fallbacks = fb(l);
        }
        if let Some(x) = v.cache_ttl_seconds {
            cfg.escalation_cache_ttl_s = x;
        }
        if let Some(x) = v.cache_max_entries {
            cfg.escalation_cache_max_entries = x as usize;
        }
        if let Some(x) = v.max_calls_per_minute {
            cfg.escalation_max_calls_per_minute = x;
        }
        if let Some(x) = v.max_calls_per_operation {
            cfg.escalation_max_calls_per_operation = x;
        }
        if let Some(l) = v.embedding_fallbacks {
            cfg.escalation_embedding_fallbacks = fb(l);
        }
    }
    if let Some(v) = raw.browser {
        if let Some(b) = v.enabled {
            cfg.browser_cdp_enabled = b;
        }
        if let Some(n) = v.port {
            cfg.browser_cdp_port = n.max(1);
        }
        for p in v.policy {
            let mode = p
                .mode
                .as_deref()
                .and_then(BrowserPolicyMode::parse)
                .unwrap_or(BrowserPolicyMode::Attach);
            cfg.browser_policies.push(BrowserPolicy {
                browser: p.browser.unwrap_or_default(),
                profile_dir: p.profile_dir.unwrap_or_default(),
                mode,
            });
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
    out.push_str("# animachina configuration\n");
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
    out.push_str(&format!("max_bytes = {}\n", cfg.audit_max_bytes));
    if cfg.server_host.is_some() || cfg.server_port.is_some() || cfg.loopback_only || !cfg.serve_loopback || !cfg.refs_allow_re_resolve || cfg.server_public_url.is_some() {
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
        if !cfg.serve_loopback {
            out.push_str("serve_loopback = false\n");
        }
        if !cfg.refs_allow_re_resolve {
            out.push_str("refs_allow_re_resolve = false\n");
        }
        if let Some(u) = &cfg.server_public_url {
            out.push_str(&format!("public_url = \"{}\"\n", esc(u)));
        }
    }
    if cfg.serving_started || cfg.oauth_only || cfg.network_path.is_some() || cfg.mesh_provider.is_some() || cfg.setup_done {
        out.push_str("\n[setup]\n");
        out.push_str(&format!("serving_started = {}\n", cfg.serving_started));
        if cfg.oauth_only {
            out.push_str("oauth_only = true\n");
        }
        if let Some(p) = &cfg.network_path {
            out.push_str(&format!("network_path = \"{}\"\n", esc(p)));
        }
        if let Some(p) = &cfg.mesh_provider {
            out.push_str(&format!("mesh_provider = \"{}\"\n", esc(p)));
        }
        if cfg.setup_done {
            out.push_str("setup_done = true\n");
        }
    }
    out.push_str("\n[overlay]\n");
    out.push_str(&format!("enabled = {}\n", cfg.overlay_enabled));
    out.push_str(&format!("operating_popup = {}\n", cfg.operating_popup_enabled));
    out.push_str(&format!("mode = \"{}\"\n", esc(&cfg.overlay_mode)));
    out.push_str(&format!("input_hint_banner = {}\n", cfg.input_hint_banner));
    out.push_str(&format!("handoff_prompt = \"{}\"\n", esc(&cfg.handoff_prompt)));
    out.push_str(&format!("handoff_idle_threshold_s = {}\n", cfg.handoff_idle_threshold_s));
    out.push_str(&format!("handoff_timeout_s = {}\n", cfg.handoff_timeout_s));
    out.push_str(&format!("handoff_cooldown_s = {}\n", cfg.handoff_cooldown_s));
    out.push_str("\n[preview]\n");
    out.push_str(&format!("enabled = {}\n", cfg.preview_enabled));
    out.push_str(&format!("timeout_seconds = {}\n", cfg.preview_timeout_s));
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
    out.push_str(&format!("decision_text_model = \"{}\"\n", esc(&cfg.escalation_decision_model)));
    out.push_str(&format!("decision_image_model = \"{}\"\n", esc(&cfg.escalation_image_decision_model)));
    out.push_str(&format!("embedding_model = \"{}\"\n", esc(&cfg.escalation_embedding_model)));
    out.push_str(&format!("region_only = {}\n", cfg.escalation_region_only));
    out.push_str(&format!(
        "trim_threshold_chars = {}\n",
        cfg.escalation_trim_threshold_chars
    ));
    out.push_str(&format!(
        "trim_via_vision = {}\n",
        cfg.escalation_assist_trimming
    ));
    out.push_str(&format!("vision_endpoint = \"{}\"\n", esc(&cfg.escalation_vision_endpoint)));
    out.push_str(&format!("decision_text_endpoint = \"{}\"\n", esc(&cfg.escalation_decision_endpoint)));
    out.push_str(&format!("decision_image_endpoint = \"{}\"\n", esc(&cfg.escalation_image_decision_endpoint)));
    out.push_str(&format!("embedding_endpoint = \"{}\"\n", esc(&cfg.escalation_embedding_endpoint)));
    out.push_str(&format!("vision_custom = {}\n", cfg.escalation_vision_custom));
    out.push_str(&format!("decision_custom = {}\n", cfg.escalation_decision_custom));
    out.push_str(&format!("image_decision_custom = {}\n", cfg.escalation_image_decision_custom));
    out.push_str(&format!("embedding_custom = {}\n", cfg.escalation_embedding_custom));
    let fb_toml = |list: &[EscalationFallback]| -> String {
        list.iter()
            .map(|f| format!("{{ model = \"{}\", endpoint = \"{}\", custom = {} }}", esc(&f.model), esc(&f.endpoint), f.custom))
            .collect::<Vec<_>>()
            .join(", ")
    };
    out.push_str(&format!("vision_fallbacks = [{}]\n", fb_toml(&cfg.escalation_vision_fallbacks)));
    out.push_str(&format!("decision_text_fallbacks = [{}]\n", fb_toml(&cfg.escalation_decision_fallbacks)));
    out.push_str(&format!("decision_image_fallbacks = [{}]\n", fb_toml(&cfg.escalation_image_decision_fallbacks)));
    out.push_str(&format!("embedding_fallbacks = [{}]\n", fb_toml(&cfg.escalation_embedding_fallbacks)));
    out.push_str(&format!("cache_ttl_seconds = {}\n", cfg.escalation_cache_ttl_s));
    out.push_str(&format!("cache_max_entries = {}\n", cfg.escalation_cache_max_entries));
    out.push_str(&format!("max_calls_per_minute = {}\n", cfg.escalation_max_calls_per_minute));
    out.push_str(&format!("max_calls_per_operation = {}\n", cfg.escalation_max_calls_per_operation));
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
    for p in &cfg.browser_policies {
        out.push_str("\n[[browser.policy]]\n");
        out.push_str(&format!("browser = \"{}\"\n", esc(&p.browser)));
        out.push_str(&format!("profile_dir = \"{}\"\n", esc(&p.profile_dir)));
        out.push_str(&format!("mode = \"{}\"\n", p.mode.as_str()));
    }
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
                        crate::audit::set_max_bytes(cfg.audit_max_bytes);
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn save_load_roundtrip_preserves_escalation() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("animachina-cfg-test-{}.toml", std::process::id()));
        let mut cfg = Config::default();
        cfg.auth_token = Some("test-token-123".to_string());
        cfg.escalation_enabled = true;
        cfg.escalation_vision_model = "vision/one".to_string();
        cfg.escalation_vision_endpoint = "http://127.0.0.1:11434/v1".to_string();
        cfg.escalation_vision_custom = true;
        cfg.escalation_decision_model = "dec/two".to_string();
        cfg.escalation_image_decision_model = "dec/img".to_string();
        cfg.escalation_embedding_endpoint = "https://embed.example/v1".to_string();
        cfg.escalation_vision_fallbacks = vec![EscalationFallback {
            model: "fb/one".to_string(),
            endpoint: "http://127.0.0.1:9/v1".to_string(),
            custom: true,
        }];
        save(&path, &cfg).unwrap();
        let loaded = load(&path).expect("saved config must reparse");
        assert_eq!(loaded.auth_token.as_deref(), Some("test-token-123"));
        assert_eq!(loaded.escalation_vision_endpoint, "http://127.0.0.1:11434/v1");
        assert!(loaded.escalation_vision_custom);
        assert_eq!(loaded.escalation_decision_model, "dec/two");
        assert_eq!(loaded.escalation_image_decision_model, "dec/img");
        assert_eq!(loaded.escalation_embedding_endpoint, "https://embed.example/v1");
        assert_eq!(loaded.escalation_vision_fallbacks.len(), 1);
        assert_eq!(loaded.escalation_vision_fallbacks[0].model, "fb/one");
        assert_eq!(loaded.escalation_vision_fallbacks[0].endpoint, "http://127.0.0.1:9/v1");
        assert!(loaded.escalation_vision_fallbacks[0].custom);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn legacy_escalation_key_names_still_load() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("animachina-cfg-legacy-{}.toml", std::process::id()));
        std::fs::write(&path, "[escalation]\ndecision_model = \"dec/old\"\nimage_decision_model = \"dec/imgold\"\nassist_trimming = true\ndecision_fallbacks = [{ model = \"fb/old\", endpoint = \"\", custom = false }]\n").unwrap();
        let loaded = load(&path).expect("legacy config must parse");
        assert_eq!(loaded.escalation_decision_model, "dec/old");
        assert_eq!(loaded.escalation_image_decision_model, "dec/imgold");
        assert!(loaded.escalation_assist_trimming);
        assert_eq!(loaded.escalation_decision_fallbacks.len(), 1);
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod browser_policy_tests {
    use super::*;

    #[test]
    fn policy_mode_parse_cases() {
        assert_eq!(BrowserPolicyMode::parse("gui_only"), Some(BrowserPolicyMode::GuiOnly));
        assert_eq!(BrowserPolicyMode::parse("attach"), Some(BrowserPolicyMode::Attach));
        assert_eq!(
            BrowserPolicyMode::parse("CDP_PREFERRED"),
            Some(BrowserPolicyMode::CdpPreferred)
        );
        assert_eq!(BrowserPolicyMode::parse("nonsense"), None);
    }

    #[test]
    fn policy_for_exact_and_default() {
        let mut cfg = Config::default();
        assert_eq!(
            cfg.policy_for("Chrome", r"C:\Profiles\Agent"),
            BrowserPolicyMode::Attach
        );
        cfg.browser_policies.push(BrowserPolicy {
            browser: "Chrome".to_string(),
            profile_dir: r"C:\Profiles\Agent".to_string(),
            mode: BrowserPolicyMode::GuiOnly,
        });
        assert_eq!(
            cfg.policy_for("chrome", r"c:\profiles\agent"),
            BrowserPolicyMode::GuiOnly
        );
        // Different profile dir: no entry, default attach.
        assert_eq!(
            cfg.policy_for("Chrome", r"C:\Profiles\Main"),
            BrowserPolicyMode::Attach
        );
    }

    #[test]
    fn browser_policies_roundtrip() {
        let dir = std::env::temp_dir();
        let path = dir.join(format!("animachina-cfg-policy-{}.toml", std::process::id()));
        let mut cfg = Config::default();
        cfg.browser_policies.push(BrowserPolicy {
            browser: "Chrome".to_string(),
            profile_dir: r"C:\Profiles\Agent".to_string(),
            mode: BrowserPolicyMode::CdpPreferred,
        });
        save(&path, &cfg).unwrap();
        let back = load(&path).expect("saved config must reparse");
        assert_eq!(back.browser_policies.len(), 1);
        assert_eq!(back.browser_policies[0].mode, BrowserPolicyMode::CdpPreferred);
        assert_eq!(back.browser_policies[0].profile_dir, r"C:\Profiles\Agent");
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod fb_custom_tests {
    use super::*;

    #[test]
    fn fallback_custom_legacy_default() {
        // Legacy entries without a custom key derive it from the
        // endpoint: set endpoint = custom, empty = inherit. This
        // preserves pre-toggle behavior exactly.
        let dir = std::env::temp_dir();
        let path = dir.join(format!("animachina-cfg-fbcustom-{}.toml", std::process::id()));
        std::fs::write(
            &path,
            "[escalation]\nvision_fallbacks = [{ model = \"fb/a\", endpoint = \"http://127.0.0.1:9/v1\" }, { model = \"fb/b\", endpoint = \"\" }]\n",
        )
        .unwrap();
        let cfg = load(&path).expect("legacy config must parse");
        assert_eq!(cfg.escalation_vision_fallbacks.len(), 2);
        assert!(cfg.escalation_vision_fallbacks[0].custom);
        assert!(!cfg.escalation_vision_fallbacks[1].custom);
        let _ = std::fs::remove_file(&path);
    }
}

#[cfg(test)]
mod fb_position_tests {
    use super::*;

    #[test]
    fn fallback_rows_keep_positions_through_save() {
        // Blank fallback rows persist verbatim so credential
        // indices never shift across a save (keys are stored by
        // row position in Credential Manager).
        let dir = std::env::temp_dir();
        let path = dir.join(format!("animachina-cfg-fbpos-{}.toml", std::process::id()));
        let mut cfg = Config::default();
        cfg.escalation_vision_fallbacks = vec![
            EscalationFallback {
                model: String::new(),
                endpoint: String::new(),
                custom: false,
            },
            EscalationFallback {
                model: "fb/keyed".to_string(),
                endpoint: "http://127.0.0.1:9/v1".to_string(),
                custom: true,
            },
        ];
        save(&path, &cfg).unwrap();
        let back = load(&path).expect("saved config must reparse");
        assert_eq!(back.escalation_vision_fallbacks.len(), 2);
        assert_eq!(back.escalation_vision_fallbacks[1].model, "fb/keyed");
        assert!(back.escalation_vision_fallbacks[1].custom);
        let _ = std::fs::remove_file(&path);
    }
}


#[cfg(test)]
mod handoff_config_tests {
    use super::*;

    fn write_tmp(name: &str, text: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!(
            "animachina-cfg-handoff-{}-{}.toml",
            name,
            std::process::id()
        ));
        std::fs::write(&path, text).unwrap();
        path
    }

    #[test]
    fn handoff_defaults_when_absent() {
        let path = write_tmp("defaults", "[overlay]\n");
        let cfg = load(&path).expect("minimal config must parse");
        assert_eq!(cfg.handoff_prompt, "auto");
        assert_eq!(cfg.handoff_idle_threshold_s, 60);
        assert_eq!(cfg.handoff_timeout_s, 30);
        assert_eq!(cfg.handoff_cooldown_s, 300);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn handoff_custom_values_load() {
        let path = write_tmp(
            "custom",
            "[overlay]\nhandoff_prompt = \"off\"\nhandoff_idle_threshold_s = 5\nhandoff_timeout_s = 3\nhandoff_cooldown_s = 7\n",
        );
        let cfg = load(&path).expect("custom handoff config must parse");
        assert_eq!(cfg.handoff_prompt, "off");
        assert_eq!(cfg.handoff_idle_threshold_s, 5);
        assert_eq!(cfg.handoff_timeout_s, 3);
        assert_eq!(cfg.handoff_cooldown_s, 7);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn handoff_bad_mode_is_typed_error() {
        let path = write_tmp(
            "badmode",
            "[overlay]\nhandoff_prompt = \"sometimes\"\n",
        );
        let err = load(&path).expect_err("bad handoff_prompt must fail");
        assert!(err.contains("handoff_prompt"), "unexpected error: {err}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn handoff_zero_timeout_is_typed_error() {
        let path = write_tmp(
            "zerotimeout",
            "[overlay]\nhandoff_timeout_s = 0\n",
        );
        let err = load(&path).expect_err("zero handoff timeout must fail");
        assert!(err.contains("handoff_timeout_s"), "unexpected error: {err}");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn handoff_roundtrip_through_save() {
        let path = write_tmp("roundtrip", "");
        let mut cfg = Config::default();
        cfg.handoff_prompt = "off".to_string();
        cfg.handoff_idle_threshold_s = 5;
        cfg.handoff_timeout_s = 3;
        cfg.handoff_cooldown_s = 7;
        save(&path, &cfg).unwrap();
        let back = load(&path).expect("saved config must reparse");
        assert_eq!(back.handoff_prompt, "off");
        assert_eq!(back.handoff_idle_threshold_s, 5);
        assert_eq!(back.handoff_timeout_s, 3);
        assert_eq!(back.handoff_cooldown_s, 7);
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn bind_gate_matrix() {
        let mut cfg = Config::default();
        assert!(!cfg.bind_gate_open(), "fresh default must be closed");
        cfg.profile_chosen = true;
        cfg.auth_token = Some("tok".to_string());
        assert!(!cfg.bind_gate_open(), "no Start-serving yet");
        cfg.serving_started = true;
        assert!(cfg.bind_gate_open());
        cfg.auth_token = None;
        assert!(!cfg.bind_gate_open(), "credential arm required");
        cfg.oauth_only = true;
        assert!(cfg.bind_gate_open(), "OAuth-only satisfies the gate");
        cfg.profile_chosen = false;
        assert!(!cfg.bind_gate_open(), "profile arm required");
    }

    #[test]
    fn setup_legacy_inference_and_explicit_false() {
        let legacy = write_tmp(
            "setup-legacy",
            "profile = \"full\"\nauth_token = \"tok\"\n",
        );
        let cfg = load(&legacy).expect("legacy config loads");
        assert!(cfg.serving_started, "pre-setup install stays serving");
        let _ = std::fs::remove_file(&legacy);

        let gated = write_tmp(
            "setup-gated",
            "profile = \"full\"\nauth_token = \"tok\"\n\n[setup]\nserving_started = false\nnetwork_path = \"mesh\"\nmesh_provider = \"tailscale\"\n",
        );
        let cfg = load(&gated).expect("gated config loads");
        assert!(!cfg.serving_started, "explicit false is honored");
        assert_eq!(cfg.network_path.as_deref(), Some("mesh"));
        assert_eq!(cfg.mesh_provider.as_deref(), Some("tailscale"));
        assert!(!cfg.bind_gate_open());
        let _ = std::fs::remove_file(&gated);
    }

    #[test]
    fn setup_roundtrip_through_save() {
        let path = write_tmp("setup-roundtrip", "");
        let mut cfg = Config::default();
        cfg.profile_chosen = true;
        cfg.serving_started = true;
        cfg.oauth_only = true;
        cfg.network_path = Some("lan".to_string());
        cfg.setup_done = true;
        save(&path, &cfg).unwrap();
        let back = load(&path).expect("saved config must reparse");
        assert!(back.serving_started);
        assert!(back.oauth_only);
        assert_eq!(back.network_path.as_deref(), Some("lan"));
        assert!(back.setup_done);
        let _ = std::fs::remove_file(&path);
    }
}
