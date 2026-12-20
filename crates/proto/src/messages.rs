// SPDX-License-Identifier: GPL-3.0-or-later
//! Typed JSON header messages for all ELab phases (1a, 1b, 2, 3, 4).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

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

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FgAppMsg {
    pub display_name: String,
    pub has_icon_png: bool,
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
    UsbBlockedAttach { device_kind: String, vendor_model: String },
    UsbTamperRestored,
    InternetTamperRestored,
}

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
    Stream { enabled: bool, fps: u8 },
    Power { kind: PowerKind },
    WolRelay { mac: String, broadcast_ip: String },
    FreezeSetup { volumes: BTreeMap<String, bool>, folder_size_mb: u32 },
    FreezeSet { enabled: bool, reboot: bool },
    FreezeVolumes { volumes: BTreeMap<String, bool> },
    FreezeServicing,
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
    pub windowed: bool,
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
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct FxManifestHeader {
    pub job_id: String,
    pub files: Vec<FxFileMeta>,
    pub total_bytes: u64,
}
