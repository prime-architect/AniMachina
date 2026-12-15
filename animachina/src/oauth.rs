//! Integrated OAuth 2.1 authorization server for MCP clients.
//!
//! animachina is normally a single-operator server, so the MCP
//! server doubles as its own authorization server: it publishes
//! protected-resource and authorization-server metadata, accepts
//! dynamic client registration, shows a local consent page, and
//! issues opaque bearer tokens. Only hashes of tokens are stored
//! (oauth.toml next to the config). A token carries one profile
//! scope (observe / guided / full), resolved into the same
//! Credential the static scoped tokens in tokens.rs produce.
//!
//! Clients are public clients: no client secret. The exchange is
//! protected by PKCE (S256 only). Authorization codes live in
//! memory for 120 seconds; access tokens live one hour with a
//! rotating 30-day refresh token.

use crate::config::Profile;
use crate::tokens::{hash_token, Credential};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::{SystemTime, UNIX_EPOCH};

pub const SCOPES_SUPPORTED: [&str; 3] = ["observe", "guided", "full"];
pub const ACCESS_TTL_S: i64 = 3600;
pub const REFRESH_TTL_S: i64 = 30 * 24 * 3600;
pub const CODE_TTL_S: i64 = 120;

/// Store location: oauth.toml in the data dir.
pub fn store_path() -> PathBuf {
    crate::config::data_dir().join("oauth.toml")
}

#[derive(Clone, Debug)]
pub struct OAuthError {
    pub error: &'static str,
    pub description: String,
    pub status: u16,
}

impl OAuthError {
    pub fn invalid_request(desc: impl Into<String>) -> Self {
        Self { error: "invalid_request", description: desc.into(), status: 400 }
    }
    pub fn invalid_client(desc: impl Into<String>) -> Self {
        Self { error: "invalid_client", description: desc.into(), status: 401 }
    }
    pub fn invalid_grant(desc: impl Into<String>) -> Self {
        Self { error: "invalid_grant", description: desc.into(), status: 400 }
    }
    pub fn invalid_scope(desc: impl Into<String>) -> Self {
        Self { error: "invalid_scope", description: desc.into(), status: 400 }
    }
    pub fn invalid_target(desc: impl Into<String>) -> Self {
        Self { error: "invalid_target", description: desc.into(), status: 400 }
    }
    pub fn unsupported_grant_type(desc: impl Into<String>) -> Self {
        Self { error: "unsupported_grant_type", description: desc.into(), status: 400 }
    }
}

pub type OAuthResult<T> = Result<T, OAuthError>;

fn now_epoch() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn random_hex() -> String {
    let bytes: [u8; 32] = rand::random();
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    diff == 0
}

/// RFC 7636 S256: BASE64URL(SHA256(verifier)) without padding.
pub fn pkce_s256(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

fn is_b64url(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '=')
}

fn profile_rank(p: Profile) -> u8 {
    match p {
        Profile::Observe => 0,
        Profile::Guided => 1,
        Profile::Full => 2,
    }
}

pub fn parse_scope(s: &str) -> Option<Profile> {
    match s.trim().to_ascii_lowercase().as_str() {
        "observe" => Some(Profile::Observe),
        "guided" => Some(Profile::Guided),
        "full" => Some(Profile::Full),
        _ => None,
    }
}

pub fn scope_for_profile(p: Profile) -> &'static str {
    match p {
        Profile::Observe => "observe",
        Profile::Guided => "guided",
        Profile::Full => "full",
    }
}

/// Parse a space-separated scope string. Unknown scopes are an
/// error; an empty string yields no scopes. The profile for a
/// scope set is the least restrictive requested scope, capped
/// again by the operator at consent time.
pub fn requested_profile(scope: &str) -> OAuthResult<Vec<Profile>> {
    let mut out = Vec::new();
    for part in scope.split_whitespace() {
        match parse_scope(part) {
            Some(p) => {
                if !out.contains(&p) {
                    out.push(p);
                }
            }
            None => {
                return Err(OAuthError::invalid_scope(format!(
                    "unsupported scope '{part}'"
                )))
            }
        }
    }
    Ok(out)
}

pub fn profile_for_scopes(scopes: &[Profile]) -> Profile {
    scopes
        .iter()
        .max_by_key(|p| profile_rank(**p))
        .copied()
        .unwrap_or(Profile::Observe)
}

/// Redirect URIs must be absolute, carry no fragment, and be
/// either HTTPS anywhere or HTTP to a loopback host only.
pub fn valid_redirect_uri(uri: &str) -> bool {
    if uri.is_empty() || uri.contains('#') || uri.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return false;
    }
    let Some((scheme, rest)) = uri.split_once("://") else {
        return false;
    };
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() {
        return false;
    }
    let hostport = authority.rsplit('@').next().unwrap_or(authority);
    let host = if let Some(rest2) = hostport.strip_prefix('[') {
        // IPv6 literal: [::1]:port or [::1]
        match rest2.split(']').next() {
            Some(h) => h,
            None => return false,
        }
    } else {
        hostport.split(':').next().unwrap_or(hostport)
    };
    let host = host.to_ascii_lowercase();
    match scheme.to_ascii_lowercase().as_str() {
        "https" => !host.is_empty(),
        "http" => matches!(host.as_str(), "localhost" | "127.0.0.1" | "::1"),
        _ => false,
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ClientRecord {
    pub client_id: String,
    pub client_name: String,
    pub redirect_uris: Vec<String>,
    pub scope: String,
    pub created_at: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct TokenRecord {
    access_hash: String,
    refresh_hash: String,
    client_id: String,
    profile: String,
    expires_at: i64,
    refresh_expires_at: i64,
    #[serde(default)]
    revoked: bool,
}

#[derive(Clone, Debug)]
struct CodeRecord {
    client_id: String,
    redirect_uri: String,
    challenge: String,
    profile: Profile,
    expires_at: i64,
}

#[derive(Default, Serialize, Deserialize)]
struct Persisted {
    #[serde(default)]
    clients: Vec<ClientRecord>,
    #[serde(default)]
    tokens: Vec<TokenRecord>,
}

#[derive(Clone, Debug)]
pub struct TokenPair {
    pub access_token: String,
    pub refresh_token: String,
    pub expires_in: i64,
    pub profile: Profile,
}

/// The OAuth store: registered clients and issued tokens on disk
/// (hashes only), authorization codes in memory.
pub struct OAuthStore {
    path: PathBuf,
    persisted: Mutex<Persisted>,
    codes: Mutex<HashMap<String, CodeRecord>>,
    loaded_mtime: Mutex<Option<std::time::SystemTime>>,
}

fn file_mtime(path: &PathBuf) -> Option<std::time::SystemTime> {
    std::fs::metadata(path).and_then(|m| m.modified()).ok()
}

impl OAuthStore {
    pub fn new(path: PathBuf) -> Self {
        let mut persisted: Persisted = match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Persisted>(&text) {
                Ok(f) => f,
                Err(e) => {
                    tracing::warn!("oauth.toml did not parse ({e}); treating as empty");
                    Persisted::default()
                }
            },
            Err(_) => Persisted::default(),
        };
        let now = now_epoch();
        persisted.tokens.retain(|t| t.refresh_expires_at > now);
        let mtime = file_mtime(&path);
        OAuthStore {
            path,
            persisted: Mutex::new(persisted),
            codes: Mutex::new(HashMap::new()),
            loaded_mtime: Mutex::new(mtime),
        }
    }

    fn save(&self, p: &Persisted) -> OAuthResult<()> {
        if let Some(parent) = self.path.parent() {
            std::fs::create_dir_all(parent).map_err(|e| {
                OAuthError::invalid_request(format!("cannot create {}: {e}", parent.display()))
            })?;
        }
        let text = toml::to_string(p)
            .map_err(|e| OAuthError::invalid_request(format!("serialize oauth store: {e}")))?;
        std::fs::write(&self.path, text)
            .map_err(|e| OAuthError::invalid_request(format!("write {}: {e}", self.path.display())))?;
        *self.loaded_mtime.lock().unwrap() = file_mtime(&self.path);
        Ok(())
    }

    /// Reload from disk when another process (the settings GUI
    /// revoking a client) rewrote the store file, so this
    /// process never resurrects revoked rows with a stale save.
    fn reload_if_changed(&self) {
        let mt = file_mtime(&self.path);
        {
            let cur = self.loaded_mtime.lock().unwrap();
            if mt.is_none() || mt == *cur {
                return;
            }
        }
        if let Ok(text) = std::fs::read_to_string(&self.path) {
            if let Ok(mut fresh) = toml::from_str::<Persisted>(&text) {
                let now = now_epoch();
                fresh.tokens.retain(|t| t.refresh_expires_at > now);
                *self.persisted.lock().unwrap() = fresh;
                *self.loaded_mtime.lock().unwrap() = mt;
            }
        }
    }

    /// All registered clients (for the settings GUI list).
    pub fn list_clients(&self) -> Vec<ClientRecord> {
        self.reload_if_changed();
        self.persisted.lock().unwrap().clients.clone()
    }

    pub fn register_client(
        &self,
        client_name: &str,
        redirect_uris: &[String],
        scope: &str,
    ) -> OAuthResult<ClientRecord> {
        self.reload_if_changed();
        if redirect_uris.is_empty() || redirect_uris.len() > 10 {
            return Err(OAuthError::invalid_request(
                "redirect_uris must carry 1 to 10 entries",
            ));
        }
        for uri in redirect_uris {
            if !valid_redirect_uri(uri) {
                return Err(OAuthError::invalid_request(format!(
                    "redirect_uri '{uri}' is not allowed (use https, or http on loopback, with no fragment)"
                )));
            }
        }
        requested_profile(scope)?;
        let name = client_name.trim();
        let rec = ClientRecord {
            client_id: random_hex(),
            client_name: if name.is_empty() {
                "MCP client".to_string()
            } else {
                name.chars().take(100).collect()
            },
            redirect_uris: redirect_uris.to_vec(),
            scope: scope.trim().to_string(),
            created_at: now_epoch(),
        };
        let mut p = self.persisted.lock().unwrap();
        p.clients.push(rec.clone());
        self.save(&p)?;
        Ok(rec)
    }

    pub fn client(&self, client_id: &str) -> Option<ClientRecord> {
        self.reload_if_changed();
        self.persisted
            .lock()
            .unwrap()
            .clients
            .iter()
            .find(|c| c.client_id == client_id)
            .cloned()
    }

    // Used by tests and store cleanup; no HTTP delete endpoint.
    #[allow(dead_code)]
    pub fn delete_client(&self, client_id: &str) -> bool {
        self.reload_if_changed();
        let removed;
        {
            let mut p = self.persisted.lock().unwrap();
            let before = p.clients.len();
            p.clients.retain(|c| c.client_id != client_id);
            removed = p.clients.len() != before;
            if removed {
                p.tokens.retain(|t| t.client_id != client_id);
                let _ = self.save(&p);
            }
        }
        removed
    }

    /// Issue a single-use authorization code after consent. The
    /// profile is the scope the operator actually approved.
    pub fn issue_code(
        &self,
        client_id: &str,
        redirect_uri: &str,
        challenge: &str,
        profile: Profile,
    ) -> OAuthResult<String> {
        let client = self
            .client(client_id)
            .ok_or_else(|| OAuthError::invalid_client("unknown client_id"))?;
        if !client.redirect_uris.iter().any(|u| u == redirect_uri) {
            return Err(OAuthError::invalid_request(
                "redirect_uri is not registered for this client",
            ));
        }
        if challenge.len() < 43 || challenge.len() > 128 || !is_b64url(challenge) {
            return Err(OAuthError::invalid_request(
                "code_challenge must be 43 to 128 base64url characters (S256)",
            ));
        }
        let code = random_hex();
        self.codes.lock().unwrap().insert(
            hash_token(&code),
            CodeRecord {
                client_id: client_id.to_string(),
                redirect_uri: redirect_uri.to_string(),
                challenge: challenge.trim_end_matches('=').to_string(),
                profile,
                expires_at: now_epoch() + CODE_TTL_S,
            },
        );
        Ok(code)
    }

    fn issue_pair(&self, client_id: &str, profile: Profile) -> TokenPair {
        self.reload_if_changed();
        let mut access = random_hex();
        let mut refresh = random_hex();
        while refresh == access {
            refresh = random_hex();
        }
        let now = now_epoch();
        {
            let mut p = self.persisted.lock().unwrap();
            p.tokens.push(TokenRecord {
                access_hash: hash_token(&access),
                refresh_hash: hash_token(&refresh),
                client_id: client_id.to_string(),
                profile: scope_for_profile(profile).to_string(),
                expires_at: now + ACCESS_TTL_S,
                refresh_expires_at: now + REFRESH_TTL_S,
                revoked: false,
            });
            let _ = self.save(&p);
        }
        TokenPair {
            access_token: access.split_off(0),
            refresh_token: refresh,
            expires_in: ACCESS_TTL_S,
            profile,
        }
    }

    /// Exchange a code. The code is consumed on any attempt, so a
    /// wrong verifier still burns it.
    pub fn exchange_code(
        &self,
        code: &str,
        client_id: &str,
        redirect_uri: &str,
        verifier: &str,
    ) -> OAuthResult<TokenPair> {
        let rec = {
            let mut codes = self.codes.lock().unwrap();
            codes
                .remove(&hash_token(code))
                .ok_or_else(|| OAuthError::invalid_grant("unknown or expired code"))?
        };
        if rec.expires_at <= now_epoch() {
            return Err(OAuthError::invalid_grant("code expired"));
        }
        if rec.client_id != client_id {
            return Err(OAuthError::invalid_grant("code was issued to a different client"));
        }
        if rec.redirect_uri != redirect_uri {
            return Err(OAuthError::invalid_grant("redirect_uri does not match the code"));
        }
        if verifier.len() < 43
            || verifier.len() > 128
            || !verifier
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.' | '_' | '~'))
        {
            return Err(OAuthError::invalid_request("code_verifier is malformed"));
        }
        let computed = pkce_s256(verifier);
        if !ct_eq(
            computed.trim_end_matches('=').as_bytes(),
            rec.challenge.as_bytes(),
        ) {
            return Err(OAuthError::invalid_grant("PKCE verification failed"));
        }
        Ok(self.issue_pair(client_id, rec.profile))
    }

    pub fn refresh(&self, presented: &str, client_id: Option<&str>) -> OAuthResult<TokenPair> {
        self.reload_if_changed();
        let want = hash_token(presented.trim());
        let mut p = self.persisted.lock().unwrap();
        let idx = p
            .tokens
            .iter()
            .position(|t| ct_eq(t.refresh_hash.as_bytes(), want.as_bytes()));
        let Some(idx) = idx else {
            return Err(OAuthError::invalid_grant("unknown refresh token"));
        };
        let rec = p.tokens[idx].clone();
        if rec.revoked || rec.refresh_expires_at <= now_epoch() {
            return Err(OAuthError::invalid_grant("refresh token expired or revoked"));
        }
        if let Some(cid) = client_id {
            if rec.client_id != cid {
                return Err(OAuthError::invalid_grant(
                    "refresh token was issued to a different client",
                ));
            }
        }
        // Rotation: the presented refresh token dies here.
        p.tokens.remove(idx);
        self.save(&p)?;
        let profile = parse_scope(&rec.profile).unwrap_or(Profile::Observe);
        drop(p);
        Ok(self.issue_pair(&rec.client_id, profile))
    }

    pub fn revoke(&self, presented: &str, client_id: Option<&str>) -> bool {
        self.reload_if_changed();
        let want = hash_token(presented.trim());
        let mut p = self.persisted.lock().unwrap();
        let before = p.tokens.len();
        p.tokens.retain(|t| {
            let hit = ct_eq(t.access_hash.as_bytes(), want.as_bytes())
                || ct_eq(t.refresh_hash.as_bytes(), want.as_bytes());
            let client_ok = client_id.map_or(true, |cid| t.client_id == cid);
            !(hit && client_ok)
        });
        let removed = p.tokens.len() != before;
        if removed {
            let _ = self.save(&p);
        }
        removed
    }

    pub fn is_empty(&self) -> bool {
        self.reload_if_changed();
        let p = self.persisted.lock().unwrap();
        p.clients.is_empty() && p.tokens.is_empty()
    }

    pub fn resolve(&self, presented: &str) -> Option<Credential> {
        let presented = presented.trim();
        if presented.is_empty() {
            return None;
        }
        self.reload_if_changed();
        let want = hash_token(presented);
        let now = now_epoch();
        let p = self.persisted.lock().unwrap();
        let rec = p
            .tokens
            .iter()
            .find(|t| !t.revoked && t.expires_at > now && ct_eq(t.access_hash.as_bytes(), want.as_bytes()))?;
        let client = p.clients.iter().find(|c| c.client_id == rec.client_id)?;
        let name = if client.client_name.trim().is_empty() {
            format!("oauth:{}", &client.client_id[..8.min(client.client_id.len())])
        } else {
            client.client_name.clone()
        };
        Some(Credential {
            name,
            profile: parse_scope(&rec.profile).unwrap_or(Profile::Observe),
            allowlist: None,
        })
    }
}

/// Registered-client count from a fresh store read (setup state).
pub fn registered_client_count() -> usize {
    OAuthStore::new(store_path()).list_clients().len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store(tag: &str) -> (OAuthStore, PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "animachina-oauth-test-{tag}-{}.toml",
            std::process::id()
        ));
        let _ = std::fs::remove_file(&path);
        (OAuthStore::new(path.clone()), path)
    }

    const REDIRECT: &str = "http://127.0.0.1:8765/callback";
    const VERIFIER: &str = "test-verifier-0123456789-abcdefghijklmnopqrstuvwxyz-0123456789";

    fn register_full(store: &OAuthStore) -> ClientRecord {
        store
            .register_client("Test Client", &[REDIRECT.to_string()], "full")
            .expect("register")
    }

    #[test]
    fn pkce_rfc7636_vector() {
        assert_eq!(
            pkce_s256("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    #[test]
    fn register_validates_redirect_uris() {
        let (store, _path) = test_store("uris");
        let frag = store.register_client("x", &["https://example.com/cb#frag".into()], "");
        assert_eq!(frag.unwrap_err().error, "invalid_request");
        let plain = store.register_client("x", &["http://example.com/cb".into()], "");
        assert_eq!(plain.unwrap_err().error, "invalid_request");
        let none = store.register_client("x", &[], "");
        assert!(none.is_err());
        assert!(store
            .register_client("x", &[REDIRECT.into()], "")
            .is_ok());
        assert!(store
            .register_client("x", &["https://example.com/cb".into()], "guided full")
            .is_ok());
    }

    #[test]
    fn register_rejects_unknown_scope() {
        let (store, _path) = test_store("scope");
        let err = store
            .register_client("x", &[REDIRECT.into()], "admin")
            .unwrap_err();
        assert_eq!(err.error, "invalid_scope");
        let err = requested_profile("full bogus").unwrap_err();
        assert_eq!(err.error, "invalid_scope");
    }

    #[test]
    fn code_exchange_happy_path_and_single_use() {
        let (store, _path) = test_store("exchange");
        let client = register_full(&store);
        let challenge = pkce_s256(VERIFIER);
        let code = store
            .issue_code(&client.client_id, REDIRECT, &challenge, Profile::Full)
            .expect("code");
        let pair = store
            .exchange_code(&code, &client.client_id, REDIRECT, VERIFIER)
            .expect("exchange");
        assert_eq!(pair.profile, Profile::Full);
        assert_eq!(pair.expires_in, ACCESS_TTL_S);
        assert_ne!(pair.access_token, pair.refresh_token);
        let cred = store.resolve(&pair.access_token).expect("resolve");
        assert_eq!(cred.profile, Profile::Full);
        assert_eq!(cred.name, "Test Client");
        // Single use: the same code never exchanges twice.
        let again = store.exchange_code(&code, &client.client_id, REDIRECT, VERIFIER);
        assert_eq!(again.unwrap_err().error, "invalid_grant");
    }

    #[test]
    fn wrong_verifier_fails_and_consumes_code() {
        let (store, _path) = test_store("verifier");
        let client = register_full(&store);
        let code = store
            .issue_code(&client.client_id, REDIRECT, &pkce_s256(VERIFIER), Profile::Guided)
            .expect("code");
        let wrong = "wrong-verifier-0123456789-abcdefghijklmnopqrstuvwxyz-0123456789";
        let err = store
            .exchange_code(&code, &client.client_id, REDIRECT, wrong)
            .unwrap_err();
        assert_eq!(err.error, "invalid_grant");
        // Burned: even the right verifier cannot reuse it now.
        let retry = store.exchange_code(&code, &client.client_id, REDIRECT, VERIFIER);
        assert!(retry.is_err());
        assert!(store.resolve("anything").is_none());
    }

    #[test]
    fn code_checks_client_and_redirect() {
        let (store, _path) = test_store("codechecks");
        let client = register_full(&store);
        let code = store
            .issue_code(&client.client_id, REDIRECT, &pkce_s256(VERIFIER), Profile::Full)
            .expect("code");
        let err = store
            .exchange_code(&code, "other-client", REDIRECT, VERIFIER)
            .unwrap_err();
        assert_eq!(err.error, "invalid_grant");
        let code2 = store
            .issue_code(&client.client_id, REDIRECT, &pkce_s256(VERIFIER), Profile::Full)
            .expect("code2");
        let err = store
            .exchange_code(&code2, &client.client_id, "http://127.0.0.1:9999/other", VERIFIER)
            .unwrap_err();
        assert_eq!(err.error, "invalid_grant");
        let unregistered = store.issue_code(
            &client.client_id,
            "http://127.0.0.1:1234/evil",
            &pkce_s256(VERIFIER),
            Profile::Full,
        );
        assert!(unregistered.is_err());
    }

    #[test]
    fn refresh_rotates_and_old_refresh_dies() {
        let (store, path) = test_store("refresh");
        let client = register_full(&store);
        let code = store
            .issue_code(&client.client_id, REDIRECT, &pkce_s256(VERIFIER), Profile::Full)
            .expect("code");
        let pair = store
            .exchange_code(&code, &client.client_id, REDIRECT, VERIFIER)
            .expect("exchange");
        let pair2 = store
            .refresh(&pair.refresh_token, Some(&client.client_id))
            .expect("refresh");
        assert_ne!(pair2.access_token, pair.access_token);
        assert!(store.resolve(&pair2.access_token).is_some());
        let reuse = store.refresh(&pair.refresh_token, Some(&client.client_id));
        assert_eq!(reuse.unwrap_err().error, "invalid_grant");
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn revoke_kills_access_and_delete_client_revokes_all() {
        let (store, path) = test_store("revoke");
        let client = register_full(&store);
        let code = store
            .issue_code(&client.client_id, REDIRECT, &pkce_s256(VERIFIER), Profile::Guided)
            .expect("code");
        let pair = store
            .exchange_code(&code, &client.client_id, REDIRECT, VERIFIER)
            .expect("exchange");
        assert!(store.revoke(&pair.access_token, None));
        assert!(store.resolve(&pair.access_token).is_none());
        let code2 = store
            .issue_code(&client.client_id, REDIRECT, &pkce_s256(VERIFIER), Profile::Guided)
            .expect("code2");
        let pair2 = store
            .exchange_code(&code2, &client.client_id, REDIRECT, VERIFIER)
            .expect("exchange2");
        assert!(store.resolve(&pair2.access_token).is_some());
        assert!(store.delete_client(&client.client_id));
        assert!(store.resolve(&pair2.access_token).is_none());
        assert!(store.client(&client.client_id).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn expired_access_token_does_not_resolve() {
        let (store, path) = test_store("expiry");
        let client = register_full(&store);
        let code = store
            .issue_code(&client.client_id, REDIRECT, &pkce_s256(VERIFIER), Profile::Full)
            .expect("code");
        let pair = store
            .exchange_code(&code, &client.client_id, REDIRECT, VERIFIER)
            .expect("exchange");
        assert!(store.resolve(&pair.access_token).is_some());
        {
            let mut p = store.persisted.lock().unwrap();
            for t in p.tokens.iter_mut() {
                t.expires_at = 0;
            }
        }
        assert!(store.resolve(&pair.access_token).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn persisted_store_roundtrips_clients_and_tokens() {
        let (store, path) = test_store("persist");
        let client = register_full(&store);
        let code = store
            .issue_code(&client.client_id, REDIRECT, &pkce_s256(VERIFIER), Profile::Guided)
            .expect("code");
        let pair = store
            .exchange_code(&code, &client.client_id, REDIRECT, VERIFIER)
            .expect("exchange");
        let reopened = OAuthStore::new(path.clone());
        assert!(reopened.client(&client.client_id).is_some());
        let cred = reopened.resolve(&pair.access_token).expect("resolve");
        assert_eq!(cred.profile, Profile::Guided);
        // The file holds hashes only, never the raw token.
        let text = std::fs::read_to_string(&path).expect("read store");
        assert!(!text.contains(&pair.access_token));
        assert!(!text.contains(&pair.refresh_token));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn scope_profile_mapping_is_least_privilege_by_default() {
        assert_eq!(profile_for_scopes(&[]), Profile::Observe);
        assert_eq!(
            profile_for_scopes(&[Profile::Observe, Profile::Guided]),
            Profile::Guided
        );
        assert_eq!(scope_for_profile(Profile::Full), "full");
        assert!(parse_scope("bogus").is_none());
    }
}
