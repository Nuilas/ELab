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
    DELETE, FILE_ATTRIBUTE_REPARSE_POINT, FILE_DISPOSITION_INFO, FILE_FLAG_BACKUP_SEMANTICS,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_GENERIC_WRITE, FILE_INFO_BY_HANDLE_CLASS, FILE_RENAME_INFO,
    FILE_SHARE_READ, FileDispositionInfo, FileRenameInfo, FileRenameInfoEx,
    GETFINALPATHNAMEBYHANDLE_FLAGS, GetFinalPathNameByHandleW, SetFileInformationByHandle,
};

use crate::files::verify_final_path;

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
    let dir = OpenOptions::new()
        .read(true)
        .custom_flags((FILE_FLAG_BACKUP_SEMANTICS | FILE_FLAG_OPEN_REPARSE_POINT).0)
        .open(path)
        .map_err(|e| format!("klasör açılamadı: {e}"))?;
    if !reject_reparse(&dir)?.is_dir() {
        return Err("kaynak bir klasör değil".into());
    }
    let real = final_path(&dir)?;
    let text = real.to_string_lossy();
    verify_final_path(None, &text, &text).map_err(|e| e.to_string())?;
    Ok(real)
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

fn delete_by_handle(file: &File) {
    let info = FILE_DISPOSITION_INFO { DeleteFile: true };
    let _ = set_info(file, FileDispositionInfo, (&raw const info).cast(), size_of::<FILE_DISPOSITION_INFO>());
}

fn rename_by_handle(file: &File, target: &Path) -> Result<(), String> {
    let name: Vec<u16> = target.as_os_str().encode_wide().collect();
    let name_at = std::mem::offset_of!(FILE_RENAME_INFO, FileName);
    let len = (name_at + (name.len() + 1) * 2).max(size_of::<FILE_RENAME_INFO>());
    // `u64` storage gives the alignment FILE_RENAME_INFO needs; zeroed = no root directory.
    let mut buf = vec![0u64; len.div_ceil(8)];
    let info = buf.as_mut_ptr().cast::<FILE_RENAME_INFO>();
    // SAFETY: `buf` is zeroed, aligned and large enough for the header plus the name and its NUL.
    unsafe {
        (*info).Anonymous.Flags = FILE_RENAME_FLAG_REPLACE_IF_EXISTS | FILE_RENAME_FLAG_POSIX_SEMANTICS;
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
        (*info).Anonymous.ReplaceIfExists = true;
    }
    set_info(file, FileRenameInfo, info.cast(), len)
}

/// Atomically writes `bytes` as `parent\file_name`, proving on the open temp file that it really
/// lies under `root`. The temp file is opened without delete sharing: while it is open its folder
/// is not empty and cannot be renamed, so it can no longer be turned into a junction before the
/// final rename.
pub fn write_under_root(parent: &Path, file_name: &std::ffi::OsStr, root: &Path, bytes: &[u8]) -> Result<(), String> {
    use std::io::Write;

    let rand_hex = hex::encode(&uuid::Uuid::new_v4().as_bytes()[..8]);
    let mut tmp = OpenOptions::new()
        .write(true)
        .create_new(true)
        .access_mode((FILE_GENERIC_WRITE | DELETE).0)
        .share_mode(FILE_SHARE_READ.0)
        .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
        .open(parent.join(format!(".elab.{rand_hex}.lktmp")))
        .map_err(|e| format!("geçici dosya oluşturulamadı: {e}"))?;

    let result = (|| {
        let real = final_path(&tmp)?;
        verify_final_path(None, &real.to_string_lossy(), &root.to_string_lossy()).map_err(|e| e.to_string())?;
        let target = real.parent().ok_or("hedef klasör yok")?.join(file_name);
        if std::fs::symlink_metadata(&target)
            .is_ok_and(|m| m.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0)
        {
            return Err("hedef dosya reparse noktası".into());
        }
        tmp.write_all(bytes).and_then(|()| tmp.sync_all()).map_err(|e| e.to_string())?;
        rename_by_handle(&tmp, &target)
    })();
    if result.is_err() {
        delete_by_handle(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn writes_replace_atomically_and_reject_files_outside_the_root() {
        let base = std::env::temp_dir().join(format!("elab-safefs-{}", uuid::Uuid::new_v4()));
        let (inside, outside) = (base.join("iç"), base.join("dış"));
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::create_dir_all(&outside).unwrap();
        let root = real_directory(&inside).unwrap();

        let name = std::ffi::OsStr::new("ödev.txt");
        write_under_root(&inside, name, &root, b"bir").unwrap();
        write_under_root(&inside, name, &root, b"iki").unwrap();
        assert_eq!(std::fs::read(inside.join(name)).unwrap(), b"iki");
        assert!(open_under_root(&inside.join(name), &root).is_ok());

        // Same call with a folder that resolves elsewhere: refused, and nothing is left behind.
        assert!(write_under_root(&outside, name, &root, b"x").is_err());
        assert_eq!(std::fs::read_dir(&outside).unwrap().count(), 0);
        std::fs::write(outside.join("a.txt"), b"x").unwrap();
        assert!(open_under_root(&outside.join("a.txt"), &root).is_err());
        assert!(real_directory(&inside.join(name)).is_err());
        let _ = std::fs::remove_dir_all(&base);
    }
}
