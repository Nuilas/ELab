// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 4 local profile path shortcut resolver (OneDrive excluded) and reparse-point safety check.

#![forbid(unsafe_code)]

use elab_proto::validate::{ValidationError, ensure_not_system_folder, split_profile_shortcut};

use crate::win::is_forbidden_reparse_tag;

/// Strips Windows `\\?\` verbatim prefix returned by `std::fs::canonicalize` before validation.
fn strip_verbatim_prefix(p: &str) -> &str {
    p.strip_prefix(r"\\?\UNC\")
        .or_else(|| p.strip_prefix(r"\\?\"))
        .unwrap_or(p)
}

/// Resolves teacher shortcuts (`Masaüstü`, `Belgeler`, `İndirilenler`) against the active
/// local user profile root (OneDrive is intentionally out of scope per 2026-12-16 decision).
/// Rejects `..`, Windows 8.3 short names (`~`), device/UNC prefixes, and protected system folders.
pub fn resolve_local_profile_path(profile_root: &str, raw_path: &str) -> Result<String, ValidationError> {
    let trimmed = raw_path.trim().replace('/', "\\");
    if trimmed.is_empty() {
        return Err(ValidationError::Empty);
    }
    if trimmed.starts_with(r"\\")
        || trimmed.chars().any(|c| c.is_control() || c == '"')
        || trimmed.split('\\').any(|s| s == "." || s == ".." || s.contains('~'))
    {
        return Err(ValidationError::UnsafePath(raw_path.to_owned()));
    }
    // Anything that is not a shortcut must be a fully qualified path: `ensure_not_system_folder`
    // rejects relative ones (they would resolve against the service CWD, System32).
    let resolved = match split_profile_shortcut(&trimmed) {
        Some((kind, rest)) => join_profile(profile_root, kind.folder(), rest),
        None => trimmed,
    };
    // Reject traversal and 8.3 aliases before the folder-prefix check: the client scans as SYSTEM and
    // `Masaüstü\..\..\Windows\System32` must never resolve (OWASP A01/A03, plan.md §13).
    if resolved
        .split(['\\', '/'])
        .any(|seg| seg == ".." || seg == "." || seg.contains('~'))
    {
        return Err(ValidationError::UnsafePath("yol gezinmesi reddedildi".into()));
    }
    ensure_not_system_folder(&resolved)?;
    Ok(resolved)
}

fn join_profile(root: &str, sub: &str, rest: &str) -> String {
    let base = format!("{}\\{sub}", root.trim_end_matches('\\'));
    if rest.is_empty() { base } else { format!("{base}\\{rest}") }
}

/// How a received file ended up on disk.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WriteOutcome {
    Written,
    /// The name was taken and the teacher chose to keep the existing file.
    Skipped,
    /// The name was taken; stored under this one.
    Renamed(String),
}

/// `rapor.docx` → `rapor (2).docx`
pub fn numbered_name(name: &str, n: u32) -> String {
    match name.rfind('.').filter(|&i| i > 0) {
        Some(i) => format!("{} ({n}){}", &name[..i], &name[i..]),
        None => format!("{name} ({n})"),
    }
}

/// Paths the teacher may rename or delete: no drive roots, system folders, profile roots (or
/// anything above them) and not the desktop, documents and downloads folders themselves.
pub fn ensure_modifiable(profile_root: &str, path: &str) -> Result<(), ValidationError> {
    ensure_not_system_folder(path)?;
    let norm = |p: &str| p.replace('/', "\\").trim_end_matches('\\').to_lowercase();
    let (target, profile) = (norm(path), norm(profile_root));
    let users = profile.rsplit_once('\\').map_or("", |(dir, _)| dir);
    let is_profile = target.rsplit_once('\\').is_some_and(|(dir, _)| dir == users);
    let is_shortcut = ["desktop", "documents", "downloads"].iter().any(|d| target == format!("{profile}\\{d}"));
    if !target.contains('\\') || is_profile || is_shortcut || format!("{profile}\\").starts_with(&format!("{target}\\")) {
        return Err(ValidationError::ProtectedSystemFolder);
    }
    Ok(())
}

/// Validates a file handle's reparse tag and final canonical path against the expected root.
pub fn verify_final_path(reparse_tag: Option<u32>, final_path: &str, expected_root: &str) -> Result<(), ValidationError> {
    if reparse_tag.is_some_and(is_forbidden_reparse_tag) {
        return Err(ValidationError::UnsafePath("symlink veya junction reddedildi".into()));
    }
    let fp_clean = strip_verbatim_prefix(final_path);
    let root_clean = strip_verbatim_prefix(expected_root);
    ensure_not_system_folder(fp_clean)?;
    let fp = fp_clean.replace('/', "\\").to_lowercase();
    let root = root_clean.replace('/', "\\").trim_end_matches('\\').to_lowercase();
    if fp == root || fp.starts_with(&format!("{root}\\")) {
        Ok(())
    } else {
        Err(ValidationError::UnsafePath("hedef kök dışına yönlendirme tespit edildi".into()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::IO_REPARSE_TAG_MOUNT_POINT;

    #[test]
    fn profile_and_drive_roots_cannot_be_renamed_or_deleted() {
        let profile = r"C:\Users\LAB5-OGRENCI07";
        for p in [r"C:\", r"D:\", r"C:\Users", profile, r"C:\Users\Baska", r"C:\Users\LAB5-OGRENCI07\Desktop\", r"C:\Windows\a"] {
            assert!(ensure_modifiable(profile, p).is_err(), "{p}");
        }
        for p in [r"C:\Users\LAB5-OGRENCI07\Desktop\Sınav", r"D:\Ders", r"C:\Ders\a.txt"] {
            assert!(ensure_modifiable(profile, p).is_ok(), "{p}");
        }
        assert_eq!(numbered_name("rapor.docx", 2), "rapor (2).docx");
        assert_eq!(numbered_name("Ödev", 3), "Ödev (3)");
        assert_eq!(numbered_name(".gizli", 2), ".gizli (2)");
    }

    #[test]
    fn resolves_local_shortcuts_and_blocks_system_paths_and_junctions() {
        let p = resolve_local_profile_path(r"C:\Users\LAB5-OGRENCI07", r"Masaüstü\Sınav").unwrap();
        assert_eq!(p, r"C:\Users\LAB5-OGRENCI07\Desktop\Sınav");
        assert!(resolve_local_profile_path(r"C:\Users\LAB5-OGRENCI07", r"C:\Windows\System32").is_err());
        // Traversal and 8.3 short names must not resolve out of the student profile.
        assert!(resolve_local_profile_path(r"C:\Users\LAB5-OGRENCI07", r"Masaüstü\..\..\Windows\System32").is_err());
        assert!(resolve_local_profile_path(r"C:\Users\LAB5-OGRENCI07", r"C:\PROGRA~1\ELab").is_err());
        assert!(resolve_local_profile_path(r"C:\Users\LAB5-OGRENCI07", r"Masaüstü\Sınav\..\..\..\Windows").is_err());
        assert_eq!(
            resolve_local_profile_path(r"C:\Users\LAB5-OGRENCI07", r"İndirilenler\Ödev").unwrap(),
            r"C:\Users\LAB5-OGRENCI07\Downloads\Ödev"
        );
        assert!(resolve_local_profile_path(r"C:\Users\LAB5-OGRENCI07", r"drivers\etc").is_err());
        // Verbatim `\\?\` prefix returned by `std::fs::canonicalize` on Windows must still verify cleanly.
        assert!(verify_final_path(
            None,
            r"\\?\C:\Users\LAB5-OGRENCI07\Desktop\Sınav\cevap.docx",
            r"\\?\C:\Users\LAB5-OGRENCI07\Desktop"
        )
        .is_ok());
        assert!(verify_final_path(
            None,
            r"\\?\C:\Windows\System32\cmd.exe",
            r"\\?\C:\Users\LAB5-OGRENCI07\Desktop"
        )
        .is_err());

        assert!(verify_final_path(
            Some(IO_REPARSE_TAG_MOUNT_POINT),
            r"C:\Users\LAB5-OGRENCI07\Desktop\Sınav",
            r"C:\Users\LAB5-OGRENCI07\Desktop"
        )
        .is_err());
        assert!(verify_final_path(
            None,
            r"C:\Users\LAB5-OGRENCI07\Desktop\Sınav\cevap.docx",
            r"C:\Users\LAB5-OGRENCI07\Desktop"
        )
        .is_ok());
    }
}
