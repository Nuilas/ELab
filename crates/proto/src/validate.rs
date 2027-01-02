// SPDX-License-Identifier: GPL-3.0-or-later
//! Strict OWASP security validators for domains, hosts files, Windows paths,
//! student folder names, CSV export cells, and message hyperlinks.

#![forbid(unsafe_code)]

use std::net::IpAddr;

use crate::MAX_SITE_LIST_LEN;

const RESERVED_WIN_NAMES: &[&str] = &[
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

const BLOCKED_COLLECT_EXTS: &[&str] = &[
    // Programs and installers
    "exe", "com", "scr", "pif", "cpl", "dll", "msi", "msp", "mst", "msix", "msixbundle", "appx",
    "appxbundle", "appinstaller", "application", "appref-ms", "gadget", "jar", "xll",
    // Scripts
    "bat", "cmd", "ps1", "psm1", "psd1", "ps1xml", "vbs", "vbe", "js", "jse", "ws", "wsf", "wsh",
    "wsc", "sct", "hta", "msc", "reg", "inf", "chm", "diagcab", "settingcontent-ms",
    // Shortcuts and shell files: merely showing the folder can contact a server chosen by the
    // student and leak the teacher's sign-in hash
    "lnk", "url", "website", "scf", "library-ms", "searchconnector-ms", "search-ms", "theme",
    "themepack", "deskthemepack", "rdp",
    // Disk images: files inside carry no Mark-of-the-Web on older Windows
    "iso", "img", "vhd", "vhdx",
];

pub const HOSTS_BEGIN_MARKER: &str = "# ELab başla";
pub const HOSTS_END_MARKER: &str = "# ELab bitir";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum ValidationError {
    #[error("empty input")]
    Empty,
    #[error("input exceeds maximum length")]
    TooLong,
    #[error("invalid domain name: {0}")]
    InvalidDomain(String),
    #[error("invalid web address: {0}")]
    InvalidUrl(String),
    #[error("site list exceeds maximum {0} entries")]
    SiteListTooLarge(usize),
    #[error("forbidden or unsafe path: {0}")]
    UnsafePath(String),
    #[error("target is a protected Windows system folder")]
    ProtectedSystemFolder,
}

/// Validates and punycode-normalizes a domain for `hosts` blocking (plan.md §12.2a, §13).
/// Rejects IPs, wildcards (`*`), whitespace, `#`, control chars, and names > 253 chars.
pub fn validate_domain(raw: &str) -> Result<String, ValidationError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(ValidationError::Empty);
    }
    if s.chars().any(|c| c.is_whitespace() || c == '#' || c == '*' || c.is_control() || c == '/') {
        return Err(ValidationError::InvalidDomain(s.to_owned()));
    }
    if s.parse::<IpAddr>().is_ok() {
        return Err(ValidationError::InvalidDomain(s.to_owned()));
    }
    let ascii = idna::domain_to_ascii_strict(s)
        .map_err(|_| ValidationError::InvalidDomain(s.to_owned()))?;
    let ascii = ascii.trim_end_matches('.').to_ascii_lowercase();
    if ascii.len() > 253 || !ascii.contains('.') || ascii.parse::<IpAddr>().is_ok() {
        return Err(ValidationError::InvalidDomain(s.to_owned()));
    }
    for label in ascii.split('.') {
        if label.is_empty()
            || label.len() > 63
            || label.starts_with('-')
            || label.ends_with('-')
            || !label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return Err(ValidationError::InvalidDomain(s.to_owned()));
        }
    }
    Ok(ascii)
}

/// Validated names actually written to `hosts`: every listed domain plus its `www.` twin
/// (`oyun.com` ⇄ `www.oyun.com`), because hosts has no wildcards and browsers usually redirect
/// to `www.` (teacher decision 2026-12-19). Order-preserving, deduplicated; a twin that would be
/// invalid (e.g. > 253 chars, or `www.com`) is skipped, a listed name that is invalid is an error.
pub fn expand_hosts_names(domains: &[String]) -> Result<Vec<String>, ValidationError> {
    if domains.len() > MAX_SITE_LIST_LEN {
        return Err(ValidationError::SiteListTooLarge(MAX_SITE_LIST_LEN));
    }
    let mut seen = std::collections::HashSet::with_capacity(domains.len() * 2);
    let mut out = Vec::with_capacity(domains.len() * 2);
    for d in domains {
        let clean = validate_domain(d)?;
        let twin = match clean.strip_prefix("www.") {
            Some(bare) => validate_domain(bare).ok(),
            None => validate_domain(&format!("www.{clean}")).ok(),
        };
        for name in std::iter::once(clean).chain(twin) {
            if seen.insert(name.clone()) {
                out.push(name);
            }
        }
    }
    Ok(out)
}

/// Rebuilds the Windows `hosts` file cleanly from `original_hosts` + validated domains,
/// emitting ONLY `0.0.0.0` and `::` entries so domains can never be redirected elsewhere.
pub fn build_hosts_content(original_hosts: &str, domains: &[String]) -> Result<String, ValidationError> {
    if domains.len() > MAX_SITE_LIST_LEN {
        return Err(ValidationError::SiteListTooLarge(MAX_SITE_LIST_LEN));
    }
    let mut out = String::from(original_hosts.trim_end());
    if !out.is_empty() {
        out.push_str("\r\n\r\n");
    }
    if domains.is_empty() {
        return Ok(out);
    }
    out.push_str(HOSTS_BEGIN_MARKER);
    out.push_str("\r\n");
    for clean in expand_hosts_names(domains)? {
        out.push_str("0.0.0.0 ");
        out.push_str(&clean);
        out.push_str("\r\n:: ");
        out.push_str(&clean);
        out.push_str("\r\n");
    }
    out.push_str(HOSTS_END_MARKER);
    out.push_str("\r\n");
    Ok(out)
}

/// Validates a relative path received from a student PC during file collection (plan.md §12.2a, §13).
/// Rejects `..`, drive letters, absolute paths, ADS (`:`), DOS reserved names, control chars, >255/segment.
pub fn validate_relative_path(rel: &str) -> Result<Vec<String>, ValidationError> {
    if rel.is_empty() {
        return Err(ValidationError::Empty);
    }
    if rel.len() > 32_767 {
        return Err(ValidationError::TooLong);
    }
    if rel.starts_with('/') || rel.starts_with('\\') || rel.contains(':') {
        return Err(ValidationError::UnsafePath(rel.to_owned()));
    }
    let mut parts = Vec::new();
    for seg in rel.split(['/', '\\']) {
        if seg.is_empty() || seg == "." || seg == ".." {
            return Err(ValidationError::UnsafePath(rel.to_owned()));
        }
        // Win32 trims trailing dots/spaces: `CON ` opens the CON device, `a.exe.` is `a.exe`.
        if seg.len() > 255
            || seg.ends_with('.')
            || seg.ends_with(' ')
            || seg.chars().any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
        {
            return Err(ValidationError::UnsafePath(rel.to_owned()));
        }
        let stem = seg.split('.').next().unwrap_or(seg).trim_end().to_ascii_uppercase();
        if RESERVED_WIN_NAMES.contains(&stem.as_str()) {
            return Err(ValidationError::UnsafePath(rel.to_owned()));
        }
        parts.push(seg.to_owned());
    }
    Ok(parts)
}

/// A single file or folder name (no separators), as used by rename, new folder and listings.
pub fn validate_file_name(name: &str) -> Result<(), ValidationError> {
    match validate_relative_path(name)?.len() {
        1 => Ok(()),
        _ => Err(ValidationError::UnsafePath(name.to_owned())),
    }
}

/// Rejects writes targeting protected Windows system directories or ELab's client folder
/// (plan.md §13). The path is normalized first: a plain string-prefix check was bypassable with
/// `..` traversal, 8.3 short names (`PROGRA~1`), trailing dots/spaces (`C:\Windows.`) or device
/// prefixes (`\\?\`), all of which Win32 silently resolves into the protected folder
/// (OWASP A01/A03).
pub fn ensure_not_system_folder(full_path: &str) -> Result<(), ValidationError> {
    let norm = normalize_path_for_check(full_path)?;
    let blocked_prefixes = [
        r"c:\windows",
        r"c:\program files",
        r"c:\program files (x86)",
        r"c:\programdata",
        r"c:\system volume information",
    ];
    for p in blocked_prefixes {
        if norm == p || norm.starts_with(&format!(r"{p}\")) {
            return Err(ValidationError::ProtectedSystemFolder);
        }
    }
    Ok(())
}

/// Normalizes an absolute Windows path into comparable lowercase `c:\a\b` form and rejects every
/// form Win32 would reinterpret: device prefixes (`\\?\`, `\\.\`), `..`/`.` segments, drive-relative
/// paths (`C:Windows`), alternate data streams (`:` not at the drive letter), 8.3 short names
/// (`~`) and trailing dots/spaces that the filesystem trims.
fn normalize_path_for_check(raw: &str) -> Result<String, ValidationError> {
    let s = raw.trim();
    if s.is_empty() {
        return Err(ValidationError::Empty);
    }
    if s.len() > 32_767 {
        return Err(ValidationError::TooLong);
    }
    if s.chars()
        .any(|c| c.is_control() || matches!(c, '<' | '>' | '"' | '|' | '?' | '*'))
    {
        return Err(ValidationError::UnsafePath(raw.to_owned()));
    }
    let unified = s.replace('/', r"\");
    // Device prefixes (`\\?\`, `\\.\`) and UNC (`\\server\share`) are rejected outright: the client
    // may only ever write inside a local drive path (plan.md §13).
    if unified.starts_with(r"\\") {
        return Err(ValidationError::UnsafePath(raw.to_owned()));
    }
    let mut parts: Vec<String> = Vec::new();
    for (idx, seg) in unified.split('\\').enumerate() {
        if seg.is_empty() {
            continue;
        }
        if seg == ".." || seg == "." || seg.contains('~') || seg.ends_with('.') || seg.ends_with(' ') {
            return Err(ValidationError::UnsafePath(raw.to_owned()));
        }
        if seg.contains(':') && !(idx == 0 && seg.len() == 2 && seg.ends_with(':')) {
            return Err(ValidationError::UnsafePath(raw.to_owned()));
        }
        parts.push(seg.to_ascii_lowercase());
    }
    if parts.is_empty() {
        return Err(ValidationError::Empty);
    }
    // Only fully qualified `X:\...` paths. A relative path (`drivers\x`) resolves against the
    // service's working directory, which is `C:\Windows\System32`; a root-relative one
    // (`\Windows\System32`) against the current drive. Both bypassed the prefix check.
    let has_drive = parts
        .first()
        .is_some_and(|d| d.len() == 2 && d.as_bytes()[0].is_ascii_alphabetic() && d.ends_with(':'));
    if !has_drive {
        return Err(ValidationError::UnsafePath(raw.to_owned()));
    }
    // `C:Windows` (no separator) is drive-relative, not `C:\Windows`.
    let drive_relative = parts.first().is_some_and(|d| d.len() == 2 && d.ends_with(':'))
        && unified.as_bytes().get(2) != Some(&b'\\');
    if drive_relative {
        return Err(ValidationError::UnsafePath(raw.to_owned()));
    }
    Ok(parts.join(r"\"))
}

/// Teacher shortcuts into the active student profile (plan.md §13; OneDrive out of scope).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ProfileShortcut {
    Desktop,
    Documents,
    Downloads,
}

impl ProfileShortcut {
    /// Folder name under the profile root.
    pub fn folder(self) -> &'static str {
        match self {
            Self::Desktop => "Desktop",
            Self::Documents => "Documents",
            Self::Downloads => "Downloads",
        }
    }
}

/// Turkish-aware case fold for shortcut matching: `İ`/`I`/`ı` → `i` (Rust lowercases `İ` to
/// `i` + U+0307, which broke `İndirilenler` — the normal spelling).
fn fold_tr(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\u{307}' => {}
            'İ' | 'I' | 'ı' => out.push('i'),
            _ => out.extend(c.to_lowercase()),
        }
    }
    out
}

/// Splits `Masaüstü\Sınav` into `(Desktop, "Sınav")`. The rest is returned verbatim (byte
/// slicing happens on the original string, never on the folded copy).
pub fn split_profile_shortcut(raw: &str) -> Option<(ProfileShortcut, &str)> {
    let (head, rest) = match raw.find(['\\', '/']) {
        Some(i) => (&raw[..i], &raw[i + 1..]),
        None => (raw, ""),
    };
    let kind = match fold_tr(head.trim()).as_str() {
        "masaüstü" | "masaustu" => ProfileShortcut::Desktop,
        "belgeler" => ProfileShortcut::Documents,
        "indirilenler" => ProfileShortcut::Downloads,
        _ => return None,
    };
    Some((kind, rest))
}

/// Server-side check of a collect source: either a profile shortcut followed by a safe
/// relative path (resolved on the client), or a fully qualified non-system path.
pub fn validate_collect_source(raw: &str) -> Result<(), ValidationError> {
    let s = raw.trim();
    match split_profile_shortcut(s) {
        Some((_, "")) => Ok(()),
        Some((_, rest)) => validate_relative_path(rest.trim_end_matches(['\\', '/'])).map(|_| ()),
        None => ensure_not_system_folder(s),
    }
}

/// True if a filename has an executable/script extension blocked by default during collection.
pub fn is_blocked_collect_extension(filename: &str) -> bool {
    // Same name Win32 would open: `a.exe.` / `a.exe ` are `a.exe`.
    let filename = filename.trim_end_matches(['.', ' ']);
    let base = filename.rsplit(['\\', '/']).next().unwrap_or(filename);
    // Explorer reads icon paths (also network paths) from it when the folder is shown.
    if base.eq_ignore_ascii_case("desktop.ini") {
        return true;
    }
    filename
        .rsplit('.')
        .next()
        .filter(|_| filename.contains('.'))
        .is_some_and(|ext| BLOCKED_COLLECT_EXTS.contains(&ext.to_ascii_lowercase().as_str()))
}

/// Sanitizes a student-created folder name, preserving Turkish letters (plan.md §13).
pub fn sanitize_student_folder_name(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .filter(|c| !c.is_control() && !matches!(c, '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*'))
        .collect();
    let trimmed = cleaned.trim().trim_matches('.').trim();
    let truncated: String = trimmed.chars().take(100).collect();
    let truncated = truncated.trim_end_matches(['.', ' ']).to_owned();
    let upper = truncated.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    if truncated.is_empty() || RESERVED_WIN_NAMES.contains(&upper.as_str()) {
        "_adsız".to_owned()
    } else {
        truncated
    }
}

/// Escapes CSV formula injection characters (`=`, `+`, `-`, `@`) for `_liste.csv` (plan.md §13).
pub fn escape_csv_cell(raw: &str) -> String {
    let neutralized = if raw.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        format!("'{raw}")
    } else {
        raw.to_owned()
    };
    if neutralized.contains([',', '"', '\n', '\r']) {
        format!("\"{}\"", neutralized.replace('"', "\"\""))
    } else {
        neutralized
    }
}

/// Checks a web page address for the lesson tools and completes it: `meb.gov.tr` becomes
/// `https://meb.gov.tr`. Only `http(s)`, only with a plain host name or IPv4 address, never with a
/// user name in front of the host.
pub fn validate_lesson_url(raw: &str) -> Result<String, ValidationError> {
    const MAX_URL_CHARS: usize = 2000;
    let s = raw.trim();
    if s.is_empty() {
        return Err(ValidationError::Empty);
    }
    if s.len() > MAX_URL_CHARS {
        return Err(ValidationError::TooLong);
    }
    let invalid = || ValidationError::InvalidUrl(s.chars().take(80).collect());
    if s.chars().any(|c| c.is_whitespace() || c.is_control() || matches!(c, '"' | '<' | '>' | '\\' | '`' | '|')) {
        return Err(invalid());
    }
    let (scheme, rest, typed) = match s.split_once("://") {
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("http") => ("http", rest, true),
        Some((scheme, rest)) if scheme.eq_ignore_ascii_case("https") => ("https", rest, true),
        Some((before, _)) if !before.contains(['/', '?', '#']) => return Err(invalid()),
        _ => ("https", s, false),
    };
    let host_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (host, port) = match rest[..host_end].split_once(':') {
        Some((host, port)) => (host, Some(port)),
        None => (&rest[..host_end], None),
    };
    let port_ok = port.is_none_or(|p| p.parse::<u16>().is_ok_and(|n| n > 0));
    // `http://sunucu/`: a machine of the school. Without the scheme it is just a word.
    let machine_name = typed
        && (1..=63).contains(&host.len())
        && host.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    let host_ok = machine_name || validate_domain(host).is_ok() || host.parse::<std::net::Ipv4Addr>().is_ok();
    if !port_ok || !host_ok {
        return Err(invalid());
    }
    Ok(format!("{scheme}://{rest}"))
}

/// Checks a program for the lesson tools: a name that Windows looks up (`notepad`, `winword.exe`)
/// or the full path of an `.exe` on a drive. No arguments, network paths, scripts or documents.
pub fn validate_program(raw: &str) -> Result<String, ValidationError> {
    let s = raw.trim().trim_matches('"').trim();
    if s.is_empty() {
        return Err(ValidationError::Empty);
    }
    if s.chars().count() > 260 {
        return Err(ValidationError::TooLong);
    }
    let invalid = || ValidationError::UnsafePath(s.chars().take(80).collect());
    if s.chars().any(|c| c.is_control() || matches!(c, '"' | '<' | '>' | '|' | '*' | '?' | '%' | '/')) {
        return Err(invalid());
    }
    let is_exe = s.to_ascii_lowercase().ends_with(".exe");
    let ok = if s.contains(['\\', ':']) {
        let drive = matches!(s.as_bytes(), [l, b':', b'\\', ..] if l.is_ascii_alphabetic());
        drive && is_exe && !s[3..].contains(':') && s[3..].split('\\').all(|part| !part.is_empty() && part != "." && part != "..")
    } else {
        is_exe || !s.contains('.')
    };
    if ok { Ok(s.to_owned()) } else { Err(invalid()) }
}

pub const STUDENT_NAME_MAX_CHARS: usize = 48;

/// Checks what a student typed as first and last name and tidies its spaces. `None` = not a name:
/// fewer than two words, too long, or something else than letters and the marks used in names.
/// Who a PC is never depends on it.
pub fn clean_student_name(raw: &str) -> Option<String> {
    let name = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let allowed = |c: char| c.is_alphabetic() || matches!(c, ' ' | '.' | '-' | '\'' | '’');
    let words = name.split(' ').filter(|w| w.chars().any(char::is_alphabetic)).count();
    (words >= 2 && name.chars().count() <= STUDENT_NAME_MAX_CHARS && name.chars().all(allowed)).then_some(name)
}

/// Only `http://` and `https://` links are allowed to be clickable in student messages (plan.md §5.5a).
pub fn is_safe_message_url(url: &str) -> bool {
    let lower = url.trim().to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && !lower.chars().any(char::is_whitespace)
}

pub const EXEC_MAX_ARGS: usize = 64;
pub const EXEC_MAX_ARG_LEN: usize = 1024;
pub const EXEC_MAX_PROGRAM_LEN: usize = 260;
pub const EXEC_MAX_TIMEOUT_S: u16 = 300;

/// Validates a direct `program` + `args` command invocation (`Command::new(..).args(..)`).
pub fn validate_exec(program: &str, args: &[String], timeout_s: u16) -> Result<(), &'static str> {
    let prog = program.trim();
    if prog.is_empty() {
        return Err("program adı boş olamaz");
    }
    if prog.len() > EXEC_MAX_PROGRAM_LEN || prog.chars().any(|c| c.is_control()) {
        return Err("program adı geçersiz");
    }
    if args.len() > EXEC_MAX_ARGS {
        return Err("çok fazla argüman");
    }
    for a in args {
        if a.len() > EXEC_MAX_ARG_LEN || a.contains('\0') {
            return Err("argüman geçersiz veya çok uzun");
        }
    }
    if timeout_s == 0 || timeout_s > EXEC_MAX_TIMEOUT_S {
        return Err("zaman aşımı 1–300 saniye arasında olmalı");
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn domain_validation_handles_punycode_and_rejects_bad_inputs() {
        assert_eq!(validate_domain("YouTube.COM").unwrap(), "youtube.com");
        assert!(validate_domain("ösym.gov.tr").unwrap().starts_with("xn--"));
        assert!(validate_domain("1.2.3.4").is_err());
        assert!(validate_domain("*.youtube.com").is_err());
        assert!(validate_domain("a b.com").is_err());
        assert!(validate_domain("foo.com # comment").is_err());
        assert!(validate_domain(&format!("{}.com", "a".repeat(252))).is_err());
    }

    #[test]
    fn hosts_builder_emits_only_zero_routes() {
        let out = build_hosts_content("127.0.0.1 localhost", &["youtube.com".into()]).unwrap();
        assert!(out.contains("0.0.0.0 youtube.com"));
        assert!(out.contains(":: youtube.com"));
        assert!(out.contains(HOSTS_BEGIN_MARKER));
        assert!(out.contains(HOSTS_END_MARKER));
        assert!(out.contains("0.0.0.0 www.youtube.com"));
    }

    #[test]
    fn hosts_names_add_www_twin_both_ways_without_duplicates() {
        let names = expand_hosts_names(&[
            "oyun.com".into(),
            "www.site.org".into(),
            "www.oyun.com".into(),
        ])
        .unwrap();
        assert_eq!(names, ["oyun.com", "www.oyun.com", "www.site.org", "site.org"]);
        // "www.com" has no valid bare twin ("com" has no dot); it is kept alone.
        assert_eq!(expand_hosts_names(&["www.com".into()]).unwrap(), ["www.com"]);
    }

    #[test]
    fn relative_path_blocks_traversal_ads_and_reserved_names() {
        assert!(validate_relative_path("Ahmet Yılmaz/cevap.docx").is_ok());
        assert!(validate_relative_path("../secret.txt").is_err());
        assert!(validate_relative_path(r"C:\Windows\a.txt").is_err());
        assert!(validate_relative_path("file.txt:Zone.Identifier").is_err());
        assert!(validate_relative_path("CON.txt").is_err());
        assert!(validate_relative_path("sub/NUL").is_err());
        assert!(validate_relative_path("CON ").is_err());
        assert!(validate_relative_path("NUL .txt").is_err());
        assert!(validate_relative_path("odev/cevap.docx.").is_err());
        assert!(validate_relative_path("klasor /a.txt").is_err());
        assert!(validate_file_name("Ödev 1").is_ok());
        assert!(validate_file_name(r"a\b").is_err());
        assert!(validate_file_name("..").is_err());
        assert!(is_blocked_collect_extension("payload.exe."));
        assert!(is_blocked_collect_extension("payload.EXE "));
        assert!(is_blocked_collect_extension("a.ps1 . "));
        for name in ["odev.URL", "a.scf", "Belgeler.library-ms", r"x\a.pif", r"sub\Desktop.ini", "b.wsf"] {
            assert!(is_blocked_collect_extension(name), "{name}");
        }
        assert!(!is_blocked_collect_extension("rapor.docx"));
        assert!(!is_blocked_collect_extension("odev.py"));
        assert!(!is_blocked_collect_extension("exe"));
    }

    #[test]
    fn system_folders_are_rejected() {
        assert!(ensure_not_system_folder(r"C:\Windows\System32").is_err());
        assert!(ensure_not_system_folder(r"C:\Program Files\App").is_err());
        assert!(ensure_not_system_folder(r"C:\ProgramData\ELabIstemci").is_err());
        assert!(ensure_not_system_folder(r"D:\Ders\Sinav").is_ok());
    }

    #[test]
    fn system_folder_check_survives_win32_reinterpretation() {
        // Traversal out of a harmless prefix (OWASP A01/A03).
        assert!(ensure_not_system_folder(r"C:\Users\Public\..\..\Windows\System32").is_err());
        // 8.3 short names.
        assert!(ensure_not_system_folder(r"C:\PROGRA~1\ELab").is_err());
        // Trailing dot/space: Win32 trims it, so it must be rejected before that.
        assert!(ensure_not_system_folder(r"C:\Windows.").is_err());
        assert!(ensure_not_system_folder("C:\\Windows ").is_err());
        // Device prefixes and the drive-relative form.
        assert!(ensure_not_system_folder(r"\\?\C:\Windows").is_err());
        assert!(ensure_not_system_folder(r"\\.\C:\Windows").is_err());
        assert!(ensure_not_system_folder(r"C:Windows").is_err());
        // Alternate data stream syntax.
        assert!(ensure_not_system_folder(r"D:\Ders\cevap.txt:gizli").is_err());
        // UNC shares and the system-volume folder are rejected as well.
        assert!(ensure_not_system_folder(r"\\sunucu\paylasim\Ders").is_err());
        assert!(ensure_not_system_folder(r"C:\System Volume Information\x").is_err());
        // Normal paths still pass.
        assert!(ensure_not_system_folder(r"D:\Ders\Sinav").is_ok());
        assert!(ensure_not_system_folder("D:/Ders/Sinav/").is_ok());
        assert!(ensure_not_system_folder(r"C:\Users\ogrenci\Desktop").is_ok());
        // Relative and root-relative paths resolve into System32 / the current drive.
        assert!(ensure_not_system_folder(r"\Windows\System32").is_err());
        assert!(ensure_not_system_folder(r"drivers\etc").is_err());
        assert!(ensure_not_system_folder("Sinav").is_err());
    }

    #[test]
    fn profile_shortcuts_are_turkish_case_insensitive() {
        assert_eq!(split_profile_shortcut(r"İndirilenler\a"), Some((ProfileShortcut::Downloads, "a")));
        assert_eq!(split_profile_shortcut("İNDİRİLENLER"), Some((ProfileShortcut::Downloads, "")));
        assert_eq!(split_profile_shortcut(r"MASAÜSTÜ\Sınav\1"), Some((ProfileShortcut::Desktop, r"Sınav\1")));
        assert_eq!(split_profile_shortcut("belgeler/x"), Some((ProfileShortcut::Documents, "x")));
        assert_eq!(split_profile_shortcut(r"C:\Masaüstü"), None);
        assert!(validate_collect_source(r"Masaüstü\Sınav").is_ok());
        assert!(validate_collect_source(r"Masaüstü\..\..\Windows").is_err());
        assert!(validate_collect_source(r"D:\Ders").is_ok());
        assert!(validate_collect_source(r"Windows\System32").is_err());
    }

    #[test]
    fn student_folders_preserve_turkish() {
        // Duplicate names never collide: collect folders are `"<ad> (<host_id>)"` (server-core
        // `transport::collect_dest_path`).
        assert_eq!(sanitize_student_folder_name("  Şule Öğrenci.. "), "Şule Öğrenci");
        assert_eq!(sanitize_student_folder_name("..."), "_adsız");
    }

    #[test]
    fn a_student_name_has_two_words_of_letters() {
        for (typed, name) in [
            ("  Şule   Öğrenci ", "Şule Öğrenci"),
            ("Ahmet Can Yılmaz-Ak", "Ahmet Can Yılmaz-Ak"),
            ("Ayşe K.", "Ayşe K."),
        ] {
            assert_eq!(clean_student_name(typed).as_deref(), Some(name));
        }
        let long = format!("Ali {}", "a".repeat(STUDENT_NAME_MAX_CHARS));
        for bad in ["", "   ", "Ali", "Ali .", "Ali 123", "=Ali Veli", "Ali\u{202E} Veli", "<b>Ali Veli", &long] {
            assert_eq!(clean_student_name(bad), None, "{bad}");
        }
    }

    #[test]
    fn csv_injection_and_message_urls() {
        assert_eq!(escape_csv_cell("=CMD|' /C calc'!A0"), "'=CMD|' /C calc'!A0");
        assert_eq!(escape_csv_cell("+1+1"), "'+1+1");
        assert_eq!(escape_csv_cell("-2+3"), "'-2+3");
        assert_eq!(escape_csv_cell("@SUM(A1)"), "'@SUM(A1)");
        assert!(is_safe_message_url("https://meb.gov.tr/ornek"));
        assert!(!is_safe_message_url("file:///C:/Windows/cmd.exe"));
        assert!(!is_safe_message_url("javascript:alert(1)"));
        assert!(!is_safe_message_url("ms-settings:windowsupdate"));
    }

    #[test]
    fn lesson_urls_are_completed_and_only_web_pages_pass() {
        for (raw, full) in [
            ("meb.gov.tr", "https://meb.gov.tr"),
            (" https://eba.gov.tr/ders?x=1#a ", "https://eba.gov.tr/ders?x=1#a"),
            ("HTTP://10.0.0.5:8080/", "http://10.0.0.5:8080/"),
            ("http://sunucu/ders", "http://sunucu/ders"),
            ("ösym.gov.tr/a", "https://ösym.gov.tr/a"),
            ("site.com/git?u=http://b.com", "https://site.com/git?u=http://b.com"),
        ] {
            assert_eq!(validate_lesson_url(raw).as_deref(), Ok(full), "{raw}");
        }
        for bad in [
            "", "word", "javascript:alert(1)", "file:///C:/a.exe", "ftp://a.com", "ms-settings:x",
            "https://", "https://ad@kotu.com", "https://a.com:0", "https://a.com:99999", "https://a b.com",
            r"\\sunucu\paylasim", "https://a.com/\"x", "https://-x-.com",
        ] {
            assert!(validate_lesson_url(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn lesson_programs_are_names_or_local_exe_paths() {
        for ok in ["notepad", "winword.exe", "Scratch 3", "notepad++", r"C:\Program Files\Scratch 3\Scratch 3.exe"] {
            assert_eq!(validate_program(ok).as_deref(), Ok(ok), "{ok}");
        }
        for bad in [
            "", "a.bat", "ders.docx", "cmd /c del", r"\\sunucu\a.exe", r"C:\a\..\b.exe", r"C:a.exe", r"C:\a.ps1",
            r"C:\a.txt:b.exe", "%TEMP%", "x\" -y",
        ] {
            assert!(validate_program(bad).is_err(), "{bad}");
        }
    }
}
