// SPDX-License-Identifier: GPL-3.0-or-later
//! Local protocol between the teacher app (`ELab.exe`, `elabctl` via REST) and the SYSTEM
//! updater service `ELabGuncelleyici` (plan.md §8.1). One JSON line in, one JSON line out over
//! `\\.\pipe\ELabGuncelleyici`. The command set is fixed: no path, URL or argument from the
//! caller ever reaches the service, so a local user can at most trigger the installation of a
//! package the service itself downloaded and verified.

use serde::{Deserialize, Serialize};

use crate::github::{Channel, ReleaseChoice};

pub const PIPE_NAME: &str = r"\\.\pipe\ELabGuncelleyici";
pub const SERVICE_NAME: &str = "ELabGuncelleyici";
pub const MAX_LINE_BYTES: usize = 64 * 1024;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum UpdaterRequest {
    Status,
    /// Poll GitHub now (otherwise 30 min after start, then every 24 h).
    Check,
    /// Install the staged, verified package now and let ELab restart.
    Install,
    SetChannel { channel: Channel },
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdaterState {
    #[default]
    Idle,
    Checking,
    Downloading,
    /// A newer version is downloaded, verified and waiting for "Yeniden başlat".
    Ready,
    Installing,
    Error,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct UpdaterStatus {
    /// Version of the running updater service (= installed ELab version).
    pub installed_version: String,
    pub channel: Channel,
    pub state: UpdaterState,
    /// Newest eligible release seen on GitHub (even while still downloading).
    pub available: Option<ReleaseChoice>,
    /// Version that is staged and verified (set in `Ready`).
    pub ready_version: Option<String>,
    pub download_percent: u8,
    pub last_check_unix: i64,
    pub last_error: String,
    /// `false` for builds without the embedded release key: the service never downloads.
    pub updates_enabled: bool,
    /// Result of the last installation attempt (`""` when none).
    pub last_install: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct UpdaterResponse {
    pub ok: bool,
    pub message: String,
    pub status: UpdaterStatus,
}

/// What a caller needs on the pipe: `FILE_GENERIC_READ | FILE_GENERIC_WRITE` *without*
/// `FILE_CREATE_PIPE_INSTANCE` (0x4), which plain `GENERIC_WRITE` includes. The service grants
/// interactive users exactly this mask, so no user process can pose as the updater.
pub const PIPE_CLIENT_ACCESS: u32 = 0x0012_019B;

fn open_pipe() -> std::io::Result<std::fs::File> {
    let mut opts = std::fs::OpenOptions::new();
    opts.read(true).write(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        opts.access_mode(PIPE_CLIENT_ACCESS);
    }
    opts.open(PIPE_NAME)
}

/// Sends one request to the updater service and returns its answer. Plain file I/O on the
/// pipe (no unsafe); retries briefly while the single pipe instance is busy.
pub fn call(req: &UpdaterRequest) -> Result<UpdaterResponse, String> {
    use std::io::{BufRead, BufReader, Write};
    let mut line = serde_json::to_string(req).map_err(|e| e.to_string())?;
    line.push('\n');
    let mut last_err = String::new();
    for _ in 0..10 {
        match open_pipe() {
            Ok(mut f) => {
                f.write_all(line.as_bytes()).map_err(|e| format!("güncelleyiciye yazılamadı: {e}"))?;
                f.flush().map_err(|e| format!("güncelleyiciye yazılamadı: {e}"))?;
                let mut reader = BufReader::new(std::io::Read::take(f, MAX_LINE_BYTES as u64));
                let mut out = String::new();
                reader.read_line(&mut out).map_err(|e| format!("güncelleyici yanıtı okunamadı: {e}"))?;
                return serde_json::from_str(out.trim()).map_err(|e| format!("güncelleyici yanıtı geçersiz: {e}"));
            }
            // ERROR_PIPE_BUSY (231): another client is being served; try again shortly.
            Err(e) if e.raw_os_error() == Some(231) => {
                last_err = e.to_string();
                std::thread::sleep(std::time::Duration::from_millis(200));
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Err("güncelleme servisi (ELabGuncelleyici) çalışmıyor".into());
            }
            Err(e) => return Err(format!("güncelleme servisine bağlanılamadı: {e}")),
        }
    }
    Err(format!("güncelleme servisi meşgul: {last_err}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_are_closed_set_and_reject_extra_commands() {
        let s = serde_json::to_string(&UpdaterRequest::SetChannel { channel: Channel::Beta }).unwrap();
        assert_eq!(s, r#"{"cmd":"set_channel","channel":"beta"}"#);
        assert!(serde_json::from_str::<UpdaterRequest>(r#"{"cmd":"run","path":"C:\\x.exe"}"#).is_err());
        assert_eq!(serde_json::from_str::<UpdaterRequest>(r#"{"cmd":"install"}"#).unwrap(), UpdaterRequest::Install);
    }

    #[test]
    fn status_tolerates_missing_fields_from_older_service() {
        let r: UpdaterResponse = serde_json::from_str(r#"{"ok":true,"status":{"state":"ready"}}"#).unwrap();
        assert_eq!(r.status.state, UpdaterState::Ready);
        assert_eq!(r.status.channel, Channel::Stable);
    }
}
