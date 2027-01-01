// SPDX-License-Identifier: GPL-3.0-or-later
//! Handle-based file access for paths a student controls. The client runs as SYSTEM, so checking a
//! path and opening it afterwards leaves a window in which a folder can be swapped for a junction
//! (OWASP A01). Here the file is opened first and the *opened handle* is checked; nothing is read
//! or written before that check passes.

use std::fs::{File, OpenOptions};
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::os::windows::fs::{MetadataExt, OpenOptionsExt};
use std::os::windows::io::AsRawHandle;
use std::path::{Path, PathBuf};

use windows::Win32::Foundation::HANDLE;
use windows::Win32::Storage::FileSystem::{
    DELETE, FILE_ATTRIBUTE_HIDDEN, FILE_ATTRIBUTE_REPARSE_POINT, FILE_ATTRIBUTE_SYSTEM,
    FILE_DISPOSITION_FLAG_DELETE, FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE,
    FILE_DISPOSITION_FLAG_POSIX_SEMANTICS, FILE_DISPOSITION_INFO, FILE_DISPOSITION_INFO_EX,
    FILE_DISPOSITION_INFO_EX_FLAGS,
    FILE_FLAG_BACKUP_SEMANTICS, FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_READ, FILE_GENERIC_WRITE,
    FILE_INFO_BY_HANDLE_CLASS, FILE_RENAME_INFO, FILE_SHARE_READ, FILE_SHARE_WRITE,
    FileDispositionInfo, FileDispositionInfoEx, FileRenameInfo, FileRenameInfoEx,
    GETFINALPATHNAMEBYHANDLE_FLAGS, GetDiskFreeSpaceExW, GetFinalPathNameByHandleW, SetFileInformationByHandle,
};

use elab_proto::messages::{FxEntry, OverwritePolicy};
use elab_proto::validate::{ValidationError, ensure_not_system_folder};

use crate::files::{WriteOutcome, numbered_name, verify_final_path};

const FILE_RENAME_FLAG_REPLACE_IF_EXISTS: u32 = 0x1;
const FILE_RENAME_FLAG_POSIX_SEMANTICS: u32 = 0x2;

fn handle_of(file: &File) -> HANDLE {
    HANDLE(file.as_raw_handle())
}

/// Path the handle really refers to, with every junction and short name resolved.
fn final_path(file: &File) -> Result<PathBuf, String> {
    let mut buf = vec![0u16; 1024];
    loop {
        // SAFETY: the handle is open for the lifetime of `file`; the slice carries its length.
        let n = unsafe {
            GetFinalPathNameByHandleW(handle_of(file), &mut buf, GETFINALPATHNAMEBYHANDLE_FLAGS(0))
        } as usize;
        if n == 0 {
            return Err(format!("gerçek yol okunamadı: {}", std::io::Error::last_os_error()));
        }
        if n < buf.len() {
            return Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf[..n])));
        }
        buf.resize(n + 1, 0);
    }
}

fn reject_reparse(file: &File) -> Result<std::fs::Metadata, String> {
    let meta = file.metadata().map_err(|e| e.to_string())?;
    if meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
        return Err("symlink veya junction reddedildi".into());
    }
    Ok(meta)
}

/// Opens a directory without following a link and returns its real path.
pub fn real_directory(path: &Path) -> Result<PathBuf, String> {
    hold_directory(path).map(|(_, real)| real)
}

/// Like [`real_directory`] but keeps the folder open: without delete sharing neither it nor a
/// folder above it can be renamed, so it cannot be swapped for a link while the handle lives.
fn hold_directory(path: &Path) -> Result<(File, PathBuf), String> {
    let dir = OpenOptions::new()
        .read(true)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
        .map_err(|e| format!("klasör açılamadı: {e}"))?;
    if !reject_reparse(&dir)?.is_dir() {
        return Err("kaynak bir klasör değil".into());
    }
    let real = final_path(&dir)?;
    let text = real.to_string_lossy();
    verify_final_path(None, &text, &text).map_err(|e| e.to_string())?;
    Ok((dir, real))
}

/// `\\?\C:\a` → `C:\a`
fn plain_path(path: &Path) -> String {
    let text = path.to_string_lossy();
    text.strip_prefix(r"\\?\").unwrap_or(&text).to_owned()
}

/// Visible files and folders of `path` (no links, hidden or system entries), its real path and
/// whether the list was cut at `max`.
pub fn list_directory(path: &Path, max: usize) -> Result<(String, Vec<FxEntry>, bool), String> {
    let (_held, real) = hold_directory(path)?;
    let mut entries = Vec::new();
    for entry in std::fs::read_dir(&real).map_err(|e| format!("klasör okunamadı: {e}"))?.flatten() {
        let (Ok(meta), Ok(name)) = (entry.metadata(), entry.file_name().into_string()) else { continue };
        let skip = FILE_ATTRIBUTE_HIDDEN.0 | FILE_ATTRIBUTE_SYSTEM.0 | FILE_ATTRIBUTE_REPARSE_POINT.0;
        let protected = matches!(
            ensure_not_system_folder(&plain_path(&entry.path())),
            Err(ValidationError::ProtectedSystemFolder)
        );
        if meta.file_attributes() & skip != 0 || protected {
            continue;
        }
        if entries.len() >= max {
            return Ok((plain_path(&real), entries, true));
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        entries.push(FxEntry {
            name,
            is_dir: meta.is_dir(),
            size: if meta.is_dir() { 0 } else { meta.len() },
            modified,
        });
    }
    Ok((plain_path(&real), entries, false))
}

pub fn create_folder(parent: &Path, name: &str) -> Result<(), String> {
    let (_held, real) = hold_directory(parent)?;
    std::fs::create_dir(real.join(name)).map_err(|e| format!("klasör oluşturulamadı: {e}"))
}

fn open_for_delete(path: &Path) -> Result<File, String> {
    OpenOptions::new()
        .access_mode((FILE_GENERIC_READ | DELETE).0)
        .share_mode((FILE_SHARE_READ | FILE_SHARE_WRITE).0)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
        .map_err(|e| format!("açılamadı (başka bir programda açık olabilir): {e}"))
}

/// Opens an entry for rename or delete and proves that it is exactly the one the teacher sees:
/// a link anywhere on the way would make the real path differ.
fn open_exact(path: &Path) -> Result<(File, PathBuf), String> {
    let file = open_for_delete(path)?;
    if reject_reparse(&file)?.file_attributes() & FILE_ATTRIBUTE_SYSTEM.0 != 0 {
        return Err("sistem öğesi değiştirilemez".into());
    }
    let real = final_path(&file)?;
    if plain_path(&real).to_lowercase() != plain_path(path).to_lowercase() {
        return Err("yol başka bir yere yönleniyor".into());
    }
    Ok((file, real))
}

pub fn rename_entry(path: &Path, new_name: &str) -> Result<(), String> {
    let (file, real) = open_exact(path)?;
    let target = real.parent().ok_or("üst klasör yok")?.join(new_name);
    rename_by_handle(&file, &target, false).map_err(|e| format!("yeniden adlandırılamadı: {e}"))
}

/// Permanently deletes a file, or a folder with everything in it.
pub fn delete_entry(path: &Path) -> Result<(), String> {
    let (file, real) = open_exact(path)?;
    delete_tree(&file, &real, &real, 0)
}

fn delete_tree(file: &File, path: &Path, root: &Path, depth: u32) -> Result<(), String> {
    let meta = file.metadata().map_err(|e| e.to_string())?;
    // A link is removed itself; what it points to is never touched.
    if meta.is_dir() && meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 == 0 {
        if depth > 64 {
            return Err("klasör çok derin".into());
        }
        for entry in std::fs::read_dir(path).map_err(|e| e.to_string())? {
            let child_path = entry.map_err(|e| e.to_string())?.path();
            let name = child_path.file_name().unwrap_or_default().to_string_lossy().into_owned();
            let child = open_for_delete(&child_path).map_err(|e| format!("{name}: {e}"))?;
            verify_final_path(None, &final_path(&child)?.to_string_lossy(), &root.to_string_lossy())
                .map_err(|e| e.to_string())?;
            delete_tree(&child, &child_path, root, depth + 1)?;
        }
    }
    delete_by_handle(file).map_err(|e| format!("silinemedi: {e}"))
}

/// Opens a regular file for reading and proves that the opened file lies under `root`.
pub fn open_under_root(path: &Path, root: &Path) -> Result<File, String> {
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(path)
        .map_err(|e| e.to_string())?;
    if !reject_reparse(&file)?.is_file() {
        return Err("normal dosya değil".into());
    }
    verify_final_path(None, &final_path(&file)?.to_string_lossy(), &root.to_string_lossy())
        .map_err(|e| e.to_string())?;
    Ok(file)
}

fn set_info(file: &File, class: FILE_INFO_BY_HANDLE_CLASS, data: *const u8, len: usize) -> Result<(), String> {
    // SAFETY: callers pass a live buffer of `len` bytes laid out for `class`.
    unsafe { SetFileInformationByHandle(handle_of(file), class, data.cast(), len as u32) }
        .map_err(|e| e.to_string())
}

fn delete_by_handle(file: &File) -> Result<(), String> {
    let posix = FILE_DISPOSITION_INFO_EX {
        Flags: FILE_DISPOSITION_INFO_EX_FLAGS(
            FILE_DISPOSITION_FLAG_DELETE.0
                | FILE_DISPOSITION_FLAG_POSIX_SEMANTICS.0
                | FILE_DISPOSITION_FLAG_IGNORE_READONLY_ATTRIBUTE.0,
        ),
    };
    let len = size_of::<FILE_DISPOSITION_INFO_EX>();
    if set_info(file, FileDispositionInfoEx, (&raw const posix).cast(), len).is_ok() {
        return Ok(());
    }
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    set_info(file, FileDispositionInfo, (&raw const info).cast(), size_of::<FILE_DISPOSITION_INFO>())
}

fn rename_by_handle(file: &File, target: &Path, replace: bool) -> Result<(), String> {
    let name: Vec<u16> = target.as_os_str().encode_wide().collect();
    let name_at = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let len = (name_at + (name.len() + 1) * 2).max(size_of::<FILE_RENAME_INFO>());
    // `u64` storage gives the alignment FILE_RENAME_INFO needs; zeroed = no root directory.
    let mut buf = vec![0u64; len.div_ceil(8)];
    let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `buf` is zeroed, aligned and large enough for the header plus the name and its NUL.
    unsafe {
        (*info).Anonymous.Flags =
            FILE_RENAME_FLAG_POSIX_SEMANTICS | if replace { FILE_RENAME_FLAG_REPLACE_IF_EXISTS } else { 0 };
        (*info).FileNameLength = (name.len() * 2) as u32;
        std::ptr::copy_nonoverlapping(name.as_ptr(), info.cast::<u8>().add(name_at).cast::<u16>(), name.len());
    }
    if set_info(file, FileRenameInfoEx, info.cast(), len).is_ok() {
        return Ok(());
    }
    // File systems without POSIX rename (e.g. FAT/exFAT): classic replace.
    // SAFETY: same buffer as above; only the flag union is rewritten.
    unsafe {
        (*info).Anonymous.Flags = 0;
        (*info).Anonymous.ReplaceIfExists = replace;
    }
    set_info(file, FileRenameInfo, info.cast(), len)
}

const TEMP_PREFIX: &str = ".elab.";
const TEMP_SUFFIX: &str = ".lktmp";
/// Written data goes to the disk in steps of this size; all at once at the end could take minutes.
const SYNC_EVERY: u64 = 32 * 1024 * 1024;

/// A file on its way to `parent\\file_name`. It grows under a temporary name; on the open temp file
/// it is proven, before one byte is written, that it really lies under `root`. The temp file is
/// opened without delete sharing: while it is open its folder is not empty and cannot be renamed, so
/// it can no longer be turned into a junction before the final rename. Dropped unfinished, it is
/// deleted.
pub struct Incoming {
    tmp: File,
    dir: PathBuf,
    name: String,
    policy: OverwritePolicy,
    unsynced: u64,
    stored: bool,
}

impl Incoming {
    /// `None`: the name is taken and the existing file is to be kept.
    pub fn create(parent: &Path, file_name: &str, root: &Path, policy: OverwritePolicy) -> Result<Option<Self>, String> {
        let rand_hex = hex::encode(&uuid::Uuid::new_v4().as_bytes()[..8]);
        let tmp = OpenOptions::new()
            .write(true)
            .create_new(true)
            .access_mode((FILE_GENERIC_WRITE | DELETE).0)
            .share_mode(FILE_SHARE_READ.0)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(parent.join(format!("{TEMP_PREFIX}{rand_hex}{TEMP_SUFFIX}")))
            .map_err(|e| format!("geçici dosya oluşturulamadı: {e}"))?;
        let mut file =
            Self { tmp, dir: PathBuf::new(), name: file_name.to_owned(), policy, unsynced: 0, stored: false };
        let real = final_path(&file.tmp)?;
        verify_final_path(None, &real.to_string_lossy(), &root.to_string_lossy()).map_err(|e| e.to_string())?;
        file.dir = real.parent().ok_or("hedef klasör yok")?.to_owned();
        let existing = std::fs::symlink_metadata(file.dir.join(file_name)).ok();
        if policy == OverwritePolicy::Skip && existing.is_some() {
            return Ok(None);
        }
        if policy == OverwritePolicy::Overwrite
            && existing.is_some_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
        {
            return Err("hedef dosya reparse noktası".into());
        }
        Ok(Some(file))
    }

    pub fn write(&mut self, bytes: &[u8]) -> Result<(), String> {
        use std::io::Write;
        self.tmp.write_all(bytes).map_err(|e| format!("yazılamadı: {e}"))?;
        self.unsynced += bytes.len() as u64;
        if self.unsynced >= SYNC_EVERY {
            self.unsynced = 0;
            self.tmp.sync_data().map_err(|e| format!("yazılamadı: {e}"))?;
        }
        Ok(())
    }

    /// Gives the complete file its name.
    pub fn finish(mut self) -> Result<WriteOutcome, String> {
        self.tmp.sync_all().map_err(|e| format!("yazılamadı: {e}"))?;
        let outcome = self.take_name()?;
        self.stored = outcome != WriteOutcome::Skipped;
        Ok(outcome)
    }

    fn take_name(&self) -> Result<WriteOutcome, String> {
        if self.policy == OverwritePolicy::Overwrite {
            return rename_by_handle(&self.tmp, &self.dir.join(&self.name), true).map(|()| WriteOutcome::Written);
        }
        // Without replace the rename itself fails when the name is taken, also by a file that
        // appeared just now.
        let mut candidate = self.name.clone();
        for n in 2..=1000 {
            let target = self.dir.join(&candidate);
            match rename_by_handle(&self.tmp, &target, false) {
                Ok(()) if n == 2 => return Ok(WriteOutcome::Written),
                Ok(()) => return Ok(WriteOutcome::Renamed(candidate)),
                Err(e) if std::fs::symlink_metadata(&target).is_err() => return Err(e),
                Err(_) if self.policy == OverwritePolicy::Skip => return Ok(WriteOutcome::Skipped),
                Err(_) => candidate = numbered_name(&self.name, n),
            }
        }
        Err("boş bir dosya adı bulunamadı".into())
    }
}

impl Drop for Incoming {
    fn drop(&mut self) {
        if !self.stored {
            let _ = delete_by_handle(&self.tmp);
        }
    }
}

/// Deletes temporary files in `dir` that a power cut left behind. One that is being written right
/// now is open without delete sharing and stays.
pub fn remove_leftovers(dir: &Path) {
    let Ok((_held, real)) = hold_directory(dir) else { return };
    for entry in std::fs::read_dir(&real).into_iter().flatten().flatten() {
        let name = entry.file_name();
        let ours = name.to_str().is_some_and(|n| n.starts_with(TEMP_PREFIX) && n.ends_with(TEMP_SUFFIX));
        if ours
            && let Ok(file) = open_for_delete(&entry.path())
            && file.metadata().is_ok_and(|m| !m.is_dir())
        {
            let _ = delete_by_handle(&file);
        }
    }
}

/// Free bytes on the drive of `path` (`C:\…`).
pub fn free_bytes(path: &Path) -> Option<u64> {
    let root: Vec<u16> = path.ancestors().last()?.as_os_str().encode_wide().chain([0]).collect();
    let mut free = 0u64;
    // SAFETY: `root` is NUL-terminated and `free` outlives the call.
    unsafe { GetDiskFreeSpaceExW(windows::core::PCWSTR(root.as_ptr()), Some(&mut free), None, None) }.ok()?;
    Some(free)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write_under_root(
        parent: &Path,
        name: &str,
        root: &Path,
        bytes: &[u8],
        policy: OverwritePolicy,
    ) -> Result<WriteOutcome, String> {
        let Some(mut file) = Incoming::create(parent, name, root, policy)? else { return Ok(WriteOutcome::Skipped) };
        for part in bytes.chunks(2) {
            file.write(part)?;
        }
        file.finish()
    }

    fn test_temp_root() -> PathBuf {
        // Under SYSTEM runners, `temp_dir()` points inside `C:\Windows` or `C:\ProgramData`,
        // which `safe_fs` refuses by design. Fall back to `C:\elab-ci-temp` in tests only.
        let root = std::env::var_os("TEMP")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let lower = root.to_string_lossy().to_ascii_lowercase();
        if lower.starts_with(r"c:\windows") || lower.starts_with(r"c:\programdata") {
            PathBuf::from(r"C:\elab-ci-temp")
        } else {
            root
        }
    }

    #[test]
    fn writes_replace_atomically_and_reject_files_outside_the_root() {
        let base = test_temp_root().join(format!("elab-safefs-{}", uuid::Uuid::new_v4()));
        let (inside, outside) = (base.join("iç"), base.join("dış"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let root = real_directory(&inside).unwrap();

        let name = "ödev.txt";
        let put = |bytes: &[u8], policy| write_under_root(&inside, name, &root, bytes, policy).unwrap();
        assert_eq!(put(b"bir", OverwritePolicy::Rename), WriteOutcome::Written);
        assert_eq!(put(b"iki", OverwritePolicy::Overwrite), WriteOutcome::Written);
        assert_eq!(put(b"x", OverwritePolicy::Skip), WriteOutcome::Skipped);
        assert_eq!(std::fs::read(inside.join(name)).unwrap(), b"iki");
        assert_eq!(put(b"3", OverwritePolicy::Rename), WriteOutcome::Renamed("ödev (2).txt".into()));
        assert_eq!(put(b"4", OverwritePolicy::Rename), WriteOutcome::Renamed("ödev (3).txt".into()));
        assert_eq!(std::fs::read_dir(&inside).unwrap().count(), 3);
        assert!(open_under_root(&inside.join(name), &root).is_ok());

        // Broken off half way, or by a power cut: nothing stays behind.
        let mut half = Incoming::create(&inside, name, &root, OverwritePolicy::Overwrite).unwrap().unwrap();
        half.write(b"yarim").unwrap();
        std::fs::write(inside.join(".elab.0011.lktmp"), b"x").unwrap();
        assert_eq!(std::fs::read_dir(&inside).unwrap().count(), 5);
        remove_leftovers(&inside);
        assert_eq!(std::fs::read_dir(&inside).unwrap().count(), 4, "the open one is still needed");
        drop(half);
        assert_eq!(std::fs::read_dir(&inside).unwrap().count(), 3);
        assert_eq!(std::fs::read(inside.join(name)).unwrap(), b"iki");
        assert!(free_bytes(&inside).is_some_and(|b| b > 0));

        // Same call with a folder that resolves elsewhere: refused, and nothing is left behind.
        assert!(write_under_root(&outside, name, &root, b"x", OverwritePolicy::Overwrite).is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        std::fs::write(outside.join("a.txt"), b"x").unwrap();
        assert!(open_under_root(&outside.join("a.txt"), &root).is_err());
        assert!(real_directory(&inside.join(name)).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn folders_can_be_listed_created_renamed_and_deleted() {
        let base = test_temp_root().join(format!("elab-browse-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        // The temp path may contain a short name (`RUNNER~1`), which is refused on purpose.
        let base = PathBuf::from(plain_path(&std::fs::canonicalize(&base).unwrap()));
        create_folder(&base, "Sınav").unwrap();
        assert!(create_folder(&base, "Sınav").is_err());
        std::fs::write(base.join(r"Sınav\a.txt"), b"abc").unwrap();
        std::fs::write(base.join("b.txt"), b"abc").unwrap();

        let (path, entries, cut) = list_directory(&base, 10).unwrap();
        assert_eq!(path.to_lowercase(), base.to_string_lossy().to_lowercase());
        assert_eq!((entries.len(), cut), (2, false));
        assert!(entries.iter().any(|e| e.name == "b.txt" && !e.is_dir && e.size == 3));
        assert!(list_directory(&base, 1).unwrap().2);

        assert!(rename_entry(&base.join("b.txt"), "Sınav").is_err());
        rename_entry(&base.join("Sınav"), "Yazılı").unwrap();
        delete_entry(&base.join("Yazılı")).unwrap();
        delete_entry(&base.join("b.txt")).unwrap();
        assert_eq!(std::fs::read_dir(&base).unwrap().count(), 0);
        let _ = std::fs::remove_dir_all(&base);
    }
}
