//! Unified cloud escalation (Addendum 2 B8 rewrite, Part D slots):
//! four model slots behind one off-by-default master switch — a
//! vision chat model, a text-only decision model, an image
//! decision model, and an embedding model. Nothing model-specific
//! is hardcoded: the operator picks models in settings, live
//! catalog lists and per-model capability records (D5) govern what
//! each slot accepts, and every slot has a synthetic test call
//! (D7). The standalone vision-escalation design (old config
//! section, endpoint field, and Credential Manager entry) is
//! discarded; the API key lives under the escalation credential
//! target and never approaches the audit log.
//!
//! Grounding stays in animachina: local UIA/OCR return measured
//! coordinates and text. The vision slot is the hard-read
//! escalation for `find_text` misses (documents included); the
//! image decision slot's box questions are the grounding fallback
//! for structureless surfaces, marked model-estimated by callers.
use crate::config::Config;
use std::collections::HashMap;
use std::io::Cursor;
use std::sync::Mutex;
use std::time::Instant;

/// The four cloud model slots. Each is a real model category,
/// not a tier: vision (chat), two decision flavors split by image
/// input, and embeddings.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum SlotKind {
    Vision,
    DecisionText,
    DecisionImage,
    Embedding,
}

impl SlotKind {
    pub const ALL: [SlotKind; 4] = [
        SlotKind::Vision,
        SlotKind::DecisionText,
        SlotKind::DecisionImage,
        SlotKind::Embedding,
    ];

    pub fn as_str(&self) -> &'static str {
        match self {
            SlotKind::Vision => "vision",
            SlotKind::DecisionText => "decision_text",
            SlotKind::DecisionImage => "decision_image",
            SlotKind::Embedding => "embedding",
        }
    }

    pub fn model_of<'a>(&self, cfg: &'a Config) -> &'a str {
        match self {
            SlotKind::Vision => &cfg.escalation_vision_model,
            SlotKind::DecisionText => &cfg.escalation_decision_model,
            SlotKind::DecisionImage => &cfg.escalation_image_decision_model,
            SlotKind::Embedding => &cfg.escalation_embedding_model,
        }
    }
}

/// Whether a find-miss (or explicit request) escalates to the
/// vision slot. Pure; mirrors the old vision triggers with the
/// slot's model presence as the configured check.
pub fn should_escalate(
    cfg: &Config,
    explicit: bool,
    miss: bool,
    nothing_readable: bool,
    trigger: &str,
) -> bool {
    if !cfg.escalation_enabled || cfg.escalation_vision_model.trim().is_empty() {
        return false;
    }
    if explicit {
        return true;
    }
    let has = |t: &str| cfg.escalation_triggers.iter().any(|x| x == t);
    (miss && has("find_miss"))
        || (nothing_readable && has("low_confidence"))
        || (trigger == "manual" && (has("manual") || has("manual_only")))
}

/// Vision quality-gate signals (Addendum 3 section 14): what
/// decided a vision-slot invocation. No model judges another
/// model's invocation; the gate is deterministic server code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum GateSignal {
    FindMiss,
    NothingReadable,
    Confusable,
    Disagreement,
}

impl GateSignal {
    pub fn as_str(&self) -> &'static str {
        match self {
            GateSignal::FindMiss => "find_miss",
            GateSignal::NothingReadable => "nothing_readable",
            GateSignal::Confusable => "confusable",
            GateSignal::Disagreement => "disagreement",
        }
    }
    /// The trigger switch that enables this signal.
    pub fn trigger(&self) -> &'static str {
        match self {
            GateSignal::FindMiss => "find_miss",
            GateSignal::NothingReadable | GateSignal::Confusable => "low_confidence",
            GateSignal::Disagreement => "disagreement",
        }
    }
}

/// Whether the gate may fire this signal: escalation on, a
/// vision chain configured, and (unless the client explicitly
/// asked) the signal's trigger enabled. A manual-only config
/// fires only on explicit requests. Pure.
pub fn gate_allows(cfg: &Config, explicit: bool, signal: GateSignal) -> bool {
    if !cfg.escalation_enabled || slot_chain(cfg, SlotKind::Vision).is_empty() {
        return false;
    }
    if explicit {
        return true;
    }
    cfg.escalation_triggers
        .iter()
        .any(|t| t == signal.trigger())
}

/// The specific adjudication question for a confusable-only
/// match (section 14): names the differing characters when
/// they align, else asks for the exact text. Pure.
pub fn confusable_question(query: &str, matched: &str) -> String {
    let q: Vec<char> = query.chars().collect();
    let m: Vec<char> = matched.chars().collect();
    if q.len() == m.len() {
        for (a, b) in q.iter().zip(m.iter()) {
            let al: String = a.to_lowercase().collect();
            let bl: String = b.to_lowercase().collect();
            if al != bl {
                return format!(
                    "In the text \"{matched}\", is the character '{a}' or '{b}'? Answer with the full exact word shown in the image."
                );
            }
        }
    }
    format!(
        "Read the exact text shown in this image that matches \"{query}\". Answer with the exact string, character for character."
    )
}

/// Ask the vision slot one specific question about an image
/// (quality-gate adjudication). Returns (answer, confidence,
/// answering model). Errors never contain the API key.
pub fn escalate_question(
    cfg: &Config,
    img: &image::RgbaImage,
    question: &str,
) -> Result<(String, f64, Option<String>), String> {
    if !cfg.escalation_enabled {
        return Err("escalation is disabled".to_string());
    }
    let prompt = format!(
        "Look at this image.\nQuestion: {question}\nRespond with JSON only: {{\"answer\": string, \"confidence\": number}} where answer is the exact text shown or the yes/no answer requested, and confidence is 0..1."
    );
    let outcome = chat_chain(cfg, SlotKind::Vision, &prompt, Some(img))?;
    let (answer, confidence) = parse_answer_json(&outcome.content)?;
    Ok((answer, confidence, Some(outcome.answered_model)))
}

/// Extract {answer, confidence} from a vision answer payload.
fn parse_answer_json(content: &str) -> Result<(String, f64), String> {
    let stripped = strip_think_blocks(content);
    let content = &stripped;
    let finish = content
        .find('{')
        .ok_or("vision answer has no JSON object")?;
    let end = content
        .rfind('}')
        .ok_or("vision answer JSON is unterminated")?;
    let v: serde_json::Value = serde_json::from_str(&content[finish..=end])
        .map_err(|e| format!("vision answer JSON: {e}"))?;
    let answer = v
        .get("answer")
        .and_then(|a| a.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let confidence = v.get("confidence").and_then(|c| c.as_f64()).unwrap_or(0.0);
    Ok((answer, confidence))
}

/// Plain-language failure reason for verification displays
/// (section 22): maps provider error text to one short reason
/// the block can show. Pure.
/// Remove <think>...</think> and <thinking>...</thinking>
/// blocks reasoning models emit inside content, so answer
/// parsers see only the final answer. Unclosed blocks are
/// left alone. Pure.
fn strip_think_blocks(content: &str) -> String {
    let mut out = content.to_string();
    for open in ["<think>", "<thinking>"] {
        let close = open.replace('<', "</");
        while let Some(i) = out.find(open) {
            match out[i..].find(&close) {
                Some(j) => {
                    out.replace_range(i..i + j + close.len(), " ");
                }
                None => break,
            }
        }
    }
    out
}

/// Answer text for battery judging: the JSON answer field
/// when the model complied, else the raw (think-stripped,
/// quote-trimmed) content. VL models often answer in prose
/// despite a JSON-only instruction; the battery tests image
/// comprehension, not JSON compliance. Pure.
fn battery_answer_text(content: &str) -> String {
    let stripped = strip_think_blocks(content);
    if let Ok((answer, _)) = parse_answer_json(&stripped) {
        return answer;
    }
    stripped
        .trim()
        .trim_matches(|c| c == '"' || c == '`')
        .trim()
        .to_string()
}

pub fn plain_error_reason(err: &str) -> String {
    let low = err.to_lowercase();
    if low.contains("no api key") {
        "no API key entered".to_string()
    } else if low.contains("not configured") {
        "model is not configured".to_string()
    } else if low.contains("401")
        || low.contains("403")
        || low.contains("unauthorized")
        || low.contains("api key")
        || low.contains("rejected")
        || low.contains("failed to authenticate")
    {
        "provider rejected the API key".to_string()
    } else if low.contains("timed out") || low.contains("timeout") {
        "model did not answer in time".to_string()
    } else if low.contains("could not be established")
        || low.contains("connect")
        || low.contains("unreachable")
    {
        "provider unreachable".to_string()
    } else {
        "provider returned an error".to_string()
    }
}

pub fn provider_base(cfg: &Config) -> String {
    let b = cfg.escalation_provider.trim().trim_end_matches('/');
    if b.is_empty() {
        "https://openrouter.ai/api/v1".to_string()
    } else {
        b.to_string()
    }
}

/// The slot's custom endpoint, trimmed; empty when unset.
pub fn slot_custom_endpoint(cfg: &Config, kind: SlotKind) -> String {
    let s = match kind {
        SlotKind::Vision => &cfg.escalation_vision_endpoint,
        SlotKind::DecisionText => &cfg.escalation_decision_endpoint,
        SlotKind::DecisionImage => &cfg.escalation_image_decision_endpoint,
        SlotKind::Embedding => &cfg.escalation_embedding_endpoint,
    };
    s.trim().trim_end_matches('/').to_string()
}

/// Whether the slot opts into its custom endpoint and key.
/// Off: the slot ignores its custom boxes entirely and uses
/// the shared primary endpoint and key. On: the slot reads
/// only its custom endpoint and key.
pub fn slot_custom_enabled(cfg: &Config, kind: SlotKind) -> bool {
    match kind {
        SlotKind::Vision => cfg.escalation_vision_custom,
        SlotKind::DecisionText => cfg.escalation_decision_custom,
        SlotKind::DecisionImage => cfg.escalation_image_decision_custom,
        SlotKind::Embedding => cfg.escalation_embedding_custom,
    }
}

/// The base URL a slot actually calls: its custom endpoint
/// when the custom opt-in is on (even when the box is empty,
/// so a misconfiguration fails loudly instead of silently
/// falling back), else the shared provider base.
pub fn slot_endpoint(cfg: &Config, kind: SlotKind) -> String {
    if slot_custom_enabled(cfg, kind) {
        slot_custom_endpoint(cfg, kind)
    } else {
        provider_base(cfg)
    }
}

/// Credential Manager target for a slot's own API key.
pub fn slot_cred_target(kind: SlotKind) -> &'static str {
    match kind {
        SlotKind::Vision => "animachina-escalation-api-vision",
        SlotKind::DecisionText => "animachina-escalation-api-decision",
        SlotKind::DecisionImage => "animachina-escalation-api-decision-image",
        SlotKind::Embedding => "animachina-escalation-api-embedding",
    }
}

/// The API key for a slot call: a slot with the custom opt-in
/// on uses only its own key; otherwise the shared key.
pub fn slot_key(cfg: &Config, kind: SlotKind) -> Option<String> {
    if slot_custom_enabled(cfg, kind) {
        cred_get_named(slot_cred_target(kind))
    } else {
        cred_get()
    }
}

/// Whether a slot-specific key is stored (settings display).
pub fn slot_key_set(kind: SlotKind) -> bool {
    cred_get_named(slot_cred_target(kind)).is_some()
}

/// One resolved entry in a slot's model chain (section 21): a
/// model, the base URL it calls, and the key it calls with.
#[derive(Clone, Debug)]
pub struct SlotEntry {
    pub cred_index: usize,
    pub model: String,
    pub base: String,
    pub key: Option<String>,
}

/// One chain attempt, audit-logged by the chain runners.
#[derive(Clone, Debug)]
pub struct ChainAttempt {
    pub model: String,
    pub outcome: String,
}

pub fn entry_cred_target(kind: SlotKind, cred_index: usize) -> String {
    if cred_index == 0 {
        slot_cred_target(kind).to_string()
    } else {
        format!("{}-f{}", slot_cred_target(kind), cred_index)
    }
}

pub fn entry_key_set(kind: SlotKind, cred_index: usize) -> bool {
    cred_get_named(&entry_cred_target(kind, cred_index)).is_some()
}

/// Resolve one entry with an explicit custom toggle (fallback
/// parity with slots): enabled reads only its custom endpoint
/// and own key (an empty endpoint fails loudly, like a custom
/// slot); disabled ignores its endpoint box and inherits the
/// slot's effective endpoint and key.
pub fn make_entry_custom(
    cfg: &Config,
    kind: SlotKind,
    cred_index: usize,
    model: &str,
    endpoint_custom: &str,
    custom_enabled: bool,
) -> SlotEntry {
    if custom_enabled {
        SlotEntry {
            cred_index,
            model: model.trim().to_string(),
            base: endpoint_custom.trim().trim_end_matches('/').to_string(),
            key: cred_get_named(&entry_cred_target(kind, cred_index)),
        }
    } else {
        SlotEntry {
            cred_index,
            model: model.trim().to_string(),
            base: slot_endpoint(cfg, kind),
            key: slot_key(cfg, kind),
        }
    }
}

/// Resolve one entry from a bare endpoint string: a non-empty
/// endpoint is custom (with its own key), empty inherits the
/// slot's effective endpoint and key. Legacy implicit form of
/// make_entry_custom.
pub fn make_entry(
    cfg: &Config,
    kind: SlotKind,
    cred_index: usize,
    model: &str,
    endpoint_custom: &str,
) -> SlotEntry {
    let enabled = !endpoint_custom.trim().is_empty();
    make_entry_custom(cfg, kind, cred_index, model, endpoint_custom, enabled)
}

fn slot_fallbacks_of<'a>(
    cfg: &'a Config,
    kind: SlotKind,
) -> &'a [crate::config::EscalationFallback] {
    match kind {
        SlotKind::Vision => &cfg.escalation_vision_fallbacks,
        SlotKind::DecisionText => &cfg.escalation_decision_fallbacks,
        SlotKind::DecisionImage => &cfg.escalation_image_decision_fallbacks,
        SlotKind::Embedding => &cfg.escalation_embedding_fallbacks,
    }
}

/// The slot's ordered model chain: primary first, then its
/// fallbacks. Empty model ids are skipped; cred_index keeps
/// each entry's stable credential position.
pub fn slot_chain(cfg: &Config, kind: SlotKind) -> Vec<SlotEntry> {
    let mut out = Vec::new();
    let primary = kind.model_of(cfg);
    if !primary.trim().is_empty() {
        let custom = if slot_custom_enabled(cfg, kind) {
            slot_custom_endpoint(cfg, kind)
        } else {
            String::new()
        };
        out.push(make_entry(cfg, kind, 0, primary, &custom));
    }
    for (i, f) in slot_fallbacks_of(cfg, kind).iter().enumerate() {
        if f.model.trim().is_empty() {
            continue;
        }
        out.push(make_entry_custom(
            cfg,
            kind,
            i + 1,
            &f.model,
            &f.endpoint,
            f.custom,
        ));
    }
    out
}

fn audit_attempts(cfg: &Config, kind: SlotKind, attempts: &[ChainAttempt]) {
    if !cfg.audit_enabled {
        return;
    }
    for a in attempts {
        crate::audit::log_full(
            &crate::config::audit_path(),
            "escalation_chain",
            cfg.profile.as_str(),
            kind.as_str(),
            &serde_json::json!(format!(
                "model={:?} outcome={}",
                a.model, a.outcome
            )),
            None,
            a.outcome != "ok",
        );
    }
}

fn attempt_err(e: &str) -> String {
    e.chars().take(200).collect()
}

fn chain_exhausted(kind: SlotKind, attempts: &[ChainAttempt]) -> String {
    let detail: Vec<String> = attempts
        .iter()
        .map(|a| format!("{}: {}", a.model, a.outcome))
        .collect();
    format!("{} chain exhausted ({})", kind.as_str(), detail.join("; "))
}

/// The provider host for status reporting (never credentials).
pub fn endpoint_host(cfg: &Config) -> String {
    let b = provider_base(cfg);
    let rest = b
        .split("://")
        .nth(1)
        .unwrap_or(&b)
        .split('/')
        .next()
        .unwrap_or("");
    if rest.is_empty() {
        "unknown".to_string()
    } else {
        rest.to_string()
    }
}

// --- API key in Windows Credential Manager (escalation target) ---

const CRED_TARGET: &str = "animachina-escalation-api";

pub fn cred_get_named(target_name: &str) -> Option<String> {
    use windows::Win32::Security::Credentials::{
        CredReadW, CredFree, CREDENTIALW, CRED_TYPE_GENERIC,
    };
    let target: Vec<u16> = target_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
        if CredReadW(windows::core::PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None, &mut cred).is_err() {
            return None;
        }
        let c = &*cred;
        let blob = std::slice::from_raw_parts(
            c.CredentialBlob as *const u16,
            (c.CredentialBlobSize / 2) as usize,
        );
        let s = String::from_utf16_lossy(blob);
        CredFree(cred as *const std::ffi::c_void);
        let s = s.trim().to_string();
        if s.is_empty() { None } else { Some(s) }
    }
}

pub fn cred_get() -> Option<String> {
    cred_get_named(CRED_TARGET)
}

pub fn cred_set(key: &str) -> Result<(), String> {
    cred_set_named(CRED_TARGET, key)
}

pub fn cred_set_named(target_name: &str, key: &str) -> Result<(), String> {
    use windows::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };
    let mut target: Vec<u16> = target_name.encode_utf16().chain(std::iter::once(0)).collect();
    let mut blob: Vec<u16> = key.encode_utf16().collect();
    let mut cred = CREDENTIALW::default();
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = windows::core::PWSTR(target.as_mut_ptr());
    cred.CredentialBlobSize = (blob.len() * 2) as u32;
    cred.CredentialBlob = blob.as_mut_ptr() as *mut u8;
    cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
    unsafe {
        CredWriteW(&cred, 0).map_err(|e| format!("Credential Manager write failed: {e}"))?;
    }
    Ok(())
}

pub fn cred_delete() {
    cred_delete_named(CRED_TARGET)
}

pub fn cred_delete_named(target_name: &str) {
    use windows::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
    let target: Vec<u16> = target_name.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = CredDeleteW(windows::core::PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None);
    }
}

// --- HTTP over WinRT (same pattern the old vision escalator used) ---

fn ensure_winrt() {
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
    // Per-thread apartment init: RoInitialize is per-thread, so a
    // process-wide Once initialized only the first calling thread.
    // The windows crate caches the HttpClient activation factory
    // process-wide; when the creating thread (e.g. the short-lived
    // startup-probe thread) exited, its apartment teardown left
    // the cached factory dangling and the next activation crashed
    // with an access violation. The main thread anchors the
    // process MTA for the process lifetime (ensure_winrt_main_thread
    // from fn main); every HTTP-calling thread initializes its own
    // apartment here.
    thread_local! {
        static INIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }
    INIT.with(|c| {
        if !c.get() {
            let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
            c.set(true);
        }
    });
}

/// Anchor the process MTA on the main thread for the whole
/// process lifetime (called once from fn main).
pub fn ensure_winrt_main_thread() {
    ensure_winrt();
}

static WINRT_HTTP_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

/// Serialize WinRT HTTP calls: HttpClient activation goes
/// through the windows crate's lazily cached generic factory,
/// and concurrent first use from two threads (e.g. the startup
/// slot probes racing a verify_slots call) crashed the process
/// with an access violation inside the factory vtable call.
/// One lock around the whole exchange is cheap insurance;
/// cloud calls are network-bound and rare.
fn http_request(
    method: &str,
    url: &str,
    body: Option<String>,
    auth_key: Option<String>,
) -> Result<String, String> {
    let _guard = WINRT_HTTP_LOCK
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    http_request_inner(method, url, body, auth_key)
}

fn http_request_inner(
    method: &str,
    url: &str,
    body: Option<String>,
    auth_key: Option<String>,
) -> Result<String, String> {
    use windows::core::HSTRING;
    use windows::Foundation::Uri;
    use windows::Storage::Streams::UnicodeEncoding;
    use windows::Web::Http::{
        HttpClient, HttpMethod, HttpRequestMessage, HttpStringContent, HttpStatusCode,
    };
    ensure_winrt();
    let client = HttpClient::new().map_err(|e| format!("provider http client: {e}"))?;
    let uri = Uri::CreateUri(&HSTRING::from(url))
        .map_err(|e| format!("provider url {url}: {e}"))?;
    let method_obj = if method == "POST" {
        HttpMethod::Post()
    } else {
        HttpMethod::Get()
    }
    .map_err(|e| format!("provider method: {e}"))?;
    let request =
        HttpRequestMessage::new().map_err(|e| format!("provider request: {e}"))?;
    request
        .SetMethod(&method_obj)
        .map_err(|e| format!("provider method set: {e}"))?;
    request
        .SetRequestUri(&uri)
        .map_err(|e| format!("provider uri set: {e}"))?;
    if let Some(key) = &auth_key {
        if !key.trim().is_empty() {
            request
                .Headers()
                .map_err(|e| format!("provider headers: {e}"))?
                .Append(
                    &HSTRING::from("Authorization"),
                    &HSTRING::from(format!("Bearer {}", key.trim())),
                )
                .map_err(|e| format!("provider auth header: {e}"))?;
        }
    }
    if let Some(b) = body {
        let content = HttpStringContent::CreateFromStringWithEncodingAndMediaType(
            &HSTRING::from(b),
            UnicodeEncoding::Utf8,
            &HSTRING::from("application/json"),
        )
        .map_err(|e| format!("provider body: {e}"))?;
        request
            .SetContent(&content)
            .map_err(|e| format!("provider content: {e}"))?;
    }
    let response = client
        .SendRequestAsync(&request)
        .map_err(|e| format!("provider send: {e}"))?
        .join()
        .map_err(|e| format!("provider http call failed: {e}"))?;
    let status = response
        .StatusCode()
        .map_err(|e| format!("provider status: {e}"))?;
    let text = response
        .Content()
        .map_err(|e| format!("provider response content: {e}"))?
        .ReadAsStringAsync()
        .map_err(|e| format!("provider read start: {e}"))?
        .join()
        .map_err(|e| format!("provider read: {e}"))?
        .to_string();
    if status != HttpStatusCode::Ok {
        let snippet: String = text.chars().take(300).collect();
        return Err(format!("provider returned {status:?}: {snippet}"));
    }
    Ok(text)
}

fn http_get_k(url: &str, key: Option<String>) -> Result<String, String> {
    http_request("GET", url, None, key)
}

fn http_post_k(url: &str, body: String, key: Option<String>) -> Result<String, String> {
    http_request("POST", url, Some(body), key)
}

fn http_get(url: &str) -> Result<String, String> {
    http_get_k(url, cred_get())
}

pub fn png_b64(img: &image::RgbaImage) -> String {
    use image::ImageEncoder;
    let mut png = Vec::new();
    image::codecs::png::PngEncoder::new(&mut Cursor::new(&mut png))
        .write_image(img.as_raw(), img.width(), img.height(), image::ExtendedColorType::Rgba8)
        .expect("png encode");
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(png)
}

/// A synthetic image for slot test calls (no screen
/// content). At 512px it clears the Jev per-side minimum
/// of 256px (Multimodal Decisions guide, Limits) and the
/// Microsoft-Decision-1.1 minimum of 280px.
pub fn synthetic_test_image() -> image::RgbaImage {
    let mut img = image::RgbaImage::from_pixel(512, 512, image::Rgba([237, 201, 81, 255]));
    for y in 248..264 {
        for x in 248..264 {
            img.put_pixel(x, y, image::Rgba([40, 40, 40, 255]));
        }
    }
    img
}

// --- Vision slot chat call ---

#[derive(Debug, Clone, PartialEq)]
pub struct VisionAnswer {
    pub found: bool,
    pub text: String,
    pub x: f64,
    pub y: f64,
    pub confidence: f64,
    /// The model the provider said answered (None when absent).
    pub answered_model: Option<String>,
}

/// Token usage from one provider response body, zero-filled
/// where the provider reports none.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
}

fn usage_from_value(outer: &serde_json::Value) -> TokenUsage {
    let u = outer.get("usage");
    let get = |keys: &[&str]| -> u64 {
        keys.iter()
            .find_map(|k| u.and_then(|x| x.get(*k)).and_then(|v| v.as_u64()))
            .unwrap_or(0)
    };
    let cache_read = u
        .and_then(|x| x.get("prompt_tokens_details"))
        .and_then(|d| d.get("cached_tokens"))
        .and_then(|v| v.as_u64())
        .or_else(|| {
            u.and_then(|x| x.get("cache_read_input_tokens"))
                .and_then(|v| v.as_u64())
                .or_else(|| Some(get(&["cache_read"])))
        })
        .unwrap_or(0);
    TokenUsage {
        input: get(&["prompt_tokens", "input_tokens"]),
        output: get(&["completion_tokens", "output_tokens"]),
        cache_read,
    }
}

/// Extract the chat completion text plus the answering model
/// from a provider response body.
fn extract_content(body: &str) -> Result<(String, Option<String>), String> {
    let (content, answered, _) = extract_content_usage(body)?;
    Ok((content, answered))
}

fn extract_content_usage(
    body: &str,
 ) -> Result<(String, Option<String>, TokenUsage), String> {
    let outer: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("vision response not JSON: {e}"))?;
    let content = outer
        .get("choices")
        .and_then(|c| c.get(0))
        .and_then(|c| c.get("message"))
        .and_then(|m| m.get("content"))
        .and_then(|c| c.as_str())
        .ok_or_else(|| format!("vision response has no content: {}", body.chars().take(200).collect::<String>()))?
        .to_string();
    let answered = outer.get("model").and_then(|m| m.as_str()).map(|s| s.to_string());
    let usage = usage_from_value(&outer);
    Ok((content, answered, usage))
}

/// Parse a vision-slot response body into a structured answer.
pub fn parse_answer(body: &str) -> Result<VisionAnswer, String> {
    let (content, answered) = extract_content(body)?;
    let content = strip_think_blocks(&content);
    let finish = content.find('{').ok_or("vision answer has no JSON object")?;
    let end = content.rfind('}').ok_or("vision answer JSON is unterminated")?;
    let v: serde_json::Value = serde_json::from_str(&content[finish..=end])
        .map_err(|e| format!("vision answer JSON: {e}"))?;
    let text = v.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
    let found = v
        .get("found")
        .and_then(|f| f.as_bool())
        .unwrap_or(!text.is_empty());
    if !found && text.is_empty() {
        return Ok(VisionAnswer {
            found: false,
            text,
            x: 0.0,
            y: 0.0,
            confidence: 0.0,
            answered_model: answered,
        });
    }
    let x = v.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0);
    let y = v.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0);
    let confidence = v.get("confidence").and_then(|n| n.as_f64()).unwrap_or(0.0);
    Ok(VisionAnswer { found: true, text, x, y, confidence, answered_model: answered })
}

/// One chat completion against the vision slot. When a capability
/// record is supplied, request parameters the model does not
/// support are dropped (each drop reported in the returned
/// adaptations list) and the output cap uses the supported
/// parameter name. Without a record, the legacy temperature and
/// max_tokens pair is sent unchanged.
fn chat_entry(
    entry: &SlotEntry,
    model: &str,
    prompt: &str,
    image: Option<&image::RgbaImage>,
    record: Option<&CapabilityRecord>,
    max_tokens: u32,
) -> Result<(String, Option<String>, Vec<String>, TokenUsage), String> {
    let mut content = vec![serde_json::json!({"type": "text", "text": prompt})];
    if let Some(img) = image {
        content.push(serde_json::json!({
            "type": "image_url",
            "image_url": {"url": format!("data:image/png;base64,{}", png_b64(img))},
        }));
    }
    let mut body = serde_json::json!({
        "model": model,
        "messages": [{"role": "user", "content": content}],
    });
    let mut adaptations: Vec<String> = Vec::new();
    let obj = body.as_object_mut().expect("chat body object");
    match record {
        None => {
            obj.insert("temperature".to_string(), serde_json::json!(0));
            obj.insert("max_tokens".to_string(), serde_json::json!(max_tokens));
        }
        Some(rec) => {
            let sup = &rec.supported_parameters;
            if sup.is_empty() {
                obj.insert("temperature".to_string(), serde_json::json!(0));
                obj.insert("max_tokens".to_string(), serde_json::json!(max_tokens));
            } else {
                if sup.iter().any(|p| p == "temperature") {
                    obj.insert("temperature".to_string(), serde_json::json!(0));
                } else {
                    adaptations.push("dropped temperature (unsupported by model record)".to_string());
                }
                if sup.iter().any(|p| p == "max_completion_tokens") {
                    obj.insert("max_completion_tokens".to_string(), serde_json::json!(max_tokens));
                } else if sup.iter().any(|p| p == "max_tokens") {
                    obj.insert("max_tokens".to_string(), serde_json::json!(max_tokens));
                } else {
                    adaptations.push("dropped output cap (no supported token parameter)".to_string());
                }
            }
        }
    }
    let url = format!("{}/chat/completions", entry.base);
    let text = http_post_k(&url, body.to_string(), entry.key.clone())?;
    let (content_str, answered, usage) = extract_content_usage(&text)?;
    Ok((content_str, answered, adaptations, usage))
}

pub struct ChatOutcome {
    pub content: String,
    pub answered_model: String,
    pub adaptations: Vec<String>,
    pub attempts: Vec<ChainAttempt>,
}

/// One chat completion through the slot's fallback chain: entries
/// are tried in order until one answers; every attempt is
/// audit-logged. The answered model is named, from the entry
/// that answered or the provider's own model name.
pub fn chat_chain(
    cfg: &Config,
    kind: SlotKind,
    prompt: &str,
    image: Option<&image::RgbaImage>,
) -> Result<ChatOutcome, String> {
    if escalation_suppressed() {
        return Err("escalation suppressed (budget)".to_string());
    }
    let chain = slot_chain(cfg, kind);
    if chain.is_empty() {
        return Err(format!("{} model is not configured", kind.as_str()));
    }
    let mut attempts: Vec<ChainAttempt> = Vec::new();
    for entry in &chain {
        let record = get_capability_cached_base(&entry.base, &entry.model);
        if image.is_some() {
            if let Some(rec) = &record {
                if !rec.input_modalities.iter().any(|m| m == "image") {
                    attempts.push(ChainAttempt {
                        model: entry.model.clone(),
                        outcome: attempt_err(&format!(
                            "model {} capability record says no image input",
                            entry.model
                        )),
                    });
                    continue;
                }
            }
        }
        let attempt_t0 = Instant::now();
        let image_key = image.map(|img| png_b64(img)).unwrap_or_default();
        let cache_key = cache_key(&[kind.as_str(), &entry.model, prompt, &image_key]);
        if !force_no_cache() {
            if let Some((v, model)) = cache_get(
                &cache_key,
                cfg.escalation_cache_ttl_s,
                cfg.escalation_cache_max_entries,
            ) {
                if let Some(content) = v.as_str() {
                    note_telemetry(kind.as_str(), &model, 0, true);
                    attempts.push(ChainAttempt {
                        model: entry.model.clone(),
                        outcome: "ok".to_string(),
                    });
                    audit_attempts(cfg, kind, &attempts);
                    return Ok(ChatOutcome {
                        content: content.to_string(),
                        answered_model: model,
                        adaptations: Vec::new(),
                        attempts,
                    });
                }
            }
        }
        if let Err(e) = minute_budget_check(cfg) {
            return Err(e);
        }
        minute_budget_record();
        match chat_entry(entry, &entry.model, prompt, image, record.as_ref(), 300) {
            Ok((content, answered, adaptations, usage)) => {
                record_usage(
                    kind,
                    entry.cred_index,
                    &usage,
                    attempt_t0.elapsed().as_millis() as u64,
                    &crate::audit::now_iso8601(),
                    false,
                );
                attempts.push(ChainAttempt {
                    model: entry.model.clone(),
                    outcome: "ok".to_string(),
                });
                audit_attempts(cfg, kind, &attempts);
                let am = answered.clone().unwrap_or_else(|| entry.model.clone());
                cache_put(
                    cache_key.clone(),
                    serde_json::Value::String(content.clone()),
                    am.clone(),
                    cfg.escalation_cache_max_entries,
                );
                note_telemetry(
                    kind.as_str(),
                    &am,
                    attempt_t0.elapsed().as_millis() as u64,
                    false,
                );
                return Ok(ChatOutcome {
                    content,
                    answered_model: am,
                    adaptations,
                    attempts,
                });
            }
            Err(e) => attempts.push(ChainAttempt {
                model: entry.model.clone(),
                outcome: attempt_err(&e),
            }),
        }
    }
    audit_attempts(cfg, kind, &attempts);
    Err(chain_exhausted(kind, &attempts))
}

/// Escalate a find-text miss to the vision slot (hard read). The
/// image is the searched region when region-only is on (the
/// caller crops), else the full capture. Returns the answer plus
/// any call adaptations made from the capability record. Errors
/// never contain the API key.
pub fn escalate_adapted(
    cfg: &Config,
    img: &image::RgbaImage,
    query: &str,
) -> Result<(VisionAnswer, Vec<String>), String> {
    if !cfg.escalation_enabled {
        return Err("escalation is disabled".to_string());
    }
    let prompt = format!(
        "Look at this screenshot and find the text \"{query}\". \
Respond with JSON only: {{\"found\": bool, \"text\": string, \"x\": number, \"y\": number, \"confidence\": number}} \
where text is the exact text you see for the match, x and y are the centre of the match in 0..1000 relative coordinates of THIS image, and confidence is 0..1. \
If not present, respond with {{\"found\": false, \"text\": \"\", \"x\": 0, \"y\": 0, \"confidence\": 0}}."
    );
    let outcome = chat_chain(cfg, SlotKind::Vision, &prompt, Some(img))?;
    let content = outcome.content;
    let answered = Some(outcome.answered_model.clone());
    let adaptations = outcome.adaptations;
    let finish = content.find('{').ok_or("vision answer has no JSON object")?;
    let end = content.rfind('}').ok_or("vision answer JSON is unterminated")?;
    let v: serde_json::Value =
        serde_json::from_str(&content[finish..=end]).map_err(|e| format!("vision answer JSON: {e}"))?;
    let text = v.get("text").and_then(|t| t.as_str()).unwrap_or("").to_string();
    let found = v.get("found").and_then(|f| f.as_bool()).unwrap_or(!text.is_empty());
    if !found && text.is_empty() {
        return Ok((
            VisionAnswer { found: false, text, x: 0.0, y: 0.0, confidence: 0.0, answered_model: answered },
            adaptations,
        ));
    }
    Ok((
        VisionAnswer {
            found: true,
            text,
            x: v.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0),
            y: v.get("y").and_then(|n| n.as_f64()).unwrap_or(0.0),
            confidence: v.get("confidence").and_then(|n| n.as_f64()).unwrap_or(0.0),
            answered_model: answered,
        },
        adaptations,
    ))
}

// --- Catalog and capability records (D5) ---

#[derive(Clone, Debug, PartialEq)]
pub struct ModelRecord {
    pub id: String,
    pub name: String,
    pub context_length: Option<u64>,
    pub input_modalities: Vec<String>,
    pub output_modalities: Vec<String>,
    pub supported_parameters: Vec<String>,
    pub pricing_prompt: Option<String>,
    pub pricing_completion: Option<String>,
    pub pricing_cache_read: Option<String>,
    pub api_paths: Vec<String>,
}

fn str_list(v: Option<&serde_json::Value>) -> Vec<String> {
    v.and_then(|x| x.as_array())
        .map(|a| a.iter().filter_map(|i| i.as_str().map(|s| s.to_string())).collect())
        .unwrap_or_default()
}

fn opt_str(v: Option<&serde_json::Value>) -> Option<String> {
    v.and_then(|x| x.as_str()).map(|s| s.to_string())
}

fn parse_models_response(body: &str) -> Result<Vec<ModelRecord>, String> {
    let outer: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("model list not JSON: {e}"))?;
    let arr = outer
        .get("data")
        .and_then(|d| d.as_array())
        .ok_or_else(|| "model list has no data array".to_string())?;
    let mut out = Vec::new();
    for m in arr {
        let Some(id) = m.get("id").and_then(|i| i.as_str()) else { continue };
        let arch = m.get("architecture");
        out.push(ModelRecord {
            id: id.to_string(),
            name: m.get("name").and_then(|n| n.as_str()).unwrap_or(id).to_string(),
            context_length: m.get("context_length").and_then(|n| n.as_u64()),
            input_modalities: str_list(arch.and_then(|a| a.get("input_modalities"))),
            output_modalities: str_list(arch.and_then(|a| a.get("output_modalities"))),
            supported_parameters: str_list(m.get("supported_parameters")),
            pricing_prompt: opt_str(m.get("pricing").and_then(|p| p.get("prompt"))),
            pricing_completion: opt_str(m.get("pricing").and_then(|p| p.get("completion"))),
            pricing_cache_read: opt_str(
                m.get("pricing").and_then(|p| p.get("input_cache_read")),
            ),
            api_paths: str_list(m.get("endpoints")),
        });
    }
    Ok(out)
}

fn has(list: &[String], want: &str) -> bool {
    list.iter().any(|m| m == want)
}

/// Whether a catalog record suits a slot category (picker lists
/// and save gating; manual entry stays possible with an explicit
/// override). Pure.
pub fn slot_accepts_record(
    kind: SlotKind,
    input: &[String],
    output: &[String],
) -> bool {
    match kind {
        SlotKind::Vision => has(input, "image") && has(output, "text"),
        // The non-image decision slot: decisions over text input
        // only. Image-capable decision models belong to the
        // image decision slot's picker.
        SlotKind::DecisionText => has(output, "decisions") && has(input, "text") && !has(input, "image"),
        SlotKind::DecisionImage => has(output, "decisions") && has(input, "image"),
        SlotKind::Embedding => has(output, "embeddings"),
    }
}

pub fn slot_accepts_model(kind: SlotKind, rec: &ModelRecord) -> bool {
    slot_accepts_record(kind, &rec.input_modalities, &rec.output_modalities)
}

/// Vision picker rule: only VL-named models. A VL marker is
/// a standalone `vl` token in the model id or name (split on
/// non-alphanumerics), so `nemotron-3.5-super-vl:free` and
/// `Qwen2.5 VL 32B` qualify but `llava` and `gpt-4o` do not.
fn has_vl_marker(rec: &ModelRecord) -> bool {
    let hay = format!("{} {}", rec.id, rec.name).to_lowercase();
    hay.split(|c: char| !c.is_ascii_alphanumeric())
        .any(|t| t == "vl")
}

/// Whether a catalog record is priced at zero on both prompt
/// and completion (the picker's free-only filter, section 17).
/// Pure.
pub fn model_is_free(rec: &ModelRecord) -> bool {
    fn zero(s: &Option<String>) -> bool {
        match s {
            None => false,
            Some(v) => v.trim().parse::<f64>().map(|n| n == 0.0).unwrap_or(false),
        }
    }
    zero(&rec.pricing_prompt) && zero(&rec.pricing_completion)
}

/// Fetch the live catalog for one slot category. The provider
/// filters server-side where supported; results are filtered
/// again locally so an unfiltered provider response still yields
/// a category-correct picker list. Sorted by model id.
pub fn fetch_models(cfg: &Config, kind: SlotKind) -> Result<Vec<ModelRecord>, String> {
    fetch_models_at(
        &slot_endpoint(cfg, kind),
        slot_key(cfg, kind),
        kind,
    )
}

/// Fetch the catalog for one fallback entry, at its own endpoint.
pub fn fetch_models_entry(
    entry: &SlotEntry,
    kind: SlotKind,
) -> Result<Vec<ModelRecord>, String> {
    fetch_models_at(&entry.base, entry.key.clone(), kind)
}

fn fetch_models_at(
    base: &str,
    key: Option<String>,
    kind: SlotKind,
) -> Result<Vec<ModelRecord>, String> {
    let url = match kind {
        SlotKind::Vision => format!("{base}/models?output_modalities=text&input_modalities=image"),
        SlotKind::DecisionText => format!("{base}/models?output_modalities=decisions"),
        SlotKind::DecisionImage => {
            format!("{base}/models?output_modalities=decisions&input_modalities=image")
        }
        SlotKind::Embedding => format!("{base}/embeddings/models"),
    };
    let body = http_get_k(&url, key)?;
    let mut list: Vec<ModelRecord> = parse_models_response(&body)?
        .into_iter()
        .filter(|r| {
            slot_accepts_model(kind, r)
                && (kind != SlotKind::Vision || has_vl_marker(r))
        })
        .collect();
    list.sort_by(|a, b| a.id.cmp(&b.id));
    if list.is_empty() {
        return Err(format!(
            "provider returned no models for the {} category at {url}",
            kind.as_str()
        ));
    }
    Ok(list)
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct ProviderRecord {
    pub name: String,
    pub quantization: Option<String>,
    pub uptime_last_30m: Option<f64>,
    pub uptime_last_5m: Option<f64>,
    pub uptime_last_1d: Option<f64>,
    pub latency_p50_ms: Option<f64>,
    pub context_length: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    pub pricing_prompt: Option<String>,
    pub pricing_completion: Option<String>,
    #[serde(default)]
    pub pricing_cache_read: Option<String>,
    pub status: Option<String>,
}

/// A model's capability record (D5): its catalog entry plus one
/// sub-record per serving endpoint, fetched together and cached
/// beside the config with the fetch timestamp.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct CapabilityRecord {
    pub id: String,
    pub name: String,
    pub fetched_at: String,
    pub input_modalities: Vec<String>,
    pub output_modalities: Vec<String>,
    pub context_length: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    pub supported_parameters: Vec<String>,
    pub pricing_prompt: Option<String>,
    pub pricing_completion: Option<String>,
    #[serde(default)]
    pub pricing_cache_read: Option<String>,
    pub api_paths: Vec<String>,
    /// Whether the provider record advertises box answers
    /// (a "box" question type or parameter anywhere in the
    /// record). The image-decision battery gates its box case
    /// on this, never on a model name (spec 9.5).
    #[serde(default)]
    pub supports_box: bool,
    pub providers: Vec<ProviderRecord>,
    /// Base URL the record was fetched from (empty for records
    /// cached before per-slot endpoints existed).
    pub source_base: String,
}

fn parse_capability_response(body: &str, fetched_at: String) -> Result<CapabilityRecord, String> {
    let outer: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("capability response not JSON: {e}"))?;
    let data = outer
        .get("data")
        .ok_or_else(|| "capability response has no data object".to_string())?;
    let arch = data.get("architecture");
    let providers_raw = data
        .get("endpoints")
        .and_then(|e| e.as_array())
        .cloned()
        .unwrap_or_default();
    let mut providers: Vec<ProviderRecord> = Vec::new();
    let mut min_max_tokens: Option<u64> = None;
    let mut min_context: Option<u64> = None;
    for ep in &providers_raw {
        let max_tokens = ep.get("max_completion_tokens").and_then(|n| n.as_u64());
        if let Some(mt) = max_tokens {
            min_max_tokens = Some(min_max_tokens.map_or(mt, |cur: u64| cur.min(mt)));
        }
        if let Some(ctx) = ep.get("context_length").and_then(|n| n.as_u64()) {
            min_context = Some(min_context.map_or(ctx, |cur: u64| cur.min(ctx)));
        }
        let latency_p50 = match ep.get("latency_last_30m") {
            Some(serde_json::Value::Number(n)) => n.as_f64(),
            Some(v) => v.get("p50").and_then(|n| n.as_f64()),
            None => None,
        };
        providers.push(ProviderRecord {
            name: ep
                .get("provider_name")
                .and_then(|n| n.as_str())
                .or_else(|| ep.get("name").and_then(|n| n.as_str()))
                .unwrap_or("unknown")
                .to_string(),
            quantization: opt_str(ep.get("quantization")),
            uptime_last_30m: ep.get("uptime_last_30m").and_then(|n| n.as_f64()),
            uptime_last_5m: ep.get("uptime_last_5m").and_then(|n| n.as_f64()),
            uptime_last_1d: ep.get("uptime_last_1d").and_then(|n| n.as_f64()),
            latency_p50_ms: latency_p50,
            context_length: ep.get("context_length").and_then(|n| n.as_u64()),
            max_completion_tokens: max_tokens,
            pricing_prompt: opt_str(ep.get("pricing").and_then(|p| p.get("prompt"))),
            pricing_completion: opt_str(ep.get("pricing").and_then(|p| p.get("completion"))),
            pricing_cache_read: opt_str(
                ep.get("pricing")
                    .and_then(|p| p.get("input_cache_read")),
            ),
            status: ep.get("status").and_then(|v| {
                v.as_str()
                    .map(|s| s.to_string())
                    .or_else(|| v.as_i64().map(|n| n.to_string()))
                    .or_else(|| v.as_f64().map(|n| n.to_string()))
            }),
        });
    }
    let supports_box = raw_shows_box(data);
    // Endpoint-level supported parameters, when the model-level
    // list is absent, still describe what calls may send.
    let mut supported = str_list(data.get("supported_parameters"));
    if supported.is_empty() {
        for ep in &providers_raw {
            for p in str_list(ep.get("supported_parameters")) {
                if !supported.contains(&p) {
                    supported.push(p);
                }
            }
        }
    }
    Ok(CapabilityRecord {
        id: data
            .get("id")
            .and_then(|i| i.as_str())
            .unwrap_or("")
            .to_string(),
        name: data
            .get("name")
            .and_then(|n| n.as_str())
            .unwrap_or("")
            .to_string(),
        fetched_at,
        input_modalities: str_list(arch.and_then(|a| a.get("input_modalities"))),
        output_modalities: str_list(arch.and_then(|a| a.get("output_modalities"))),
        context_length: data
            .get("context_length")
            .and_then(|n| n.as_u64())
            .or(min_context),
        max_completion_tokens: min_max_tokens
            .or_else(|| data.get("max_completion_tokens").and_then(|n| n.as_u64())),
        supported_parameters: supported,
        pricing_prompt: opt_str(data.get("pricing").and_then(|p| p.get("prompt"))),
        pricing_completion: opt_str(data.get("pricing").and_then(|p| p.get("completion"))),
        pricing_cache_read: opt_str(
            data.get("pricing")
                .and_then(|p| p.get("input_cache_read")),
        ),
        api_paths: str_list(data.get("endpoints")),
        supports_box,
        providers,
        source_base: String::new(),
    })
}

/// Fetch a model's capability record from the provider.
/// Errors carry the provider's own message (D7).
fn fetch_endpoints_record(
    base: &str,
    key: &Option<String>,
    model_id: &str,
) -> Result<CapabilityRecord, String> {
    let url = format!("{base}/models/{model_id}/endpoints");
    let body = http_get_k(&url, key.clone())?;
    let mut rec = parse_capability_response(&body, crate::audit::now_iso8601())?;
    rec.source_base = base.to_string();
    Ok(rec)
}

/// Capability fetch with alias fallback: some catalog ids
/// (tilde aliases such as ~perplexity/...-latest) return no
/// provider endpoints from /models/{id}/endpoints. When that
/// happens, resolve the single-model lookup (/model/{id}),
/// which follows aliases: take pricing and context from it,
/// and provider endpoints from the canonical slug's
/// endpoints route when one is named. The record keeps the
/// requested model id so cache lookups by that id still hit.
fn fetch_capability_at(
    base: &str,
    key: Option<String>,
    model_id: &str,
) -> Result<CapabilityRecord, String> {
    let mut rec = fetch_endpoints_record(base, &key, model_id)?;
    if !rec.providers.is_empty() {
        return Ok(rec);
    }
    let single_url = format!("{base}/model/{model_id}");
    let Ok(body) = http_get_k(&single_url, key.clone()) else {
        return Ok(rec);
    };
    let Ok(raw) = serde_json::from_str::<serde_json::Value>(&body) else {
        return Ok(rec);
    };
    let data = raw.get("data").cloned().unwrap_or(serde_json::Value::Null);
    if let Some(slug) = data
        .get("alias_target")
        .and_then(|a| a.get("slug"))
        .and_then(|v| v.as_str())
    {
        if slug != model_id {
            if let Ok(canon) = fetch_endpoints_record(base, &key, slug) {
                if !canon.providers.is_empty() {
                    rec.providers = canon.providers;
                    if rec.context_length.is_none() {
                        rec.context_length = canon.context_length;
                    }
                }
            }
        }
    }
    if let Ok(single) = parse_capability_response(&body, rec.fetched_at.clone()) {
        if rec.pricing_prompt.is_none() {
            rec.pricing_prompt = single.pricing_prompt;
        }
        if rec.pricing_completion.is_none() {
            rec.pricing_completion = single.pricing_completion;
        }
        if rec.pricing_cache_read.is_none() {
            rec.pricing_cache_read = single.pricing_cache_read;
        }
        if rec.context_length.is_none() {
            rec.context_length = single.context_length;
        }
        if rec.max_completion_tokens.is_none() {
            rec.max_completion_tokens = single.max_completion_tokens;
        }
        if rec.supported_parameters.is_empty() {
            rec.supported_parameters = single.supported_parameters;
        }
        if rec.api_paths.is_empty() {
            rec.api_paths = single.api_paths;
        }
    }
    Ok(rec)
}

pub fn fetch_capability(
    cfg: &Config,
    kind: SlotKind,
    model_id: &str,
) -> Result<CapabilityRecord, String> {
    fetch_capability_at(&slot_endpoint(cfg, kind), slot_key(cfg, kind), model_id)
}

fn capabilities_path() -> std::path::PathBuf {
    crate::config::data_dir().join("capabilities.json")
}

static CAP_CACHE: Mutex<Option<HashMap<String, CapabilityRecord>>> = Mutex::new(None);

/// Drop every cached capability record from memory
/// (delete-my-data; the caller deletes the cache file).
pub fn clear_capability_cache() {
    if let Ok(mut slot) = CAP_CACHE.lock() {
        *slot = Some(HashMap::new());
    }
}

fn cap_cache_load() -> HashMap<String, CapabilityRecord> {
    let mut map = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(capabilities_path()) {
        // Records cached before per-slot endpoints lack
        // source_base; default it to empty on the way in.
        if let Ok(mut values) = serde_json::from_str::<Vec<serde_json::Value>>(&text) {
            for v in &mut values {
                if let Some(o) = v.as_object_mut() {
                    o.entry("source_base").or_insert_with(|| serde_json::json!(""));
                }
            }
            if let Ok(records) =
                serde_json::from_value::<Vec<CapabilityRecord>>(serde_json::Value::Array(values))
            {
                for r in records {
                    map.insert(format!("{}|{}", r.source_base, r.id), r);
                }
            }
        }
    }
    map
}

/// The cached capability record for a model on a slot's
/// effective endpoint, if one was fetched this install. No
/// network access. Records cached before per-slot endpoints
/// (empty source base) still match as a fallback.
pub fn get_capability_cached_base(base: &str, model_id: &str) -> Option<CapabilityRecord> {
    let mut slot = CAP_CACHE.lock().unwrap();
    if slot.is_none() {
        *slot = Some(cap_cache_load());
    }
    let map = slot.as_ref().unwrap();
    map.get(&format!("{base}|{model_id}"))
        .cloned()
        .or_else(|| map.get(&format!("|{model_id}")).cloned())
}

pub fn get_capability_cached_for(
    cfg: &Config,
    kind: SlotKind,
    model_id: &str,
) -> Option<CapabilityRecord> {
    get_capability_cached_base(&slot_endpoint(cfg, kind), model_id)
}

/// Fetch a capability record and store it in the local cache
/// (capabilities.json beside the config), replacing any older
/// record for the model.
pub fn fetch_and_cache_capability(
    cfg: &Config,
    kind: SlotKind,
    model_id: &str,
) -> Result<CapabilityRecord, String> {
    let rec = fetch_capability(cfg, kind, model_id)?;
    let mut slot = CAP_CACHE.lock().unwrap();
    if slot.is_none() {
        *slot = Some(cap_cache_load());
    }
    let map = slot.as_mut().unwrap();
    map.insert(format!("{}|{}", rec.source_base, rec.id), rec.clone());
    let all: Vec<&CapabilityRecord> = map.values().collect();
    if let Ok(text) = serde_json::to_string(&all) {
        let _ = std::fs::write(capabilities_path(), text);
    }
    Ok(rec)
}

/// Fetch a capability record for one fallback entry at its
/// own base and cache it beside the config.
pub fn fetch_and_cache_capability_entry(
    entry: &SlotEntry,
    model_id: &str,
) -> Result<CapabilityRecord, String> {
    let rec = fetch_capability_at(&entry.base, entry.key.clone(), model_id)?;
    let mut slot = CAP_CACHE.lock().unwrap();
    if slot.is_none() {
        *slot = Some(cap_cache_load());
    }
    let map = slot.as_mut().unwrap();
    map.insert(format!("{}|{}", rec.source_base, rec.id), rec.clone());
    let all: Vec<&CapabilityRecord> = map.values().collect();
    if let Ok(text) = serde_json::to_string(&all) {
        let _ = std::fs::write(capabilities_path(), text);
    }
    Ok(rec)
}

/// Save-time gating warning for a slot/model pairing, if any
/// (D5): the model cannot serve the slot's category per its
/// record. Pure. The settings page requires an explicit override
/// to save past a warning.
pub fn slot_gate_warning(kind: SlotKind, rec: &CapabilityRecord) -> Option<String> {
    let id = &rec.id;
    match kind {
        SlotKind::Vision => {
            if !has(&rec.input_modalities, "image") {
                return Some(format!(
                    "{id} does not accept image input (record fetched {}); the vision slot sends images",
                    rec.fetched_at
                ));
            }
            if !has(&rec.output_modalities, "text") {
                return Some(format!("{id} has no text output; the vision slot needs chat text"));
            }
        }
        SlotKind::DecisionText => {
            if !has(&rec.output_modalities, "decisions") {
                return Some(format!("{id} does not serve the decisions surface; this slot needs a decision model"));
            }
            if !has(&rec.input_modalities, "text") {
                return Some(format!("{id} does not accept text input"));
            }
            if has(&rec.input_modalities, "image") {
                return Some(format!(
                    "{id} is image-capable; it belongs in the image decision slot, not the text-only decision slot"
                ));
            }
        }
        SlotKind::DecisionImage => {
            if !has(&rec.output_modalities, "decisions") {
                return Some(format!("{id} does not serve the decisions surface; this slot needs a decision model"));
            }
            if !has(&rec.input_modalities, "image") {
                return Some(format!("{id} does not accept image input; this slot sends images"));
            }
        }
        SlotKind::Embedding => {
            if !has(&rec.output_modalities, "embeddings") {
                return Some(format!("{id} is not an embedding model"));
            }
        }
    }
    None
}

// --- Decisions and embeddings surfaces (D6 client, D4/D7 calls) ---

/// The decisions endpoint for a provider base URL. OpenRouter's
/// decisions surface lives under /api/alpha, not /api/v1, so a
/// base ending in /api/v1 maps across; other bases get a plain
/// /decisions suffix. Pure.
pub fn decisions_url(base: &str) -> String {
    let b = base.trim().trim_end_matches('/');
    if let Some(prefix) = b.strip_suffix("/v1") {
        format!("{prefix}/alpha/decisions")
    } else {
        format!("{b}/decisions")
    }
}

/// Ask typed probability questions on a decision slot (D6). The
/// caller owns interpretation (advisory only, with fallthrough);
/// this returns the provider's raw answers object. `state` and
/// `questions` follow the provider's decisions schema: state is
/// text or content parts, questions maps ids to typed questions
/// (noul, choice, score, box).
fn decide_entry(
    entry: &SlotEntry,
    state: serde_json::Value,
    questions: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let body = serde_json::json!({
        "model": entry.model,
        "state": state,
        "questions": questions,
    });
    let url = decisions_url(&entry.base);
    let text = http_post_k(&url, body.to_string(), entry.key.clone())?;
    serde_json::from_str(&text).map_err(|e| format!("decisions response not JSON: {e}"))
}

pub struct DecideOutcome {
    pub response: serde_json::Value,
    pub answered_model: String,
    pub attempts: Vec<ChainAttempt>,
}

/// Lowest confidence across a decisions response's answers, or
/// None when no answer parses. Used for chain advance.
fn decisions_min_confidence(
    resp: &serde_json::Value,
    questions: &serde_json::Value,
) -> Option<f64> {
    let mut min: Option<f64> = None;
    let mut consider = |c: f64| {
        min = Some(min.map(|m: f64| m.min(c)).unwrap_or(c));
    };
    if let Some(obj) = questions.as_object() {
        for (qid, q) in obj {
            match q.get("type").and_then(|t| t.as_str()) {
                Some("noul") => {
                    if let Some((_, _, c)) = parse_noul(resp, qid) {
                        consider(c);
                    }
                }
                Some("choice") => {
                    if let Some((_, _, c)) = parse_choice(resp, qid) {
                        consider(c);
                    }
                }
                Some("score") => {
                    if let Some((_, c)) = parse_score(resp, qid) {
                        consider(c.unwrap_or(1.0));
                    }
                }
                Some("box") => {
                    if let Ok(b) = parse_box(resp, qid) {
                        consider(b.confidence.unwrap_or(1.0));
                    }
                }
                _ => {}
            }
        }
    }
    min
}

/// Decision call through the slot's fallback chain (section 21):
/// provider errors advance the chain, and so does an answer
/// below the 0.6 fallthrough threshold. Every attempt is
/// audit-logged; the answering model is named.
pub fn decide_chain(
    cfg: &Config,
    kind: SlotKind,
    state: serde_json::Value,
    questions: serde_json::Value,
) -> Result<DecideOutcome, String> {
    if escalation_suppressed() {
        return Err("escalation suppressed (budget)".to_string());
    }
    let chain = slot_chain(cfg, kind);
    if chain.is_empty() {
        return Err(format!("{} model is not configured", kind.as_str()));
    }
    let mut attempts: Vec<ChainAttempt> = Vec::new();
    let last = chain.len() - 1;
    for (i, entry) in chain.iter().enumerate() {
        let attempt_t0 = Instant::now();
        let cache_key = cache_key(&[
            kind.as_str(),
            &entry.model,
            &state.to_string(),
            &questions.to_string(),
        ]);
        let mut was_cached = false;
        let entry_result = if !force_no_cache() {
            match cache_get(
                &cache_key,
                cfg.escalation_cache_ttl_s,
                cfg.escalation_cache_max_entries,
            ) {
                Some((resp, model)) => {
                    was_cached = true;
                    note_telemetry(kind.as_str(), &model, 0, true);
                    Ok(resp)
                }
                None => match minute_budget_check(cfg) {
                    Err(e) => return Err(e),
                    Ok(()) => {
                        minute_budget_record();
                        decide_entry(entry, state.clone(), questions.clone())
                    }
                },
            }
        } else {
            match minute_budget_check(cfg) {
                Err(e) => return Err(e),
                Ok(()) => {
                    minute_budget_record();
                    decide_entry(entry, state.clone(), questions.clone())
                }
            }
        };
        match entry_result {
            Ok(resp) => {
                if !was_cached {
                    record_usage(
                        kind,
                        entry.cred_index,
                        &usage_from_value(&resp),
                        attempt_t0.elapsed().as_millis() as u64,
                        &crate::audit::now_iso8601(),
                        false,
                    );
                    cache_put(
                        cache_key.clone(),
                        resp.clone(),
                        entry.model.clone(),
                        cfg.escalation_cache_max_entries,
                    );
                }
                let conf = decisions_min_confidence(&resp, &questions);
                let advance = match conf {
                    None => i < last,
                    Some(c) => c < 0.6 && i < last,
                };
                if advance {
                    let why = match conf {
                        None => "unparsable answer".to_string(),
                        Some(c) => format!("below threshold ({c:.2})"),
                    };
                    attempts.push(ChainAttempt {
                        model: entry.model.clone(),
                        outcome: why,
                    });
                    continue;
                }
                attempts.push(ChainAttempt {
                    model: entry.model.clone(),
                    outcome: "ok".to_string(),
                });
                audit_attempts(cfg, kind, &attempts);
                let answered = resp
                    .get("model")
                    .and_then(|m| m.as_str())
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| entry.model.clone());
                note_telemetry(
                    kind.as_str(),
                    &answered,
                    attempt_t0.elapsed().as_millis() as u64,
                    was_cached,
                );
                return Ok(DecideOutcome {
                    response: resp,
                    answered_model: answered,
                    attempts,
                });
            }
            Err(e) => attempts.push(ChainAttempt {
                model: entry.model.clone(),
                outcome: attempt_err(&e),
            }),
        }
    }
    audit_attempts(cfg, kind, &attempts);
    Err(chain_exhausted(kind, &attempts))
}

/// Embed one text with the embedding slot. Returns the vector;
/// its length is the model's dimension (D7 reports it).
fn embed_entry_usage(
    entry: &SlotEntry,
    text: &str,
) -> Result<(Vec<f64>, TokenUsage), String> {
    let body = serde_json::json!({"model": entry.model, "input": [text]});
    let url = format!("{}/embeddings", entry.base);
    let text = http_post_k(&url, body.to_string(), entry.key.clone())?;
    let outer: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("embeddings response not JSON: {e}"))?;
    let arr = outer
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|d| d.get("embedding"))
        .and_then(|e| e.as_array())
        .ok_or_else(|| "embeddings response has no data[0].embedding array".to_string())?;
    let usage = usage_from_value(&outer);
    Ok((arr.iter().filter_map(|n| n.as_f64()).collect(), usage))
}

/// Embed through the embedding slot's fallback chain.
pub fn embed_chain(
    cfg: &Config,
    text: &str,
) -> Result<(Vec<f64>, String, Vec<ChainAttempt>), String> {
    if escalation_suppressed() {
        return Err("escalation suppressed (budget)".to_string());
    }
    let chain = slot_chain(cfg, SlotKind::Embedding);
    if chain.is_empty() {
        return Err("embedding model is not configured".to_string());
    }
    let mut attempts: Vec<ChainAttempt> = Vec::new();
    for entry in &chain {
        let t0 = Instant::now();
        let cache_key = cache_key(&["embedding", &entry.model, text]);
        let mut was_cached = false;
        if !force_no_cache() {
            if let Some((v, model)) = cache_get(
                &cache_key,
                cfg.escalation_cache_ttl_s,
                cfg.escalation_cache_max_entries,
            ) {
                let vec: Vec<f64> = v
                    .as_array()
                    .map(|a| a.iter().filter_map(|x| x.as_f64()).collect())
                    .unwrap_or_default();
                note_telemetry(SlotKind::Embedding.as_str(), &model, 0, true);
                attempts.push(ChainAttempt {
                    model: entry.model.clone(),
                    outcome: "ok".to_string(),
                });
                audit_attempts(cfg, SlotKind::Embedding, &attempts);
                return Ok((vec, model, attempts));
            }
        }
        if let Err(e) = minute_budget_check(cfg) {
            return Err(e);
        }
        minute_budget_record();
        match embed_entry_usage(entry, text) {
            Ok((v, usage)) => {
                record_usage(
                    SlotKind::Embedding,
                    entry.cred_index,
                    &usage,
                    t0.elapsed().as_millis() as u64,
                    &crate::audit::now_iso8601(),
                    false,
                );
                attempts.push(ChainAttempt {
                    model: entry.model.clone(),
                    outcome: "ok".to_string(),
                });
                audit_attempts(cfg, SlotKind::Embedding, &attempts);
                if !was_cached {
                    cache_put(
                        cache_key.clone(),
                        serde_json::json!(v),
                        entry.model.clone(),
                        cfg.escalation_cache_max_entries,
                    );
                    note_telemetry(
                        SlotKind::Embedding.as_str(),
                        &entry.model,
                        t0.elapsed().as_millis() as u64,
                        false,
                    );
                }
                return Ok((v, entry.model.clone(), attempts));
            }
            Err(e) => attempts.push(ChainAttempt {
                model: entry.model.clone(),
                outcome: attempt_err(&e),
            }),
        }
    }
    audit_attempts(cfg, SlotKind::Embedding, &attempts);
    Err(chain_exhausted(SlotKind::Embedding, &attempts))
}

pub fn embed(cfg: &Config, text: &str) -> Result<Vec<f64>, String> {
    Ok(embed_chain(cfg, text)?.0)
}


// --- Exact-match reply cache, budgets, telemetry (P11) ---
// Cached replies are exact matches only: the key hashes the
// slot kind, model, and the full request payload, so a hit can
// never serve a near-miss answer. Budgets bound live calls: a
// per-minute sliding window shared by every slot, checked
// before each live call; per-operation counting lives in the
// operation state and is enforced by callers. Telemetry rides
// a thread-local so the existing chain signatures stay put.

#[derive(Clone, Debug)]
pub struct EscalationTelemetry {
    pub slot: String,
    pub model: String,
    pub latency_ms: u64,
    pub cached: bool,
}

thread_local! {
    static LAST_TELEMETRY: std::cell::RefCell<Option<EscalationTelemetry>> =
        const { std::cell::RefCell::new(None) };
    static FORCE_NO_CACHE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static SUPPRESS_ESCALATION: std::cell::Cell<bool> =
        const { std::cell::Cell::new(false) };
}

pub fn take_telemetry() -> Option<EscalationTelemetry> {
    LAST_TELEMETRY.with(|c| c.borrow_mut().take())
}

pub fn set_force_no_cache(v: bool) {
    FORCE_NO_CACHE.with(|c| c.set(v));
}

pub fn set_suppress_escalation(v: bool) {
    SUPPRESS_ESCALATION.with(|c| c.set(v));
}

pub fn escalation_suppressed() -> bool {
    SUPPRESS_ESCALATION.with(|c| c.get())
}

fn force_no_cache() -> bool {
    FORCE_NO_CACHE.with(|c| c.get())
}

fn note_telemetry(slot: &str, model: &str, latency_ms: u64, cached: bool) {
    LAST_TELEMETRY.with(|c| {
        *c.borrow_mut() = Some(EscalationTelemetry {
            slot: slot.to_string(),
            model: model.to_string(),
            latency_ms,
            cached,
        });
    });
}

static REPLY_CACHE: std::sync::Mutex<
    Option<std::collections::HashMap<String, (serde_json::Value, String, std::time::Instant)>>,
> = std::sync::Mutex::new(None);

pub fn cache_clear() {
    if let Ok(mut g) = REPLY_CACHE.lock() {
        *g = Some(std::collections::HashMap::new());
    }
}

fn cache_key(parts: &[&str]) -> String {
    use sha2::Digest;
    let mut h = sha2::Sha256::new();
    for (i, p) in parts.iter().enumerate() {
        if i > 0 {
            h.update(b"\x1f");
        }
        h.update(p.as_bytes());
    }
    format!("{:x}", h.finalize())
}

fn cache_get(
    key: &str,
    ttl_secs: u64,
    _max_entries: usize,
) -> Option<(serde_json::Value, String)> {
    let mut g = REPLY_CACHE.lock().ok()?;
    let map = g.get_or_insert_with(std::collections::HashMap::new);
    match map.get(key) {
        Some((v, m, at)) if at.elapsed() <= std::time::Duration::from_secs(ttl_secs.max(1)) => {
            Some((v.clone(), m.clone()))
        }
        Some(_) => {
            map.remove(key);
            None
        }
        None => None,
    }
}

fn cache_put(
    key: String,
    value: serde_json::Value,
    model: String,
    max_entries: usize,
) {
    if let Ok(mut g) = REPLY_CACHE.lock() {
        let map = g.get_or_insert_with(std::collections::HashMap::new);
        if map.len() >= max_entries.max(1) {
            if let Some(oldest) = map
                .iter()
                .min_by_key(|(_, (_, _, at))| *at)
                .map(|(k, _)| k.clone())
            {
                map.remove(&oldest);
            }
        }
        map.insert(key, (value, model, std::time::Instant::now()));
    }
}

static CALL_TIMES: std::sync::Mutex<std::collections::VecDeque<std::time::Instant>> =
    std::sync::Mutex::new(std::collections::VecDeque::new());

fn minute_budget_check(cfg: &Config) -> Result<(), String> {
    let mut g = CALL_TIMES
        .lock()
        .map_err(|_| "budget lock poisoned".to_string())?;
    let cutoff = std::time::Instant::now() - std::time::Duration::from_secs(60);
    while let Some(front) = g.front() {
        if *front < cutoff {
            g.pop_front();
        } else {
            break;
        }
    }
    if g.len() as u64 >= cfg.escalation_max_calls_per_minute.max(1) {
        return Err(format!(
            "BUDGET_EXCEEDED: escalation per-minute budget ({} calls/min) reached; local results continue without the model",
            cfg.escalation_max_calls_per_minute.max(1)
        ));
    }
    Ok(())
}

fn minute_budget_record() {
    if let Ok(mut g) = CALL_TIMES.lock() {
        g.push_back(std::time::Instant::now());
    }
}

// --- Slot test connections (D7) ---

#[derive(Clone, Debug, PartialEq, serde::Serialize)]
pub struct SlotTestResult {
    pub ok: bool,
    pub latency_ms: u64,
    pub answered_model: Option<String>,
    pub vector_dim: Option<usize>,
    pub error: Option<String>,
    pub at: String,
}

static LAST_TESTS: Mutex<Option<HashMap<String, SlotTestResult>>> = Mutex::new(None);

fn store_last_test_named(key: &str, res: &SlotTestResult) {
    let mut slot = LAST_TESTS.lock().unwrap();
    if slot.is_none() {
        *slot = Some(HashMap::new());
    }
    slot.as_mut().unwrap().insert(key.to_string(), res.clone());
}

fn store_last_test(kind: SlotKind, cred_index: usize, res: &SlotTestResult) {
    store_last_test_named(&format!("{}#{}", kind.as_str(), cred_index), res);
    if cred_index == 0 {
        store_last_test_named(kind.as_str(), res);
    }
}

pub fn last_test(kind: SlotKind) -> Option<SlotTestResult> {
    LAST_TESTS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(kind.as_str()).cloned())
}

/// Cumulative per-entry usage for the Settings model status
/// block: tokens from tests, batteries, and live calls in
/// this process, persisted beside the config.
#[derive(Clone, Debug, Default, serde::Serialize, serde::Deserialize)]
pub struct ModelUsage {
    pub input_tokens: u64,
    pub output_tokens: u64,
    pub cache_read_tokens: u64,
    pub last_test_at: String,
    pub last_latency_ms: u64,
    pub last_throughput_tps: f64,
}

static USAGE_STORE: Mutex<Option<HashMap<String, ModelUsage>>> = Mutex::new(None);

fn usage_path() -> std::path::PathBuf {
    crate::config::data_dir().join("model-usage.json")
}

fn usage_load() -> HashMap<String, ModelUsage> {
    match std::fs::read_to_string(usage_path()) {
        Ok(text) => serde_json::from_str(&text).unwrap_or_default(),
        Err(_) => HashMap::new(),
    }
}

/// Drop every usage counter from memory (delete-my-data;
/// the caller deletes the usage file).
pub fn clear_usage_store() {
    if let Ok(mut slot) = USAGE_STORE.lock() {
        *slot = Some(HashMap::new());
    }
}

pub fn usage_for(kind: SlotKind, cred_index: usize) -> Option<ModelUsage> {
    let mut slot = USAGE_STORE.lock().unwrap();
    if slot.is_none() {
        *slot = Some(usage_load());
    }
    slot.as_ref()
        .unwrap()
        .get(&format!("{}#{}", kind.as_str(), cred_index))
        .cloned()
}

fn record_usage(
    kind: SlotKind,
    cred_index: usize,
    usage: &TokenUsage,
    latency_ms: u64,
    at: &str,
    stamp_test: bool,
) {
    let snapshot = {
        let mut slot = USAGE_STORE.lock().unwrap();
        if slot.is_none() {
            *slot = Some(usage_load());
        }
        let map = slot.as_mut().unwrap();
        let e = map
            .entry(format!("{}#{}", kind.as_str(), cred_index))
            .or_default();
        e.input_tokens += usage.input;
        e.output_tokens += usage.output;
        e.cache_read_tokens += usage.cache_read;
        e.last_latency_ms = latency_ms;
        if latency_ms > 0 && usage.output > 0 {
            e.last_throughput_tps =
                usage.output as f64 / (latency_ms as f64 / 1000.0);
        }
        if stamp_test {
            e.last_test_at = at.to_string();
        }
        map.clone()
    };
    if let Ok(text) = serde_json::to_string_pretty(&snapshot) {
        let _ = std::fs::write(usage_path(), text);
    }
}

/// Last test result per slot for health reporting, always labeled
/// as a point-in-time test (never a standing guarantee).
pub fn last_tests_json() -> serde_json::Value {
    let mut obj = serde_json::Map::new();
    for kind in SlotKind::ALL {
        let v = match last_test(kind) {
            Some(r) => serde_json::json!({
                "ok": r.ok,
                "latency_ms": r.latency_ms,
                "answered_model": r.answered_model,
                "vector_dim": r.vector_dim,
                "error": r.error,
                "tested_at": r.at,
                "note": "point-in-time test result; provider conditions change",
            }),
            None => serde_json::Value::Null,
        };
        obj.insert(kind.as_str().to_string(), v);
    }
    serde_json::Value::Object(obj)
}

/// Run a slot's synthetic test connection (D7): minimal payloads
/// only, never screen content. Vision sends a synthetic image;
/// decision slots ask one trivial question over their own
/// surface; embedding embeds one test string. Reports latency,
/// the answering model where the provider names one, vector
/// dimension for embeddings, and verbatim provider errors.
pub fn test_slot(cfg: &Config, kind: SlotKind) -> SlotTestResult {
    let custom = if slot_custom_enabled(cfg, kind) {
        slot_custom_endpoint(cfg, kind)
    } else {
        String::new()
    };
    let entry = make_entry(cfg, kind, 0, kind.model_of(cfg), &custom);
    test_entry(cfg, kind, &entry)
}

/// Test the shared primary endpoint and key (the provider
/// control in Settings): one catalog fetch against the shared
/// provider base with the shared key.
pub fn test_provider(cfg: &Config) -> SlotTestResult {
    let t0 = Instant::now();
    let work: Result<(), String> = (|| {
        let url = format!("{}/models", provider_base(cfg));
        http_get(&url)?;
        Ok(())
    })();
    let res = match work {
        Ok(()) => SlotTestResult {
            at: crate::audit::now_iso8601(),
            ok: true,
            latency_ms: t0.elapsed().as_millis() as u64,
            error: None,
            answered_model: None,
            vector_dim: None,
        },
        Err(e) => SlotTestResult {
            at: crate::audit::now_iso8601(),
            ok: false,
            latency_ms: t0.elapsed().as_millis() as u64,
            error: Some(e),
            answered_model: None,
            vector_dim: None,
        },
    };
    store_last_test_named("provider", &res);
    res
}

/// Test one chain entry (primary or fallback) from settings.
pub fn test_entry(_cfg: &Config, kind: SlotKind, entry: &SlotEntry) -> SlotTestResult {
    let t0 = Instant::now();
    let model = entry.model.clone();
    let work: Result<(Option<String>, Option<usize>, TokenUsage), String> = (|| {
        if model.is_empty() {
            return Err(format!("{} model is not configured", kind.as_str()));
        }
        let keyless_local = entry.base.starts_with("http://127.0.0.1")
            || entry.base.starts_with("http://localhost");
        if !keyless_local
            && entry
                .key
                .as_deref()
                .map(|k| k.trim().is_empty())
                .unwrap_or(true)
        {
            return Err(
                "no API key available for this entry; type a key in the shared, slot, or row key box and test again"
                    .to_string(),
            );
        }
        match kind {
            SlotKind::Vision => {
                let record = get_capability_cached_base(&entry.base, &model);
                let (_content, answered, _, usage) = chat_entry(
                    entry,
                    &model,
                    "Reply with OK.",
                    Some(&synthetic_test_image()),
                    record.as_ref(),
                    300,
                )?;
                Ok((answered, None, usage))
            }
            SlotKind::DecisionText => {
                let resp = decide_entry(
                    entry,
                    serde_json::json!("The statement is: 2 + 2 = 4."),
                    serde_json::json!({"ok": {"type": "noul", "instructions": "Is the statement true?"}}),
                )?;
                let usage = usage_from_value(&resp);
                if resp.get("answers").is_none() {
                    return Err(format!("decisions response has no answers: {}", resp.to_string().chars().take(200).collect::<String>()));
                }
                Ok((resp.get("model").and_then(|m| m.as_str()).map(|s| s.to_string()), None, usage))
            }
            SlotKind::DecisionImage => {
                let state = serde_json::json!([
                    "A synthetic test image.",
                    {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", png_b64(&synthetic_test_image()))}},
                ]);
                let resp = decide_entry(
                    entry,
                    state,
                    serde_json::json!({"ok": {"type": "noul", "instructions": "Does this image show a plain solid color?"}}),
                )?;
                let usage = usage_from_value(&resp);
                if resp.get("answers").is_none() {
                    return Err(format!("decisions response has no answers: {}", resp.to_string().chars().take(200).collect::<String>()));
                }
                Ok((resp.get("model").and_then(|m| m.as_str()).map(|s| s.to_string()), None, usage))
            }
            SlotKind::Embedding => {
                let (v, usage) = embed_entry_usage(entry, "connection test")?;
                if v.is_empty() {
                    return Err("embedding response was empty".to_string());
                }
                Ok((None, Some(v.len()), usage))
            }
        }
    })();
    let latency_ms = t0.elapsed().as_millis() as u64;
    let (res, test_usage) = match work {
        Ok((answered_model, vector_dim, usage)) => {
            (
                SlotTestResult {
                    ok: true,
                    latency_ms,
                    answered_model,
                    vector_dim,
                    error: None,
                    at: crate::audit::now_iso8601(),
                },
                usage,
            )
        }
        Err(e) => (
            SlotTestResult {
                ok: false,
                latency_ms,
                answered_model: None,
                vector_dim: None,
                error: Some(e),
                at: crate::audit::now_iso8601(),
            },
            TokenUsage::default(),
        ),
    };
    store_last_test(kind, entry.cred_index, &res);
    record_usage(
        kind,
        entry.cred_index,
        &test_usage,
        latency_ms,
        &res.at,
        true,
    );
    res
}

// --- Use-case batteries (section 14) ---

#[derive(Clone, Debug)]
pub struct BatteryCaseResult {
    pub name: String,
    pub pass: bool,
    pub latency_ms: u64,
    pub actual: String,
    pub expected: String,
}

#[derive(Clone, Debug)]
pub struct BatteryResult {
    pub all_pass: bool,
    pub at: String,
    pub cases: Vec<BatteryCaseResult>,
}

static LAST_BATTERY: Mutex<Option<HashMap<String, BatteryResult>>> = Mutex::new(None);

fn store_last_battery(kind: SlotKind, cred_index: usize, res: &BatteryResult) {
    let mut slot = LAST_BATTERY.lock().unwrap();
    if slot.is_none() {
        *slot = Some(HashMap::new());
    }
    let map = slot.as_mut().unwrap();
    map.insert(format!("{}#{}", kind.as_str(), cred_index), res.clone());
    if cred_index == 0 {
        map.insert(kind.as_str().to_string(), res.clone());
    }
}


/// Last battery results for health, keyed by slot entry.
pub fn last_batteries_json() -> serde_json::Value {
    let slot = LAST_BATTERY.lock().unwrap();
    let mut out = serde_json::Map::new();
    if let Some(map) = slot.as_ref() {
        for (k, v) in map {
            let passed = v.cases.iter().filter(|c| c.pass).count();
            out.insert(
                k.clone(),
                serde_json::json!({
                    "all_pass": v.all_pass,
                    "at": v.at,
                    "passed": passed,
                    "total": v.cases.len(),
                }),
            );
        }
    }
    serde_json::Value::Object(out)
}

fn cosine(a: &[f64], b: &[f64]) -> Option<f64> {
    let n = a.len().min(b.len());
    if n == 0 {
        return None;
    }
    let mut dot = 0f64;
    let mut na = 0f64;
    let mut nb = 0f64;
    for i in 0..n {
        dot += a[i] * b[i];
        na += a[i] * a[i];
        nb += b[i] * b[i];
    }
    if na == 0.0 || nb == 0.0 {
        return None;
    }
    Some(dot / (na.sqrt() * nb.sqrt()))
}

/// The synthetic text-card sentence for the vision battery:
/// known letters in known positions, confusables included.
pub const BATTERY_TEXT: &str = "WINMUSE TEST 123 L1I0O";

fn battery_glyph(ch: char) -> [&'static str; 7] {
    match ch {
        'W' => ["#...#", "#...#", "#...#", "#.#.#", "#.#.#", "##.##", ".#.#."],
        'I' => ["#####", "..#..", "..#..", "..#..", "..#..", "..#..", "#####"],
        'N' => ["#...#", "##..#", "##..#", "#.#.#", "#..##", "#..##", "#...#"],
        'M' => ["#...#", "##.##", "#.#.#", "#.#.#", "#...#", "#...#", "#...#"],
        'U' => ["#...#", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."],
        'S' => [".####", "#....", "#....", ".###.", "....#", "....#", "####."],
        'E' => ["#####", "#....", "#....", "####.", "#....", "#....", "#####"],
        'T' => ["#####", "..#..", "..#..", "..#..", "..#..", "..#..", "..#.."],
        'L' => ["#....", "#....", "#....", "#....", "#....", "#....", "#####"],
        'O' => [".###.", "#...#", "#...#", "#...#", "#...#", "#...#", ".###."],
        '0' => [".###.", "#...#", "#..##", "#.#.#", "##..#", "#...#", ".###."],
        '1' => ["..#..", ".##..", "..#..", "..#..", "..#..", "..#..", "#####"],
        '2' => [".###.", "#...#", "....#", "..##.", ".#...", "#....", "#####"],
        '3' => ["#####", "....#", "...#.", "..##.", "....#", "....#", "#####"],
        _ => [".....", ".....", ".....", ".....", ".....", ".....", "....."],
    }
}

/// Render BATTERY_TEXT as a high-contrast synthetic card.
pub fn synthetic_text_card() -> image::RgbaImage {
    let scale = 6u32;
    let tracking = 4u32;
    let pad = 24u32;
    let text_w =
        BATTERY_TEXT.chars().count() as u32 * (5 * scale + tracking);
    let (w, h) = (pad * 2 + text_w, pad * 2 + 7 * scale);
    let mut img = image::RgbaImage::from_pixel(w, h, image::Rgba([245, 245, 240, 255]));
    let ink = image::Rgba([20, 20, 20, 255]);
    let mut cx = pad;
    for ch in BATTERY_TEXT.chars() {
        let g = battery_glyph(ch);
        for (ry, row) in g.iter().enumerate() {
            for (rx, c) in row.chars().enumerate() {
                if c != '#' {
                    continue;
                }
                for dy in 0..scale {
                    for dx in 0..scale {
                        img.put_pixel(
                            cx + rx as u32 * scale + dx,
                            pad + ry as u32 * scale + dy,
                            ink,
                        );
                    }
                }
            }
        }
        cx += 5 * scale + tracking;
    }
    img
}

/// Run one battery chat case with a growing output budget:
/// start at 1024 tokens, and while the case fails add 150
/// tokens and try again, up to 4096. Reasoning VL models
/// often spend the first budget on thinking and truncate
/// the answer; the retry gives the answer room. Provider
/// errors (auth, network) are not retried. Usage is
/// recorded per attempt.
fn battery_chat_try<F>(
    entry: &SlotEntry,
    kind: SlotKind,
    prompt: &str,
    img: &image::RgbaImage,
    record: Option<&CapabilityRecord>,
    judge: F,
) -> Result<(bool, String), String>
where
    F: Fn(&str) -> Result<(bool, String), String>,
{
    let mut cap: u32 = 1024;
    loop {
        let t0 = Instant::now();
        let (content, _, _, usage) =
            chat_entry(entry, &entry.model, prompt, Some(img), record, cap)?;
        record_usage(
            kind,
            entry.cred_index,
            &usage,
            t0.elapsed().as_millis() as u64,
            &crate::audit::now_iso8601(),
            false,
        );
        match judge(&content) {
            Ok((true, actual)) => return Ok((true, actual)),
            Ok((false, actual)) => {
                if cap >= 4096 {
                    return Ok((false, actual));
                }
            }
            Err(e) => {
                if cap >= 4096 {
                    return Err(e);
                }
            }
        }
        cap += 150;
    }
}

fn battery_case(
    name: &str,
    expected: &str,
    f: impl FnOnce() -> Result<(bool, String), String>,
) -> BatteryCaseResult {
    let t0 = Instant::now();
    let (pass, actual) = match f() {
        Ok((p, a)) => (p, a),
        Err(e) => (false, e),
    };
    BatteryCaseResult {
        name: name.to_string(),
        pass,
        latency_ms: t0.elapsed().as_millis() as u64,
        actual: actual.chars().take(160).collect(),
        expected: expected.to_string(),
    }
}

/// Run one entry's use-case battery (section 14): fixed
/// synthetic cases with known answers and a stated pass bar,
/// per case. The capability record is the provider's claim;
/// the connection test proves the wire; the battery proves
/// the model.
pub fn run_battery_entry(
    _cfg: &Config,
    kind: SlotKind,
    entry: &SlotEntry,
) -> BatteryResult {
    let mut cases: Vec<BatteryCaseResult> = Vec::new();
    match kind {
        SlotKind::Vision => {
            cases.push(battery_case(
                "text-card transcription",
                BATTERY_TEXT,
                || {
                    let img = synthetic_text_card();
                    let record =
                        get_capability_cached_base(&entry.base, &entry.model);
                    let prompt = "Look at this image.\nQuestion: Transcribe the text in this image exactly. Answer with the transcribed text only.\nRespond with JSON only: {\"answer\": string, \"confidence\": number} where answer is the exact text shown, and confidence is 0..1.";
                    battery_chat_try(entry, kind, prompt, &img, record.as_ref(), |content| {
                        let answer = battery_answer_text(content);
                        let hay = crate::ocr::fold_for_fuzzy(&answer);
                        let needle = crate::ocr::fold_for_fuzzy(BATTERY_TEXT);
                        let pass = hay == needle || hay.contains(&needle);
                        Ok((pass, answer))
                    })
                },
            ));
            cases.push(battery_case(
                "scene question",
                "yes (dark square near center)",
                || {
                    let img = synthetic_test_image();
                    let record =
                        get_capability_cached_base(&entry.base, &entry.model);
                    let prompt = "Look at this image.\nQuestion: Is there a small dark square near the center of this image? Answer yes or no.\nRespond with JSON only: {\"answer\": string, \"confidence\": number} where answer is yes or no, and confidence is 0..1.";
                    battery_chat_try(entry, kind, prompt, &img, record.as_ref(), |content| {
                        let answer = battery_answer_text(content);
                        Ok((answer.to_lowercase().contains("yes"), answer))
                    })
                },
            ));
        }
        SlotKind::DecisionText => {
            for (label, stmt, want) in [
                ("clear positive", "The statement is: 2 + 2 = 4.", true),
                ("clear negative", "The statement is: 2 + 2 = 5.", false),
            ] {
                cases.push(battery_case(
                    label,
                    if want { "true, confidence >= 0.6" } else { "false, confidence >= 0.6" },
                    || {
                        let t0 = Instant::now();
                        let resp = decide_entry(
                            entry,
                            serde_json::json!(stmt),
                            serde_json::json!({"ok": {"type": "noul", "instructions": "Is the statement true?"}}),
                        )?;
                        record_usage(
                            kind,
                            entry.cred_index,
                            &usage_from_value(&resp),
                            t0.elapsed().as_millis() as u64,
                            &crate::audit::now_iso8601(),
                            false,
                        );
                        match parse_noul(&resp, "ok") {
                            Some((ans, _p, conf)) => Ok((
                                ans == want && conf >= 0.6,
                                format!("answer={ans} confidence={conf:.2}"),
                            )),
                            None => Ok((false, "unparsable answer".to_string())),
                        }
                    },
                ));
            }
        }
        SlotKind::DecisionImage => {
            cases.push(battery_case(
                "visual yes/no",
                "true, confidence >= 0.6",
                || {
                    let img = image::RgbaImage::from_pixel(
                        512,
                        512,
                        image::Rgba([237, 201, 81, 255]),
                    );
                    let state = serde_json::json!([
                        "A synthetic test image.",
                        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", png_b64(&img))}},
                    ]);
                    let t0 = Instant::now();
                    let resp = decide_entry(
                        entry,
                        state,
                        serde_json::json!({"ok": {"type": "noul", "instructions": "Is this image a single solid color?"}}),
                    )?;
                    record_usage(
                        kind,
                        entry.cred_index,
                        &usage_from_value(&resp),
                        t0.elapsed().as_millis() as u64,
                        &crate::audit::now_iso8601(),
                        false,
                    );
                    match parse_noul(&resp, "ok") {
                        Some((ans, _p, conf)) => Ok((
                            ans && conf >= 0.6,
                            format!("answer={ans} confidence={conf:.2}"),
                        )),
                        None => Ok((false, "unparsable answer".to_string())),
                    }
                },
            ));
            if entry_supports_box(entry) {
            cases.push(battery_case(
                "box contains center",
                "box containing (500,500)",
                || {
                    let img = synthetic_test_image();
                    let state = serde_json::json!([
                        "A synthetic test image.",
                        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", png_b64(&img))}},
                    ]);
                    let t0 = Instant::now();
                    let resp = decide_entry(
                        entry,
                        state,
                        serde_json::json!({"target": {"type": "box", "instructions": "Where is the small dark square?"}}),
                    )?;
                    record_usage(
                        kind,
                        entry.cred_index,
                        &usage_from_value(&resp),
                        t0.elapsed().as_millis() as u64,
                        &crate::audit::now_iso8601(),
                        false,
                    );
                    match parse_box(&resp, "target") {
                        Ok(b) => {
                            let inside = b.left <= 500.0
                                && 500.0 <= b.right
                                && b.top <= 500.0
                                && 500.0 <= b.bottom;
                            Ok((
                                inside,
                                format!(
                                    "box {}x{}-{}x{}",
                                    b.left, b.top, b.right, b.bottom
                                ),
                            ))
                        }
                        Err(e) => Ok((false, e)),
                    }
                },
            ));
            }
        }
        SlotKind::Embedding => {
            cases.push(battery_case(
                "similar pair ranks closer",
                "sim(similar) > sim(dissimilar)",
                || {
                    let t0 = Instant::now();
                    let (a, ua) = embed_entry_usage(entry, "the cat sits on the mat")?;
                    let la = t0.elapsed().as_millis() as u64;
                    let t0 = Instant::now();
                    let (b, ub) = embed_entry_usage(entry, "a cat is sitting on a mat")?;
                    let lb = t0.elapsed().as_millis() as u64;
                    let t0 = Instant::now();
                    let (c, uc) = embed_entry_usage(
                        entry,
                        "quarterly finance report shows revenue growth",
                    )?;
                    let lc = t0.elapsed().as_millis() as u64;
                    for (u, l) in [(&ua, la), (&ub, lb), (&uc, lc)] {
                        record_usage(
                            kind,
                            entry.cred_index,
                            u,
                            l,
                            &crate::audit::now_iso8601(),
                            false,
                        );
                    }
                    match (cosine(&a, &b), cosine(&a, &c)) {
                        (Some(sab), Some(sac)) => Ok((
                            sab > sac,
                            format!("sim(similar)={sab:.3} sim(dissimilar)={sac:.3}"),
                        )),
                        _ => Ok((false, "zero-length embedding".to_string())),
                    }
                },
            ));
        }
    }
    let res = BatteryResult {
        all_pass: !cases.is_empty() && cases.iter().all(|c| c.pass),
        at: crate::audit::now_iso8601(),
        cases,
    };
    store_last_battery(kind, entry.cred_index, &res);
    res
}

/// Run the primary entry's battery for a slot.
pub fn run_battery(cfg: &Config, kind: SlotKind) -> BatteryResult {
    let custom = if slot_custom_enabled(cfg, kind) {
        slot_custom_endpoint(cfg, kind)
    } else {
        String::new()
    };
    let entry = make_entry(cfg, kind, 0, kind.model_of(cfg), &custom);
    run_battery_entry(cfg, kind, &entry)
}

// --- Decision answer parsing (D6) ---

pub fn answer_for<'a>(resp: &'a serde_json::Value, id: &str) -> Option<&'a serde_json::Value> {
    resp.get("answers")?.get(id)
}

/// Parse a noul answer: (answer, probability-of-true, confidence).
/// Providers emit either a boolean with a probability field or a
/// numeric probability-of-true with a confidence field; both map
/// to the same triple. None when the answer is absent/unparsable.
pub fn parse_noul(resp: &serde_json::Value, id: &str) -> Option<(bool, f64, f64)> {
    let ans = answer_for(resp, id)?;
    let confidence = ans.get("confidence").and_then(|v| v.as_f64());
    if let Some(b) = ans.get("noul").and_then(|v| v.as_bool()) {
        let p = ans.get("probability").and_then(|v| v.as_f64()).unwrap_or(1.0);
        let prob_true = if b { p } else { 1.0 - p };
        return Some((b, prob_true, confidence.unwrap_or(p)));
    }
    let v = ans.get("noul").and_then(|n| n.as_f64())?;
    let vc = v.clamp(0.0, 1.0);
    Some((vc >= 0.5, vc, confidence.unwrap_or(vc.max(1.0 - vc))))
}

/// Parse a choice answer: (winning key, probabilities sorted
/// descending, confidence).
pub fn parse_choice(
    resp: &serde_json::Value,
    id: &str,
) -> Option<(String, Vec<(String, f64)>, f64)> {
    let ans = answer_for(resp, id)?;
    let chosen = ans.get("choice")?.as_str()?.to_string();
    let mut probs: Vec<(String, f64)> = ans
        .get("probabilities")?
        .as_object()?
        .iter()
        .filter_map(|(k, v)| v.as_f64().map(|p| (k.clone(), p)))
        .collect();
    probs.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    let conf = ans
        .get("confidence")
        .and_then(|v| v.as_f64())
        .unwrap_or_else(|| probs.first().map(|p| p.1).unwrap_or(0.0));
    Some((chosen, probs, conf))
}

/// Parse a score answer: (score, confidence when reported).
pub fn parse_score(resp: &serde_json::Value, id: &str) -> Option<(f64, Option<f64>)> {
    let ans = answer_for(resp, id)?;
    let s = ans.get("score")?;
    let v = s
        .as_f64()
        .or_else(|| s.get("score").and_then(|n| n.as_f64()))
        .or_else(|| s.get("value").and_then(|n| n.as_f64()))?;
    Some((v, ans.get("confidence").and_then(|c| c.as_f64())))
}

/// A box answer in provider-normalized coordinates (0..1000
/// relative to the image sent).
#[derive(Clone, Debug, PartialEq)]
pub struct JudgmentBox {
    pub left: f64,
    pub top: f64,
    pub right: f64,
    pub bottom: f64,
    pub confidence: Option<f64>,
    pub model: Option<String>,
}

/// Whether a JSON value advertises box answers: a "box"
/// string in an array or value, or a true-valued key naming
/// box support, anywhere in the provider record. Pure.
fn raw_shows_box(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::String(s) => s.eq_ignore_ascii_case("box"),
        serde_json::Value::Array(items) => items.iter().any(raw_shows_box),
        serde_json::Value::Object(m) => m.iter().any(|(k, val)| {
            (k.to_ascii_lowercase().contains("box") && val.as_bool() == Some(true))
                || raw_shows_box(val)
        }),
        _ => false,
    }
}

/// Box support comes from the model's capability record
/// (spec 9.5): the battery runs its box case only when the
/// record shows box-answer support, and skips it otherwise -
/// never failing a model for a question type its provider
/// does not declare, and never keying on a model name. Pure.
fn record_supports_box(rec: &CapabilityRecord) -> bool {
    rec.supports_box
        || rec.supported_parameters.iter().any(|p| p.eq_ignore_ascii_case("box"))
        || rec.api_paths.iter().any(|p| p.to_ascii_lowercase().contains("box"))
}

fn entry_supports_box(entry: &SlotEntry) -> bool {
    get_capability_cached_base(&entry.base, &entry.model)
        .map(|rec| record_supports_box(&rec))
        .unwrap_or(false)
}

pub fn parse_box(resp: &serde_json::Value, id: &str) -> Result<JudgmentBox, String> {
    let ans = answer_for(resp, id)
        .ok_or_else(|| format!("decisions answer '{id}' missing"))?;
    let b = ans.get("box").ok_or_else(|| {
        format!(
            "decisions answer '{id}' has no box: {}",
            ans.to_string().chars().take(200).collect::<String>()
        )
    })?;
    let num = |k: &str| {
        b.get(k)
            .and_then(|n| n.as_f64())
            .ok_or_else(|| format!("box missing {k}"))
    };
    let (mut left, mut top, mut right, mut bottom) =
        (num("left")?, num("top")?, num("right")?, num("bottom")?);
    // Box edges arrive as fractions of the image (Decisions
    // API reference); normalize to 0..1000 so every caller
    // scales one way.
    if right <= 1.0 && bottom <= 1.0 {
        left *= 1000.0;
        top *= 1000.0;
        right *= 1000.0;
        bottom *= 1000.0;
    }
    Ok(JudgmentBox {
        left,
        top,
        right,
        bottom,
        confidence: ans
            .get("confidence")
            .and_then(|c| c.as_f64())
            .or_else(|| ans.get("probability").and_then(|c| c.as_f64())),
        model: resp
            .get("model")
            .and_then(|m| m.as_str())
            .map(|s| s.to_string()),
    })
}

/// Ask the image decision slot to locate something with a box
/// question (D6 grounding fallback). Coordinates come back
/// normalized 0..1000 over the image sent; callers scale them
/// and mark the result model-estimated.
pub fn decide_box(
    cfg: &Config,
    img: &image::RgbaImage,
    question: &str,
) -> Result<JudgmentBox, String> {
    let state = serde_json::json!([
        "Screenshot.",
        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", png_b64(img))}},
    ]);
    let questions = serde_json::json!({"target": {"type": "box", "instructions": question}});
    let out = decide_chain(cfg, SlotKind::DecisionImage, state, questions)?;
    parse_box(&out.response, "target")
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(triggers: &[&str], model: &str) -> Config {
        let mut c = Config::default();
        c.escalation_enabled = true;
        c.escalation_vision_model = model.to_string();
        c.escalation_triggers = triggers.iter().map(|s| s.to_string()).collect();
        c
    }

    fn mr(id: &str, input: &[&str], output: &[&str]) -> ModelRecord {
        ModelRecord {
            id: id.to_string(),
            name: id.to_string(),
            context_length: None,
            input_modalities: input.iter().map(|s| s.to_string()).collect(),
            output_modalities: output.iter().map(|s| s.to_string()).collect(),
            supported_parameters: vec![],
            pricing_prompt: None,
            pricing_completion: None,
            pricing_cache_read: None,
            api_paths: vec![],
        }
    }

    fn cr(id: &str, input: &[&str], output: &[&str]) -> CapabilityRecord {
        CapabilityRecord {
            id: id.to_string(),
            name: id.to_string(),
            fetched_at: "2026-12-11T00:00:00Z".to_string(),
            input_modalities: input.iter().map(|s| s.to_string()).collect(),
            output_modalities: output.iter().map(|s| s.to_string()).collect(),
            context_length: None,
            max_completion_tokens: None,
            supported_parameters: vec![],
            pricing_prompt: None,
            pricing_completion: None,
            pricing_cache_read: None,
            api_paths: vec![],
            supports_box: false,
            providers: vec![],
            source_base: String::new(),
        }
    }

    #[test]
    fn trigger_matrix_escalation() {
        let c = cfg_with(&["find_miss"], "vendor/vision-1");
        assert!(should_escalate(&c, false, true, false, "find_text"));
        assert!(!should_escalate(&c, false, false, true, "find_text"));
        assert!(!should_escalate(&c, false, false, false, "find_text"));
        assert!(!should_escalate(&c, false, false, false, "manual"));

        let manual = cfg_with(&["manual"], "vendor/vision-1");
        assert!(!should_escalate(&manual, false, true, false, "find_text"));
        assert!(should_escalate(&manual, false, false, false, "manual"));
        assert!(should_escalate(&manual, true, false, false, "find_text"));

        let lowconf = cfg_with(&["low_confidence"], "vendor/vision-1");
        assert!(should_escalate(&lowconf, false, false, true, "find_text"));
        assert!(!should_escalate(&lowconf, false, true, false, "find_text"));

        // Master switch off or no vision model: never escalates.
        let mut off = cfg_with(&["find_miss", "low_confidence", "manual"], "vendor/vision-1");
        off.escalation_enabled = false;
        assert!(!should_escalate(&off, true, true, true, "manual"));
        let nomodel = cfg_with(&["find_miss"], "");
        assert!(!should_escalate(&nomodel, true, true, true, "manual"));
    }

    #[test]
    fn answered_model_parsed() {
        let body = r#"{"model":"vendor/vision-1","choices":[{"message":{"content":"{\"found\":true,\"text\":\"Save\",\"x\":500,\"y\":250,\"confidence\":0.9}"}}]}"#;
        let a = parse_answer(body).unwrap();
        assert!(a.found);
        assert_eq!(a.text, "Save");
        assert_eq!(a.answered_model.as_deref(), Some("vendor/vision-1"));
    }

    #[test]
    fn vision_picker_requires_vl_marker() {
        let mk = |id: &str, name: &str| ModelRecord {
            id: id.to_string(),
            name: name.to_string(),
            context_length: None,
            input_modalities: vec!["text".to_string(), "image".to_string()],
            output_modalities: vec!["text".to_string()],
            supported_parameters: Vec::new(),
            pricing_prompt: None,
            pricing_completion: None,
            pricing_cache_read: None,
            api_paths: Vec::new(),
        };
        assert!(has_vl_marker(&mk("nvidia/nemotron-3.5-super-vl:free", "NVIDIA: Nemotron 3.5 Super VL (free)")));
        assert!(has_vl_marker(&mk("qwen/qwen2.5-vl-32b", "Qwen2.5 VL")));
        assert!(!has_vl_marker(&mk("openai/gpt-4o", "GPT-4o")));
        assert!(!has_vl_marker(&mk("vendor/llava-v1.6", "LLaVA")));
    }

    #[test]
    fn decision_picker_modalities_are_strict() {
        let text_only = (vec!["text".to_string()], vec!["decisions".to_string()]);
        let image_dec = (
            vec!["text".to_string(), "image".to_string()],
            vec!["decisions".to_string()],
        );
        assert!(slot_accepts_record(SlotKind::DecisionText, &text_only.0, &text_only.1));
        assert!(!slot_accepts_record(SlotKind::DecisionText, &image_dec.0, &image_dec.1));
        assert!(slot_accepts_record(SlotKind::DecisionImage, &image_dec.0, &image_dec.1));
        assert!(!slot_accepts_record(SlotKind::DecisionImage, &text_only.0, &text_only.1));
    }

    #[test]
    fn capability_endpoints_response_parses_live_shape() {
        let body = r#"{"data":{"id":"openai/gpt-4o","name":"OpenAI: GPT-4o","architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},"endpoints":[{"provider_name":"OpenAI","context_length":128000,"max_completion_tokens":16384,"pricing":{"prompt":"0.0000025","completion":"0.00001","input_cache_read":"0.00000125"},"supported_parameters":["tools","max_tokens"],"quantization":"unknown","status":0,"uptime_last_1d":100}]}}"#;
        let rec = parse_capability_response(body, "2026-01-01T00:00:00Z".to_string())
            .expect("live-shaped endpoints response must parse");
        assert_eq!(rec.context_length, Some(128000));
        assert_eq!(rec.max_completion_tokens, Some(16384));
        assert_eq!(rec.providers.len(), 1);
        assert_eq!(
            rec.providers[0].pricing_cache_read.as_deref(),
            Some("0.00000125")
        );
        assert_eq!(rec.providers[0].uptime_last_1d, Some(100.0));
    }

    #[test]
    fn models_list_parses_cache_read_price() {
        let body = r#"{"data":[{"id":"openai/gpt-4o","name":"OpenAI: GPT-4o","context_length":128000,"architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},"pricing":{"prompt":"0.0000025","completion":"0.00001","input_cache_read":"0.00000125"},"supported_parameters":["tools"],"endpoints":["/api/v1/chat/completions"]}]}"#;
        let list = parse_models_response(body).expect("live-shaped list response must parse");
        assert_eq!(list.len(), 1);
        assert_eq!(list[0].pricing_cache_read.as_deref(), Some("0.00000125"));
        assert_eq!(list[0].context_length, Some(128000));
    }

    #[test]
    fn battery_answer_text_handles_vl_styles() {
        assert_eq!(
            battery_answer_text("<think>checking {braces}</think>{\"answer\": \"yes\", \"confidence\": 0.9}"),
            "yes"
        );
        assert_eq!(
            battery_answer_text("```json\n{\"answer\": \"WINMUSE TEST 123 L1I0O\", \"confidence\": 1}\n```"),
            "WINMUSE TEST 123 L1I0O"
        );
        assert_eq!(
            battery_answer_text("Yes, there is a small dark square near the center."),
            "Yes, there is a small dark square near the center."
        );
        assert_eq!(battery_answer_text("`yes`"), "yes");
    }

    #[test]
    fn box_fraction_edges_normalize_to_1000() {
        let resp = serde_json::json!({
            "answers": {
                "target": {
                    "box": {"left": 0.4, "top": 0.4, "right": 0.6, "bottom": 0.6}
                }
            }
        });
        let b = parse_box(&resp, "target").expect("fraction box must parse");
        assert_eq!((b.left, b.top, b.right, b.bottom), (400.0, 400.0, 600.0, 600.0));
        let resp1000 = serde_json::json!({
            "answers": {
                "target": {
                    "box": {"left": 400, "top": 400, "right": 600, "bottom": 600}
                }
            }
        });
        let b2 = parse_box(&resp1000, "target").expect("1000 box must parse");
        assert_eq!((b2.left, b2.right), (400.0, 600.0));
    }

    #[test]
    fn box_support_only_jev_114_plus() {
        let mut rec = cr("any/model-1.0", &["text", "image"], &["decisions"]);
        assert!(!record_supports_box(&rec));
        rec.supported_parameters.push("box".to_string());
        assert!(record_supports_box(&rec));
        let raw = serde_json::json!({"data": {"question_types": ["noul", "box"]}});
        assert!(raw_shows_box(&raw));
        assert!(!raw_shows_box(&serde_json::json!({"question_types": ["noul"]})));

    }

    #[test]
    fn synthetic_test_image_meets_jev_minimum_size() {
        let img = synthetic_test_image();
        assert!(img.width() >= 256 && img.height() >= 256);
        let c = img.get_pixel(img.width() / 2, img.height() / 2).0;
        assert!(c[0] < 80 && c[1] < 80 && c[2] < 80);
    }

    #[test]
    fn slot_endpoint_routing_cases() {
        let mut cfg = Config::default();
        // Empty custom endpoints fall back to the shared provider.
        assert_eq!(
            slot_endpoint(&cfg, SlotKind::Vision),
            provider_base(&cfg)
        );
        assert!(slot_custom_endpoint(&cfg, SlotKind::Embedding).is_empty());
        // A filled custom box alone is ignored until the opt-in
        // is on; with it on, the slot reads only the custom box.
        cfg.escalation_embedding_endpoint = "http://127.0.0.1:11434/v1/".to_string();
        assert_eq!(
            slot_endpoint(&cfg, SlotKind::Embedding),
            provider_base(&cfg)
        );
        cfg.escalation_embedding_custom = true;
        assert_eq!(
            slot_endpoint(&cfg, SlotKind::Embedding),
            "http://127.0.0.1:11434/v1"
        );
        assert_eq!(slot_endpoint(&cfg, SlotKind::Vision), provider_base(&cfg));
        // Per-slot credential targets are distinct.
        let targets: Vec<&str> = SlotKind::ALL.iter().map(|k| slot_cred_target(*k)).collect();
        let mut dedup = targets.clone();
        dedup.sort();
        dedup.dedup();
        assert_eq!(dedup.len(), 4);
    }

    #[test]
    fn free_and_battery_primitive_cases() {
        let rec = |pp: Option<&str>, pc: Option<&str>| ModelRecord {
            id: "m".into(),
            name: "m".into(),
            context_length: None,
            input_modalities: vec![],
            output_modalities: vec![],
            supported_parameters: vec![],
            pricing_prompt: pp.map(|s| s.to_string()),
            pricing_completion: pc.map(|s| s.to_string()),
            pricing_cache_read: None,
            api_paths: vec![],
        };
        assert!(model_is_free(&rec(Some("0"), Some("0.0"))));
        assert!(!model_is_free(&rec(Some("0.000001"), Some("0"))));
        assert!(!model_is_free(&rec(None, Some("0"))));
        // Cosine ordering sanity.
        let a = vec![1.0, 0.0];
        let b = vec![0.9, 0.1];
        let c = vec![0.0, 1.0];
        assert!(cosine(&a, &b).unwrap() > cosine(&a, &c).unwrap());
        // Synthetic text card renders with ink on the expected
        // sentence geometry (wide, short).
        let card = synthetic_text_card();
        assert!(card.width() > 600 && card.height() < 120);
        let mut ink = 0u64;
        for p in card.pixels() {
            if p[0] < 80 {
                ink += 1;
            }
        }
        assert!(ink > 1000, "ink pixels: {ink}");
    }

    #[test]
    fn plain_error_reason_cases() {
        assert_eq!(
            plain_error_reason("decision_text model is not configured"),
            "model is not configured"
        );
        assert_eq!(
            plain_error_reason("provider returned HttpStatusCode(401): {\"error\":{\"message\":\"Failed to authenticate request with Clerk\"}}"),
            "provider rejected the API key"
        );
        assert_eq!(
            plain_error_reason("chat completion: timed out after 30s"),
            "model did not answer in time"
        );
        assert_eq!(
            plain_error_reason("connect 127.0.0.1:9 failed: refused"),
            "provider unreachable"
        );
        assert_eq!(
            plain_error_reason("something odd"),
            "provider returned an error"
        );
    }

    #[test]
    fn gate_cases() {
        let mut cfg = cfg_with(&["manual_only"], "vision-model");
        // Manual-only: only explicit requests fire.
        assert!(!gate_allows(&cfg, false, GateSignal::FindMiss));
        assert!(gate_allows(&cfg, true, GateSignal::FindMiss));
        // Trigger mapping.
        cfg.escalation_triggers = vec!["low_confidence".to_string()];
        assert!(gate_allows(&cfg, false, GateSignal::Confusable));
        assert!(gate_allows(&cfg, false, GateSignal::NothingReadable));
        assert!(!gate_allows(&cfg, false, GateSignal::FindMiss));
        assert!(!gate_allows(&cfg, false, GateSignal::Disagreement));
        cfg.escalation_triggers = vec!["disagreement".to_string()];
        assert!(gate_allows(&cfg, false, GateSignal::Disagreement));
        // Disabled escalation never fires.
        cfg.escalation_enabled = false;
        assert!(!gate_allows(&cfg, true, GateSignal::FindMiss));
        // Confusable question names the differing characters.
        let q = confusable_question("hello-a1", "hello-al");
        assert!(q.contains("'1' or 'l'"), "question: {q}");
    }

    #[test]
    fn slot_chain_cases() {
        let mut cfg = Config::default();
        cfg.escalation_vision_model = "primary".to_string();
        cfg.escalation_vision_fallbacks = vec![
            crate::config::EscalationFallback {
                model: "fb1".into(),
                endpoint: "http://127.0.0.1:9/v1".into(),
                custom: true,
            },
            crate::config::EscalationFallback {
                model: "fb2".into(),
                endpoint: String::new(),
                custom: false,
            },
        ];
        let chain = slot_chain(&cfg, SlotKind::Vision);
        let models: Vec<&str> = chain.iter().map(|e| e.model.as_str()).collect();
        assert_eq!(models, vec!["primary", "fb1", "fb2"]);
        assert_eq!(chain[0].cred_index, 0);
        assert_eq!(chain[1].cred_index, 1);
        assert_eq!(chain[1].base, "http://127.0.0.1:9/v1");
        assert_eq!(chain[2].cred_index, 2);
        assert_eq!(chain[2].base, provider_base(&cfg));
        assert_eq!(entry_cred_target(SlotKind::Vision, 0), "animachina-escalation-api-vision");
        assert_eq!(entry_cred_target(SlotKind::Vision, 2), "animachina-escalation-api-vision-f2");
        // Empty primary with a fallback still forms a chain.
        let mut cfg2 = Config::default();
        cfg2.escalation_embedding_fallbacks = vec![crate::config::EscalationFallback {
            model: "only-fb".into(),
            endpoint: String::new(),
            custom: false,
        }];
        let chain2 = slot_chain(&cfg2, SlotKind::Embedding);
        assert_eq!(chain2.len(), 1);
        assert_eq!(chain2[0].model, "only-fb");
    }

    #[test]
    fn decisions_url_cases() {
        assert_eq!(
            decisions_url("https://openrouter.ai/api/v1"),
            "https://openrouter.ai/api/alpha/decisions"
        );
        assert_eq!(
            decisions_url("https://openrouter.ai/api/v1/"),
            "https://openrouter.ai/api/alpha/decisions"
        );
        assert_eq!(
            decisions_url("http://127.0.0.1:9999/v1"),
            "http://127.0.0.1:9999/alpha/decisions"
        );
        assert_eq!(
            decisions_url("https://api.example.com/custom"),
            "https://api.example.com/custom/decisions"
        );
    }

    #[test]
    fn slot_accepts_category_cases() {
        let vision = mr("v/1", &["text", "image"], &["text"]);
        assert!(slot_accepts_model(SlotKind::Vision, &vision));
        assert!(!slot_accepts_model(SlotKind::DecisionImage, &vision));
        let text_only = mr("t/1", &["text"], &["text"]);
        assert!(!slot_accepts_model(SlotKind::Vision, &text_only));
        let dec_text = mr("d/1", &["text"], &["decisions"]);
        assert!(slot_accepts_model(SlotKind::DecisionText, &dec_text));
        assert!(!slot_accepts_model(SlotKind::DecisionImage, &dec_text));
        // Image-capable decision models belong to the image slot.
        let dec_image = mr("d/2", &["text", "image"], &["decisions"]);
        assert!(!slot_accepts_model(SlotKind::DecisionText, &dec_image));
        assert!(slot_accepts_model(SlotKind::DecisionImage, &dec_image));
        let emb = mr("e/1", &["text"], &["embeddings"]);
        assert!(slot_accepts_model(SlotKind::Embedding, &emb));
        assert!(!slot_accepts_model(SlotKind::Vision, &emb));
    }

    #[test]
    fn slot_gate_warning_cases() {
        // Compatible pairings stay silent.
        assert!(slot_gate_warning(SlotKind::Vision, &cr("v/1", &["text", "image"], &["text"])).is_none());
        assert!(slot_gate_warning(SlotKind::DecisionText, &cr("d/1", &["text"], &["decisions"])).is_none());
        assert!(slot_gate_warning(SlotKind::DecisionImage, &cr("d/2", &["text", "image"], &["decisions"])).is_none());
        assert!(slot_gate_warning(SlotKind::Embedding, &cr("e/1", &["text"], &["embeddings"])).is_none());
        // Incompatible pairings warn (save needs explicit override).
        assert!(slot_gate_warning(SlotKind::Vision, &cr("t/1", &["text"], &["text"])).is_some());
        assert!(slot_gate_warning(SlotKind::Vision, &cr("e/1", &["text"], &["embeddings"])).is_some());
        assert!(slot_gate_warning(SlotKind::DecisionText, &cr("c/1", &["text", "image"], &["text"])).is_some());
        assert!(slot_gate_warning(SlotKind::DecisionText, &cr("d/2", &["text", "image"], &["decisions"])).is_some());
        assert!(slot_gate_warning(SlotKind::DecisionImage, &cr("d/1", &["text"], &["decisions"])).is_some());
        assert!(slot_gate_warning(SlotKind::Embedding, &cr("c/1", &["text"], &["text"])).is_some());
    }

    #[test]
    fn parse_models_fixture_cases() {
        let body = r#"{"data":[
          {"id":"v/1","name":"Vision One","context_length":128000,
           "architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},
           "supported_parameters":["temperature","max_tokens"],
           "pricing":{"prompt":"0.000001","completion":"0.000002"},
           "endpoints":["/api/v1/chat/completions"]},
          {"id":"d/1","name":"Decider","context_length":256000,
           "architecture":{"input_modalities":["text","image"],"output_modalities":["decisions"]},
           "supported_parameters":[],"pricing":{"prompt":"0","completion":"0"},
           "endpoints":["/api/alpha/decisions"]}
        ]}"#;
        let list = parse_models_response(body).unwrap();
        assert_eq!(list.len(), 2);
        assert_eq!(list[0].pricing_prompt.as_deref(), Some("0.000001"));
        assert!(slot_accepts_model(SlotKind::Vision, &list[0]));
        assert!(slot_accepts_model(SlotKind::DecisionImage, &list[1]));
        assert!(!slot_accepts_model(SlotKind::DecisionText, &list[1]));
    }

    #[test]
    fn parse_capability_fixture_cases() {
        let body = r#"{"data":{
          "id":"v/1","name":"Vision One","context_length":256000,
          "architecture":{"input_modalities":["text","image"],"output_modalities":["text"]},
          "supported_parameters":["max_completion_tokens"],
          "pricing":{"prompt":"0.000001","completion":"0.000002"},
          "endpoints":[
            {"provider_name":"Vertex","quantization":"fp8","uptime_last_30m":1.0,
             "latency_last_30m":{"p50":412.5},"context_length":256000,
             "max_completion_tokens":16384,
             "pricing":{"prompt":"0.000001","completion":"0.000002"},"status":"active"},
            {"provider_name":"Other","uptime_last_30m":0.98,
             "max_completion_tokens":8192},
            {"provider_name":"Third","uptime_last_1d":71.39,"uptime_last_30m":0,"status":-5}
          ]}}"#;
        let rec = parse_capability_response(body, "2026-12-11T00:00:00Z".to_string()).unwrap();
        assert_eq!(rec.id, "v/1");
        assert_eq!(rec.fetched_at, "2026-12-11T00:00:00Z");
        assert_eq!(rec.providers.len(), 3);
        assert_eq!(rec.providers[0].name, "Vertex");
        assert_eq!(rec.providers[0].latency_p50_ms, Some(412.5));
        assert_eq!(rec.providers[0].uptime_last_30m, Some(1.0));
        // Percent-scale 1-day uptime and numeric status parse raw.
        assert_eq!(rec.providers[2].uptime_last_1d, Some(71.39));
        assert_eq!(rec.providers[2].status.as_deref(), Some("-5"));
        // Record-level cap is the tightest endpoint cap.
        assert_eq!(rec.max_completion_tokens, Some(8192));
        assert!(slot_gate_warning(SlotKind::Vision, &rec).is_none());
    }

    #[test]
    fn parse_decision_answers_cases() {
        // Numeric noul (probability-of-true) plus confidence.
        let r: serde_json::Value = serde_json::from_str(
            r#"{"model":"m","answers":{"q":{"type":"noul","noul":0.0412,"confidence":0.9588}}}"#,
        )
        .unwrap();
        let (ans, p_true, conf) = parse_noul(&r, "q").unwrap();
        assert!(!ans);
        assert!((p_true - 0.0412).abs() < 1e-9);
        assert!((conf - 0.9588).abs() < 1e-9);
        // Boolean noul with probability field.
        let r: serde_json::Value = serde_json::from_str(
            r#"{"answers":{"q":{"type":"noul","noul":true,"probability":0.92}}}"#,
        )
        .unwrap();
        assert_eq!(parse_noul(&r, "q"), Some((true, 0.92, 0.92)));
        assert_eq!(parse_noul(&r, "missing"), None);

        // Choice with probabilities and confidence.
        let r: serde_json::Value = serde_json::from_str(
            r#"{"answers":{"q":{"type":"choice","choice":"billing","probabilities":{"billing":0.9821,"technical_support":0.0142,"sales":0.0037},"confidence":0.9821}}}"#,
        )
        .unwrap();
        let (chosen, probs, conf) = parse_choice(&r, "q").unwrap();
        assert_eq!(chosen, "billing");
        assert_eq!(probs.len(), 3);
        assert_eq!(probs[0].0, "billing");
        assert!((conf - 0.9821).abs() < 1e-9);

        // Score (number plus confidence).
        let r: serde_json::Value = serde_json::from_str(
            r#"{"answers":{"q":{"type":"score","score":1.89,"confidence":0.84}}}"#,
        )
        .unwrap();
        assert_eq!(parse_score(&r, "q"), Some((1.89, Some(0.84))));

        // Box.
        let r: serde_json::Value = serde_json::from_str(
            r#"{"model":"m1","answers":{"target":{"type":"box","box":{"top":100,"bottom":200,"left":300,"right":450},"confidence":0.8}}}"#,
        )
        .unwrap();
        let b = parse_box(&r, "target").unwrap();
        assert_eq!((b.left, b.top, b.right, b.bottom), (300.0, 100.0, 450.0, 200.0));
        assert_eq!(b.confidence, Some(0.8));
        assert_eq!(b.model.as_deref(), Some("m1"));
        // Missing box is an error, never a guessed box.
        let r: serde_json::Value =
            serde_json::from_str(r#"{"answers":{"target":{"type":"box"}}}"#).unwrap();
        assert!(parse_box(&r, "target").is_err());
    }
}


#[cfg(test)]
mod cache_budget_tests {
    use super::*;

    #[test]
    fn cache_round_trip_and_key_determinism() {
        cache_clear();
        let k1 = cache_key(&["vision", "m", "prompt"]);
        let k2 = cache_key(&["vision", "m", "prompt"]);
        assert_eq!(k1, k2);
        assert_ne!(k1, cache_key(&["vision", "m", "prompt!"]));
        cache_put(k1.clone(), serde_json::json!("v"), "m".to_string(), 4);
        let got = cache_get(&k1, 60, 4);
        assert_eq!(got.map(|(v, _)| v), Some(serde_json::json!("v")));
        cache_clear();
        assert!(cache_get(&k1, 60, 4).is_none());
    }

    #[test]
    fn minute_budget_blocks_over_limit() {
        let mut cfg = Config::default();
        cfg.escalation_max_calls_per_minute = 1;
        {
            let mut g = CALL_TIMES.lock().unwrap();
            g.clear();
            g.push_back(std::time::Instant::now());
        }
        let r = minute_budget_check(&cfg);
        assert!(r.unwrap_err().starts_with("BUDGET_EXCEEDED"));
        CALL_TIMES.lock().unwrap().clear();
        assert!(minute_budget_check(&cfg).is_ok());
        CALL_TIMES.lock().unwrap().clear();
    }
}
