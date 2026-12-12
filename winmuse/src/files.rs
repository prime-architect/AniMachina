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
pub(crate) fn normalize_lexical(p: &Path) -> PathBuf {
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
    // Windows paths compare case-insensitively. A root that
    // itself ends in a separator (a drive root like C:\,
    // canonicalized to \\?\C:\) must match as a prefix
    // without doubling the separator, or the root matches
    // nothing beneath it.
    let p = normalize_lexical(path).to_string_lossy().to_lowercase();
    let r = normalize_lexical(root).to_string_lossy().to_lowercase();
    if p == r {
        return true;
    }
    let prefix = if r.ends_with('\\') { r } else { format!("{r}\\") };
    p.starts_with(&prefix)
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

/// Streaming SHA-256 of a whole file (C8 completion proof).
pub fn file_sha256(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    use std::io::Read;
    let mut f = std::fs::File::open(path)
        .map_err(|e| format!("open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 1024 * 1024];
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("read {}: {e}", path.display()))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

pub fn read_file(cfg: &Config, raw: &str, offset: u64, length: Option<u64>) -> Result<ReadResult, String> {
    let path = resolve(cfg, raw, false)?;
    let meta = std::fs::metadata(&path).map_err(|e| format!("read_file {}: {e}", path.display()))?;
    if !meta.is_file() {
        return Err(format!("read_file: '{}' is not a file", path.display()));
    }
    let default_len = if cfg.transfer_chunk_bytes > 0 {
        cfg.transfer_chunk_bytes
    } else {
        DEFAULT_READ_CHUNK
    };
    let len = length.unwrap_or(default_len).min(MAX_CHUNK);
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

pub fn write_file(
    cfg: &Config,
    raw: &str,
    data_b64: &str,
    offset: u64,
    override_protected: bool,
    expected_chunk_sha256: Option<&str>,
 ) -> Result<(PathBuf, usize, u64, String, String), String> {
    let path = resolve(cfg, raw, true)?;
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data_b64)
        .map_err(|e| format!("write_file: invalid base64 data: {e}"))?;
    let chunk_sha256 = crate::tokens::hash_bytes(&bytes);
    // Client-verified acknowledgement (spec 11): when the
    // client states the hash it believes it sent, the chunk
    // is verified before anything is written and a mismatch
    // is refused, so progress can only be acknowledged for a
    // chunk whose bytes are proven, not merely received.
    if let Some(expected) = expected_chunk_sha256 {
        if !expected.trim().is_empty()
            && !chunk_sha256.eq_ignore_ascii_case(expected.trim())
        {
            return Err(format!(
                "chunk_sha256 mismatch: client expected {expected}, server computed {chunk_sha256}; chunk refused and not acknowledged"
            ));
        }
    }
    // Protected-paths wall (C9): checked before anything is
    // created or written; reads are never walled.
    let canon = crate::protected::canonicalize_for_wall(&path);
    let detail = crate::protected::check_write_with_mass(
        cfg,
        &canon,
        1,
        bytes.len() as u64,
        override_protected,
    )?;
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create dir {}: {e}", parent.display()))?;
        // Re-check after creation (canonical parent may differ).
        let rechecked = resolve(cfg, &path.to_string_lossy(), true)?;
        let _ = rechecked;
    }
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
    Ok((path, bytes.len(), total, detail, chunk_sha256))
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

pub struct DeleteOutcome {
    pub path: PathBuf,
    pub files_removed: u64,
    pub quarantined_to: Option<PathBuf>,
    pub detail: String,
}

fn walk_count(root: &Path) -> (u64, u64) {
    let mut count = 0u64;
    let mut bytes = 0u64;
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        if let Ok(rd) = std::fs::read_dir(&d) {
            for ent in rd.flatten() {
                let p = ent.path();
                let is_dir = ent.file_type().map(|t| t.is_dir()).unwrap_or(false);
                if is_dir {
                    stack.push(p);
                } else {
                    count += 1;
                    bytes += ent.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
        }
    }
    (count, bytes)
}

fn copy_recursive(src: &Path, dst: &Path) -> Result<(), String> {
    let meta = std::fs::metadata(src).map_err(|e| format!("stat {}: {e}", src.display()))?;
    if meta.is_dir() {
        std::fs::create_dir_all(dst)
            .map_err(|e| format!("create dir {}: {e}", dst.display()))?;
        let rd = std::fs::read_dir(src).map_err(|e| format!("read {}: {e}", src.display()))?;
        for ent in rd.flatten() {
            copy_recursive(&ent.path(), &dst.join(ent.file_name()))?;
        }
        Ok(())
    } else {
        if let Some(parent) = dst.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
        }
        std::fs::copy(src, dst).map_err(|e| format!("copy {}: {e}", src.display()))?;
        Ok(())
    }
}

fn move_path(src: &Path, dst: &Path) -> Result<(), String> {
    if std::fs::rename(src, dst).is_ok() {
        return Ok(());
    }
    copy_recursive(src, dst)?;
    let meta = std::fs::metadata(src).map_err(|e| format!("stat {}: {e}", src.display()))?;
    if meta.is_dir() {
        std::fs::remove_dir_all(src).map_err(|e| format!("remove: {e}"))
    } else {
        std::fs::remove_file(src).map_err(|e| format!("remove: {e}"))
    }
}

/// Delete a file or directory inside the jail (C9): walled
/// like writes, mass-counted before recursive deletes, and
/// quarantined instead of deleted for Tier 1 targets when
/// quarantine mode is on.
pub fn delete_file(
    cfg: &Config,
    raw: &str,
    recursive: bool,
    override_protected: bool,
 ) -> Result<DeleteOutcome, String> {
    let path = resolve(cfg, raw, false)?;
    let canon = crate::protected::canonicalize_for_wall(&path);
    let meta =
        std::fs::metadata(&canon).map_err(|e| format!("delete_file {}: {e}", path.display()))?;
    let (count, bytes) = if meta.is_dir() {
        walk_count(&canon)
    } else {
        (1, meta.len())
    };
    if meta.is_dir() && !recursive {
        let empty = std::fs::read_dir(&canon)
            .map(|mut d| d.next().is_none())
            .unwrap_or(false);
        if !empty {
            return Err(format!(
                "delete_file: '{}' is a non-empty directory (pass recursive=true)",
                path.display()
            ));
        }
    }
    let detail = crate::protected::check_write_with_mass(
        cfg,
        &canon,
        count,
        bytes,
        override_protected,
    )?;
    if cfg.protected_quarantine && !detail.is_empty() {
        let qdir = crate::config::data_dir().join("quarantine");
        std::fs::create_dir_all(&qdir)
            .map_err(|e| format!("create quarantine dir: {e}"))?;
        let secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let base = canon
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_string());
        let safe: String = base
            .chars()
            .map(|c| if c.is_alphanumeric() || c == '.' || c == '-' || c == '_' { c } else { '_' })
            .collect();
        let dest = qdir.join(format!("{secs}-{safe}"));
        move_path(&canon, &dest)?;
        return Ok(DeleteOutcome {
            path,
            files_removed: count,
            quarantined_to: Some(dest),
            detail,
        });
    }
    if meta.is_dir() {
        if recursive {
            std::fs::remove_dir_all(&canon)
        } else {
            std::fs::remove_dir(&canon)
        }
        .map_err(|e| format!("delete dir {}: {e}", path.display()))?;
    } else {
        std::fs::remove_file(&canon)
            .map_err(|e| format!("delete file {}: {e}", path.display()))?;
    }
    Ok(DeleteOutcome {
        path,
        files_removed: count,
        quarantined_to: None,
        detail,
    })
}

/// Restore a quarantined item to a jailed destination (C9).
pub fn restore_quarantined(
    cfg: &Config,
    quarantine_raw: &str,
    dest_raw: &str,
    override_protected: bool,
 ) -> Result<PathBuf, String> {
    let qroot = crate::config::data_dir().join("quarantine");
    let src = resolve(cfg, quarantine_raw, false)?;
    let src_canon = crate::protected::canonicalize_for_wall(&src);
    let q_canon = crate::protected::canonicalize_for_wall(&qroot);
    let src_norm = src_canon.to_string_lossy().to_lowercase();
    let q_norm = q_canon.to_string_lossy().to_lowercase();
    if !(src_norm == q_norm || src_norm.starts_with(&format!("{q_norm}\\"))) {
        return Err(format!(
            "REFUSED: quarantine_path must be inside the quarantine holding folder: {}",
            src.display()
        ));
    }
    let dest = resolve(cfg, dest_raw, true)?;
    let dest_canon = crate::protected::canonicalize_for_wall(&dest);
    let (_, bytes) = {
        let m = std::fs::metadata(&src_canon)
            .map_err(|e| format!("stat quarantine item: {e}"))?;
        if m.is_dir() {
            walk_count(&src_canon)
        } else {
            (1, m.len())
        }
    };
    let _detail = crate::protected::check_write_with_mass(
        cfg,
        &dest_canon,
        1,
        bytes,
        override_protected,
    )?;
    if let Some(parent) = dest.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create dir {}: {e}", parent.display()))?;
    }
    move_path(&src_canon, &dest)?;
    Ok(dest)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn jail_root_includes_drive_root_children() {
        // Windows path semantics; the strings are only compared.
        assert!(is_inside(
            Path::new(r"\\?\C:\Windows\System32\config\SAM"),
            Path::new(r"\\?\C:\")
        ));
        assert!(is_inside(
            Path::new(r"C:\ProgramData\probe\f.txt"),
            Path::new("C:\\")
        ));
        assert!(is_inside(
            Path::new(r"C:\Users\Denve\x.txt"),
            Path::new(r"C:\Users\Denve")
        ));
        assert!(!is_inside(
            Path::new(r"C:\Users\Denve2\x.txt"),
            Path::new(r"C:\Users\Denve")
        ));
        assert!(!is_inside(Path::new(r"D:\x.txt"), Path::new("C:\\")));
    }
}
