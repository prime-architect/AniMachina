//! The settings window (`winmuse settings`): an egui form over
//! `%LOCALAPPDATA%\winmuse\config.toml`. The resident process
//! hot-reloads whatever this writes — no IPC, and this window can
//! crash or close without touching the server. Jev settings are
//! deliberately NOT here: the judge runs on the agent machine.
//!
//! UI language follows the OS: Japanese on Japanese Windows,
//! English elsewhere (the bundled egui fonts have no Japanese
//! glyphs, so English is also the safe fallback when no Japanese
//! system font is installed).

use std::collections::BTreeSet;

use eframe::egui;

use crate::config::{self, Config, Profile};
use crate::win;

/// Allowlisting one of these deserves a warning: through them the
/// agent can reach local files.
const RISKY: [&str; 10] = [
    "windowsterminal.exe",
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "explorer.exe",
    "code.exe",
    "1password.exe",
    "keepass.exe",
    "keepassxc.exe",
    "bitwarden.exe",
];

/// All user-visible strings, in the OS language.
struct Txt {
    window_title: &'static str,
    welcome: &'static str,
    status_serving: &'static str, // {addr} {profile} {state}
    status_stopped: &'static str, // {profile}
    status_down: &'static str,
    profile_heading: &'static str,
    profile_observe: &'static str,
    profile_guided: &'static str,
    profile_full: &'static str,
    allow_heading: &'static str,
    allow_desc: &'static str,
    not_running_suffix: &'static str,
    manual_add: &'static str,
    add: &'static str,
    refresh: &'static str,
    risky_warn: &'static str,
    safety_heading: &'static str,
    block_win_keys: &'static str,
    require_local_arm: &'static str,
    audit_heading: &'static str,
    audit_enable: &'static str,
    audit_open: &'static str,
    audit_path_prefix: &'static str,
    server_heading: &'static str,
    token_label: &'static str,
    token_gen: &'static str,
    token_clear: &'static str,
    token_note: &'static str,
    token_client: &'static str,
    tokens_heading: &'static str,
    tokens_note: &'static str,
    token_name_label: &'static str,
    token_issue: &'static str,
    token_revoke: &'static str,
    token_none: &'static str,
    token_shown_once: &'static str,
    token_copy: &'static str,
    token_use_allow: &'static str,
    vision_heading: &'static str,
    vision_enable: &'static str,
    vision_endpoint_label: &'static str,
    vision_model_label: &'static str,
    vision_key_label: &'static str,
    vision_key_note: &'static str,
    vision_key_clear: &'static str,
    vision_trig_miss: &'static str,
    vision_trig_lowconf: &'static str,
    vision_trig_manual: &'static str,
    vision_region_only: &'static str,
    loopback_only: &'static str,
    overlay_heading: &'static str,
    overlay_enable: &'static str,
    preview_enable: &'static str,
    toast_lang_label: &'static str,
    toast_lang_opts: [&'static str; 3],
    toast_title: &'static str,
    toast_sub: &'static str,
    toast_note: &'static str,
    save: &'static str,
    close: &'static str,
    saved_ok: &'static str,
    saved_err_prefix: &'static str,
}

const JA: Txt = Txt {
    window_title: "winmuse 設定",
    welcome: "ようこそ。最初に権限プロファイルを選んで保存してください。選ぶまでは読み取り専用（observe）で動きます。",
    status_serving: "常駐プロセス: 応答中（{} ・ プロファイル {} ・ 状態 {}）",
    status_stopped: "常駐プロセス: 起動していますがサーバー停止中（プロファイル {}）",
    status_down: "常駐プロセス: 動いていません（トレイから起動できます）",
    profile_heading: "権限プロファイル",
    profile_observe: "observe — 読み取りのみ。スクリーンショットと窓一覧だけが使えます",
    profile_guided: "guided — 下で許可したアプリの中だけ操作できます",
    profile_full: "full — 制限なし",
    allow_heading: "許可アプリ（guided）",
    allow_desc: "いま画面に出ているアプリから選べます。ポインタ操作は「座標の下のアプリ」、キー操作は「前面のアプリ」で判定します。",
    not_running_suffix: "（起動していません）",
    manual_add: "手動追加:",
    add: "追加",
    refresh: "一覧を更新",
    risky_warn: "注意: ターミナルや Explorer を許可すると、エージェントがそのアプリ経由でローカルファイルに到達できます。",
    safety_heading: "操作の安全",
    block_win_keys: "Windows キーのショートカットをブロックする（guided）",
    require_local_arm: "操作の前に PC 側で F9 キーの許可を必須にする",
    audit_heading: "監査ログ",
    audit_enable: "すべてのツール呼び出しを記録する",
    audit_open: "監査ログを開く",
    audit_path_prefix: "保存先: ",
    server_heading: "サーバー",
    token_label: "Bearer トークン:",
    token_gen: "生成",
    token_clear: "クリア",
    token_note: "サーバーにはベアートークンが必要です（下のループバック専用モードを有効な場合を除く）。クライアントは Authorization: Bearer <token> を送ります。",
    token_client: "クライアント側: client.py --token <設定したトークン>（トークン自体はここには表示しません）",
    tokens_heading: "スコープ付きトークン",
    tokens_note: "各トークンに上限プロファイルを付けられます（上のサーバープロファイルが全トークンの上限です）。保存されるのはハッシュのみで、値は発行時に一度だけ表示されます。再起動なしで反映されます。",
    token_name_label: "名前:",
    token_issue: "トークンを発行",
    token_revoke: "取り消し",
    token_none: "（未発行）",
    token_shown_once: "今すぐコピーしてください。一度だけ表示されます:",
    token_copy: "コピー",
    token_use_allow: "guided: 上の許可リストをこのトークンに保存",
    vision_heading: "Vision エスカレーション（任意）",
    vision_enable: "Vision エスカレーションを有効化（既定はオフ）",
    vision_endpoint_label: "エンドポイント URL:",
    vision_model_label: "モデル:",
    vision_key_label: "API キー:",
    vision_key_note: "Windows Credential Manager に保存され、設定ファイルには保存されません。空欄なら保存済みのキーを維持します。",
    vision_key_clear: "保存済みキーを削除",
    vision_trig_miss: "テキスト検索ミス時にエスカレーション",
    vision_trig_lowconf: "OCR が何も読めないとき（低信頼）にエスカレーション",
    vision_trig_manual: "手動のみ（クライアントが escalate=true を渡す）",
    vision_region_only: "検索した領域だけを送信（既定オン）",
    loopback_only: "ループバックのみ（127.0.0.1；トークン不要）",
    overlay_heading: "オーバーレイ",
    overlay_enable: "操作中オーバーレイ（発光フレーム＋トースト）を表示する",
    preview_enable: "アクションのプレビュー窓を表示する（右上・フォーカスを奪わない）",
    toast_lang_label: "トーストの言語",
    toast_lang_opts: ["おまかせ（OS の言語）", "日本語", "English"],
    toast_title: "トースト題（操作中）:",
    toast_sub: "トースト副題（操作中）:",
    toast_note: "題・副題は空欄なら言語プリセットが使われます。",
    save: "保存",
    close: "閉じる",
    saved_ok: "保存しました。数秒で常駐プロセスに自動反映されます。",
    saved_err_prefix: "保存に失敗しました: ",
};

const EN: Txt = Txt {
    window_title: "winmuse Settings",
    welcome: "Welcome. Choose a permission profile and save. Until you do, the server runs read-only (observe).",
    status_serving: "Resident: serving ({} - profile {} - state {})",
    status_stopped: "Resident: running, but the server is stopped (profile {})",
    status_down: "Resident: not running (you can start it from the tray)",
    profile_heading: "Permission profile",
    profile_observe: "observe — read-only. Screenshots and window lists only",
    profile_guided: "guided — input only inside the apps allowed below",
    profile_full: "full — unrestricted",
    allow_heading: "Allowed apps (guided)",
    allow_desc: "Pick from the apps currently on screen. Pointer input is judged by the app under the point; keyboard input by the foreground app.",
    not_running_suffix: " (not running)",
    manual_add: "Add manually:",
    add: "Add",
    refresh: "Refresh list",
    risky_warn: "Warning: allowing a terminal or Explorer lets the agent reach local files through that app.",
    safety_heading: "Input safety",
    block_win_keys: "Block Windows-key shortcuts (guided)",
    require_local_arm: "Require a local F9 press before operating",
    audit_heading: "Audit log",
    audit_enable: "Record every tool call",
    audit_open: "Open audit log",
    audit_path_prefix: "Location: ",
    server_heading: "Server",
    token_label: "Bearer token:",
    token_gen: "Generate",
    token_clear: "Clear",
    token_note: "A bearer token is required to serve, unless loopback-only mode is enabled below. Clients send: Authorization: Bearer <token>.",
    token_client: "Client: client.py --token <your token> (the token itself is not shown here)",
    tokens_heading: "Scoped client tokens",
    tokens_note: "Extra tokens, each capped at its own profile (the server profile above still caps every token). Only a hash is stored; the value is shown once when issued. Changes apply without a restart.",
    token_name_label: "Name:",
    token_issue: "Issue token",
    token_revoke: "Revoke",
    token_none: "(none issued)",
    token_shown_once: "Copy it now - shown once only:",
    token_copy: "Copy",
    token_use_allow: "Guided: snapshot the allowlist above into this token",
    vision_heading: "Vision escalation (optional)",
    vision_enable: "Enable vision escalation (default off)",
    vision_endpoint_label: "Endpoint URL:",
    vision_model_label: "Model:",
    vision_key_label: "API key:",
    vision_key_note: "Stored in Windows Credential Manager, never in the config file. Leave blank to keep the stored key.",
    vision_key_clear: "Clear stored key",
    vision_trig_miss: "Escalate on find-text miss",
    vision_trig_lowconf: "Escalate when OCR reads nothing (low confidence)",
    vision_trig_manual: "Manual only (client must pass escalate=true)",
    vision_region_only: "Send only the searched region (default on)",
    loopback_only: "Loopback only (127.0.0.1; no token required)",
    overlay_heading: "Overlay",
    overlay_enable: "Show the operation overlay (glow frame + toast)",
    preview_enable: "Show the action preview window (top-right, never steals focus)",
    toast_lang_label: "Toast language",
    toast_lang_opts: ["Auto (OS language)", "Japanese", "English"],
    toast_title: "Toast title (operating):",
    toast_sub: "Toast subtitle (operating):",
    toast_note: "Leave title/subtitle empty to use the language preset.",
    save: "Save",
    close: "Close",
    saved_ok: "Saved. The resident picks it up within a few seconds.",
    saved_err_prefix: "Save failed: ",
};

fn txt() -> &'static Txt {
    if config::os_is_japanese() {
        &JA
    } else {
        &EN
    }
}

pub fn run() -> Result<(), Box<dyn std::error::Error>> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_inner_size([800.0, 700.0])
            .with_min_inner_size([660.0, 540.0])
            .with_title(txt().window_title),
        ..Default::default()
    };
    eframe::run_native(
        "winmuse settings",
        options,
        Box::new(|cc| {
            install_fonts(&cc.egui_ctx);
            Ok(Box::new(SettingsApp::load()))
        }),
    )?;
    Ok(())
}

/// egui's bundled fonts have no Japanese glyphs; load Yu Gothic
/// (or another Japanese system font) from the Windows fonts folder.
/// On a system without any of them the bundled fonts stay in
/// effect, which is fine for the English UI.
fn install_fonts(ctx: &egui::Context) {
    let candidates = [
        "C:\\Windows\\Fonts\\YuGothM.ttc",
        "C:\\Windows\\Fonts\\YuGothB.ttc",
        "C:\\Windows\\Fonts\\msgothic.ttc",
        "C:\\Windows\\Fonts\\meiryo.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            let mut fonts = egui::FontDefinitions::default();
            fonts.font_data.insert(
                "jp".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .insert(0, "jp".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("jp".to_owned());
            ctx.set_fonts(fonts);
            return;
        }
    }
}

struct SettingsApp {
    loaded: Config,
    profile: Profile,
    allow: BTreeSet<String>,
    running: Vec<(String, String)>,
    manual_add: String,
    block_win_keys: bool,
    require_local_arm: bool,
    audit_enabled: bool,
    token: String,
    loopback_only: bool,
    overlay_enabled: bool,
    preview_enabled: bool,
    overlay_lang: usize, // 0 auto, 1 ja, 2 en
    overlay_title: String,
    overlay_sub: String,
    status: String,
    status_checked: std::time::Instant,
    saved_note: String,
    first_run: bool,
    scoped_tokens: Vec<crate::tokens::TokenRecord>,
    new_token_name: String,
    new_token_profile: Profile,
    new_token_use_allow: bool,
    issued_token: String,
    vision_enabled: bool,
    vision_endpoint: String,
    vision_model: String,
    vision_region_only: bool,
    vision_trig_miss: bool,
    vision_trig_lowconf: bool,
    vision_trig_manual: bool,
    vision_key_input: String,
    vision_key_set: bool,
}

impl SettingsApp {
    fn load() -> Self {
        let cfg = config::load(&config::config_path()).unwrap_or_default();
        let mut app = Self {
            profile: cfg.profile,
            allow: cfg.allow_processes.iter().cloned().collect(),
            running: win::running_apps(),
            manual_add: String::new(),
            block_win_keys: cfg.block_win_keys,
            require_local_arm: cfg.require_local_arm,
            audit_enabled: cfg.audit_enabled,
            token: cfg.auth_token.clone().unwrap_or_default(),
            loopback_only: cfg.loopback_only,
            overlay_enabled: cfg.overlay_enabled,
            preview_enabled: cfg.preview_enabled,
            overlay_lang: match cfg.overlay_lang.as_str() {
                "ja" => 1,
                "en" => 2,
                _ => 0,
            },
            overlay_title: cfg.overlay_title.clone(),
            overlay_sub: cfg.overlay_sub.clone(),
            status: String::new(),
            status_checked: std::time::Instant::now() - std::time::Duration::from_secs(10),
            saved_note: String::new(),
            first_run: !cfg.profile_chosen,
            scoped_tokens: crate::tokens::load_tokens(&crate::tokens::store_path()),
            new_token_name: String::new(),
            new_token_profile: Profile::Observe,
            new_token_use_allow: false,
            issued_token: String::new(),
            vision_enabled: cfg.vision_enabled,
            vision_endpoint: cfg.vision_endpoint.clone(),
            vision_model: cfg.vision_model.clone(),
            vision_region_only: cfg.vision_region_only,
            vision_trig_miss: cfg.vision_triggers.iter().any(|t| t == "find_miss"),
            vision_trig_lowconf: cfg.vision_triggers.iter().any(|t| t == "low_confidence"),
            vision_trig_manual: cfg.vision_triggers.iter().any(|t| t == "manual_only"),
            vision_key_input: String::new(),
            vision_key_set: crate::vision::cred_get()
                .map(|k| !k.trim().is_empty())
                .unwrap_or(false),
            loaded: cfg,
        };
        app.refresh_status();
        app
    }

    fn persist_tokens(&mut self) {
        if let Err(e) =
            crate::tokens::save_tokens(&crate::tokens::store_path(), &self.scoped_tokens)
        {
            self.saved_note = format!("{}tokens: {e}", txt().saved_err_prefix);
        }
    }

    fn refresh_status(&mut self) {
        let t = txt();
        self.status_checked = std::time::Instant::now();
        let path = config::data_dir().join("status.json");
        self.status = match std::fs::read_to_string(&path)
            .ok()
            .and_then(|t| serde_json::from_str::<serde_json::Value>(&t).ok())
        {
            Some(v) => {
                let serving = v["serving"].as_bool().unwrap_or(false);
                let addr = v["addr"].as_str().unwrap_or("—");
                let profile = v["profile"].as_str().unwrap_or("—");
                let state = v["op_state"].as_str().unwrap_or("—");
                let mut text = if serving {
                    // The template has three placeholders; fill by
                    // simple replacement to keep the strings table
                    // free of format-arg ordering concerns.
                    t.status_serving
                        .replacen("{}", addr, 1)
                        .replacen("{}", profile, 1)
                        .replacen("{}", state, 1)
                        .to_string()
                } else {
                    t.status_stopped.replacen("{}", profile, 1).to_string()
                };
                if let Some(w) = v["warning"].as_str() {
                    if !w.is_empty() {
                        text = format!("{text} \u{2014} {w}");
                    }
                }
                text
            }
            None => t.status_down.to_string(),
        };
    }

    fn collect_config(&self) -> Config {
        let mut cfg = self.loaded.clone();
        cfg.profile = self.profile;
        cfg.profile_chosen = true;
        cfg.allow_processes = self.allow.iter().cloned().collect();
        cfg.block_win_keys = self.block_win_keys;
        cfg.require_local_arm = self.require_local_arm;
        cfg.audit_enabled = self.audit_enabled;
        let token = self.token.trim().to_string();
        cfg.auth_token = if token.is_empty() { None } else { Some(token) };
        cfg.loopback_only = self.loopback_only;
        cfg.overlay_enabled = self.overlay_enabled;
        cfg.preview_enabled = self.preview_enabled;
        cfg.overlay_lang = match self.overlay_lang {
            1 => "ja".to_string(),
            2 => "en".to_string(),
            _ => String::new(),
        };
        cfg.overlay_title = self.overlay_title.clone();
        cfg.overlay_sub = self.overlay_sub.clone();
        cfg.vision_enabled = self.vision_enabled;
        cfg.vision_endpoint = self.vision_endpoint.trim().to_string();
        cfg.vision_model = self.vision_model.trim().to_string();
        cfg.vision_region_only = self.vision_region_only;
        let mut triggers = Vec::new();
        if self.vision_trig_manual {
            triggers.push("manual_only".to_string());
        } else {
            if self.vision_trig_miss {
                triggers.push("find_miss".to_string());
            }
            if self.vision_trig_lowconf {
                triggers.push("low_confidence".to_string());
            }
        }
        cfg.vision_triggers = triggers;
        cfg
    }

    fn save(&mut self) {
        let t = txt();
        let key = self.vision_key_input.trim().to_string();
        if !key.is_empty() {
            // The API key goes to Credential Manager only (B8);
            // it is never written into the config file.
            if let Err(e) = crate::vision::cred_set(&key) {
                self.saved_note = format!("{}{e}", t.saved_err_prefix);
                return;
            }
            self.vision_key_input.clear();
            self.vision_key_set = true;
        }
        match config::save(&config::config_path(), &self.collect_config()) {
            Ok(()) => {
                self.first_run = false;
                self.saved_note = t.saved_ok.to_string();
            }
            Err(e) => {
                self.saved_note = format!("{}{e}", t.saved_err_prefix);
            }
        }
    }
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if self.status_checked.elapsed() > std::time::Duration::from_secs(2) {
            self.refresh_status();
        }
        ctx.request_repaint_after(std::time::Duration::from_secs(1));
        let t = txt();

        egui::TopBottomPanel::bottom("settings-actions")
            .resizable(false)
            .exact_height(42.0)
            .show(ctx, |ui| {
                ui.separator();
                ui.horizontal(|ui| {
                    if ui.button(t.save).clicked() {
                        self.save();
                    }
                    if ui.button(t.close).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    ui.label(&self.saved_note);
                });
            });


        egui::CentralPanel::default().show(ctx, |ui| {
            ui.heading(t.window_title);
            ui.label(&self.status);
            if self.first_run {
                egui::Frame::new()
                    .fill(egui::Color32::from_rgb(66, 52, 10))
                    .inner_margin(egui::Margin::same(10))
                    .corner_radius(6.0)
                    .show(ui, |ui| {
                        ui.label(t.welcome);
                    });
            }
            ui.separator();

            egui::ScrollArea::vertical().show(ui, |ui| {
                ui.heading(t.profile_heading);
                for (p, desc) in [
                    (Profile::Observe, t.profile_observe),
                    (Profile::Guided, t.profile_guided),
                    (Profile::Full, t.profile_full),
                ] {
                    ui.radio_value(&mut self.profile, p, desc);
                }

                ui.add_space(10.0);
                ui.heading(t.allow_heading);
                ui.label(t.allow_desc);
                let mut toggle: Vec<(String, bool)> = Vec::new();
                for (proc, title) in self.running.clone() {
                    let mut checked = self.allow.contains(&proc.to_lowercase());
                    let label = if title.is_empty() {
                        proc.clone()
                    } else {
                        format!("{proc} — {title}")
                    };
                    if ui.checkbox(&mut checked, label).changed() {
                        toggle.push((proc.to_lowercase(), checked));
                    }
                }
                let running_lower: BTreeSet<String> = self
                    .running
                    .iter()
                    .map(|(p, _)| p.to_lowercase())
                    .collect();
                for proc in self.allow.clone() {
                    if !running_lower.contains(&proc) {
                        let mut checked = true;
                        if ui
                            .checkbox(
                                &mut checked,
                                format!("{proc}{}", t.not_running_suffix),
                            )
                            .changed()
                        {
                            toggle.push((proc.clone(), checked));
                        }
                    }
                }
                for (proc, on) in toggle {
                    if on {
                        self.allow.insert(proc);
                    } else {
                        self.allow.remove(&proc);
                    }
                }
                ui.horizontal(|ui| {
                    ui.label(t.manual_add);
                    ui.text_edit_singleline(&mut self.manual_add);
                    if ui.button(t.add).clicked() {
                        let name = self.manual_add.trim().to_lowercase();
                        if !name.is_empty() {
                            self.allow.insert(name);
                            self.manual_add.clear();
                        }
                    }
                    if ui.button(t.refresh).clicked() {
                        self.running = win::running_apps();
                    }
                });
                if self.allow.iter().any(|p| RISKY.contains(&p.as_str())) {
                    ui.colored_label(
                        egui::Color32::from_rgb(248, 180, 60),
                        t.risky_warn,
                    );
                }

                ui.add_space(10.0);
                ui.heading(t.safety_heading);
                ui.checkbox(&mut self.block_win_keys, t.block_win_keys);
                ui.checkbox(&mut self.require_local_arm, t.require_local_arm);

                ui.add_space(10.0);
                ui.heading(t.audit_heading);
                ui.horizontal(|ui| {
                    ui.checkbox(&mut self.audit_enabled, t.audit_enable);
                    if ui.button(t.audit_open).clicked() {
                        let path = config::audit_path();
                        if let Some(parent) = path.parent() {
                            let _ = std::fs::create_dir_all(parent);
                        }
                        if !path.exists() {
                            let _ = std::fs::write(&path, "");
                        }
                        let _ = std::process::Command::new("notepad.exe").arg(&path).spawn();
                    }
                });
                ui.label(format!(
                    "{}{}",
                    t.audit_path_prefix,
                    config::audit_path().display()
                ));

                ui.add_space(10.0);
                ui.heading(t.server_heading);
                ui.horizontal(|ui| {
                    ui.label(t.token_label);
                    ui.add(egui::TextEdit::singleline(&mut self.token).password(true).desired_width(260.0));
                    if ui.button(t.token_gen).clicked() {
                        // Fork spec section 6: 32 random bytes, hex.
                        let bytes: [u8; 32] = rand::random();
                        self.token = bytes.iter().map(|b| format!("{b:02x}")).collect();
                    }
                    if ui.button(t.token_clear).clicked() {
                        self.token.clear();
                    }
                });
                ui.label(t.token_note);
                if !self.token.trim().is_empty() {
                    // Never render the raw token: it would leak into
                    // screenshots and screen shares. A placeholder
                    // tells the user everything they need.
                    ui.label(t.token_client);
                }
                ui.checkbox(&mut self.loopback_only, t.loopback_only);

                ui.add_space(10.0);
                ui.heading(t.tokens_heading);
                ui.label(t.tokens_note);
                if self.scoped_tokens.is_empty() {
                    ui.label(t.token_none);
                }
                let mut revoke_at: Option<usize> = None;
                for (i, rec) in self.scoped_tokens.iter().enumerate() {
                    ui.horizontal(|ui| {
                        let short: String = rec.hash.chars().take(8).collect();
                        ui.label(format!("{} - {} - {}", rec.name, rec.profile, short));
                        if ui.button(t.token_revoke).clicked() {
                            revoke_at = Some(i);
                        }
                    });
                }
                if let Some(i) = revoke_at {
                    self.scoped_tokens.remove(i);
                    self.persist_tokens();
                }
                ui.horizontal(|ui| {
                    ui.label(t.token_name_label);
                    ui.text_edit_singleline(&mut self.new_token_name);
                    ui.radio_value(&mut self.new_token_profile, Profile::Observe, "observe");
                    ui.radio_value(&mut self.new_token_profile, Profile::Guided, "guided");
                    ui.radio_value(&mut self.new_token_profile, Profile::Full, "full");
                });
                ui.checkbox(&mut self.new_token_use_allow, t.token_use_allow);
                if ui.button(t.token_issue).clicked() {
                    let value = crate::tokens::generate_token();
                    let mut name = self.new_token_name.trim().to_string();
                    if name.is_empty() {
                        name = format!("token-{}", self.scoped_tokens.len() + 1);
                    }
                    let allowlist = if self.new_token_profile == Profile::Guided
                        && self.new_token_use_allow
                    {
                        Some(
                            self.allow
                                .iter()
                                .map(|p| p.to_lowercase())
                                .collect::<Vec<_>>(),
                        )
                    } else {
                        None
                    };
                    self.scoped_tokens.push(crate::tokens::TokenRecord {
                        name,
                        hash: crate::tokens::hash_token(&value),
                        profile: self.new_token_profile.as_str().to_string(),
                        allowlist,
                    });
                    self.persist_tokens();
                    self.issued_token = value;
                }
                if !self.issued_token.is_empty() {
                    ui.label(t.token_shown_once);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.issued_token)
                                .desired_width(320.0),
                        );
                        if ui.button(t.token_copy).clicked() {
                            let v = self.issued_token.clone();
                            ui.ctx().copy_text(v);
                        }
                    });
                }

                ui.add_space(10.0);
                ui.heading(t.vision_heading);
                ui.checkbox(&mut self.vision_enabled, t.vision_enable);
                ui.horizontal(|ui| {
                    ui.label(t.vision_endpoint_label);
                    ui.text_edit_singleline(&mut self.vision_endpoint);
                });
                ui.horizontal(|ui| {
                    ui.label(t.vision_model_label);
                    ui.text_edit_singleline(&mut self.vision_model);
                });
                ui.horizontal(|ui| {
                    ui.label(t.vision_key_label);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.vision_key_input)
                            .password(true)
                            .desired_width(260.0),
                    );
                    if ui.button(t.vision_key_clear).clicked() {
                        match crate::vision::cred_delete() {
                            Ok(()) => self.vision_key_set = false,
                            Err(e) => {
                                self.saved_note =
                                    format!("{}{e}", t.saved_err_prefix);
                            }
                        }
                    }
                });
                ui.label(t.vision_key_note);
                ui.checkbox(&mut self.vision_trig_miss, t.vision_trig_miss);
                ui.checkbox(&mut self.vision_trig_lowconf, t.vision_trig_lowconf);
                ui.checkbox(&mut self.vision_trig_manual, t.vision_trig_manual);
                ui.checkbox(&mut self.vision_region_only, t.vision_region_only);

                ui.add_space(10.0);
                ui.heading(t.overlay_heading);
                ui.checkbox(&mut self.overlay_enabled, t.overlay_enable);
                ui.checkbox(&mut self.preview_enabled, t.preview_enable);
                egui::ComboBox::from_label(t.toast_lang_label)
                    .selected_text(t.toast_lang_opts[self.overlay_lang])
                    .show_ui(ui, |ui| {
                        ui.selectable_value(&mut self.overlay_lang, 0, t.toast_lang_opts[0]);
                        ui.selectable_value(&mut self.overlay_lang, 1, t.toast_lang_opts[1]);
                        ui.selectable_value(&mut self.overlay_lang, 2, t.toast_lang_opts[2]);
                    });
                ui.horizontal(|ui| {
                    ui.label(t.toast_title);
                    ui.text_edit_singleline(&mut self.overlay_title);
                });
                ui.horizontal(|ui| {
                    ui.label(t.toast_sub);
                    ui.text_edit_singleline(&mut self.overlay_sub);
                });
                ui.label(t.toast_note);
            });

        });
    }
}
