#![recursion_limit = "512"]

//! animachina: Computer Use MCP server for Windows.
//!
//! One binary, two faces:
//!   animachina            the resident process (MCP server + tray icon
//!                      + operation overlay), single-instance
//!   animachina settings   the settings window (separate process)
//!
//! The server binds to this PC's tailnet address (auto-detected,
//! config-overridable) on port 18081. Configuration lives in
//! %LOCALAPPDATA%\AniMachina\config.toml and hot-reloads; with no
//! config the server runs read-only in the `observe` profile.

// Built for the Windows (GUI) subsystem so the resident process
// shows no console window on the desktop. Diagnostics therefore go
// to a log file (%LOCALAPPDATA%\AniMachina\animachina.log), not stdout.
#![windows_subsystem = "windows"]

mod audit;
mod capture;
mod captures;
mod clipboard;
mod desktops;
mod events;
mod exec;
mod files;
mod ocr;
mod presence;
mod protected;
mod config;
mod gui;
mod handoff;
mod input;
mod jobs;
mod monitors;
mod marks;
mod overlay;
mod preview;
mod server;
mod state;
mod sysinfo;
mod status;
mod tokens;
mod oauth;
mod transfers;
mod escalation;
mod tray;
mod trim;
mod recall;
mod browser;
mod uia;
mod waits;
mod win;

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use windows::Win32::Foundation::{CloseHandle, GetLastError, WIN32_ERROR};
use windows::Win32::System::Threading::{
    CreateEventW, CreateMutexW, OpenEventW, ResetEvent, SetEvent, WaitForSingleObject,
    EVENT_MODIFY_STATE,
};

/// Append-only log file writer for tracing (there is no console in
/// the Windows subsystem to write to).
struct LogWriter(std::sync::Arc<std::sync::Mutex<std::fs::File>>);

impl std::io::Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().write(buf)
    }
    fn flush(&mut self) -> std::io::Result<()> {
        self.0.lock().unwrap().flush()
    }
}

struct LogFile(std::sync::Arc<std::sync::Mutex<std::fs::File>>);

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogFile {
    type Writer = LogWriter;
    fn make_writer(&'a self) -> Self::Writer {
        LogWriter(self.0.clone())
    }
}

fn signal_open_settings() {
    unsafe {
        if let Ok(ev) = OpenEventW(
            EVENT_MODIFY_STATE,
            false,
            windows::core::w!("Local\\AniMachina-open-settings"),
        ) {
            let _ = SetEvent(ev);
            let _ = CloseHandle(ev);
        }
    }
}

/// Raise the already-open Settings window, if any (used by
/// a second settings launch; see the settings branch below).
fn focus_settings_window() {
    let title = gui::window_title();
    let found = win::list_windows()
        .into_iter()
        .find(|(_, t)| t.eq_ignore_ascii_case(title));
    if let Some((raw, _)) = found {
        let _ = win::raise_window(raw);
    }
}

fn spawn_open_settings_listener() {
    std::thread::spawn(|| unsafe {
        let ev = match CreateEventW(
            None,
            true,
            false,
            windows::core::w!("Local\\AniMachina-open-settings"),
        ) {
            Ok(e) => e,
            Err(_) => return,
        };
        loop {
            let _ = WaitForSingleObject(ev, u32::MAX);
            let _ = ResetEvent(ev);
            tray::launch_settings();
        }
    });
}

/// True when the operator explicitly chose the bind host (env
/// or config): such binds are deliberate, never wait for the
/// Tailscale adapter, and never rebind when it appears.
fn explicit_host_configured(cfg: &config::Config) -> bool {
    cfg.server_host.is_some()
        || std::env::var("ANIMACHINA_HOST")
            .map(|v| !v.is_empty())
            .unwrap_or(false)
}

static PROBE_ONCE: std::sync::Once = std::sync::Once::new();

/// Start/stop the HTTP server according to the tray's desired
/// state. Each start re-reads the live config for the bind address
/// and builds a fresh router (fresh MCP sessions).
async fn supervise(shared: Arc<state::Shared>) {
    let mut handles: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut active_binds: Vec<(String, u16)> = Vec::new();
    let mut last_bind_key: Option<String> = None;
    let mut last_rebind_check = std::time::Instant::now();
    loop {
        // Cold-logon self-heal: if we started loopback-only
        // because the Tailscale adapter was not up yet and it
        // has since appeared, rebind dual instead of staying
        // loopback-only (with a stale host allowlist) until a
        // manual restart. Deliberate loopback-only and
        // explicit-host binds never take this path.
        if !handles.is_empty() && last_rebind_check.elapsed() >= Duration::from_secs(2) {
            last_rebind_check = std::time::Instant::now();
            let cfg = shared.config.read().unwrap().clone();
            let ip = server::tailnet_ipv4();
            if server::should_rebind_missing_tailnet(
                &cfg,
                explicit_host_configured(&cfg),
                &active_binds,
                ip.as_deref(),
            ) {
                tracing::warn!(
                    "Tailscale address appeared after start; rebinding from loopback-only to dual binds"
                );
                for h in handles.drain(..) {
                    h.abort();
                }
                active_binds.clear();
                shared.control.running.store(false, Ordering::Relaxed);
                *shared.listen.write().unwrap() = None;
            }
            // Setup/bind configuration changed under a running
            // server (Start serving pressed, network path or bind
            // overrides edited): rebind so the gate and path take
            // effect without a manual restart.
            let gate_key = format!(
                "{}|{:?}|{:?}|{}|{:?}|{}",
                cfg.bind_gate_open(),
                cfg.network_path,
                cfg.mesh_provider,
                cfg.loopback_only,
                cfg.server_host,
                server::effective_port(&cfg)
            );
            if last_bind_key.is_some() && last_bind_key.as_deref() != Some(gate_key.as_str()) {
                tracing::warn!("setup/bind configuration changed; rebinding");
                for h in handles.drain(..) {
                    h.abort();
                }
                active_binds.clear();
                last_bind_key = None;
                shared.control.running.store(false, Ordering::Relaxed);
                *shared.listen.write().unwrap() = None;
            }
        }
        let want = shared.control.desired.load(Ordering::Relaxed);
        match (want, !handles.is_empty()) {
            (true, false) => {
                let cfg = shared.config.read().unwrap().clone();
                // Fork spec section 6: a bearer token is mandatory
                // unless the user explicitly opted into loopback-only
                // mode in Settings. Without one, refuse to serve at
                // all (the status file and GUI show why).
                if cfg.bind_gate_open() && !cfg.loopback_only && !cfg.has_token() && !cfg.oauth_only && shared.tokens.records().is_empty() {
                    tracing::error!(
                        "refusing to serve: no auth_token is configured. Set a bearer \
                         token in Settings, or enable loopback-only mode \
                         ([server] loopback_only = true) to serve on 127.0.0.1 without one."
                    );
                    tokio::time::sleep(Duration::from_secs(3)).await;
                } else {
                    let mut binds = server::detect_binds(&cfg);
                    // Logon race: animachina can start before the
                    // Tailscale adapter is up. Binds are computed
                    // once per start, so wait briefly for the
                    // adapter instead of locking into loopback-only
                    // until the next manual restart. An explicit
                    // host (env or config) or loopback-only mode
                    // never waits: those binds are deliberate.
                    let explicit_host = explicit_host_configured(&cfg);
                    if cfg.bind_gate_open()
                        && !cfg.loopback_only
                        && !explicit_host
                        && binds.iter().all(|(h, _)| h == "127.0.0.1")
                    {
                        let deadline =
                            std::time::Instant::now() + Duration::from_secs(15);
                        while server::tailnet_ipv4().is_none()
                            && std::time::Instant::now() < deadline
                        {
                            tokio::time::sleep(Duration::from_millis(500)).await;
                            binds = server::detect_binds(&cfg);
                        }
                    }
                    if cfg.bind_gate_open()
                        && !cfg.loopback_only
                        && binds.iter().all(|(h, _)| h == "127.0.0.1")
                        && server::tailnet_ipv4().is_none()
                    {
                        tracing::warn!(
                            "no Tailscale address found; serving on loopback only"
                        );
                    }
                    // Bind every address (tailnet + loopback by
                    // default): one failing bind must not take down
                    // the others, but if none succeed we retry.
                    let mut addrs: Vec<String> = Vec::new();
                    for (host, port) in &binds {
                        match tokio::net::TcpListener::bind(format!("{host}:{port}")).await {
                            Ok(listener) => {
                                let app = server::build_router(shared.clone(), host, *port);
                                tracing::info!("animachina serving on http://{host}:{port}/mcp");
                                addrs.push(format!("http://{host}:{port}/mcp"));
                                handles.push(tokio::spawn(async move {
                                    let _ = axum::serve(listener, app).await;
                                }));
                            }
                            Err(e) => {
                                tracing::error!("bind {host}:{port} failed: {e}");
                            }
                        }
                    }
                    if addrs.is_empty() {
                        tokio::time::sleep(Duration::from_secs(3)).await;
                    } else {
                        *shared.listen.write().unwrap() = Some(addrs.join(", "));
                        shared.control.running.store(true, Ordering::Relaxed);
            PROBE_ONCE.call_once(|| {
                let cfg = shared.config.read().unwrap().clone();
                if cfg.escalation_enabled {
                    std::thread::spawn(move || {
                        for kind in crate::escalation::SlotKind::ALL {
                            let _ = crate::escalation::test_slot(&cfg, kind);
                        }
                    });
                }
            });
                        active_binds = binds.clone();
                        last_bind_key = Some(format!(
                            "{}|{:?}|{:?}|{}|{:?}|{}",
                            cfg.bind_gate_open(),
                            cfg.network_path,
                            cfg.mesh_provider,
                            cfg.loopback_only,
                            cfg.server_host,
                            server::effective_port(&cfg)
                        ));
                    }
                }
            }
            (false, true) => {
                for h in handles.drain(..) {
                    h.abort();
                }
                active_binds.clear();
                last_bind_key = None;
                shared.control.running.store(false, Ordering::Relaxed);
                *shared.listen.write().unwrap() = None;
                tracing::info!("animachina serving stopped");
            }
            _ => {}
        }
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
}

fn main() -> Result<(), Box<dyn std::error::Error>> {

    // Per-monitor DPI awareness first, so capture pixels and input
    // coordinates share one physical space at any display scaling.
    unsafe {
        let _ = windows::Win32::UI::HiDpi::SetProcessDpiAwarenessContext(
            windows::Win32::UI::HiDpi::DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
        );
    }
    // One-time import from a legacy winmuse install (no-op once the
    // AniMachina data dir exists; tracing not yet initialized here).
    config::import_legacy_data_once();
    if std::env::args().any(|a| a == "settings") {
        // Single settings window: a second launch focuses
        // the open window and exits.
        let _settings_mutex = unsafe {
            CreateMutexW(None, true, windows::core::w!("Local\\AniMachina-settings-window"))
        };
        if unsafe { GetLastError() } == WIN32_ERROR(183) {
            focus_settings_window();
            return Ok(());
        }
        return gui::run();
    }
    // The settings window (above) must not inherit the
    // MTA here: winit's OleInitialize (STA) would then
    // fail with RPC_E_CHANGED_MODE. HTTP threads init
    // their own apartment on demand.
    crate::escalation::ensure_winrt_main_thread();

    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| "animachina=info,rmcp=warn".into());
    let log_file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(config::data_dir().join("animachina.log"));
    match log_file {
        Ok(f) => {
            tracing_subscriber::fmt()
                .with_env_filter(filter)
                .with_writer(LogFile(std::sync::Arc::new(std::sync::Mutex::new(f))))
                .init();
        }
        Err(_) => {
            tracing_subscriber::fmt().with_env_filter(filter).init();
        }
    }

    // Single instance: a second launch just asks the running
    // instance to open Settings, then exits.
    let _mutex = unsafe { CreateMutexW(None, true, windows::core::w!("Local\\AniMachina-resident")) };
    if unsafe { GetLastError() } == WIN32_ERROR(183) {
        // ERROR_ALREADY_EXISTS
        signal_open_settings();
        return Ok(());
    }

    let config_path = config::config_path();
    let initial = match config::load(&config_path) {
        Ok(cfg) => {
            tracing::info!(
                "config: profile={} ({})",
                cfg.profile.as_str(),
                cfg.source_note
            );
            cfg
        }
        Err(e) => {
            tracing::warn!("{e}; starting in observe");
            config::Config::default()
        }
    };
    let first_run = !initial.setup_complete();
    let shared = Arc::new(state::Shared::new(initial, config::audit_path()));
    config::spawn_watcher(shared.clone(), config_path);
    crate::state::spawn_failsafe_watchdog(shared.clone());
    crate::captures::spawn_sweeper(shared.clone());
    crate::events::spawn_events_watcher(shared.clone());
    // Launch verification (spec 9.1): prove every display
    // captures once at startup; the result is the health
    // report's baseline. Runs off the startup path.
    {
        let sh = shared.clone();
        std::thread::spawn(move || sh.refresh_launch_baseline());
    }
    spawn_open_settings_listener();
    overlay::spawn(shared.clone());
    preview::spawn(shared.clone());
    status::spawn(shared.clone());
    tray::spawn(shared.clone());
    if first_run {
        // Setup incomplete: the owner's first act is the setup
        // flow in the settings window (there is no silent default).
        tray::launch_settings();
    }

    let rt = tokio::runtime::Runtime::new()?;
    rt.block_on(supervise(shared));
    Ok(())
}
