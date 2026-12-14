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
    browser_policy_heading: &'static str,
    browser_not_running: &'static str,
    esc_endpoint_label: &'static str,
    esc_slot_key_label: &'static str,
    esc_add_fallback: &'static str,
    esc_remove_fallback: &'static str,
    esc_custom_toggle: &'static str,
    esc_free_only: &'static str,
    esc_free_note: &'static str,
    esc_run_battery: &'static str,
    esc_battery_never: &'static str,
    esc_battery_label: &'static str,
    esc_fallbacks_label: &'static str,
    slot_vision_label: &'static str,
    slot_decision_text_label: &'static str,
    slot_decision_image_label: &'static str,
    slot_embedding_label: &'static str,
    fetch_models_btn: &'static str,
    test_connection_btn: &'static str,
    not_tested_label: &'static str,
    override_label: &'static str,
    loopback_only: &'static str,
    serve_loopback: &'static str,
    server_host_label: &'static str,
    server_port_label: &'static str,
    server_public_url_label: &'static str,
    server_bind_note: &'static str,
    overlay_heading: &'static str,
    overlay_enable: &'static str,
    operating_popup: &'static str,
    input_hint_banner: &'static str,
    handoff_prompt_label: &'static str,
    handoff_idle_label: &'static str,
    handoff_timeout_label: &'static str,
    handoff_cooldown_label: &'static str,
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
    browser_policy_heading: "インスタンスポリシー（ブラウザ＋プロファイル）:",
    browser_not_running: "未起動",
    esc_endpoint_label: "エンドポイント（空 = 共有プロバイダー）:",
    esc_slot_key_label: "スロット専用キー（カスタム時のみ）:",
    esc_add_fallback: "フォールバックモデルを追加",
    esc_remove_fallback: "削除",
    esc_custom_toggle: "カスタムエンドポイント（プライマリを無視）",
    esc_free_only: "無料モデルのみ",
    esc_free_note: "無料モデルはレート制限が多く、プロバイダーに削除されることがあります。",
    esc_run_battery: "バッテリー実行",
    esc_battery_never: "バッテリー未合格",
    esc_battery_label: "バッテリー",
    esc_fallbacks_label: "フォールバックモデル",
    slot_vision_label: "Vision モデル（チャット）:",
    slot_decision_text_label: "Decision モデル・テキストのみ:",
    slot_decision_image_label: "Decision モデル・画像対応:",
    slot_embedding_label: "Embedding モデル:",
    fetch_models_btn: "モデル一覧を取得",
    test_connection_btn: "接続テスト",
    not_tested_label: "未テスト",
    override_label: "警告を承知して保存する",
    loopback_only: "ループバックのみ（127.0.0.1；トークン不要）",
    serve_loopback: "Also serve on loopback (127.0.0.1) for local clients / Tailscale Serve",
    server_host_label: "Bind host (empty = auto Tailscale):",
    server_port_label: "Port (empty = 18081):",
    server_public_url_label: "Public URL (empty = auto, for MCP OAuth):",
    server_bind_note: "Host may be 127.0.0.1, a Tailscale 100.x address, or 0.0.0.0 (all interfaces; bearer token still required outside loopback-only). Bind changes apply after Stop/Start server in the tray, or a restart.",
    overlay_heading: "オーバーレイ",
    overlay_enable: "操作中オーバーレイ（発光フレームのみ）を表示する",
    operating_popup: "タスク実行中に動作ポップアップを表示",
    preview_enable: "アクションのプレビュー窓を表示する（右上・フォーカスを奪わない）",
    handoff_prompt_label: "ユーザーが操作中のときのハンドオフ確認:",
    handoff_idle_label: "ハンドオフのアイドル判定 (秒):",
    handoff_timeout_label: "ハンドオフのタイムアウト (秒):",
    handoff_cooldown_label: "ハンドオフのクールダウン (秒):",
    input_hint_banner: "Hint banner while winmuse uses mouse & keyboard",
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
    refresh: "Refresh List",
    risky_warn: "Warning: allowing a terminal or Explorer lets the agent reach local files through that app.",
    safety_heading: "Input safety",
    block_win_keys: "Block Windows-key shortcuts (guided)",
    require_local_arm: "Require a local F9 press before operating",
    audit_heading: "Audit log",
    audit_enable: "Record every tool call",
    audit_open: "Open Audit Log",
    audit_path_prefix: "Location: ",
    server_heading: "Server",
    token_label: "Bearer token:",
    token_gen: "Generate",
    token_clear: "Clear",
    token_note: "A bearer token is required to serve, unless loopback-only mode is enabled below. Clients send: Authorization: Bearer <token>.",
    token_client: "Client: client.py --token <your token>. Generate makes a new token (not saved yet); use Copy to put it in your client, then Save. The token itself is not shown here.",
    tokens_heading: "Scoped client tokens",
    tokens_note: "Extra tokens, each capped at its own profile (the server profile above still caps every token). Only a hash is stored; the value is shown once when issued. Changes apply without a restart.",
    token_name_label: "Name:",
    token_issue: "Issue Token",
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
    esc_key_clear: "Clear Stored Key",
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
    browser_policy_heading: "Instance policies (browser + profile):",
    browser_not_running: "not running",
    esc_endpoint_label: "Endpoint (empty = shared provider):",
    esc_slot_key_label: "Slot API key (custom endpoint only):",
    esc_add_fallback: "Add Fallback Model",
    esc_remove_fallback: "Remove",
    esc_custom_toggle: "Custom endpoint (ignore primary)",
    esc_free_only: "Free models only",
    esc_free_note: "Free models are commonly rate-limited and can be withdrawn by their providers.",
    esc_run_battery: "Run Battery",
    esc_battery_never: "Battery never passed",
    esc_battery_label: "Battery",
    esc_fallbacks_label: "Fallback models",
    slot_vision_label: "Vision model (chat):",
    slot_decision_text_label: "Decision model (text only):",
    slot_decision_image_label: "Decision model (image):",
    slot_embedding_label: "Embedding model:",
    fetch_models_btn: "Fetch Models",
    test_connection_btn: "Test Connection",
    not_tested_label: "Not tested",
    override_label: "Save anyway despite the warning",
    loopback_only: "Loopback only (127.0.0.1; no token required)",
    serve_loopback: "Also serve on loopback (127.0.0.1) for local clients / Tailscale Serve",
    server_host_label: "Bind host (empty = auto Tailscale):",
    server_port_label: "Port (empty = 18081):",
    server_public_url_label: "Public URL (empty = auto, for MCP OAuth):",
    server_bind_note: "Host may be 127.0.0.1, a Tailscale 100.x address, or 0.0.0.0 (all interfaces; bearer token still required outside loopback-only). Bind changes apply after Stop/Start server in the tray, or a restart.",
    overlay_heading: "Overlay",
    overlay_enable: "Show the operation overlay (glow frame)",
    operating_popup: "Operating popup while a task runs",
    input_hint_banner: "Hint banner while winmuse uses mouse & keyboard",
    handoff_prompt_label: "Handoff prompt when user is active:",
    handoff_idle_label: "Handoff idle threshold (s):",
    handoff_timeout_label: "Handoff timeout (s):",
    handoff_cooldown_label: "Handoff cooldown (s):",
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

/// Window title shown in the taskbar (the single-instance
/// launcher in main matches this to focus the open window).
pub fn window_title() -> &'static str {
    txt().window_title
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

/// One Settings browser-policy row (section 4.9): a discovered
/// running instance or a saved policy entry (marked not running).
struct PolicyRow {
    browser: String,
    profile_dir: String,
    mode: crate::config::BrowserPolicyMode,
    running: bool,
}

/// Build policy rows: the running instance on the configured
/// port (when reachable) plus every saved entry not matching it.
fn load_policy_rows(cfg: &crate::config::Config) -> Vec<PolicyRow> {
    let mut rows: Vec<PolicyRow> = Vec::new();
    if cfg.browser_cdp_enabled {
        let inst = crate::browser::probe_instance(cfg.browser_cdp_port);
        if inst.reachable {
            rows.push(PolicyRow {
                mode: cfg.policy_for(&inst.browser, &inst.profile_dir),
                browser: inst.browser,
                profile_dir: inst.profile_dir,
                running: true,
            });
        }
    }
    for p in &cfg.browser_policies {
        let exists = rows.iter().any(|r| {
            r.browser.eq_ignore_ascii_case(&p.browser)
                && r.profile_dir.eq_ignore_ascii_case(&p.profile_dir)
        });
        if !exists {
            rows.push(PolicyRow {
                browser: p.browser.clone(),
                profile_dir: p.profile_dir.clone(),
                mode: p.mode,
                running: false,
            });
        }
    }
    rows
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
    serve_loopback: bool,
    server_host: String,
    server_port: String,
    server_public_url: String,
    overlay_enabled: bool,
    operating_popup_enabled: bool,
    preview_enabled: bool,
    overlay_mode: String,
    input_hint_banner: bool,
    preview_timeout_s: u64,
    handoff_prompt: String,
    handoff_idle_threshold_s: u64,
    handoff_timeout_s: u64,
    handoff_cooldown_s: u64,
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
    esc_fetched: [Vec<(String, String, bool)>; 4],
    esc_fetch_pressed: [bool; 4],
    esc_caps: [Option<crate::escalation::CapabilityRecord>; 4],
    esc_cap_warn: [Option<String>; 4],
    esc_override: [bool; 4],
    esc_tests: [Option<crate::escalation::SlotTestResult>; 4],
    esc_pending: Option<std::sync::mpsc::Receiver<EscMsg>>,
    browser_enabled: bool,
    browser_port: String,
    browser_policies: Vec<PolicyRow>,
    esc_endpoints: [String; 4],
    esc_slot_key_inputs: [String; 4],
    esc_slot_key_set: [bool; 4],
    esc_fallbacks: [Vec<(String, String)>; 4],
    esc_fallback_key_inputs: [Vec<String>; 4],
    esc_fallback_key_set: [Vec<bool>; 4],
    esc_fallback_fetched: [Vec<Vec<(String, String, bool)>>; 4],
    esc_fallback_tests: [Vec<Option<crate::escalation::SlotTestResult>>; 4],
    esc_fallback_fetch_errs: [Vec<Option<String>>; 4],
    esc_fallback_fetch_pressed: [Vec<bool>; 4],
    esc_fallback_free: [Vec<bool>; 4],
    esc_fallback_custom: [Vec<bool>; 4],
    esc_custom: [bool; 4],
    esc_provider_test: Option<crate::escalation::SlotTestResult>,
    esc_free_only: [bool; 4],
    esc_batteries: [Option<crate::escalation::BatteryResult>; 4],
    esc_battery_view: Option<(usize, Option<usize>)>,
    esc_fallback_batteries: [Vec<Option<crate::escalation::BatteryResult>>; 4],
}

enum EscMsg {
    Models { slot: usize, list: Vec<(String, String, bool)> },
    ModelsErr { slot: usize, err: String },
    Capability { slot: usize, rec: Result<crate::escalation::CapabilityRecord, String> },
    CapabilityEntry { slot: usize, entry: usize, done: bool },
    Test { slot: usize, res: crate::escalation::SlotTestResult },
    ModelsEntry { slot: usize, entry: usize, list: Vec<(String, String, bool)> },
    ModelsEntryErr { slot: usize, entry: usize, err: String },
    ProviderTest { res: crate::escalation::SlotTestResult },
    Battery { slot: usize, res: crate::escalation::BatteryResult },
    BatteryEntry { slot: usize, entry: usize, res: crate::escalation::BatteryResult },
    TestEntry { slot: usize, entry: usize, res: crate::escalation::SlotTestResult },
}

fn fb_seed(
    list: &[crate::config::EscalationFallback],
    kind: crate::escalation::SlotKind,
) -> (Vec<(String, String)>, Vec<String>, Vec<bool>) {
    let rows: Vec<(String, String)> = list
        .iter()
        .map(|f| (f.model.clone(), f.endpoint.clone()))
        .collect();
    let set: Vec<bool> = (0..rows.len())
        .map(|i| crate::escalation::entry_key_set(kind, i + 1))
        .collect();
    let keys: Vec<String> = (0..rows.len()).map(|_| String::new()).collect();
    (rows, keys, set)
}

fn best_provider(
    rec: &crate::escalation::CapabilityRecord,
) -> Option<&crate::escalation::ProviderRecord> {
    rec.providers.iter().max_by(|a, b| {
        let score = |p: &crate::escalation::ProviderRecord| {
            p.uptime_last_1d
                .or(p.uptime_last_30m)
                .or(p.uptime_last_5m)
                .unwrap_or(-1.0)
        };
        score(a)
            .partial_cmp(&score(b))
            .unwrap_or(std::cmp::Ordering::Equal)
    })
}

/// Model status block under a model selector: last test,
/// provider uptime and pricing from the capability record,
/// and cumulative token use from the usage store.
/// Provider prices are USD per token (OpenRouter Models
/// API); the status block shows USD per million tokens.
fn price_per_m(v: &Option<String>) -> String {
    let Some(s) = v else {
        return "\u{2014}".to_string();
    };
    let Ok(n) = s.trim().parse::<f64>() else {
        return s.clone();
    };
    let m = n * 1_000_000.0;
    let raw = if m == 0.0 {
        "0".to_string()
    } else if m >= 10.0 {
        format!("{m:.1}")
    } else if m >= 1.0 {
        format!("{m:.2}")
    } else {
        format!("{m:.4}")
    };
    let trimmed = raw.trim_end_matches('0').trim_end_matches('.');
    if trimmed.is_empty() {
        "0".to_string()
    } else {
        trimmed.to_string()
    }
}

/// ISO date to standard US short date (m/d/yyyy), no time.
/// Unrecognized shapes pass through unchanged.
fn mdy_date(iso: &str) -> String {
    let date = iso.split('T').next().unwrap_or(iso);
    let parts: Vec<&str> = date.split('-').collect();
    if parts.len() != 3 {
        return iso.to_string();
    }
    let (y, m, d) = (parts[0], parts[1], parts[2]);
    match (y.parse::<u32>(), m.parse::<u32>(), d.parse::<u32>()) {
        (Ok(y), Ok(m), Ok(d)) => format!("{m}/{d}/{y}"),
        _ => iso.to_string(),
    }
}

fn model_status_block(
    ui: &mut egui::Ui,
    kind: crate::escalation::SlotKind,
    cred_index: usize,
    model: &str,
    cap: Option<&crate::escalation::CapabilityRecord>,
    battery: Option<&crate::escalation::BatteryResult>,
) -> bool {
    if model.trim().is_empty() {
        return false;
    }
    ui.label("Model Status:");
    let usage = crate::escalation::usage_for(kind, cred_index);
    let (at, lat, thr, inp, outp, cache) = match &usage {
        Some(u) => (
            if u.last_test_at.is_empty() {
                "\u{2014}".to_string()
            } else {
                u.last_test_at.clone()
            },
            u.last_latency_ms,
            u.last_throughput_tps,
            u.input_tokens,
            u.output_tokens,
            u.cache_read_tokens,
        ),
        None => ("\u{2014}".to_string(), 0, 0.0, 0, 0, 0),
    };
    let at = mdy_date(&at);
    ui.label(format!("Last Test: {at}"));
    let (bat_at, bat_res) = match battery {
        Some(b) => {
            let passed = b.cases.iter().filter(|c| c.pass).count();
            (mdy_date(&b.at), format!("{passed}/{}", b.cases.len()))
        }
        None => ("\u{2014}".to_string(), "\u{2014}".to_string()),
    };
    let mut view_clicked = false;
    ui.horizontal(|ui| {
        ui.label(format!("Last Battery: {bat_at}   Results: {bat_res}"));
        if ui.button("View Results").clicked() {
            view_clicked = true;
        }
    });
    let (uptime, pin, pout, pcache) = match cap.and_then(best_provider) {
        Some(p) => {
            let cache_raw = p
                .pricing_cache_read
                .clone()
                .or_else(|| cap.and_then(|c| c.pricing_cache_read.clone()));
            (
                match p.uptime_last_1d.or(p.uptime_last_30m).or(p.uptime_last_5m) {
                    Some(u) => format!("{} ({u:.0}%)", p.name),
                    None => format!("{} (no data)", p.name),
                },
                price_per_m(&p.pricing_prompt),
                price_per_m(&p.pricing_completion),
                price_per_m(&cache_raw),
            )
        }
        None => match cap {
            Some(c) => (
                "\u{2014}".to_string(),
                price_per_m(&c.pricing_prompt),
                price_per_m(&c.pricing_completion),
                price_per_m(&c.pricing_cache_read),
            ),
            None => (
                "\u{2014}".to_string(),
                "\u{2014}".to_string(),
                "\u{2014}".to_string(),
                "\u{2014}".to_string(),
            ),
        },
    };
    ui.label(format!("Uptime: {uptime}"));
    let thr_str = if thr > 0.0 {
        format!("{thr:.1} tok/s")
    } else {
        "\u{2014}".to_string()
    };
    ui.label(format!("Latency: {lat} ms  Throughput {thr_str}"));
    ui.label(format!(
        "Cost: Input/M:{pin} Output/M:{pout} Cache read/M:{pcache}"
    ));
    ui.label(format!(
        "Tokens used: input: {inp} output: {outp} Cache: {cache}"
    ));
    view_clicked
}

/// Plain-language failure reason for the verification block
/// (section 22): verbatim provider errors stay in the hover
/// detail view, never in the block itself.
fn plain_fail_reason(err: &str) -> String {
    crate::escalation::plain_error_reason(err)
}

fn battery_actual_display(actual: &str) -> String {
    let low = actual.to_lowercase();
    if low.contains("provider")
        || low.contains("httpstatuscode")
        || low.contains("not configured")
        || low.contains("chain exhausted")
        || low.contains("connect")
    {
        format!(
            "{}\n{}",
            crate::escalation::plain_error_reason(actual),
            actual.chars().take(220).collect::<String>()
        )
    } else {
        actual.to_string()
    }
}

fn esc_kind(slot: usize) -> crate::escalation::SlotKind {
    crate::escalation::SlotKind::ALL[slot]
}

impl SettingsApp {
    fn load() -> Self {
        let cfg = config::load(&config::config_path()).unwrap_or_default();
        let (fb0, fk0, fs0) = fb_seed(
            &cfg.escalation_vision_fallbacks,
            crate::escalation::SlotKind::Vision,
        );
        let (fb1, fk1, fs1) = fb_seed(
            &cfg.escalation_decision_fallbacks,
            crate::escalation::SlotKind::DecisionText,
        );
        let (fb2, fk2, fs2) = fb_seed(
            &cfg.escalation_image_decision_fallbacks,
            crate::escalation::SlotKind::DecisionImage,
        );
        let (fb3, fk3, fs3) = fb_seed(
            &cfg.escalation_embedding_fallbacks,
            crate::escalation::SlotKind::Embedding,
        );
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
            serve_loopback: cfg.serve_loopback,
            server_host: cfg.server_host.clone().unwrap_or_default(),
            server_port: cfg.server_port.map(|p| p.to_string()).unwrap_or_default(),
            server_public_url: cfg.server_public_url.clone().unwrap_or_default(),
            overlay_enabled: cfg.overlay_enabled,
            operating_popup_enabled: cfg.operating_popup_enabled,
            preview_enabled: cfg.preview_enabled,
            overlay_mode: cfg.overlay_mode.clone(),
            input_hint_banner: cfg.input_hint_banner,
            preview_timeout_s: cfg.preview_timeout_s,
            handoff_prompt: cfg.handoff_prompt.clone(),
            handoff_idle_threshold_s: cfg.handoff_idle_threshold_s,
            handoff_timeout_s: cfg.handoff_timeout_s,
            handoff_cooldown_s: cfg.handoff_cooldown_s,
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
                cfg.escalation_decision_model.clone(),
                cfg.escalation_image_decision_model.clone(),
                cfg.escalation_embedding_model.clone(),
            ],
            esc_region_only: cfg.escalation_region_only,
            esc_trim_via: cfg.escalation_assist_trimming,
            browser_enabled: cfg.browser_cdp_enabled,
            browser_port: cfg.browser_cdp_port.to_string(),
            browser_policies: load_policy_rows(&cfg),
            esc_endpoints: [
                cfg.escalation_vision_endpoint.clone(),
                cfg.escalation_decision_endpoint.clone(),
                cfg.escalation_image_decision_endpoint.clone(),
                cfg.escalation_embedding_endpoint.clone(),
            ],
            esc_slot_key_inputs: [String::new(), String::new(), String::new(), String::new()],
            esc_slot_key_set: [
                crate::escalation::slot_key_set(crate::escalation::SlotKind::Vision),
                crate::escalation::slot_key_set(crate::escalation::SlotKind::DecisionText),
                crate::escalation::slot_key_set(crate::escalation::SlotKind::DecisionImage),
                crate::escalation::slot_key_set(crate::escalation::SlotKind::Embedding),
            ],
            esc_fallback_fetched: [
                vec![Vec::new(); fb0.len()],
                vec![Vec::new(); fb1.len()],
                vec![Vec::new(); fb2.len()],
                vec![Vec::new(); fb3.len()],
            ],
            esc_fallback_tests: [
                vec![None; fb0.len()],
                vec![None; fb1.len()],
                vec![None; fb2.len()],
                vec![None; fb3.len()],
            ],
            esc_fallback_fetch_errs: [
                vec![None; fb0.len()],
                vec![None; fb1.len()],
                vec![None; fb2.len()],
                vec![None; fb3.len()],
            ],
            esc_fallback_fetch_pressed: [
                vec![false; fb0.len()],
                vec![false; fb1.len()],
                vec![false; fb2.len()],
                vec![false; fb3.len()],
            ],
            esc_fallback_free: [
                vec![false; fb0.len()],
                vec![false; fb1.len()],
                vec![false; fb2.len()],
                vec![false; fb3.len()],
            ],
            esc_fallback_custom: [
                cfg.escalation_vision_fallbacks.iter().map(|f| f.custom).collect(),
                cfg.escalation_decision_fallbacks
                    .iter()
                    .map(|f| f.custom)
                    .collect(),
                cfg.escalation_image_decision_fallbacks
                    .iter()
                    .map(|f| f.custom)
                    .collect(),
                cfg.escalation_embedding_fallbacks
                    .iter()
                    .map(|f| f.custom)
                    .collect(),
            ],
            esc_custom: [
                cfg.escalation_vision_custom,
                cfg.escalation_decision_custom,
                cfg.escalation_image_decision_custom,
                cfg.escalation_embedding_custom,
            ],
            esc_provider_test: None,
            esc_free_only: [false; 4],
            esc_batteries: [None, None, None, None],
            esc_battery_view: None,
            esc_fallback_batteries: [
                vec![None; fb0.len()],
                vec![None; fb1.len()],
                vec![None; fb2.len()],
                vec![None; fb3.len()],
            ],
            esc_fallbacks: [fb0, fb1, fb2, fb3],
            esc_fallback_key_inputs: [fk0, fk1, fk2, fk3],
            esc_fallback_key_set: [fs0, fs1, fs2, fs3],
            esc_trig_miss: cfg.escalation_triggers.iter().any(|t| t == "find_miss"),
            esc_trig_lowconf: cfg.escalation_triggers.iter().any(|t| t == "low_confidence"),
            esc_trig_manual: cfg.escalation_triggers.iter().any(|t| t == "manual_only"),
            esc_key_input: String::new(),
            esc_key_set: crate::escalation::cred_get()
                .map(|k| !k.trim().is_empty())
                .unwrap_or(false),
            esc_fetched: [Vec::new(), Vec::new(), Vec::new(), Vec::new()],
            esc_fetch_pressed: [false; 4],
            esc_caps: [
                crate::escalation::get_capability_cached_for(&cfg, crate::escalation::SlotKind::Vision, &cfg.escalation_vision_model),
                crate::escalation::get_capability_cached_for(&cfg, crate::escalation::SlotKind::DecisionText, &cfg.escalation_decision_model),
                crate::escalation::get_capability_cached_for(&cfg, crate::escalation::SlotKind::DecisionImage, &cfg.escalation_image_decision_model),
                crate::escalation::get_capability_cached_for(&cfg, crate::escalation::SlotKind::Embedding, &cfg.escalation_embedding_model),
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
            // Warm the capability cache for configured models
            // with no cached record yet (seeded-from-config
            // models never went through the dropdown pick path
            // that fetches metadata). The status blocks read
            // the cache each frame, so values appear as fetches land.
            let mut warm_entries: Vec<crate::escalation::SlotEntry> = Vec::new();
            if app.esc_caps[slot]
                .as_ref()
                .map(|r| r.providers.is_empty())
                .unwrap_or(true)
                && !app.esc_models[slot].trim().is_empty()
            {
                let custom = if app.esc_custom[slot] {
                    app.esc_endpoints[slot].clone()
                } else {
                    String::new()
                };
                warm_entries.push(crate::escalation::make_entry(
                    &app.loaded,
                    *kind,
                    0,
                    &app.esc_models[slot],
                    &custom,
                ));
            }
            for (idx, row) in app.esc_fallbacks[slot].iter().enumerate() {
                if row.0.trim().is_empty() {
                    continue;
                }
                warm_entries.push(crate::escalation::make_entry_custom(
                    &app.loaded,
                    *kind,
                    idx + 1,
                    &row.0,
                    &row.1,
                    app.esc_fallback_custom[slot].get(idx).copied().unwrap_or(false),
                ));
            }
            for entry in warm_entries {
                let cached =
                    crate::escalation::get_capability_cached_base(&entry.base, &entry.model);
                if cached
                    .as_ref()
                    .map(|r| !r.providers.is_empty())
                    .unwrap_or(false)
                {
                    continue;
                }
                let model = entry.model.clone();
                std::thread::spawn(move || {
                    let _ =
                        crate::escalation::fetch_and_cache_capability_entry(&entry, &model);
                });
            }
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
        cfg.serve_loopback = self.serve_loopback;
        let sh = self.server_host.trim().to_string();
        cfg.server_host = if sh.is_empty() { None } else { Some(sh) };
        cfg.server_port = self.server_port.trim().parse::<u16>().ok().filter(|p| *p != 0);
        let pu = self.server_public_url.trim().trim_end_matches('/').to_string();
        cfg.server_public_url = if pu.is_empty() { None } else { Some(pu) };
        cfg.overlay_enabled = self.overlay_enabled;
        cfg.operating_popup_enabled = self.operating_popup_enabled;
        cfg.preview_enabled = self.preview_enabled;
        cfg.overlay_mode = self.overlay_mode.clone();
        cfg.input_hint_banner = self.input_hint_banner;
        cfg.preview_timeout_s = self.preview_timeout_s;
        cfg.handoff_prompt = self.handoff_prompt.clone();
        cfg.handoff_idle_threshold_s = self.handoff_idle_threshold_s;
        cfg.handoff_timeout_s = self.handoff_timeout_s;
        cfg.handoff_cooldown_s = self.handoff_cooldown_s;
        cfg.escalation_enabled = self.esc_enabled;
        cfg.escalation_provider = self.esc_provider.trim().to_string();
        cfg.escalation_vision_model = self.esc_models[0].trim().to_string();
        cfg.escalation_decision_model = self.esc_models[1].trim().to_string();
        cfg.escalation_image_decision_model = self.esc_models[2].trim().to_string();
        cfg.escalation_embedding_model = self.esc_models[3].trim().to_string();
        cfg.escalation_region_only = self.esc_region_only;
        cfg.escalation_assist_trimming = self.esc_trim_via;
        cfg.escalation_vision_endpoint = self.esc_endpoints[0].trim().to_string();
        cfg.escalation_decision_endpoint = self.esc_endpoints[1].trim().to_string();
        cfg.escalation_image_decision_endpoint = self.esc_endpoints[2].trim().to_string();
        cfg.escalation_embedding_endpoint = self.esc_endpoints[3].trim().to_string();
        cfg.escalation_vision_custom = self.esc_custom[0];
        cfg.escalation_decision_custom = self.esc_custom[1];
        cfg.escalation_image_decision_custom = self.esc_custom[2];
        cfg.escalation_embedding_custom = self.esc_custom[3];
        let fb_collect = |rows: &Vec<(String, String)>,
                          customs: &Vec<bool>|
         -> Vec<crate::config::EscalationFallback> {
            // No empty-row filtering: row positions are
            // credential indices and must stay stable.
            rows.iter()
                .zip(customs.iter())
                .map(|((m, e), c)| crate::config::EscalationFallback {
                    model: m.trim().to_string(),
                    endpoint: e.trim().to_string(),
                    custom: *c,
                })
                .collect()
        };
        cfg.escalation_vision_fallbacks =
            fb_collect(&self.esc_fallbacks[0], &self.esc_fallback_custom[0]);
        cfg.escalation_decision_fallbacks =
            fb_collect(&self.esc_fallbacks[1], &self.esc_fallback_custom[1]);
        cfg.escalation_image_decision_fallbacks =
            fb_collect(&self.esc_fallbacks[2], &self.esc_fallback_custom[2]);
        cfg.escalation_embedding_fallbacks =
            fb_collect(&self.esc_fallbacks[3], &self.esc_fallback_custom[3]);
        cfg.browser_cdp_enabled = self.browser_enabled;
        cfg.browser_cdp_port = self
            .browser_port
            .trim()
            .parse::<u16>()
            .ok()
            .filter(|p| *p >= 1)
            .unwrap_or(9222);
        cfg.browser_policies = self
            .browser_policies
            .iter()
            .map(|r| crate::config::BrowserPolicy {
                browser: r.browser.clone(),
                profile_dir: r.profile_dir.clone(),
                mode: r.mode,
            })
            .collect();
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
            EscMsg::ProviderTest { res } => {
                self.esc_provider_test = Some(res);
            },
            EscMsg::Battery { slot, res } => {
                self.esc_batteries[slot] = Some(res);
            },
            EscMsg::BatteryEntry { slot, entry, res } => {
                if entry < self.esc_fallback_batteries[slot].len() {
                    self.esc_fallback_batteries[slot][entry] = Some(res);
                }
            },
            EscMsg::ModelsEntry { slot, entry, list } => {
                if entry < self.esc_fallback_fetched[slot].len() {
                    self.esc_fallback_fetched[slot][entry] = list;
                }
                if entry < self.esc_fallback_fetch_errs[slot].len() {
                    self.esc_fallback_fetch_errs[slot][entry] = None;
                }
            },
            EscMsg::ModelsEntryErr { slot, entry, err } => {
                if entry < self.esc_fallback_fetch_errs[slot].len() {
                    self.esc_fallback_fetch_errs[slot][entry] = Some(err);
                }
                if entry < self.esc_fallback_fetch_pressed[slot].len() {
                    self.esc_fallback_fetch_pressed[slot][entry] = false;
                }
            },
            EscMsg::TestEntry { slot, entry, res } => {
                if entry < self.esc_fallback_tests[slot].len() {
                    self.esc_fallback_tests[slot][entry] = Some(res);
                }
            },
            EscMsg::Models { slot, list } => {
                self.esc_fetched[slot] = list;
            }
            EscMsg::ModelsErr { slot, err } => {
                self.esc_fetch_pressed[slot] = false;
                self.saved_note = format!("{}{err}", t.saved_err_prefix);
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
            EscMsg::CapabilityEntry { slot, entry, done } => {
                if !done && entry < self.esc_fallback_fetch_errs[slot].len() {
                    self.esc_fallback_fetch_errs[slot][entry] =
                        Some("could not load model details".to_string());
                }
            },
            EscMsg::Test { slot, res } => {
                self.esc_tests[slot] = Some(res);
            }
        }
    }

    fn esc_spawn<F>(&mut self, work: F) -> bool
    where
        F: FnOnce(std::sync::mpsc::Sender<EscMsg>) + Send + 'static,
    {
        if self.esc_pending.is_some() {
            return false;
        }
        let (tx, rx) = std::sync::mpsc::channel::<EscMsg>();
        self.esc_pending = Some(rx);
        std::thread::spawn(move || work(tx));
        true
    }

    fn esc_fetch_models(&mut self, slot: usize) {
        self.store_typed_keys();
                self.esc_fetch_pressed[slot] = true;
        let cfg = self.collect_config();
        let kind = esc_kind(slot);
        let spawned = self.esc_spawn(move |tx| {
            let msg = match crate::escalation::fetch_models(&cfg, kind) {
                Ok(list) => EscMsg::Models {
                    slot,
                    list: list
                        .iter()
                        .map(|m| (m.id.clone(), m.name.clone(), crate::escalation::model_is_free(m)))
                        .collect(),
                },
                Err(err) => EscMsg::ModelsErr { slot, err },
            };
            let _ = tx.send(msg);
        });
        if !spawned {
            self.esc_fetch_pressed[slot] = false;
            self.saved_note = format!(
                "{}previous request still running",
                txt().saved_err_prefix
            );
        }
    }

    fn esc_fetch_capability(&mut self, slot: usize) {
        self.store_typed_keys();
                let cfg = self.collect_config();
        let kind = esc_kind(slot);
        let model = self.esc_models[slot].trim().to_string();
        self.esc_spawn(move |tx| {
            let rec = crate::escalation::fetch_and_cache_capability(&cfg, kind, &model);
            let _ = tx.send(EscMsg::Capability { slot, rec });
        });
    }

    fn esc_fetch_capability_entry(&mut self, slot: usize, entry: usize) {
        self.store_typed_keys();
                self.store_fallback_key(slot, entry);
        let cfg = self.collect_config();
        let kind = esc_kind(slot);
        let model = self.esc_fallbacks[slot][entry].0.clone();
        let endpoint = self.esc_fallbacks[slot][entry].1.clone();
        let custom = self.esc_fallback_custom[slot][entry];
        self.esc_spawn(move |tx| {
            let e = crate::escalation::make_entry_custom(&cfg, kind, entry + 1, &model, &endpoint, custom);
            let done =
                crate::escalation::fetch_and_cache_capability_entry(&e, &model).is_ok();
            let _ = tx.send(EscMsg::CapabilityEntry { slot, entry, done });
        });
    }

    /// Effective base for a fallback row, mirroring
    /// make_entry resolution from the GUI state fields.
    fn gui_entry_base(&self, slot: usize, entry: usize) -> String {
        if self.esc_fallback_custom[slot][entry] {
            return self.esc_fallbacks[slot][entry]
                .1
                .trim()
                .trim_end_matches('/')
                .to_string();
        }
        if self.esc_custom[slot] {
            return self.esc_endpoints[slot]
                .trim()
                .trim_end_matches('/')
                .to_string();
        }
        let b = self.esc_provider.trim().trim_end_matches('/');
        if b.is_empty() {
            "https://openrouter.ai/api/v1".to_string()
        } else {
            b.to_string()
        }
    }

    /// Battery detail popup: always shows the latest stored
    /// result for the selected slot or fallback entry; a new
    /// battery run overwrites it.
    fn show_battery_popup(&mut self, ctx: &egui::Context) {
        let Some((slot, entry)) = self.esc_battery_view else {
            return;
        };
        if let Some(e) = entry {
            if e >= self.esc_fallbacks[slot].len() {
                self.esc_battery_view = None;
                return;
            }
        }
        let kind = esc_kind(slot);
        let (model, battery) = match entry {
            None => (
                self.esc_models[slot].clone(),
                self.esc_batteries[slot].clone(),
            ),
            Some(e) => (
                self.esc_fallbacks[slot][e].0.clone(),
                self.esc_fallback_batteries[slot][e].clone(),
            ),
        };
        let mut open = true;
        egui::Window::new(format!("Battery Results ({})", kind.as_str()))
            .open(&mut open)
            .show(ctx, |ui| {
                ui.label(format!("Model: {model}"));
                match &battery {
                    Some(b) => {
                        let passed = b.cases.iter().filter(|c| c.pass).count();
                        ui.label(format!(
                            "{} ({passed}/{}) - {}",
                            if b.all_pass { "PASS" } else { "FAIL" },
                            b.cases.len(),
                            mdy_date(&b.at)
                        ));
                        ui.separator();
                        for c in &b.cases {
                            ui.label(format!(
                                "{} {} ({} ms)",
                                if c.pass { "PASS" } else { "FAIL" },
                                c.name,
                                c.latency_ms
                            ));
                            ui.label(format!("Expected: {}", c.expected));
                            ui.label(format!(
                                "Actual: {}",
                                battery_actual_display(&c.actual)
                            ));
                            ui.separator();
                        }
                    }
                    None => {
                        ui.label("No battery run yet.");
                    }
                }
            });
        if !open {
            self.esc_battery_view = None;
        }
    }

    fn esc_test_slot(&mut self, slot: usize) {
        self.store_typed_keys();
                let cfg = self.collect_config();
        let kind = esc_kind(slot);
        self.esc_spawn(move |tx| {
            let res = crate::escalation::test_slot(&cfg, kind);
            let _ = tx.send(EscMsg::Test { slot, res });
        });
    }

    /// Store a fallback row's typed key now, so Fetch, Test, and
    /// Battery run against it without waiting for Save.
    fn store_fallback_key(&mut self, slot: usize, entry: usize) {
        let key = self.esc_fallback_key_inputs[slot][entry].trim().to_string();
        if key.is_empty() {
            return;
        }
        let kind = esc_kind(slot);
        if crate::escalation::cred_set_named(
            &crate::escalation::entry_cred_target(kind, entry + 1),
            &key,
        )
        .is_ok()
        {
            self.esc_fallback_key_inputs[slot][entry].clear();
            self.esc_fallback_key_set[slot][entry] = true;
        }
    }

    /// Store typed shared and slot keys now, so Test, Fetch,
    /// and Battery use the key on screen without waiting for
    /// Save (previously only Save stored them, so a fresh key
    /// tested as the old stored key, or none at all).
    fn store_typed_keys(&mut self) {
        let key = self.esc_key_input.trim().to_string();
        if !key.is_empty() && crate::escalation::cred_set(&key).is_ok() {
            self.esc_key_input.clear();
            self.esc_key_set = true;
        }
        for slot in 0..4 {
            let key = self.esc_slot_key_inputs[slot].trim().to_string();
            if key.is_empty() {
                continue;
            }
            let kind = esc_kind(slot);
            if crate::escalation::cred_set_named(
                crate::escalation::slot_cred_target(kind),
                &key,
            )
            .is_ok()
            {
                self.esc_slot_key_inputs[slot].clear();
                self.esc_slot_key_set[slot] = true;
            }
        }
    }

    fn esc_fetch_models_entry(&mut self, slot: usize, entry: usize) {
        self.store_typed_keys();
                self.store_fallback_key(slot, entry);
        if entry < self.esc_fallback_fetch_pressed[slot].len() {
            self.esc_fallback_fetch_pressed[slot][entry] = true;
        }
        if entry < self.esc_fallback_fetch_errs[slot].len() {
            self.esc_fallback_fetch_errs[slot][entry] = None;
        }
        let cfg = self.collect_config();
        let kind = esc_kind(slot);
        let model = self.esc_fallbacks[slot][entry].0.trim().to_string();
        let endpoint = self.esc_fallbacks[slot][entry].1.trim().to_string();
        let custom = self.esc_fallback_custom[slot][entry];
        let spawned = self.esc_spawn(move |tx| {
            let e = crate::escalation::make_entry_custom(&cfg, kind, entry + 1, &model, &endpoint, custom);
            let msg = match crate::escalation::fetch_models_entry(&e, kind) {
                Ok(list) => EscMsg::ModelsEntry {
                    slot,
                    entry,
                    list: list
                        .iter()
                        .map(|m| (m.id.clone(), m.name.clone(), crate::escalation::model_is_free(m)))
                        .collect(),
                },
                Err(err) => EscMsg::ModelsEntryErr { slot, entry, err },
            };
            let _ = tx.send(msg);
        });
        if !spawned && entry < self.esc_fallback_fetch_errs[slot].len() {
            self.esc_fallback_fetch_pressed[slot][entry] = false;
            self.esc_fallback_fetch_errs[slot][entry] =
                Some("previous request still running".to_string());
        }
    }

    fn esc_test_entry(&mut self, slot: usize, entry: usize) {
        self.store_typed_keys();
                self.store_fallback_key(slot, entry);
        let cfg = self.collect_config();
        let kind = esc_kind(slot);
        let model = self.esc_fallbacks[slot][entry].0.clone();
        let endpoint = self.esc_fallbacks[slot][entry].1.clone();
        let custom = self.esc_fallback_custom[slot][entry];
        self.esc_spawn(move |tx| {
            let e = crate::escalation::make_entry_custom(&cfg, kind, entry + 1, &model, &endpoint, custom);
            let res = crate::escalation::test_entry(&cfg, kind, &e);
            let _ = tx.send(EscMsg::TestEntry { slot, entry, res });
        });
    }

    fn esc_run_battery(&mut self, slot: usize) {
        self.store_typed_keys();
                let cfg = self.collect_config();
        let kind = esc_kind(slot);
        self.esc_spawn(move |tx| {
            let res = crate::escalation::run_battery(&cfg, kind);
            let _ = tx.send(EscMsg::Battery { slot, res });
        });
    }

    fn esc_run_battery_entry(&mut self, slot: usize, entry: usize) {
        self.store_typed_keys();
                self.store_fallback_key(slot, entry);
        let cfg = self.collect_config();
        let kind = esc_kind(slot);
        let model = self.esc_fallbacks[slot][entry].0.clone();
        let endpoint = self.esc_fallbacks[slot][entry].1.clone();
        let custom = self.esc_fallback_custom[slot][entry];
        self.esc_spawn(move |tx| {
            let e =
                crate::escalation::make_entry_custom(&cfg, kind, entry + 1, &model, &endpoint, custom);
            let res = crate::escalation::run_battery_entry(&cfg, kind, &e);
            let _ = tx.send(EscMsg::BatteryEntry { slot, entry, res });
        });
    }

    fn esc_test_provider(&mut self) {
        self.store_typed_keys();
                let cfg = self.collect_config();
        self.esc_spawn(move |tx| {
            let res = crate::escalation::test_provider(&cfg);
            let _ = tx.send(EscMsg::ProviderTest { res });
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
        for slot in 0..4 {
            let key = self.esc_slot_key_inputs[slot].trim().to_string();
            if !key.is_empty() {
                let kind = esc_kind(slot);
                if let Err(e) = crate::escalation::cred_set_named(
                    crate::escalation::slot_cred_target(kind),
                    &key,
                ) {
                    self.saved_note = format!("{}{e}", t.saved_err_prefix);
                    return;
                }
                self.esc_slot_key_inputs[slot].clear();
                self.esc_slot_key_set[slot] = true;
            }
        }
        for slot in 0..4 {
            let kind = esc_kind(slot);
            let mut pos = 0usize;
            for row_idx in 0..self.esc_fallback_key_inputs[slot].len() {
                let (m, e) = &self.esc_fallbacks[slot][row_idx];
                if m.trim().is_empty() && e.trim().is_empty() {
                    continue;
                }
                pos += 1;
                let key = self.esc_fallback_key_inputs[slot][row_idx].trim().to_string();
                if !key.is_empty() {
                    if let Err(e) = crate::escalation::cred_set_named(
                        &crate::escalation::entry_cred_target(kind, pos),
                        &key,
                    ) {
                        self.saved_note = format!("{}{e}", t.saved_err_prefix);
                        return;
                    }
                    self.esc_fallback_key_inputs[slot][row_idx].clear();
                    self.esc_fallback_key_set[slot][row_idx] = true;
                }
            }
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
        self.show_battery_popup(ctx);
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
                ui.group(|ui| {
                ui.heading(t.profile_heading);
                for (p, desc) in [
                    (Profile::Observe, t.profile_observe),
                    (Profile::Guided, t.profile_guided),
                    (Profile::Full, t.profile_full),
                ] {
                    ui.radio_value(&mut self.profile, p, desc);
                }
                });

                ui.add_space(10.0);
                ui.group(|ui| {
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
                });

                ui.add_space(10.0);
                ui.group(|ui| {
                ui.heading(t.safety_heading);
                ui.checkbox(&mut self.block_win_keys, t.block_win_keys);
                ui.checkbox(&mut self.require_local_arm, t.require_local_arm);
                });

                ui.add_space(10.0);
                ui.group(|ui| {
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
                });

                ui.add_space(10.0);
                ui.group(|ui| {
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
                    if ui.add_enabled(!self.token.trim().is_empty(), egui::Button::new(t.token_copy)).clicked() {
                        ui.ctx().copy_text(self.token.trim().to_string());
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
                ui.add_enabled(!self.loopback_only, egui::Checkbox::new(&mut self.serve_loopback, t.serve_loopback));
                ui.horizontal(|ui| {
                    ui.label(t.server_host_label);
                    ui.add(egui::TextEdit::singleline(&mut self.server_host).desired_width(160.0));
                });
                ui.horizontal(|ui| {
                    ui.label(t.server_port_label);
                    ui.add(egui::TextEdit::singleline(&mut self.server_port).desired_width(80.0));
                });
                ui.horizontal(|ui| {
                    ui.label(t.server_public_url_label);
                    ui.add(egui::TextEdit::singleline(&mut self.server_public_url).desired_width(260.0));
                });
                ui.label(t.server_bind_note);

                ui.add_space(10.0);
                ui.separator();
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
                });

                ui.add_space(10.0);
                ui.group(|ui| {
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
                    if ui.button(t.test_connection_btn).clicked() {
                        self.esc_test_provider();
                    }
                });
                ui.label(t.esc_key_note);
                if let Some(r) = &self.esc_provider_test {
                    if r.ok {
                        ui.label(format!("OK {} ms", r.latency_ms));
                    } else {
                        let err_text = r.error.clone().unwrap_or_default();
                        let resp = ui.label(format!(
                            "FAILED \u{2014} {}",
                            plain_fail_reason(&err_text)
                        ));
                        if !err_text.is_empty() {
                            resp.on_hover_text(err_text);
                        }
                    }
                }
                ui.separator();
                ui.checkbox(&mut self.esc_trig_miss, t.esc_trig_miss);
                ui.checkbox(&mut self.esc_trig_lowconf, t.esc_trig_lowconf);
                ui.checkbox(&mut self.esc_trig_manual, t.esc_trig_manual);
                ui.checkbox(&mut self.esc_region_only, t.esc_region_only);
                ui.checkbox(&mut self.esc_trim_via, t.esc_trim_via);
                });
                let slot_labels = [
                    t.slot_vision_label,
                    t.slot_decision_text_label,
                    t.slot_decision_image_label,
                    t.slot_embedding_label,
                ];
                for slot in 0..4 {
                    ui.group(|ui| {
                    ui.label(egui::RichText::new(slot_labels[slot]).strong());
                    ui.horizontal(|ui| {
                        {
                            let fetched = self.esc_fetched[slot].clone();
                            let mut chosen = false;
                            egui::ComboBox::from_id_salt(format!("esc-models-{slot}"))
                                .selected_text(self.esc_models[slot].clone())
                                .width(300.0)
                                .show_ui(ui, |ui| {
                                    for (id, name, free) in &fetched {
                                        if self.esc_free_only[slot] && !*free {
                                            continue;
                                        }
                                        let label = if name == id {
                                            id.clone()
                                        } else {
                                            format!("{id} \u{2014} {name}")
                                        };
                                        if ui
                                            .selectable_value(
                                                &mut self.esc_models[slot],
                                                id.clone(),
                                                label,
                                            )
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
                        ui.checkbox(&mut self.esc_free_only[slot], "free");
                        if ui.button(t.fetch_models_btn).clicked() {
                            self.esc_fetch_models(slot);
                        }
                        if ui
                            .add_enabled(
                                !self.esc_models[slot].trim().is_empty(),
                                egui::Button::new("Test Model"),
                            )
                            .clicked()
                        {
                            self.esc_test_slot(slot);
                        }
                        if ui.button(t.esc_run_battery).clicked() {
                            self.esc_run_battery(slot);
                        }
                        if !self.esc_models[slot].trim().is_empty() && ui.button("Clear").clicked() {
                            self.esc_models[slot].clear();
                            self.esc_fetched[slot].clear();
                            self.esc_fetch_pressed[slot] = false;
                            self.esc_caps[slot] = None;
                            self.esc_cap_warn[slot] = None;
                            self.esc_tests[slot] = None;
                            self.esc_batteries[slot] = None;
                        }
                    });
                    {
                        let primary_base = if self.esc_custom[slot] {
                            self.esc_endpoints[slot]
                                .trim()
                                .trim_end_matches('/')
                                .to_string()
                        } else {
                            let b = self.esc_provider.trim().trim_end_matches('/');
                            if b.is_empty() {
                                "https://openrouter.ai/api/v1".to_string()
                            } else {
                                b.to_string()
                            }
                        };
                        let mut cap_owned = None;
                        let cap = self.esc_caps[slot]
                            .as_ref()
                            .filter(|r| r.id == self.esc_models[slot] && !r.providers.is_empty())
                            .or_else(|| {
                                cap_owned = Some(
                                    crate::escalation::get_capability_cached_base(
                                        &primary_base,
                                        &self.esc_models[slot],
                                    ),
                                );
                                cap_owned.as_ref().and_then(|o| o.as_ref())
                            });
                        if model_status_block(
                            ui,
                            esc_kind(slot),
                            0,
                            &self.esc_models[slot],
                            cap,
                            self.esc_batteries[slot].as_ref(),
                        ) {
                            self.esc_battery_view = Some((slot, None));
                        }
                    }
                    ui.checkbox(&mut self.esc_custom[slot], t.esc_custom_toggle);
                    if self.esc_free_only[slot] {
                        ui.label(t.esc_free_note);
                    }
                    ui.horizontal(|ui| {
                        ui.label(t.esc_endpoint_label);
                        ui.add_enabled(
                            self.esc_custom[slot],
                            egui::TextEdit::singleline(&mut self.esc_endpoints[slot])
                                .desired_width(300.0),
                        );
                    });
                    ui.horizontal(|ui| {
                        ui.label(t.esc_slot_key_label);
                        ui.add_enabled(
                            self.esc_custom[slot],
                            egui::TextEdit::singleline(&mut self.esc_slot_key_inputs[slot])
                                .password(true)
                                .desired_width(200.0),
                        );
                        if self.esc_slot_key_set[slot]
                            && ui
                                .add_enabled(
                                    self.esc_custom[slot],
                                    egui::Button::new(t.esc_key_clear),
                                )
                                .clicked()
                        {
                            crate::escalation::cred_delete_named(
                                crate::escalation::slot_cred_target(esc_kind(slot)),
                            );
                            self.esc_slot_key_set[slot] = false;
                        }
                    });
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
                                let err_text = r.error.clone().unwrap_or_default();
                                let resp = ui.label(format!(
                                    "FAILED \u{2014} {}",
                                    plain_fail_reason(&err_text)
                                ));
                                if !err_text.is_empty() {
                                    resp.on_hover_text(err_text);
                                }
                            }
                        }
                        None => {}
                    }
                    ui.separator();
                    ui.label(egui::RichText::new(t.esc_fallbacks_label).strong());
                    let mut remove_entry: Option<usize> = None;
                    for entry in 0..self.esc_fallbacks[slot].len() {
                        if entry > 0 {
                            ui.separator();
                        }
                        ui.horizontal(|ui| {
                            {
                                let fetched =
                                    self.esc_fallback_fetched[slot][entry].clone();
                                let mut picked = false;
                                egui::ComboBox::from_id_salt(format!("esc-fb-{slot}-{entry}"))
                                    .selected_text(self.esc_fallbacks[slot][entry].0.clone())
                                    .width(300.0)
                                    .show_ui(ui, |ui| {
                                        for (id, name, free) in &fetched {
                                            if self.esc_fallback_free[slot][entry] && !*free {
                                                continue;
                                            }
                                            let label = if name == id {
                                                id.clone()
                                            } else {
                                                format!("{id} \u{2014} {name}")
                                            };
                                            if ui
                                                .selectable_value(
                                                    &mut self.esc_fallbacks[slot][entry].0,
                                                    id.clone(),
                                                    label,
                                                )
                                                .clicked()
                                            {
                                                picked = true;
                                            }
                                        }
                                    });
                                if picked {
                                    self.esc_fetch_capability_entry(slot, entry);
                                }
                                ui.checkbox(&mut self.esc_fallback_free[slot][entry], "free");
                            }
                            if ui.button(t.fetch_models_btn).clicked() {
                                self.esc_fetch_models_entry(slot, entry);
                            }
                            if ui
                                .add_enabled(
                                    !self.esc_fallbacks[slot][entry].0.trim().is_empty(),
                                    egui::Button::new("Test Model"),
                                )
                                .clicked()
                            {
                                self.esc_test_entry(slot, entry);
                            }
                            if ui.button(t.esc_run_battery).clicked() {
                                self.esc_run_battery_entry(slot, entry);
                            }
                            if !self.esc_fallbacks[slot][entry].0.trim().is_empty()
                                && ui.button("Clear").clicked()
                            {
                                self.esc_fallbacks[slot][entry].0.clear();
                                self.esc_fallback_fetched[slot][entry].clear();
                                self.esc_fallback_fetch_pressed[slot][entry] = false;
                                self.esc_fallback_fetch_errs[slot][entry] = None;
                                self.esc_fallback_tests[slot][entry] = None;
                                self.esc_fallback_batteries[slot][entry] = None;
                            }
                            if ui.button("\u{2191}").clicked() && entry > 0 {
                                self.esc_fallbacks[slot].swap(entry, entry - 1);
                                self.esc_fallback_key_inputs[slot].swap(entry, entry - 1);
                                self.esc_fallback_key_set[slot].swap(entry, entry - 1);
                                self.esc_fallback_fetched[slot].swap(entry, entry - 1);
                                self.esc_fallback_fetch_errs[slot].swap(entry, entry - 1);
                                self.esc_fallback_fetch_pressed[slot].swap(entry, entry - 1);
                                self.esc_fallback_free[slot].swap(entry, entry - 1);
                                self.esc_fallback_custom[slot].swap(entry, entry - 1);
                                self.esc_fallback_tests[slot].swap(entry, entry - 1);
                                self.esc_fallback_batteries[slot].swap(entry, entry - 1);
                            }
                            if ui.button("\u{2193}").clicked()
                                && entry + 1 < self.esc_fallbacks[slot].len()
                            {
                                self.esc_fallbacks[slot].swap(entry, entry + 1);
                                self.esc_fallback_key_inputs[slot].swap(entry, entry + 1);
                                self.esc_fallback_key_set[slot].swap(entry, entry + 1);
                                self.esc_fallback_fetched[slot].swap(entry, entry + 1);
                                self.esc_fallback_fetch_errs[slot].swap(entry, entry + 1);
                                self.esc_fallback_fetch_pressed[slot].swap(entry, entry + 1);
                                self.esc_fallback_free[slot].swap(entry, entry + 1);
                                self.esc_fallback_custom[slot].swap(entry, entry + 1);
                                self.esc_fallback_tests[slot].swap(entry, entry + 1);
                                self.esc_fallback_batteries[slot].swap(entry, entry + 1);
                            }
                            if ui.button(t.esc_remove_fallback).clicked() {
                                remove_entry = Some(entry);
                            }
                        });
                        {
                            let base = self.gui_entry_base(slot, entry);
                            let cap =
                                crate::escalation::get_capability_cached_base(
                                    &base,
                                    &self.esc_fallbacks[slot][entry].0,
                                );
                            if model_status_block(
                                ui,
                                esc_kind(slot),
                                entry + 1,
                                &self.esc_fallbacks[slot][entry].0.clone(),
                                cap.as_ref(),
                                self.esc_fallback_batteries[slot][entry].as_ref(),
                            ) {
                                self.esc_battery_view = Some((slot, Some(entry)));
                            }
                        }
                        ui.checkbox(
                            &mut self.esc_fallback_custom[slot][entry],
                            t.esc_custom_toggle,
                        );
                        ui.horizontal(|ui| {
                            ui.label(t.esc_endpoint_label);
                            ui.add_enabled(
                                self.esc_fallback_custom[slot][entry],
                                egui::TextEdit::singleline(
                                    &mut self.esc_fallbacks[slot][entry].1,
                                )
                                .desired_width(300.0),
                            );
                        });
                        ui.horizontal(|ui| {
                            ui.label(t.esc_slot_key_label);
                            ui.add_enabled(
                                self.esc_fallback_custom[slot][entry],
                                egui::TextEdit::singleline(
                                    &mut self.esc_fallback_key_inputs[slot][entry],
                                )
                                .password(true)
                                .desired_width(200.0),
                            );
                            if self.esc_fallback_key_set[slot][entry]
                                && ui
                                    .add_enabled(
                                        self.esc_fallback_custom[slot][entry],
                                        egui::Button::new(t.esc_key_clear),
                                    )
                                    .clicked()
                            {
                                crate::escalation::cred_delete_named(
                                    &crate::escalation::entry_cred_target(
                                        esc_kind(slot),
                                        entry + 1,
                                    ),
                                );
                                self.esc_fallback_key_set[slot][entry] = false;
                            }
                        });
                        if let Some(err) = self
                            .esc_fallback_fetch_errs[slot]
                            .get(entry)
                            .cloned()
                            .flatten()
                        {
                            let resp = ui.label(format!(
                                "FAILED \u{2014} {}",
                                plain_fail_reason(&err)
                            ));
                            resp.on_hover_text(err);
                        }
                        if let Some(Some(r)) = self.esc_fallback_tests[slot].get(entry) {
                            if r.ok {
                                let suffix = r
                                    .answered_model
                                    .clone()
                                    .or_else(|| r.vector_dim.map(|d| format!("dim {d}")))
                                    .map(|m| format!(" ({m})"))
                                    .unwrap_or_default();
                                ui.label(format!("OK {} ms{suffix}", r.latency_ms));
                            } else {
                                let err_text = r.error.clone().unwrap_or_default();
                                let resp = ui.label(format!(
                                    "FAILED \u{2014} {}",
                                    plain_fail_reason(&err_text)
                                ));
                                if !err_text.is_empty() {
                                    resp.on_hover_text(err_text);
                                }
                            }
                        }
                    }
                    if let Some(entry) = remove_entry {
                        self.esc_fallbacks[slot].remove(entry);
                        self.esc_fallback_key_inputs[slot].remove(entry);
                        self.esc_fallback_key_set[slot].remove(entry);
                        self.esc_fallback_fetched[slot].remove(entry);
                        self.esc_fallback_fetch_errs[slot].remove(entry);
                        self.esc_fallback_fetch_pressed[slot].remove(entry);
                        self.esc_fallback_free[slot].remove(entry);
                        self.esc_fallback_custom[slot].remove(entry);
                        self.esc_fallback_tests[slot].remove(entry);
                        self.esc_fallback_batteries[slot].remove(entry);
                    }
                    if ui.button(t.esc_add_fallback).clicked() {
                        self.esc_fallbacks[slot].push((String::new(), String::new()));
                        self.esc_fallback_key_inputs[slot].push(String::new());
                        self.esc_fallback_key_set[slot].push(false);
                        self.esc_fallback_fetched[slot].push(Vec::new());
                        self.esc_fallback_fetch_errs[slot].push(None);
                        self.esc_fallback_fetch_pressed[slot].push(false);
                        self.esc_fallback_free[slot].push(false);
                        self.esc_fallback_custom[slot].push(false);
                        self.esc_fallback_tests[slot].push(None);
                        self.esc_fallback_batteries[slot].push(None);
                    }
                    if slot == 3 {
                        ui.label(t.esc_recall_note);
                        if ui.button("Delete Recall Index").clicked() {
                            let removed = crate::recall::delete_index();
                            self.saved_note = format!(
                                "Recall index deleted ({removed} entries). The audit log is untouched; the index rebuilds from it on the next recall."
                            );
                        }
                    }
                    });
                }

                ui.add_space(10.0);
                ui.group(|ui| {
                ui.heading(t.browser_heading);
                ui.checkbox(&mut self.browser_enabled, t.browser_enable);
                ui.horizontal(|ui| {
                    ui.label(t.browser_port_label);
                    ui.add(
                        egui::TextEdit::singleline(&mut self.browser_port)
                            .desired_width(80.0),
                    );
                });
                ui.label(t.browser_policy_heading);
                for row in &mut self.browser_policies {
                    ui.horizontal(|ui| {
                        let name = if row.profile_dir.is_empty() {
                            row.browser.clone()
                        } else {
                            format!("{} — {}", row.browser, row.profile_dir)
                        };
                        let label = if row.running {
                            name
                        } else {
                            format!("{name} ({})", t.browser_not_running)
                        };
                        ui.label(label);
                        for m in [
                            crate::config::BrowserPolicyMode::GuiOnly,
                            crate::config::BrowserPolicyMode::Attach,
                            crate::config::BrowserPolicyMode::CdpPreferred,
                        ] {
                            ui.radio_value(&mut row.mode, m, m.as_str());
                        }
                    });
                }
                ui.label(t.browser_note);
                });

                ui.add_space(10.0);
                ui.group(|ui| {
                ui.heading(t.overlay_heading);
                ui.checkbox(&mut self.overlay_enabled, t.overlay_enable);
                ui.checkbox(&mut self.operating_popup_enabled, t.operating_popup);
                ui.checkbox(&mut self.preview_enabled, t.preview_enable);
            ui.horizontal(|ui| {
                ui.label("Preview timeout (s, 0 = never)");
                ui.add(egui::DragValue::new(&mut self.preview_timeout_s).range(0..=600));
            });
            ui.label(t.handoff_prompt_label);
            egui::ComboBox::from_id_salt("handoff-prompt")
                .selected_text(self.handoff_prompt.clone())
                .show_ui(ui, |ui| {
                    for v in ["auto", "off"] {
                        ui.selectable_value(&mut self.handoff_prompt, v.to_string(), v);
                    }
                });
            ui.horizontal(|ui| {
                ui.label(t.handoff_idle_label);
                ui.add(egui::DragValue::new(&mut self.handoff_idle_threshold_s).range(0..=3600));
            });
            ui.horizontal(|ui| {
                ui.label(t.handoff_timeout_label);
                ui.add(egui::DragValue::new(&mut self.handoff_timeout_s).range(1..=600));
            });
            ui.horizontal(|ui| {
                ui.label(t.handoff_cooldown_label);
                ui.add(egui::DragValue::new(&mut self.handoff_cooldown_s).range(0..=86400));
            });
            ui.checkbox(&mut self.input_hint_banner, t.input_hint_banner);
            egui::ComboBox::from_id_salt("overlay-mode")
                .selected_text(self.overlay_mode.clone())
                .show_ui(ui, |ui| {
                    for v in ["input_only", "always", "off"] {
                        ui.selectable_value(&mut self.overlay_mode, v.to_string(), v);
                    }
                });
                });
            });

        });
    }
}
