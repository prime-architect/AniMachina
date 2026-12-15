//! The settings window (`animachina settings`): an egui form over
//! `%LOCALAPPDATA%\AniMachina\config.toml`. The resident process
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
    tab_general: &'static str,
    tab_profiles: &'static str,
    tab_control: &'static str,
    tab_overlay: &'static str,
    tab_cloud: &'static str,
    tab_privacy: &'static str,
    tab_advanced: &'static str,
    advanced_conn_heading: &'static str,
    advanced_conn_note: &'static str,
    timing_heading: &'static str,
    model_slots_heading: &'static str,
    limits_cache_heading: &'static str,
    storage_limits_heading: &'static str,
    protected_paths_heading: &'static str,
    wiz_step1: &'static str,
    wiz_step2: &'static str,
    wiz_step3: &'static str,
    wiz_step4: &'static str,
    wiz_step5: &'static str,
    wiz_step6: &'static str,
    wiz_step7: &'static str,
    path_loopback: &'static str,
    path_lan: &'static str,
    path_mesh: &'static str,
    path_auto_note: &'static str,
    net_detected: &'static str,
    net_not_detected: &'static str,
    net_get: &'static str,
    net_redetect: &'static str,
    net_canonical: &'static str,
    oauth_only_label: &'static str,
    client_waiting: &'static str,
    client_connected: &'static str,
    client_oauth_note: &'static str,
    autostart_label: &'static str,
    autostart_note: &'static str,
    cloud_wiz_note: &'static str,
    cloud_suggest_btn: &'static str,
    cloud_open_tab: &'static str,
    golive_btn: &'static str,
    golive_note: &'static str,
    serving_label: &'static str,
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
    window_title: "AniMachina 設定",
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
    tokens_heading: "接続済みクライアント",
    tokens_note: "各トークンに上限プロファイルを付けられます（上のサーバープロファイルが全トークンの上限です）。保存されるのはハッシュのみで、値は発行時に一度だけ表示されます。再起動なしで反映されます。",
    token_name_label: "名前:",
    token_issue: "トークンを発行",
    token_revoke: "取り消し",
    token_none: "（未発行）",
    token_shown_once: "今すぐコピーしてください。一度だけ表示されます:",
    token_copy: "コピー",
    token_use_allow: "guided: 上の許可リストをこのトークンに保存",
    esc_heading: "クラウドモデル支援（任意）",
    esc_enable: "クラウドモデル支援を有効化（既定はオフ）",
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
    server_bind_note: "Host may be 127.0.0.1, a Tailscale 100.x address, or 0.0.0.0 (all interfaces; bearer token still required outside loopback-only). Bind changes apply automatically when you save.",
    overlay_heading: "オーバーレイ",
    overlay_enable: "操作中オーバーレイ（発光フレームのみ）を表示する",
    operating_popup: "タスク実行中に動作ポップアップを表示",
    preview_enable: "操作アクティビティ表示を表示する（手順と効果・右上）",
    handoff_prompt_label: "ユーザーが操作中のときのハンドオフ確認:",
    handoff_idle_label: "ハンドオフのアイドル判定 (秒):",
    handoff_timeout_label: "ハンドオフのタイムアウト (秒):",
    handoff_cooldown_label: "ハンドオフのクールダウン (秒):",
    tab_general: "セットアップと接続",
    tab_profiles: "プロファイルとアクセス",
    tab_control: "制御とプレゼンス",
    tab_overlay: "オーバーレイとフィードバック",
    tab_cloud: "クラウドモデル",
    tab_privacy: "プライバシーと監査",
    tab_advanced: "詳細設定",
    advanced_conn_heading: "高度な接続オプション",
    advanced_conn_note: "このPCのみ／端末から到達可能の切り替えと手動アドレス上書き。PC上のクライアント自身が接続する場合やネットワークが特殊な場合以外は変更不要です。",
    timing_heading: "タイミング",
    model_slots_heading: "モデルスロット",
    limits_cache_heading: "制限とキャッシュ",
    storage_limits_heading: "ストレージ上限",
    protected_paths_heading: "保護パス",
    wiz_step1: "1. 権限プロファイル",
    wiz_step2: "2. クライアントの到達方法",
    wiz_step3: "3. サーバートークン",
    wiz_step4: "4. クラウドモデル（任意）",
    wiz_step5: "5. 公開開始",
    wiz_step6: "6. 最初のクライアント接続",
    wiz_step7: "7. サインイン時に起動（任意）",
    path_loopback: "このPCのみ（ループバック）",
    path_lan: "ローカルネットワーク（LAN）",
    path_mesh: "メッシュVPN",
    path_auto_note: "従来の自動検出アドレスです。ここで管理するには上のパスを選んでください。",
    net_detected: "検出結果",
    net_not_detected: "未検出",
    net_get: "入手",
    net_redetect: "再検出",
    net_canonical: "クライアントURL:",
    oauth_only_label: "OAuth専用：トークン認証を無効化（クライアントはOAuthでサインイン）",
    client_waiting: "最初のクライアント接続を待っています…",
    client_connected: "接続済みクライアント:",
    client_oauth_note: "クライアントに上記URLのMCPサーバーを追加します。ブラウザでAniMachinaの承認ページが開くので承認してください。以後は自動でサインインします。トークン代替：同じURLに Authorization: Bearer <token> ヘッダー。",
    autostart_label: "サインイン時にAniMachinaを起動",
    autostart_note: "アプリ内からAniMachinaのログオンタスクを登録します。既定はオフ、オフにするとタスクを削除します。",
    cloud_wiz_note: "任意（なくてもセットアップは進みます）。OpenRouterキー1つでスロットごと（ビジョン、スクリーン判断、テキスト判断、埋め込み）のモデルを提案し検証します。プロバイダー別キーとスロット別カスタムエンドポイントはクラウドモデルタブで設定します。",
    cloud_suggest_btn: "OpenRouterモデルを取得して提案",
    cloud_open_tab: "クラウドモデルタブを開く",
    golive_btn: "サーバーを開始",
    golive_note: "開始ボタンを押すまでサーバーはループバックのみにバインドします。必要なもの：プロファイル（ステップ1）と、トークンまたはOAuth専用選択（ステップ3）。",
    serving_label: "公開を許可（開始済み）",
    input_hint_banner: "Hint banner while animachina uses mouse & keyboard",
    save: "保存",
    close: "閉じる",
    saved_ok: "保存しました。数秒で常駐プロセスに自動反映されます。",
    saved_err_prefix: "保存に失敗しました: ",
};

const EN: Txt = Txt {
    window_title: "AniMachina Settings",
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
    tokens_heading: "Connected clients",
    tokens_note: "Extra tokens, each capped at its own profile (the server profile above still caps every token). Only a hash is stored; the value is shown once when issued. Changes apply without a restart.",
    token_name_label: "Name:",
    token_issue: "Issue Token",
    token_revoke: "Revoke",
    token_none: "(none issued)",
    token_shown_once: "Copy it now - shown once only:",
    token_copy: "Copy",
    token_use_allow: "Guided: snapshot the allowlist above into this token",
    esc_heading: "Cloud model assist (optional)",
    esc_enable: "Enable cloud model assist (default off)",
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
    server_bind_note: "Host may be 127.0.0.1, a Tailscale 100.x address, or 0.0.0.0 (all interfaces; bearer token still required outside loopback-only). Bind changes apply automatically when you save.",
    overlay_heading: "Overlay",
    overlay_enable: "Show the operation overlay (glow frame)",
    operating_popup: "Operating popup while a task runs",
    input_hint_banner: "Hint banner while animachina uses mouse & keyboard",
    tab_general: "Setup & Connection",
    tab_profiles: "Profiles & Access",
    tab_control: "Control & Presence",
    tab_overlay: "Overlay & Feedback",
    tab_cloud: "Cloud Models",
    tab_privacy: "Privacy & Audit",
    tab_advanced: "Advanced",
    advanced_conn_heading: "Advanced connection options",
    advanced_conn_note: "This PC only vs. reachable from your devices, and manual address overrides. Leave alone unless a client on this PC itself must connect, or your network is unusual.",
    timing_heading: "Timing",
    model_slots_heading: "Model slots",
    limits_cache_heading: "Limits & cache",
    storage_limits_heading: "Storage limits",
    protected_paths_heading: "Protected paths",
    wiz_step1: "1. Permission profile",
    wiz_step2: "2. How clients reach this PC",
    wiz_step3: "3. Server token",
    wiz_step4: "4. Cloud models (optional)",
    wiz_step5: "5. Go live",
    wiz_step6: "6. Connect your first client",
    wiz_step7: "7. Start at sign-in (optional)",
    path_loopback: "This PC only (loopback)",
    path_lan: "Local network (LAN)",
    path_mesh: "Mesh VPN",
    path_auto_note: "Legacy auto-detected address. Pick a path above to manage it here.",
    net_detected: "Detected",
    net_not_detected: "not detected",
    net_get: "Get",
    net_redetect: "Re-detect",
    net_canonical: "Client URL:",
    oauth_only_label: "OAuth-only: disable token auth (clients sign in with OAuth instead)",
    client_waiting: "Waiting for the first client to connect…",
    client_connected: "Connected client:",
    client_oauth_note: "In your client, add an MCP server with the Client URL above. It opens AniMachina's approval page in your browser — approve it, and the client signs itself in from then on. Token alternative: same URL with header Authorization: Bearer <token>.",
    autostart_label: "Start AniMachina when I sign in",
    autostart_note: "Registers the AniMachina logon task from inside the app. Default off; turning it off unregisters the task.",
    cloud_wiz_note: "Optional — setup is not blocked without it. One OpenRouter key suggests a model per slot (vision grounding, screenshot decision, text decision, embedding) and verifies each pick. Individual provider keys and custom endpoints per slot live in the Cloud Models tab.",
    cloud_suggest_btn: "Fetch OpenRouter models and suggest picks",
    cloud_open_tab: "Open Cloud Models tab",
    golive_btn: "Start serving",
    golive_note: "Until you press Start serving, the server binds loopback only. It needs: a profile (step 1), a token or the OAuth-only choice (step 3).",
    serving_label: "Serving enabled (Start serving pressed)",
    handoff_prompt_label: "Handoff prompt when user is active:",
    handoff_idle_label: "Handoff idle threshold (s):",
    handoff_timeout_label: "Handoff timeout (s):",
    handoff_cooldown_label: "Handoff cooldown (s):",
    preview_enable: "Show the live operation activity display (steps and effects, top-right)",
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
            .with_inner_size([1020.0, 780.0])
            .with_min_inner_size([780.0, 600.0])
            .with_title(txt().window_title),
        ..Default::default()
    };
    eframe::run_native(
        "animachina settings",
        options,
        Box::new(|cc| {
            install_fonts(&cc.egui_ctx);
            install_theme(&cc.egui_ctx);
            Ok(Box::new(SettingsApp::load()))
        }),
    )?;
    Ok(())
}

/// Design theme from the approved mockups (2026-12-14): dark glass
/// surfaces, one calm blue accent, rounded corners, larger type and
/// generous spacing. Applied once at startup next to install_fonts;
/// widget behaviour is unchanged.
fn install_theme(ctx: &egui::Context) {
    let panel = egui::Color32::from_rgb(22, 30, 40);
    let card = egui::Color32::from_rgb(26, 34, 45);
    let field = egui::Color32::from_rgb(13, 18, 24);
    let stroke = egui::Color32::from_rgb(52, 64, 80);
    let accent = egui::Color32::from_rgb(74, 158, 255);
    let text = egui::Color32::from_rgb(233, 238, 243);

    let mut visuals = egui::Visuals::dark();
    visuals.window_fill = panel;
    visuals.panel_fill = panel;
    visuals.faint_bg_color = card;
    visuals.extreme_bg_color = field;
    visuals.code_bg_color = card;
    visuals.window_corner_radius = egui::CornerRadius::same(14);
    visuals.window_stroke = egui::Stroke::new(1.0f32, stroke);
    visuals.menu_corner_radius = egui::CornerRadius::same(10);

    let w = &mut visuals.widgets;
    w.noninteractive.bg_fill = card;
    w.noninteractive.weak_bg_fill = card;
    w.noninteractive.bg_stroke = egui::Stroke::new(1.0f32, stroke);
    w.noninteractive.corner_radius = egui::CornerRadius::same(12);
    w.noninteractive.fg_stroke = egui::Stroke::new(1.0f32, text);
    w.inactive.bg_fill = egui::Color32::from_rgb(28, 36, 47);
    w.inactive.weak_bg_fill = egui::Color32::from_rgb(35, 44, 57);
    w.inactive.bg_stroke = egui::Stroke::new(1.0f32, stroke);
    w.inactive.corner_radius = egui::CornerRadius::same(9);
    w.inactive.fg_stroke = egui::Stroke::new(1.0f32, text);
    w.hovered.bg_fill = egui::Color32::from_rgb(38, 48, 61);
    w.hovered.weak_bg_fill = egui::Color32::from_rgb(46, 58, 73);
    w.hovered.bg_stroke = egui::Stroke::new(1.0f32, egui::Color32::from_rgb(70, 86, 104));
    w.hovered.corner_radius = egui::CornerRadius::same(9);
    w.hovered.fg_stroke = egui::Stroke::new(1.0f32, text);
    w.active.bg_fill = accent;
    w.active.weak_bg_fill = accent;
    w.active.bg_stroke = egui::Stroke::new(1.0f32, accent);
    w.active.corner_radius = egui::CornerRadius::same(9);
    w.active.fg_stroke = egui::Stroke::new(1.0f32, egui::Color32::WHITE);
    w.open.bg_fill = card;
    w.open.weak_bg_fill = card;
    w.open.bg_stroke = egui::Stroke::new(1.0f32, stroke);
    w.open.corner_radius = egui::CornerRadius::same(9);
    w.open.fg_stroke = egui::Stroke::new(1.0f32, text);

    visuals.selection.bg_fill = egui::Color32::from_rgb(35, 74, 125);
    visuals.selection.stroke = egui::Stroke::new(1.0f32, text);
    visuals.hyperlink_color = accent;
    ctx.set_visuals(visuals);

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = egui::vec2(10.0, 10.0);
    style.spacing.button_padding = egui::vec2(12.0, 7.0);
    style.spacing.window_margin = egui::Margin::same(14);
    style.spacing.menu_margin = egui::Margin::same(10);
    style.spacing.indent = 18.0;
    let prop = egui::FontFamily::Proportional;
    style.text_styles.insert(
        egui::TextStyle::Heading,
        egui::FontId::new(30.0, prop.clone()),
    );
    style.text_styles.insert(
        egui::TextStyle::Body,
        egui::FontId::new(15.0, prop.clone()),
    );
    style.text_styles.insert(
        egui::TextStyle::Button,
        egui::FontId::new(15.0, prop.clone()),
    );
    style.text_styles.insert(
        egui::TextStyle::Small,
        egui::FontId::new(13.0, prop),
    );
    style.text_styles.insert(
        egui::TextStyle::Monospace,
        egui::FontId::new(13.5, egui::FontFamily::Monospace),
    );
    ctx.set_style(style);
}

/// Pill toggle switch in the mockup design, drawn with the painter.
/// Behaviour matches a checkbox: a click toggles the value.
fn toggle_switch(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let (rect, mut response) =
        ui.allocate_exact_size(egui::vec2(50.0, 28.0), egui::Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    let how_on = ui.ctx().animate_bool(response.id, *on);
    let radius = 0.5 * rect.height();
    let bg = if *on {
        egui::Color32::from_rgb(74, 158, 255)
    } else if ui.is_enabled() {
        egui::Color32::from_rgb(52, 64, 78)
    } else {
        egui::Color32::from_rgb(35, 43, 53)
    };
    ui.painter().rect_filled(rect, radius, bg);
    let circle_x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
    ui.painter().circle_filled(
        egui::pos2(circle_x, rect.center().y),
        0.82 * radius,
        egui::Color32::WHITE,
    );
    response
}

/// Mockup pass (2026-12-15): layout helpers that move the settings
/// window from themed stock widgets to the approved render's design —
/// bare sections with hairline-divided rows, capsule steppers, a
/// full-width slider block, and a light tooltip card.

/// A settings section without the stock group box: just padding.
/// Rows carry the structure, as in the mockup.
fn bare_section<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    egui::Frame::new()
        .inner_margin(egui::Margin {
            left: 4,
            right: 4,
            top: 12,
            bottom: 12,
        })
        .show(ui, add)
        .inner
}

/// Small muted caps-style heading for a section's sub-groups.
fn subheader(ui: &mut egui::Ui, text: &str) -> egui::Response {
    let r = ui.label(
        egui::RichText::new(text)
            .size(13.0)
            .strong()
            .color(egui::Color32::from_rgb(148, 168, 188)),
    );
    ui.add_space(6.0);
    r
}

/// Collapsed-by-default group in the mockup voice: a muted
/// subheader-style title with a disclosure arrow, optional
/// one-line explainer, and the grouped rows beneath.
fn collapsible_section<R>(
    ui: &mut egui::Ui,
    title: &str,
    note: Option<&str>,
    add: impl FnOnce(&mut egui::Ui) -> R,
) -> Option<R> {
    let header = egui::RichText::new(title)
        .size(13.0)
        .strong()
        .color(egui::Color32::from_rgb(148, 168, 188));
    let out = egui::CollapsingHeader::new(header)
        .default_open(false)
        .show(ui, |ui| {
            if let Some(note) = note {
                ui.label(egui::RichText::new(note).size(13.5).weak());
                ui.add_space(4.0);
            }
            add(ui)
        });
    ui.add_space(4.0);
    out.body_returned
}

/// A boolean setting rendered as toggle + label on one line
/// (for option lists that used to be plain checkboxes).
fn check_toggle_row(ui: &mut egui::Ui, value: &mut bool, label: &str, tip_id: &str) {
    ui.horizontal(|ui| {
        let r = toggle_switch(ui, value);
        ui.label(label);
        with_tip(r, tip_id);
    });
}

/// Full-width slider setting in the mockup's style: label and
/// description on top, the slider below with a blue value pill.
/// Hand-drawn slider in the mockup's style: a thin track with a
/// blue filled portion and a large round blue knob. egui's stock
/// slider cannot be styled into this shape.
fn mockup_slider(ui: &mut egui::Ui, value: &mut u64, min: u64, max: u64) -> egui::Response {
    let w = ui.available_width();
    let (rect, resp) = ui.allocate_exact_size(egui::vec2(w, 26.0), egui::Sense::click_and_drag());
    if let Some(p) = resp.interact_pointer_pos() {
        if resp.dragged() || resp.clicked() {
            let f = ((p.x - rect.left()) / rect.width()).clamp(0.0, 1.0);
            let nv = min + ((max - min) as f32 * f).round() as u64;
            if nv != *value {
                *value = nv;
            }
        }
    }
    let frac = ((*value - min) as f32 / (max - min).max(1) as f32).clamp(0.0, 1.0);
    let cy = rect.center().y;
    let kx = rect.left() + frac * rect.width();
    let painter = ui.painter();
    painter.line_segment(
        [egui::pos2(rect.left(), cy), egui::pos2(rect.right(), cy)],
        egui::Stroke::new(3.0f32, egui::Color32::from_rgb(52, 64, 80)),
    );
    painter.line_segment(
        [egui::pos2(rect.left(), cy), egui::pos2(kx, cy)],
        egui::Stroke::new(3.0f32, egui::Color32::from_rgb(59, 130, 246)),
    );
    painter.circle_filled(egui::pos2(kx, cy), 10.0, egui::Color32::from_rgb(59, 130, 246));
    painter.circle_stroke(
        egui::pos2(kx, cy),
        10.0,
        egui::Stroke::new(2.0f32, egui::Color32::from_rgba_premultiplied(255, 255, 255, 60)),
    );
    resp
}

fn slider_block_row(ui: &mut egui::Ui, id: &str, value: &mut u64, min: u64, max: u64, unit: &str) {
    let m = meta_of(id);
    ui.label(egui::RichText::new(meta_label(m)).size(16.5).strong());
    ui.label(egui::RichText::new(meta_desc(m)).size(14.0).weak());
    ui.add_space(6.0);
    ui.horizontal(|ui| {
        let w = (ui.available_width() - 78.0).max(120.0);
        ui.allocate_ui_with_layout(
            egui::vec2(w, 26.0),
            egui::Layout::left_to_right(egui::Align::Center),
            |ui| with_tip(mockup_slider(ui, value, min, max), id),
        );
        egui::Frame::new()
            .fill(egui::Color32::from_rgb(59, 130, 246))
            .corner_radius(11.0)
            .inner_margin(egui::Margin::symmetric(10, 3))
            .show(ui, |ui| {
                ui.label(
                    egui::RichText::new(format!("{}{}", *value, unit))
                        .strong()
                        .color(egui::Color32::WHITE),
                );
            });
    });
    ui.add_space(7.0);
    ui.separator();
    ui.add_space(7.0);
}

/// One-line description under each section title, in the mockup's
/// voice. Japanese follows the UI language like the rest of the app.
fn section_subtitle(tab: SettingsTab) -> &'static str {
    match (tab, is_ja()) {
        (SettingsTab::General, false) => {
            "Set up how clients reach this PC, connect, and stay connected."
        }
        (SettingsTab::General, true) => "クライアントの到達方法と接続方法を設定します。",
        (SettingsTab::Profiles, false) => {
            "Choose what animachina may do, and which apps it may touch."
        }
        (SettingsTab::Profiles, true) => {
            "animachina に許可する操作と、触れてよいアプリを選びます。"
        }
        (SettingsTab::Control, false) => {
            "Manage how animachina requests and maintains control during operations."
        }
        (SettingsTab::Control, true) => "操作中の制御の要求と維持の方法を管理します。",
        (SettingsTab::Overlay, false) => {
            "The glow, banner, and activity display that show AniMachina at work."
        }
        (SettingsTab::Overlay, true) => {
            "AniMachina の動作を示すグロー、バナー、アクティビティ表示。"
        }
        (SettingsTab::Cloud, false) => {
            "Optional cloud models that help with hard screen elements."
        }
        (SettingsTab::Cloud, true) => "難しい画面要素を助ける任意のクラウドモデル。",
        (SettingsTab::Privacy, false) => "What animachina records, and how long it keeps it.",
        (SettingsTab::Privacy, true) => "animachina が記録する内容と、その保持期間。",
        (SettingsTab::Advanced, false) => "File roots, input methods, and transfer tuning.",
        (SettingsTab::Advanced, true) => "ファイルルート、入力方式、転送の調整。",
    }
}

/// egui's bundled fonts have no Japanese glyphs; load Yu Gothic
/// (or another Japanese system font) from the Windows fonts folder.
/// On a system without any of them the bundled fonts stay in
/// effect, which is fine for the English UI.
fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    let mut any = false;
    // Segoe UI carries the Latin UI (the mockup's typeface); the
    // Japanese system font stays in the family as glyph fallback.
    if let Ok(bytes) = std::fs::read("C:\\Windows\\Fonts\\segoeui.ttf") {
        fonts.font_data.insert(
            "segoe".to_owned(),
            std::sync::Arc::new(egui::FontData::from_owned(bytes)),
        );
        fonts
            .families
            .entry(egui::FontFamily::Proportional)
            .or_default()
            .insert(0, "segoe".to_owned());
        any = true;
    }
    let candidates = [
        "C:\\Windows\\Fonts\\YuGothM.ttc",
        "C:\\Windows\\Fonts\\YuGothB.ttc",
        "C:\\Windows\\Fonts\\msgothic.ttc",
        "C:\\Windows\\Fonts\\meiryo.ttc",
    ];
    for path in candidates {
        if let Ok(bytes) = std::fs::read(path) {
            fonts.font_data.insert(
                "jp".to_owned(),
                std::sync::Arc::new(egui::FontData::from_owned(bytes)),
            );
            fonts
                .families
                .entry(egui::FontFamily::Proportional)
                .or_default()
                .push("jp".to_owned());
            fonts
                .families
                .entry(egui::FontFamily::Monospace)
                .or_default()
                .push("jp".to_owned());
            any = true;
            break;
        }
    }
    if any {
        ctx.set_fonts(fonts);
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

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum SettingsTab {
    General,
    Profiles,
    Control,
    Overlay,
    Cloud,
    Privacy,
    Advanced,
}

impl SettingsTab {
    fn title(self, t: &Txt) -> &'static str {
        match self {
            SettingsTab::General => t.tab_general,
            SettingsTab::Profiles => t.tab_profiles,
            SettingsTab::Control => t.tab_control,
            SettingsTab::Overlay => t.tab_overlay,
            SettingsTab::Cloud => t.tab_cloud,
            SettingsTab::Privacy => t.tab_privacy,
            SettingsTab::Advanced => t.tab_advanced,
        }
    }
}

struct SectionDef {
    tab: SettingsTab,
    icon: &'static str,
}

/// Settings sections registry: the one place tab order and
/// icons are defined. Rendering dispatch lives in update().
const SECTIONS: &[SectionDef] = &[
    SectionDef { tab: SettingsTab::General, icon: "⚙" },
    SectionDef { tab: SettingsTab::Profiles, icon: "☺" },
    SectionDef { tab: SettingsTab::Control, icon: "◎" },
    SectionDef { tab: SettingsTab::Overlay, icon: "☰" },
    SectionDef { tab: SettingsTab::Cloud, icon: "☁" },
    SectionDef { tab: SettingsTab::Privacy, icon: "⚑" },
    SectionDef { tab: SettingsTab::Advanced, icon: "⚒" },
];

struct SettingMeta {
    id: &'static str,
    tab: SettingsTab,
    label_en: &'static str,
    label_ja: &'static str,
    desc_en: &'static str,
    desc_ja: &'static str,
    tip_en: &'static str,
    tip_ja: &'static str,
}

/// Every inventoried setting with its label, description,
/// and tooltip. A setting without an entry here cannot be
/// registered; the registry test fails if any id lacks text.
const SETTING_META: &[SettingMeta] = &[
    SettingMeta { id: "auth_token", tab: SettingsTab::General, label_en: "Auth token", label_ja: "認証トークン", desc_en: "Bearer token required by clients.", desc_ja: "クライアントが必要とするBearerトークン。", tip_en: "Empty means anyone on the network can connect. Set a long random token before exposing the server beyond loopback.", tip_ja: "空にするとネットワーク上の誰でも接続できます。ループバック以外に公開する前に長くランダムなトークンを設定してください。" },
    SettingMeta { id: "loopback_only", tab: SettingsTab::General, label_en: "Loopback only", label_ja: "ループバックのみ", desc_en: "Bind only 127.0.0.1 and ::1.", desc_ja: "127.0.0.1と::1のみにバインドします。", tip_en: "Loopback listeners stay on this machine. Tailscale clients cannot connect while this is on.", tip_ja: "ループバックリスナーはこのPC上に留まります。有効時はTailscaleクライアントから接続できません。" },
    SettingMeta { id: "serve_loopback", tab: SettingsTab::General, label_en: "Also serve loopback", label_ja: "ループバックも提供", desc_en: "Serve loopback in addition to the tailnet bind.", desc_ja: "テールネットに加えてループバックでも提供します。", tip_en: "Keeps local tools working while loopback_only is for loopback-only setups. Improvements apply on save and restart.", tip_ja: "loopback_only利用時を除き、ローカルツールを動作させ続けます。保存と再起動で適用されます。" },
    SettingMeta { id: "server_host", tab: SettingsTab::General, label_en: "Server host", label_ja: "サーバーホスト", desc_en: "Explicit bind address override.", desc_ja: "バインド先アドレスの明示的な上書き。", tip_en: "Leave empty to derive the bind from Tailscale or the primary address. A wrong value prevents the server from listening.", tip_ja: "空欄ではTailscaleまたはプライマリアドレスから導出します。誤った値だとサーバーが待ち受けできません。" },
    SettingMeta { id: "server_port", tab: SettingsTab::General, label_en: "Server port", label_ja: "サーバーポート", desc_en: "TCP port for MCP clients.", desc_ja: "MCPクライアント用のTCPポート。", tip_en: "Port 18081 is the default. Clients configured for another port will stop connecting after a change here.", tip_ja: "既定は18081です。変更すると別ポート向けのクライアントは接続できなくなります。" },
    SettingMeta { id: "server_public_url", tab: SettingsTab::General, label_en: "Public URL", label_ja: "公開URL", desc_en: "Public base URL for OAuth issuer discovery.", desc_ja: "OAuth発行者検出用の公開ベースURL。", tip_en: "Used in the OAuth authorization server metadata. Use the tailnet name clients actually reach, usually without a trailing slash.", tip_ja: "OAuth認可サーバーメタデータに使われます。クライアントが到達するテールネット名を通常は末尾スラッシュなしで指定します。" },
    SettingMeta { id: "refs_allow_re_resolve", tab: SettingsTab::Advanced, label_en: "Re-resolve allowlisted refs", label_ja: "許可リスト参照の再解決", desc_en: "Allow allowlisted element refs to re-resolve after layout changes.", desc_ja: "許可済み要素参照の再解決をレイアウト変更後に許可します。", tip_en: "Off keeps the original snapshot when a window moves. On can follow moved windows but may target the wrong element after big layout changes.", tip_ja: "オフでは元のスナップショットを保持します。オンでは移動したウィンドウを追跡できますが、大きな配置変更後に誤った要素を対象にする場合があります。" },
    SettingMeta { id: "profile", tab: SettingsTab::Profiles, label_en: "Permission profile", label_ja: "権限プロファイル", desc_en: "How much the agent may do without asking.", desc_ja: "エージェントが確認なしに実行できる範囲。", tip_en: "Observe is read-only. Guided allows GUI work in the foreground with presence checks. Full allows everything including background input. Changes apply on save.", tip_ja: "observeは読み取り専用です。guidedはフォアグラウンドでのGUI作業とプレゼンス検査を許可します。fullはバックグラウンド入力を含むすべてを許可します。保存で適用されます。" },
    SettingMeta { id: "allow_processes", tab: SettingsTab::Profiles, label_en: "Allowed processes", label_ja: "許可プロセス", desc_en: "Processes the agent may act on under guided.", desc_ja: "guidedでエージェントが操作できるプロセス。", tip_en: "Only listed processes accept input under guided. Keep this list small; broad entries such as explorer.exe weaken the protection.", tip_ja: "guidedでは一覧のプロセスのみ入力を受け付けます。一覧は小さく保ってください。explorer.exeのような広い項目は保護を弱めます。" },
    SettingMeta { id: "scoped_tokens", tab: SettingsTab::Profiles, label_en: "Connected clients", label_ja: "接続済みクライアント", desc_en: "Short-lived per-profile tokens for connected clients.", desc_ja: "接続済みクライアント向けのプロファイル別短期トークン。", tip_en: "Connected-client tokens expire and only carry their profile. Revoke any token a client no longer needs.", tip_ja: "接続済みクライアントのトークンは期限付きでそのプロファイルだけを持ちます。不要なクライアントのトークンは取り消してください。" },
    SettingMeta { id: "browser_enabled", tab: SettingsTab::Profiles, label_en: "Browser control", label_ja: "ブラウザ制御", desc_en: "Enable CDP browser automation.", desc_ja: "CDPブラウザ自動化を有効化します。", tip_en: "Off disables the browser_* tools entirely. On requires a matching policy below for each browser profile dir.", tip_ja: "オフではbrowser_*ツールを完全に無効化します。オンでは各プロファイルディレクトリに対応するポリシーが必要です。" },
    SettingMeta { id: "browser_port", tab: SettingsTab::Profiles, label_en: "Browser CDP port", label_ja: "ブラウザCDPポート", desc_en: "DevTools port browsers listen on.", desc_ja: "ブラウザが待受するDevToolsポート。", tip_en: "9222 is the usual Chrome remote debugging port. It must match the port the browser was launched with.", tip_ja: "9222が通常のChromeリモートデバッグ用ポートです。ブラウザの起動時ポートと一致させる必要があります。" },
    SettingMeta { id: "browser_policies", tab: SettingsTab::Profiles, label_en: "Browser policies", label_ja: "ブラウザポリシー", desc_en: "Per-browser permission modes.", desc_ja: "ブラウザごとの権限モード。", tip_en: "Blocked profiles refuse all browser tools. Read-only allows inspection only. Interactive allows full control of that browser profile.", tip_ja: "blockedプロファイルはすべてのブラウザツールを拒否します。read-onlyは検査のみです。interactiveはそのプロファイルの完全制御を許可します。" },
    SettingMeta { id: "protected_tier1_hard_deny", tab: SettingsTab::Profiles, label_en: "Tier 1 hard deny", label_ja: "Tier 1完全拒否", desc_en: "Hard-deny tier 1 protected paths.", desc_ja: "Tier 1保護パスを完全に拒否します。", tip_en: "Tier 1 paths stay unreachable even for file tools. Keep this on unless a trusted workflow needs those paths.", tip_ja: "Tier 1パスはファイルツールからも到達不能のままです。信頼できるワークフローで必要な場合を除きオンに保ってください。" },
    SettingMeta { id: "protected_quarantine", tab: SettingsTab::Profiles, label_en: "Protected quarantine", label_ja: "保護隔離", desc_en: "Quarantine writes into protected areas instead of refusing outright.", desc_ja: "保護領域への書き込みを拒否せず隔離します。", tip_en: "Quarantined writes land in a holding area for review instead of the real path. Off refuses protected writes directly.", tip_ja: "隔離された書き込みは実際のパスではなく保留領域に入ります。オフでは保護対象への書き込みを直接拒否します。" },
    SettingMeta { id: "protected_mass_count", tab: SettingsTab::Profiles, label_en: "Mass-operation count limit", label_ja: "一括操作の件数上限", desc_en: "Refuse file operations touching more items than this.", desc_ja: "この件数を超えるファイルを触る操作を拒否します。", tip_en: "A bulk-delete guard. 1000 is the default. Lower it for a stricter workstation, raise it for bulk maintenance jobs.", tip_ja: "一括削除ガードです。既定は1000です。厳しい運用では下げ、一括メンテナンスでは上げてください。" },
    SettingMeta { id: "protected_mass_bytes", tab: SettingsTab::Profiles, label_en: "Mass-operation byte limit", label_ja: "一括操作のバイト上限", desc_en: "Refuse file operations moving more bytes than this.", desc_ja: "このバイト数を超えるファイルを移動する操作を拒否します。", tip_en: "Pairs with the count limit for bulk moves. 1 GiB is the default. Exceeding either limit refuses the whole operation.", tip_ja: "一括移動向けに件数上限と対になります。既定は1GiBです。どちらか一方を超えると操作全体を拒否します。" },
    SettingMeta { id: "gui_gate", tab: SettingsTab::Control, label_en: "User-activity gate", label_ja: "ユーザー活動ゲート", desc_en: "How GUI input reacts to a present user.", desc_ja: "プレゼンスのあるユーザーにGUI入力がどう反応するか。", tip_en: "Auto refuses when the user was active within the idle window unless the agent retries with confirm_takeover. Always-confirm always requires that retry. Off disables the gate.", tip_ja: "autoはアイドル時間内に活動があればconfirm_takeoverでの再試行まで拒否します。always_confirmは常時その再試行を求めます。offはゲートを無効化します。" },
    SettingMeta { id: "gate_idle_seconds", tab: SettingsTab::Control, label_en: "Gate idle window", label_ja: "ゲートのアイドル時間", desc_en: "Seconds of user activity that count as present.", desc_ja: "プレゼンスとみなすユーザー活動の秒数。", tip_en: "Lower values gate only on very recent typing or movement. 60 seconds is the default. Locked sessions always refuse under auto regardless of this value.", tip_ja: "値を下げると直近の入力のみゲートします。既定は60秒です。ロック中のセッションはautoではこの値にかかわらず常に拒否します。" },
    SettingMeta { id: "operator_hotkey", tab: SettingsTab::Control, label_en: "Operator hotkey", label_ja: "オペレーターホットキー", desc_en: "Keyboard-combo that pauses agent control.", desc_ja: "エージェント制御を一時停止するキー組み合わせ。", tip_en: "The pause hotkey works while the agent drives input. Use a chord you will not type by accident, such as ctrl+alt+f8.", tip_ja: "一時停止ホットキーはエージェント入力中にも有効です。誤って打たない組み合わせ（例: ctrl+alt+f8）を選んでください。" },
    SettingMeta { id: "suspend_scope", tab: SettingsTab::Control, label_en: "Suspend scope", label_ja: "サスペンド範囲", desc_en: "What the pause hotkey suspends.", desc_ja: "一時停止ホットキーが停止する対象。", tip_en: "Input scope suspends only physical input delivery. All-actions also suspends exec and shell tools until resumed.", tip_ja: "inputは物理入力の配信のみを停止します。all_actionsは再開までexecとshellツールも停止します。" },
    SettingMeta { id: "failsafe_silence", tab: SettingsTab::Control, label_en: "Failsafe silence", label_ja: "フェイルセーフ無音時間", desc_en: "Release held inputs after this long without a call.", desc_ja: "この時間呼び出しがなければ保持中入力を解放します。", tip_en: "Protects against a stuck agent holding keys or mouse buttons. 10 seconds is the default. Zero disables the failsafe.", tip_ja: "保持されたキーやボタンを抱えたままのエージェントから保護します。既定は10秒です。0で無効化します。" },
    SettingMeta { id: "control_idle", tab: SettingsTab::Control, label_en: "Operation idle auto-off", label_ja: "操作アイドル自動終了", desc_en: "End an operation after this long without calls.", desc_ja: "この時間呼び出しがなければ操作を終了します。", tip_en: "Idle operations release control and end by themselves. The mockup default is 20 seconds; the supervisor also ends operations when the owning session closes.", tip_ja: "アイドルな操作は制御を解放して自動終了します。既定は20秒です。所有セッションが閉じても監視処理が操作を終了します。" },
    SettingMeta { id: "block_win_keys", tab: SettingsTab::Control, label_en: "Block Windows keys", label_ja: "Windowsキーのブロック", desc_en: "Block Win-key shortcuts during operations.", desc_ja: "操作中にWinキーショートカットをブロックします。", tip_en: "Prevent the Start menu or taskbar shortcuts from stealing an operation. The operator hotkey and ESC still work.", tip_ja: "操作中にスタートメニューやタスクバーショートカットが横取りするのを防ぎます。オペレーターホットキーとESCは引き続き有効です。" },
    SettingMeta { id: "require_local_arm", tab: SettingsTab::Control, label_en: "Require local F9 arm", label_ja: "ローカルF9承認を必須化", desc_en: "Require the PC user to press F9 before input is accepted.", desc_ja: "入力を受け付ける前にPCユーザーにF9を押させます。", tip_en: "With this on, operation_begin waits for a local F9 press. ESC refuses. Keep it on for unattended machines where a person must visibly approve control.", tip_ja: "オンではoperation_beginがローカルのF9を待ちます。ESCは拒否です。PC前に人が承認する必要がある無人運用ではオンに保ってください。" },
    SettingMeta { id: "handoff_prompt", tab: SettingsTab::Control, label_en: "Handoff prompt", label_ja: "ハンドオフ確認", desc_en: "Ask an active user before taking control.", desc_ja: "制御を取る前に操作中のユーザーへ確認します。", tip_en: "Auto prompts only when the user is active. Off restores the legacy begin with no prompt. Declining fails the begin and arms nothing.", tip_ja: "autoはユーザーが操作中のときだけ確認します。offは確認なしの従来動作に戻ります。拒否されると開始は失敗し制御は武装しません。" },
    SettingMeta { id: "handoff_idle_threshold", tab: SettingsTab::Control, label_en: "Handoff idle threshold", label_ja: "ハンドオフのアイドル判定", desc_en: "Idle seconds below which the user counts as active.", desc_ja: "ユーザーを操作中とするアイドル秒数のしきい値。", tip_en: "Idle at or past this value skips the prompt and proceeds immediately. Locked and unknown-idle sessions also skip. Default 60 seconds.", tip_ja: "この値以上のアイドルでは確認を飛ばして即時開始します。ロック中と不明なアイドルも飛ばします。既定は60秒です。" },
    SettingMeta { id: "handoff_timeout", tab: SettingsTab::Control, label_en: "Handoff timeout", label_ja: "ハンドオフのタイムアウト", desc_en: "Seconds to wait for an answer before proceeding.", desc_ja: "回答を待ってから進むまでの秒数。", tip_en: "No answer means consent, so a remote instruction never deadlocks. Cancel is the only refusal. Default 30 seconds.", tip_ja: "無回答は同意とみなされ、リモート指示がデッドロックすることはありません。拒否はキャンセルのみです。既定は30秒です。" },
    SettingMeta { id: "handoff_cooldown", tab: SettingsTab::Control, label_en: "Handoff cooldown", label_ja: "ハンドオフのクールダウン", desc_en: "Seconds to suppress repeat prompts after approval.", desc_ja: "承認後に再確認を抑止する秒数。", tip_en: "An approval, explicit or by timeout, suppresses prompts for this window. A decline never starts the cooldown. Default 300 seconds.", tip_ja: "承認（明示またはタイムアウト）でこの時間の再確認を抑止します。拒否ではクールダウンは始まりません。既定は300秒です。" },
    SettingMeta { id: "overlay_enabled", tab: SettingsTab::Overlay, label_en: "Overlay glow", label_ja: "オーバーレイグロー", desc_en: "Show the operation glow frame.", desc_ja: "操作グロー枠を表示します。", tip_en: "Off wins over every mode: no glow and no banner. The app still shows its tray icon and operating popup separately.", tip_ja: "オフがすべてのモードに優先します。グローもバナーも出ません。トレイアイコンと操作ポップアップは別に表示されます。" },
    SettingMeta { id: "overlay_mode", tab: SettingsTab::Overlay, label_en: "Glow mode", label_ja: "グローモード", desc_en: "When the glow frame may show.", desc_ja: "グロー枠が表示される条件。", tip_en: "Input-only shows the glow only while physical input is delivered. Always is the legacy any-operation glow. Off never shows it.", tip_ja: "input_onlyは物理入力中のみグローします。alwaysは従来の常時グローです。offは一切表示しません。" },
    SettingMeta { id: "input_hint_banner", tab: SettingsTab::Overlay, label_en: "Hint banner", label_ja: "ヒントバナー", desc_en: "Top-centre ESC and pause hint while glow is on.", desc_ja: "グロー中にESCと一時停止を示す上部中央バナー。", tip_en: "The banner appears inside screenshots only while input is active. The frame itself stays hidden during captures.", tip_ja: "バナーは入力中のみスクリーンショット内に現れます。枠自体はキャプチャ中は隠れたままです。" },
    SettingMeta { id: "preview_enabled", tab: SettingsTab::Overlay, label_en: "Activity display", label_ja: "アクティビティ表示", desc_en: "Show the live operation activity display (steps and effects).", desc_ja: "操作中の手順と効果をライブ表示するアクティビティ表示を表示します。", tip_en: "The display stays up for the whole operation, never steals focus, and hides during agent screenshots.", tip_ja: "表示は操作全体を通して残り、フォーカスを奪わず、エージェントのスクリーンショット中は隠れます。" },
    SettingMeta { id: "esc_enabled", tab: SettingsTab::Cloud, label_en: "Cloud model assist", label_ja: "クラウドモデル支援", desc_en: "Route hard elements to a cloud model.", desc_ja: "難易度の高い要素をクラウドモデルへ振り分けます。", tip_en: "Off keeps every action local. On sends only model calls to the configured provider endpoints; element text stays on this machine unless the cloud model receives screenshots.", tip_ja: "オフではすべての操作がローカルで完結します。オンではモデル呼び出しのみ設定先プロバイダへ送られ、要素テキストはスクリーンショットを渡さない限りこのPCに留まります。" },
    SettingMeta { id: "esc_provider", tab: SettingsTab::Cloud, label_en: "Cloud provider", label_ja: "クラウドプロバイダ", desc_en: "Which cloud API the slots call.", desc_ja: "スロットが呼び出すクラウドAPI。", tip_en: "Provider presets fill endpoints and model lists. Custom keeps your own endpoint per slot. Changing provider does not move credentials between providers.", tip_ja: "プロバイダプリセットでエンドポイントとモデル一覧が埋まります。customではスロットごとに独自エンドポイントを使います。プロバイダ変更で資格情報が移動することはありません。" },
    SettingMeta { id: "esc_key", tab: SettingsTab::Cloud, label_en: "API key", label_ja: "APIキー", desc_en: "Provider API key for all slots.", desc_ja: "全スロット共通のプロバイダAPIキー。", tip_en: "The key is saved in the config file like the auth token. Leave it empty to keep using the environment variable the provider preset names.", tip_ja: "キーは認証トークン同様に設定ファイルへ保存されます。空欄ではプリセットが示す環境変数を使い続けます。" },
    SettingMeta { id: "esc_models", tab: SettingsTab::Cloud, label_en: "Slot models", label_ja: "スロットモデル", desc_en: "Model per capability slot.", desc_ja: "能力スロットごとのモデル。", tip_en: "Each slot is a different job: vision grounding, screenshot decisions, text decisions, and embeddings. A model that fails capability tests is flagged in its row.", tip_ja: "スロットごとに役割が違います。視覚グラウンディング、スクリーンショット判断、テキスト判断、埋め込みです。能力テストに失敗したモデルは行に表示されます。" },
    SettingMeta { id: "esc_fallbacks", tab: SettingsTab::Cloud, label_en: "Fallback models", label_ja: "フォールバックモデル", desc_en: "Ordered backup models per slot.", desc_ja: "スロットごとの予備モデル（順序付き）。", tip_en: "Fallbacks are tried in order when the primary model fails. The custom flag marks rows that must not use the provider endpoint.", tip_ja: "プライマリが失敗すると予備を順に試します。customフラグはプロバイダエンドポイントを使ってはいけない行を示します。" },
    SettingMeta { id: "esc_custom", tab: SettingsTab::Cloud, label_en: "Custom endpoint row", label_ja: "カスタムエンドポイント行", desc_en: "Use this row's own endpoint instead of the provider's.", desc_ja: "この行独自のエンドポイントを使います。", tip_en: "Per-row custom endpoints support local proxies and alternate providers. Without it, the row uses the slot endpoint from the provider preset.", tip_ja: "行ごとのカスタムエンドポイントでローカルプロキシや別プロバイダに対応します。オフではプロバイダプリセットのスロットエンドポイントを使います。" },
    SettingMeta { id: "esc_triggers", tab: SettingsTab::Cloud, label_en: "Cloud assist triggers", label_ja: "クラウドモデル支援の契機", desc_en: "When the cloud model is consulted.", desc_ja: "クラウドモデルを呼ぶ条件。", tip_en: "Manual-only never escalates automatically. Find-miss escalates when local search finds nothing. Low-confidence escalates when local confidence is weak.", tip_ja: "manual_onlyでは自動エスカレーションしません。find_missはローカル検索が見つからないときに、low_confidenceはローカルの確信度が弱いときにエスカレーションします。" },
    SettingMeta { id: "esc_region_only", tab: SettingsTab::Cloud, label_en: "Region-only crops", label_ja: "領域のみクロップ", desc_en: "Send only the relevant screen region.", desc_ja: "関連画面領域のみを送信します。", tip_en: "Region-only crops keep screenshots small and limit what leaves the machine. Off sends the full frame to the vision slot.", tip_ja: "領域のみクロップはスクリーンショットを小さく保ち、外部送信範囲を限定します。オフではvisionスロットへ全フレームを送ります。" },
    SettingMeta { id: "esc_assist_trimming", tab: SettingsTab::Cloud, label_en: "Assist trimming", label_ja: "トリミング補助", desc_en: "Route output trimming through the vision model.", desc_ja: "出力トリミングをvisionモデル経由にします。", tip_en: "Trimming drops oversized tool output before it reaches the agent context. Routing it through the vision model costs an extra call per trim.", tip_ja: "トリミングは大きすぎるツール出力をエージェントのコンテキスト前に落とします。vision経由にするとトリミングごとに余分な呼び出しがかかります。" },
    SettingMeta { id: "esc_trim_threshold", tab: SettingsTab::Cloud, label_en: "Trim threshold", label_ja: "トリミングしきい値", desc_en: "Characters of output before trimming starts.", desc_ja: "トリミングが始まる出力文字数。", tip_en: "Output under this many characters passes through untouched. 12000 is the default. Lower values trim more aggressively and save context.", tip_ja: "この文字数未満の出力はそのまま通ります。既定は12000です。低いほど強くトリミングされコンテキストを節約します。" },
    SettingMeta { id: "esc_cache_ttl", tab: SettingsTab::Cloud, label_en: "Model cache TTL", label_ja: "モデルキャッシュTTL", desc_en: "Seconds cached model answers stay fresh.", desc_ja: "キャッシュ済みモデル回答の有効秒数。", tip_en: "Repeated identical questions reuse cached answers within this window. Longer values save calls but can serve stale answers after screens change.", tip_ja: "同一の繰り返し質問はこの時間内にキャッシュ回答を使います。長いほど呼び出しは減りますが、画面変更後に古い回答を返すことがあります。" },
    SettingMeta { id: "esc_cache_entries", tab: SettingsTab::Cloud, label_en: "Model cache entries", label_ja: "モデルキャッシュ件数", desc_en: "Maximum cached model answers kept.", desc_ja: "保持するキャッシュ回答の上限件数。", tip_en: "When the cache is full, the oldest entries are dropped. 128 is the default. Raising it costs memory, not correctness.", tip_ja: "キャッシュが満杯になると古い項目から破棄されます。既定は128です。上げるとメモリを使いますが正確さは変わりません。" },
    SettingMeta { id: "esc_calls_minute", tab: SettingsTab::Cloud, label_en: "Calls per minute", label_ja: "1分あたりの呼び出し上限", desc_en: "Rate limit for cloud model calls.", desc_ja: "クラウドモデル呼び出しのレート制限。", tip_en: "Protects provider quota and bills. 60 per minute is the default. Excess calls queue behind the limit instead of failing the operation.", tip_ja: "プロバイダのクォータと課金を守ります。既定は1分あたり60回です。上限超の呼び出しは失敗せずキューで待たされます。" },
    SettingMeta { id: "esc_calls_operation", tab: SettingsTab::Cloud, label_en: "Calls per operation", label_ja: "1操作あたりの呼び出し上限", desc_en: "Maximum cloud calls inside one operation.", desc_ja: "1操作内で許すクラウド呼び出しの上限。", tip_en: "Stops a runaway operation from spending without bound. 50 is the default. Hitting the cap makes later steps local-only.", tip_ja: "暴走した操作の際限ない消費を止めます。既定は50回です。上限に達すると後のステップはローカルのみになります。" },
    SettingMeta { id: "audit_enabled", tab: SettingsTab::Privacy, label_en: "Audit log", label_ja: "監査ログ", desc_en: "Record every tool call and decision.", desc_ja: "すべてのツール呼び出しと判断を記録します。", tip_en: "The audit log is the reviewable history of what the agent did. Disabling it also disables frame capture. Export it redacted before sharing.", tip_ja: "監査ログはエージェントの行動のレビュー可能な履歴です。無効化するとフレーム記録も止まります。共有前にマスクして書き出してください。" },
    SettingMeta { id: "audit_frames", tab: SettingsTab::Privacy, label_en: "Audit frames", label_ja: "監査フレーム", desc_en: "Attach screenshots to audit entries.", desc_ja: "監査項目にスクリーンショットを添付します。", tip_en: "Frames make entries self-explaining but grow the log fast. The frame count and size limits below bound the growth.", tip_ja: "フレームで項目の意味がすぐ分かりますがログは速く大きくなります。下記の件数とサイズ上限で成長を抑えます。" },
    SettingMeta { id: "audit_frame_max", tab: SettingsTab::Privacy, label_en: "Frames per entry", label_ja: "項目あたりのフレーム数", desc_en: "Maximum frames attached to one audit entry.", desc_ja: "1監査項目に添付するフレームの上限。", tip_en: "Higher values capture more context around multi-step actions. 0 disables frames even when frame recording is on. Default is 3.", tip_ja: "値を上げると多段階アクションの前後をより多く記録します。0でフレーム記録がオンでも添付されません。既定は3です。" },
    SettingMeta { id: "audit_max_bytes", tab: SettingsTab::Privacy, label_en: "Audit log size limit", label_ja: "監査ログサイズ上限", desc_en: "Oldest entries roll off past this size.", desc_ja: "このサイズを超えると古い項目が追い出されます。", tip_en: "Bounds disk growth on busy machines. 100 MiB is the default. Rolling drops the oldest entries first, never the newest.", tip_ja: "忙しいPCでのディスク肥大を抑えます。既定は100MiBです。追い出しは古い項目からで、最新項目は決して消えません。" },
    SettingMeta { id: "captures_ttl", tab: SettingsTab::Privacy, label_en: "Capture lifetime", label_ja: "キャプチャの有効期間", desc_en: "Seconds agent screenshots stay addressable.", desc_ja: "エージェントのスクリーンショットが参照可能な秒数。", tip_en: "Expired capture refs refuse with STALE_CAPTURE instead of acting on an old frame. 900 seconds is the default.", tip_ja: "期限切れのキャプチャ参照は古いフレームへの操作をSTALE_CAPTUREで拒否します。既定は900秒です。" },
    SettingMeta { id: "captures_max_bytes", tab: SettingsTab::Privacy, label_en: "Capture store size", label_ja: "キャプチャ保存量", desc_en: "Maximum bytes of retained captures.", desc_ja: "保持するキャプチャの最大バイト数。", tip_en: "When the store fills, the oldest captures are evicted first. 512 MiB is the default. Captures are the agent screenshots passed between calls.", tip_ja: "保存領域が満杯になると古いキャプチャから追い出されます。既定は512MiBです。キャプチャは呼び出し間で渡されるエージェントのスクリーンショットです。" },
    SettingMeta { id: "file_roots", tab: SettingsTab::Advanced, label_en: "File roots", label_ja: "ファイルルート", desc_en: "Extra jail roots for file tools, one per line.", desc_ja: "ファイルツール用追加ルート（1行1件）。", tip_en: "Files outside the profile directory and these roots are refused. Environment variables such as %USERPROFILE% expand in each entry.", tip_ja: "プロファイルディレクトリとこれらのルート外のファイルは拒否されます。各項目では%USERPROFILE%などの環境変数が展開されます。" },
    SettingMeta { id: "default_input_method", tab: SettingsTab::Advanced, label_en: "Default input method", label_ja: "既定の入力方式", desc_en: "Fallback input delivery method.", desc_ja: "既定の入力配信方式。", tip_en: "Used when a tool call does not name a method. Per-tool methods and per-window profiles can override this default.", tip_ja: "ツール呼び出しが方式を指定しないときに使われます。ツール別方式やウィンドウ別プロファイルがこの既定を上書きできます。" },
    SettingMeta { id: "capture_backend", tab: SettingsTab::Advanced, label_en: "Capture backend", label_ja: "キャプチャバックエンド", desc_en: "Screen capture implementation.", desc_ja: "画面キャプチャの実装。", tip_en: "Auto picks the best backend for the display. DXGI is faster on most desktops. GDI is the compatibility fallback.", tip_ja: "autoは表示に最適な方式を選びます。dxgiは多くのデスクトップで高速です。gdiは互換用フォールバックです。" },
    SettingMeta { id: "transfer_chunk", tab: SettingsTab::Advanced, label_en: "Transfer chunk size", label_ja: "転送チャンクサイズ", desc_en: "Bytes per file-transfer chunk.", desc_ja: "ファイル転送1チャンクのバイト数。", tip_en: "Larger chunks move files faster but retry more data after an interruption. 4 MiB is the default.", tip_ja: "チャンクを大きくすると転送は速くなりますが、中断時の再送データも増えます。既定は4MiBです。" },
    SettingMeta { id: "transfer_resume", tab: SettingsTab::Advanced, label_en: "Transfer resume window", label_ja: "転送再開ウィンドウ", desc_en: "Seconds an interrupted transfer stays resumable.", desc_ja: "中断した転送を再開できる秒数。", tip_en: "Within this window a resumed download continues from the last good chunk. Afterwards it restarts from zero. Default 600 seconds.", tip_ja: "この時間内なら再開したダウンロードは最後の正常チャンクから続きます。過ぎると先頭からやり直します。既定は600秒です。" },
];

fn is_ja() -> bool {
    crate::config::os_is_japanese()
}

fn meta_of(id: &str) -> &'static SettingMeta {
    SETTING_META.iter().find(|m| m.id == id).expect("setting meta")
}

fn meta_label(m: &SettingMeta) -> &'static str {
    if is_ja() && !m.label_ja.is_empty() { m.label_ja } else { m.label_en }
}

fn meta_desc(m: &SettingMeta) -> &'static str {
    if is_ja() && !m.desc_ja.is_empty() { m.desc_ja } else { m.desc_en }
}

fn meta_tip(m: &SettingMeta) -> &'static str {
    if is_ja() && !m.tip_ja.is_empty() { m.tip_ja } else { m.tip_en }
}

fn with_tip(resp: egui::Response, id: &str) -> egui::Response {
    let m = meta_of(id);
    let title = meta_label(m);
    let tip = meta_tip(m);
    resp.on_hover_ui(|ui| {
        egui::Frame::new()
            .fill(egui::Color32::from_rgb(240, 244, 248))
            .corner_radius(10.0)
            .inner_margin(egui::Margin::same(12))
            .show(ui, |ui| {
                ui.set_max_width(280.0);
                ui.label(
                    egui::RichText::new(format!("\u{24d8} {title}"))
                        .strong()
                        .color(egui::Color32::from_rgb(37, 99, 235)),
                );
                ui.label(egui::RichText::new(tip).color(egui::Color32::from_rgb(51, 65, 85)));
            });
    })
}

/// Mockup row: label and description on the left, the
/// control right-aligned. Callers tip their own widget.
fn setting_row<R>(ui: &mut egui::Ui, id: &str, control: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let m = meta_of(id);
    let out = ui
        .horizontal(|ui| {
            ui.vertical(|ui| {
                // Cap the label column so long labels/descriptions
                // wrap instead of pushing the control past the
                // right edge of the section at narrow widths.
                let label_w = (ui.available_width() * 0.48).clamp(120.0, 560.0);
                ui.set_max_width(label_w);
                ui.label(egui::RichText::new(meta_label(m)).size(16.5).strong());
                ui.label(egui::RichText::new(meta_desc(m)).size(14.0).weak());
            });
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| control(ui))
        })
        .inner
        .inner;
    ui.add_space(7.0);
    ui.separator();
    ui.add_space(7.0);
    out
}

fn toggle_row(ui: &mut egui::Ui, id: &str, value: &mut bool) {
    setting_row(ui, id, |ui| with_tip(toggle_switch(ui, value), id));
}

fn toggle_row_enabled(ui: &mut egui::Ui, id: &str, value: &mut bool, enabled: bool) {
    setting_row(ui, id, |ui| {
        let r = ui.add_enabled_ui(enabled, |ui| toggle_switch(ui, value)).inner;
        with_tip(r, id)
    });
}

fn stepper_row(ui: &mut egui::Ui, id: &str, value: &mut u64, min: u64, max: u64, unit: &str, step: u64) {
    setting_row(ui, id, |ui| {
        // Keep the capsule hugging its contents at the right edge
        // instead of stretching across the whole control area.
        ui.set_max_width(250.0);
        egui::Frame::new()
            .fill(egui::Color32::from_rgb(13, 18, 24))
            .stroke(egui::Stroke::new(1.0f32, egui::Color32::from_rgb(58, 72, 88)))
            .corner_radius(10.0)
            .inner_margin(egui::Margin::symmetric(8, 5))
            .show(ui, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    ui.spacing_mut().item_spacing = egui::vec2(9.0, 0.0);
                    if ui.add(egui::Button::new("\u{2212}").frame(false)).clicked() {
                        *value = value.saturating_sub(step).max(min);
                    }
                    let r = with_tip(ui.add(egui::DragValue::new(value).range(min..=max)), id);
                    ui.label(egui::RichText::new(unit.to_string()).weak());
                    if ui.add(egui::Button::new("+").frame(false)).clicked() {
                        *value = value.saturating_add(step).min(max);
                    }
                    r
                })
                .inner
            })
            .inner
    });
}

/// Every id in SETTING_META, inventoried against the
/// form fields. The registry test requires exact cover.
const INVENTORY_IDS: &[&str] = &[
    "auth_token",
    "loopback_only",
    "serve_loopback",
    "server_host",
    "server_port",
    "server_public_url",
    "refs_allow_re_resolve",
    "profile",
    "allow_processes",
    "scoped_tokens",
    "browser_enabled",
    "browser_port",
    "browser_policies",
    "protected_tier1_hard_deny",
    "protected_quarantine",
    "protected_mass_count",
    "protected_mass_bytes",
    "gui_gate",
    "gate_idle_seconds",
    "operator_hotkey",
    "suspend_scope",
    "failsafe_silence",
    "control_idle",
    "block_win_keys",
    "require_local_arm",
    "handoff_prompt",
    "handoff_idle_threshold",
    "handoff_timeout",
    "handoff_cooldown",
    "overlay_enabled",
    "overlay_mode",
    "input_hint_banner",
    "preview_enabled",
    "esc_enabled",
    "esc_provider",
    "esc_key",
    "esc_models",
    "esc_fallbacks",
    "esc_custom",
    "esc_triggers",
    "esc_region_only",
    "esc_assist_trimming",
    "esc_trim_threshold",
    "esc_cache_ttl",
    "esc_cache_entries",
    "esc_calls_minute",
    "esc_calls_operation",
    "audit_enabled",
    "audit_frames",
    "audit_frame_max",
    "audit_max_bytes",
    "captures_ttl",
    "captures_max_bytes",
    "file_roots",
    "default_input_method",
    "capture_backend",
    "transfer_chunk",
    "transfer_resume",
];

/// True when the AniMachina logon task is registered.
fn autostart_task_present() -> bool {
    let out = std::process::Command::new("powershell")
        .args([
            "-NoProfile",
            "-Command",
            "(Get-ScheduledTask -TaskName 'AniMachina' -ErrorAction SilentlyContinue) -ne $null",
        ])
        .output();
    matches!(out, Ok(o) if String::from_utf8_lossy(&o.stdout).trim().eq_ignore_ascii_case("true"))
}

fn autostart_run_powershell(cmd: &str) -> Result<(), String> {
    let out = std::process::Command::new("powershell")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", cmd])
        .output()
        .map_err(|e| format!("run powershell: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!(
            "powershell failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ))
    }
}

fn autostart_script_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?;
    for cand in [
        dir.join("scripts").join("install-task.ps1"),
        dir.join("../..").join("scripts").join("install-task.ps1"),
    ] {
        if cand.exists() {
            return Some(cand);
        }
    }
    None
}

/// Register/unregister the AniMachina logon task (D7): the app's
/// own install script when present (dev tree and release zip both
/// ship scripts/), inline registration as fallback.
fn set_autostart_task(on: bool) -> Result<(), String> {
    if !on {
        return autostart_run_powershell(
            "Unregister-ScheduledTask -TaskName 'AniMachina' -Confirm:$false -ErrorAction SilentlyContinue",
        );
    }
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    if let Some(script) = autostart_script_path() {
        let out = std::process::Command::new("powershell")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-File"])
            .arg(&script)
            .arg("-ExePath")
            .arg(&exe)
            .output()
            .map_err(|e| format!("run install-task.ps1: {e}"))?;
        if out.status.success() {
            return Ok(());
        }
        return Err(format!(
            "install-task.ps1 failed: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        ));
    }
    let exe_s = exe.to_string_lossy().to_string();
    autostart_run_powershell(&format!(
        "$a=New-ScheduledTaskAction -Execute '{exe_s}'; $t=New-ScheduledTaskTrigger -AtLogOn -User $env:USERNAME; $s=New-ScheduledTaskSettingsSet -ExecutionTimeLimit ([TimeSpan]::Zero); Register-ScheduledTask -TaskName 'AniMachina' -Action $a -Trigger $t -Settings $s -Force | Out-Null"
    ))
}

fn open_url(url: &str) {
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
}

fn provider_download_url(kind: &str) -> &'static str {
    match kind {
        "zerotier" => "https://www.zerotier.com/download/",
        "netbird" => "https://netbird.io/download",
        _ => "https://tailscale.com/download",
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
    settings_tab: SettingsTab,
    refs_allow_re_resolve: bool,
    protected_tier1_hard_deny: bool,
    protected_quarantine: bool,
    protected_mass_count: u64,
    protected_mass_bytes: u64,
    gui_gate: crate::config::GuiGate,
    gate_idle_seconds: u64,
    operator_hotkey: String,
    suspend_scope: crate::config::SuspendScope,
    failsafe_silence_s: u64,
    control_idle_s: u64,
    audit_frames: bool,
    audit_frame_max: usize,
    audit_max_bytes: u64,
    captures_ttl_s: u64,
    captures_max_bytes: u64,
    esc_trim_threshold_chars: u64,
    esc_cache_ttl_s: u64,
    esc_cache_max_entries: usize,
    esc_max_calls_per_minute: u64,
    esc_max_calls_per_operation: u64,
    file_roots_text: String,
    default_input_method: String,
    capture_backend: String,
    transfer_chunk_bytes: u64,
    transfer_resume_window_s: u64,
    status: String,
    status_checked: std::time::Instant,
    saved_note: String,
    first_run: bool,
    // Setup flow state (persisted via [setup] on save).
    network_path: String,
    mesh_provider: String,
    oauth_only: bool,
    serving_started: bool,
    setup_done: bool,
    net_info: crate::server::NetworkInfo,
    oauth_clients: Vec<crate::oauth::ClientRecord>,
    autostart: bool,
    wiz_cloud_active: bool,
    wiz_cloud_slot: usize,
    wiz_cloud_phase: u8,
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
        let setup_done0 = cfg.setup_complete();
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
            settings_tab: SettingsTab::General,
            refs_allow_re_resolve: cfg.refs_allow_re_resolve,
            protected_tier1_hard_deny: cfg.protected_tier1_hard_deny,
            protected_quarantine: cfg.protected_quarantine,
            protected_mass_count: cfg.protected_mass_count,
            protected_mass_bytes: cfg.protected_mass_bytes,
            gui_gate: cfg.gui_gate,
            gate_idle_seconds: cfg.gate_idle_seconds,
            operator_hotkey: cfg.operator_hotkey.clone(),
            suspend_scope: cfg.suspend_scope,
            failsafe_silence_s: cfg.failsafe_silence_s,
            control_idle_s: cfg.control_idle_s,
            audit_frames: cfg.audit_frames,
            audit_frame_max: cfg.audit_frame_max,
            audit_max_bytes: cfg.audit_max_bytes,
            captures_ttl_s: cfg.captures_ttl_s,
            captures_max_bytes: cfg.captures_max_bytes,
            esc_trim_threshold_chars: cfg.escalation_trim_threshold_chars,
            esc_cache_ttl_s: cfg.escalation_cache_ttl_s,
            esc_cache_max_entries: cfg.escalation_cache_max_entries,
            esc_max_calls_per_minute: cfg.escalation_max_calls_per_minute,
            esc_max_calls_per_operation: cfg.escalation_max_calls_per_operation,
            file_roots_text: cfg.file_roots.iter().map(|p| p.display().to_string()).collect::<Vec<_>>().join("\n"),
            default_input_method: cfg.default_input_method.clone(),
            capture_backend: cfg.capture_backend.clone(),
            transfer_chunk_bytes: cfg.transfer_chunk_bytes,
            transfer_resume_window_s: cfg.transfer_resume_window_s,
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
            network_path: cfg.network_path.clone().unwrap_or_else(|| "auto".to_string()),
            mesh_provider: cfg.mesh_provider.clone().unwrap_or_else(|| "tailscale".to_string()),
            oauth_only: cfg.oauth_only,
            serving_started: cfg.serving_started,
            setup_done: setup_done0,
            net_info: crate::server::detect_network(),
            oauth_clients: crate::oauth::OAuthStore::new(crate::oauth::store_path()).list_clients(),
            autostart: autostart_task_present(),
            wiz_cloud_active: false,
            wiz_cloud_slot: 0,
            wiz_cloud_phase: 0,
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
        let clients =
            crate::oauth::OAuthStore::new(crate::oauth::store_path()).list_clients();
        if !clients.is_empty() {
            self.setup_done = true;
        }
        self.oauth_clients = clients;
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
        cfg.serving_started = self.serving_started;
        cfg.oauth_only = self.oauth_only;
        cfg.network_path = if self.network_path == "auto" {
            None
        } else {
            Some(self.network_path.clone())
        };
        cfg.mesh_provider = if self.network_path == "mesh" {
            Some(self.mesh_provider.clone())
        } else {
            None
        };
        cfg.setup_done = self.setup_done || !self.oauth_clients.is_empty();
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
        cfg.refs_allow_re_resolve = self.refs_allow_re_resolve;
        cfg.protected_tier1_hard_deny = self.protected_tier1_hard_deny;
        cfg.protected_quarantine = self.protected_quarantine;
        cfg.protected_mass_count = self.protected_mass_count;
        cfg.protected_mass_bytes = self.protected_mass_bytes;
        cfg.gui_gate = self.gui_gate;
        cfg.gate_idle_seconds = self.gate_idle_seconds;
        cfg.operator_hotkey = self.operator_hotkey.trim().to_string();
        cfg.suspend_scope = self.suspend_scope;
        cfg.failsafe_silence_s = self.failsafe_silence_s;
        cfg.control_idle_s = self.control_idle_s;
        cfg.audit_frames = self.audit_frames;
        cfg.audit_frame_max = self.audit_frame_max;
        cfg.audit_max_bytes = self.audit_max_bytes;
        cfg.captures_ttl_s = self.captures_ttl_s;
        cfg.captures_max_bytes = self.captures_max_bytes;
        cfg.escalation_trim_threshold_chars = self.esc_trim_threshold_chars;
        cfg.escalation_cache_ttl_s = self.esc_cache_ttl_s;
        cfg.escalation_cache_max_entries = self.esc_cache_max_entries;
        cfg.escalation_max_calls_per_minute = self.esc_max_calls_per_minute;
        cfg.escalation_max_calls_per_operation = self.esc_max_calls_per_operation;
        cfg.file_roots = self.file_roots_text.lines().map(|l| l.trim()).filter(|l| !l.is_empty()).map(std::path::PathBuf::from).collect();
        if !self.default_input_method.trim().is_empty() {
            cfg.default_input_method = self.default_input_method.trim().to_string();
        }
        if !self.capture_backend.trim().is_empty() {
            cfg.capture_backend = self.capture_backend.trim().to_string();
        }
        cfg.transfer_chunk_bytes = self.transfer_chunk_bytes;
        cfg.transfer_resume_window_s = self.transfer_resume_window_s;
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
        let wiz_info = match &msg {
            EscMsg::Models { slot, .. } => Some((*slot, true)),
            EscMsg::ModelsErr { slot, .. } => Some((*slot, false)),
            EscMsg::Capability { slot, .. } => Some((*slot, true)),
            EscMsg::Test { slot, .. } => Some((*slot, true)),
            _ => None,
        };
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
        // Wizard cloud sequencing: fetch -> pick -> capability ->
        // test, one slot at a time (single pending channel).
        if self.wiz_cloud_active {
            if let Some((slot, ok)) = wiz_info {
                if slot == self.wiz_cloud_slot {
                    match self.wiz_cloud_phase {
                        0 => {
                            let pick_id: Option<String> = if ok {
                                self.esc_fetched[slot]
                                    .iter()
                                    .find(|(_, _, free)| !self.esc_free_only[slot] || *free)
                                    .or_else(|| self.esc_fetched[slot].first())
                                    .map(|(id, _, _)| id.clone())
                            } else {
                                None
                            };
                            if let Some(id) = pick_id {
                                self.esc_models[slot] = id;
                                self.wiz_cloud_phase = 1;
                                self.esc_fetch_capability(slot);
                            } else {
                                self.wiz_advance_slot();
                            }
                        }
                        1 => {
                            self.wiz_cloud_phase = 2;
                            self.esc_test_slot(slot);
                        }
                        2 => self.wiz_advance_slot(),
                        _ => {}
                    }
                }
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

impl SettingsApp {
    fn canonical_url(&self) -> String {
        let cfg = self.collect_config();
        crate::server::canonical_client_url(&cfg, &self.net_info)
    }

    fn token_row_ui(&mut self, ui: &mut egui::Ui, t: &Txt) {
        ui.horizontal(|ui| {
            ui.label(t.token_label);
            with_tip(ui.add(egui::TextEdit::singleline(&mut self.token).password(true).desired_width(260.0)), "auth_token");
            if ui.button(t.token_gen).clicked() {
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
            ui.label(t.token_client);
        }
    }

    fn profile_radios_ui(&mut self, ui: &mut egui::Ui, t: &Txt) {
        for (p, desc) in [
            (Profile::Observe, t.profile_observe),
            (Profile::Guided, t.profile_guided),
            (Profile::Full, t.profile_full),
        ] {
            with_tip(ui.radio_value(&mut self.profile, p, desc), "profile");
        }
    }

    fn autostart_row_ui(&mut self, ui: &mut egui::Ui, t: &Txt) {
        ui.horizontal(|ui| {
            let resp = toggle_switch(ui, &mut self.autostart);
            ui.label(t.autostart_label);
            if resp.changed() {
                if let Err(e) = set_autostart_task(self.autostart) {
                    self.saved_note = e;
                    self.autostart = autostart_task_present();
                }
            }
        });
        ui.label(egui::RichText::new(t.autostart_note).weak());
    }

    fn network_path_ui(&mut self, ui: &mut egui::Ui, t: &Txt) {
        let net = self.net_info.clone();
        for (val, label) in [
            ("loopback", t.path_loopback),
            ("lan", t.path_lan),
            ("mesh", t.path_mesh),
        ] {
            ui.radio_value(&mut self.network_path, val.to_string(), label);
        }
        if self.network_path == "auto" {
            ui.label(egui::RichText::new(t.path_auto_note).weak());
        }
        match &net.lan_ip {
            Some(ip) => {
                ui.label(format!("{} LAN: {ip}", t.net_detected));
            }
            None => {
                ui.label(format!("{} LAN: {}", t.net_detected, t.net_not_detected));
            }
        }
        for p in &net.providers {
            let state = if let Some(ip) = &p.ip {
                match &p.dns_name {
                    Some(d) => format!("{ip} ({d})"),
                    None => ip.clone(),
                }
            } else if p.installed {
                t.net_detected.to_string()
            } else {
                t.net_not_detected.to_string()
            };
            ui.horizontal(|ui| {
                ui.label(format!("{}: {}", p.label, state));
                if !p.installed
                    && ui
                        .button(format!("{} {}", t.net_get, p.label))
                        .clicked()
                {
                    open_url(provider_download_url(p.kind));
                }
            });
            if self.network_path == "mesh" {
                ui.radio_value(&mut self.mesh_provider, p.kind.to_string(), p.label);
            }
        }
        let url = self.canonical_url();
        ui.horizontal(|ui| {
            ui.label(format!("{} {url}", t.net_canonical));
            if ui.button(t.token_copy).clicked() {
                ui.ctx().copy_text(url.clone());
            }
            if ui.button(t.net_redetect).clicked() {
                self.net_info = crate::server::detect_network();
            }
        });
    }

    fn wiz_start_suggest(&mut self) {
        self.esc_provider = "https://openrouter.ai/api/v1".to_string();
        self.wiz_cloud_active = true;
        self.wiz_cloud_slot = 0;
        self.wiz_cloud_phase = 0;
        self.esc_fetch_models(0);
    }

    fn wiz_advance_slot(&mut self) {
        if self.wiz_cloud_slot < 3 {
            self.wiz_cloud_slot += 1;
            self.wiz_cloud_phase = 0;
            let slot = self.wiz_cloud_slot;
            self.esc_fetch_models(slot);
        } else {
            self.wiz_cloud_active = false;
        }
    }

    fn cloud_slot_state(&self, slot: usize) -> String {
        let model = self.esc_models[slot].trim();
        if model.is_empty() {
            return "—".to_string();
        }
        match &self.esc_tests[slot] {
            Some(r) if r.ok => format!("{model} — OK {} ms", r.latency_ms),
            Some(r) => format!(
                "{model} — FAILED {}",
                plain_fail_reason(r.error.as_deref().unwrap_or_default())
            ),
            None => model.to_string(),
        }
    }

    fn setup_wizard_ui(&mut self, ui: &mut egui::Ui, t: &Txt) {
        subheader(ui, t.wiz_step1);
        self.profile_radios_ui(ui, t);
        ui.separator();
        subheader(ui, t.wiz_step2);
        self.network_path_ui(ui, t);
        ui.separator();
        subheader(ui, t.wiz_step3);
        self.token_row_ui(ui, t);
        check_toggle_row(ui, &mut self.oauth_only, t.oauth_only_label, "auth_token");
        ui.separator();
        subheader(ui, t.wiz_step4);
        ui.label(egui::RichText::new(t.cloud_wiz_note).weak());
        ui.add_space(4.0);
        let slot_labels = [
            t.slot_vision_label,
            t.slot_decision_text_label,
            t.slot_decision_image_label,
            t.slot_embedding_label,
        ];
        for slot in 0..4 {
            ui.label(format!("{} {}", slot_labels[slot], self.cloud_slot_state(slot)));
        }
        ui.horizontal(|ui| {
            let busy = self.esc_pending.is_some() || self.wiz_cloud_active;
            if ui
                .add_enabled(!busy, egui::Button::new(t.cloud_suggest_btn))
                .clicked()
            {
                self.wiz_start_suggest();
            }
            if ui.button(t.cloud_open_tab).clicked() {
                self.settings_tab = SettingsTab::Cloud;
            }
        });
        toggle_row(ui, "esc_enabled", &mut self.esc_enabled);
        ui.separator();
        subheader(ui, t.wiz_step5);
        ui.label(egui::RichText::new(t.golive_note).weak());
        let gate_ready = !self.token.trim().is_empty() || self.oauth_only;
        if ui
            .add_enabled(gate_ready && !self.serving_started, egui::Button::new(t.golive_btn))
            .clicked()
        {
            self.serving_started = true;
            if !self.oauth_clients.is_empty() {
                self.setup_done = true;
            }
            self.save();
        }
        if self.serving_started {
            ui.label(format!("{} {}", t.net_canonical, self.canonical_url()));
        }
        ui.separator();
        subheader(ui, t.wiz_step6);
        if self.oauth_clients.is_empty() {
            ui.label(egui::RichText::new(t.client_waiting).weak());
        } else {
            for c in &self.oauth_clients {
                ui.label(format!("{} {} ({})", t.client_connected, c.client_name, c.scope));
            }
        }
        ui.label(egui::RichText::new(t.client_oauth_note).weak());
        ui.separator();
        subheader(ui, t.wiz_step7);
        self.autostart_row_ui(ui, t);
    }

    fn setup_steady_ui(&mut self, ui: &mut egui::Ui, t: &Txt) {
        subheader(ui, t.wiz_step2);
        self.network_path_ui(ui, t);
        ui.separator();
        subheader(ui, t.wiz_step3);
        self.token_row_ui(ui, t);
        check_toggle_row(ui, &mut self.oauth_only, t.oauth_only_label, "auth_token");
        check_toggle_row(ui, &mut self.serving_started, t.serving_label, "auth_token");
        ui.separator();
        subheader(ui, t.wiz_step1);
        self.profile_radios_ui(ui, t);
        ui.separator();
        subheader(ui, t.wiz_step4);
        if self.esc_enabled {
            let slot_labels = [
                t.slot_vision_label,
                t.slot_decision_text_label,
                t.slot_decision_image_label,
                t.slot_embedding_label,
            ];
            for slot in 0..4 {
                ui.label(format!("{} {}", slot_labels[slot], self.cloud_slot_state(slot)));
            }
        } else {
            ui.label(if is_ja() {
                "クラウドモデル支援はオフです。"
            } else {
                "Cloud model assist is off."
            });
        }
        if ui.button(t.cloud_open_tab).clicked() {
            self.settings_tab = SettingsTab::Cloud;
        }
        ui.separator();
        subheader(ui, t.wiz_step7);
        self.autostart_row_ui(ui, t);
        ui.separator();
        with_tip(subheader(ui, t.tokens_heading), "scoped_tokens");
        let mut revoke_client: Option<String> = None;
        if self.oauth_clients.is_empty() {
            ui.label(t.token_none);
        }
        for c in &self.oauth_clients {
            ui.horizontal(|ui| {
                let short: String = c.client_id.chars().take(8).collect();
                ui.label(format!("{} - {} - {}", c.client_name, c.scope, short));
                if ui.button(t.token_revoke).clicked() {
                    revoke_client = Some(c.client_id.clone());
                }
            });
        }
        if let Some(cid) = revoke_client {
            let store = crate::oauth::OAuthStore::new(crate::oauth::store_path());
            store.delete_client(&cid);
            self.oauth_clients = store.list_clients();
        }
        let mut revoke_token: Option<usize> = None;
        for (i, rec) in self.scoped_tokens.iter().enumerate() {
            ui.horizontal(|ui| {
                let short: String = rec.hash.chars().take(8).collect();
                ui.label(format!("{} - {} - {}", rec.name, rec.profile, short));
                if ui.button(t.token_revoke).clicked() {
                    revoke_token = Some(i);
                }
            });
        }
        if let Some(i) = revoke_token {
            self.scoped_tokens.remove(i);
            self.persist_tokens();
        }
    }

    fn setup_tab_ui(&mut self, ui: &mut egui::Ui, t: &Txt) {
        subheader(ui, t.server_heading);
        let status_line = self.status.clone();
        ui.label(egui::RichText::new(status_line).size(15.0).strong());
        ui.add_space(4.0);
        if self.setup_done {
            self.setup_steady_ui(ui, t);
        } else {
            self.setup_wizard_ui(ui, t);
        }
        collapsible_section(ui, t.advanced_conn_heading, Some(t.advanced_conn_note), |ui| {
            toggle_row(ui, "loopback_only", &mut self.loopback_only);
            toggle_row(ui, "serve_loopback", &mut self.serve_loopback);
            ui.horizontal(|ui| {
                ui.label(t.server_host_label);
                with_tip(ui.add(egui::TextEdit::singleline(&mut self.server_host).desired_width(160.0)), "server_host");
            });
            ui.horizontal(|ui| {
                ui.label(t.server_port_label);
                with_tip(ui.add(egui::TextEdit::singleline(&mut self.server_port).desired_width(80.0)), "server_port");
            });
            ui.horizontal(|ui| {
                ui.label(t.server_public_url_label);
                with_tip(ui.add(egui::TextEdit::singleline(&mut self.server_public_url).desired_width(260.0)), "server_public_url");
            });
            ui.label(t.server_bind_note);
        });
    }
}

impl eframe::App for SettingsApp {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        // Mockup glass backdrop: a vertical gradient painted behind
        // the transparent panels.
        {
            let rect = ctx.screen_rect();
            let top = egui::Color32::from_rgb(44, 58, 76);
            let mid = egui::Color32::from_rgb(33, 43, 56);
            let bot = egui::Color32::from_rgb(23, 31, 41);
            let mut mesh = egui::epaint::Mesh::default();
            let (x0, x1) = (rect.left(), rect.right());
            let (y0, ym, y1) = (rect.top(), rect.top() + rect.height() * 0.45, rect.bottom());
            for (y, c) in [(y0, top), (ym, mid), (y1, bot)] {
                mesh.vertices.push(egui::epaint::Vertex { pos: egui::pos2(x0, y), uv: egui::epaint::WHITE_UV, color: c });
                mesh.vertices.push(egui::epaint::Vertex { pos: egui::pos2(x1, y), uv: egui::epaint::WHITE_UV, color: c });
            }
            mesh.indices.extend([0, 1, 2, 2, 1, 3, 2, 3, 4, 4, 3, 5]);
            ctx.layer_painter(egui::LayerId::background()).add(egui::Shape::mesh(mesh));
        }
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
            .frame(egui::Frame::new().fill(egui::Color32::from_rgba_premultiplied(11, 16, 23, 130)).inner_margin(egui::Margin::symmetric(14, 10)))
            .exact_height(52.0)
            .show(ctx, |ui| {
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    if ui.button(t.save).clicked() {
                        self.save();
                    }
                    if ui.button(t.close).clicked() {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
                    }
                    ui.label(&self.saved_note);
                    ui.centered_and_justified(|ui| {
                        ui.label(egui::RichText::new(&self.status).size(12.5).weak());
                    });
                });
            });


        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL | egui::Modifiers::SHIFT, egui::Key::Tab)) {
            let pos = SECTIONS.iter().position(|s| s.tab == self.settings_tab).unwrap_or(0);
            self.settings_tab = SECTIONS[(pos + SECTIONS.len() - 1) % SECTIONS.len()].tab;
        } else if ctx.input_mut(|i| i.consume_key(egui::Modifiers::CTRL, egui::Key::Tab)) {
            let pos = SECTIONS.iter().position(|s| s.tab == self.settings_tab).unwrap_or(0);
            self.settings_tab = SECTIONS[(pos + 1) % SECTIONS.len()].tab;
        }
        egui::SidePanel::left("settings-tabs").resizable(false).default_width(232.0)
            .frame(egui::Frame::new().fill(egui::Color32::from_rgba_premultiplied(11, 16, 23, 130)).inner_margin(egui::Margin::same(10)))
            .show(ctx, |ui| {
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(egui::vec2(34.0, 34.0), egui::Sense::hover());
                ui.painter().rect_filled(rect, 9.0, egui::Color32::from_rgb(59, 130, 246));
                ui.painter().text(rect.center(), egui::Align2::CENTER_CENTER, "A", egui::FontId::new(19.0, egui::FontFamily::Proportional), egui::Color32::WHITE);
                ui.label(egui::RichText::new("AniMachina").size(17.0).color(egui::Color32::from_rgb(159, 176, 193)));
            });
            ui.add_space(16.0);
            for sec in SECTIONS {
                let selected = self.settings_tab == sec.tab;
                let (rect, resp) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 46.0), egui::Sense::click());
                if selected {
                    ui.painter().rect_filled(rect, 10.0, egui::Color32::from_rgb(43, 66, 94));
                    let bar = egui::Rect::from_min_size(rect.min, egui::vec2(4.0, rect.height()));
                    ui.painter().rect_filled(bar, 2.0, egui::Color32::from_rgb(96, 165, 250));
                } else if resp.hovered() {
                    ui.painter().rect_filled(rect, 10.0, egui::Color32::from_rgba_premultiplied(255, 255, 255, 14));
                }
                ui.painter().text(egui::pos2(rect.left() + 26.0, rect.center().y), egui::Align2::CENTER_CENTER, sec.icon, egui::FontId::new(17.0, egui::FontFamily::Proportional), egui::Color32::from_rgb(233, 238, 243));
                let label_color = if selected { egui::Color32::WHITE } else { egui::Color32::from_rgb(203, 213, 225) };
                ui.painter().text(egui::pos2(rect.left() + 48.0, rect.center().y), egui::Align2::LEFT_CENTER, sec.tab.title(t), egui::FontId::new(15.5, egui::FontFamily::Proportional), label_color);
                if resp.clicked() {
                    self.settings_tab = sec.tab;
                }
                ui.add_space(4.0);
            }
        });

        egui::CentralPanel::default().frame(egui::Frame::new().fill(egui::Color32::TRANSPARENT).inner_margin(egui::Margin { left: 20, right: 20, top: 14, bottom: 10 })).show(ctx, |ui| {
            let sec_title = SECTIONS.iter().find(|s| s.tab == self.settings_tab).map(|s| s.tab.title(t)).unwrap_or(t.window_title);
            ui.heading(sec_title);
            ui.label(egui::RichText::new(section_subtitle(self.settings_tab)).size(15.0).weak());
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

            let tab = self.settings_tab;
            egui::ScrollArea::vertical().show(ui, |ui| {
                if tab == SettingsTab::Profiles {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.profile_heading);
                for (p, desc) in [
                    (Profile::Observe, t.profile_observe),
                    (Profile::Guided, t.profile_guided),
                    (Profile::Full, t.profile_full),
                ] {
                    with_tip(ui.radio_value(&mut self.profile, p, desc), "profile");
                }
                });
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Profiles && self.profile == Profile::Guided {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.allow_heading);
                ui.label(t.allow_desc);
                let mut toggle: Vec<(String, bool)> = Vec::new();
                for (proc, title) in self.running.clone() {
                    let mut checked = self.allow.contains(&proc.to_lowercase());
                    let label = if title.is_empty() {
                        proc.clone()
                    } else {
                        format!("{proc} — {title}")
                    };
                    if with_tip(ui.checkbox(&mut checked, label), "allow_processes").changed() {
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
                        if with_tip(ui
                            .checkbox(
                                &mut checked,
                                format!("{proc}{}", t.not_running_suffix),
                            ), "allow_processes")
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
                    ui.add(egui::TextEdit::singleline(&mut self.manual_add).desired_width(180.0));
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
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Profiles {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.tab_profiles);
                toggle_row(ui, "protected_tier1_hard_deny", &mut self.protected_tier1_hard_deny);
                toggle_row(ui, "protected_quarantine", &mut self.protected_quarantine);
                subheader(ui, t.protected_paths_heading);
                stepper_row(ui, "protected_mass_count", &mut self.protected_mass_count, 0, 10000000, "items", 100);
                stepper_row(ui, "protected_mass_bytes", &mut self.protected_mass_bytes, 0, 1099511627776, "bytes", 1048576);
                });
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Control {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.safety_heading);
                toggle_row(ui, "block_win_keys", &mut self.block_win_keys);
                toggle_row(ui, "require_local_arm", &mut self.require_local_arm);
                });
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Control {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.tab_control);
                setting_row(ui, "gui_gate", |ui| {
                    let inner = egui::ComboBox::from_id_salt("gui-gate")
                        .selected_text(self.gui_gate.as_str())
                        .show_ui(ui, |ui| {
                            for v in [crate::config::GuiGate::Auto, crate::config::GuiGate::On, crate::config::GuiGate::AlwaysConfirm, crate::config::GuiGate::Off] {
                                ui.selectable_value(&mut self.gui_gate, v, v.as_str());
                            }
                        });
                    with_tip(inner.response, "gui_gate")
                });
                setting_row(ui, "operator_hotkey", |ui| with_tip(ui.add(egui::TextEdit::singleline(&mut self.operator_hotkey).desired_width(200.0)), "operator_hotkey"));
                setting_row(ui, "suspend_scope", |ui| {
                    let inner = egui::ComboBox::from_id_salt("suspend-scope")
                        .selected_text(self.suspend_scope.as_str())
                        .show_ui(ui, |ui| {
                            for v in [crate::config::SuspendScope::Input, crate::config::SuspendScope::AllActions] {
                                ui.selectable_value(&mut self.suspend_scope, v, v.as_str());
                            }
                        });
                    with_tip(inner.response, "suspend_scope")
                });
                setting_row(ui, "handoff_prompt", |ui| {
                    let inner = egui::ComboBox::from_id_salt("handoff-prompt")
                        .selected_text(self.handoff_prompt.clone())
                        .show_ui(ui, |ui| {
                            for v in ["auto", "off"] {
                                ui.selectable_value(&mut self.handoff_prompt, v.to_string(), v);
                            }
                        });
                    with_tip(inner.response, "handoff_prompt")
                });
                collapsible_section(ui, t.timing_heading, None, |ui| {
                    stepper_row(ui, "gate_idle_seconds", &mut self.gate_idle_seconds, 0, 3600, "seconds", 10);
                    stepper_row(ui, "handoff_idle_threshold", &mut self.handoff_idle_threshold_s, 0, 3600, "seconds", 10);
                    stepper_row(ui, "handoff_timeout", &mut self.handoff_timeout_s, 1, 600, "seconds", 1);
                    stepper_row(ui, "handoff_cooldown", &mut self.handoff_cooldown_s, 0, 86400, "seconds", 30);
                    stepper_row(ui, "failsafe_silence", &mut self.failsafe_silence_s, 0, 3600, "seconds", 1);
                    slider_block_row(ui, "control_idle", &mut self.control_idle_s, 1, 300, "s");
                });
                });
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Privacy {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.audit_heading);
                    setting_row(ui, "audit_enabled", |ui| {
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
                        with_tip(toggle_switch(ui, &mut self.audit_enabled), "audit_enabled")
                    });
                    ui.label(format!(
                    "{}{}",
                    t.audit_path_prefix,
                    config::audit_path().display()
                ));
                toggle_row(ui, "audit_frames", &mut self.audit_frames);
                collapsible_section(ui, t.storage_limits_heading, None, |ui| {
                    setting_row(ui, "audit_frame_max", |ui| with_tip(ui.add(egui::DragValue::new(&mut self.audit_frame_max).range(0..=1000)), "audit_frame_max"));
                    stepper_row(ui, "audit_max_bytes", &mut self.audit_max_bytes, 0, 1099511627776, "bytes", 1048576);
                    stepper_row(ui, "captures_ttl", &mut self.captures_ttl_s, 0, 86400, "seconds", 60);
                    stepper_row(ui, "captures_max_bytes", &mut self.captures_max_bytes, 0, 1099511627776, "bytes", 16777216);
                });
                });
                }

                if tab == SettingsTab::General || tab == SettingsTab::Profiles {
                ui.add_space(10.0);
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                if tab == SettingsTab::General {
                self.setup_tab_ui(ui, t);


                }
                ui.add_space(10.0);
                if tab == SettingsTab::Profiles {
                ui.separator();
                with_tip(subheader(ui, t.tokens_heading), "scoped_tokens");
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
                }
                });
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Cloud {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.esc_heading);
                toggle_row(ui, "esc_enabled", &mut self.esc_enabled);
                if self.esc_enabled {
                ui.horizontal(|ui| {
                    ui.label(t.esc_provider_label);
                    with_tip(ui.text_edit_singleline(&mut self.esc_provider), "esc_provider");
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
                check_toggle_row(ui, &mut self.esc_trig_miss, t.esc_trig_miss, "esc_triggers");
                check_toggle_row(ui, &mut self.esc_trig_lowconf, t.esc_trig_lowconf, "esc_triggers");
                check_toggle_row(ui, &mut self.esc_trig_manual, t.esc_trig_manual, "esc_triggers");
                check_toggle_row(ui, &mut self.esc_region_only, t.esc_region_only, "esc_region_only");
                collapsible_section(ui, t.limits_cache_heading, None, |ui| {
                    toggle_row(ui, "esc_assist_trimming", &mut self.esc_trim_via);
                    stepper_row(ui, "esc_trim_threshold", &mut self.esc_trim_threshold_chars, 0, 1000000, "chars", 1000);
                    stepper_row(ui, "esc_cache_ttl", &mut self.esc_cache_ttl_s, 0, 86400, "seconds", 60);
                    setting_row(ui, "esc_cache_entries", |ui| with_tip(ui.add(egui::DragValue::new(&mut self.esc_cache_max_entries).range(0..=100000)), "esc_cache_entries"));
                    stepper_row(ui, "esc_calls_minute", &mut self.esc_max_calls_per_minute, 0, 100000, "/min", 10);
                    stepper_row(ui, "esc_calls_operation", &mut self.esc_max_calls_per_operation, 0, 100000, "/op", 10);
                });
                }
                });
                }
                let slot_labels = [
                    t.slot_vision_label,
                    t.slot_decision_text_label,
                    t.slot_decision_image_label,
                    t.slot_embedding_label,
                ];
                if tab == SettingsTab::Cloud && self.esc_enabled {
                collapsible_section(ui, t.model_slots_heading, None, |ui| {
                for slot in 0..4 {
                    bare_section(ui, |ui| {
                        ui.set_width(ui.available_width());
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
                        with_tip(ui.add_enabled(
                            self.esc_custom[slot],
                            egui::TextEdit::singleline(&mut self.esc_endpoints[slot])
                                .desired_width(300.0),
                        ), "esc_models");
                    });
                    ui.horizontal(|ui| {
                        ui.label(t.esc_slot_key_label);
                        with_tip(ui.add_enabled(
                            self.esc_custom[slot],
                            egui::TextEdit::singleline(&mut self.esc_slot_key_inputs[slot])
                                .password(true)
                                .desired_width(200.0),
                        ), "esc_key");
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
                                let _esc_fb_inner = egui::ComboBox::from_id_salt(format!("esc-fb-{slot}-{entry}"))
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
                                    }); with_tip(_esc_fb_inner.response, "esc_fallbacks");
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
                        with_tip(ui.checkbox(
                            &mut self.esc_fallback_custom[slot][entry],
                            t.esc_custom_toggle,
                        ), "esc_custom");
                        ui.horizontal(|ui| {
                            ui.label(t.esc_endpoint_label);
                            with_tip(ui.add_enabled(
                                self.esc_fallback_custom[slot][entry],
                                egui::TextEdit::singleline(
                                    &mut self.esc_fallbacks[slot][entry].1,
                                )
                                .desired_width(300.0),
                            ), "esc_fallbacks");
                        });
                        ui.horizontal(|ui| {
                            ui.label(t.esc_slot_key_label);
                            with_tip(ui.add_enabled(
                                self.esc_fallback_custom[slot][entry],
                                egui::TextEdit::singleline(
                                    &mut self.esc_fallback_key_inputs[slot][entry],
                                )
                                .password(true)
                                .desired_width(200.0),
                            ), "esc_key");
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
                });
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Profiles {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.browser_heading);
                toggle_row(ui, "browser_enabled", &mut self.browser_enabled);
                if self.browser_enabled {
                ui.horizontal(|ui| {
                    ui.label(t.browser_port_label);
                    with_tip(ui.add(
                        egui::TextEdit::singleline(&mut self.browser_port)
                            .desired_width(80.0),
                    ), "browser_port");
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
                            with_tip(ui.radio_value(&mut row.mode, m, m.as_str()), "browser_policies");
                        }
                    });
                }
                }
                ui.label(t.browser_note);
                });
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Overlay {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.overlay_heading);
                toggle_row(ui, "overlay_enabled", &mut self.overlay_enabled);
                toggle_row(ui, "preview_enabled", &mut self.preview_enabled);
            toggle_row(ui, "input_hint_banner", &mut self.input_hint_banner);
            setting_row(ui, "overlay_mode", |ui| {
                let inner = egui::ComboBox::from_id_salt("overlay-mode")
                    .selected_text(self.overlay_mode.clone())
                    .show_ui(ui, |ui| {
                        for v in ["input_only", "always", "off"] {
                            ui.selectable_value(&mut self.overlay_mode, v.to_string(), v);
                        }
                    });
                with_tip(inner.response, "overlay_mode")
            });
                });
                }

                ui.add_space(10.0);
                if tab == SettingsTab::Advanced {
                bare_section(ui, |ui| {
                    ui.set_width(ui.available_width());
                subheader(ui, t.tab_advanced);
                setting_row(ui, "file_roots", |ui| with_tip(ui.add(egui::TextEdit::multiline(&mut self.file_roots_text).desired_width(420.0).desired_rows(3)), "file_roots"));
                setting_row(ui, "default_input_method", |ui| {
                    let inner = egui::ComboBox::from_id_salt("default-input-method")
                        .selected_text(self.default_input_method.clone())
                        .show_ui(ui, |ui| {
                            for v in ["sendinput", "uia", "message"] {
                                ui.selectable_value(&mut self.default_input_method, v.to_string(), v);
                            }
                        });
                    with_tip(inner.response, "default_input_method")
                });
                setting_row(ui, "capture_backend", |ui| {
                    let inner = egui::ComboBox::from_id_salt("capture-backend")
                        .selected_text(self.capture_backend.clone())
                        .show_ui(ui, |ui| {
                            for v in ["auto", "dxgi", "gdi"] {
                                ui.selectable_value(&mut self.capture_backend, v.to_string(), v);
                            }
                        });
                    with_tip(inner.response, "capture_backend")
                });
                stepper_row(ui, "transfer_chunk", &mut self.transfer_chunk_bytes, 0, 67108864, "bytes", 1048576);
                stepper_row(ui, "transfer_resume", &mut self.transfer_resume_window_s, 0, 86400, "seconds", 60);
                toggle_row(ui, "refs_allow_re_resolve", &mut self.refs_allow_re_resolve);
                });
                }
            });

        });
    }
}

#[cfg(test)]
mod settings_registry_tests {
    use super::*;

    #[test]
    fn every_registered_setting_has_tooltip_text() {
        for m in SETTING_META {
            assert!(!m.tip_en.is_empty(), "missing EN tooltip for {}", m.id);
            assert!(!m.tip_ja.is_empty(), "missing JA tooltip for {}", m.id);
            assert!(!m.label_en.is_empty() && !m.label_ja.is_empty(), "missing label for {}", m.id);
            assert!(!m.desc_en.is_empty() && !m.desc_ja.is_empty(), "missing description for {}", m.id);
        }
    }

    #[test]
    fn meta_covers_inventory_exactly() {
        assert_eq!(SETTING_META.len(), INVENTORY_IDS.len());
        for id in INVENTORY_IDS {
            assert!(SETTING_META.iter().any(|m| m.id == *id), "missing meta for {id}");
        }
        for m in SETTING_META {
            assert!(INVENTORY_IDS.contains(&m.id), "uninventoried meta {}", m.id);
        }
    }

    #[test]
    fn meta_ids_unique_and_sections_complete() {
        let mut seen = std::collections::BTreeSet::new();
        for m in SETTING_META {
            assert!(seen.insert(m.id), "duplicate setting id {}", m.id);
        }
        assert_eq!(SECTIONS.len(), 7);
        let mut tabs = std::collections::BTreeSet::new();
        for s in SECTIONS {
            assert!(tabs.insert(s.tab as u8), "duplicate section tab");
            assert!(!s.icon.is_empty());
        }
        for tab in [
            SettingsTab::General,
            SettingsTab::Profiles,
            SettingsTab::Control,
            SettingsTab::Overlay,
            SettingsTab::Cloud,
            SettingsTab::Privacy,
            SettingsTab::Advanced,
        ] {
            assert!(SETTING_META.iter().any(|m| m.tab == tab), "empty section {tab:?}");
        }
    }
}
