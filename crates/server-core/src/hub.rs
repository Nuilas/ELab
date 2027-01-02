// SPDX-License-Identifier: GPL-3.0-or-later
//! Central `ServerHub`: hosts, target resolution, persistent alerts, blocked sites,
//! room layout, enrollment, MCP approvals, and encrypted `.lkb` backup export/import.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet};

use chrono::Utc;
use elab_pki::{
    ClientCertRegistry, EnrollCodeManager, LabCa,
};
use elab_proto::messages::{CanaryStatus, ClientAction, FreezeSummary};
use elab_proto::validate::{validate_domain, ValidationError};
use elab_proto::PROTOCOL_VERSION;
use serde::{Deserialize, Serialize};

use crate::approval::ApprovalQueue;
use crate::audit::AuditLog;
use crate::files::ActiveCollectJob;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AlertKind {
    FreezeDisabled,
    CanaryFail,
    UsbTamper,
    InternetTamper,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct AlertRecord {
    pub host_id: String,
    pub kind: AlertKind,
    pub first_detected: String,
    pub unprotected_boots: u32,
    pub detail: String,
    /// Freeze/canary alerts cannot be dismissed until UWF + canary recover.
    pub sticky: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct LastCommandResult {
    pub request_id: String,
    pub action: String,
    pub ok: bool,
    pub message: String,
    pub at_unix: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct HostRecord {
    pub id: String,
    pub alias: String,
    pub hostname: String,
    pub account_name: String,
    pub room: String,
    pub os_version: String,
    pub os_edition: String,
    pub is_win10: bool,
    pub online: bool,
    pub locked: bool,
    pub mac: String,
    pub ip: String,
    #[serde(default)]
    pub netmask: String,
    pub fg_app: String,
    pub freeze: FreezeSummary,
    pub folder_used_mb: u32,
    pub folder_total_mb: u32,
    pub usb_blocked: bool,
    pub internet_blocked: bool,
    pub sites_enabled: bool,
    pub sites_applied_version: u64,
    pub service_ram_mb: f32,
    pub helper_ram_mb: f32,
    pub cpu_percent: f32,
    pub cert_serial: String,
    /// SHA-256 of the enrolled client certificate (mTLS identity key, not secret).
    #[serde(default)]
    pub cert_sha256: String,
    /// Installed ELab client version from the last `Hello` (display + update targeting).
    #[serde(default)]
    pub app_version: String,
    /// Outcome of the most recent non-update command executed on this student PC (AGENTS §5.6).
    #[serde(default)]
    pub last_result: Option<LastCommandResult>,
    /// When the PC was last connected (Unix seconds); 0 = never.
    #[serde(default)]
    pub last_seen_unix: i64,
    /// What the teacher wants of the sound: `Some(true)` is off, also after the PC was away.
    /// `None` until the teacher or the PC said something since this program started.
    #[serde(skip)]
    pub muted: Option<bool>,
    /// What the student typed as their name on this logon, `""` = nothing. Only for the teacher's
    /// screen: never stored, never given to REST/MCP, and no command is aimed by it.
    #[serde(skip)]
    pub student_name: String,
}

impl HostRecord {
    /// Where to send the Wake-on-LAN packet; `None` while the PC has not told a usable MAC.
    pub fn wol_target(&self) -> Option<crate::wol::WolTarget> {
        let mac = crate::wol::parse_mac(&self.mac).ok()?;
        Some((mac, self.ip.parse().ok()))
    }

    /// Optional IPv4 subnet mask learned from the client's `Hello` (for directed WoL broadcast).
    pub fn wol_netmask(&self) -> Option<std::net::Ipv4Addr> {
        self.netmask.parse().ok()
    }

    /// Offline placeholder created at enrollment time, before the first `Hello`.
    pub fn enrolled(id: &str, hostname: &str, cert_serial: &str, cert_sha256: &str) -> Self {
        Self {
            id: id.to_owned(),
            alias: String::new(),
            hostname: hostname.to_owned(),
            account_name: String::new(),
            room: String::new(),
            os_version: String::new(),
            os_edition: String::new(),
            is_win10: false,
            online: false,
            locked: false,
            mac: String::new(),
            ip: String::new(),
            netmask: String::new(),
            fg_app: String::new(),
            freeze: FreezeSummary::default(),
            folder_used_mb: 0,
            folder_total_mb: 0,
            usb_blocked: false,
            internet_blocked: false,
            sites_enabled: false,
            sites_applied_version: 0,
            service_ram_mb: 0.0,
            helper_ram_mb: 0.0,
            cpu_percent: 0.0,
            cert_serial: cert_serial.to_owned(),
            cert_sha256: cert_sha256.to_owned(),
            app_version: String::new(),
            last_result: None,
            last_seen_unix: 0,
            muted: None,
            student_name: String::new(),
        }
    }
}

/// Upper bound for the in-memory alert list (oldest non-sticky alerts are dropped first).
pub const MAX_ALERTS: usize = 500;

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct LayoutPosition {
    pub x: f32,
    pub y: f32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct TargetSelector {
    #[serde(default)]
    pub all: bool,
    pub room: Option<String>,
    #[serde(default)]
    pub ids: Vec<String>,
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum HubError {
    #[error("hedef belirtilmedi: --all, --room veya --host gerekli")]
    EmptyTarget,
    #[error("bilinmeyen ya da birden çok bilgisayara uyan ad: {0}")]
    UnknownHost(String),
    #[error("doğrulama hatası: {0}")]
    Validation(#[from] ValidationError),
    #[error("yedekleme hatası: {0}")]
    Backup(String),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct BackupPayload {
    lab_name: String,
    ca_cert_pem: String,
    ca_key_pem: String,
    hosts: BTreeMap<String, HostRecord>,
    layout: BTreeMap<String, LayoutPosition>,
    blocked_sites: Vec<String>,
    sites_version: u64,
    emergency_hotkey: String,
    emergency_hash: String,
    unlock_on_disconnect: bool,
    #[serde(default)]
    client_secrets: BTreeMap<String, String>,
}

/// Name of a lab that nobody has named yet.
pub const DEFAULT_LAB_NAME: &str = "BT Lab 1";

pub struct ServerHub {
    pub lab_name: String,
    pub ca_sha256: String,
    pub ca_cert_pem: String,
    pub ca_key_pem: String,
    pub admin_token: String,
    pub mcp_token: String,
    pub mcp_enabled: bool,
    pub mcp_bind: String,
    pub mcp_port: u16,
    pub mcp_screenshot_enabled: bool,
    pub mcp_exec_enabled: bool,
    pub emergency_hotkey: String,
    pub emergency_hash: String,
    pub unlock_on_disconnect: bool,
    pub broadcast_fps: u32,
    pub broadcast_mode: crate::broadcast::BroadcastMode,
    pub hosts: BTreeMap<String, HostRecord>,
    pub layout: BTreeMap<String, LayoutPosition>,
    pub alerts: Vec<AlertRecord>,
    pub blocked_sites: Vec<String>,
    pub sites_version: u64,
    pub enroll: EnrollCodeManager,
    pub certs: ClientCertRegistry,
    pub approvals: ApprovalQueue,
    pub audit: AuditLog,
    pub active_collect: Option<ActiveCollectJob>,
    pub broadcast_active: bool,
    /// Per-host secret derived from the enrollment SPAKE2 key (host_id -> hex). Used only to
    /// compute 10-minute offline uninstall codes; never exposed through REST/MCP.
    pub client_secrets: BTreeMap<String, String>,
    /// Newest version whose release notes the teacher has closed. A new installation has
    /// nothing to announce; empty = updated from a version that did not record it.
    pub notes_seen_version: String,
    pub prefs: crate::lesson::TeacherPrefs,
}

impl ServerHub {
    pub fn new(lab_name: impl Into<String>, admin_token: impl Into<String>, mcp_token: impl Into<String>) -> Self {
        let lab_name = lab_name.into();
        let ca = LabCa::generate(&lab_name).expect("generate ECDSA P-256 CA");
        Self {
            lab_name,
            ca_sha256: ca.sha256_hex,
            ca_cert_pem: ca.cert_pem,
            ca_key_pem: ca.key_pem,
            admin_token: admin_token.into(),
            mcp_token: mcp_token.into(),
            mcp_enabled: false,
            mcp_bind: "127.0.0.1".into(),
            mcp_port: 7081,
            mcp_screenshot_enabled: true,
            mcp_exec_enabled: false,
            emergency_hotkey: "Ctrl+Shift+F7".into(),
            emergency_hash: String::new(),
            unlock_on_disconnect: true,
            broadcast_fps: 30,
            broadcast_mode: crate::broadcast::BroadcastMode::Auto,
            hosts: BTreeMap::new(),
            layout: BTreeMap::new(),
            alerts: Vec::new(),
            blocked_sites: Vec::new(),
            sites_version: 1,
            enroll: EnrollCodeManager::new(),
            certs: ClientCertRegistry::default(),
            approvals: ApprovalQueue::default(),
            audit: AuditLog::default(),
            active_collect: None,
            broadcast_active: false,
            client_secrets: BTreeMap::new(),
            notes_seen_version: env!("CARGO_PKG_VERSION").into(),
            prefs: crate::lesson::TeacherPrefs::default(),
        }
    }

    /// Versions that did not ask for the name left no mark: a lab with PCs or with another name
    /// than the default is not asked again.
    pub fn lab_is_named(&self) -> bool {
        self.prefs.lab_named || !self.hosts.is_empty() || self.lab_name != DEFAULT_LAB_NAME
    }

    /// Adds an alert, keeping the list bounded (`MAX_ALERTS`).
    pub fn push_alert(&mut self, alert: AlertRecord) {
        if self.alerts.len() >= MAX_ALERTS {
            if let Some(pos) = self.alerts.iter().position(|a| !a.sticky) {
                self.alerts.remove(pos);
            } else {
                self.alerts.remove(0);
            }
        }
        self.alerts.push(alert);
    }

    /// Rebuilds the mTLS fingerprint -> host_id table from the persisted host records.
    fn rebuild_cert_registry(&mut self) {
        self.certs = ClientCertRegistry::default();
        for h in self.hosts.values() {
            self.certs.register(h.id.clone(), h.cert_sha256.clone());
        }
    }

    pub fn protocol_version(&self) -> u16 {
        PROTOCOL_VERSION
    }

    pub fn upsert_host(&mut self, host: HostRecord) {
        self.certs.register(host.id.clone(), host.cert_sha256.clone());
        self.hosts.insert(host.id.clone(), host);
    }

    /// Records the client-reported outcome of a non-update command (AGENTS §5.6).
    /// Sanitizes display fields (OWASP A03) and logs `cmd.result_error` in the audit trail on error.
    pub fn record_command_result(
        &mut self,
        host_id: &str,
        request_id: &str,
        action: &str,
        ok: bool,
        raw_message: &str,
        at_unix: i64,
    ) {
        let clean_req = elab_proto::sanitize_display_text(request_id, 64);
        let clean_action = elab_proto::sanitize_display_text(action, 32);
        let max_msg = if clean_action == "exec" { 3500 } else { 200 };
        let clean_msg = elab_proto::sanitize_display_text(raw_message, max_msg);
        if let Some(host) = self.hosts.get_mut(host_id) {
            host.last_result = Some(LastCommandResult {
                request_id: clean_req,
                action: clean_action.clone(),
                ok,
                message: clean_msg.clone(),
                at_unix,
            });
        }
        if !ok {
            let detail = if clean_msg.is_empty() {
                clean_action
            } else {
                format!("{clean_action}: {clean_msg}")
            };
            self.audit.record(host_id, "cmd.result_error", vec![host_id.to_owned()], detail);
        }
    }

    /// Resolves a CLI/MCP host reference: the id, then the teacher's alias, then the hostname. A
    /// name of several PCs is refused: hostnames are reported by the PCs themselves, so one could
    /// otherwise draw commands meant for another (OWASP A01).
    fn find_host_id(&self, reference: &str) -> Option<String> {
        if self.hosts.contains_key(reference) {
            return Some(reference.to_owned());
        }
        let names: [fn(&HostRecord) -> &str; 3] =
            [|h| h.id.as_str(), |h| h.alias.as_str(), |h| h.hostname.as_str()];
        for name in names {
            let mut hits =
                self.hosts.values().filter(|h| !name(h).is_empty() && name(h).eq_ignore_ascii_case(reference));
            if let Some(hit) = hits.next() {
                return hits.next().is_none().then(|| hit.id.clone());
            }
        }
        None
    }

    /// Resolves targets strictly: empty target selection is ALWAYS rejected (plan.md §9.1).
    pub fn resolve_targets(&self, sel: &TargetSelector) -> Result<Vec<String>, HubError> {
        if !sel.all && sel.room.is_none() && sel.ids.is_empty() {
            return Err(HubError::EmptyTarget);
        }
        if sel.all {
            return Ok(self.hosts.keys().cloned().collect());
        }
        let mut out = HashSet::new();
        if let Some(room) = &sel.room {
            for (id, h) in &self.hosts {
                if h.room.eq_ignore_ascii_case(room) {
                    out.insert(id.clone());
                }
            }
        }
        for reference in &sel.ids {
            let id = self.find_host_id(reference).ok_or_else(|| HubError::UnknownHost(reference.clone()))?;
            out.insert(id);
        }
        let mut list: Vec<String> = out.into_iter().collect();
        list.sort();
        Ok(list)
    }

    /// Records or clears sticky unauthorized freeze-disable alerts (plan.md §13).
    pub fn update_freeze_state(&mut self, host_id: &str, summary: FreezeSummary) {
        let is_tamper = summary.supported && summary.uwf_enabled && (!summary.authorized && (!summary.current_enabled || !summary.next_enabled));
        let canary_fail = summary.supported && summary.uwf_enabled && summary.canary == CanaryStatus::Fail;

        if let Some(h) = self.hosts.get_mut(host_id) {
            h.freeze = summary.clone();
        }

        if is_tamper {
            if !self.alerts.iter().any(|a| a.host_id == host_id && a.kind == AlertKind::FreezeDisabled) {
                self.push_alert(AlertRecord {
                    host_id: host_id.to_owned(),
                    kind: AlertKind::FreezeDisabled,
                    first_detected: Utc::now().to_rfc3339(),
                    unprotected_boots: u32::from(!summary.current_enabled),
                    detail: "Dondurma izinsiz kapatıldı".into(),
                    sticky: true,
                });
            }
        } else if summary.current_enabled && summary.next_enabled && summary.canary == CanaryStatus::Ok {
            self.alerts.retain(|a| !(a.host_id == host_id && matches!(a.kind, AlertKind::FreezeDisabled | AlertKind::CanaryFail)));
        }

        if canary_fail && !self.alerts.iter().any(|a| a.host_id == host_id && a.kind == AlertKind::CanaryFail) {
            self.push_alert(AlertRecord {
                host_id: host_id.to_owned(),
                kind: AlertKind::CanaryFail,
                first_detected: Utc::now().to_rfc3339(),
                unprotected_boots: 1,
                detail: "Kanarya doğrulaması başarısız — UWF değişiklikleri geri almadı".into(),
                sticky: true,
            });
        }
    }

    /// Applies an already-computed Argon2id PHC hash. Hashing runs off the async worker in
    /// `rest::update_emergency_settings` (plaintext never stored or sent — plan.md §6, OWASP A02/A07).
    pub fn apply_emergency_hash(&mut self, actor: &str, hash: String, hotkey: Option<&str>) {
        self.emergency_hash = hash;
        if let Some(hk) = hotkey {
            let clean = elab_proto::sanitize_display_text(hk, 32);
            if !clean.is_empty() {
                self.emergency_hotkey = clean;
            }
        }
        self.audit
            .record(actor, "settings.emergency_password", vec![], "argon2id-updated");
    }

    /// Builds the authoritative `ClientAction::Config` snapshot for a connected student PC.
    /// All behavior settings live on the teacher server and are pushed on every `Hello` (plan.md §6).
    pub fn build_client_config_action(&self, host_id: &str) -> ClientAction {
        let host = self.hosts.get(host_id);
        ClientAction::Config {
            emergency_hotkey: self.emergency_hotkey.clone(),
            emergency_hash: self.emergency_hash.clone(),
            unlock_on_disconnect: self.unlock_on_disconnect,
            usb_blocked: host.is_some_and(|h| h.usb_blocked),
            internet_blocked: host.is_some_and(|h| h.internet_blocked),
            sites_enabled: host.is_some_and(|h| h.sites_enabled),
            sites_version: self.sites_version,
        }
    }

    /// Full blocked-sites list for a (re)connecting PC with site blocking on. `Config` carries only
    /// the flag and version, so without this a PC that was offline while the list changed keeps
    /// enforcing its old list forever. `SitesSet` is idempotent on the client.
    pub fn build_client_sites_action(&self, host_id: &str) -> Option<ClientAction> {
        self.hosts.get(host_id).filter(|h| h.sites_enabled).map(|_| ClientAction::SitesSet {
            enabled: true,
            version: self.sites_version,
            domains: self.blocked_sites.clone(),
        })
    }

    /// Replaces the lab blocked-sites list after strict validation & punycode normalization.
    pub fn replace_blocked_sites(&mut self, actor: &str, raw_domains: &[String]) -> Result<u64, HubError> {
        if raw_domains.len() > elab_proto::MAX_SITE_LIST_LEN {
            return Err(HubError::Validation(ValidationError::SiteListTooLarge(
                elab_proto::MAX_SITE_LIST_LEN,
            )));
        }
        let mut clean = Vec::with_capacity(raw_domains.len());
        let mut seen = HashSet::new();
        for raw in raw_domains {
            let norm = validate_domain(raw)?;
            if seen.insert(norm.clone()) {
                clean.push(norm);
            }
        }
        self.blocked_sites = clean;
        self.sites_version += 1;
        self.audit.record(actor, "sites.put", vec![format!("v{}", self.sites_version)], "ok");
        Ok(self.sites_version)
    }

    pub fn revoke_host(&mut self, actor: &str, host_id: &str) -> Result<(), HubError> {
        let host = self.hosts.remove(host_id).ok_or_else(|| HubError::UnknownHost(host_id.to_owned()))?;
        self.certs.revoke_host(host_id);
        self.certs.revoke(&host.cert_sha256);
        self.client_secrets.remove(host_id);
        self.layout.remove(host_id);
        self.audit.record(actor, "revoke", vec![host_id.to_owned()], "ok");
        Ok(())
    }

    pub fn serialize_backup_json(&self) -> Result<Vec<u8>, HubError> {
        let payload = BackupPayload {
            lab_name: self.lab_name.clone(),
            ca_cert_pem: self.ca_cert_pem.clone(),
            ca_key_pem: self.ca_key_pem.clone(),
            hosts: self.hosts.clone(),
            layout: self.layout.clone(),
            blocked_sites: self.blocked_sites.clone(),
            sites_version: self.sites_version,
            emergency_hotkey: self.emergency_hotkey.clone(),
            emergency_hash: self.emergency_hash.clone(),
            unlock_on_disconnect: self.unlock_on_disconnect,
            client_secrets: self.client_secrets.clone(),
        };
        serde_json::to_vec(&payload).map_err(|e| HubError::Backup(e.to_string()))
    }

    pub fn apply_decrypted_backup(&mut self, actor: &str, json: &[u8]) -> Result<(), HubError> {
        let payload: BackupPayload = serde_json::from_slice(json).map_err(|e| HubError::Backup(e.to_string()))?;
        // Validate the CA pair before touching any state.
        LabCa::from_pem(&payload.ca_cert_pem, &payload.ca_key_pem).map_err(|e| HubError::Backup(e.to_string()))?;
        self.ca_sha256 = elab_pki::pem_cert_sha256_hex(&payload.ca_cert_pem)
            .map_err(|e| HubError::Backup(e.to_string()))?;
        self.lab_name = payload.lab_name;
        self.ca_cert_pem = payload.ca_cert_pem;
        self.ca_key_pem = payload.ca_key_pem;
        self.client_secrets = payload.client_secrets;
        self.hosts = payload.hosts;
        for h in self.hosts.values_mut() {
            h.online = false;
        }
        self.rebuild_cert_registry();
        self.enroll.close();
        self.alerts.clear();
        self.active_collect = None;
        self.broadcast_active = false;
        self.layout = payload.layout;
        self.blocked_sites = payload.blocked_sites;
        self.sites_version = payload.sites_version;
        self.emergency_hotkey = payload.emergency_hotkey;
        self.emergency_hash = payload.emergency_hash;
        self.unlock_on_disconnect = payload.unlock_on_disconnect;
        self.audit.record(actor, "backup.import", vec![self.lab_name.clone()], "ok");
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn replace_blocked_sites_rejects_lists_over_max_len_and_alerts_are_bounded() {
        let mut hub = ServerHub::new("BT Lab 1", "adm", "mcp");
        let too_many: Vec<String> = (0..=elab_proto::MAX_SITE_LIST_LEN)
            .map(|i| format!("site{i}.example.com"))
            .collect();
        assert!(matches!(
            hub.replace_blocked_sites("admin", &too_many),
            Err(HubError::Validation(ValidationError::SiteListTooLarge(_)))
        ));
        // The documented maximum itself is accepted (it travels in the frame payload).
        assert!(hub.replace_blocked_sites("admin", &too_many[1..]).is_ok());
        assert_eq!(hub.blocked_sites.len(), elab_proto::MAX_SITE_LIST_LEN);

        for i in 0..600 {
            let id = format!("PC-{i:03}");
            hub.upsert_host(HostRecord::enrolled(&id, &id, "01", &format!("{i:064x}")));
            hub.update_freeze_state(
                &id,
                FreezeSummary {
                    supported: true,
                    uwf_enabled: true,
                    current_enabled: false,
                    next_enabled: false,
                    authorized: false,
                    canary: CanaryStatus::Fail,
                    ..Default::default()
                },
            );
        }
        assert!(hub.alerts.len() <= 500);
    }

    #[test]
    fn only_a_new_lab_is_asked_for_its_name() {
        let mut hub = ServerHub::new(DEFAULT_LAB_NAME, "adm", "mcp");
        assert!(!hub.lab_is_named());
        hub.prefs.lab_named = true;
        assert!(hub.lab_is_named(), "the default name can be the answer");
        hub.prefs.lab_named = false;
        hub.upsert_host(HostRecord::enrolled("PC-01", "PC-01", "01", "aabb"));
        assert!(hub.lab_is_named());
        assert!(ServerHub::new("Zemin Kat", "adm", "mcp").lab_is_named());
    }

    #[test]
    fn a_pc_cannot_draw_commands_meant_for_another_by_its_hostname() {
        let mut hub = ServerHub::new("BT Lab 1", "adm", "mcp");
        for (id, hostname) in [("PC-01", "LAB-A"), ("PC-02", "pc-01"), ("PC-03", "LAB-C"), ("PC-04", "lab-c")] {
            hub.upsert_host(HostRecord::enrolled(id, hostname, "01", &format!("{id:0>64}")));
        }
        hub.hosts.get_mut("PC-03").unwrap().alias = "lab-a".into();
        assert_eq!(hub.find_host_id("pc-01").as_deref(), Some("PC-01"), "the id wins");
        assert_eq!(hub.find_host_id("Lab-A").as_deref(), Some("PC-03"), "then the teacher's name");
        assert_eq!(hub.find_host_id("LAB-C"), None, "two PCs claim it");
        assert_eq!(hub.find_host_id(""), None);
    }

    #[test]
    fn record_command_result_sanitizes_logs_errors_and_deserializes_legacy_hosts() {
        let mut hub = ServerHub::new("BT Lab 1", "adm", "mcp");
        hub.upsert_host(HostRecord::enrolled("PC-01", "PC-01", "01", "aabb"));

        let long_dirty = format!("\u{202E}err\n{}", "x".repeat(250));
        hub.record_command_result("PC-01", "req-1", "freeze_setup", false, &long_dirty, 1_700_000_001);
        let lr = hub.hosts["PC-01"].last_result.as_ref().expect("last_result recorded");
        assert_eq!(lr.request_id, "req-1");
        assert_eq!(lr.action, "freeze_setup");
        assert!(!lr.ok);
        assert_eq!(lr.at_unix, 1_700_000_001);
        assert!(!lr.message.contains('\u{202E}') && !lr.message.contains('\n'));
        assert!(lr.message.chars().count() <= 200);
        assert!(
            hub.audit
                .recent(5)
                .iter()
                .any(|e| e.action == "cmd.result_error" && e.actor == "PC-01" && e.result.starts_with("freeze_setup:"))
        );

        let err_count_before = hub.audit.recent(20).iter().filter(|e| e.action == "cmd.result_error").count();
        hub.record_command_result("PC-01", "req-2", "lock", true, "ekran kilitlendi", 1_700_000_002);
        let lr2 = hub.hosts["PC-01"].last_result.as_ref().unwrap();
        assert!(lr2.ok);
        assert_eq!(lr2.action, "lock");
        let err_count_after = hub.audit.recent(20).iter().filter(|e| e.action == "cmd.result_error").count();
        assert_eq!(err_count_before, err_count_after, "ok=true must not log cmd.result_error");

        // Legacy clients.json without `last_result` must still deserialize cleanly.
        let mut val = serde_json::to_value(&hub.hosts["PC-01"]).unwrap();
        val.as_object_mut().unwrap().remove("last_result");
        let decoded: HostRecord = serde_json::from_value(val).unwrap();
        assert!(decoded.last_result.is_none());
    }
}
