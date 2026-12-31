// SPDX-License-Identifier: GPL-3.0-or-later
//! Atomic disk persistence for ELab server (`%ProgramData%\ELab\`).
//! Stores CA/server PEMs, random 32-byte admin/mcp tokens, `clients.json`,
//! `layout.json`, `sites.json`, and append-only `audit.log` JSON lines.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};

use rand::RngCore;
use rand::rngs::OsRng;
use serde::{Deserialize, Serialize};

use crate::audit::AuditEntry;
use crate::hub::{HostRecord, ServerHub};

pub fn default_data_dir() -> PathBuf {
    if let Ok(pd) = std::env::var("ProgramData") {
        PathBuf::from(pd).join("ELab")
    } else {
        PathBuf::from("ELabData")
    }
}

pub fn generate_token_hex() -> String {
    let mut b = [0u8; 32];
    OsRng.fill_bytes(&mut b);
    hex::encode(b)
}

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

/// Writes a file atomically via an unpredictable sibling temp file (`.<name>.<16 hex>.lktmp`)
/// opened with `create_new(true)` so pre-existing files/symlinks cannot be followed and sibling
/// `*.tmp` files are never clobbered (OWASP A01/A03). Rejects symlink/reparse targets.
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
        match OpenOptions::new().write(true).create_new(true).open(&candidate) {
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
    // `fs::rename` replaces the destination atomically on Windows (MoveFileExW REPLACE_EXISTING)
    // and POSIX; deleting the target first would open a window with no file at all.
    if let Err(e) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(())
}

/// Restricts the server data directory (CA key, server key, tokens, client secrets) to
/// SYSTEM + Administrators + the current (teacher) account, removing inherited `Users` read
/// access (plan.md §5 step 1, OWASP A02/A05). Uses SIDs so it is locale-independent.
#[cfg(windows)]
pub fn restrict_data_dir_acl(dir: &Path) -> std::io::Result<()> {
    let dir_s = dir.to_string_lossy().to_string();
    let user = match (std::env::var("USERDOMAIN"), std::env::var("USERNAME")) {
        (Ok(d), Ok(u)) if !d.is_empty() && !u.is_empty() => format!("{d}\\{u}:(OI)(CI)F"),
        (_, Ok(u)) if !u.is_empty() => format!("{u}:(OI)(CI)F"),
        _ => String::new(),
    };
    let mut args: Vec<String> = vec![
        dir_s,
        "/inheritance:r".into(),
        "/grant:r".into(),
        "*S-1-5-18:(OI)(CI)F".into(),
        "*S-1-5-32-544:(OI)(CI)F".into(),
    ];
    if !user.is_empty() {
        args.push(user);
    }
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;
    let out = std::process::Command::new("icacls.exe")
        .args(&args)
        .creation_flags(CREATE_NO_WINDOW)
        .output()?;
    if out.status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!(
            "icacls başarısız: {}",
            String::from_utf8_lossy(&out.stderr).trim()
        )))
    }
}

#[cfg(not(windows))]
pub fn restrict_data_dir_acl(_dir: &Path) -> std::io::Result<()> {
    Ok(())
}

#[derive(Serialize, Deserialize)]
#[serde(default)]
struct PersistedConfig {
    lab_name: String,
    emergency_hotkey: String,
    emergency_hash: String,
    unlock_on_disconnect: bool,
    mcp_enabled: bool,
    mcp_bind: String,
    mcp_port: u16,
    mcp_screenshot_enabled: bool,
    mcp_exec_enabled: bool,
    broadcast_fps: u32,
    broadcast_mode: crate::broadcast::BroadcastMode,
    sites_version: u64,
    blocked_sites: Vec<String>,
    notes_seen_version: String,
}

impl Default for PersistedConfig {
    fn default() -> Self {
        Self {
            lab_name: crate::hub::DEFAULT_LAB_NAME.into(),
            emergency_hotkey: "Ctrl+Shift+F7".into(),
            emergency_hash: String::new(),
            unlock_on_disconnect: true,
            mcp_enabled: false,
            mcp_bind: "127.0.0.1".into(),
            mcp_port: 7081,
            mcp_screenshot_enabled: false,
            mcp_exec_enabled: false,
            broadcast_fps: 30,
            broadcast_mode: crate::broadcast::BroadcastMode::Auto,
            sites_version: 0,
            blocked_sites: Vec::new(),
            notes_seen_version: String::new(),
        }
    }
}

fn encode_json<T: Serialize>(val: &T) -> std::io::Result<Vec<u8>> {
    serde_json::to_vec_pretty(val)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))
}

const AUDIT_ROTATE_BYTES: u64 = 10 * 1024 * 1024; // 10 MiB per file, keep 3 files (.log, .log.1, .log.2)

fn rotate_audit_if_needed(path: &Path) -> std::io::Result<()> {
    let Ok(meta) = fs::metadata(path) else {
        return Ok(());
    };
    if meta.len() < AUDIT_ROTATE_BYTES {
        return Ok(());
    }
    let p1 = path.with_extension("log.1");
    let p2 = path.with_extension("log.2");
    if p2.exists() {
        let _ = fs::remove_file(&p2);
    }
    if p1.exists() {
        let _ = fs::rename(&p1, &p2);
    }
    fs::rename(path, &p1)
}

const PREFS_FILE: &str = "ui.json";

pub struct ServerStore {
    pub dir: PathBuf,
}

impl ServerStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    pub fn load_or_init(&self, default_lab_name: &str) -> std::io::Result<ServerHub> {
        fs::create_dir_all(&self.dir)?;
        // Secrets must never be written into a directory readable by student/standard users.
        restrict_data_dir_acl(&self.dir).map_err(|e| {
            std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                format!("{} izinleri kısıtlanamadı: {e}", self.dir.display()),
            )
        })?;
        let admin_path = self.dir.join("admin.token");
        let mcp_path = self.dir.join("mcp.token");
        let load_or_create_token = |path: &Path| -> std::io::Result<String> {
            if path.exists() {
                let t = fs::read_to_string(path)?.trim().to_owned();
                if t.len() >= 32 {
                    return Ok(t);
                }
            }
            let t = generate_token_hex();
            write_atomic(path, t.as_bytes())?;
            Ok(t)
        };
        let admin_token = load_or_create_token(&admin_path)?;
        let mcp_token = load_or_create_token(&mcp_path)?;

        let mut hub = ServerHub::new(default_lab_name, admin_token, mcp_token);

        let ca_crt = self.dir.join("ca.crt");
        let ca_key = self.dir.join("ca.key");
        if ca_crt.exists() && ca_key.exists() {
            let crt_pem = fs::read_to_string(&ca_crt)?;
            let key_pem = fs::read_to_string(&ca_key)?;
            hub.ca_sha256 = elab_pki::pem_cert_sha256_hex(&crt_pem)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
            hub.ca_cert_pem = crt_pem;
            hub.ca_key_pem = key_pem;
        } else {
            write_atomic(&ca_crt, hub.ca_cert_pem.as_bytes())?;
            write_atomic(&ca_key, hub.ca_key_pem.as_bytes())?;
        }

        let cfg_path = self.dir.join("config.json");
        if cfg_path.exists() {
            let raw = fs::read_to_string(&cfg_path)?;
            let cfg: PersistedConfig = serde_json::from_str(&raw)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("config.json bozuk: {e}")))?;
            hub.lab_name = cfg.lab_name;
            hub.emergency_hotkey = cfg.emergency_hotkey;
            hub.emergency_hash = cfg.emergency_hash;
            hub.unlock_on_disconnect = cfg.unlock_on_disconnect;
            hub.mcp_enabled = cfg.mcp_enabled;
            if !cfg.mcp_bind.trim().is_empty() {
                hub.mcp_bind = cfg.mcp_bind;
            }
            if cfg.mcp_port > 0 {
                hub.mcp_port = cfg.mcp_port;
            }
            hub.mcp_screenshot_enabled = cfg.mcp_screenshot_enabled;
            hub.mcp_exec_enabled = cfg.mcp_exec_enabled;
            hub.broadcast_fps = crate::broadcast::normalize_broadcast_fps(cfg.broadcast_fps);
            hub.broadcast_mode = cfg.broadcast_mode;
            hub.sites_version = cfg.sites_version;
            hub.blocked_sites = cfg.blocked_sites;
            hub.notes_seen_version = cfg.notes_seen_version;
        }

        let clients_path = self.dir.join("clients.json");
        if clients_path.exists() {
            let raw = fs::read_to_string(&clients_path)?;
            let hosts: BTreeMap<String, HostRecord> = serde_json::from_str(&raw)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("clients.json bozuk: {e}")))?;
            for (_, mut h) in hosts {
                h.online = false; // starts offline until mTLS client reconnects
                hub.upsert_host(h);
            }
        }

        let secrets_path = self.dir.join("client-secrets.json");
        if secrets_path.exists() {
            let raw = fs::read_to_string(&secrets_path)?;
            hub.client_secrets = serde_json::from_str(&raw).map_err(|e| {
                std::io::Error::new(std::io::ErrorKind::InvalidData, format!("client-secrets.json bozuk: {e}"))
            })?;
        }

        let layout_path = self.dir.join("layout.json");
        if layout_path.exists() {
            let raw = fs::read_to_string(&layout_path)?;
            hub.layout = serde_json::from_str(&raw)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, format!("layout.json bozuk: {e}")))?;
        }

        hub.prefs = fs::read(self.dir.join(PREFS_FILE))
            .ok()
            .and_then(|raw| serde_json::from_slice(&raw).ok())
            .unwrap_or_default();
        hub.prefs.lab_named = hub.lab_is_named();

        self.save_state(&hub)?;
        Ok(hub)
    }

    pub fn save_prefs(&self, prefs: &crate::lesson::TeacherPrefs) -> std::io::Result<()> {
        write_atomic(&self.dir.join(PREFS_FILE), &encode_json(prefs)?)
    }

    pub fn save_mcp_token(&self, token: &str) -> std::io::Result<()> {
        write_atomic(&self.dir.join("mcp.token"), token.as_bytes())
    }

    pub fn save_state(&self, hub: &ServerHub) -> std::io::Result<()> {
        let cfg = PersistedConfig {
            lab_name: hub.lab_name.clone(),
            emergency_hotkey: hub.emergency_hotkey.clone(),
            emergency_hash: hub.emergency_hash.clone(),
            unlock_on_disconnect: hub.unlock_on_disconnect,
            mcp_enabled: hub.mcp_enabled,
            mcp_bind: hub.mcp_bind.clone(),
            mcp_port: hub.mcp_port,
            mcp_screenshot_enabled: hub.mcp_screenshot_enabled,
            mcp_exec_enabled: hub.mcp_exec_enabled,
            broadcast_fps: crate::broadcast::normalize_broadcast_fps(hub.broadcast_fps),
            broadcast_mode: hub.broadcast_mode,
            sites_version: hub.sites_version,
            blocked_sites: hub.blocked_sites.clone(),
            notes_seen_version: hub.notes_seen_version.clone(),
        };
        write_atomic(&self.dir.join("config.json"), &encode_json(&cfg)?)?;
        write_atomic(&self.dir.join("clients.json"), &encode_json(&hub.hosts)?)?;
        write_atomic(&self.dir.join("layout.json"), &encode_json(&hub.layout)?)?;
        write_atomic(&self.dir.join("client-secrets.json"), &encode_json(&hub.client_secrets)?)?;
        Ok(())
    }

    /// Persists the (restored) CA pair and drops the server certificate issued by the previous
    /// CA so `load_or_issue_server_cert` re-issues it under the restored CA on next start.
    pub fn save_ca(&self, hub: &ServerHub) -> std::io::Result<()> {
        write_atomic(&self.dir.join("ca.crt"), hub.ca_cert_pem.as_bytes())?;
        write_atomic(&self.dir.join("ca.key"), hub.ca_key_pem.as_bytes())?;
        let _ = fs::remove_file(self.dir.join("server.crt"));
        let _ = fs::remove_file(self.dir.join("server.key"));
        Ok(())
    }

    pub fn append_audit(&self, entry: &AuditEntry) -> std::io::Result<()> {
        fs::create_dir_all(&self.dir)?;
        let path = self.dir.join("audit.log");
        // Best effort: a log held open by another program must not cost the entry (OWASP A09).
        let _ = rotate_audit_if_needed(&path);
        let mut f = OpenOptions::new().create(true).append(true).open(&path)?;
        let line = serde_json::to_string(entry)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        writeln!(f, "{line}")?;
        Ok(())
    }

    /// Loads or generates the teacher server TLS certificate signed by `ca`.
    pub fn load_or_issue_server_cert(
        &self,
        ca: &elab_pki::LabCa,
        hostname: &str,
    ) -> std::io::Result<(String, String)> {
        let crt_path = self.dir.join("server.crt");
        let key_path = self.dir.join("server.key");
        if crt_path.exists() && key_path.exists() {
            return Ok((fs::read_to_string(&crt_path)?, fs::read_to_string(&key_path)?));
        }
        let issued = ca
            .issue_server_cert(hostname)
            .map_err(|e| std::io::Error::other(e.to_string()))?;
        write_atomic(&crt_path, issued.cert_pem.as_bytes())?;
        write_atomic(&key_path, issued.key_pem.as_bytes())?;
        Ok((issued.cert_pem, issued.key_pem))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn release_notes_count_as_seen_only_on_a_new_installation() {
        let old_config: PersistedConfig = serde_json::from_str(r#"{"lab_name":"Lab"}"#).unwrap();
        assert_eq!(old_config.notes_seen_version, "");
        assert_eq!(ServerHub::new("Lab", "adm", "mcp").notes_seen_version, env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn atomic_write_and_audit_append_persist_cleanly() {
        let dir = std::env::temp_dir().join(format!("elab-store-test-{}", uuid::Uuid::new_v4()));
        let store = ServerStore::new(dir.clone());
        let file = dir.join("nested").join("data.txt");
        let sibling_tmp = dir.join("nested").join("data.tmp");
        fs::create_dir_all(dir.join("nested")).unwrap();
        fs::write(&sibling_tmp, b"korunmali").unwrap();
        write_atomic(&file, b"merhaba-lab").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"merhaba-lab");
        assert_eq!(fs::read(&sibling_tmp).unwrap(), b"korunmali");
        write_atomic(&file, b"guncel-lab").unwrap();
        assert_eq!(fs::read(&file).unwrap(), b"guncel-lab");
        let dir_target = dir.join("nested").join("klasor");
        fs::create_dir(&dir_target).unwrap();
        assert!(write_atomic(&dir_target, b"x").is_err());
        let leftover: Vec<_> = fs::read_dir(dir.join("nested"))
            .unwrap()
            .flatten()
            .filter(|e| e.file_name().to_string_lossy().ends_with(".lktmp"))
            .collect();
        assert!(leftover.is_empty());

        let entry = AuditEntry {
            timestamp: "2026-12-16T10:00:00Z".into(),
            actor: "admin:cli".into(),
            action: "lock".into(),
            targets: vec!["PC-01".into()],
            result: "ok".into(),
        };
        store.append_audit(&entry).unwrap();
        let raw = fs::read_to_string(dir.join("audit.log")).unwrap();
        let parsed: AuditEntry = serde_json::from_str(raw.trim()).unwrap();
        assert_eq!(parsed.actor, "admin:cli");
        assert_eq!(parsed.action, "lock");

        let _ = fs::remove_dir_all(&dir);
    }
}
