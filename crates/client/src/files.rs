// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 4 local profile path shortcut resolver (OneDrive excluded) and reparse-point safety check.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

use elab_proto::validate::{ValidationError, ensure_not_system_folder, split_profile_shortcut};

use crate::win::is_forbidden_reparse_tag;

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

/// Strips Windows `\\?\` verbatim prefix returned by `std::fs::canonicalize` before validation.
fn strip_verbatim_prefix(p: &str) -> &str {
    p.strip_prefix(r"\\?\UNC\")
        .or_else(|| p.strip_prefix(r"\\?\"))
        .unwrap_or(p)
}

/// Returns `true` if `path` is a symlink or Windows reparse point (junction/mount point),
/// or if metadata cannot be read safely.
pub fn is_reparse_or_symlink(path: &Path) -> bool {
    match std::fs::symlink_metadata(path) {
        Ok(meta) => {
            #[cfg(windows)]
            {
                use std::os::windows::fs::MetadataExt;
                meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
            }
            #[cfg(not(windows))]
            {
                meta.file_type().is_symlink()
            }
        }
        Err(_) => true,
    }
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

/// Validates a file handle's reparse tag and final canonical path against the expected root.
pub fn verify_final_path(reparse_tag: Option<u32>, final_path: &str, expected_root: &str) -> Result<(), ValidationError> {
    if reparse_tag.is_some_and(is_forbidden_reparse_tag) {
        return Err(ValidationError::UnsafePath("symlink veya junction reddedildi".into()));
    }
    let fp_clean = strip_verbatim_prefix(final_path);
    let root_clean = strip_verbatim_prefix(expected_root);
    ensure_not_system_folder(fp_clean)?;
    let fp = fp_clean.replace('/', "\\").to_ascii_lowercase();
    let root = root_clean.replace('/', "\\").trim_end_matches('\\').to_ascii_lowercase();
    if fp == root || fp.starts_with(&format!("{root}\\")) {
        Ok(())
    } else {
        Err(ValidationError::UnsafePath("hedef kök dışına yönlendirme tespit edildi".into()))
    }
}

/// Production-path reparse + canonicalization check used by both `write_received_file` (FxPut)
/// and `handle_fx_get` (FxGet) so a SYSTEM-privileged client never escapes `expected_root`
/// or touches protected Windows directories via junctions/symlinks (OWASP A01/A03).
pub fn canonicalize_and_verify(path: &Path, expected_root: &Path) -> Result<PathBuf, ValidationError> {
    if is_reparse_or_symlink(path) || is_reparse_or_symlink(expected_root) {
        return Err(ValidationError::UnsafePath("symlink veya junction reddedildi".into()));
    }
    let canon_root = std::fs::canonicalize(expected_root)
        .map_err(|_| ValidationError::UnsafePath("kök dizin çözümlenemedi".into()))?;
    let canon_path = std::fs::canonicalize(path)
        .map_err(|_| ValidationError::UnsafePath("hedef yol çözümlenemedi".into()))?;
    verify_final_path(
        None,
        &canon_path.to_string_lossy(),
        &canon_root.to_string_lossy(),
    )?;
    Ok(canon_path)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::win::IO_REPARSE_TAG_MOUNT_POINT;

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
