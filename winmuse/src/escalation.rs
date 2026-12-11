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
//! Grounding stays in winmuse: local UIA/OCR return measured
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
            SlotKind::DecisionText => &cfg.escalation_decision_text_model,
            SlotKind::DecisionImage => &cfg.escalation_decision_image_model,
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
        || (trigger == "manual" && has("manual"))
}

pub fn provider_base(cfg: &Config) -> String {
    let b = cfg.escalation_provider.trim().trim_end_matches('/');
    if b.is_empty() {
        "https://openrouter.ai/api/v1".to_string()
    } else {
        b.to_string()
    }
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

const CRED_TARGET: &str = "winmuse-escalation-api";

pub fn cred_get() -> Option<String> {
    use windows::Win32::Security::Credentials::{
        CredReadW, CredFree, CREDENTIALW, CRED_TYPE_GENERIC,
    };
    let target: Vec<u16> = CRED_TARGET.encode_utf16().chain(std::iter::once(0)).collect();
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

pub fn cred_set(key: &str) -> Result<(), String> {
    use windows::Win32::Security::Credentials::{
        CredWriteW, CREDENTIALW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC,
    };
    let mut target: Vec<u16> = CRED_TARGET.encode_utf16().chain(std::iter::once(0)).collect();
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
    use windows::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
    let target: Vec<u16> = CRED_TARGET.encode_utf16().chain(std::iter::once(0)).collect();
    unsafe {
        let _ = CredDeleteW(windows::core::PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None);
    }
}

// --- HTTP over WinRT (same pattern the old vision escalator used) ---

fn ensure_winrt() {
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
    static INIT: std::sync::Once = std::sync::Once::new();
    INIT.call_once(|| unsafe {
        let _ = RoInitialize(RO_INIT_MULTITHREADED);
    });
}

fn http_request(method: &str, url: &str, body: Option<String>) -> Result<String, String> {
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
    if let Some(key) = cred_get() {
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

fn http_get(url: &str) -> Result<String, String> {
    http_request("GET", url, None)
}

fn http_post(url: &str, body: String) -> Result<String, String> {
    http_request("POST", url, Some(body))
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

/// A tiny synthetic image for slot test calls (no screen content).
pub fn synthetic_test_image() -> image::RgbaImage {
    let mut img = image::RgbaImage::from_pixel(16, 16, image::Rgba([237, 201, 81, 255]));
    for y in 6..10 {
        for x in 6..10 {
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

/// Extract the chat completion text plus the answering model
/// from a provider response body.
fn extract_content(body: &str) -> Result<(String, Option<String>), String> {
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
    Ok((content, answered))
}

/// Parse a vision-slot response body into a structured answer.
pub fn parse_answer(body: &str) -> Result<VisionAnswer, String> {
    let (content, answered) = extract_content(body)?;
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
pub fn chat_once(
    cfg: &Config,
    model: &str,
    prompt: &str,
    image: Option<&image::RgbaImage>,
    record: Option<&CapabilityRecord>,
) -> Result<(String, Option<String>, Vec<String>), String> {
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
            obj.insert("max_tokens".to_string(), serde_json::json!(300));
        }
        Some(rec) => {
            let sup = &rec.supported_parameters;
            if sup.is_empty() {
                obj.insert("temperature".to_string(), serde_json::json!(0));
                obj.insert("max_tokens".to_string(), serde_json::json!(300));
            } else {
                if sup.iter().any(|p| p == "temperature") {
                    obj.insert("temperature".to_string(), serde_json::json!(0));
                } else {
                    adaptations.push("dropped temperature (unsupported by model record)".to_string());
                }
                if sup.iter().any(|p| p == "max_completion_tokens") {
                    obj.insert("max_completion_tokens".to_string(), serde_json::json!(300));
                } else if sup.iter().any(|p| p == "max_tokens") {
                    obj.insert("max_tokens".to_string(), serde_json::json!(300));
                } else {
                    adaptations.push("dropped output cap (no supported token parameter)".to_string());
                }
            }
        }
    }
    let url = format!("{}/chat/completions", provider_base(cfg));
    let text = http_post(&url, body.to_string())?;
    let (content_str, answered) = extract_content(&text)?;
    Ok((content_str, answered, adaptations))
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
    let model = cfg.escalation_vision_model.trim();
    if model.is_empty() {
        return Err("vision model is not configured".to_string());
    }
    let record = get_capability_cached(model);
    if let Some(rec) = &record {
        if !rec.input_modalities.iter().any(|m| m == "image") {
            return Err(format!(
                "vision model {model} does not accept image input per its capability record (fetched {}); refusing to send the image",
                rec.fetched_at
            ));
        }
    }
    let prompt = format!(
        "Look at this screenshot and find the text \"{query}\". \
Respond with JSON only: {{\"found\": bool, \"text\": string, \"x\": number, \"y\": number, \"confidence\": number}} \
where text is the exact text you see for the match, x and y are the centre of the match in 0..1000 relative coordinates of THIS image, and confidence is 0..1. \
If not present, respond with {{\"found\": false, \"text\": \"\", \"x\": 0, \"y\": 0, \"confidence\": 0}}."
    );
    let (content, answered, adaptations) = chat_once(cfg, model, &prompt, Some(img), record.as_ref())?;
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

/// Escalation without the adaptations detail (older call sites).
pub fn escalate(cfg: &Config, img: &image::RgbaImage, query: &str) -> Result<VisionAnswer, String> {
    Ok(escalate_adapted(cfg, img, query)?.0)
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

/// Fetch the live catalog for one slot category. The provider
/// filters server-side where supported; results are filtered
/// again locally so an unfiltered provider response still yields
/// a category-correct picker list. Sorted by model id.
pub fn fetch_models(cfg: &Config, kind: SlotKind) -> Result<Vec<ModelRecord>, String> {
    let base = provider_base(cfg);
    let url = match kind {
        SlotKind::Vision => format!("{base}/models?output_modalities=text&input_modalities=image"),
        SlotKind::DecisionText => format!("{base}/models?output_modalities=decisions"),
        SlotKind::DecisionImage => {
            format!("{base}/models?output_modalities=decisions&input_modalities=image")
        }
        SlotKind::Embedding => format!("{base}/embeddings/models"),
    };
    let body = http_get(&url)?;
    let mut list: Vec<ModelRecord> = parse_models_response(&body)?
        .into_iter()
        .filter(|r| slot_accepts_model(kind, r))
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
    pub latency_p50_ms: Option<f64>,
    pub context_length: Option<u64>,
    pub max_completion_tokens: Option<u64>,
    pub pricing_prompt: Option<String>,
    pub pricing_completion: Option<String>,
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
    pub api_paths: Vec<String>,
    pub providers: Vec<ProviderRecord>,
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
    for ep in &providers_raw {
        let max_tokens = ep.get("max_completion_tokens").and_then(|n| n.as_u64());
        if let Some(mt) = max_tokens {
            min_max_tokens = Some(min_max_tokens.map_or(mt, |cur: u64| cur.min(mt)));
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
            latency_p50_ms: latency_p50,
            context_length: ep.get("context_length").and_then(|n| n.as_u64()),
            max_completion_tokens: max_tokens,
            pricing_prompt: opt_str(ep.get("pricing").and_then(|p| p.get("prompt"))),
            pricing_completion: opt_str(ep.get("pricing").and_then(|p| p.get("completion"))),
            status: opt_str(ep.get("status")),
        });
    }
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
        context_length: data.get("context_length").and_then(|n| n.as_u64()),
        max_completion_tokens: min_max_tokens
            .or_else(|| data.get("max_completion_tokens").and_then(|n| n.as_u64())),
        supported_parameters: supported,
        pricing_prompt: opt_str(data.get("pricing").and_then(|p| p.get("prompt"))),
        pricing_completion: opt_str(data.get("pricing").and_then(|p| p.get("completion"))),
        api_paths: str_list(data.get("endpoints")),
        providers,
    })
}

/// Fetch a model's capability record from the provider.
/// Errors carry the provider's own message (D7).
pub fn fetch_capability(cfg: &Config, model_id: &str) -> Result<CapabilityRecord, String> {
    let url = format!("{}/models/{model_id}/endpoints", provider_base(cfg));
    let body = http_get(&url)?;
    parse_capability_response(&body, crate::audit::now_iso8601())
}

fn capabilities_path() -> std::path::PathBuf {
    crate::config::data_dir().join("capabilities.json")
}

static CAP_CACHE: Mutex<Option<HashMap<String, CapabilityRecord>>> = Mutex::new(None);

fn cap_cache_load() -> HashMap<String, CapabilityRecord> {
    let mut map = HashMap::new();
    if let Ok(text) = std::fs::read_to_string(capabilities_path()) {
        if let Ok(records) = serde_json::from_str::<Vec<CapabilityRecord>>(&text) {
            for r in records {
                map.insert(r.id.clone(), r);
            }
        }
    }
    map
}

/// The cached capability record for a model, if one was fetched
/// this install. No network access.
pub fn get_capability_cached(model_id: &str) -> Option<CapabilityRecord> {
    let mut slot = CAP_CACHE.lock().unwrap();
    if slot.is_none() {
        *slot = Some(cap_cache_load());
    }
    slot.as_ref().unwrap().get(model_id).cloned()
}

/// Fetch a capability record and store it in the local cache
/// (capabilities.json beside the config), replacing any older
/// record for the model.
pub fn fetch_and_cache_capability(
    cfg: &Config,
    model_id: &str,
) -> Result<CapabilityRecord, String> {
    let rec = fetch_capability(cfg, model_id)?;
    let mut slot = CAP_CACHE.lock().unwrap();
    if slot.is_none() {
        *slot = Some(cap_cache_load());
    }
    let map = slot.as_mut().unwrap();
    map.insert(rec.id.clone(), rec.clone());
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
pub fn decide(
    cfg: &Config,
    kind: SlotKind,
    state: serde_json::Value,
    questions: serde_json::Value,
) -> Result<serde_json::Value, String> {
    let model = kind.model_of(cfg).trim();
    if model.is_empty() {
        return Err(format!("{} model is not configured", kind.as_str()));
    }
    let body = serde_json::json!({
        "model": model,
        "state": state,
        "questions": questions,
    });
    let url = decisions_url(&provider_base(cfg));
    let text = http_post(&url, body.to_string())?;
    serde_json::from_str(&text).map_err(|e| format!("decisions response not JSON: {e}"))
}

/// Embed one text with the embedding slot. Returns the vector;
/// its length is the model's dimension (D7 reports it).
pub fn embed(cfg: &Config, text: &str) -> Result<Vec<f64>, String> {
    let model = cfg.escalation_embedding_model.trim();
    if model.is_empty() {
        return Err("embedding model is not configured".to_string());
    }
    let body = serde_json::json!({"model": model, "input": text});
    let url = format!("{}/embeddings", provider_base(cfg));
    let text = http_post(&url, body.to_string())?;
    let outer: serde_json::Value =
        serde_json::from_str(&text).map_err(|e| format!("embeddings response not JSON: {e}"))?;
    let arr = outer
        .get("data")
        .and_then(|d| d.as_array())
        .and_then(|a| a.first())
        .and_then(|d| d.get("embedding"))
        .and_then(|e| e.as_array())
        .ok_or_else(|| "embeddings response has no data[0].embedding array".to_string())?;
    Ok(arr.iter().filter_map(|n| n.as_f64()).collect())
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

fn store_last_test(kind: SlotKind, res: &SlotTestResult) {
    let mut slot = LAST_TESTS.lock().unwrap();
    if slot.is_none() {
        *slot = Some(HashMap::new());
    }
    slot.as_mut().unwrap().insert(kind.as_str().to_string(), res.clone());
}

pub fn last_test(kind: SlotKind) -> Option<SlotTestResult> {
    LAST_TESTS
        .lock()
        .unwrap()
        .as_ref()
        .and_then(|m| m.get(kind.as_str()).cloned())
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
    let t0 = Instant::now();
    let model = kind.model_of(cfg).trim().to_string();
    let work: Result<(Option<String>, Option<usize>), String> = (|| {
        if model.is_empty() {
            return Err(format!("{} model is not configured", kind.as_str()));
        }
        match kind {
            SlotKind::Vision => {
                let record = get_capability_cached(&model);
                let (_content, answered, _) =
                    chat_once(cfg, &model, "Reply with OK.", Some(&synthetic_test_image()), record.as_ref())?;
                Ok((answered, None))
            }
            SlotKind::DecisionText => {
                let resp = decide(
                    cfg,
                    kind,
                    serde_json::json!("The statement is: 2 + 2 = 4."),
                    serde_json::json!({"ok": {"type": "noul", "instructions": "Is the statement true?"}}),
                )?;
                if resp.get("answers").is_none() {
                    return Err(format!("decisions response has no answers: {}", resp.to_string().chars().take(200).collect::<String>()));
                }
                Ok((resp.get("model").and_then(|m| m.as_str()).map(|s| s.to_string()), None))
            }
            SlotKind::DecisionImage => {
                let state = serde_json::json!([
                    {"type": "text", "text": "A synthetic test image."},
                    {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", png_b64(&synthetic_test_image()))}},
                ]);
                let resp = decide(
                    cfg,
                    kind,
                    state,
                    serde_json::json!({"ok": {"type": "noul", "instructions": "Does this image show a plain solid color?"}}),
                )?;
                if resp.get("answers").is_none() {
                    return Err(format!("decisions response has no answers: {}", resp.to_string().chars().take(200).collect::<String>()));
                }
                Ok((resp.get("model").and_then(|m| m.as_str()).map(|s| s.to_string()), None))
            }
            SlotKind::Embedding => {
                let v = embed(cfg, "connection test")?;
                if v.is_empty() {
                    return Err("embedding response was empty".to_string());
                }
                Ok((None, Some(v.len())))
            }
        }
    })();
    let latency_ms = t0.elapsed().as_millis() as u64;
    let res = match work {
        Ok((answered_model, vector_dim)) => SlotTestResult {
            ok: true,
            latency_ms,
            answered_model,
            vector_dim,
            error: None,
            at: crate::audit::now_iso8601(),
        },
        Err(e) => SlotTestResult {
            ok: false,
            latency_ms,
            answered_model: None,
            vector_dim: None,
            error: Some(e),
            at: crate::audit::now_iso8601(),
        },
    };
    store_last_test(kind, &res);
    res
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
    Ok(JudgmentBox {
        left: num("left")?,
        top: num("top")?,
        right: num("right")?,
        bottom: num("bottom")?,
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
        {"type": "text", "text": "Screenshot."},
        {"type": "image_url", "image_url": {"url": format!("data:image/png;base64,{}", png_b64(img))}},
    ]);
    let questions = serde_json::json!({"target": {"type": "box", "instructions": question}});
    let resp = decide(cfg, SlotKind::DecisionImage, state, questions)?;
    parse_box(&resp, "target")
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
            api_paths: vec![],
            providers: vec![],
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
             "max_completion_tokens":8192}
          ]}}"#;
        let rec = parse_capability_response(body, "2026-12-11T00:00:00Z".to_string()).unwrap();
        assert_eq!(rec.id, "v/1");
        assert_eq!(rec.fetched_at, "2026-12-11T00:00:00Z");
        assert_eq!(rec.providers.len(), 2);
        assert_eq!(rec.providers[0].name, "Vertex");
        assert_eq!(rec.providers[0].latency_p50_ms, Some(412.5));
        assert_eq!(rec.providers[0].uptime_last_30m, Some(1.0));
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
