// SPDX-License-Identifier: GPL-3.0-or-later
//! "Yeniden başlat" for the teacher app (plan.md §8.1). The SYSTEM service `ELabGuncelleyici`
//! has already downloaded and verified the new release; ELab only asks it to install, starts a
//! user-mode relaunch helper and exits. The helper (a temp copy of `elab-updater.exe`, because
//! Setup replaces the original) waits for this process to end and for the service to report the
//! new version, then opens `ELab.exe` again in the teacher's session. No elevation and no
//! `CreateProcessAsUser`: the helper runs as the same user as ELab.

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::process::Command;

use elab_update::ipc::{UpdaterRequest, call};

const RELAUNCH_PREFIX: &str = "elab-relaunch-";

fn relaunch_copy_path() -> PathBuf {
    std::env::temp_dir().join(format!("{RELAUNCH_PREFIX}{}.exe", std::process::id()))
}

/// Starts the relaunch helper and the installation. `Ok` means the caller must exit now.
pub fn restart_into_update(target_version: &str) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("ELab yolu okunamadı: {e}"))?;
    let dir = exe.parent().ok_or("ELab klasörü bulunamadı")?;
    let updater = dir.join("elab-updater.exe");
    if !updater.is_file() {
        return Err("elab-updater.exe kurulu değil".into());
    }
    let helper = relaunch_copy_path();
    std::fs::copy(&updater, &helper).map_err(|e| format!("yeniden açma yardımcısı hazırlanamadı: {e}"))?;
    let mut cmd = Command::new(&helper);
    cmd.args(["relaunch", "--pid", &std::process::id().to_string(), "--version", target_version, "--app"])
        .arg(&exe);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000); // CREATE_NO_WINDOW: no console flash
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("yeniden açma yardımcısı başlatılamadı: {e}"))?;
    match call(&UpdaterRequest::Install) {
        Ok(r) if r.ok => Ok(()),
        Ok(r) => {
            let _ = child.kill();
            Err(if r.message.is_empty() { "güncelleme servisi kurulumu reddetti".into() } else { r.message })
        }
        Err(e) => {
            let _ = child.kill();
            Err(e)
        }
    }
}

/// Removes helper copies left in `%TEMP%` by earlier restarts (best effort; a copy that is
/// still running is locked and simply stays until next time).
pub fn cleanup_old_relaunchers() {
    let Ok(rd) = std::fs::read_dir(std::env::temp_dir()) else { return };
    for entry in rd.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name.starts_with(RELAUNCH_PREFIX) && name.ends_with(".exe") {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}
