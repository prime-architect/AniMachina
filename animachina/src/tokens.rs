//! Scoped client tokens (C7).
//!
//! The legacy single `auth_token` in config keeps working as an
//! implicit full-profile credential (still capped by the server
//! profile). Scoped tokens live in `tokens.toml` next to the
//! config, stored as SHA-256 hashes only; the plaintext is shown
//! once when issued from Settings. Each scoped token carries a
//! maximum profile: the effective profile for a connection is
//! the more restrictive of the server profile and the token
//! profile. A guided token may also carry its own app allowlist.

use crate::config::Profile;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::SystemTime;

/// Token store location: `tokens.toml` in the data dir, next to
/// the config (already a Tier 0 protected path under C9).
pub fn store_path() -> PathBuf {
    crate::config::data_dir().join("tokens.toml")
}

/// One issued token. Only the SHA-256 hex hash is stored.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct TokenRecord {
    pub name: String,
    pub hash: String,
    /// "observe" | "guided" | "full"; unknown values fail closed
    /// to observe at resolution time.
    #[serde(default = "default_profile_name")]
    pub profile: String,
    /// Guided tokens only: per-token app allowlist. None means
    /// "use the server guided allowlist".
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub allowlist: Option<Vec<String>>,
}

fn default_profile_name() -> String {
    "observe".to_string()
}

#[derive(Default, Serialize, Deserialize)]
struct TokenFile {
    #[serde(default)]
    tokens: Vec<TokenRecord>,
}

/// Who a connection authenticated as, for dispatch decisions.
#[derive(Clone, Debug)]
pub struct Credential {
    pub name: String,
    pub profile: Profile,
    pub allowlist: Option<Vec<String>>,
}

impl Credential {
    /// The legacy config token (and the no-auth loopback case):
    /// full profile, server allowlist. The server profile in
    /// config still caps it via `effective_profile`.
    pub fn legacy() -> Self {
        Credential {
            name: "legacy".to_string(),
            profile: Profile::Full,
            allowlist: None,
        }
    }
}

fn profile_rank(p: Profile) -> u8 {
    match p {
        Profile::Observe => 0,
        Profile::Guided => 1,
        Profile::Full => 2,
    }
}

/// Effective profile = the more restrictive of server and token.
pub fn effective_profile(server: Profile, token: Profile) -> Profile {
    if profile_rank(server) <= profile_rank(token) {
        server
    } else {
        token
    }
}

fn parse_profile(s: &str) -> Profile {
    match s.trim().to_ascii_lowercase().as_str() {
        "full" => Profile::Full,
        "guided" => Profile::Guided,
        // Unknown or missing values fail closed.
        _ => Profile::Observe,
    }
}

/// SHA-256 hex of raw bytes (chunk hashes, C8).
pub fn hash_bytes(data: &[u8]) -> String {
    let digest = Sha256::digest(data);
    digest.iter().map(|b| format!("{b:02x}")).collect()
}

/// SHA-256 hex of a token value; this is all that is stored.
pub fn hash_token(token: &str) -> String {
    hash_bytes(token.as_bytes())
}

/// 32 random bytes, hex (same shape as the legacy token).
pub fn generate_token() -> String {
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

/// Load the store file; a missing or unreadable file is an
/// empty store (the server still has the legacy token path).
pub fn load_tokens(path: &Path) -> Vec<TokenRecord> {
    match std::fs::read_to_string(path) {
        Ok(text) => match toml::from_str::<TokenFile>(&text) {
            Ok(f) => f.tokens,
            Err(e) => {
                tracing::warn!("tokens.toml did not parse ({e}); treating as empty");
                Vec::new()
            }
        },
        Err(_) => Vec::new(),
    }
}

/// Persist the store (called by Settings on issue/revoke; the
/// running server picks changes up by mtime).
pub fn save_tokens(path: &Path, records: &[TokenRecord]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create {}: {e}", parent.display()))?;
    }
    let file = TokenFile {
        tokens: records.to_vec(),
    };
    let text = toml::to_string(&file).map_err(|e| format!("serialize tokens: {e}"))?;
    std::fs::write(path, text).map_err(|e| format!("write {}: {e}", path.display()))
}

/// Record -> credential, normalizing the allowlist to lowercase.
fn credential_of(rec: &TokenRecord) -> Credential {
    Credential {
        name: rec.name.clone(),
        profile: parse_profile(&rec.profile),
        allowlist: rec.allowlist.as_ref().map(|list| {
            list.iter()
                .map(|p| p.trim().to_lowercase())
                .filter(|p| !p.is_empty())
                .collect()
        }),
    }
}

/// The scoped-token store with mtime-based reload, so issuing
/// or revoking in Settings takes effect without a restart.
pub struct TokenStore {
    path: PathBuf,
    cache: Mutex<(Option<SystemTime>, Vec<TokenRecord>)>,
}

impl TokenStore {
    pub fn new(path: PathBuf) -> Self {
        TokenStore {
            path,
            cache: Mutex::new((None, Vec::new())),
        }
    }

    fn mtime(&self) -> Option<SystemTime> {
        std::fs::metadata(&self.path).and_then(|m| m.modified()).ok()
    }

    /// Current records, reloading from disk when the file changed.
    pub fn records(&self) -> Vec<TokenRecord> {
        let now = self.mtime();
        let mut cache = self.cache.lock().unwrap();
        if cache.0 != now {
            cache.1 = load_tokens(&self.path);
            cache.0 = now;
        }
        cache.1.clone()
    }

    pub fn resolve(&self, presented: &str) -> Option<Credential> {
        let presented = presented.trim();
        if presented.is_empty() {
            return None;
        }
        let want = hash_token(presented);
        self.records()
            .iter()
            .find(|r| ct_eq(r.hash.trim().as_bytes(), want.as_bytes()))
            .map(credential_of)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hash_matches_sha256_vector() {
        assert_eq!(
            hash_token("abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
    }

    #[test]
    fn generated_tokens_are_64_hex_chars() {
        let a = generate_token();
        let b = generate_token();
        assert_eq!(a.len(), 64);
        assert!(a.chars().all(|c| c.is_ascii_hexdigit()));
        assert_ne!(a, b);
    }

    #[test]
    fn effective_profile_is_the_more_restrictive() {
        use Profile::{Full, Guided, Observe};
        assert_eq!(effective_profile(Full, Observe), Observe);
        assert_eq!(effective_profile(Observe, Full), Observe);
        assert_eq!(effective_profile(Full, Guided), Guided);
        assert_eq!(effective_profile(Guided, Full), Guided);
        assert_eq!(effective_profile(Guided, Observe), Observe);
        assert_eq!(effective_profile(Full, Full), Full);
        assert_eq!(effective_profile(Observe, Observe), Observe);
    }

    #[test]
    fn save_load_resolve_roundtrip() {
        let path = std::env::temp_dir().join(format!(
            "animachina-tokens-test-{}.toml",
            std::process::id()
        ));
        let store = TokenStore::new(path.clone());
        assert!(store.resolve("anything").is_none());
        let token = generate_token();
        let records = vec![TokenRecord {
            name: "obs".to_string(),
            hash: hash_token(&token),
            profile: "observe".to_string(),
            allowlist: None,
        }];
        save_tokens(&path, &records).unwrap();
        let cred = store.resolve(&token).expect("resolves after save");
        assert_eq!(cred.name, "obs");
        assert_eq!(cred.profile, Profile::Observe);
        assert!(store.resolve("wrong-token").is_none());
        // Revocation: empty store on disk resolves nothing.
        save_tokens(&path, &[]).unwrap();
        assert!(store.resolve(&token).is_none());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn unknown_profile_fails_closed_to_observe() {
        let rec = TokenRecord {
            name: "x".to_string(),
            hash: "00".to_string(),
            profile: "bogus".to_string(),
            allowlist: None,
        };
        assert_eq!(credential_of(&rec).profile, Profile::Observe);
    }

    #[test]
    fn guided_allowlist_is_carried_and_normalized() {
        let rec = TokenRecord {
            name: "g".to_string(),
            hash: "00".to_string(),
            profile: "guided".to_string(),
            allowlist: Some(vec!["Notepad.exe".to_string(), " calc.exe ".to_string()]),
        };
        let cred = credential_of(&rec);
        assert_eq!(cred.profile, Profile::Guided);
        assert_eq!(
            cred.allowlist,
            Some(vec!["notepad.exe".to_string(), "calc.exe".to_string()])
        );
    }
}