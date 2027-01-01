// SPDX-License-Identifier: GPL-3.0-or-later
//! Server-driven client update job (plan.md §8.1): one verified package in memory, per-PC
//! progress, dispatch over the existing mTLS session (`Update` command + 16 KB `UpdateData`
//! chunks on the bulk queue). The client re-verifies the signature itself; the server only
//! refuses to distribute anything that does not verify against the embedded release key.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use elab_proto::messages::ClientAction;
use elab_proto::{BULK_CHUNK_BYTES, Frame, FrameKind};
use elab_update::{
    Component, HostUpdateStatus, UPDATE_SAFETY_TIMEOUT_SECS, UpdateError, UpdateManifest, decode_package,
    should_follow, verify_signed_package,
};
use serde::Serialize;

use crate::transport::ClientTx;

/// A PC that has not connected this long after the job started is shown as unreachable
/// (plan.md §8.1: "3 dk içinde bağlanmayan PC'nin kartı ulaşılamadı olur").
pub const UPDATE_REACH_TIMEOUT_SECS: i64 = 3 * 60;
/// A PC still on the old version this long after the package was sent has rolled back
/// (client safety net is 10 min; allow two reboots on top).
pub const UPDATE_ROLLBACK_DETECT_SECS: i64 = UPDATE_SAFETY_TIMEOUT_SECS + 5 * 60;

#[derive(Clone, Debug, Serialize)]
pub struct HostUpdateEntry {
    pub status: HostUpdateStatus,
    /// `request_id` of the `Update` command, to match the client's `Result`.
    #[serde(skip)]
    pub request_id: Option<String>,
    /// The server powered this PC on via WoL; it is shut down again after a successful update.
    pub woken_by_wol: bool,
    pub message: String,
    pub since_unix: i64,
    /// Package bytes handed to the connection of this PC (shared with the transfer task).
    #[serde(skip)]
    pub sent_bytes: Arc<AtomicU64>,
}

impl HostUpdateEntry {
    /// Percent of the package sent; `None` when no transfer runs (also once it is complete).
    pub fn sending_percent(&self, package_bytes: usize) -> Option<u8> {
        let (sent, total) = (self.sent_bytes.load(Ordering::Relaxed), package_bytes as u64);
        (self.status == HostUpdateStatus::Gonderildi && sent < total)
            .then(|| (sent.saturating_mul(100) / total) as u8)
    }
}

/// The signed client package shipped inside `ELab-Setup.exe` (`{app}\elab-client.epkg`).
/// After the teacher app is updated it is pushed to every older PC automatically (plan.md §8.1).
#[derive(Clone)]
pub struct BundledClientPackage {
    pub manifest: UpdateManifest,
    pub payload: Arc<Vec<u8>>,
}

/// File name next to `ELab.exe`; only this fixed path is ever read (no user-supplied path).
pub const BUNDLED_CLIENT_FILE: &str = "elab-client.epkg";

/// Loads and verifies the bundled client package. It must be signed with the embedded release
/// key and carry exactly this server's version: a leftover package from another release is
/// ignored rather than distributed. `Ok(None)` = no package (local build / old install).
pub fn load_bundled_client_package(dir: &std::path::Path) -> Result<Option<BundledClientPackage>, String> {
    use std::io::Read;
    let path = dir.join(BUNDLED_CLIENT_FILE);
    let file = match std::fs::File::open(&path) {
        Ok(f) => f,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{} okunamadı: {e}", path.display())),
    };
    let cap = (elab_update::MAX_PACKAGE_BYTES + elab_update::MAX_MANIFEST_BYTES + 64) as u64;
    let mut bytes = Vec::new();
    file.take(cap + 1).read_to_end(&mut bytes).map_err(|e| format!("{} okunamadı: {e}", path.display()))?;
    if bytes.len() as u64 > cap {
        return Err("istemci paketi boyut sınırını aşıyor".into());
    }
    let pubkey = elab_update::embedded_release_pubkey().map_err(|e| e.to_string())?;
    let (manifest, payload) = verify_client_package(&bytes, &pubkey).map_err(|e| format!("istemci paketi reddedildi: {e}"))?;
    let own = env!("CARGO_PKG_VERSION");
    if manifest.version != own {
        return Err(format!("istemci paketi {} sürümünde, ELab {own}: dağıtılmıyor", manifest.version));
    }
    Ok(Some(BundledClientPackage { manifest, payload: Arc::new(payload) }))
}

pub struct ClientUpdateJob {
    pub job_id: String,
    pub manifest: UpdateManifest,
    pub payload: Arc<Vec<u8>>,
    pub started_at_unix: i64,
    pub hosts: BTreeMap<String, HostUpdateEntry>,
}

#[derive(Serialize)]
pub struct UpdateJobView {
    pub job_id: String,
    pub version: String,
    pub sha256_hex: String,
    pub package_bytes: usize,
    pub started_at_unix: i64,
    pub hosts: BTreeMap<String, HostUpdateEntry>,
}

/// Parses and verifies a client `.epkg`. Signature, hash and component are checked here; the
/// version floor is the oldest version that can still be targeted (`0.0.0`), because the
/// per-PC no-downgrade check is done by `needs_update` here and again by every client.
pub fn verify_client_package(bytes: &[u8], pubkey: &[u8; 32]) -> Result<(UpdateManifest, Vec<u8>), UpdateError> {
    let (manifest, payload) = decode_package(bytes)?;
    verify_signed_package("0.0.0", Component::Client, &manifest, payload, pubkey)?;
    Ok((manifest, payload.to_vec()))
}

impl ClientUpdateJob {
    pub fn new(job_id: String, manifest: UpdateManifest, payload: Vec<u8>, now_unix: i64) -> Self {
        Self::from_shared(job_id, manifest, Arc::new(payload), now_unix)
    }

    pub fn from_shared(job_id: String, manifest: UpdateManifest, payload: Arc<Vec<u8>>, now_unix: i64) -> Self {
        Self { job_id, manifest, payload, started_at_unix: now_unix, hosts: BTreeMap::new() }
    }

    /// Auto-dispatch of the bundled package: a PC that has to follow it (see `should_follow`) joins the
    /// open job for that version (or starts one). Returns `true` when a new job was created.
    pub fn enroll_auto(
        slot: &mut Option<ClientUpdateJob>,
        pkg: &BundledClientPackage,
        host_id: &str,
        installed_version: &str,
        now_unix: i64,
    ) -> bool {
        if !should_follow(installed_version, &pkg.manifest.version) {
            return false;
        }
        match slot {
            Some(job) if job.manifest.version == pkg.manifest.version => {
                // A PC that errored or rolled back is not retried in a loop on every reconnect;
                // the teacher retries from the version screen (new job).
                job.add_target(host_id, false, now_unix);
                false
            }
            Some(_) => false,
            None => {
                let mut job = ClientUpdateJob::from_shared(
                    format!("auto-{}", pkg.manifest.version),
                    pkg.manifest.clone(),
                    pkg.payload.clone(),
                    now_unix,
                );
                job.add_target(host_id, false, now_unix);
                *slot = Some(job);
                true
            }
        }
    }

    pub fn version(&self) -> &str {
        &self.manifest.version
    }

    pub fn needs_update(&self, installed_version: &str) -> bool {
        should_follow(installed_version, self.version())
    }

    pub fn add_target(&mut self, host_id: &str, woken_by_wol: bool, now_unix: i64) {
        self.hosts.entry(host_id.to_owned()).or_insert(HostUpdateEntry {
            status: HostUpdateStatus::Bekliyor,
            request_id: None,
            woken_by_wol,
            message: String::new(),
            since_unix: now_unix,
            sent_bytes: Arc::default(),
        });
    }

    fn set(&mut self, host_id: &str, status: HostUpdateStatus, message: &str, now_unix: i64) {
        if let Some(e) = self.hosts.get_mut(host_id) {
            e.status = status;
            e.message = message.to_owned();
            e.since_unix = now_unix;
        }
    }

    /// Decides what to do when a targeted PC (re)connects with `installed_version`.
    pub fn on_hello(&mut self, host_id: &str, installed_version: &str, now_unix: i64) -> HelloDecision {
        let Some(entry) = self.hosts.get(host_id) else {
            return HelloDecision::NotTargeted;
        };
        if !self.needs_update(installed_version) {
            if entry.status == HostUpdateStatus::Guncel {
                return HelloDecision::Wait; // Known already, this is only a reconnect.
            }
            let shutdown = entry.woken_by_wol;
            self.set(host_id, HostUpdateStatus::Guncel, "", now_unix);
            return if shutdown { HelloDecision::DoneShutdown } else { HelloDecision::Done };
        }
        match entry.status {
            HostUpdateStatus::Bekliyor | HostUpdateStatus::Ulasilamadi => {
                // Claim the PC now: a quick reconnect before the transfer task marks it sent
                // must not start a second transfer of the same package.
                self.set(host_id, HostUpdateStatus::Gonderildi, "gönderiliyor", now_unix);
                if let Some(e) = self.hosts.get_mut(host_id) {
                    e.request_id = None;
                }
                HelloDecision::Send
            }
            // Mid-flow reconnect (UWF off → reboot) is expected; only a long stall is a rollback.
            HostUpdateStatus::Gonderildi
                if now_unix.saturating_sub(entry.since_unix) >= UPDATE_ROLLBACK_DETECT_SECS =>
            {
                self.set(host_id, HostUpdateStatus::GeriAlindi, "eski sürümle geri döndü", now_unix);
                HelloDecision::Wait
            }
            _ => HelloDecision::Wait,
        }
    }

    /// The transfer starts now; returns its byte counter.
    pub fn mark_sent(&mut self, host_id: &str, request_id: String, now_unix: i64) -> Arc<AtomicU64> {
        self.set(host_id, HostUpdateStatus::Gonderildi, "", now_unix);
        let sent = Arc::<AtomicU64>::default();
        if let Some(e) = self.hosts.get_mut(host_id) {
            e.request_id = Some(request_id);
            e.sent_bytes = sent.clone();
        }
        sent
    }

    pub fn mark_error(&mut self, host_id: &str, message: &str, now_unix: i64) {
        self.set(host_id, HostUpdateStatus::Hata, message, now_unix);
    }

    /// Transport failure (session closed mid-transfer). The client discards a partial package,
    /// so the PC goes back to "bekliyor" and is sent the package again on its next `Hello`.
    /// Errors the client itself reports (signature, version, disk) stay `Hata` (`on_result`).
    /// Returns `true` only if the host was actually reverted from `Gonderildi(request_id)` to `Bekliyor`.
    pub fn mark_retry(&mut self, host_id: &str, request_id: &str, message: &str, now_unix: i64) -> bool {
        let should_retry = self.hosts.get(host_id).is_some_and(|e| {
            e.status == HostUpdateStatus::Gonderildi && e.request_id.as_deref() == Some(request_id)
        });
        if !should_retry {
            return false;
        }
        self.set(host_id, HostUpdateStatus::Bekliyor, message, now_unix);
        if let Some(e) = self.hosts.get_mut(host_id) {
            e.request_id = None;
        }
        true
    }

    /// Applies the client's `Result` for our `Update` command. Returns `true` if it matched.
    pub fn on_result(&mut self, host_id: &str, request_id: &str, ok: bool, message: &str, now_unix: i64) -> bool {
        let matches = self
            .hosts
            .get(host_id)
            .and_then(|e| e.request_id.as_deref())
            .is_some_and(|r| r == request_id);
        if matches && !ok {
            self.mark_error(host_id, message, now_unix);
        }
        matches
    }

    /// Snapshot for REST/UI, with time-based states (unreachable) folded in.
    pub fn view(&self, now_unix: i64) -> UpdateJobView {
        let mut hosts = self.hosts.clone();
        for e in hosts.values_mut() {
            // `since_unix` is the job start for untouched PCs and the failure time after a retry.
            let age = now_unix.saturating_sub(e.since_unix);
            if e.status == HostUpdateStatus::Bekliyor && age >= UPDATE_REACH_TIMEOUT_SECS {
                e.status = HostUpdateStatus::Ulasilamadi;
            }
            // A PC whose update failed before its service was stopped stays connected and never
            // sends a new `Hello`, so `on_hello`'s rollback detection would never run for it.
            if e.status == HostUpdateStatus::Gonderildi && age >= UPDATE_ROLLBACK_DETECT_SECS {
                e.status = HostUpdateStatus::GeriAlindi;
                e.message = "zaman aşımı: yeni sürümle bağlanmadı".into();
            }
        }
        UpdateJobView {
            job_id: self.job_id.clone(),
            version: self.manifest.version.clone(),
            sha256_hex: self.manifest.sha256_hex.clone(),
            package_bytes: self.payload.len(),
            started_at_unix: self.started_at_unix,
            hosts,
        }
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum HelloDecision {
    NotTargeted,
    Send,
    Wait,
    Done,
    /// Updated and was originally off: power it down again (plan.md §8.1 step 8).
    DoneShutdown,
}

/// Queues the `Update` command on the control channel with `request_id`, which the caller has
/// already recorded via `mark_sent` so even an immediate client `Result` matches.
pub async fn send_update_command(
    tx: &ClientTx,
    request_id: String,
    manifest: &UpdateManifest,
    total_bytes: usize,
    woken_by_wol: bool,
) -> Result<String, String> {
    tx.send_action_with_id(request_id, ClientAction::Update {
        version: manifest.version.clone(),
        sha256: manifest.sha256_hex.clone(),
        signature: manifest.sig_hex.clone(),
        total_bytes: total_bytes as u64,
        woken_by_wol,
        requires_unfreeze: manifest.requires_unfreeze,
    })
    .await
}

/// Streams the package in 16 KB `UpdateData` chunks on the bulk queue (lock/message keep
/// priority). Must run without holding the sessions lock: it waits on network back-pressure.
pub async fn send_update_payload(
    tx: &ClientTx,
    request_id: &str,
    payload: &[u8],
    sent: &AtomicU64,
) -> Result<(), String> {
    for (i, chunk) in payload.chunks(BULK_CHUNK_BYTES).enumerate() {
        let frame = Frame {
            kind: FrameKind::UpdateData,
            header_json: serde_json::json!({
                "request_id": request_id,
                "offset": (i * BULK_CHUNK_BYTES) as u64,
            })
            .to_string(),
            payload: chunk.to_vec(),
        };
        tx.bulk.send(frame).await.map_err(|_| "istemci bağlantısı kapalı".to_owned())?;
        sent.fetch_add(chunk.len() as u64, Ordering::Relaxed);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn job() -> ClientUpdateJob {
        let manifest = UpdateManifest {
            component: Component::Client,
            version: "0.2.0".into(),
            sha256_hex: "00".into(),
            sig_hex: "00".into(),
            requires_unfreeze: false,
        };
        let mut j = ClientUpdateJob::new("j1".into(), manifest, vec![1, 2, 3], 1000);
        j.add_target("PC-01", false, 1000);
        j.add_target("PC-02", true, 1000);
        j
    }

    #[test]
    fn hello_drives_send_wait_done_and_rollback_detection() {
        let mut j = job();
        assert_eq!(j.on_hello("PC-99", "0.1.0", 1001), HelloDecision::NotTargeted);
        assert_eq!(j.on_hello("PC-01", "0.1.0", 1001), HelloDecision::Send);
        // A second Hello before the transfer task marked it sent must not send twice.
        assert_eq!(j.on_hello("PC-01", "0.1.0", 1001), HelloDecision::Wait);
        j.mark_sent("PC-01", "r1".into(), 1001);
        // Reboot mid-flow: still old version, not yet a rollback.
        assert_eq!(j.on_hello("PC-01", "0.1.0", 1100), HelloDecision::Wait);
        assert_eq!(j.hosts["PC-01"].status, HostUpdateStatus::Gonderildi);
        assert_eq!(j.on_hello("PC-01", "0.1.0", 1001 + UPDATE_ROLLBACK_DETECT_SECS), HelloDecision::Wait);
        assert_eq!(j.hosts["PC-01"].status, HostUpdateStatus::GeriAlindi);
        // WoL-woken PC is shut down once, after it reports the new version.
        assert_eq!(j.on_hello("PC-02", "0.2.0", 1200), HelloDecision::DoneShutdown);
        assert_eq!(j.on_hello("PC-02", "0.2.0", 1300), HelloDecision::Wait);
        // Success is told (and audited) once, not on every later reconnect.
        assert_eq!(j.on_hello("PC-01", "0.2.0", 5000), HelloDecision::Done);
        assert_eq!(j.on_hello("PC-01", "0.2.0", 5100), HelloDecision::Wait);
    }

    #[test]
    fn bundled_package_auto_enrolls_only_older_pcs_into_one_job() {
        let pkg = BundledClientPackage { manifest: job().manifest.clone(), payload: Arc::new(vec![1]) };
        let mut slot = None;
        assert!(!ClientUpdateJob::enroll_auto(&mut slot, &pkg, "PC-01", "0.2.0", 10));
        assert!(slot.is_none());
        assert!(ClientUpdateJob::enroll_auto(&mut slot, &pkg, "PC-01", "0.1.0", 10));
        assert!(!ClientUpdateJob::enroll_auto(&mut slot, &pkg, "PC-02", "0.1.5", 11));
        let j = slot.as_ref().unwrap();
        assert_eq!(j.hosts.len(), 2);
        assert_eq!(j.job_id, "auto-0.2.0");
    }

    #[test]
    fn pcs_with_a_test_release_follow_the_server_back_to_stable() {
        let pkg = BundledClientPackage { manifest: job().manifest.clone(), payload: Arc::new(vec![1]) };
        let mut slot = None;
        assert!(ClientUpdateJob::enroll_auto(&mut slot, &pkg, "PC-01", "0.3.0-beta.1", 10));
        ClientUpdateJob::enroll_auto(&mut slot, &pkg, "PC-02", "0.3.0", 10);
        let j = slot.as_mut().unwrap();
        assert!(!j.hosts.contains_key("PC-02"), "a newer stable PC is left alone");
        assert_eq!(j.on_hello("PC-01", "0.3.0-beta.1", 11), HelloDecision::Send);
        assert_eq!(j.on_hello("PC-01", "0.2.0", 12), HelloDecision::Done);
        assert_eq!(j.on_hello("PC-01", "0.2.0", 13), HelloDecision::Wait);
    }

    #[test]
    fn result_errors_only_apply_to_our_request_and_unreachable_is_time_based() {
        let mut j = job();
        j.mark_sent("PC-01", "r1".into(), 1001);
        assert!(!j.on_result("PC-01", "other", false, "x", 1002));
        assert_eq!(j.hosts["PC-01"].status, HostUpdateStatus::Gonderildi);
        assert!(j.on_result("PC-01", "r1", false, "imza geçersiz", 1003));
        assert_eq!(j.hosts["PC-01"].status, HostUpdateStatus::Hata);
        assert_eq!(j.view(1000 + UPDATE_REACH_TIMEOUT_SECS).hosts["PC-02"].status, HostUpdateStatus::Ulasilamadi);
    }

    #[test]
    fn transfer_percent_is_shown_only_while_sending() {
        let mut j = job();
        assert_eq!(j.hosts["PC-01"].sending_percent(200), None);
        let sent = j.mark_sent("PC-01", "r1".into(), 1001);
        assert_eq!(j.hosts["PC-01"].sending_percent(200), Some(0));
        sent.store(84, Ordering::Relaxed);
        assert_eq!(j.view(1002).hosts["PC-01"].sending_percent(200), Some(42));
        sent.store(200, Ordering::Relaxed);
        assert_eq!(j.hosts["PC-01"].sending_percent(200), None);
        // A repeated transfer starts from zero.
        j.mark_sent("PC-01", "r2".into(), 1010);
        assert_eq!(j.hosts["PC-01"].sending_percent(200), Some(0));
    }

    #[test]
    fn sent_pc_that_never_reconnects_is_shown_as_rolled_back() {
        let mut j = job();
        j.mark_sent("PC-01", "r1".into(), 1001);
        assert_eq!(j.view(1001 + UPDATE_ROLLBACK_DETECT_SECS - 1).hosts["PC-01"].status, HostUpdateStatus::Gonderildi);
        assert_eq!(j.view(1001 + UPDATE_ROLLBACK_DETECT_SECS).hosts["PC-01"].status, HostUpdateStatus::GeriAlindi);
    }

    #[test]
    fn interrupted_transfer_is_retried_but_client_errors_are_not() {
        let mut j = job();
        assert_eq!(j.on_hello("PC-01", "0.1.0", 1001), HelloDecision::Send);
        j.mark_sent("PC-01", "r1".into(), 1001);
        j.mark_retry("PC-01", "r1", "istemci bağlantısı kapalı", 1010);
        assert_eq!(j.hosts["PC-01"].status, HostUpdateStatus::Bekliyor);
        assert!(!j.on_result("PC-01", "r1", false, "geç gelen sonuç", 1011));
        assert_eq!(j.on_hello("PC-01", "0.1.0", 1020), HelloDecision::Send);
        j.mark_sent("PC-01", "r2".into(), 1020);
        assert!(j.on_result("PC-01", "r2", false, "imza hatası", 1021));
        j.mark_retry("PC-01", "r2", "geç gelen kopma", 1022);
        assert_eq!(j.hosts["PC-01"].status, HostUpdateStatus::Hata);
        j.mark_sent("PC-01", "r2".into(), 1020);
        assert!(j.on_result("PC-01", "r2", false, "imza geçersiz", 1030));
        assert_eq!(j.on_hello("PC-01", "0.1.0", 1040), HelloDecision::Wait);
        assert_eq!(j.hosts["PC-01"].status, HostUpdateStatus::Hata);
    }
}
