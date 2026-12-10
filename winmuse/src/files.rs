//! Jailed file access (fork spec section 4): `read_file` /
//! `write_file` (base64, chunked by offset + length so multi-MB
//! files transfer byte-exact) and `list_dir`, confined to
//! config-defined roots. Default root: the user's profile
//! directory. Jail refusals are hard errors.

use std::path::{Component, Path, PathBuf};

use base64::Engine;

use crate::config::Config;

pub const DEFAULT_READ_CHUNK: u64 = 4 * 1024 * 1024;
pub const MAX_CHUNK: u64 = 16 * 1024 * 1024;

fn expand_env(s: &str) -> String {
    let mut out = s.to_string();
    for var in ["USERPROFILE", "LOCALAPPDATA", "APPDATA", "HOME"] {
        if let Ok(v) = std::env::var(var) {
            out = out.replace(&format!("%{var}%"), &v);
        }
    }
    out
}

/// Jail roots with the default (user profile) first. Config roots
/// are appended; entries that do not exist are skipped with the
/// first existing root kept mandatory.
pub fn jail_roots(cfg: &Config) -> Vec<PathBuf> {
    let mut roots: Vec<PathBuf> = Vec::new();
    let mut push = |p: PathBuf| {
        if let Ok(c) = std::fs::canonicalize(&p) {
            if !roots.contains(&c) {
                roots.push(c);
            }
        }
    };
    if let Ok(profile) = std::env::var("USERPROFILE") {
        push(PathBuf::from(profile));
    }
    for r in &cfg.file_roots {
        push(PathBuf::from(expand_env(&r.to_string_lossy())));
    }
    roots
}

/// Lexical normalization of an absolute path (resolves `.`/`..`
/// without touching the filesystem), so symlink-free parent
/// resolution can still be jail-checked.
fn normalize_lexical(p: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in p.components() {
        match comp {
            Component::RootDir => out.push(Component::RootDir.as_os_str()),
            Component::Prefix(pr) => out.push(pr.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                out.pop();
            }
            Component::Normal(c) => out.push(c),
        }
    }
    out
}

fn is_inside(path: &Path, root: &Path) -> bool {
    // Windows paths compare case-insensitively.
    let p = normalize_lexical(path).to_string_lossy().to_lowercase();
    let r = normalize_lexical(root).to_string_lossy().to_lowercase();
    p == r || p.starts_with(&format!("{r}\\"))
}

/// Resolve a tool path to an absolute jailed path or a hard error.
/// Relative paths resolve under the first (default) root. For
/// writes to not-yet-existing files, the parent directory is
/// canonicalized (following symlinks) and then jail-checked.
pub fn resolve(cfg: &Config, raw: &str, for_write: bool) -> Result<PathBuf, String> {
    let roots = jail_roots(cfg);
    if roots.is_empty() {
        return Err("file jail: no jail roots exist (user profile missing)".to_string());
    }
    let given = PathBuf::from(raw);
    let absolute = if given.is_absolute() {
        given
    } else {
        roots[0].join(given)
    };
    let resolved = if for_write {
        // Canonicalize the deepest existing ancestor, then append
        // the remaining (lexically normalized) components.
        let mut ancestor = normalize_lexical(&absolute);
        let mut tail: Vec<std::ffi::OsString> = Vec::new();
        loop {
            if ancestor.exists() {
                let canon = std::fs::canonicalize(&ancestor)
                    .map_err(|e| format!("cannot resolve {}: {e}", ancestor.display()))?;
                let mut p = canon;
                for c in tail.iter().rev() {
                    p.push(c);
                }
                break normalize_lexical(&p);
            }
            match ancestor.file_name() {
                Some(name) => {
                    tail.push(name.to_os_string());
                    ancestor.pop();
                }
                None => break normalize_lexical(&absolute),
            }
        }
    } else {
        match std::fs::canonicalize(&absolute) {
            Ok(c) => c,
            Err(_) => normalize_lexical(&absolute),
        }
    };
    if roots.iter().any(|r| is_inside(&resolved, r)) {
        Ok(resolved)
    } else {
        Err(format!(
            "REFUSED: path '{}' is outside the file jail (roots: {})",
            resolved.display(),
            roots.iter().map(|r| r.display().to_string()).collect::<Vec<_>>().join("; ")
        ))
    }
}

pub struct ReadResult {
    pub path: PathBuf,
    pub offset: u64,
    pub data: Vec<u8>,
    pub total_size: u64,
    pub eof: bool,
}

pub fn read_file(cfg: &Config, raw: &str, offset: u64, length: Option<u64>) -> Result<ReadResult, String> {
    let path = resolve(cfg, raw, false)?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("read_file {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("read_file: '{}' is not a file", path.display()));
    }
    let len = length.unwrap_or(DEFAULT_READ_CHUNK).min(MAX_CHUNK);
    use std::io::{Read, Seek, SeekFrom};
    let mut f = std::fs::File::open(&path).map_err(|e| format!("open {}: {e}", path.display()))?;
    f.seek(SeekFrom::Start(offset)).map_err(|e| format!("seek: {e}"))?;
    let mut buf = vec![0u8; len as usize];
    let mut filled = 0usize;
    while filled < buf.len() {
        match f.read(&mut buf[filled..]) {
            Ok(0) => break,
            Ok(n) => filled += n,
            Err(e) => return Err(format!("read: {e}")),
        }
    }
    buf.truncate(filled);
    let total = meta.len();
    Ok(ReadResult {
        eof: offset + filled as u64 >= total,
        path,
        offset,
        data: buf,
        total_size: total,
    })
}

pub fn write_file(cfg: &Config, raw: &str, data_b64: &str, offset: u64) -> Result<(PathBuf, usize, u64), String> {
    let path = resolve(cfg, raw, true)?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
        // Re-check after creation (canonical parent may differ).
        let rechecked = resolve(cfg, &path.to_string_lossy(), true)?;
        let _ = rechecked;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_b64)
        .map_err(|e| format!("write_file: invalid base64 data: {e}"))?;
    use std::io::{Seek, SeekFrom, Write};
    let mut f = std::fs::OpenOptions::new()
        .create(true)
        .write(true)
        .open(&path)
        .map_err(|e| format!("create {}: {e}", path.display()))?;
    f.seek(SeekFrom::Start(offset)).map_err(|e| format!("seek: {e}"))?;
    f.write_all(&bytes).map_err(|e| format!("write: {e}"))?;
    f.flush().map_err(|e| format!("flush: {e}"))?;
    let total = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    Ok((path, bytes.len(), total))
}

pub fn list_dir(cfg: &Config, raw: Option<&str>) -> Result<(PathBuf, Vec<(String, bool, u64)>), String> {
    let path = match raw {
        Some(r) if !r.trim().is_empty() => resolve(cfg, r, false)?,
        _ => jail_roots(cfg)
            .into_iter()
            .next()
            .ok_or_else(|| "file jail: no jail roots exist".to_string())?,
    };
    let rd = std::fs::read_dir(&path).map_err(|e| format!("list_dir {}: {e}", path.display()))?;
    let mut entries: Vec<(String, bool, u64)> = Vec::new();
    for ent in rd.flatten() {
        let name = ent.file_name().to_string_lossy().into_owned();
        let is_dir = ent.file_type().map(|t| t.is_dir()).unwrap_or(false);
        let size = ent.metadata().map(|m| m.len()).unwrap_or(0);
        entries.push((name, is_dir, if is_dir { 0 } else { size }));
    }
    entries.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
    Ok((path, entries))
}
