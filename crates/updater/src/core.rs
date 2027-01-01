// SPDX-License-Identifier: GPL-3.0-or-later
//! Platform-independent part of the updater: where files live, persisted settings, the
//! "what to do after a GitHub poll" decision and package verification. Everything touching
//! Win32 (service, pipe, WinHTTP, process start) is in `win.rs`.

use std::path::{Path, PathBuf};

use elab_update::github::{Channel, ReleaseChoice};
use elab_update::ipc::UpdaterState;
use elab_update::{Component, MAX_PACKAGE_BYTES, embedded_release_pubkey, verify_package_file};
use serde::{Deserialize, Serialize};

/// First poll this long after the service starts (lets the PC finish booting).
pub const FIRST_CHECK_DELAY_SECS: u64 = 30 * 60;
/// Then once a day.
pub const CHECK_INTERVAL_SECS: u64 = 24 * 60 * 60;
/// "Şimdi kontrol et" is throttled (unauthenticated GitHub API: 60 requests/hour per IP,
/// shared by every PC behind the school NAT).
pub const MIN_MANUAL_CHECK_GAP_SECS: i64 = 10;

/// Staging directory: `C:\Program Files\ELab\guncelleme\`. It lives under Program Files on
/// purpose: standard users cannot write there, so nobody can swap the verified Setup.exe
/// between verification and execution by the SYSTEM service (a `%ProgramData%` subfolder
/// would inherit `Users: create files`).
pub fn staging_dir(install_dir: &Path) -> PathBuf {
    install_dir.join("guncelleme")
}

pub fn staged_package_path(install_dir: &Path, version: &str) -> PathBuf {
    staging_dir(install_dir).join(elab_update::github::server_asset_name(version))
}

pub fn staged_setup_path(install_dir: &Path, version: &str) -> PathBuf {
    staging_dir(install_dir).join(format!("ELab-Setup-{version}.exe"))
}

pub fn runner_path(install_dir: &Path) -> PathBuf {
    staging_dir(install_dir).join("elab-updater-run.exe")
}

pub fn settings_path(install_dir: &Path) -> PathBuf {
    staging_dir(install_dir).join("ayarlar.json")
}

pub fn last_install_path(install_dir: &Path) -> PathBuf {
    staging_dir(install_dir).join("son-kurulum.json")
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct Settings {
    pub channel: Channel,
}

impl Settings {
    pub fn load(install_dir: &Path) -> Self {
        std::fs::read(settings_path(install_dir))
            .ok()
            .and_then(|b| serde_json::from_slice(&b).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, install_dir: &Path) -> Result<(), String> {
        write_atomic(&settings_path(install_dir), &serde_json::to_vec_pretty(self).map_err(|e| e.to_string())?)
    }
}

/// Written by the Setup runner, read by the service after the new version starts.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct LastInstall {
    pub version: String,
    pub exit_code: i32,
    pub finished_unix: i64,
}

impl LastInstall {
    pub fn load(install_dir: &Path) -> Option<Self> {
        let b = std::fs::read(last_install_path(install_dir)).ok()?;
        serde_json::from_slice(&b).ok()
    }

    /// Text for the version screen, judged against the version that is running now.
    pub fn describe(&self, running: &str) -> String {
        let when = chrono::DateTime::from_timestamp(self.finished_unix, 0)
            .map(|d| d.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M").to_string())
            .unwrap_or_default();
        if self.exit_code == 0 && self.version == running {
            format!("{} kuruldu ({when})", self.version)
        } else {
            format!("{} kurulamadı (çıkış kodu {}, {when}); {} çalışıyor", self.version, self.exit_code, running)
        }
    }
}

pub fn ensure_staging_dir(install_dir: &Path) -> Result<PathBuf, String> {
    let d = staging_dir(install_dir);
    std::fs::create_dir_all(&d).map_err(|e| format!("{} oluşturulamadı: {e}", d.display()))?;
    Ok(d)
}

pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), String> {
    let tmp = path.with_extension("tmp");
    std::fs::write(&tmp, bytes).map_err(|e| format!("{} yazılamadı: {e}", tmp.display()))?;
    std::fs::rename(&tmp, path).map_err(|e| format!("{} yazılamadı: {e}", path.display()))
}

/// Full check of a downloaded server package: format, component, may replace `running`,
/// SHA-256 and the embedded Ed25519 release key. Returns the Setup.exe payload.
pub fn verify_server_package(running: &str, bytes: &[u8]) -> Result<(String, Vec<u8>), String> {
    let key = embedded_release_pubkey().map_err(|e| e.to_string())?;
    let (manifest, payload) = verify_package_file(running, Component::Server, bytes, &key).map_err(|e| e.to_string())?;
    Ok((manifest.version, payload.to_vec()))
}

/// Upper bound for a download (container header + payload).
pub fn max_download_bytes() -> usize {
    MAX_PACKAGE_BYTES + elab_update::MAX_MANIFEST_BYTES + 64
}

/// Reads and re-verifies a staged package; anything that no longer verifies is deleted.
pub fn verified_staged_package(install_dir: &Path, running: &str, version: &str) -> Option<Vec<u8>> {
    let path = staged_package_path(install_dir, version);
    let meta = std::fs::metadata(&path).ok()?;
    if meta.len() as usize > max_download_bytes() {
        let _ = std::fs::remove_file(&path);
        return None;
    }
    let bytes = std::fs::read(&path).ok()?;
    match verify_server_package(running, &bytes) {
        Ok((v, _)) if v == version => Some(bytes),
        _ => {
            let _ = std::fs::remove_file(&path);
            None
        }
    }
}

/// Removes staged packages/installers other than `keep` (old versions, aborted downloads).
pub fn prune_staging(install_dir: &Path, keep: Option<&str>) {
    let Ok(rd) = std::fs::read_dir(staging_dir(install_dir)) else { return };
    let keep_pkg = keep.map(elab_update::github::server_asset_name);
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let is_pkg = name.starts_with("ELab-") && (name.ends_with(".epkg") || name.ends_with(".part") || name.ends_with(".exe"));
        if is_pkg && keep_pkg.as_deref() != Some(name.as_str()) {
            let _ = std::fs::remove_file(e.path());
        }
    }
}

/// What the worker does after reading the release list.
#[derive(Debug, PartialEq, Eq)]
pub enum Plan {
    /// Nothing to install on this channel.
    UpToDate,
    /// Already downloaded and verified.
    AlreadyStaged(ReleaseChoice),
    Download(ReleaseChoice),
}

pub fn plan_after_poll(choice: Option<ReleaseChoice>, staged_ok: impl Fn(&str) -> bool) -> Plan {
    match choice {
        None => Plan::UpToDate,
        Some(c) if staged_ok(&c.version) => Plan::AlreadyStaged(c),
        Some(c) => Plan::Download(c),
    }
}

/// State after a failed poll: a package that is already downloaded and verified stays installable
/// (it is verified once more before Setup runs), so a school without internet can still install it.
pub fn state_after_failed_check(ready_version: Option<&str>) -> UpdaterState {
    if ready_version.is_some() { UpdaterState::Ready } else { UpdaterState::Error }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn choice(v: &str) -> ReleaseChoice {
        ReleaseChoice {
            version: v.into(),
            prerelease: false,
            notes: String::new(),
            html_url: String::new(),
            published_at: String::new(),
            server_pkg_url: String::new(),
            server_pkg_size: 1,
        }
    }

    #[test]
    fn poll_plan_reuses_verified_staged_package() {
        assert_eq!(plan_after_poll(None, |_| true), Plan::UpToDate);
        assert_eq!(plan_after_poll(Some(choice("0.3.0")), |v| v == "0.3.0"), Plan::AlreadyStaged(choice("0.3.0")));
        assert_eq!(plan_after_poll(Some(choice("0.3.0")), |_| false), Plan::Download(choice("0.3.0")));
    }

    #[test]
    fn failed_poll_keeps_the_staged_package_installable() {
        assert_eq!(state_after_failed_check(Some("0.3.0")), UpdaterState::Ready);
        assert_eq!(state_after_failed_check(None), UpdaterState::Error);
    }

    #[test]
    fn last_install_text_detects_failed_setup() {
        let ok = LastInstall { version: "0.3.0".into(), exit_code: 0, finished_unix: 0 };
        assert!(ok.describe("0.3.0").contains("kuruldu"));
        assert!(ok.describe("0.2.0").contains("kurulamadı"));
        let bad = LastInstall { version: "0.3.0".into(), exit_code: 5, finished_unix: 0 };
        assert!(bad.describe("0.3.0").contains("kurulamadı"));
    }

    #[test]
    fn unsigned_or_garbage_package_never_verifies() {
        assert!(verify_server_package("0.1.0", b"EPKG001\nnot a package").is_err());
    }
}
