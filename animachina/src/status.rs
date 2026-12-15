//! status.json: the resident process's heartbeat file at
//! `%LOCALAPPDATA%\AniMachina\status.json`, read by the settings GUI
//! to show server state. Rewritten whenever anything it reports
//! changes, and at least every 30 s as a liveness signal.

use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::time::Duration;

use serde_json::json;

use crate::state::Shared;

/// The operation state as one word, for status.json and the tray.
pub fn op_state_name(shared: &Shared) -> &'static str {
    if shared.control.suspended.load(Ordering::Relaxed) {
        return "suspended";
    }
    let op = shared.op.lock().unwrap();
    if op.awaiting_arm {
        "waiting"
    } else if op
        .flash_until
        .map_or(false, |f| std::time::Instant::now() < f)
    {
        "cancelled"
    } else if op.active {
        "operating"
    } else {
        "idle"
    }
}

pub fn spawn(shared: Arc<Shared>) {
    std::thread::spawn(move || {
        let path = crate::config::data_dir().join("status.json");
        let mut last_key = String::new();
        let mut ticks: u64 = 0;
        loop {
            ticks += 1;
            let serving = shared.control.running.load(Ordering::Relaxed);
            let profile = shared.config.read().unwrap().profile.as_str();
            let state = op_state_name(&shared);
            let addr = shared.listen.read().unwrap().clone();
            // Visible security warnings for Settings/status (fork
            // spec section 6): missing-token refusal, and the
            // loopback fallback when no tailnet address exists.
            let warning: Option<&'static str> = {
                let c = shared.config.read().unwrap();
                if !c.setup_complete() {
                    Some(
                        "setup incomplete: finish setup in Settings (loopback only until then)",
                    )
                } else if !c.loopback_only && !c.has_token() && !c.oauth_only && shared.tokens.records().is_empty() {
                    Some(
                        "not serving: no auth_token is set (required unless loopback-only mode is enabled in Settings)",
                    )
                } else if c.bind_gate_open() && !c.loopback_only
                    && serving
                    && addr
                        .as_deref()
                        .map(|a| a.starts_with("http://127.0.0.1"))
                        .unwrap_or(false)
                    && crate::server::tailnet_ipv4().is_none()
                {
                    Some("no Tailscale address found; serving on loopback only")
                } else {
                    None
                }
            };
            let key = format!("{serving}|{profile}|{state}|{addr:?}|{warning:?}");
            if key != last_key || ticks % 30 == 0 {
                last_key = key;
                let body = json!({
                    "pid": std::process::id(),
                    "version": env!("CARGO_PKG_VERSION"),
                    "addr": addr,
                    "serving": serving,
                    "profile": profile,
                    "op_state": state,
                    "warning": warning,
                    "updated": crate::audit::now_iso8601(),
                })
                .to_string();
                if let Some(parent) = path.parent() {
                    let _ = std::fs::create_dir_all(parent);
                }
                let _ = std::fs::write(&path, body);
            }
            std::thread::sleep(Duration::from_secs(1));
        }
    });
}
