// SPDX-License-Identifier: GPL-3.0-or-later
//! Localhost-only management REST API (`127.0.0.1:7080`) with constant-time Bearer token auth,
//! Host-header DNS-rebinding defense, 64 KB body limit, live session dispatch, and narrow MCP scope.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use axum::body::Body;
use axum::extract::{DefaultBodyLimit, Path, State};
use axum::http::{HeaderMap, Response, StatusCode, header};
use axum::routing::{delete, get, post, put};
use axum::{Json, Router};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use elab_pki::constant_time_eq;
use elab_proto::messages::{
    ClientAction, CollectNaming, FxGetHeader, OverwritePolicy, PowerKind,
};
use elab_proto::validate::ensure_not_system_folder;
use elab_proto::{Frame, FrameKind};
use serde::{Deserialize, Serialize};
use tokio::sync::Mutex;
use uuid::Uuid;

use crate::audit::AuditEntry;
use crate::files::{ActiveCollectJob, CollectSlot, LocalFile, TransferPhase};
use crate::hub::{HubError, LayoutPosition, ServerHub, TargetSelector};
use crate::store::ServerStore;
use crate::transport::{LiveSessions, wake_all_with_mask};

pub const MAX_API_BODY_BYTES: usize = 64 * 1024;

/// 256-bit random AES-GCM session key for a screen-show broadcast (a UUID has only 122 random
/// bits and is not meant as key material).
pub fn new_show_session_key_b64() -> String {
    use rand::RngCore;
    let mut key = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut key);
    B64.encode(key)
}
/// `.lkb` import carries the whole host table base64-encoded; 64 KB is too small for a full lab.
pub const MAX_BACKUP_BODY_BYTES: usize = 4 * 1024 * 1024;

/// Actions an MCP agent may request at all (plan.md §9.2). Everything else — freeze setup /
/// servicing / teardown / commit, folder clear, uninstall, updates — is refused (allowlist,
/// not denylist, so new actions are closed to MCP by default).
const MCP_ALLOWED_ACTIONS: &[&str] = &[
    "lock", "unlock", "message", "wake", "bench", "shutdown", "reboot", "show_start",
    "show_stop", "freeze_on", "freeze_off", "usb_block", "usb_unblock", "internet_off",
    "internet_on", "sites_on", "sites_off", "sites_check", "exec",
];

/// Complete set of implemented `/api/actions` verbs. Unknown action names are rejected with
/// `400 BAD_REQUEST` instead of returning a fake `ok: true, dispatched: 0` (`AGENTS.md` §5.6).
const KNOWN_ACTIONS: &[&str] = &[
    "lock", "unlock", "message", "wake", "bench", "shutdown", "reboot", "show_start",
    "show_stop", "freeze_setup", "freeze_on", "freeze_off", "freeze_volumes",
    "freeze_commit", "freeze_exclude", "freeze_teardown", "folder_clear", "usb_block",
    "usb_unblock", "internet_off", "internet_on", "sites_on", "sites_off",
    "sites_check", "uninstall", "exec",
];

/// MCP actions that always wait for teacher approval, regardless of target count (plan.md §8, §9.2).
/// Everything that lifts a restriction is here: the agent reads names chosen by students
/// (`list_hosts`), which may try to talk it into unlocking a PC.
const MCP_APPROVAL_ACTIONS: &[&str] = &[
    "shutdown", "reboot", "freeze_on", "freeze_off", "show_start", "unlock", "internet_on",
    "usb_unblock", "sites_off", "exec",
];

#[derive(Clone)]
pub struct SharedHub {
    pub hub: Arc<Mutex<ServerHub>>,
    pub sessions: Arc<Mutex<LiveSessions>>,
    pub store: Option<Arc<ServerStore>>,
}

impl SharedHub {
    /// Pure in-memory state (zero disk writes, zero OS sockets).
    #[cfg(test)]
    pub fn in_memory(hub: Arc<Mutex<ServerHub>>) -> Self {
        Self {
            hub,
            sessions: Arc::new(Mutex::new(LiveSessions::default())),
            store: None,
        }
    }

    pub fn live(
        hub: Arc<Mutex<ServerHub>>,
        sessions: Arc<Mutex<LiveSessions>>,
        store: Arc<ServerStore>,
    ) -> Self {
        Self { hub, sessions, store: Some(store) }
    }

    pub(crate) fn persist(&self, hub: &ServerHub) {
        if let Some(store) = &self.store {
            let _ = store.save_state(hub);
            if let Some(last) = hub.audit.recent(1).last() {
                let _ = store.append_audit(last);
            }
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AuthRole {
    Admin,
    Mcp,
}

fn check_host_header(headers: &HeaderMap) -> Result<(), StatusCode> {
    let Some(host) = headers.get(header::HOST).and_then(|v| v.to_str().ok()) else {
        return Err(StatusCode::BAD_REQUEST);
    };
    let h = host.trim().to_ascii_lowercase();
    let allowed = h == "127.0.0.1"
        || h.starts_with("127.0.0.1:")
        || h == "localhost"
        || h.starts_with("localhost:")
        || h == "[::1]"
        || h.starts_with("[::1]:");
    if allowed { Ok(()) } else { Err(StatusCode::FORBIDDEN) }
}

/// Files per job, the same limit the client enforces (OWASP A04). Their size is not limited.
pub const MAX_SEND_FILES: usize = 500;
const OUTDATED_CLIENT_MSG: &str = "PC'nin istemci sürümü bu kadar çok dosyayı desteklemiyor (istemciyi güncelleyin)";

/// Sanitizes the informational `x-lab-actor` header to prevent log/CRLF injection and actor spoofing
/// (OWASP A09). The authenticated role (`admin:`) always precedes the client label.
fn sanitize_actor_label(raw: &str) -> Option<String> {
    let t = raw.trim();
    if t.is_empty() || t.len() > 32 {
        return None;
    }
    if t.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-')) {
        Some(t.to_owned())
    } else {
        None
    }
}

fn authenticate(headers: &HeaderMap, hub: &ServerHub) -> Result<(AuthRole, String), StatusCode> {
    check_host_header(headers)?;
    let Some(auth) = headers.get(header::AUTHORIZATION).and_then(|v| v.to_str().ok()) else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    let Some(token) = auth.strip_prefix("Bearer ") else {
        return Err(StatusCode::UNAUTHORIZED);
    };
    let label = headers
        .get("x-lab-actor")
        .and_then(|v| v.to_str().ok())
        .and_then(sanitize_actor_label);
    if constant_time_eq(token.as_bytes(), hub.admin_token.as_bytes()) {
        let actor = label.map_or_else(|| "admin".to_owned(), |l| format!("admin:{l}"));
        Ok((AuthRole::Admin, actor))
    } else if constant_time_eq(token.as_bytes(), hub.mcp_token.as_bytes()) {
        Ok((AuthRole::Mcp, "mcp".into()))
    } else {
        Err(StatusCode::UNAUTHORIZED)
    }
}

pub fn build_router(hub: SharedHub) -> Router {
    Router::new()
        .route("/api/info", get(get_info))
        .route("/api/hosts", get(get_hosts))
        .route("/api/hosts/{id}", delete(revoke_host))
        .route("/api/hosts/{id}/screenshot", get(get_screenshot))
        .route("/api/hosts/{id}/thumb", get(get_thumb))
        .route("/api/hosts/{id}/uninstall-code", post(post_uninstall_code))
        .route("/api/enroll", get(get_enroll).post(open_enroll).delete(close_enroll))
        .route("/api/actions", post(post_action))
        .route("/api/alerts", get(get_alerts))
        .route("/api/audit", get(get_audit))
        .route("/api/sites", get(get_sites).put(put_sites))
        .route("/api/layout", get(get_layout).put(put_layout))
        .route("/api/approvals/{id}", get(get_approval))
        .route("/api/approvals/{id}/decide", post(post_decide_approval))
        .route("/api/files/send", post(post_files_send))
        .route("/api/files/collect", post(post_files_collect))
        .route("/api/files/collect/{id}", get(get_files_collect_status))
        .route("/api/backup/export", post(post_backup_export))
        .route("/api/update", get(get_update))
        .route("/api/update/clients", post(post_update_clients).delete(delete_update_clients))
        .route("/api/update/check", post(post_update_check))
        .route("/api/update/channel", put(put_update_channel))
        .route("/api/update/restart", post(post_update_restart))
        .route("/api/settings/emergency", post(post_settings_emergency))
        .route(
            "/api/backup/import",
            post(post_backup_import).layer(DefaultBodyLimit::max(MAX_BACKUP_BODY_BYTES)),
        )
        .layer(DefaultBodyLimit::max(MAX_API_BODY_BYTES))
        .with_state(hub)
}

#[derive(Serialize)]
struct InfoResp {
    version: &'static str,
    protocol_version: u16,
    lab_name: String,
    ca_sha256: String,
    broadcast_active: bool,
    emergency_configured: bool,
    mcp_screenshot_enabled: bool,
    hosts_total: usize,
    hosts_online: usize,
}

async fn get_info(State(st): State<SharedHub>, headers: HeaderMap) -> Result<Json<InfoResp>, StatusCode> {
    let hub = st.hub.lock().await;
    authenticate(&headers, &hub)?;
    let online = hub.hosts.values().filter(|h| h.online).count();
    Ok(Json(InfoResp {
        version: env!("CARGO_PKG_VERSION"),
        protocol_version: hub.protocol_version(),
        lab_name: hub.lab_name.clone(),
        ca_sha256: hub.ca_sha256.clone(),
        broadcast_active: hub.broadcast_active,
        emergency_configured: !hub.emergency_hash.is_empty(),
        mcp_screenshot_enabled: hub.mcp_screenshot_enabled,
        hosts_total: hub.hosts.len(),
        hosts_online: online,
    }))
}

pub(crate) async fn get_hosts(
    State(st): State<SharedHub>,
    headers: HeaderMap,
) -> Result<Json<Vec<crate::hub::HostRecord>>, StatusCode> {
    let hub = st.hub.lock().await;
    authenticate(&headers, &hub)?;
    Ok(Json(hub.hosts.values().cloned().collect()))
}

async fn revoke_host(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, StatusCode> {
    let actor = {
        let hub = st.hub.lock().await;
        let (role, actor) = authenticate(&headers, &hub)?;
        if role == AuthRole::Mcp {
            return Err(StatusCode::FORBIDDEN);
        }
        actor
    };
    revoke_live_host(&st, &actor, &id).await.map_err(|_| StatusCode::NOT_FOUND)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Removes a PC from the class: its certificate is refused from now on, its connection ends and
/// what it was part of (broadcast, file work, remote view) stops.
pub async fn revoke_live_host(st: &SharedHub, actor: &str, id: &str) -> Result<(), HubError> {
    {
        let mut hub = st.hub.lock().await;
        hub.revoke_host(actor, id)?;
        st.persist(&hub);
    }
    let mut stop_broadcast_targets: Vec<crate::transport::ClientTx> = Vec::new();
    let mut stopped_student_broadcast = false;
    {
        let mut s = st.sessions.lock().await;
        if let Some(tx) = s.senders.remove(id) {
            let _ = tx.shutdown.send(true);
        }
        if s.broadcast
            .as_ref()
            .is_some_and(|b| b.source_host_id.as_deref() == Some(id))
        {
            let _ = s.broadcast.take();
            stopped_student_broadcast = true;
            stop_broadcast_targets = s.senders.values().cloned().collect();
        } else if let Some(active) = s.broadcast.as_ref()
            && let Some(sender) = active.sender.as_ref()
        {
            sender.set_unicast_peers(crate::transport::collect_broadcast_peer_ips(
                &s.senders,
                &active.excluded_hosts,
            ));
        }
        s.thumbs.remove(id);
        s.fail_file_work(id);
        let _ = s.remote.on_disconnect(id);
    }
    if stopped_student_broadcast {
        let mut hub = st.hub.lock().await;
        hub.broadcast_active = false;
        hub.audit.record(actor, "broadcast.source_revoked", vec![id.to_owned()], "stopped");
        st.persist(&hub);
        drop(hub);
        crate::transport::send_show_stop(stop_broadcast_targets).await;
    }
    Ok(())
}

pub(crate) async fn get_screenshot(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let mut hub = st.hub.lock().await;
    let (role, actor) = authenticate(&headers, &hub)?;
    if role == AuthRole::Mcp && !hub.mcp_screenshot_enabled {
        return Err(StatusCode::FORBIDDEN);
    }
    if !hub.hosts.contains_key(&id) {
        return Err(StatusCode::NOT_FOUND);
    }
    hub.audit.record(actor, "screenshot", vec![id.clone()], "ok");
    st.persist(&hub);
    drop(hub);

    let tx = st.sessions.lock().await.senders.get(&id).cloned();
    let dispatched = if let Some(tx) = tx {
        tx.send_action(ClientAction::Screenshot).await.is_ok()
    } else {
        false
    };
    Ok(Json(serde_json::json!({ "host": id, "status": "requested", "dispatched": dispatched })))
}

async fn get_thumb(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Response<Body>, StatusCode> {
    {
        let hub = st.hub.lock().await;
        let (role, _) = authenticate(&headers, &hub)?;
        if role == AuthRole::Mcp && !hub.mcp_screenshot_enabled {
            return Err(StatusCode::FORBIDDEN);
        }
        if !hub.hosts.contains_key(&id) {
            return Err(StatusCode::NOT_FOUND);
        }
    }
    let bytes = st.sessions.lock().await.thumbs.get(&id).cloned();
    match bytes {
        Some(jpg) if !jpg.is_empty() => Response::builder()
            .status(StatusCode::OK)
            .header(header::CONTENT_TYPE, "image/jpeg")
            .body(Body::from(jpg.to_vec()))
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR),
        _ => Response::builder()
            .status(StatusCode::NO_CONTENT)
            .body(Body::empty())
            .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR),
    }
}

/// Shared offline 10-minute uninstall-code issuer used by both `POST /api/hosts/{id}/uninstall-code`
/// and `server-ui` Inspector. Never exposes the underlying per-host secret (`AGENTS.md` §5.5).
pub fn issue_uninstall_code_for_host(
    st: &SharedHub,
    hub: &mut ServerHub,
    actor: &str,
    id: &str,
) -> Result<(String, i64), StatusCode> {
    if !hub.hosts.contains_key(id) {
        return Err(StatusCode::NOT_FOUND);
    }
    let Some(secret) = hub.client_secrets.get(id).cloned() else {
        return Err(StatusCode::CONFLICT); // enrolled before uninstall secrets existed: re-enroll
    };
    let now = chrono::Utc::now().timestamp();
    let window_end = elab_pki::uninstall_window_end(now);
    let code = elab_pki::compute_uninstall_code(&secret, id, window_end);
    let valid_until = window_end + elab_pki::UNINSTALL_CODE_WINDOW_SECS;
    hub.audit.record(actor, "uninstall_code.issued", vec![id.to_owned()], "window=600s");
    st.persist(hub);
    Ok((code, valid_until))
}

async fn post_uninstall_code(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let mut hub = st.hub.lock().await;
    let (role, actor) = authenticate(&headers, &hub)?;
    if role == AuthRole::Mcp {
        return Err(StatusCode::FORBIDDEN);
    }
    let (code, valid_until_unix) = issue_uninstall_code_for_host(&st, &mut hub, &actor, &id)?;
    Ok(Json(serde_json::json!({
        "host": id,
        "code": code,
        "valid_until_unix": valid_until_unix
    })))
}

async fn get_enroll(State(st): State<SharedHub>, headers: HeaderMap) -> Result<Json<serde_json::Value>, StatusCode> {
    let mut hub = st.hub.lock().await;
    let (role, _) = authenticate(&headers, &hub)?;
    if role == AuthRole::Mcp {
        return Err(StatusCode::FORBIDDEN);
    }
    let code = hub.enroll.active_code().map(str::to_owned);
    Ok(Json(serde_json::json!({ "open": code.is_some(), "code": code })))
}

async fn open_enroll(State(st): State<SharedHub>, headers: HeaderMap) -> Result<Json<serde_json::Value>, StatusCode> {
    let mut hub = st.hub.lock().await;
    let (role, actor) = authenticate(&headers, &hub)?;
    if role == AuthRole::Mcp {
        return Err(StatusCode::FORBIDDEN);
    }
    let code = hub.enroll.open();
    hub.audit.record(actor, "enroll.open", vec![], "ok");
    st.persist(&hub);
    Ok(Json(serde_json::json!({ "open": true, "code": code })))
}

async fn close_enroll(State(st): State<SharedHub>, headers: HeaderMap) -> Result<StatusCode, StatusCode> {
    let mut hub = st.hub.lock().await;
    let (role, actor) = authenticate(&headers, &hub)?;
    if role == AuthRole::Mcp {
        return Err(StatusCode::FORBIDDEN);
    }
    hub.enroll.close();
    hub.audit.record(actor, "enroll.close", vec![], "ok");
    st.persist(&hub);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub(crate) struct ActionReq {
    action: String,
    targets: TargetSelector,
    #[serde(default)]
    dry_run: bool,
    #[serde(default)]
    params: serde_json::Value,
}

fn normalize_uwf_drive(raw: &str) -> Result<String, &'static str> {
    let t = raw.trim().to_ascii_uppercase();
    let b = t.as_bytes();
    if b.len() == 2 && b[0].is_ascii_uppercase() && b[1] == b':' {
        Ok(t)
    } else {
        Err("birim adı X: biçiminde olmalı")
    }
}

fn validate_uwf_abs_path(raw: &str) -> Result<(), &'static str> {
    let p = raw.trim();
    let b = p.as_bytes();
    if p.is_empty() || p.len() > 260 || p.chars().any(|c| c.is_control() || c == '"') {
        return Err("geçersiz dosya yolu");
    }
    if p.contains("..") {
        return Err("yolda '..' kullanılamaz");
    }
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || (b[2] != b'\\' && b[2] != b'/') {
        return Err("yol tam sürücü yolu olmalı");
    }
    Ok(())
}

fn validate_uwf_reg_key(raw: &str) -> Result<(), &'static str> {
    let k = raw.trim();
    if k.is_empty() || k.len() > 260 || k.chars().any(|c| c.is_control() || c == '"') {
        return Err("geçersiz kayıt anahtarı");
    }
    // Collapse repeated backslashes (e.g. `HKLM\\SAM`) before hive/security checks (OWASP A03/A04).
    let mut up = k.to_ascii_uppercase();
    while up.contains(r"\\") {
        up = up.replace(r"\\", r"\");
    }
    let valid_hive = ["HKLM", "HKCU", "HKCR", "HKU", "HKCC"]
        .iter()
        .any(|h| up.starts_with(h) && up.as_bytes().get(h.len()) == Some(&b'\\'));
    if !valid_hive {
        return Err("kayıt anahtarı HKLM\\... biçiminde olmalı");
    }
    // Block committing sensitive Windows credential/security hives out of the UWF overlay (OWASP A03/A04).
    const FORBIDDEN_HIVES: &[&str] = &[
        r"HKLM\SAM",
        r"HKLM\SECURITY",
        r"HKLM\SYSTEM\CURRENTCONTROLSET\CONTROL\LSA",
    ];
    let is_controlset_lsa = up
        .strip_prefix(r"HKLM\SYSTEM\CONTROLSET")
        .and_then(|rest| rest.split_once('\\'))
        .is_some_and(|(num, tail)| {
            !num.is_empty()
                && num.bytes().all(|b| b.is_ascii_digit())
                && (tail == r"CONTROL\LSA" || tail.starts_with(r"CONTROL\LSA\"))
        });
    if is_controlset_lsa
        || FORBIDDEN_HIVES
            .iter()
            .any(|f| up == *f || up.starts_with(&format!("{f}\\")))
    {
        return Err("güvenlik kayıt kovanları kalıcılaştırılamaz");
    }
    Ok(())
}

/// Validates sensitive action parameters on the server before dispatching or queueing (OWASP A03/A04).
fn validate_action_params(action: &str, params: &serde_json::Value) -> Result<(), &'static str> {
    match action {
        "freeze_commit" => {
            let path = params.get("path").and_then(|v| v.as_str());
            let reg_key = params.get("reg_key").and_then(|v| v.as_str());
            if path.is_none() && reg_key.is_none() {
                return Err("freeze_commit için path veya reg_key zorunludur");
            }
            if let Some(p) = path {
                validate_uwf_abs_path(p)?;
            }
            if let Some(rk) = reg_key {
                validate_uwf_reg_key(rk)?;
            }
            Ok(())
        }
        "freeze_exclude" => {
            let path = params
                .get("path")
                .and_then(|v| v.as_str())
                .ok_or("freeze_exclude için path zorunludur")?;
            // `add` must be explicit: a missing flag must not silently mean "add an exclusion".
            if params.get("add").and_then(|v| v.as_bool()).is_none() {
                return Err("freeze_exclude için add (true | false) zorunludur");
            }
            validate_uwf_abs_path(path)
        }
        "freeze_volumes" => {
            let mut frozen = Vec::new();
            if let Some(arr) = params.get("dondur").and_then(|v| v.as_array()) {
                for v in arr {
                    let s = v.as_str().ok_or("geçersiz birim öğesi")?;
                    frozen.push(normalize_uwf_drive(s)?);
                }
            }
            let mut open = Vec::new();
            if let Some(arr) = params.get("acik").and_then(|v| v.as_array()) {
                for v in arr {
                    let s = v.as_str().ok_or("geçersiz birim öğesi")?;
                    let vol = normalize_uwf_drive(s)?;
                    if vol == "C:" {
                        return Err("C: koruması freeze_volumes ile kapatılamaz");
                    }
                    if frozen.contains(&vol) {
                        return Err("aynı birim hem dondur hem acik olamaz");
                    }
                    open.push(vol);
                }
            }
            if frozen.is_empty() && open.is_empty() {
                return Err("freeze_volumes için en az bir birim gerekli");
            }
            Ok(())
        }
        "freeze_setup" => {
            let mut frozen = std::collections::BTreeSet::new();
            if let Some(arr) = params.get("dondur").and_then(|v| v.as_array()) {
                for v in arr {
                    let s = v.as_str().ok_or("geçersiz birim öğesi")?;
                    frozen.insert(normalize_uwf_drive(s)?);
                }
            }
            if let Some(arr) = params.get("acik").and_then(|v| v.as_array()) {
                for v in arr {
                    let s = v.as_str().ok_or("geçersiz birim öğesi")?;
                    let drv = normalize_uwf_drive(s)?;
                    if drv == "C:" {
                        return Err("C: kurulumda açık bırakılamaz");
                    }
                    if frozen.contains(&drv) {
                        return Err("aynı birim hem 'dondur' hem 'acik' listesinde olamaz");
                    }
                }
            }
            Ok(())
        }
        "bench" => {
            if matches!(bench_op(params), "lock" | "thumb" | "screenshot") {
                Ok(())
            } else {
                Err("bench için op lock | thumb | screenshot olmalı")
            }
        }
        "exec" => {
            let program = params
                .get("program")
                .and_then(|v| v.as_str())
                .ok_or("exec için program zorunludur")?;
            let args: Vec<String> = match params.get("args") {
                None | Some(serde_json::Value::Null) => Vec::new(),
                Some(serde_json::Value::Array(arr)) => arr
                    .iter()
                    .map(|v| v.as_str().map(str::to_owned).ok_or("exec args yalnız metin dizisi olmalı"))
                    .collect::<Result<Vec<_>, _>>()?,
                Some(_) => return Err("exec args dizi olmalı"),
            };
            let timeout_s = params
                .get("timeout_s")
                .and_then(|v| v.as_u64())
                .map(|n| u16::try_from(n).unwrap_or(u16::MAX))
                .unwrap_or(30);
            elab_proto::validate::validate_exec(program, &args, timeout_s)
        }
        _ => Ok(()),
    }
}

fn bench_op(params: &serde_json::Value) -> &str {
    params.get("op").and_then(|v| v.as_str()).unwrap_or("lock")
}

fn build_client_action(
    action: &str,
    params: &serde_json::Value,
    hub: &ServerHub,
) -> Option<ClientAction> {
    match action {
        "lock" => Some(ClientAction::Lock {
            text: params.get("text").and_then(|v| v.as_str()).map(str::to_owned),
        }),
        "unlock" => Some(ClientAction::Unlock),
        "message" => Some(ClientAction::Message {
            text: params.get("text").and_then(|v| v.as_str()).unwrap_or("").to_owned(),
            timeout_s: params
                .get("timeout")
                .and_then(|v| v.as_u64())
                .map(|n| u32::try_from(n).unwrap_or(u32::MAX)),
        }),
        "shutdown" => Some(ClientAction::Power { kind: PowerKind::Shutdown }),
        "reboot" => Some(ClientAction::Power { kind: PowerKind::Reboot }),
        "freeze_setup" => {
            let mut volumes = BTreeMap::new();
            volumes.insert("C:".into(), true);
            if let Some(arr) = params.get("dondur").and_then(|v| v.as_array()) {
                for v in arr.iter().filter_map(|x| x.as_str()) {
                    volumes.insert(v.trim().to_ascii_uppercase(), true);
                }
            }
            if let Some(arr) = params.get("acik").and_then(|v| v.as_array()) {
                for v in arr.iter().filter_map(|x| x.as_str()) {
                    volumes.insert(v.trim().to_ascii_uppercase(), false);
                }
            }
            let folder_size_mb = params
                .get("folder_size_mb")
                .and_then(|v| v.as_u64())
                .map(|n| u32::try_from(n).unwrap_or(u32::MAX))
                .unwrap_or(1024);
            Some(ClientAction::FreezeSetup { volumes, folder_size_mb })
        }
        "freeze_on" => Some(ClientAction::FreezeSet {
            enabled: true,
            reboot: params.get("reboot").and_then(|v| v.as_bool()).unwrap_or(false),
        }),
        "freeze_off" => Some(ClientAction::FreezeSet {
            enabled: false,
            reboot: params.get("reboot").and_then(|v| v.as_bool()).unwrap_or(false),
        }),
        "freeze_volumes" => {
            let mut volumes = BTreeMap::new();
            if let Some(arr) = params.get("dondur").and_then(|v| v.as_array()) {
                for v in arr.iter().filter_map(|x| x.as_str()) {
                    volumes.insert(v.trim().to_ascii_uppercase(), true);
                }
            }
            if let Some(arr) = params.get("acik").and_then(|v| v.as_array()) {
                for v in arr.iter().filter_map(|x| x.as_str()) {
                    volumes.insert(v.trim().to_ascii_uppercase(), false);
                }
            }
            if volumes.is_empty() {
                None
            } else {
                Some(ClientAction::FreezeVolumes { volumes })
            }
        }
        "freeze_commit" => Some(ClientAction::FreezeCommit {
            path: params.get("path").and_then(|v| v.as_str()).map(str::to_owned),
            reg_key: params.get("reg_key").and_then(|v| v.as_str()).map(str::to_owned),
        }),
        "freeze_exclude" => {
            let path = params.get("path").and_then(|v| v.as_str())?.to_owned();
            let add = params.get("add").and_then(|v| v.as_bool())?;
            Some(ClientAction::FreezeExclude { add, path })
        }
        "freeze_teardown" => Some(ClientAction::FreezeTeardown),
        "folder_clear" => Some(ClientAction::FolderClear),
        "usb_block" => Some(ClientAction::UsbSet { blocked: true }),
        "usb_unblock" => Some(ClientAction::UsbSet { blocked: false }),
        "internet_off" => Some(ClientAction::InternetSet {
            blocked: true,
            teacher_ip: params
                .get("teacher_ip")
                .and_then(|v| v.as_str())
                .unwrap_or("127.0.0.1")
                .to_owned(),
            proxy_addr: params.get("proxy_addr").and_then(|v| v.as_str()).map(str::to_owned),
        }),
        "internet_on" => Some(ClientAction::InternetSet {
            blocked: false,
            teacher_ip: String::new(),
            proxy_addr: None,
        }),
        "sites_on" => Some(ClientAction::SitesSet {
            enabled: true,
            version: hub.sites_version,
            domains: hub.blocked_sites.clone(),
        }),
        "sites_off" => Some(ClientAction::SitesSet {
            enabled: false,
            version: hub.sites_version,
            domains: Vec::new(),
        }),
        "sites_check" => Some(ClientAction::SitesCheck),
        "uninstall" => Some(ClientAction::Uninstall {
            restore: params.get("restore").and_then(|v| v.as_bool()).unwrap_or(false),
        }),
        "exec" => {
            let program = params.get("program").and_then(|v| v.as_str())?.trim().to_owned();
            let args = params
                .get("args")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.as_str().map(str::to_owned))
                        .collect()
                })
                .unwrap_or_default();
            let timeout_s = params
                .get("timeout_s")
                .and_then(|v| v.as_u64())
                .map(|n| u16::try_from(n).unwrap_or(30).clamp(1, elab_proto::validate::EXEC_MAX_TIMEOUT_S))
                .unwrap_or(30);
            Some(ClientAction::Exec { program, args, timeout_s })
        }
        _ => None,
    }
}

async fn dispatch_live_action(
    st: &SharedHub,
    actor: &str,
    action: &str,
    targets: &[String],
    params: &serde_json::Value,
) -> (usize, usize) {
    let (client_action, wol_macs) = {
        let mut hub = st.hub.lock().await;
        match action {
            "lock" => {
                for id in targets {
                    if let Some(h) = hub.hosts.get_mut(id)
                        && h.online
                    {
                        h.locked = true;
                    }
                }
            }
            "unlock" => {
                for id in targets {
                    if let Some(h) = hub.hosts.get_mut(id) {
                        h.locked = false;
                    }
                }
            }
            "usb_block" => {
                for id in targets {
                    if let Some(h) = hub.hosts.get_mut(id) {
                        h.usb_blocked = true;
                    }
                }
            }
            "usb_unblock" => {
                for id in targets {
                    if let Some(h) = hub.hosts.get_mut(id) {
                        h.usb_blocked = false;
                    }
                }
            }
            "internet_off" => {
                for id in targets {
                    if let Some(h) = hub.hosts.get_mut(id) {
                        h.internet_blocked = true;
                    }
                }
            }
            "internet_on" => {
                for id in targets {
                    if let Some(h) = hub.hosts.get_mut(id) {
                        h.internet_blocked = false;
                    }
                }
            }
            "sites_on" => {
                let ver = hub.sites_version;
                for id in targets {
                    if let Some(h) = hub.hosts.get_mut(id) {
                        h.sites_enabled = true;
                        h.sites_applied_version = ver;
                    }
                }
            }
            "sites_off" => {
                for id in targets {
                    if let Some(h) = hub.hosts.get_mut(id) {
                        h.sites_enabled = false;
                    }
                }
            }
            "show_start" => hub.broadcast_active = true,
            "show_stop" => hub.broadcast_active = false,
            _ => {}
        }
        let macs: Vec<_> = if action == "wake" {
            targets
                .iter()
                .filter_map(|id| {
                    let h = hub.hosts.get(id)?;
                    Some((h.wol_target()?, h.wol_netmask()))
                })
                .collect()
        } else {
            Vec::new()
        };
        let effective_params = if actor == "mcp" {
            let mut filtered = params.clone();
            if let Some(obj) = filtered.as_object_mut() {
                obj.remove("teacher_ip");
                obj.remove("proxy_addr");
                obj.remove("multicast_group");
            }
            filtered
        } else {
            params.clone()
        };
        let ca = build_client_action(action, &effective_params, &hub);
        let result = if action == "wake" {
            crate::wol::wake_note(targets.len() - macs.len(), targets.len())
        } else {
            st.sessions.lock().await.reach_note(targets)
        };
        hub.audit.record(actor, action, targets.to_vec(), result);
        st.persist(&hub);
        (ca, macs)
    };

    let mut dispatched = 0usize;
    let mut offline = 0usize;

    if action == "wake" {
        // Without a store (tests) nothing goes out on the network.
        let sent = if st.store.is_some() { wake_all_with_mask(wol_macs).await } else { 0 };
        return (sent, targets.len().saturating_sub(sent));
    }

    if action == "show_start" || action == "show_stop" {
        let (frame, senders, dropouts) = {
            let mut hub = st.hub.lock().await;
            let mut s = st.sessions.lock().await;
            let dropouts = if action == "show_start" && hub.broadcast_active {
                crate::transport::show_dropouts(&s, targets)
            } else {
                Vec::new()
            };
            let frame = if action == "show_start" {
                let windowed = params.get("windowed").and_then(|v| v.as_bool()).unwrap_or(false);
                let group_override = if actor == "mcp" {
                    None
                } else {
                    params.get("multicast_group").and_then(|v| v.as_str())
                };
                let msg = crate::transport::start_live_broadcast(
                    &mut hub,
                    &mut s,
                    windowed,
                    group_override,
                    Some(targets),
                );
                Frame {
                    kind: FrameKind::ShowStart,
                    header_json: serde_json::to_string(&msg).unwrap_or_default(),
                    payload: Vec::new(),
                }
            } else {
                crate::transport::stop_live_broadcast(&mut hub, &mut s);
                Frame {
                    kind: FrameKind::ShowStop,
                    header_json: "{}".into(),
                    payload: Vec::new(),
                }
            };
            let senders: Vec<_> = if action == "show_stop" {
                s.senders.values().cloned().collect()
            } else {
                // Older clients cannot check the teacher's signature (they count as not reached).
                targets.iter().filter_map(|id| s.senders.get(id)).filter(|tx| tx.signed_stream).cloned().collect()
            };
            (frame, senders, dropouts)
        };
        crate::transport::send_show_stop(dropouts).await;
        offline = targets.len().saturating_sub(senders.len());
        dispatched = crate::transport::send_frame_to(senders, &frame).await;
        return (dispatched, offline);
    }

    if let Some(ca) = client_action {
        let senders: Vec<_> = {
            let s = st.sessions.lock().await;
            targets.iter().filter_map(|id| s.senders.get(id).cloned()).collect()
        };
        offline = targets.len().saturating_sub(senders.len());
        let jobs = senders.into_iter().map(|tx| {
            let per_host_action = match &ca {
                ClientAction::InternetSet { blocked: true, teacher_ip, proxy_addr }
                    if (teacher_ip.is_empty() || teacher_ip == "127.0.0.1") && !tx.server_local_ip.is_empty() =>
                {
                    ClientAction::InternetSet {
                        blocked: true,
                        teacher_ip: tx.server_local_ip.clone(),
                        proxy_addr: proxy_addr.clone(),
                    }
                }
                _ => ca.clone(),
            };
            (tx, per_host_action)
        });
        dispatched = crate::transport::send_actions(jobs.collect()).await;
    }
    (dispatched, offline)
}

pub(crate) async fn post_action(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<ActionReq>,
) -> Result<(StatusCode, Json<serde_json::Value>), ApiErr> {
    let (actor, targets, approval_id) = {
        let mut hub = st.hub.lock().await;
        let (role, actor) = authenticate(&headers, &hub).map_err(|code| api_err(code, "yetkisiz"))?;

        if !KNOWN_ACTIONS.contains(&req.action.as_str()) {
            return Err(api_err(StatusCode::BAD_REQUEST, "bilinmeyen işlem"));
        }

        // MCP scope is an allowlist (plan.md §9.2)
        if role == AuthRole::Mcp && !MCP_ALLOWED_ACTIONS.contains(&req.action.as_str()) {
            hub.audit.record(actor.clone(), "mcp.forbidden_action", vec![], &req.action);
            st.persist(&hub);
            return Err(api_err(StatusCode::FORBIDDEN, "bu işlem MCP'ye kapalı"));
        }

        // Opt-in gate: MCP cannot invoke `exec` unless explicitly enabled in Ayarlar -> MCP.
        if role == AuthRole::Mcp && req.action == "exec" && !hub.mcp_exec_enabled {
            hub.audit.record(actor.clone(), "mcp.forbidden_exec", vec![], "disabled");
            st.persist(&hub);
            return Err(api_err(StatusCode::FORBIDDEN, "komut çalıştırma MCP'ye kapalı (Ayarlar → MCP)"));
        }

        // KVKK gate: MCP cannot bypass `mcp_screenshot_enabled` via `bench` thumb/screenshot.
        if role == AuthRole::Mcp
            && req.action == "bench"
            && bench_op(&req.params) != "lock"
            && !hub.mcp_screenshot_enabled
        {
            hub.audit.record(actor.clone(), "mcp.forbidden_screenshot_bench", vec![], "kvkk");
            st.persist(&hub);
            return Err(api_err(StatusCode::FORBIDDEN, "ekran görüntüsü MCP'ye kapalı (Ayarlar)"));
        }

        let targets = hub
            .resolve_targets(&req.targets)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e.to_string()))?;
        validate_action_params(&req.action, &req.params).map_err(|e| api_err(StatusCode::BAD_REQUEST, e))?;

        // High-impact MCP requests require teacher UI approval (plan.md §8, §9.2)
        let needs_approval = role == AuthRole::Mcp
            && !req.dry_run
            && (MCP_APPROVAL_ACTIONS.contains(&req.action.as_str())
                || !hub.approvals.take_unapproved(&req.action, &targets, std::time::Instant::now()));
        if needs_approval {
            let rec = hub.approvals.request(actor.clone(), req.action.clone(), targets.clone(), req.params.clone());
            let detail = rec.detail();
            let summary =
                if detail.is_empty() { req.action.clone() } else { format!("{}: {detail}", req.action) };
            hub.audit.record(actor.clone(), "approval.requested", targets.clone(), summary);
            st.persist(&hub);
            (actor, targets, Some(rec.id))
        } else {
            (actor, targets, None)
        }
    };

    if let Some(id) = approval_id {
        return Ok((
            StatusCode::ACCEPTED,
            Json(serde_json::json!({ "approval_required": true, "approval_id": id })),
        ));
    }

    if req.dry_run {
        return Ok((
            StatusCode::OK,
            Json(serde_json::json!({ "ok": true, "dry_run": true, "targets": targets })),
        ));
    }

    if req.action == "bench" {
        let report = crate::bench::run(&st, &actor, bench_op(&req.params), &targets).await;
        return Ok((StatusCode::OK, Json(report)));
    }
    let (dispatched, offline) = dispatch_live_action(&st, &actor, &req.action, &targets, &req.params).await;
    Ok((
        StatusCode::OK,
        Json(serde_json::json!({
            "ok": true,
            "dry_run": false,
            "targets": targets,
            "dispatched": dispatched,
            "offline": offline
        })),
    ))
}

pub(crate) async fn get_alerts(
    State(st): State<SharedHub>,
    headers: HeaderMap,
) -> Result<Json<Vec<crate::hub::AlertRecord>>, StatusCode> {
    let hub = st.hub.lock().await;
    authenticate(&headers, &hub)?;
    Ok(Json(hub.alerts.clone()))
}

async fn get_audit(
    State(st): State<SharedHub>,
    headers: HeaderMap,
) -> Result<Json<Vec<AuditEntry>>, StatusCode> {
    let hub = st.hub.lock().await;
    let (role, _) = authenticate(&headers, &hub)?;
    if role == AuthRole::Mcp {
        return Err(StatusCode::FORBIDDEN);
    }
    Ok(Json(hub.audit.recent(200).to_vec()))
}

pub(crate) async fn get_sites(State(st): State<SharedHub>, headers: HeaderMap) -> Result<Json<serde_json::Value>, StatusCode> {
    let hub = st.hub.lock().await;
    authenticate(&headers, &hub)?;
    Ok(Json(serde_json::json!({ "version": hub.sites_version, "domains": hub.blocked_sites })))
}

#[derive(Deserialize)]
struct PutSitesReq {
    domains: Vec<String>,
}

async fn put_sites(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<PutSitesReq>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let ver = {
        let mut hub = st.hub.lock().await;
        let (role, actor) = authenticate(&headers, &hub)?;
        if role == AuthRole::Mcp {
            return Err(StatusCode::FORBIDDEN);
        }
        let ver = hub.replace_blocked_sites(&actor, &req.domains).map_err(|_| StatusCode::BAD_REQUEST)?;
        st.persist(&hub);
        ver
    };
    let push = crate::transport::push_blocked_sites(&st.hub, &st.sessions).await;
    Ok(Json(serde_json::json!({
        "version": ver,
        "dispatched": push.dispatched,
        "offline": push.offline,
        "failed": push.failed
    })))
}

async fn get_layout(
    State(st): State<SharedHub>,
    headers: HeaderMap,
) -> Result<Json<BTreeMap<String, LayoutPosition>>, StatusCode> {
    let hub = st.hub.lock().await;
    authenticate(&headers, &hub)?;
    Ok(Json(hub.layout.clone()))
}

async fn put_layout(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(map): Json<BTreeMap<String, LayoutPosition>>,
) -> Result<StatusCode, StatusCode> {
    let mut hub = st.hub.lock().await;
    let (role, actor) = authenticate(&headers, &hub)?;
    if role == AuthRole::Mcp {
        return Err(StatusCode::FORBIDDEN);
    }
    hub.layout = map;
    hub.audit.record(actor, "layout.put", vec![], "ok");
    st.persist(&hub);
    Ok(StatusCode::NO_CONTENT)
}

async fn get_approval(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<crate::approval::ApprovalRecord>, StatusCode> {
    let mut hub = st.hub.lock().await;
    authenticate(&headers, &hub)?;
    let rec = hub.approvals.get(&id).ok_or(StatusCode::NOT_FOUND)?;
    Ok(Json(rec))
}

#[derive(Deserialize)]
struct DecideReq {
    approved: bool,
}

async fn post_decide_approval(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(req): Json<DecideReq>,
) -> Result<Json<crate::approval::ApprovalRecord>, StatusCode> {
    let actor = {
        let hub = st.hub.lock().await;
        let (role, actor) = authenticate(&headers, &hub)?;
        if role == AuthRole::Mcp {
            return Err(StatusCode::FORBIDDEN);
        }
        actor
    };
    decide_approval(&st, &actor, &id, req.approved).await.map(Json).ok_or(StatusCode::NOT_FOUND)
}

/// Decides an MCP approval (REST or teacher UI) and dispatches the stored action with its
/// original parameters exactly once, on the Pending -> Approved transition.
pub async fn decide_approval(
    st: &SharedHub,
    decider: &str,
    id: &str,
    approved: bool,
) -> Option<crate::approval::ApprovalRecord> {
    let (rec, to_run) = {
        let mut hub = st.hub.lock().await;
        let (state, transitioned) = hub.approvals.decide(id, approved)?;
        let rec = hub.approvals.get(id)?;
        if !transitioned {
            // Already decided or expired: report the state, never dispatch a second time.
            return Some(rec);
        }
        let approved_now = state == crate::approval::ApprovalState::Approved;
        hub.audit.record(
            decider,
            if approved_now { "approval.approved" } else { "approval.denied" },
            rec.targets.clone(),
            &rec.action,
        );
        st.persist(&hub);
        let run = approved_now
            .then(|| (rec.actor.clone(), rec.action.clone(), rec.targets.clone(), rec.params.clone()));
        (rec, run)
    };
    if let Some((actor, action, targets, params)) = to_run {
        if action == "bench" {
            // Takes seconds and the teacher UI waits here; the figures go to the audit log.
            let st = st.clone();
            tokio::spawn(async move { crate::bench::run(&st, &actor, bench_op(&params), &targets).await });
        } else {
            let _ = dispatch_live_action(st, &actor, &action, &targets, &params).await;
        }
    }
    Some(rec)
}

#[derive(Deserialize)]
struct FilesSendReq {
    to: String,
    targets: TargetSelector,
    #[serde(default)]
    paths: Vec<String>,
}

async fn post_files_send(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<FilesSendReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let (actor, targets) = {
        let hub = st.hub.lock().await;
        let actor = admin_only(&headers, &hub)?;
        elab_proto::validate::validate_collect_source(&req.to)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("geçersiz hedef dizin: {e}")))?;
        let targets = hub
            .resolve_targets(&req.targets)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e.to_string()))?;
        (actor, targets)
    };
    if req.paths.is_empty() {
        return Err(api_err(StatusCode::BAD_REQUEST, "gönderilecek dosya yolu belirtilmedi"));
    }
    if req.paths.len() > MAX_SEND_FILES {
        return Err(api_err(StatusCode::BAD_REQUEST, "tek seferde en fazla 500 dosya gönderilebilir"));
    }

    let paths_for_io = req.paths.clone();
    let (payload_files, read_errors) = tokio::task::spawn_blocking(move || read_send_files(&paths_for_io, &AtomicBool::new(false)))
        .await
        .map_err(|_| api_err(StatusCode::INTERNAL_SERVER_ERROR, "dosya okuma görevi iptal edildi"))?;
    let mut errors: Vec<serde_json::Value> =
        read_errors.into_iter().map(|(path, reason)| serde_json::json!({ "path": path, "reason": reason })).collect();

    if payload_files.is_empty() {
        return Err((
            StatusCode::BAD_REQUEST,
            Json(serde_json::json!({
                "ok": false,
                "error": "hiçbir dosya okunamadı",
                "errors": errors,
            })),
        ));
    }

    let sent_count = payload_files.len();
    let job_id = Uuid::new_v4().to_string();
    {
        let mut hub = st.hub.lock().await;
        hub.audit.record(
            actor,
            "files.send",
            targets.clone(),
            format!("{} ({}/{} dosya)", req.to, sent_count, req.paths.len()),
        );
        st.persist(&hub);
    }

    let sent =
        crate::transport::send_files_to_targets(
            &st.sessions,
            &targets,
            &job_id,
            &req.to,
            OverwritePolicy::Overwrite,
            payload_files,
        )
        .await;
    if sent.outdated > 0 {
        errors.push(serde_json::json!({ "reason": format!("{} {OUTDATED_CLIENT_MSG}", sent.outdated) }));
    }

    Ok(Json(serde_json::json!({
        "ok": errors.is_empty(),
        "job_id": job_id,
        "to": req.to,
        "requested_count": req.paths.len(),
        "sent_count": sent_count,
        "paths_count": sent_count,
        "targets": targets,
        "dispatched": sent.dispatched,
        "errors": errors
    })))
}

#[derive(Deserialize)]
struct FilesCollectReq {
    from: String,
    #[serde(default = "default_pattern")]
    pattern: String,
    #[serde(default)]
    name_by: Option<String>,
    #[serde(default)]
    out_dir: Option<String>,
    #[serde(default)]
    save_warning: bool,
    #[serde(default)]
    lock_after: bool,
    targets: TargetSelector,
}

fn default_pattern() -> String {
    "*.*".into()
}

pub fn default_collect_dir() -> std::path::PathBuf {
    if let Ok(profile) = std::env::var("USERPROFILE")
        && !profile.trim().is_empty()
    {
        return std::path::PathBuf::from(profile)
            .join("Documents")
            .join("ELab-Toplananlar");
    }
    if let Ok(home) = std::env::var("HOME")
        && !home.trim().is_empty()
    {
        return std::path::PathBuf::from(home)
            .join("Documents")
            .join("ELab-Toplananlar");
    }
    std::path::PathBuf::from("ELab-Toplananlar")
}

async fn post_files_collect(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<FilesCollectReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let out_dir_path = match req.out_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => {
            ensure_not_system_folder(custom)
                .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("geçersiz hedef dizin: {e}")))?;
            std::path::PathBuf::from(custom)
        }
        None => default_collect_dir(),
    };
    let out_dir_str = out_dir_path.to_string_lossy().into_owned();

    let naming = match req.name_by.as_deref().map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("klasor") => CollectNaming::ByStudentFolder,
        Some("pc") => CollectNaming::ByPc,
        Some(_) => {
            return Err(api_err(
                StatusCode::BAD_REQUEST,
                "geçersiz adlandırma kipi: 'klasor' veya 'pc' olmalı",
            ));
        }
    };

    // Only touch disk in live mode (or when an explicit out_dir is supplied); keep unit tests disk-free.
    let disk_dir = if st.store.is_some() || req.out_dir.is_some() {
        Some(out_dir_path)
    } else {
        None
    };

    let (job_id, targets) = {
        let mut hub = st.hub.lock().await;
        let actor = admin_only(&headers, &hub)?;
        elab_proto::validate::validate_collect_source(&req.from)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, format!("geçersiz kaynak dizin: {e}")))?;
        let targets = hub
            .resolve_targets(&req.targets)
            .map_err(|e| api_err(StatusCode::BAD_REQUEST, e.to_string()))?;
        let job_id = Uuid::new_v4().to_string();
        let mut job = ActiveCollectJob::queued(job_id.clone());
        job.lock_after = req.lock_after;
        hub.active_collect = Some(job);
        hub.audit.record(
            actor,
            "files.collect",
            targets.clone(),
            format!("{} -> {}", req.from, out_dir_str),
        );
        st.persist(&hub);
        let mut s = st.sessions.lock().await;
        s.begin_collect_job(job_id.clone(), disk_dir, naming);
        (job_id, targets)
    };

    let header = FxGetHeader {
        job_id: job_id.clone(),
        source_dir: req.from,
        pattern: req.pattern,
        naming,
        save_warning_s: if req.save_warning { 30 } else { 0 },
        lock_after: req.lock_after,
        delete_after_verify: false,
        max_bytes: crate::files::DEFAULT_MAX_BYTES_PER_PC,
        max_files: crate::files::DEFAULT_MAX_FILES_PER_PC,
        allow_executables: false,
        names: Vec::new(),
    };
    let dispatched = start_collect_queue(&st, header, &targets).await;
    Ok(Json(serde_json::json!({
        "ok": true,
        "job_id": job_id,
        "out_dir": out_dir_str,
        "targets": targets,
        "dispatched": dispatched
    })))
}

fn fx_get_frame(header: &FxGetHeader) -> Frame {
    Frame {
        kind: FrameKind::FxGet,
        header_json: serde_json::to_string(header).unwrap_or_default(),
        payload: Vec::new(),
    }
}

/// Collects from a few PCs at a time (plan.md §13): received files are assembled in memory and a
/// whole class at once would need gigabytes. Returns the number of online PCs in the queue; the
/// ones that do not start right away follow in the background.
async fn start_collect_queue(st: &SharedHub, mut header: FxGetHeader, targets: &[String]) -> usize {
    let (mut queue, senders) = {
        let mut s = st.sessions.lock().await;
        for id in targets {
            if s.senders.contains_key(id) {
                let text = if header.save_warning_s > 0 { crate::files::SAVE_WARNING_TEXT } else { "sırada" };
                s.collect_progress.set(id, TransferPhase::Waiting, text);
            } else {
                s.collect_progress.set(id, TransferPhase::Failed, "çevrimdışı");
            }
        }
        let queue: VecDeque<String> = targets.iter().filter(|id| s.senders.contains_key(*id)).cloned().collect();
        let senders: Vec<_> = queue.iter().filter_map(|id| s.senders.get(id).cloned()).collect();
        (queue, senders)
    };
    let queued = queue.len();
    let warning_s = std::mem::take(&mut header.save_warning_s);
    if warning_s > 0 {
        // The countdown (and the lock after it) hits every PC at the same moment, whatever its
        // place in the queue: a request for zero files. Its answer is not a tracked result.
        let countdown = fx_get_frame(&FxGetHeader { save_warning_s: warning_s, max_files: 0, ..header.clone() });
        crate::transport::send_frame_to(senders, &countdown).await;
    } else {
        let _ = collect_next(st, &header, &mut queue).await;
    }
    if !queue.is_empty() {
        let st = st.clone();
        tokio::spawn(async move {
            if warning_s > 0 {
                tokio::time::sleep(Duration::from_secs(u64::from(warning_s) + 2)).await;
                if header.lock_after {
                    let mut hub = st.hub.lock().await;
                    let s = st.sessions.lock().await;
                    for id in queue.iter().filter(|id| s.senders.contains_key(*id)) {
                        if let Some(h) = hub.hosts.get_mut(id) {
                            h.locked = true;
                        }
                    }
                }
            }
            while collect_next(&st, &header, &mut queue).await && !queue.is_empty() {
                tokio::time::sleep(Duration::from_millis(250)).await;
            }
        });
    }
    queued
}

/// Starts queued PCs while slots are free. Returns `false` when the job is over.
async fn collect_next(st: &SharedHub, header: &FxGetHeader, queue: &mut VecDeque<String>) -> bool {
    loop {
        let (pc_id, tx) = {
            let mut hub = st.hub.lock().await;
            let mut s = st.sessions.lock().await;
            if s.collect_job_id.as_deref() != Some(header.job_id.as_str()) {
                return false;
            }
            let Some(job) = hub.active_collect.as_mut().filter(|j| j.job_id == header.job_id) else {
                return false;
            };
            match job.next_slot(|pc| s.senders.contains_key(pc)) {
                CollectSlot::Busy => return true,
                CollectSlot::TotalReached => {
                    let skipped: Vec<String> = queue.drain(..).collect();
                    for pc in &skipped {
                        s.push_collect_failure(pc, "işlem başına 4 GB sınırı doldu; bu PC için yeniden toplayın");
                    }
                    if !skipped.is_empty() {
                        hub.audit.record("server", "fx.total_limit", skipped, "4 GB");
                        st.persist(&hub);
                    }
                    return false;
                }
                CollectSlot::Free => {}
            }
            let Some(pc) = queue.pop_front() else {
                return true;
            };
            let Some(tx) = s.senders.get(&pc).cloned() else {
                s.push_collect_failure(&pc, "sıra gelmeden bağlantısı kesildi");
                continue;
            };
            job.start_pc(&pc);
            s.collect_progress.set(&pc, TransferPhase::Running(None), "alınıyor");
            (pc, tx)
        };
        if !tx.send_collect(&header.job_id, fx_get_frame(header)).await {
            let mut s = st.sessions.lock().await;
            if s.collect_job_id.as_deref() == Some(header.job_id.as_str()) {
                s.collect_progress.stop_pc(&pc_id, "istek gönderilemedi");
            }
        }
    }
}

/// What can be sent, and `(path, reason)` of what cannot.
type SendFiles = (Vec<LocalFile>, Vec<(String, String)>);

/// Finds the files to send and reads their checksums. Folders are walked and keep their structure;
/// links and Explorer's own files are left out.
fn read_send_files(paths: &[String], stop: &AtomicBool) -> SendFiles {
    let mut files: Vec<LocalFile> = Vec::new();
    let mut errors: Vec<(String, String)> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut stack: Vec<(std::path::PathBuf, String, bool)> = Vec::new();
    for p in paths.iter().rev() {
        let path = std::path::PathBuf::from(p);
        match path.file_name().and_then(|n| n.to_str()).map(str::to_owned) {
            Some(name) => stack.push((path, name, true)),
            None => errors.push((p.clone(), "geçersiz dosya adı".into())),
        }
    }
    while let Some((path, rel, picked)) = stack.pop() {
        let mut fail = |reason: String| errors.push((path.to_string_lossy().into_owned(), reason));
        // Below a picked folder links are not followed: they may lead anywhere, even in circles.
        let meta = if picked { std::fs::metadata(&path) } else { std::fs::symlink_metadata(&path) };
        let meta = match meta {
            Ok(m) => m,
            Err(e) => {
                fail(format!("okunamadı: {e}"));
                continue;
            }
        };
        if meta.is_dir() {
            match std::fs::read_dir(&path) {
                Ok(rd) => {
                    for entry in rd.flatten() {
                        let name = entry.file_name().to_string_lossy().into_owned();
                        if !["desktop.ini", "thumbs.db"].contains(&name.to_lowercase().as_str()) {
                            stack.push((entry.path(), format!("{rel}\\{name}"), false));
                        }
                    }
                }
                Err(e) => fail(format!("klasör okunamadı: {e}")),
            }
            continue;
        }
        if !meta.is_file() {
            if picked {
                fail("normal dosya değil".into());
            }
            continue;
        }
        if elab_proto::validate::validate_relative_path(&rel).is_err() {
            fail("adı ya da yolu gönderilemez".into());
        } else if !seen.insert(rel.to_lowercase()) {
            fail("aynı adlı mükerrer dosya atlandı".into());
        } else if files.len() >= MAX_SEND_FILES {
            fail(format!("tek seferde en fazla {MAX_SEND_FILES} dosya gönderilebilir"));
            break;
        } else {
            match LocalFile::read(rel, &path, stop) {
                Ok(Some(file)) => files.push(file),
                Ok(None) => break,
                Err(e) => fail(format!("okunamadı: {e}")),
            }
        }
    }
    (files, errors)
}

/// Sends files and folders to PCs for the file window. The result per PC is in
/// `LiveSessions::send_job`; returned are the local files that could not be sent.
pub async fn send_files_from_ui(
    st: &SharedHub,
    to: String,
    paths: Vec<String>,
    policy: OverwritePolicy,
    targets: Vec<String>,
) -> Result<Vec<String>, String> {
    let targets = targets.into_iter().map(|id| (id, None)).collect();
    start_send(st, to, paths, policy, targets).await
}

/// Sends again, only to the PCs that failed and only the files each of them misses.
pub async fn retry_failed_send(st: &SharedHub) -> Result<Vec<String>, String> {
    let (to, paths, policy, targets) = {
        let s = st.sessions.lock().await;
        let job = s.send_job.as_ref().ok_or("yeniden gönderilecek bir iş yok")?;
        let targets: Vec<_> = job.failed_pcs().into_iter().map(|(id, missing)| (id, Some(missing))).collect();
        (job.to.clone(), job.paths.clone(), job.policy, targets)
    };
    start_send(st, to, paths, policy, targets).await
}

async fn start_send(
    st: &SharedHub,
    to: String,
    paths: Vec<String>,
    policy: OverwritePolicy,
    targets: Vec<(String, Option<HashSet<String>>)>,
) -> Result<Vec<String>, String> {
    elab_proto::validate::validate_collect_source(&to).map_err(|e| format!("geçersiz hedef klasör: {e}"))?;
    if paths.is_empty() {
        return Err("gönderilecek en az bir dosya seçin".into());
    }
    if targets.is_empty() {
        return Err("hedef bilgisayar seçin".into());
    }
    const BUSY: &str = "önceki gönderim sürüyor; bitmesini bekleyin";
    if st.sessions.lock().await.send_job.as_ref().is_some_and(|j| j.is_active()) {
        return Err(BUSY.into());
    }
    let stop = Arc::new(AtomicBool::new(false));
    st.sessions.lock().await.send_stop = stop.clone();
    let (paths_for_io, stop_io) = (paths.clone(), stop.clone());
    let (files, errors) = tokio::task::spawn_blocking(move || read_send_files(&paths_for_io, &stop_io))
        .await
        .map_err(|_| "dosya okuma görevi iptal edildi".to_owned())?;
    let errors: Vec<String> = errors
        .into_iter()
        .map(|(path, reason)| {
            let name = std::path::Path::new(&path).file_name().map(|n| n.to_string_lossy().into_owned());
            format!("{}: {reason}", name.unwrap_or(path))
        })
        .collect();
    if files.is_empty() {
        return Err(if errors.is_empty() { "gönderilecek dosya yok (klasör boş)".into() } else { errors.join("; ") });
    }

    const GONE: &str = "eksik dosyalar artık bu bilgisayarda yok";
    // PCs that miss the same files are served together.
    let mut groups: Vec<(Vec<usize>, Vec<String>)> = Vec::new();
    let job_id = Uuid::new_v4().to_string();
    let mut job = crate::files::SendJob::new(job_id.clone(), to.clone(), paths, policy);
    for (id, missing) in targets {
        let wanted: Vec<usize> = (0..files.len())
            .filter(|&i| missing.as_ref().is_none_or(|m| m.contains(&files[i].rel)))
            .collect();
        if wanted.is_empty() {
            // What it misses is gone from here; that must not keep the others from getting theirs.
            let gone: Vec<(String, u64)> = missing.into_iter().flatten().map(|name| (name, 0)).collect();
            job.add_pc(&id, &gone);
            job.stop_pc(&id, GONE);
            continue;
        }
        let sizes: Vec<(String, u64)> = wanted.iter().map(|&i| (files[i].rel.clone(), files[i].size)).collect();
        job.add_pc(&id, &sizes);
        match groups.iter_mut().find(|(w, _)| *w == wanted) {
            Some((_, pcs)) => pcs.push(id),
            None => groups.push((wanted, vec![id])),
        }
    }
    if groups.is_empty() {
        return Err(GONE.into());
    }
    {
        let mut hub = st.hub.lock().await;
        let mut s = st.sessions.lock().await;
        if s.send_job.as_ref().is_some_and(|j| j.is_active()) {
            return Err(BUSY.into());
        }
        // Pressed while the files were still being read. `stop_send` holds the same lock.
        if stop.load(Ordering::Relaxed) {
            return Err("gönderim durduruldu".into());
        }
        hub.audit.record("app", "files.send", job.pcs.keys().cloned().collect(), format!("{to} ({} dosya)", files.len()));
        st.persist(&hub);
        s.send_job = Some(job);
    }
    for (wanted, pcs) in groups {
        let part = wanted.iter().map(|&i| files[i].clone()).collect();
        let _ = crate::transport::send_files_to_targets(&st.sessions, &pcs, &job_id, &to, policy, part).await;
    }
    Ok(errors)
}

/// Ends the running distribution; what a PC already has stays there.
pub async fn stop_send(st: &SharedHub) {
    let mut hub = st.hub.lock().await;
    let mut s = st.sessions.lock().await;
    s.send_stop.store(true, Ordering::Relaxed);
    if let Some(job) = s.send_job.as_mut().filter(|j| j.is_active()) {
        job.cancel();
        hub.audit.record("app", "files.send_stop", job.pcs.keys().cloned().collect(), crate::files::STOPPED_TEXT);
        st.persist(&hub);
    }
}

/// Takes the picked files and folders of one PC straight into `out_dir` (file window).
pub async fn fetch_from_pc(
    st: &SharedHub,
    host_id: String,
    source_dir: String,
    names: Vec<String>,
    out_dir: String,
) -> Result<(), String> {
    ensure_not_system_folder(&out_dir).map_err(|e| format!("geçersiz kayıt klasörü: {e}"))?;
    elab_proto::validate::validate_collect_source(&source_dir).map_err(|e| format!("geçersiz kaynak klasör: {e}"))?;
    if names.is_empty() || names.iter().any(|n| elab_proto::validate::validate_file_name(n).is_err()) {
        return Err("alınacak dosyaları seçin".into());
    }
    let job_id = Uuid::new_v4().to_string();
    let header = FxGetHeader {
        job_id: job_id.clone(),
        source_dir: source_dir.clone(),
        pattern: "*.*".into(),
        naming: CollectNaming::ByPc,
        save_warning_s: 0,
        lock_after: false,
        delete_after_verify: false,
        max_bytes: crate::files::DEFAULT_MAX_BYTES_PER_PC,
        max_files: crate::files::DEFAULT_MAX_FILES_PER_PC,
        allow_executables: false,
        names,
    };
    if header_too_long(&header) {
        return Err("bu kadar çok öğe tek tek seçilemez; klasörü seçin".into());
    }
    {
        let mut hub = st.hub.lock().await;
        let mut s = st.sessions.lock().await;
        ensure_can_collect(&s)?;
        crate::browse::browsable(&s, &host_id)?;
        hub.active_collect = Some(ActiveCollectJob::queued(job_id.clone()).restrict_to(&header.names));
        let detail = format!("{source_dir} ({}) -> {out_dir}", header.names.join(", "));
        hub.audit.record("app", "files.fetch", vec![host_id.clone()], elab_proto::sanitize_display_text(&detail, 400));
        st.persist(&hub);
        s.begin_collect_job(job_id, Some(out_dir.into()), CollectNaming::ByPc);
        s.collect_direct = true;
    }
    start_collect_queue(st, header, &[host_id]).await;
    Ok(())
}

fn header_too_long(header: &FxGetHeader) -> bool {
    serde_json::to_string(header).map_or(true, |j| j.len() > elab_proto::MAX_HEADER_BYTES)
}

fn ensure_can_collect(s: &LiveSessions) -> Result<(), String> {
    if s.collect_progress.is_active() {
        return Err("önceki toplama sürüyor; bitmesini bekleyin".into());
    }
    Ok(())
}

/// UI-facing file collection helper sharing the exact same validation, atomic `hub -> sessions`
/// job setup, and `control`-priority `FxGet` dispatch as `POST /api/files/collect`.
#[allow(clippy::too_many_arguments)]
pub async fn collect_files_from_ui(
    st: &SharedHub,
    from: String,
    out_dir: Option<String>,
    by_student_folder: bool,
    save_warning: bool,
    lock_after: bool,
    selector: &TargetSelector,
) -> Result<(String, usize, String), String> {
    let out_dir_path = match out_dir.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        Some(custom) => {
            ensure_not_system_folder(custom).map_err(|e| format!("geçersiz kayıt klasörü: {e}"))?;
            std::path::PathBuf::from(custom)
        }
        None => default_collect_dir(),
    };
    let out_dir_str = out_dir_path.to_string_lossy().into_owned();
    let naming = if by_student_folder {
        CollectNaming::ByStudentFolder
    } else {
        CollectNaming::ByPc
    };
    elab_proto::validate::validate_collect_source(&from)
        .map_err(|e| format!("geçersiz kaynak klasör: {e}"))?;

    let (job_id, targets, run_folder) = {
        let mut hub = st.hub.lock().await;
        let mut s = st.sessions.lock().await;
        ensure_can_collect(&s)?;
        let targets = hub.resolve_targets(selector).map_err(|e| e.to_string())?;
        let job_id = Uuid::new_v4().to_string();
        let mut job = ActiveCollectJob::queued(job_id.clone());
        job.lock_after = lock_after;
        hub.active_collect = Some(job);
        hub.audit.record(
            "app",
            "files.collect",
            targets.clone(),
            format!("{from} -> {out_dir_str}"),
        );
        st.persist(&hub);
        s.begin_collect_job(job_id.clone(), Some(out_dir_path), naming);
        let run_folder = s.collect_folder_name.clone().unwrap_or_else(|| job_id.clone());
        (job_id, targets, run_folder)
    };

    let header = FxGetHeader {
        job_id: job_id.clone(),
        source_dir: from,
        pattern: default_pattern(),
        naming,
        save_warning_s: if save_warning { 30 } else { 0 },
        lock_after,
        delete_after_verify: false,
        max_bytes: crate::files::DEFAULT_MAX_BYTES_PER_PC,
        max_files: crate::files::DEFAULT_MAX_FILES_PER_PC,
        allow_executables: false,
        names: Vec::new(),
    };
    let dispatched = start_collect_queue(st, header, &targets).await;
    let full_out = std::path::Path::new(&out_dir_str)
        .join(&run_folder)
        .to_string_lossy()
        .into_owned();
    Ok((job_id, dispatched, full_out))
}

async fn get_files_collect_status(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    {
        let hub = st.hub.lock().await;
        admin_only(&headers, &hub)?;
    }
    let s = st.sessions.lock().await;
    if s.collect_job_id.as_deref() != Some(id.as_str()) {
        return Err(api_err(StatusCode::NOT_FOUND, "dosya toplama işi bulunamadı"));
    }
    let saved_count = s.collect_saved.iter().filter(|r| r.write_error.is_none()).count();
    let failed_count = s.collect_saved.iter().filter(|r| r.write_error.is_some()).count();
    let motw_warning_count = s.collect_saved.iter().filter(|r| r.motw_warning.is_some()).count();
    let out_dir = s.collect_dir.as_ref().map(|p| p.to_string_lossy().into_owned());
    Ok(Json(serde_json::json!({
        "ok": failed_count == 0,
        "job_id": id,
        "out_dir": out_dir,
        "saved_count": saved_count,
        "failed_count": failed_count,
        "motw_warning_count": motw_warning_count,
        "files": s.collect_saved
    })))
}

#[derive(Deserialize)]
struct BackupExportReq {
    password: String,
}

fn clear_live_sessions_after_restore(s: &mut LiveSessions) {
    for (_, tx) in s.senders.drain() {
        let _ = tx.shutdown.send(true);
    }
    s.thumbs.clear();
    s.collected_files.clear();
    s.collect_total_bytes = 0;
    s.collect_dir = None;
    s.collect_job_id = None;
    s.collect_saved.clear();
    s.collect_progress = Default::default();
    s.send_job = None;
    s.fx_waiters.clear();
    s.client_update = None;
    s.broadcast = None;
    s.remote.clear_sessions();
}

async fn post_backup_export(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<BackupExportReq>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let (actor, json, lab_name) = {
        let hub = st.hub.lock().await;
        let (role, actor) = authenticate(&headers, &hub)?;
        if role == AuthRole::Mcp {
            return Err(StatusCode::FORBIDDEN);
        }
        let json = hub.serialize_backup_json().map_err(|_| StatusCode::BAD_REQUEST)?;
        (actor, json, hub.lab_name.clone())
    };
    let password = req.password;
    let blob = tokio::task::spawn_blocking(move || elab_pki::encrypt_backup(&json, &password))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    {
        let mut hub = st.hub.lock().await;
        hub.audit.record(&actor, "backup.export", vec![lab_name], "ok");
        st.persist(&hub);
    }
    Ok(Json(serde_json::json!({ "ok": true, "lkb_b64": B64.encode(blob) })))
}

#[derive(Deserialize)]
struct BackupImportReq {
    password: String,
    lkb_b64: String,
}

async fn post_backup_import(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<BackupImportReq>,
) -> Result<Json<serde_json::Value>, StatusCode> {
    let actor = {
        let hub = st.hub.lock().await;
        let (role, actor) = authenticate(&headers, &hub)?;
        if role == AuthRole::Mcp {
            return Err(StatusCode::FORBIDDEN);
        }
        actor
    };
    let blob = B64.decode(req.lkb_b64.as_bytes()).map_err(|_| StatusCode::BAD_REQUEST)?;
    let password = req.password;
    let json = tokio::task::spawn_blocking(move || elab_pki::decrypt_backup(&blob, &password))
        .await
        .map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?
        .map_err(|_| StatusCode::BAD_REQUEST)?;
    let mut hub = st.hub.lock().await;
    let mut sessions = st.sessions.lock().await;
    hub.apply_decrypted_backup(&actor, &json).map_err(|_| StatusCode::BAD_REQUEST)?;
    clear_live_sessions_after_restore(&mut sessions);
    if let Some(store) = &st.store {
        // The restored CA must reach disk, otherwise the next start silently reloads the old CA.
        store.save_ca(&hub).map_err(|_| StatusCode::INTERNAL_SERVER_ERROR)?;
    }
    st.persist(&hub);
    Ok(Json(serde_json::json!({
        "ok": true,
        "lab_name": hub.lab_name,
        "restart_required": true
    })))
}

// ---------------------------------------------------------------------------------------------
// Updates (plan.md §8.1). Admin only: MCP has no update authority (§9.2). Packages are read
// from a local `.epkg` path chosen by the teacher ("Dosyadan güncelle") and must verify
// against the release key embedded at build time; builds without a key refuse with 409.
// ---------------------------------------------------------------------------------------------

type ApiErr = (StatusCode, Json<serde_json::Value>);

fn api_err(code: StatusCode, msg: impl Into<String>) -> ApiErr {
    (code, Json(serde_json::json!({ "ok": false, "error": msg.into() })))
}

fn admin_only(headers: &HeaderMap, hub: &ServerHub) -> Result<String, ApiErr> {
    match authenticate(headers, hub) {
        Ok((AuthRole::Admin, actor)) => Ok(actor),
        Ok((AuthRole::Mcp, _)) => Err(api_err(StatusCode::FORBIDDEN, "MCP bu işlem için yetkili değil")),
        Err(code) => Err(api_err(code, "yetkisiz")),
    }
}

async fn get_update(State(st): State<SharedHub>, headers: HeaderMap) -> Result<Json<serde_json::Value>, ApiErr> {
    let hosts: Vec<serde_json::Value> = {
        let hub = st.hub.lock().await;
        admin_only(&headers, &hub)?;
        hub.hosts
            .values()
            .map(|h| {
                serde_json::json!({
                    "id": h.id,
                    "hostname": h.hostname,
                    "online": h.online,
                    "app_version": h.app_version,
                    "needs_update": elab_update::should_follow(&h.app_version, env!("CARGO_PKG_VERSION")),
                })
            })
            .collect()
    };
    let now = chrono::Utc::now().timestamp();
    let (job, bundled) = {
        let s = st.sessions.lock().await;
        (s.client_update.as_ref().map(|j| j.view(now)), s.bundled_client.as_ref().map(|p| p.manifest.version.clone()))
    };
    let updater = updater_call(elab_update::ipc::UpdaterRequest::Status).await;
    Ok(Json(serde_json::json!({
        "server_version": env!("CARGO_PKG_VERSION"),
        "protocol_version": elab_proto::PROTOCOL_VERSION,
        "updates_enabled": elab_update::embedded_release_pubkey().is_ok(),
        "bundled_client_version": bundled,
        "updater": updater.as_ref().ok().map(|r| &r.status),
        "updater_error": updater.as_ref().err(),
        "job": job,
        "hosts": hosts,
    })))
}

#[derive(Deserialize)]
struct UpdateClientsReq {
    targets: TargetSelector,
    #[serde(default = "default_true")]
    wake: bool,
    #[serde(default)]
    dry_run: bool,
}

fn default_true() -> bool {
    true
}

/// "Şimdi güncelle" for selected PCs, shared by REST (`POST /api/update/clients`) and the
/// teacher UI. The package is always the signed client package bundled with this ELab
/// version (plan.md §8.1, no file path is accepted). Normally unnecessary: older PCs get it
/// automatically on connect; this retries errored/rolled-back PCs and wakes sleeping ones.
pub async fn start_client_update(
    st: &SharedHub,
    actor: &str,
    targets: &TargetSelector,
    wake: bool,
    dry_run: bool,
) -> Result<serde_json::Value, (StatusCode, String)> {
    let pkg = st.sessions.lock().await.bundled_client.clone().ok_or((
        StatusCode::CONFLICT,
        "bu ELab kurulumunda imzalı istemci paketi yok (yalnız GitHub sürümleri öğrenci PC'lerini günceller)".to_owned(),
    ))?;
    let now = chrono::Utc::now().timestamp();
    let mut job = crate::update_job::ClientUpdateJob::from_shared(
        Uuid::new_v4().to_string(),
        pkg.manifest.clone(),
        pkg.payload.clone(),
        now,
    );
    let mut wol_macs = Vec::new();
    let mut online = Vec::new();
    let mut skipped = Vec::new();
    {
        let hub = st.hub.lock().await;
        let ids = hub.resolve_targets(targets).map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;
        for id in &ids {
            let Some(h) = hub.hosts.get(id) else { continue };
            if !job.needs_update(&h.app_version) {
                skipped.push(id.clone());
                continue;
            }
            let wol = if wake && !h.online {
                h.wol_target().map(|t| (t, h.wol_netmask()))
            } else {
                None
            };
            job.add_target(id, wol.is_some(), now);
            wol_macs.extend(wol);
            if h.online {
                online.push((id.clone(), h.app_version.clone()));
            }
        }
        if dry_run {
            return Ok(serde_json::json!({
                "ok": true,
                "dry_run": true,
                "version": job.version(),
                "targets": job.hosts.keys().collect::<Vec<_>>(),
                "already_current": skipped,
                "wake": wol_macs.len(),
            }));
        }
        if job.hosts.is_empty() {
            return Err((StatusCode::CONFLICT, "seçili bilgisayarların hepsi zaten güncel".into()));
        }
    }
    let target_ids: Vec<String> = job.hosts.keys().cloned().collect();
    let audit_detail = format!("{} sha256={}", job.version(), job.manifest.sha256_hex);
    {
        let mut s = st.sessions.lock().await;
        // Same package as the automatic job: carry over PCs it already tracks so their
        // progress is not lost; the selected PCs are (re)started.
        if let Some(old) = s.client_update.take()
            && old.manifest == job.manifest
        {
            // Keep the existing `job_id` so in-flight `resume_client_update` tasks for carried-over
            // PCs still match `j.job_id == job_id` and can call `mark_sent` / `mark_retry`.
            job.job_id = old.job_id;
            for (id, e) in old.hosts {
                job.hosts.entry(id).or_insert(e);
            }
        }
        s.client_update = Some(job);
    }
    // Audit only AFTER installing the job so a racing 409 Conflict never leaves a false start entry.
    {
        let mut hub = st.hub.lock().await;
        hub.audit.record(actor, "update.clients_start", target_ids, audit_detail);
        st.persist(&hub);
    }
    let woken = if st.store.is_some() { wake_all_with_mask(wol_macs).await } else { 0 };
    for (id, ver) in &online {
        crate::transport::resume_client_update(&st.hub, &st.sessions, st.store.as_ref(), id, ver).await;
    }
    let view = {
        let s = st.sessions.lock().await;
        s.client_update.as_ref().map(|j| j.view(now))
    };
    Ok(serde_json::json!({ "ok": true, "job": view, "woken": woken, "already_current": skipped }))
}

async fn post_update_clients(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<UpdateClientsReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let actor = {
        let hub = st.hub.lock().await;
        admin_only(&headers, &hub)?
    };
    let val = start_client_update(&st, &actor, &req.targets, req.wake, req.dry_run)
        .await
        .map_err(|(code, msg)| api_err(code, msg))?;
    Ok(Json(val))
}

async fn delete_update_clients(State(st): State<SharedHub>, headers: HeaderMap) -> Result<Json<serde_json::Value>, ApiErr> {
    let actor = {
        let hub = st.hub.lock().await;
        admin_only(&headers, &hub)?
    };
    let job = st.sessions.lock().await.client_update.take();
    let Some(job) = job else {
        return Err(api_err(StatusCode::NOT_FOUND, "açık güncelleme işi yok"));
    };
    let mut hub = st.hub.lock().await;
    hub.audit.record(&actor, "update.clients_cancel", job.hosts.keys().cloned().collect(), job.version().to_owned());
    st.persist(&hub);
    // PCs already past "gönderildi" finish (or roll back) on their own: the client state machine
    // never leaves a PC unfrozen (plan.md §8.1 safety net).
    Ok(Json(serde_json::json!({ "ok": true, "cancelled": job.job_id })))
}

/// Calls the updater service off the async workers (named-pipe I/O is blocking).
pub async fn updater_call(
    req: elab_update::ipc::UpdaterRequest,
) -> Result<elab_update::ipc::UpdaterResponse, String> {
    tokio::task::spawn_blocking(move || elab_update::ipc::call(&req))
        .await
        .map_err(|_| "güncelleyici görevi çöktü".to_owned())?
}

async fn post_update_check(State(st): State<SharedHub>, headers: HeaderMap) -> Result<Json<serde_json::Value>, ApiErr> {
    {
        let hub = st.hub.lock().await;
        admin_only(&headers, &hub)?;
    }
    let r = updater_call(elab_update::ipc::UpdaterRequest::Check)
        .await
        .map_err(|e| api_err(StatusCode::SERVICE_UNAVAILABLE, e))?;
    Ok(Json(serde_json::json!({ "ok": r.ok, "message": r.message, "updater": r.status })))
}

#[derive(Deserialize)]
struct UpdateChannelReq {
    channel: elab_update::github::Channel,
}

async fn put_update_channel(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<UpdateChannelReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let actor = {
        let hub = st.hub.lock().await;
        admin_only(&headers, &hub)?
    };
    let r = updater_call(elab_update::ipc::UpdaterRequest::SetChannel { channel: req.channel })
        .await
        .map_err(|e| api_err(StatusCode::SERVICE_UNAVAILABLE, e))?;
    if r.ok {
        let mut hub = st.hub.lock().await;
        hub.audit.record(&actor, "update.channel", vec![], req.channel.as_str().to_owned());
        st.persist(&hub);
    }
    Ok(Json(serde_json::json!({ "ok": r.ok, "message": r.message, "updater": r.status })))
}

/// Same as the top-bar "Yeniden başlat" button: the teacher UI picks the request up and runs
/// the restart (the REST server lives inside `ELab.exe` and cannot exit it by itself).
async fn post_update_restart(State(st): State<SharedHub>, headers: HeaderMap) -> Result<Json<serde_json::Value>, ApiErr> {
    let actor = {
        let hub = st.hub.lock().await;
        admin_only(&headers, &hub)?
    };
    let r = updater_call(elab_update::ipc::UpdaterRequest::Status)
        .await
        .map_err(|e| api_err(StatusCode::SERVICE_UNAVAILABLE, e))?;
    let Some(ver) = r.status.ready_version.clone().filter(|_| r.status.state == elab_update::ipc::UpdaterState::Ready)
    else {
        return Err(api_err(StatusCode::CONFLICT, "kurulmaya hazır güncelleme yok"));
    };
    st.sessions.lock().await.restart_for_update = true;
    let mut hub = st.hub.lock().await;
    hub.audit.record(&actor, "update.server_restart", vec![], ver.clone());
    st.persist(&hub);
    Ok(Json(serde_json::json!({ "ok": true, "version": ver, "status": "ELab yeniden başlatılıyor" })))
}

#[derive(Deserialize)]
struct EmergencySettingsReq {
    password: String,
    #[serde(default)]
    hotkey: Option<String>,
}

/// Shared Admin-only emergency password setter used by both `POST /api/settings/emergency`
/// and `server-ui` Ayarlar. Hashes with Argon2id off the async executor and pushes ONLY the
/// PHC hash to all connected student PCs (plan.md §6, OWASP A02/A07).
pub async fn update_emergency_settings(
    st: &SharedHub,
    actor: &str,
    password: String,
    hotkey: Option<String>,
) -> Result<(), (StatusCode, String)> {
    if password.chars().count() < elab_pki::MIN_EMERGENCY_PASSWORD_LEN {
        return Err((
            StatusCode::BAD_REQUEST,
            format!(
                "acil durum parolası en az {} karakter olmalı",
                elab_pki::MIN_EMERGENCY_PASSWORD_LEN
            ),
        ));
    }
    let hash = tokio::task::spawn_blocking(move || elab_pki::hash_emergency_password(&password))
        .await
        .map_err(|_| (StatusCode::INTERNAL_SERVER_ERROR, "parola özetleme görevi çöktü".into()))?
        .map_err(|e| (StatusCode::BAD_REQUEST, e.to_string()))?;

    {
        let mut hub = st.hub.lock().await;
        hub.apply_emergency_hash(actor, hash, hotkey.as_deref());
        st.persist(&hub);
    }
    crate::transport::broadcast_client_config(&st.hub, &st.sessions).await;
    Ok(())
}

/// Exports an encrypted `.lkb` server backup atomically to a local path (used by `server-ui`).
/// Enforces `.lkb` extension and Argon2id + XChaCha20-Poly1305 (>=12-char password, OWASP A02).
pub async fn export_backup_to_path(
    st: &SharedHub,
    actor: &str,
    path: &str,
    password: String,
) -> Result<usize, String> {
    let dest = std::path::PathBuf::from(path.trim());
    if !dest.extension().is_some_and(|e| e.eq_ignore_ascii_case("lkb")) {
        return Err("yedek dosyası .lkb uzantılı olmalı".into());
    }
    let (json, lab_name) = {
        let hub = st.hub.lock().await;
        (hub.serialize_backup_json().map_err(|e| e.to_string())?, hub.lab_name.clone())
    };
    let blob = tokio::task::spawn_blocking(move || -> Result<usize, String> {
        let blob = elab_pki::encrypt_backup(&json, &password).map_err(|e| e.to_string())?;
        let len = blob.len();
        crate::store::write_atomic(&dest, &blob).map_err(|e| format!("yedek yazılamadı: {e}"))?;
        Ok(len)
    })
    .await
    .map_err(|e| format!("yedekleme görevi başarısız: {e}"))??;
    let len = blob;
    {
        let mut hub = st.hub.lock().await;
        hub.audit.record(actor, "backup.export", vec![lab_name], "ok");
        st.persist(&hub);
    }
    Ok(len)
}

/// Imports an encrypted `.lkb` server backup from disk, restoring CA to disk (used by `server-ui`).
pub async fn import_backup_from_path(
    st: &SharedHub,
    actor: &str,
    path: &str,
    password: String,
) -> Result<String, String> {
    let src = std::path::PathBuf::from(path.trim());
    if !src.extension().is_some_and(|e| e.eq_ignore_ascii_case("lkb")) {
        return Err("yedek dosyası .lkb uzantılı olmalı".into());
    }
    let json = tokio::task::spawn_blocking(move || -> Result<Vec<u8>, String> {
        let meta = std::fs::metadata(&src).map_err(|e| format!("yedek okunamadı: {e}"))?;
        if !meta.is_file() || meta.len() > MAX_BACKUP_BODY_BYTES as u64 {
            return Err("yedek dosyası geçersiz veya çok büyük".into());
        }
        let blob = std::fs::read(&src).map_err(|e| format!("yedek okunamadı: {e}"))?;
        elab_pki::decrypt_backup(&blob, &password).map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| format!("geri yükleme görevi başarısız: {e}"))??;
    let mut hub = st.hub.lock().await;
    let mut sessions = st.sessions.lock().await;
    hub.apply_decrypted_backup(actor, &json).map_err(|e| e.to_string())?;
    clear_live_sessions_after_restore(&mut sessions);
    if let Some(store) = &st.store {
        store.save_ca(&hub).map_err(|e| format!("CA diske yazılamadı: {e}"))?;
    }
    st.persist(&hub);
    Ok(hub.lab_name.clone())
}

async fn post_settings_emergency(
    State(st): State<SharedHub>,
    headers: HeaderMap,
    Json(req): Json<EmergencySettingsReq>,
) -> Result<Json<serde_json::Value>, ApiErr> {
    let actor = {
        let hub = st.hub.lock().await;
        admin_only(&headers, &hub)?
    };
    update_emergency_settings(&st, &actor, req.password, req.hotkey)
        .await
        .map_err(|(code, msg)| api_err(code, msg))?;
    Ok(Json(serde_json::json!({ "ok": true, "emergency_configured": true })))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitize_actor_label_blocks_crlf_whitespace_and_oversized_labels() {
        assert_eq!(sanitize_actor_label("elabctl"), Some("elabctl".into()));
        assert_eq!(sanitize_actor_label("ci-runner_01.a"), Some("ci-runner_01.a".into()));
        assert_eq!(sanitize_actor_label("bad\r\nactor"), None);
        assert_eq!(sanitize_actor_label("bad actor"), None);
        assert_eq!(sanitize_actor_label(""), None);
        assert_eq!(sanitize_actor_label(&"a".repeat(33)), None);
    }
}
