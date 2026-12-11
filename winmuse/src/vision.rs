//! Optional vision escalation (B8).
//!
//! Local OCR stays the only OCR engine in the core. When the
//! operator enables it in settings, a find-text miss may send
//! the searched region (never the full screen unless the search
//! itself was full-screen, or region_only is off) to an
//! operator-configured OpenAI-compatible vision endpoint for a
//! second read. The API key lives in Windows Credential
//! Manager, never in the config file and never in logs. With
//! the setting off this module is never called: no network
//! calls, no degraded mode.

use crate::config::Config;
use std::io::Cursor;

/// Credential Manager target holding the vision API key.
const CRED_TARGET: &str = "winmuse-vision-api";

#[derive(Clone, Debug, PartialEq)]
pub struct VisionAnswer {
    pub found: bool,
    pub text: Option<String>,
    /// Center coordinates in the sent image's pixel space.
    pub x: Option<f64>,
    pub y: Option<f64>,
}

/// Should a local miss escalate? `nothing_readable` is the
/// low-confidence approximation: WinRT OCR exposes no per-word
/// confidence, so "no words at all in the searched image" is
/// the readable-as-low-confidence signal.
pub fn should_escalate(
    cfg: &Config,
    explicit: bool,
    miss: bool,
    nothing_readable: bool,
) -> bool {
    if !cfg.vision_enabled || cfg.vision_endpoint.trim().is_empty() {
        return false;
    }
    if explicit {
        return true;
    }
    if !miss {
        return false;
    }
    let has = |name: &str| cfg.vision_triggers.iter().any(|t| t == name);
    if has("manual_only") {
        return false;
    }
    if has("find_miss") {
        return true;
    }
    nothing_readable && has("low_confidence")
}

/// Host part of an endpoint URL, for audit lines (never the
/// full URL with any credentials in it, and never the key).
pub fn endpoint_host(url: &str) -> String {
    let rest = url
        .split_once("://")
        .map(|(_, r)| r)
        .unwrap_or(url.trim());
    let host = rest.split('/').next().unwrap_or("");
    let host = host.split('@').last().unwrap_or(host);
    host.split(':').next().unwrap_or(host).to_string()
}

fn ensure_winrt() {
    use windows::Win32::System::WinRT::{RoInitialize, RO_INIT_MULTITHREADED};
    let _ = unsafe { RoInitialize(RO_INIT_MULTITHREADED) };
}

// ---------------------------------------------------------------------------
// Credential Manager storage (the API key lives here, nowhere else)
// ---------------------------------------------------------------------------

fn wide_z(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Read the stored vision API key, if any.
pub fn cred_get() -> Option<String> {
    use windows::Win32::Security::Credentials::{
        CredFree, CredReadW, CRED_TYPE_GENERIC, CREDENTIALW,
    };
    let target = wide_z(CRED_TARGET);
    let mut cred: *mut CREDENTIALW = std::ptr::null_mut();
    let ok = unsafe {
        CredReadW(
            windows::core::PCWSTR(target.as_ptr()),
            CRED_TYPE_GENERIC,
            None,
            &mut cred,
        )
        .is_ok()
    };
    if !ok || cred.is_null() {
        return None;
    }
    let out = unsafe {
        let c = &*cred;
        if c.CredentialBlob.is_null() || c.CredentialBlobSize == 0 {
            None
        } else {
            let bytes = std::slice::from_raw_parts(c.CredentialBlob, c.CredentialBlobSize as usize);
            let units: Vec<u16> = bytes
                .chunks_exact(2)
                .map(|p| u16::from_le_bytes([p[0], p[1]]))
                .collect();
            let s = String::from_utf16_lossy(&units);
            if s.is_empty() { None } else { Some(s) }
        }
    };
    unsafe { CredFree(cred as *const std::ffi::c_void) };
    out
}

/// Store (or replace) the vision API key.
pub fn cred_set(key: &str) -> Result<(), String> {
    use windows::Win32::Security::Credentials::{
        CredWriteW, CRED_PERSIST_LOCAL_MACHINE, CRED_TYPE_GENERIC, CREDENTIALW,
    };
    let mut target = wide_z(CRED_TARGET);
    let mut blob: Vec<u8> = key
        .encode_utf16()
        .flat_map(|u| u.to_le_bytes())
        .collect();
    let mut cred: CREDENTIALW = unsafe { std::mem::zeroed() };
    cred.Type = CRED_TYPE_GENERIC;
    cred.TargetName = windows::core::PWSTR(target.as_mut_ptr());
    cred.CredentialBlobSize = blob.len() as u32;
    cred.CredentialBlob = blob.as_mut_ptr();
    cred.Persist = CRED_PERSIST_LOCAL_MACHINE;
    unsafe { CredWriteW(&cred, 0) }
        .map_err(|e| format!("Credential Manager write failed: {e}"))?;
    Ok(())
}

/// Delete the stored vision API key.
pub fn cred_delete() -> Result<(), String> {
    use windows::Win32::Security::Credentials::{CredDeleteW, CRED_TYPE_GENERIC};
    let target = wide_z(CRED_TARGET);
    unsafe { CredDeleteW(windows::core::PCWSTR(target.as_ptr()), CRED_TYPE_GENERIC, None) }
        .map_err(|e| format!("Credential Manager delete failed: {e}"))?;
    Ok(())
}

// ---------------------------------------------------------------------------
// Escalation call
// ---------------------------------------------------------------------------

fn png_b64(img: &image::RgbaImage) -> Result<String, String> {
    use base64::Engine;
    let mut buf: Vec<u8> = Vec::new();
    image::DynamicImage::ImageRgba8(img.clone())
        .write_to(&mut Cursor::new(&mut buf), image::ImageFormat::Png)
        .map_err(|e| format!("encode region png: {e}"))?;
    Ok(base64::engine::general_purpose::STANDARD.encode(&buf))
}

/// Parse an OpenAI-shaped chat completion response down to the
/// answer object the model was asked for.
pub fn parse_answer(body: &str) -> Result<VisionAnswer, String> {
    let outer: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("vision response is not JSON: {e}"))?;
    let content = outer["choices"][0]["message"]["content"]
        .as_str()
        .ok_or_else(|| "vision response has no choices[0].message.content".to_string())?;
    let text = content.trim();
    let text = text
        .strip_prefix("```json")
        .or_else(|| text.strip_prefix("```"))
        .unwrap_or(text);
    let text = text.strip_suffix("```").unwrap_or(text).trim();
    let inner: serde_json::Value =
        serde_json::from_str(text).map_err(|e| format!("vision answer is not JSON: {e}"))?;
    let getf = |k: &str| inner.get(k).and_then(|v| v.as_f64());
    Ok(VisionAnswer {
        found: inner.get("found").and_then(|v| v.as_bool()).unwrap_or(false),
        text: inner
            .get("text")
            .and_then(|v| v.as_str())
            .map(|s| s.to_string()),
        x: getf("x"),
        y: getf("y"),
    })
}

/// Send one region image to the configured endpoint and parse
/// the answer. Errors never carry the API key.
pub fn escalate(cfg: &Config, img: &image::RgbaImage, query: &str) -> Result<VisionAnswer, String> {
    use windows::core::HSTRING;
    use windows::Foundation::Uri;
    use windows::Web::Http::{
        HttpClient, HttpMethod, HttpRequestMessage, HttpStringContent, HttpStatusCode,
    };
    use windows::Storage::Streams::UnicodeEncoding;

    if !cfg.vision_enabled {
        return Err("vision escalation is disabled".to_string());
    }
    let endpoint = cfg.vision_endpoint.trim();
    if endpoint.is_empty() {
        return Err("vision endpoint is not configured".to_string());
    }
    let model = cfg.vision_model.trim();
    if model.is_empty() {
        return Err("vision model is not configured".to_string());
    }
    ensure_winrt();
    let data_url = format!("data:image/png;base64,{}", png_b64(img)?);
    let prompt = format!(
        "Find the text \"{query}\" in this image. Reply with ONLY a JSON object: \
         {{\"found\": true, \"text\": \"<the matched text>\", \"x\": <center x in image pixels>, \
         \"y\": <center y in image pixels>}} — or {{\"found\": false}} if it is not present."
    );
    let body = serde_json::json!({
        "model": model,
        "messages": [{
            "role": "user",
            "content": [
                {"type": "text", "text": prompt},
                {"type": "image_url", "image_url": {"url": data_url}},
            ],
        }],
        "max_tokens": 300,
        "temperature": 0,
    })
    .to_string();

    let client = HttpClient::new().map_err(|e| format!("vision http client: {e}"))?;
    let uri = Uri::CreateUri(&HSTRING::from(endpoint))
        .map_err(|e| format!("vision endpoint url: {e}"))?;
    let method =
        HttpMethod::Post().map_err(|e| format!("vision method: {e}"))?;
    let request =
        HttpRequestMessage::new().map_err(|e| format!("vision request: {e}"))?;
    request
        .SetMethod(&method)
        .map_err(|e| format!("vision method set: {e}"))?;
    request
        .SetRequestUri(&uri)
        .map_err(|e| format!("vision uri set: {e}"))?;
    if let Some(key) = cred_get() {
        if !key.trim().is_empty() {
            request
                .Headers()
                .map_err(|e| format!("vision headers: {e}"))?
                .Append(
                    &HSTRING::from("Authorization"),
                    &HSTRING::from(format!("Bearer {}", key.trim())),
                )
                .map_err(|e| format!("vision auth header: {e}"))?;
        }
    }
    let content = HttpStringContent::CreateFromStringWithEncodingAndMediaType(
        &HSTRING::from(body),
        UnicodeEncoding::Utf8,
        &HSTRING::from("application/json"),
    )
    .map_err(|e| format!("vision body: {e}"))?;
    request
        .SetContent(&content)
        .map_err(|e| format!("vision content: {e}"))?;
    let op = client
        .SendRequestAsync(&request)
        .map_err(|e| format!("vision send: {e}"))?;
    let response = op.join().map_err(|e| format!("vision http call failed: {e}"))?;
    let status = response
        .StatusCode()
        .map_err(|e| format!("vision status: {e}"))?;
    let text = response
        .Content()
        .map_err(|e| format!("vision response content: {e}"))?
        .ReadAsStringAsync()
        .map_err(|e| format!("vision read start: {e}"))?
        .join()
        .map_err(|e| format!("vision read: {e}"))?
        .to_string();
    if status != HttpStatusCode::Ok {
        let snippet: String = text.chars().take(200).collect();
        return Err(format!("vision endpoint returned {status:?}: {snippet}"));
    }
    parse_answer(&text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg_with(triggers: &[&str], enabled: bool) -> Config {
        let mut c = Config::default();
        c.vision_enabled = enabled;
        c.vision_endpoint = "http://127.0.0.1:9999/v1/chat/completions".to_string();
        c.vision_model = "test-model".to_string();
        c.vision_triggers = triggers.iter().map(|s| s.to_string()).collect();
        c
    }

    #[test]
    fn trigger_matrix() {
        let on = cfg_with(&["find_miss"], true);
        assert!(should_escalate(&on, false, true, false));
        assert!(!should_escalate(&on, false, false, true));
        let off = cfg_with(&["find_miss"], false);
        assert!(!should_escalate(&off, true, true, true));
        let manual = cfg_with(&["manual_only"], true);
        assert!(!should_escalate(&manual, false, true, true));
        assert!(should_escalate(&manual, true, true, false));
        let lowconf = cfg_with(&["low_confidence"], true);
        assert!(should_escalate(&lowconf, false, true, true));
        assert!(!should_escalate(&lowconf, false, true, false));
        let noendpoint = {
            let mut c = cfg_with(&["find_miss"], true);
            c.vision_endpoint = String::new();
            c
        };
        assert!(!should_escalate(&noendpoint, true, true, true));
    }

    #[test]
    fn parse_openai_shape() {
        let body = r#"{"choices":[{"message":{"content":"{\"found\":true,\"text\":\"HELLO\",\"x\":12.5,\"y\":40}"}}]}"#;
        let a = parse_answer(body).unwrap();
        assert!(a.found);
        assert_eq!(a.text.as_deref(), Some("HELLO"));
        assert_eq!(a.x, Some(12.5));
        assert_eq!(a.y, Some(40.0));
    }

    #[test]
    fn parse_fenced_and_not_found() {
        let body = "{\"choices\":[{\"message\":{\"content\":\"```json\\n{\\\"found\\\":false}\\n```\"}}]}";
        let a = parse_answer(body).unwrap();
        assert!(!a.found);
        assert!(parse_answer("not json").is_err());
        assert!(parse_answer("{}").is_err());
    }

    #[test]
    fn endpoint_host_strips_path_and_userinfo() {
        assert_eq!(
            endpoint_host("https://user@api.example.com:8443/v1/chat"),
            "api.example.com"
        );
        assert_eq!(endpoint_host("http://127.0.0.1:8799/v1"), "127.0.0.1");
    }
}