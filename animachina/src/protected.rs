//! Protected paths — the walled garden (C9): tiered write/delete
//! protection resolved from the environment at run time. Tier 0
//! is never writable; Tier 1 needs an explicit per-call override
//! (`confirm_protected`); operator additions come from config.
//! Reads are never checked here — this module only gates writes
//! and deletes through the file tools.

use std::path::{Path, PathBuf};

use crate::config::{Config, Profile};

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Tier {
    None,
    Tier1,
    Tier0,
}

/// Normalized (lowercase, backslash, no `\\?\` prefix) roots the
/// tiers are computed from. Built from the environment so nothing
/// machine-specific is baked in.
pub struct WallRoots {
    pub system_root: String,
    pub program_files: String,
    pub program_files_x86: String,
    pub program_data: String,
    pub appdata: String,
    pub local_appdata: String,
    pub username: String,
    pub volumes: Vec<String>,
    pub own_files: Vec<String>,
    pub operator_t0: Vec<String>,
    pub operator_t1: Vec<String>,
}

fn norm_str(p: &Path) -> String {
    let s = p.to_string_lossy();
    let s = s
        .strip_prefix(r"\\?\UNC\")
        .map(|r| format!(r"\\{r}"))
        .unwrap_or_else(|| s.strip_prefix(r"\\?\").unwrap_or(&s).to_string());
    let mut out = s.replace('/', "\\").to_lowercase();
    while out.len() > 3 && out.ends_with('\\') {
        out.pop();
    }
    out
}

fn norm_of(s: &str) -> String {
    norm_str(Path::new(s))
}

/// Expand %VAR% segments from the environment.
pub fn expand_env(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(start) = rest.find('%') {
        out.push_str(&rest[..start]);
        let after = &rest[start + 1..];
        match after.find('%') {
            Some(end) => {
                let name = &after[..end];
                match std::env::var(name) {
                    Ok(v) => out.push_str(&v),
                    Err(_) => {
                        out.push('%');
                        out.push_str(name);
                        out.push('%');
                    }
                }
                rest = &after[end + 1..];
            }
            None => {
                out.push('%');
                rest = after;
            }
        }
    }
    out.push_str(rest);
    out
}

fn env_or(name: &str, fallback: &str) -> String {
    std::env::var(name).unwrap_or_else(|_| fallback.to_string())
}

pub fn roots_from_cfg(cfg: &Config) -> WallRoots {
    let mut volumes = Vec::new();
    for c in b'A'..=b'Z' {
        let root = format!("{}:\\", c as char);
        if Path::new(&root).exists() {
            volumes.push(norm_of(&root));
        }
    }
    let mut own_files = Vec::new();
    if let Ok(exe) = std::env::current_exe() {
        own_files.push(norm_str(&exe));
    }
    own_files.push(norm_str(&crate::config::config_path()));
    own_files.push(norm_str(&crate::config::audit_path()));
    own_files.push(norm_str(&crate::config::data_dir().join("tokens.toml")));
    own_files.push(norm_str(&crate::recall::index_path()));
    WallRoots {
        system_root: norm_of(&env_or("SystemRoot", r"C:\Windows")),
        program_files: norm_of(&env_or("ProgramFiles", r"C:\Program Files")),
        program_files_x86: norm_of(&env_or("ProgramFiles(x86)", r"C:\Program Files (x86)")),
        program_data: norm_of(&env_or("ProgramData", r"C:\ProgramData")),
        appdata: norm_of(&env_or("APPDATA", "")),
        local_appdata: norm_of(&env_or("LOCALAPPDATA", "")),
        username: env_or("USERNAME", "").to_lowercase(),
        volumes,
        own_files,
        operator_t0: cfg
            .protected_operator_tier0
            .iter()
            .map(|p| norm_str(Path::new(&expand_env(&p.to_string_lossy()))))
            .collect(),
        operator_t1: cfg
            .protected_operator_tier1
            .iter()
            .map(|p| norm_str(Path::new(&expand_env(&p.to_string_lossy()))))
            .collect(),
    }
}

fn under(path: &str, root: &str) -> bool {
    if root.is_empty() {
        return false;
    }
    path == root || path.starts_with(&format!("{root}\\"))
}

/// Classify a normalized path into a protection tier.
pub fn tier_of(roots: &WallRoots, norm: &str) -> Tier {
    let name = norm.rsplit('\\').next().unwrap_or(norm);
    let parent_prefix = &norm[..norm.len() - name.len()];
    let paging = ["pagefile.sys", "hiberfil.sys", "swapfile.sys"];
    // Tier 0: boot chain, recovery, live hives, restore data,
    // paging files, and the server itself. No override exists.
    if under(norm, &format!("{}\\system32\\config", roots.system_root)) {
        return Tier::Tier0;
    }
    if roots.own_files.iter().any(|f| f == norm) {
        return Tier::Tier0;
    }
    let mut vols: Vec<String> = vec![norm[..3].to_string()];
    for v in &roots.volumes {
        if !vols.contains(v) {
            vols.push(v.clone());
        }
    }
    for vol in &vols {
        if under(norm, &format!("{vol}system volume information"))
            || under(norm, &format!("{vol}recovery"))
        {
            return Tier::Tier0;
        }
        if parent_prefix == vol.as_str() && (paging.contains(&name) || name == "bootmgr") {
            return Tier::Tier0;
        }
    }
    if norm.contains("\\efi\\microsoft\\boot\\")
        || (norm.contains("\\efi\\") && name == "bcd")
    {
        return Tier::Tier0;
    }
    if norm.contains("\\users\\") && (name == "ntuser.dat" || name == "usrclass.dat") {
        return Tier::Tier0;
    }
    if roots.operator_t0.iter().any(|r| under(norm, r)) {
        return Tier::Tier0;
    }
    // Tier 1: system/program areas, other users, credential stores.
    if under(norm, &roots.system_root)
        || under(norm, &roots.program_files)
        || under(norm, &roots.program_files_x86)
        || under(norm, &roots.program_data)
    {
        return Tier::Tier1;
    }
    for vol in &vols {
        if under(norm, &format!("{vol}users\\default")) {
            return Tier::Tier1;
        }
    }
    let segments: Vec<&str> = norm.split('\\').collect();
    if let Some(pos) = segments.iter().position(|s| *s == "users") {
        if let Some(seg) = segments.get(pos + 1) {
            if !seg.is_empty() && *seg != roots.username {
                return Tier::Tier1;
            }
        }
    }
    for base in [&roots.appdata, &roots.local_appdata] {
        if base.is_empty() {
            continue;
        }
        for sub in ["microsoft\\protect", "microsoft\\vault"] {
            if under(norm, &format!("{base}\\{sub}")) {
                return Tier::Tier1;
            }
        }
        if under(norm, &format!("{base}\\microsoft\\credentials")) {
            return Tier::Tier1;
        }
    }
    if roots.operator_t1.iter().any(|r| under(norm, r)) {
        return Tier::Tier1;
    }
    Tier::None
}
/// Expand 8.3 short names to long names when the path exists.
fn long_names(p: &Path) -> PathBuf {
    use windows::Win32::Storage::FileSystem::GetLongPathNameW;
    let wide: Vec<u16> = p
        .to_string_lossy()
        .encode_utf16()
        .chain(std::iter::once(0))
        .collect();
    let mut buf = vec![0u16; 1024];
    let n = unsafe { GetLongPathNameW(windows::core::PCWSTR(wide.as_ptr()), Some(&mut buf[..])) };
    if n == 0 || n as usize >= buf.len() {
        return p.to_path_buf();
    }
    buf.truncate(n as usize);
    PathBuf::from(String::from_utf16_lossy(&buf))
}

/// Canonicalize a path for wall checks: resolve the deepest
/// existing ancestor (following junctions/symlinks), re-append
/// the tail lexically, then expand short names.
pub fn canonicalize_for_wall(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };
    let mut ancestor = crate::files::normalize_lexical(&abs);
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    let resolved = loop {
        if ancestor.exists() {
            match std::fs::canonicalize(&ancestor) {
                Ok(mut c) => {
                    for comp in tail.iter().rev() {
                        c.push(comp);
                    }
                    break crate::files::normalize_lexical(&c);
                }
                Err(_) => break crate::files::normalize_lexical(&abs),
            }
        }
        match ancestor.file_name() {
            Some(name) => {
                tail.push(name.to_os_string());
                ancestor.pop();
            }
            None => break crate::files::normalize_lexical(&abs),
        }
    };
    long_names(&resolved)
}

fn is_drive_root(norm: &str) -> bool {
    let b = norm.as_bytes();
    b.len() == 3 && b[0].is_ascii_alphabetic() && b[1] == b':' && b[2] == b'\\'
}

fn is_profile_root(norm: &str) -> bool {
    match std::env::var("USERPROFILE") {
        Ok(up) => norm_of(&up) == norm,
        Err(_) => false,
    }
}

/// Mass-destruction guardrail (independent of tiers): too many
/// files, too many bytes, a drive root, or a profile root.
pub fn mass_exceeded(cfg: &Config, canon: &Path, count: u64, bytes: u64) -> bool {
    if count > cfg.protected_mass_count || bytes > cfg.protected_mass_bytes {
        return true;
    }
    let norm = norm_str(canon);
    is_drive_root(&norm) || is_profile_root(&norm)
}

/// The wall check for one write/delete. Returns Ok(detail) where
/// detail is empty for plain territory, or a `protected_override`
/// note when a Tier 1 override was used. Err is a distinct
/// `PROTECTED_PATH` refusal naming the tier.
pub fn check_write_with_mass(
    cfg: &Config,
    canon: &Path,
    count: u64,
    bytes: u64,
    override_flag: bool,
) -> Result<String, String> {
    let roots = roots_from_cfg(cfg);
    let norm = norm_str(canon);
    let mut tier = tier_of(&roots, &norm);
    let mut mass = false;
    if tier == Tier::None && mass_exceeded(cfg, canon, count, bytes) {
        tier = Tier::Tier1;
        mass = true;
    }
    let what = if mass {
        "mass-destruction guardrail"
    } else {
        "protected path"
    };
    match tier {
        Tier::Tier0 => Err(format!(
            "PROTECTED_PATH: tier 0 ({what}) — never writable, no override exists: {}",
            canon.display()
        )),
        Tier::Tier1 => {
            let observe = cfg.profile == Profile::Observe;
            if cfg.protected_tier1_hard_deny || observe || !override_flag {
                Err(format!(
                    "PROTECTED_PATH: tier 1 ({what}) — pass confirm_protected=true to override: {}",
                    canon.display()
                ))
            } else {
                Ok(format!(
                    "protected_override: tier 1 {what} at {} allowed by explicit confirm_protected",
                    canon.display()
                ))
            }
        }
        Tier::None => Ok(String::new()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roots() -> WallRoots {
        WallRoots {
            system_root: r"c:\windows".into(),
            program_files: r"c:\program files".into(),
            program_files_x86: r"c:\program files (x86)".into(),
            program_data: r"c:\programdata".into(),
            appdata: r"c:\users\alice\appdata\roaming".into(),
            local_appdata: r"c:\users\alice\appdata\local".into(),
            username: "alice".into(),
            volumes: vec![r"c:\".into(), r"d:\".into()],
            own_files: vec![r"e:\bin\animachina.exe".into()],
            operator_t0: vec![],
            operator_t1: vec![r"c:\data\keep".into()],
        }
    }

    #[test]
    fn tier_classification() {
        let r = roots();
        let t = |p: &str| tier_of(&r, &norm_of(p));
        assert_eq!(t(r"C:\Windows\System32\config\SYSTEM"), Tier::Tier0);
        assert_eq!(t(r"C:\Windows\explorer.exe"), Tier::Tier1);
        assert_eq!(t(r"C:\Program Files\App\x.dll"), Tier::Tier1);
        assert_eq!(t(r"C:\Users\bob\NTUSER.DAT"), Tier::Tier0);
        assert_eq!(t(r"C:\Users\alice\NTUSER.DAT"), Tier::Tier0);
        assert_eq!(t(r"C:\pagefile.sys"), Tier::Tier0);
        assert_eq!(t(r"D:\hiberfil.sys"), Tier::Tier0);
        assert_eq!(t(r"E:\System Volume Information\restore\file.dat"), Tier::Tier0);
        assert_eq!(t(r"C:\Recovery\WinRE\winre.wim"), Tier::Tier0);
        assert_eq!(t(r"E:\bin\animachina.exe"), Tier::Tier0);
        assert_eq!(t(r"C:\EFI\Microsoft\Boot\BCD"), Tier::Tier0);
        assert_eq!(t(r"C:\Users\alice\Documents\f.txt"), Tier::None);
        assert_eq!(t(r"C:\Users\bob\Documents\f.txt"), Tier::Tier1);
        assert_eq!(t(r"C:\Users\Default\profile.txt"), Tier::Tier1);
        assert_eq!(t(r"C:\Data\Keep\file.txt"), Tier::Tier1);
        assert_eq!(t(r"C:\Users\alice\AppData\Roaming\Microsoft\Protect\key"), Tier::Tier1);
        assert_eq!(t(r"D:\random\file.txt"), Tier::None);
    }

    #[test]
    fn norm_strips_prefix_and_case() {
        assert_eq!(norm_of(r"\\?\C:\Windows\FOO"), r"c:\windows\foo");
        assert_eq!(norm_of("C:/Windows/FOO/"), r"c:\windows\foo");
    }

    #[test]
    fn mass_guardrail_cases() {
        let cfg = Config::default();
        assert!(mass_exceeded(&cfg, Path::new(r"C:\"), 1, 1));
        assert!(mass_exceeded(&cfg, Path::new(r"C:\data\x"), 1001, 1));
        assert!(mass_exceeded(&cfg, Path::new(r"C:\data\x"), 1, 2_000_000_000));
        assert!(!mass_exceeded(&cfg, Path::new(r"E:\data\x.bin"), 3, 100));
    }

    #[test]
    fn tier1_override_rules() {
        let mut cfg = Config::default();
        cfg.protected_operator_tier1 = vec![PathBuf::from(r"C:\data\keep")];
        let p = Path::new(r"C:\data\keep\f.txt");
        cfg.profile = Profile::Full;
        assert!(check_write_with_mass(&cfg, p, 1, 1, false).is_err());
        let d = check_write_with_mass(&cfg, p, 1, 1, true).expect("override allowed");
        assert!(d.contains("protected_override"));
        cfg.profile = Profile::Observe;
        assert!(check_write_with_mass(&cfg, p, 1, 1, true).is_err());
        cfg.profile = Profile::Full;
        cfg.protected_tier1_hard_deny = true;
        assert!(check_write_with_mass(&cfg, p, 1, 1, true).is_err());
    }
}