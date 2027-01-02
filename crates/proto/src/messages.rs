// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed JSON header messages for all ELab phases (1a, 1b, 2, 3, 4).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::{MAX_HEADER_BYTES, MAX_LIST_PAYLOAD_BYTES};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum DiscoverQuery {
    /// Used before enrollment to list labs currently accepting enrollment.
    EnrollOpen,
    /// Used after enrollment to find our own server by pinned CA SHA-256 hex digest.
    ByCaHash { ca_sha256: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct DiscoverReply {
    pub lab_name: String,
    pub server_hostname: String,
    pub ca_sha256: String,
    pub tls_port: u16,
    pub enroll_open: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct HelloMsg {
    pub protocol_version: u16,
    pub app_version: String,
    pub hostname: String,
    pub account_name: String,
    pub os_version: String,
    pub os_edition: String,
    pub os_build: u32,
    pub is_win10: bool,
    pub room: String,
    pub locked: bool,
    pub mac: String,
    pub ip: String,
    pub netmask: String,
    pub freeze: FreezeSummary,
    pub folder_used_mb: u32,
    pub folder_total_mb: u32,
    /// The client understands lists carried in the frame payload (`encode_list_header`). Older
    /// clients omit it; sending them such a frame would look like an *empty* list.
    #[serde(default)]
    pub list_payload: bool,
    /// The client checks the teacher's signature on screen broadcasts. Clients that omit it would
    /// misread signed packets, so they are not invited to a broadcast.
    #[serde(default)]
    pub signed_stream: bool,
    /// The client answers `FxList`/`FxOp`, honours `FxPutHeader::overwrite` and
    /// `FxGetHeader::names`. Older clients ignore all of them (and always overwrite).
    #[serde(default)]
    pub file_browser: bool,
    /// The client runs the lesson tools ([`ClientAction::needs_lesson_tools`]). Older clients would
    /// drop these commands without an answer.
    #[serde(default)]
    pub lesson_tools: bool,
    /// The client writes received files as they arrive. Older clients keep a file in memory and
    /// refuse one above 200 MB.
    #[serde(default)]
    pub large_files: bool,
    /// The client uses the repair packets of a broadcast and asks for a new keyframe when they were
    /// not enough ([`ShowReportMsg`]). For older clients keyframes are sent every second.
    #[serde(default)]
    pub stream_repair: bool,
    /// The sound is held off on the teacher's command. Older clients never say so.
    #[serde(default)]
    pub muted: bool,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FreezeSummary {
    pub supported: bool,
    #[serde(default)]
    pub uwf_enabled: bool,
    pub current_enabled: bool,
    pub next_enabled: bool,
    pub authorized: bool,
    pub canary: CanaryStatus,
    pub protected_volumes: Vec<String>,
    pub overlay_used_mb: u32,
    pub overlay_max_mb: u32,
}

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CanaryStatus {
    #[default]
    Unknown,
    Ok,
    Fail,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct PingMsg {
    pub service_ram_mb: f32,
    pub helper_ram_mb: f32,
    pub cpu_percent: f32,
    pub overlay_used_mb: u32,
}

/// Header of a `Thumb` frame sent *by the teacher PC*: whether anyone sees the screen pictures.
/// Clients up to 0.1.1-beta.7 ignore it.
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ThumbPaceMsg {
    pub watched: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FgAppMsg {
    pub display_name: String,
    pub has_icon_png: bool,
    /// What the student typed as their name on this logon, `""` = nothing yet. Older clients never
    /// ask for it and leave it out.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub student_name: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FreezeStateEvent {
    #[serde(default)]
    pub supported: Option<bool>,
    #[serde(default)]
    pub uwf_enabled: Option<bool>,
    pub current_enabled: bool,
    pub next_enabled: bool,
    pub protected_volumes: Vec<String>,
    pub authorized: bool,
    pub persistent_overlay: bool,
    pub canary: CanaryStatus,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum RestrictEventMsg {
    UsbTamperRestored,
    InternetTamperRestored,
}

/// Start of the `FreezeSetup` error that lists the internal volumes the teacher has not decided on
/// (`… ["D:", "E:"]`). The teacher UI reads the list from it; older clients send the same text.
pub const UNDECIDED_VOLUMES_PREFIX: &str = "karar verilmeyen ek birimler var:";
/// Part of every `FreezeSetup` answer that asks for a second run (after a restart or decryption).
pub const FREEZE_SETUP_RERUN: &str = "tekrar çalıştırılmalı";

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PowerKind {
    Shutdown,
    Reboot,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OverwritePolicy {
    Overwrite,
    Skip,
    Rename,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CollectNaming {
    ByPc,
    ByStudentFolder,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommandMsg {
    pub request_id: String,
    #[serde(flatten)]
    pub action: ClientAction,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "action", rename_all = "snake_case")]
pub enum ClientAction {
    Lock { text: Option<String> },
    Unlock,
    Message { text: String, timeout_s: Option<u32> },
    Screenshot,
    Power { kind: PowerKind },
    FreezeSetup { volumes: BTreeMap<String, bool>, folder_size_mb: u32 },
    FreezeSet { enabled: bool, reboot: bool },
    FreezeVolumes { volumes: BTreeMap<String, bool> },
    FreezeCommit { path: Option<String>, reg_key: Option<String> },
    FreezeExclude { add: bool, path: String },
    FreezeTeardown,
    FolderClear,
    UsbSet { blocked: bool },
    InternetSet { blocked: bool, teacher_ip: String, proxy_addr: Option<String> },
    SitesSet { enabled: bool, version: u64, domains: Vec<String> },
    SitesCheck,
    /// Followed by `total_bytes` of package payload in `UpdateData` frames
    /// (header `{"request_id","offset"}`); the client re-verifies `signature` itself.
    Update {
        version: String,
        sha256: String,
        signature: String,
        total_bytes: u64,
        /// The server powered this PC on for the update (it is shut down afterwards).
        #[serde(default)]
        woken_by_wol: bool,
        /// Signed manifest flag: this release needs the two-reboot unfreeze flow.
        #[serde(default)]
        requires_unfreeze: bool,
    },
    Uninstall { restore: bool },
    Config {
        emergency_hotkey: String,
        emergency_hash: String,
        unlock_on_disconnect: bool,
        usb_blocked: bool,
        internet_blocked: bool,
        sites_enabled: bool,
        sites_version: u64,
    },
    /// Opens a web page in the student's browser (`validate::validate_lesson_url`).
    OpenUrl { url: String },
    /// Starts a program as the logged-on student, never with arguments
    /// (`validate::validate_program`).
    OpenApp { program: String },
    /// Asks every open window to close, as if the student had clicked its ✕: programs still ask
    /// about unsaved work.
    CloseApps,
    Mute { on: bool },
    /// Runs an approved command with fixed arguments (never shell-joined).
    Exec {
        program: String,
        args: Vec<String>,
        timeout_s: u16,
    },
}

impl ClientAction {
    /// Commands that only clients with `HelloMsg::lesson_tools` know.
    pub fn needs_lesson_tools(&self) -> bool {
        matches!(self, Self::OpenUrl { .. } | Self::OpenApp { .. } | Self::CloseApps | Self::Mute { .. })
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct CommandResultMsg {
    pub request_id: String,
    pub ok: bool,
    pub message: String,
}

/// Phase 1b broadcast control header.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShowStartMsg {
    pub session_id: String,
    pub multicast_group: String,
    pub udp_port: u16,
    pub width: u16,
    pub height: u16,
    pub session_key_b64: String,
    /// Ed25519 public key of this broadcast (32 bytes). The session key is known to the whole
    /// class; only this proves that a packet comes from the teacher.
    #[serde(default)]
    pub sign_pub_b64: String,
    pub windowed: bool,
}

/// Student to teacher during a broadcast: packet loss, or a picture that cannot be shown without a
/// new keyframe.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct ShowReportMsg {
    pub session_id: String,
    /// Packets that did not arrive, and all that should have, since the last report.
    pub lost: u32,
    pub expected: u32,
    pub refresh: bool,
}

/// Remote control input (plan.md §13: mouse position normalized 0..=65535 over the remote
/// screen, `SendInput` absolute mode). Validated by `remote::validate_input`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "input", rename_all = "snake_case")]
pub enum RemoteInputMsg {
    MouseMove { x: u16, y: u16 },
    MouseButton { button: u8, down: bool, x: u16, y: u16 },
    /// Vertical wheel, `WHEEL_DELTA` (120) units.
    Wheel { delta: i16, x: u16, y: u16 },
    Key { vk: u16, scan: u16, down: bool },
    /// Teacher-to-student text paste injected via `SendInput` (`KEYEVENTF_UNICODE`).
    Paste { text: String },
}

/// Phase 4 file manifest entry.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxFileMeta {
    pub rel_path: String,
    pub size: u64,
    pub sha256: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxPutHeader {
    pub job_id: String,
    pub target_dir: String,
    pub overwrite: OverwritePolicy,
    pub files: Vec<FxFileMeta>,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxGetHeader {
    pub job_id: String,
    pub source_dir: String,
    pub pattern: String,
    pub naming: CollectNaming,
    pub save_warning_s: u32,
    pub lock_after: bool,
    pub delete_after_verify: bool,
    pub max_bytes: u64,
    pub max_files: u32,
    pub allow_executables: bool,
    /// Only these entries of `source_dir` (files, or folders with everything in them); empty =
    /// the whole folder. Sent only to clients with `HelloMsg::file_browser`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

/// Start of the `Result` text of a lock or message that waits until somebody logs on.
pub const NO_USER_ON_SCREEN: &str = "oturum açık değil";
/// End of the `Result` text of a file that was left alone because its name was taken.
pub const FX_PUT_SKIPPED: &str = ": atlandı, aynı adlı dosya var";
/// Most entries of one folder sent in a single `FxListing`.
pub const MAX_LISTING_ENTRIES: usize = 2000;

/// Asks for the content of one folder on the student PC; an empty path asks for the shortcuts
/// (`Masaüstü`, …) and drives.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxListHeader {
    pub request_id: String,
    pub path: String,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxEntry {
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
    /// Unix seconds, 0 = unknown.
    pub modified: i64,
}

/// Answer to `FxList`, and (without entries) to `FxOp`.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxListingHeader {
    pub request_id: String,
    pub ok: bool,
    pub error: String,
    /// Real path of the folder (shortcuts resolved).
    pub path: String,
    pub entries: Vec<FxEntry>,
    pub truncated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum FxOp {
    NewFolder { parent: String, name: String },
    Rename { path: String, new_name: String },
    Delete { path: String },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxOpHeader {
    pub request_id: String,
    #[serde(flatten)]
    pub op: FxOp,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxManifestHeader {
    pub job_id: String,
    pub files: Vec<FxFileMeta>,
    pub total_bytes: u64,
}

/// Header with one potentially long list. The JSON header of a frame is capped at 16 KiB, which
/// holds only ~100 file entries, so longer lists travel in the frame payload instead.
pub trait ListHeader: Serialize + DeserializeOwned {
    type Item: Serialize + DeserializeOwned;
    /// The list, or `None` when this message carries none.
    fn list_mut(&mut self) -> Option<&mut Vec<Self::Item>>;
}

impl ListHeader for FxPutHeader {
    type Item = FxFileMeta;
    fn list_mut(&mut self) -> Option<&mut Vec<FxFileMeta>> {
        Some(&mut self.files)
    }
}

impl ListHeader for FxManifestHeader {
    type Item = FxFileMeta;
    fn list_mut(&mut self) -> Option<&mut Vec<FxFileMeta>> {
        Some(&mut self.files)
    }
}

impl ListHeader for FxListingHeader {
    type Item = FxEntry;
    fn list_mut(&mut self) -> Option<&mut Vec<FxEntry>> {
        Some(&mut self.entries)
    }
}

impl ListHeader for CommandMsg {
    type Item = String;
    fn list_mut(&mut self) -> Option<&mut Vec<String>> {
        match &mut self.action {
            ClientAction::SitesSet { domains, .. } => Some(domains),
            _ => None,
        }
    }
}

/// Encodes `(header_json, payload)`. The payload stays empty (old wire format) while the header
/// fits; otherwise the list moves to the payload as a JSON array and the header list is empty.
pub fn encode_list_header<H: ListHeader>(mut msg: H) -> Result<(String, Vec<u8>), String> {
    let header = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
    if header.len() <= MAX_HEADER_BYTES {
        return Ok((header, Vec::new()));
    }
    let list = msg.list_mut().map(std::mem::take).ok_or("ileti başlığı 16 KiB sınırını aşıyor")?;
    let payload = serde_json::to_vec(&list).map_err(|e| e.to_string())?;
    if payload.len() > MAX_LIST_PAYLOAD_BYTES {
        return Err("liste 4 MiB sınırını aşıyor".into());
    }
    let header = serde_json::to_string(&msg).map_err(|e| e.to_string())?;
    if header.len() > MAX_HEADER_BYTES {
        return Err("ileti başlığı 16 KiB sınırını aşıyor".into());
    }
    Ok((header, payload))
}

/// Inverse of `encode_list_header`; rejects a payload on messages without a list and ambiguous
/// frames that carry the list twice.
pub fn decode_list_header<H: ListHeader>(header_json: &str, payload: &[u8]) -> Result<H, String> {
    let mut msg: H = serde_json::from_str(header_json).map_err(|e| e.to_string())?;
    if payload.is_empty() {
        return Ok(msg);
    }
    if payload.len() > MAX_LIST_PAYLOAD_BYTES {
        return Err("liste 4 MiB sınırını aşıyor".into());
    }
    let list = msg.list_mut().ok_or("bu ileti gövde taşıyamaz")?;
    if !list.is_empty() {
        return Err("liste hem başlıkta hem gövdede".into());
    }
    *list = serde_json::from_slice(payload).map_err(|e| e.to_string())?;
    Ok(msg)
}

#[cfg(test)]
mod list_header_tests {
    use super::*;

    fn manifest(n: usize) -> FxManifestHeader {
        FxManifestHeader {
            job_id: "job-1".into(),
            files: (0..n)
                .map(|i| FxFileMeta { rel_path: format!("Ödev/cevap-{i}.docx"), size: 1, sha256: "ab".repeat(32) })
                .collect(),
            total_bytes: n as u64,
        }
    }

    #[test]
    fn short_lists_keep_the_old_wire_format_and_long_ones_move_to_the_payload() {
        let small = manifest(3);
        let (h, p) = encode_list_header(small.clone()).unwrap();
        assert!(p.is_empty());
        assert_eq!(h, serde_json::to_string(&small).unwrap());

        let big = manifest(500);
        let (h, p) = encode_list_header(big.clone()).unwrap();
        assert!(h.len() <= MAX_HEADER_BYTES && !p.is_empty());
        assert_eq!(decode_list_header::<FxManifestHeader>(&h, &p).unwrap(), big);
    }

    #[test]
    fn older_peers_omit_the_file_browser_fields() {
        let get = r#"{"job_id":"j","source_dir":"Masaüstü","pattern":"*.*","naming":"by_pc","save_warning_s":0,
            "lock_after":false,"delete_after_verify":false,"max_bytes":1,"max_files":1,"allow_executables":false}"#;
        let get: FxGetHeader = serde_json::from_str(get).unwrap();
        assert!(get.names.is_empty());
        assert!(!serde_json::to_string(&get).unwrap().contains("names"));

        let op = FxOpHeader { request_id: "r".into(), op: FxOp::Delete { path: r"D:\a".into() } };
        let json = serde_json::to_string(&op).unwrap();
        assert_eq!(serde_json::from_str::<FxOpHeader>(&json).unwrap(), op);
    }

    #[test]
    fn full_site_list_roundtrips_and_misplaced_payloads_are_rejected() {
        let cmd = CommandMsg {
            request_id: "r".into(),
            action: ClientAction::SitesSet {
                enabled: true,
                version: 7,
                domains: (0..crate::MAX_SITE_LIST_LEN).map(|i| format!("site{i}.example.com")).collect(),
            },
        };
        let (h, p) = encode_list_header(cmd.clone()).unwrap();
        assert_eq!(decode_list_header::<CommandMsg>(&h, &p).unwrap(), cmd);

        let unlock = serde_json::to_string(&CommandMsg { request_id: "r".into(), action: ClientAction::Unlock }).unwrap();
        assert!(decode_list_header::<CommandMsg>(&unlock, b"[]").is_err());
        let twice = serde_json::to_string(&manifest(1)).unwrap();
        assert!(decode_list_header::<FxManifestHeader>(&twice, b"[]").is_err());
    }
}
