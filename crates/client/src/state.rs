// SPDX-License-Identifier: GPL-3.0-or-later
//! Client atomic persistence (`%ProgramData%\ELabIstemci\`) and
//! Session 0 <-> User-Session Helper JSON-lines named-pipe IPC protocol.

#![forbid(unsafe_code)]

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

use elab_pki::EmergencyLockout;
use elab_update::ClientUpdateState;
use serde::{Deserialize, Serialize};

const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;

fn is_reparse_or_symlink_meta(meta: &fs::Metadata) -> bool {
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT) != 0
    }
    #[cfg(not(windows))]
    {
        meta.file_type().is_symlink()
    }
}

fn check_target_not_symlink(path: &Path) -> std::io::Result<()> {
    // `symlink_metadata` does not follow links, so dangling symlinks are also rejected.
    match fs::symlink_metadata(path) {
        Ok(meta) if is_reparse_or_symlink_meta(&meta) => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "hedef dosya symlink veya reparse noktası",
        )),
        Ok(_) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(e),
    }
}

fn temp_path_in_same_dir(path: &Path) -> std::io::Result<PathBuf> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let file_name = path
        .file_name()
        .filter(|n| !n.is_empty())
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "hedef dosya adı yok"))?;
    let base: String = file_name.to_string_lossy().chars().take(64).collect();
    let rand_hex = hex::encode(&uuid::Uuid::new_v4().as_bytes()[..8]);
    Ok(parent.join(format!(".{base}.{rand_hex}.lktmp")))
}

pub fn default_client_dir() -> PathBuf {
    if let Ok(pd) = std::env::var("ProgramData") {
        PathBuf::from(pd).join("ELabIstemci")
    } else {
        PathBuf::from("ELabIstemci")
    }
}

/// Atomically writes `bytes` to `path` via an unpredictable sibling temp file
/// (`.<name>.<16 hex>.lktmp`) opened with `create_new(true)` so pre-existing files/symlinks
/// cannot be followed and unrelated sibling `*.tmp` files are never clobbered (OWASP A01/A03).
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    check_target_not_symlink(path)?;

    let mut opened = None;
    for _ in 0..8 {
        let candidate = temp_path_in_same_dir(path)?;
        match fs::OpenOptions::new().write(true).create_new(true).open(&candidate) {
            Ok(f) => {
                opened = Some((candidate, f));
                break;
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => return Err(e),
        }
    }
    let (tmp, mut file) = opened.ok_or_else(|| {
        std::io::Error::new(std::io::ErrorKind::AlreadyExists, "geçici dosya oluşturulamadı")
    })?;

    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    drop(file);

    if let Err(e) = check_target_not_symlink(path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    // rename replaces atomically; deleting first would leave a window with no config at all.
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// `#[serde(default)]`: fields added in newer versions must not make an older
/// `client-config.json` unreadable (that would silently "un-enroll" the PC).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct ClientConfig {
    pub lab_name: String,
    pub room: String,
    pub host_id: String,
    pub ca_sha256: String,
    pub serial_hex: String,
    pub server_hint: Option<String>,
    pub emergency_hotkey: String,
    pub emergency_hash: String,
    pub unlock_on_disconnect: bool,
    pub usb_blocked: bool,
    pub internet_blocked: bool,
    pub teacher_ip: String,
    pub proxy_addr: Option<String>,
    pub sites_enabled: bool,
    pub sites_version: u64,
    pub blocked_sites: Vec<String>,
    pub emergency_lockout: EmergencyLockout,
    /// Per-host secret derived from the enrollment SPAKE2 key; verifies offline uninstall codes.
    pub uninstall_secret: String,
    /// Teacher-intended UWF state for the next boot; `None` = never set by ELab.
    pub freeze_intent_next: Option<bool>,
}

impl Default for ClientConfig {
    fn default() -> Self {
        Self {
            lab_name: String::new(),
            room: String::new(),
            host_id: String::new(),
            ca_sha256: String::new(),
            serial_hex: String::new(),
            server_hint: None,
            emergency_hotkey: "Ctrl+Shift+F7".into(),
            emergency_hash: String::new(),
            unlock_on_disconnect: true,
            usb_blocked: false,
            internet_blocked: false,
            teacher_ip: String::new(),
            proxy_addr: None,
            sites_enabled: false,
            sites_version: 0,
            blocked_sites: Vec::new(),
            emergency_lockout: EmergencyLockout::default(),
            uninstall_secret: String::new(),
            freeze_intent_next: None,
        }
    }
}

pub struct ClientStore {
    pub dir: PathBuf,
}

impl ClientStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn load_config(&self) -> Option<ClientConfig> {
        let raw = fs::read_to_string(self.dir.join("client-config.json")).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_config(&self, cfg: &ClientConfig) -> std::io::Result<()> {
        // `unwrap_or_default()` here wrote a 0-byte file and silently un-enrolled the PC.
        let data = serde_json::to_vec_pretty(cfg)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_atomic(&self.dir.join("client-config.json"), &data)
    }

    pub fn save_certs(&self, ca_pem: &str, cert_pem: &str, key_pem: &str) -> std::io::Result<()> {
        write_atomic(&self.dir.join("ca.crt"), ca_pem.as_bytes())?;
        write_atomic(&self.dir.join("client.crt"), cert_pem.as_bytes())?;
        write_atomic(&self.dir.join("client.key"), key_pem.as_bytes())
    }

    pub fn load_certs(&self) -> std::io::Result<(String, String, String)> {
        let ca = fs::read_to_string(self.dir.join("ca.crt"))?;
        let crt = fs::read_to_string(self.dir.join("client.crt"))?;
        let key = fs::read_to_string(self.dir.join("client.key"))?;
        Ok((ca, crt, key))
    }

    pub fn load_update_state(&self) -> Option<ClientUpdateState> {
        let raw = fs::read_to_string(self.dir.join("update.json")).ok()?;
        serde_json::from_str(&raw).ok()
    }

    pub fn save_update_state(&self, st: &ClientUpdateState) -> std::io::Result<()> {
        let data = serde_json::to_vec_pretty(st)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        write_atomic(&self.dir.join("update.json"), &data)
    }

    pub fn clear_update_state(&self) {
        let _ = fs::remove_file(self.dir.join("update.json"));
    }
}

/// Commands pushed from Session 0 service to user-session UI helper over `\\.\pipe\elab-ui`.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "cmd", rename_all = "snake_case")]
pub enum PipeCommand {
    Lock { text: Option<String> },
    Unlock,
    ShowMessage { text: String, timeout_s: Option<u32> },
    ShowSaveCountdown { seconds: u32 },
    SetKvkkOverlay { text: Option<String> },
    CaptureThumb { max_width: u16 },
    GetForegroundApp,
    EmergencyResult { ok: bool, message: String },
    ShowStart { width: u16, height: u16, windowed: bool },
    ShowTile { x: u16, y: u16, w: u16, h: u16, bgra: Vec<u8> },
    ShowH264 { is_keyframe: bool, data: Vec<u8> },
    ShowCommit,
    ShowStop,
    RemoteStart { control: bool, max_fps: u8 },
    RemoteStop,
    RemoteInput { event: elab_proto::messages::RemoteInputMsg },
    /// Answered with `PipeReply::ToolResult`.
    Tool { id: u64, tool: LessonTool },
    Ping,
}

/// What the helper does in the student's session on the teacher's behalf.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "tool", rename_all = "snake_case")]
pub enum LessonTool {
    OpenUrl { url: String },
    OpenApp { program: String },
    CloseApps,
    Mute { on: bool },
}

/// Replies or user-initiated emergency requests sent from UI helper back to Session 0 service.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "reply", rename_all = "snake_case")]
pub enum PipeReply {
    Ok,
    ForegroundApp { display_name: String },
    ThumbB64 { jpeg_b64: String },
    EmergencyUnlockRequest { password: String, action: String },
    RemoteTiles {
        seq: u64,
        screen_w: u16,
        screen_h: u16,
        #[serde(default)]
        cursor: Option<elab_proto::remote::RemoteCursor>,
        tiles: Vec<elab_proto::remote::RemoteTile>,
        payload: Vec<u8>,
        #[serde(default = "default_pipe_frame_end")]
        frame_end: bool,
        #[serde(default)]
        h264: bool,
        #[serde(default)]
        keyframe: bool,
    },
    RemoteStatus { ok: bool, message: String },
    ToolResult { id: u64, ok: bool, message: String },
    /// The student gave their name, now or before this helper was started.
    StudentName { name: String },
    Error { message: String },
}

fn default_pipe_frame_end() -> bool {
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn old_config_without_new_fields_still_loads() {
        let old = r#"{"lab_name":"BT Lab 1","room":"BT Lab 1","host_id":"PC-01","ca_sha256":"ab","serial_hex":"01"}"#;
        let cfg: ClientConfig = serde_json::from_str(old).unwrap();
        assert_eq!(cfg.host_id, "PC-01");
        assert!(cfg.uninstall_secret.is_empty());
        assert_eq!(cfg.emergency_hotkey, "Ctrl+Shift+F7");
    }

    #[test]
    fn pipe_protocol_roundtrips_cleanly() {
        let cmd = PipeCommand::Lock { text: Some("Sınav başladı".into()) };
        let j = serde_json::to_string(&cmd).unwrap();
        let dec: PipeCommand = serde_json::from_str(&j).unwrap();
        assert_eq!(cmd, dec);

        let tool = PipeCommand::Tool { id: 3, tool: LessonTool::OpenUrl { url: "https://eba.gov.tr".into() } };
        assert_eq!(serde_json::from_str::<PipeCommand>(&serde_json::to_string(&tool).unwrap()).unwrap(), tool);

        let r_start = PipeCommand::RemoteStart { control: true, max_fps: 20 };
        let dec_start: PipeCommand = serde_json::from_str(&serde_json::to_string(&r_start).unwrap()).unwrap();
        assert_eq!(r_start, dec_start);

        let r_in = PipeCommand::RemoteInput {
            event: elab_proto::messages::RemoteInputMsg::MouseMove { x: 12345, y: 54321 },
        };
        let dec_in: PipeCommand = serde_json::from_str(&serde_json::to_string(&r_in).unwrap()).unwrap();
        assert_eq!(r_in, dec_in);

        let r_tiles = PipeReply::RemoteTiles {
            seq: 7,
            screen_w: 1920,
            screen_h: 1080,
            cursor: Some(elab_proto::remote::RemoteCursor { x: 100, y: 200 }),
            tiles: vec![elab_proto::remote::RemoteTile { x: 0, y: 0, w: 64, h: 64, len: 12 }],
            payload: vec![1, 2, 3, 4],
            frame_end: true,
            h264: false,
            keyframe: false,
        };
        let dec_tiles: PipeReply = serde_json::from_str(&serde_json::to_string(&r_tiles).unwrap()).unwrap();
        assert_eq!(r_tiles, dec_tiles);
    }

    #[test]
    fn write_atomic_preserves_sibling_tmp_overwrites_target_and_cleans_up_lktmp() {
        let dir = std::env::temp_dir().join(format!("elab-state-atomic-{}", uuid::Uuid::new_v4()));
        fs::create_dir_all(&dir).unwrap();
        let target = dir.join("rapor.docx");
        let sibling_tmp = dir.join("rapor.tmp");

        fs::write(&sibling_tmp, b"ogrenci-gecici-dosyasi").unwrap();
        write_atomic(&target, b"ilk-icerik").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"ilk-icerik");
        assert_eq!(
            fs::read(&sibling_tmp).unwrap(),
            b"ogrenci-gecici-dosyasi",
            "write_atomic must never clobber sibling *.tmp files"
        );

        // Overwriting an existing file must replace it cleanly and leave no .lktmp behind.
        write_atomic(&target, b"guncel-icerik").unwrap();
        assert_eq!(fs::read(&target).unwrap(), b"guncel-icerik");
        assert_eq!(fs::read(&sibling_tmp).unwrap(), b"ogrenci-gecici-dosyasi");
        let leftover_lktmp: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".lktmp"))
            .collect();
        assert!(leftover_lktmp.is_empty(), "no .lktmp files should remain");

        // Error path (target is an existing directory) must fail and clean up its temp file.
        let dir_target = dir.join("alt-klasor");
        fs::create_dir(&dir_target).unwrap();
        assert!(write_atomic(&dir_target, b"veri").is_err());
        let leftover_after_err: Vec<_> = fs::read_dir(&dir)
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".lktmp"))
            .collect();
        assert!(leftover_after_err.is_empty(), "temp file must be removed on rename error");

        let _ = fs::remove_dir_all(&dir);
    }
}
