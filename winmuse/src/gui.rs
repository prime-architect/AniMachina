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
    esc_heading: &'static str,
    esc_enable: &'static str,
    esc_provider_label: &'static str,
    esc_key_label: &'static str,
    esc_key_note: &'static str,
    esc_key_clear: &'static str,
    esc_trig_miss: &'static str,
    esc_trig_lowconf: &'static str,
    esc_trig_manual: &'static str,
    esc_region_only: &'static str,
    esc_trim_via: &'static str,
    esc_recall_note: &'static str,
    browser_heading: &'static str,
    browser_enable: &'static str,
    browser_port_label: &'static str,
    browser_note: &'static str,
    slot_vision_label: &'static str,
    slot_decision_text_label: &'static str,
    slot_decision_image_label: &'static str,
    slot_embedding_label: &'static str,
    fetch_models_btn: &'static str,
    test_connection_btn: &'static str,
    not_tested_label: &'static str,
    override_label: &'static str,
    loopback_only: &'static str,
    overlay_heading: &'static str,
    overlay_enable: &'static str,
    preview_enable: &'static str,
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
    esc_heading: "エスカレーション（クラウドモデル・任意）",
    esc_enable: "クラウドのエスカレーションを有効化（既定はオフ）",
    esc_provider_label: "プロバイダー基本URL:",
    esc_key_label: "API キー:",
    esc_key_note: "Windows Credential Manager に保存され、設定ファイルには保存されません。空欄なら保存済みのキーを維持します。",
    esc_key_clear: "保存済みキーを削除",
    esc_trig_miss: "テキスト検索ミス時にエスカレーション",
    esc_trig_lowconf: "OCR が何も読めないとき（低信頼）にエスカレーション",
    esc_trig_manual: "手動のみ（クライアントが escalate=true を渡す）",
    esc_region_only: "検索した領域だけを送信（既定オン）",
    esc_trim_via: "長い結果のトリミングに Vision モデルを使う（既定は組み込みトリミング）",
    esc_recall_note: "Recall 有効時、ウィンドウ題と監査テキストはプロバイダーへ埋め込み送信されます。",
    browser_heading: "ブラウザモジュール（CDP・任意）",
    browser_enable: "ブラウザモジュールを有効化（既定はオフ）",
    browser_port_label: "デバッグポート:",
    browser_note: "アタッチのみ: エージェント用に --remote-debugging-port=<port> を付けて Chrome/Edge を自分で起動してください。サーバーがブラウザを起動することはありません。なければブラウザツールは利用不可を報告し、GUIツールが使われます。",
    slot_vision_label: "Vision モデル（チャット）:",
    slot_decision_text_label: "Decision モデル・テキストのみ:",
    slot_decision_image_label: "Decision モデル・画像対応:",
    slot_embedding_label: "Embedding モデル:",
    fetch_models_btn: "モデル一覧を取得",
    test_connection_btn: "接続テスト",
    not_tested_label: "未テスト",
    override_label: "警告を承知して保存する",
    loopback_only: "ループバックのみ（127.0.0.1；トークン不要）",
    overlay_heading: "オーバーレイ",
    overlay_enable: "操作中オーバーレイ（発光フレームのみ）を表示する",
    preview_enable: "アクションのプレビュー窓を表示する（右上・フォーカスを奪わない）",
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
    esc_heading: "Escalation (cloud models, optional)",
    esc_enable: "Enable cloud escalation (default off)",
    esc_provider_label: "Provider base URL:",
    esc_key_label: "API key:",
    esc_key_note: "Stored in Windows Credential Manager, never in the config file. Leave blank to keep the stored key.",
    esc_key_clear: "Clear stored key",
    esc_trig_miss: "Escalate on find-text miss",
    esc_trig_lowconf: "Escalate when OCR reads nothing (low confidence)",
    esc_trig_manual: "Manual only (client must pass escalate=true)",
    esc_region_only: "Send only the searched region (default on)",
    esc_trim_via: "Trim long results with the vision model (default: built-in trimming)",
    esc_recall_note: "When recall indexes, window titles and audit text are embedded via the provider and leave this machine.",
    browser_heading: "Browser module (CDP, optional)",
    browser_enable: "Enable browser module (default off)",
    browser_port_label: "Debug port:",
    browser_note: "Attach-only: launch Chrome/Edge yourself with --remote-debugging-port=<port> for agent use. The server never launches a browser; without one, browser tools report unavailable and GUI tools are used.",
    slot_vision_label: "Vision model (chat):",
    slot_decision_text_label: "Decision model (text only):",
    slot_decision_image_label: "Decision model (image):",
    slot_embedding_label: "Embedding model:",
    fetch_models_btn: "Fetch models",
    test_connection_btn: "Test connection",
    not_tested_label: "Not tested",
    override_label: "Save anyway despite the warning",
    loopback_only: "Loopback only (127.0.0.1; no token required)",
    overlay_heading: "Overlay",
    overlay_enable: "Show the operation overlay (glow frame)",
    preview_enable: "Show the action preview window (top-right, never steals focus)",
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
    status: String,
    status_checked: std::time::Instant,
    saved_note: String,
    first_run: bool,
    scoped_tokens: Vec<crate::tokens::TokenRecord>,
    new_token_name: String,
    new_token_profile: Profile,
    new_token_use_allow: bool,
    issued_token: String,
    esc_enabled: bool,
    esc_provider: String,
    esc_models: [String; 4],
    esc_region_only: bool,
    esc_trim_via: bool,
    esc_trig_miss: bool,
    esc_trig_lowconf: bool,
    esc_trig_manual: bool,
    esc_key_input: String,
    esc_key_set: bool,
    esc_fetched: [Vec<(String, String)>; 4],
    esc_caps: [Option<crate::escalation::CapabilityRecord>; 4],
    esc_cap_warn: [Option<String>; 4],
    esc_override: [bool; 4],
    esc_tests: [Option<crate::escalation::SlotTestResult>; 4],
    esc_pending: Option<std::sync::mpsc::Receiver<EscMsg>>,
    browser_enabled: bool,
    browser_port: String,
}

enum EscMsg {
    Models { slot: usize, list: Vec<(String, String)> },
    Capability { slot: usize, rec: Result<crate::escalation::CapabilityRecord, String> },
    Test { slot: usize, res: crate::escalation::SlotTestResult },
}

fn esc_kind(slot: usize) -> crate::escalation::SlotKind {
    crate::escalation::SlotKind::ALL[slot]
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
            status: String::new(),
            status_checked: std::time::Instant::now() - std::time::Duration::from_secs(10),
            saved_note: String::new(),
            first_run: !cfg.profile_chosen,
            scoped_tokens: crate::tokens::load_tokens(&crate::tokens::store_path()),
            new_token_name: String::new(),
            new_token_profile: Profile::Observe,
            new_token_use_allow: false,
            issued_token: String::new(),
            esc_enabled: cfg.escalation_enabled,
            esc_provider: cfg.escalation_provider.clone(),
            esc_models: [
                cfg.escalation_vision_model.clone(),
                cfg.escalation_decision_text_model.clone(),
                cfg.escalation_decision_image_model.clone(),
                cfg.escalation_embedding_model.clone(),
            ],
            esc_region_only: cfg.escalation_region_only,
            esc_trim_via: cfg.escalation_trim_via_vision,
            browser_enabled: cfg.browser_cdp_enabled,
            browser_port: cfg.browser_cdp_port.to_string(),
            esc_trig_miss: cfg.escalation_triggers.iter().any(|t| t == "find_miss"),
            esc_trig_lowconf: cfg.escalation_triggers.iter().any(|t| t == "low_confidence"),
            esc_trig_manual: cfg.escalation_triggers.iter().any(|t| t == "manual_only"),
            esc_key_input: String::new(),
            esc_key_set: crate::escalation::cred_get()
                .map(|k| !k.trim().is_empty())
                .unwrap_or(false),
            esc_fetched: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            esc_caps: [
                crate::escalation::get_capability_cached(&cfg.escalation_vision_model),
                crate::escalation::get_capability_cached(&cfg.escalation_decision_text_model),
                crate::escalation::get_capability_cached(&cfg.escalation_decision_image_model),
                crate::escalation::get_capability_cached(&cfg.escalation_embedding_model),
            ],
            esc_cap_warn: [None, None, None, None],
            esc_override: [false, false, false, false],
            esc_tests: [None, None, None, None],
            esc_pending: None,
            loaded: cfg,
        };
        for (slot, kind) in crate::escalation::SlotKind::ALL.iter().enumerate() {
            if let Some(rec) = &app.esc_caps[slot] {
                app.esc_cap_warn[slot] = crate::escalation::slot_gate_warning(*kind, rec);
            }
            app.esc_tests[slot] = crate::escalation::last_test(*kind);
        }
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
        cfg.escalation_enabled = self.esc_enabled;
        cfg.escalation_provider = self.esc_provider.trim().to_string();
        cfg.escalation_vision_model = self.esc_models[0].trim().to_string();
        cfg.escalation_decision_text_model = self.esc_models[1].trim().to_string();
        cfg.escalation_decision_image_model = self.esc_models[2].trim().to_string();
        cfg.escalation_embedding_model = self.esc_models[3].trim().to_string();
        cfg.escalation_region_only = self.esc_region_only;
        cfg.escalation_trim_via_vision = self.esc_trim_via;
        cfg.browser_cdp_enabled = self.browser_enabled;
        cfg.browser_cdp_port = self
            .browser_port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p >= 1)
            .unwrap_or(9222);
        let mut triggers = Vec::new();
        if self.esc_trig_manual {
            triggers.push("manual_only".to_string());
        } else {
            if self.esc_trig_miss {
                triggers.push("find_miss".to_string());
            }
            if self.esc_trig_lowconf {
                triggers.push("low_confidence".to_string());
            }
        }
        cfg.escalation_triggers = triggers;
        cfg
    }

    fn handle_esc_msg(&mut self, msg: EscMsg) {
        let t = txt();
        match msg {
            EscMsg::Models { slot, list } => {
                self.esc_fetched[slot] = list;
            }
            EscMsg::Capability { slot, rec } => match rec {
                Ok(r) => {
                    self.esc_cap_warn[slot] =
                        crate::escalation::slot_gate_warning(esc_kind(slot), &r);
                    self.esc_override[slot] = false;
                    self.esc_caps[slot] = Some(r);
                }
                Err(e) => {
                    self.saved_note = format!("{}{e}", t.saved_err_prefix);
                }
            },
            EscMsg::Test { slot, res } => {
                self.esc_tests[slot] = Some(res);
            }
        }
    }

    fn esc_spawn<F>(&mut self, work: F)
    where
        F: FnOnce(std::sync::mpsc::Sender<EscMsg>) + Send + 'static,
    {
        if self.esc_pending.is_some() {
            return;
        }
        let (tx, rx) = std::sync::mpsc::channel::<EscMsg>();
        self.esc_pending = Some(rx);
        std::thread::spawn(move || work(tx));
    }

    fn esc_fetch_models(&mut self, slot: usize) {
        let cfg = self.collect_config();
        let kind = esc_kind(slot);
        self.esc_spawn(move |tx| {
            let msg = match crate::escalation::fetch_models(&cfg, kind) {
                Ok(list) => EscMsg::Models {
                    slot,
                    list: list.iter().map(|m| (m.id.clone(), m.name.clone())).collect(),
                },
                Err(e) => EscMsg::Capability { slot, rec: Err(e) },
            };
            let _ = tx.send(msg);
        });
    }

    fn esc_fetch_capability(&mut self, slot: usize) {
        let cfg = self.collect_config();
        let model = self.esc_models[slot].trim().to_string();
        self.esc_spawn(move |tx| {
            let rec = crate::escalation::fetch_and_cache_capability(&cfg, &model);
            let _ = tx.send(EscMsg::Capability { slot, rec });
        });
    }

    fn esc_test_slot(&mut self, slot: usize) {
        let cfg = self.collect_config();
        let kind = esc_kind(slot);
        self.esc_spawn(move |tx| {
            let res = crate::escalation::test_slot(&cfg, kind);
            let _ = tx.send(EscMsg::Test { slot, res });
        });
    }

    fn save(&mut self) {
        let t = txt();
        // D5 gate: a slot whose capability record warns needs an
        // explicit override before its model is saved.
        for slot in 0..4 {
            if self.esc_cap_warn[slot].is_some() && !self.esc_override[slot] {
                self.saved_note = format!(
                    "{}: {}",
                    txt().saved_err_prefix,
                    self.esc_cap_warn[slot].as_deref().unwrap_or_default()
                );
                return;
            }
        }
        let key = self.esc_key_input.trim().to_string();
        if !key.is_empty() {
            // The API key goes to Credential Manager only;
            // it is never written into the config file.
            if let Err(e) = crate::escalation::cred_set(&key) {
                self.saved_note = format!("{}{e}", t.saved_err_prefix);
                return;
            }
            self.esc_key_input.clear();
            self.esc_key_set = true;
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
        let mut esc_disconnected = false;
        let esc_msg = match &self.esc_pending {
            Some(rx) => match rx.try_recv() {
                Ok(m) => Some(m),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => {
                    esc_disconnected = true;
                    None
                }
            },
            None => None,
        };
        if esc_msg.is_some() || esc_disconnected {
            self.esc_pending = None;
        }
        if let Some(m) = esc_msg {
            self.handle_esc_msg(m);
        }
        if self.esc_pending.is_some() {
            ctx.request_repaint_after(std::time::Duration::from_millis(150));
        } else {
            ctx.request_repaint_after(std::time::Duration::from_secs(1));
        }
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
                ui.heading(t.esc_heading);
                ui.checkbox(&mut self.esc_enabled, t.esc_enable);
                ui.horizontal(|ui| {
                    ui.label(t.esc_provider_label);
                    ui.text_edit_singleline(&mut self.esc_provider);
                });
                ui.horizontal(|ui| {
                    ui.label(t.esc_key_label);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.esc_key_input)
                            .password(true)
                            .desired_width(260.0),
                    );
                    if ui.button(t.esc_key_clear).clicked() {
                        crate::escalation::cred_delete();
                        self.esc_key_set = false;
                    }
                });
                ui.label(t.esc_key_note);
                ui.checkbox(&mut self.esc_trig_miss, t.esc_trig_miss);
                ui.checkbox(&mut self.esc_trig_lowconf, t.esc_trig_lowconf);
                ui.checkbox(&mut self.esc_trig_manual, t.esc_trig_manual);
                ui.checkbox(&mut self.esc_region_only, t.esc_region_only);
                ui.checkbox(&mut self.esc_trim_via, t.esc_trim_via);
                let slot_labels = [
                    t.slot_vision_label,
                    t.slot_decision_text_label,
                    t.slot_decision_image_label,
                    t.slot_embedding_label,
                ];
                for slot in 0..4 {
                    ui.label(slot_labels[slot]);
                    ui.horizontal(|ui| {
                        ui.add(
                            egui::TextEdit::singleline(&mut self.esc_models[slot])
                                .desired_width(300.0),
                        );
                        if ui.button(t.fetch_models_btn).clicked() {
                            self.esc_fetch_models(slot);
                        }
                        if ui.button(t.test_connection_btn).clicked() {
                            self.esc_test_slot(slot);
                        }
                    });
                    if !self.esc_fetched[slot].is_empty() {
                        let fetched = self.esc_fetched[slot].clone();
                        let mut chosen = false;
                        egui::ComboBox::from_id_salt(format!("esc-models-{slot}"))
                            .selected_text(self.esc_models[slot].clone())
                            .width(300.0)
                            .show_ui(ui, |ui| {
                                for (id, name) in &fetched {
                                    let label = if name == id {
                                        id.clone()
                                    } else {
                                        format!("{id} \u{2014} {name}")
                                    };
                                    if ui
                                        .selectable_value(&mut self.esc_models[slot], id.clone(), label)
                                        .clicked()
                                    {
                                        chosen = true;
                                    }
                                }
                            });
                        if chosen {
                            self.esc_fetch_capability(slot);
                        }
                    }
                    if let Some(rec) = &self.esc_caps[slot] {
                        ui.label(format!(
                            "{} {} | in: {} | out: {} | ctx: {} | params: {} | fetched {}",
                            rec.id,
                            rec.name,
                            rec.input_modalities.join(","),
                            rec.output_modalities.join(","),
                            rec.context_length
                                .map(|n| n.to_string())
                                .unwrap_or_else(|| "?".to_string()),
                            rec.supported_parameters.join(","),
                            rec.fetched_at,
                        ));
                        if !rec.providers.is_empty() {
                            let best = rec
                                .providers
                                .iter()
                                .max_by(|a, b| {
                                    a.uptime_last_30m
                                        .partial_cmp(&b.uptime_last_30m)
                                        .unwrap_or(std::cmp::Ordering::Equal)
                                })
                                .unwrap();
                            ui.label(format!(
                                "provider: {} (uptime {:.0}%)",
                                best.name,
                                best.uptime_last_30m.unwrap_or(0.0) * 100.0
                            ));
                        }
                    }
                    if let Some(warn) = &self.esc_cap_warn[slot] {
                        ui.label(warn.clone());
                        ui.checkbox(&mut self.esc_override[slot], t.override_label);
                    }
                    match &self.esc_tests[slot] {
                        Some(r) => {
                            if r.ok {
                                let suffix = r
                                    .answered_model
                                    .clone()
                                    .or_else(|| r.vector_dim.map(|d| format!("dim {d}")))
                                    .map(|m| format!(" ({m})"))
                                    .unwrap_or_default();
                                ui.label(format!("OK {} ms{suffix}", r.latency_ms));
                            } else {
                                ui.label(format!(
                                    "FAIL {} ms: {}",
                                    r.latency_ms,
                                    r.error.as_deref().unwrap_or_default()
                                ));
                            }
                        }
                        None => {
                            ui.label(t.not_tested_label);
                        }
                    }
                    if slot == 3 {
                        ui.label(t.esc_recall_note);
                    }
                }

                ui.add_space(10.0);
                ui.heading(t.browser_heading);
                ui.checkbox(&mut self.browser_enabled, t.browser_enable);
                ui.horizontal(|ui| {
                    ui.label(t.browser_port_label);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.browser_port)
                            .desired_width(80.0),
                    );
                });
                ui.label(t.browser_note);

                ui.add_space(10.0);
                ui.heading(t.overlay_heading);
                ui.checkbox(&mut self.overlay_enabled, t.overlay_enable);
                ui.checkbox(&mut self.preview_enabled, t.preview_enable);
            });

        });
    }
}
