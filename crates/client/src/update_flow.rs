// SPDX-License-Identifier: GPL-3.0-or-later
//! Client side of the signed update (plan.md §8.1), after `net.rs` has received the package:
//! - `start_update`: local Ed25519 re-verification (never trusts the server), then either
//!   - **hot** (default, frozen or not): `update-apply` swaps the exe right away; on a frozen PC
//!     the new exe is persisted with `uwfmgr file commit` (no reboot, ~5 s service gap), or
//!   - **unfreeze** (signed `requires_unfreeze` releases only): çöz (UWF off + reboot) →
//!     güncelle (`update-apply`) → doğrula (new service up) → dondur (UWF on + reboot) → done,
//! - `resume_on_boot`: drives the phases at every service start (10-minute safety net),
//! - `run_update_apply`: stop service, swap exe (`elab-client.old.exe` kept), start, roll back.
//!
//! `net.rs` must NOT run `update-apply` itself: it would skip the UWF/shell phases, and the
//! child stops the very service that would be waiting for it.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use elab_update::{
    ClientUpdateState, Component, RecoveryAction, UpdateManifest, UpdatePhase,
    embedded_release_pubkey, encode_package, verify_package_file, verify_signed_package,
};

use crate::state::ClientStore;

const PENDING_PACKAGE: &str = "pending.epkg";
const SERVICE_NAME: &str = "ELabIstemci";
/// plan.md §8.1 step 5: the new service must come up within 2 minutes or we roll back.
const SERVICE_START_TIMEOUT: Duration = Duration::from_secs(120);
const SERVICE_STOP_TIMEOUT: Duration = Duration::from_secs(30);

// ------------------------------------------------------------------------------------------
// Boot-time state machine (decision is pure; execution is OS)
// ------------------------------------------------------------------------------------------

#[derive(Debug, PartialEq, Eq)]
pub enum BootStep {
    Nothing,
    /// Timed out (>10 min) or impossible state: restore shell, re-freeze, clean up.
    Abort,
    /// UWF is off now: (re)apply the package with `update-apply`.
    Apply,
    /// The service that is running now is the result of `update-apply` (new or rolled back):
    /// restore shell, re-enable UWF if it was on, then reboot (or finish if it was off).
    Finalize { updated: bool },
    /// Back after the re-freeze reboot: done.
    Cleanup,
}

pub fn decide_boot_step(st: Option<&ClientUpdateState>, now_unix: i64, running_version: &str) -> BootStep {
    let Some(st) = st else {
        return BootStep::Nothing;
    };
    if st.phase != UpdatePhase::Dondur
        && st.evaluate_on_boot(now_unix) == RecoveryAction::ForceRollbackRestoreShellAndRefreeze
    {
        return BootStep::Abort;
    }
    match st.phase {
        UpdatePhase::Guncelle if running_version == st.to_version => {
            BootStep::Finalize { updated: true }
        }
        UpdatePhase::Coz | UpdatePhase::Guncelle => BootStep::Apply,
        UpdatePhase::Dogrula => BootStep::Finalize { updated: running_version == st.to_version },
        UpdatePhase::Dondur => BootStep::Cleanup,
    }
}

// ------------------------------------------------------------------------------------------
// OS side (Windows only; never called in tests)
// ------------------------------------------------------------------------------------------

fn run_bin(bin: &str, args: &[&str]) -> Result<String, String> {
    let out = std::process::Command::new(bin)
        .args(args)
        .output()
        .map_err(|e| format!("{bin} başlatılamadı: {e}"))?;
    if out.status.success() {
        Ok(String::from_utf8_lossy(&out.stdout).into_owned())
    } else {
        Err(format!("{bin} hata ({}): {}", out.status, String::from_utf8_lossy(&out.stderr).trim()))
    }
}

fn pending_path(store: &ClientStore) -> PathBuf {
    store.dir.join(PENDING_PACKAGE)
}

fn install_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| format!("exe yolu alınamadı: {e}"))?;
    exe.parent().map(Path::to_path_buf).ok_or_else(|| "kurulum klasörü bulunamadı".into())
}

fn uwf_current_enabled() -> bool {
    crate::os_exec::is_uwf_currently_enabled()
}

/// Persists one file past the UWF overlay. Only fixed paths inside the install folder are
/// ever passed here (never a path from the network).
fn uwf_commit_file(path: &Path) -> Result<(), String> {
    let s = path.to_str().ok_or("dosya yolu UTF-16'ya çevrilemedi")?;
    run_bin("uwfmgr.exe", &["file", "commit", s]).map(|_| ())
}

fn file_sha256_hex(path: &Path) -> Result<String, String> {
    use sha2::{Digest, Sha256};
    let bytes = std::fs::read(path).map_err(|e| format!("{} okunamadı: {e}", path.display()))?;
    Ok(hex::encode(Sha256::digest(&bytes)))
}

/// Hot mode on a frozen PC: commit the exe now at `live` and check that the file in place
/// is exactly the expected one. Skipped (Ok) when UWF is not active right now.
fn persist_live_exe(live: &Path, expected_sha256: &str) -> Result<(), String> {
    if !uwf_current_enabled() {
        return Ok(());
    }
    uwf_commit_file(live)?;
    let got = file_sha256_hex(live)?;
    if got.eq_ignore_ascii_case(expected_sha256) {
        Ok(())
    } else {
        Err(format!("commit sonrası özet uyuşmuyor ({got})"))
    }
}

/// Restores `Winlogon\Shell` to `explorer.exe`, committing past UWF if UWF is currently enabled
/// so a failed or aborted update can never trap a PC on the updating shell across reboots.
fn restore_winlogon_shell_persistent() -> Result<(), String> {
    crate::os_exec::restore_winlogon_shell()?;
    if uwf_current_enabled() {
        run_bin(
            "uwfmgr.exe",
            &["registry", "commit", r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon", "Shell"],
        )?;
    }
    Ok(())
}

/// Sets `Winlogon\Shell` to the updating screen. With UWF active the registry write lands in
/// the RAM overlay, so it is committed explicitly (it would otherwise vanish on the reboot).
fn set_updating_shell_persistent(exe: &Path, uwf_active: bool) -> Result<(), String> {
    crate::os_exec::set_updating_shell(exe)?;
    if uwf_active {
        run_bin(
            "uwfmgr.exe",
            &["registry", "commit", r"HKLM\SOFTWARE\Microsoft\Windows NT\CurrentVersion\Winlogon", "Shell"],
        )?;
    }
    Ok(())
}

fn reboot() -> Result<(), String> {
    crate::win::initiate_forced_power(elab_proto::messages::PowerKind::Reboot)
}

fn spawn_update_apply(store: &ClientStore) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("exe yolu alınamadı: {e}"))?;
    let pkg = pending_path(store);
    let mut cmd = std::process::Command::new(exe);
    cmd.arg("update-apply").arg("--package").arg(&pkg);
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const DETACHED_PROCESS: u32 = 0x0000_0008;
        const CREATE_NEW_PROCESS_GROUP: u32 = 0x0000_0200;
        cmd.creation_flags(DETACHED_PROCESS | CREATE_NEW_PROCESS_GROUP);
    }
    cmd.spawn().map(|_| ()).map_err(|e| format!("update-apply başlatılamadı: {e}"))
}

/// Entry point for `net.rs` once the whole package arrived (plan.md §8.1 steps 1–2):
/// verify locally, persist package + `update.json` (both in the UWF-excluded data folder),
/// then either reboot with UWF off (frozen PC) or apply right away (unfrozen PC).
/// On a frozen PC this reboots: the `Ok` message may never reach the server.
pub fn start_update(
    store: &ClientStore,
    manifest: &UpdateManifest,
    payload: &[u8],
    woken_by_wol: bool,
) -> Result<String, String> {
    let pubkey = embedded_release_pubkey().map_err(|e| e.to_string())?;
    let current = env!("CARGO_PKG_VERSION");
    verify_signed_package(current, Component::Client, manifest, payload, &pubkey)
        .map_err(|e| format!("paket reddedildi: {e}"))?;
    if store.load_update_state().is_some() {
        return Err("zaten devam eden bir güncelleme var".into());
    }
    let file = encode_package(manifest, payload).map_err(|e| e.to_string())?;
    crate::state::write_atomic(&pending_path(store), &file).map_err(|e| format!("paket kaydedilemedi: {e}"))?;

    let uwf_active = uwf_current_enabled();
    // Reboot-less by default; only a signed `requires_unfreeze` release turns UWF off.
    let unfreeze = uwf_active && manifest.requires_unfreeze;
    let st = ClientUpdateState {
        phase: if unfreeze { UpdatePhase::Coz } else { UpdatePhase::Guncelle },
        from_version: current.to_owned(),
        to_version: manifest.version.clone(),
        started_at_unix: chrono::Utc::now().timestamp(),
        had_uwf_enabled: unfreeze,
        original_shell: "explorer.exe".into(),
        woken_by_wol,
        hot_commit: uwf_active && !unfreeze,
    };
    store.save_update_state(&st).map_err(|e| format!("update.json yazılamadı: {e}"))?;

    if unfreeze {
        let exe = std::env::current_exe().map_err(|e| format!("exe yolu alınamadı: {e}"))?;
        let res = set_updating_shell_persistent(&exe, true)
            .and_then(|()| run_bin("uwfmgr.exe", &["filter", "disable"]).map(|_| ()));
        if let Err(e) = res {
            return Err(with_abort(store, &st, format!("dondurma kapatılamadı, güncelleme iptal: {e}")));
        }
        // A failed reboot must not leave the updating shell + a pending "UWF off" behind.
        if let Err(e) = reboot() {
            return Err(with_abort(store, &st, format!("yeniden başlatılamadı, güncelleme iptal: {e}")));
        }
        Ok(format!("güncelleme {}: dondurma kapatıldı, yeniden başlatılıyor", st.to_version))
    } else {
        if let Err(e) = spawn_update_apply(store) {
            return Err(with_abort(store, &st, e));
        }
        let mode = if st.hot_commit { "dondurma açık, dosya commit edilecek" } else { "dondurma kapalı" };
        Ok(format!("güncelleme {}: yeniden başlatmadan uygulanıyor ({mode})", st.to_version))
    }
}

/// Safety net: never leave a PC unfrozen or with the updating shell. Every step is attempted;
/// failures are reported (AGENTS §5.6) instead of being swallowed.
fn abort_update(store: &ClientStore, st: &ClientUpdateState) -> Result<(), String> {
    let mut errs = Vec::new();
    // The hot flow never touches the shell or the filter.
    if !st.hot_commit
        && let Err(e) = restore_winlogon_shell_persistent()
    {
        errs.push(format!("kabuk geri yüklenemedi: {e}"));
    }
    if st.had_uwf_enabled
        && let Err(e) = run_bin("uwfmgr.exe", &["filter", "enable"])
    {
        errs.push(format!("dondurma açılamadı: {e}"));
    }
    store.clear_update_state();
    let _ = std::fs::remove_file(pending_path(store));
    if errs.is_empty() { Ok(()) } else { Err(errs.join("; ")) }
}

/// `abort_update` and append its own failure (if any) to `msg`.
fn with_abort(store: &ClientStore, st: &ClientUpdateState, msg: String) -> String {
    match abort_update(store, st) {
        Ok(()) => msg,
        Err(e) => format!("{msg} (iptal de eksik kaldı: {e})"),
    }
}

/// Failure inside `update-apply` while the OLD exe is still in place: undo the update phases,
/// bring the service back and, on a frozen PC, reboot so UWF is really on again.
///
/// The state must be gone BEFORE the service starts: `resume_on_boot` would otherwise still see
/// `Guncelle`, set the updating shell again and start a second `update-apply`, leaving the PC on
/// the updating screen once this process clears the state.
fn fail_and_abort(store: &ClientStore, st: &ClientUpdateState, msg: String) -> String {
    let msg = with_abort(store, st, msg);
    // A service that is slow to stop cannot be started until it has stopped.
    if service_state() != Some(SERVICE_RUNNING) {
        let _ = wait_service(SERVICE_STOPPED, SERVICE_STOP_TIMEOUT);
    }
    let _ = run_bin("sc.exe", &["start", SERVICE_NAME]);
    if st.had_uwf_enabled
        && let Err(e) = reboot()
    {
        return format!("{msg} (yeniden başlatılamadı: {e})");
    }
    msg
}

/// Runs once at service start (via `os_exec::check_and_rollback_stale_update`). Returns a
/// short description of what it did, for logging.
pub fn resume_on_boot(store: &ClientStore, now_unix: i64) -> Option<String> {
    let st = store.load_update_state();
    match decide_boot_step(st.as_ref(), now_unix, env!("CARGO_PKG_VERSION")) {
        BootStep::Nothing => None,
        BootStep::Abort => {
            let st = st?;
            let msg = with_abort(
                store,
                &st,
                "güncelleme zaman aşımı: kabuk geri yüklendi, dondurma yeniden açıldı".into(),
            );
            if st.had_uwf_enabled {
                let _ = reboot();
            }
            Some(msg)
        }
        BootStep::Apply => {
            let mut st = st?;
            // UWF still on (the disable did not take effect): the exe swap would land in the
            // overlay, "succeed", and vanish on the next reboot — a false success.
            if st.had_uwf_enabled && uwf_current_enabled() {
                let msg = with_abort(store, &st, "dondurma kapanmadı: güncelleme iptal".into());
                return Some(msg);
            }
            if !st.hot_commit
                && let Ok(exe) = std::env::current_exe()
            {
                // Re-assert in case the pre-reboot write did not persist.
                let _ = crate::os_exec::set_updating_shell(&exe);
            }
            st.phase = UpdatePhase::Guncelle;
            let started = store
                .save_update_state(&st)
                .map_err(|e| format!("update.json yazılamadı: {e}"))
                .and_then(|()| spawn_update_apply(store));
            if let Err(e) = started {
                let msg = with_abort(store, &st, format!("update-apply başlatılamadı, güncelleme iptal: {e}"));
                if st.had_uwf_enabled {
                    let _ = reboot();
                }
                return Some(msg);
            }
            Some(format!("güncelleme {} uygulanıyor", st.to_version))
        }
        BootStep::Finalize { updated } => {
            let mut st = st?;
            let mut warn = Vec::new();
            if !st.hot_commit
                && let Err(e) = restore_winlogon_shell_persistent()
            {
                warn.push(format!("kabuk geri yüklenemedi: {e}"));
            }
            let _ = std::fs::remove_file(pending_path(store));
            if st.had_uwf_enabled {
                st.phase = UpdatePhase::Dondur;
                if let Err(e) = store.save_update_state(&st) {
                    warn.push(format!("update.json yazılamadı: {e}"));
                }
                // `Cleanup` re-checks that UWF is really on after this reboot.
                if let Err(e) = run_bin("uwfmgr.exe", &["filter", "enable"]) {
                    warn.push(format!("dondurma açılamadı: {e}"));
                }
                let _ = reboot();
            } else {
                store.clear_update_state();
            }
            let base = if updated {
                format!("güncelleme {} tamamlandı", st.to_version)
            } else {
                format!("güncelleme {} geri alındı (çalışan sürüm {})", st.to_version, env!("CARGO_PKG_VERSION"))
            };
            Some(if warn.is_empty() { base } else { format!("{base}; UYARI: {}", warn.join("; ")) })
        }
        BootStep::Cleanup => {
            let st = st?;
            // State is cleared first, so a UWF that refuses to turn on cannot cause a reboot loop.
            store.clear_update_state();
            let _ = std::fs::remove_file(pending_path(store));
            if !st.had_uwf_enabled || uwf_current_enabled() {
                return None;
            }
            Some(match run_bin("uwfmgr.exe", &["filter", "enable"]) {
                Ok(_) => {
                    let _ = reboot();
                    "dondurma güncelleme sonrası kapalı kalmıştı: yeniden açıldı, yeniden başlatılıyor".into()
                }
                Err(e) => format!("UYARI: güncelleme sonrası dondurma açılamadı, PC dondurulmamış: {e}"),
            })
        }
    }
}

/// `SERVICE_STOPPED` / `SERVICE_RUNNING` from the SCM constants.
const SERVICE_STOPPED: u32 = 1;
const SERVICE_RUNNING: u32 = 4;

/// Service state as an SCM code (language independent). The previous version parsed
/// `sc.exe query` text for "STATE"; Turkish Windows prints "DURUM" and the service never
/// looked stopped/started, so every update ended in a false rollback.
fn service_state() -> Option<u32> {
    crate::win::query_service_state_code(SERVICE_NAME)
}

fn wait_service(target: u32, timeout: Duration) -> bool {
    let start = Instant::now();
    while start.elapsed() < timeout {
        if service_state() == Some(target) {
            return true;
        }
        std::thread::sleep(Duration::from_secs(2));
    }
    false
}

/// `elab-client update-apply --package <pending.epkg>` (short-lived, spawned by the service).
pub fn run_update_apply(store: &ClientStore, package: &Path) -> Result<String, String> {
    let mut st = store.load_update_state().ok_or("update.json yok; uygulanacak güncelleme yok")?;
    let expected = pending_path(store);
    if package != expected {
        return Err(format!("paket yalnız {} olabilir", expected.display()));
    }
    // Read through a bounded reader: a separate size check before `read` is a TOCTOU.
    let max_file_bytes = (elab_update::MAX_PACKAGE_BYTES + elab_update::MAX_MANIFEST_BYTES + 64) as u64;
    let mut bytes = Vec::new();
    let read = std::fs::File::open(package)
        .and_then(|f| std::io::Read::read_to_end(&mut std::io::Read::take(f, max_file_bytes + 1), &mut bytes));
    if let Err(e) = read {
        return Err(fail_and_abort(store, &st, format!("paket okunamadı: {e}")));
    }
    if bytes.len() as u64 > max_file_bytes {
        return Err(fail_and_abort(store, &st, "paket boyutu sınırı aşıyor".into()));
    }
    let pubkey = match embedded_release_pubkey() {
        Ok(k) => k,
        Err(e) => return Err(fail_and_abort(store, &st, e.to_string())),
    };
    // Signature first, for every branch. The anti-downgrade floor is the version the update
    // started from (`update.json`, SYSTEM-only folder), so it also holds when the running
    // binary is already the target.
    let (manifest, payload) = match verify_package_file(&st.from_version, Component::Client, &bytes, &pubkey) {
        Ok(v) => v,
        Err(e) => return Err(fail_and_abort(store, &st, format!("paket reddedildi: {e}"))),
    };
    if manifest.version != st.to_version {
        return Err(fail_and_abort(store, &st, "paket sürümü update.json ile uyuşmuyor".into()));
    }
    // Interrupted after the swap: the running binary is already the target.
    if env!("CARGO_PKG_VERSION") == manifest.version {
        st.phase = UpdatePhase::Dogrula;
        store.save_update_state(&st).map_err(|e| e.to_string())?;
        if service_state() == Some(SERVICE_RUNNING) {
            let _ = run_bin("sc.exe", &["stop", SERVICE_NAME]);
            let _ = wait_service(SERVICE_STOPPED, SERVICE_STOP_TIMEOUT);
        }
        let _ = run_bin("sc.exe", &["start", SERVICE_NAME]);
        return Ok("zaten hedef sürüm".into());
    }

    let dir = install_dir()?;
    let live = dir.join("elab-client.exe");
    let old = dir.join("elab-client.old.exe");
    let staged = dir.join("elab-client.new.exe");
    let failed = dir.join("elab-client.failed.exe");

    let _ = run_bin("sc.exe", &["stop", SERVICE_NAME]);
    if !wait_service(SERVICE_STOPPED, SERVICE_STOP_TIMEOUT) {
        return Err(fail_and_abort(store, &st, "servis durdurulamadı".into()));
    }
    // From here on every early exit must restart the service (it is stopped now).
    if let Err(e) = std::fs::write(&staged, payload) {
        let _ = std::fs::remove_file(&staged);
        return Err(fail_and_abort(store, &st, format!("yeni exe yazılamadı: {e}")));
    }
    let _ = std::fs::remove_file(&old);
    // A running exe cannot be overwritten on Windows but can be renamed.
    if let Err(e) = std::fs::rename(&live, &old) {
        let _ = std::fs::remove_file(&staged);
        return Err(fail_and_abort(store, &st, format!("eski exe taşınamadı: {e}")));
    }
    if let Err(e) = std::fs::rename(&staged, &live) {
        let _ = std::fs::rename(&old, &live);
        return Err(fail_and_abort(store, &st, format!("yeni exe yerleştirilemedi: {e}")));
    }
    if st.hot_commit
        && let Err(e) = persist_live_exe(&live, &manifest.sha256_hex)
    {
        // Put the old exe back and persist it too: the disk may already hold the new one.
        let _ = std::fs::remove_file(&failed);
        let restored = std::fs::rename(&live, &failed)
            .and_then(|()| std::fs::rename(&old, &live))
            .map_err(|e| e.to_string())
            .and_then(|()| if uwf_current_enabled() { uwf_commit_file(&live) } else { Ok(()) });
        let msg = match restored {
            Ok(()) => format!("yeni exe kalıcı yapılamadı, eski sürüm yerinde: {e}"),
            Err(r) => format!("yeni exe kalıcı yapılamadı ({e}); geri alma eksik: {r}"),
        };
        return Err(fail_and_abort(store, &st, msg));
    }
    st.phase = UpdatePhase::Dogrula;
    if let Err(e) = store.save_update_state(&st) {
        // The new exe is in place; start it anyway. Its boot step sees `Guncelle`, re-runs
        // `update-apply`, which takes the "already target" branch above and records `Dogrula`.
        let _ = run_bin("sc.exe", &["start", SERVICE_NAME]);
        return Err(format!("update.json yazılamadı: {e}"));
    }

    let _ = run_bin("sc.exe", &["start", SERVICE_NAME]);
    if wait_service(SERVICE_RUNNING, SERVICE_START_TIMEOUT) {
        return Ok(format!("{} kuruldu", manifest.version));
    }
    // Rollback: the old service starts, sees `Dogrula` with its own (old) version and
    // finalizes as "geri alındı" (shell restored, UWF re-enabled). The failed exe is renamed,
    // not deleted: a still-running (hung) process keeps it locked against deletion.
    let _ = run_bin("sc.exe", &["stop", SERVICE_NAME]);
    let _ = wait_service(SERVICE_STOPPED, SERVICE_STOP_TIMEOUT);
    let _ = std::fs::remove_file(&failed);
    let rolled_back = std::fs::rename(&live, &failed)
        .and_then(|()| std::fs::rename(&old, &live))
        .map_err(|e| e.to_string())
        // Hot mode already committed the new exe: commit the restored old one over it.
        .and_then(|()| if st.hot_commit && uwf_current_enabled() { uwf_commit_file(&live) } else { Ok(()) });
    let _ = run_bin("sc.exe", &["start", SERVICE_NAME]);
    match rolled_back {
        Ok(()) => Err(format!("{} 2 dk içinde başlamadı; eski sürüme dönüldü", manifest.version)),
        Err(e) => Err(format!("{} 2 dk içinde başlamadı; geri alma başarısız: {e}", manifest.version)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn boot_steps_follow_plan_phases() {
        let mut st = ClientUpdateState {
            phase: UpdatePhase::Coz,
            from_version: "0.1.0".into(),
            to_version: "0.2.0".into(),
            started_at_unix: 1000,
            had_uwf_enabled: true,
            original_shell: "explorer.exe".into(),
            woken_by_wol: false,
            hot_commit: false,
        };
        assert_eq!(decide_boot_step(None, 1000, "0.1.0"), BootStep::Nothing);
        assert_eq!(decide_boot_step(Some(&st), 1100, "0.1.0"), BootStep::Apply);
        st.phase = UpdatePhase::Dogrula;
        assert_eq!(decide_boot_step(Some(&st), 1100, "0.2.0"), BootStep::Finalize { updated: true });
        assert_eq!(decide_boot_step(Some(&st), 1100, "0.1.0"), BootStep::Finalize { updated: false });
        st.phase = UpdatePhase::Guncelle;
        assert_eq!(decide_boot_step(Some(&st), 1000 + 601, "0.1.0"), BootStep::Abort);
        // The re-freeze reboot may happen after the 10 min window; that is still success.
        st.phase = UpdatePhase::Dondur;
        assert_eq!(decide_boot_step(Some(&st), 1000 + 3600, "0.2.0"), BootStep::Cleanup);
    }

    #[test]
    fn hot_commit_state_never_asks_for_unfreeze_or_reboot() {
        let st = ClientUpdateState {
            phase: UpdatePhase::Guncelle,
            from_version: "0.1.0".into(),
            to_version: "0.2.0".into(),
            started_at_unix: 1000,
            had_uwf_enabled: false,
            original_shell: "explorer.exe".into(),
            woken_by_wol: false,
            hot_commit: true,
        };
        // New service up with the target version: finalize (no Dondur phase, since
        // `had_uwf_enabled` is false); old one back: finalize as rolled back.
        assert_eq!(decide_boot_step(Some(&st), 1100, "0.2.0"), BootStep::Finalize { updated: true });
        assert_eq!(decide_boot_step(Some(&st), 1100, "0.1.0"), BootStep::Apply);
        let old_json = r#"{"phase":"guncelle","from_version":"0.1.0","to_version":"0.2.0","started_at_unix":1,"had_uwf_enabled":true,"original_shell":"explorer.exe","woken_by_wol":false}"#;
        let parsed: ClientUpdateState = serde_json::from_str(old_json).unwrap();
        assert!(!parsed.hot_commit, "older update.json must stay on the unfreeze flow");
    }
}
