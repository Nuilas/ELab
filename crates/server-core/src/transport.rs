// SPDX-License-Identifier: GPL-3.0-or-later
//! Live server transport:
//! - TLS 1.3 (`7443/tcp`) with ALPN `elab-enroll` (channel-bound SPAKE2 -> CSR signing)
//!   and ALPN `elab-v1` (mandatory mTLS + priority outbound queue + incoming telemetry)
//! - UDP `7444` discovery responder (enroll-open labs OR CA-hash-matched silent isolation)
//! - Live Wake-on-LAN UDP magic packet broadcaster (ports 9 & 7)
//! - Live `Zone.Identifier` ADS writer for collected student files

#![forbid(unsafe_code)]

use std::collections::{HashMap, VecDeque};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::time::Duration;

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use elab_pki::tls::{build_server_tls_config, cert_channel_binding_sha256};
use elab_pki::{LabCa, SpakeSide};
use elab_proto::messages::{
    ClientAction, CollectNaming, CommandMsg, CommandResultMsg, DiscoverQuery, DiscoverReply,
    FgAppMsg, FreezeStateEvent, FxFileMeta, FxListingHeader, FxManifestHeader, FxPutHeader, HelloMsg,
    OverwritePolicy, PingMsg, PowerKind, RemoteInputMsg, RestrictEventMsg, ShowReportMsg,
    decode_list_header, encode_list_header,
};
use elab_proto::remote::{RemoteCtlMsg, RemoteFrameHeader, validate_ctl};
use elab_proto::{
    ALPN_ENROLL, ALPN_V1, BULK_CHUNK_BYTES, Frame, FrameKind, MAX_ENROLL_FRAME_BYTES,
    MAX_FG_ICON_BYTES, MAX_HEADER_BYTES, MAX_SESSION_FRAME_BYTES, PORT_DISCOVER_UDP, PORT_TLS_TCP,
    encode_frame, sanitize_display_text,
};
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, UdpSocket};
use tokio::sync::{Mutex, mpsc};
use tokio_rustls::TlsAcceptor;
use uuid::Uuid;

use crate::files::{LocalFile, OLD_CLIENT_MAX_FILE_BYTES, STOPPED_TEXT, Upload, ZONE_IDENTIFIER_ADS_CONTENT, zone_identifier_ads_path};
use crate::hub::{AlertKind, AlertRecord, HostRecord, ServerHub};
use crate::store::ServerStore;
use crate::wol::{WolTarget, build_magic_packet};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnrollClientStep1 {
    pub lab_name: String,
    pub spake_msg_b64: String,
}

/// Server SPAKE2 reply. Deliberately carries NO key confirmation: revealing it before the
/// client proves the code would turn every connection into a free offline guess oracle.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnrollServerStep1 {
    pub spake_msg_b64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnrollClientStep2 {
    pub key_confirm_hex: String,
    pub csr_pem: String,
    pub hostname: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnrollServerStep2 {
    /// Server key confirmation, sent only after the client confirmation verified.
    pub key_confirm_hex: String,
    pub host_id: String,
    pub ca_cert_pem: String,
    pub client_cert_pem: String,
    pub serial_hex: String,
}

/// Enrollment attempts are processed strictly one at a time so parallel connections cannot
/// test more guesses than the failure counter allows.
static ENROLL_GATE: LazyLock<Mutex<()>> = LazyLock::new(|| Mutex::new(()));
static COLLECT_CSV_LOCK: LazyLock<std::sync::Mutex<()>> = LazyLock::new(|| std::sync::Mutex::new(()));
const ENROLL_GATE_WAIT: Duration = Duration::from_secs(30);
const ENROLL_STEP_TIMEOUT: Duration = Duration::from_secs(15);
const ENROLL_FAIL_PENALTY: Duration = Duration::from_secs(1);
const TLS_HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// Upper bound for simultaneous TCP connections (lab size is ~40 PCs).
pub const MAX_CONCURRENT_CONNECTIONS: usize = 256;
/// Upper bound per address: a session, its successor after a lost connection and an enrollment. A
/// single PC could otherwise take every connection and lock the others out (OWASP A04).
const MAX_CONNECTIONS_PER_PEER: usize = 16;
/// Upper bound for in-memory collected file retention when no `collect_dir` is configured (OWASP A04).
pub const MAX_IN_MEMORY_COLLECT_BYTES: usize = 64 * 1024 * 1024;
const MAX_COLLECT_SAVED_RECORDS: usize = 10_000;
/// Bounded per-PC `request_id -> action` history kept on an active mTLS session (OWASP A04).
pub const MAX_PENDING_ACTIONS_PER_HOST: usize = 32;
/// Client-triggered USB and tamper events written to `audit.log` per session and minute. The rest
/// stay in memory only, so one PC cannot rotate real history out of the bounded log (OWASP A04/A09).
const MAX_RESTRICT_AUDITS_PER_MIN: u32 = 20;

/// Metadata record for a file received during an active Phase 4 `files collect` job.
#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct CollectedFileRecord {
    pub host_id: String,
    pub rel_path: String,
    pub bytes: usize,
    pub disk_path: Option<String>,
    pub write_error: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub motw_warning: Option<String>,
}

/// Active teacher or student-source screen broadcast state (UDP sender + control message + excluded online hosts).
pub struct ActiveBroadcast {
    pub sender: Option<crate::broadcast::BroadcastSender>,
    pub start_msg: elab_proto::messages::ShowStartMsg,
    /// Online PCs explicitly left out when broadcast started; excluded hosts never auto-join
    /// on reconnect, while rebooted targets and late-arriving students auto-join seamlessly.
    pub excluded_hosts: std::collections::BTreeSet<String>,
    /// `Some(host_id)` when rebroadcasting a student PC's screen to the rest of the lab;
    /// `None` when broadcasting the teacher's own screen.
    pub source_host_id: Option<String>,
    /// Teacher monitor/window chosen in the UI (`None` = primary screen or a student PC).
    pub source_label: Option<String>,
    /// Teacher UI only; every new broadcast starts live.
    pub freeze: Arc<crate::broadcast::BroadcastFreeze>,
}

/// Per-connected-client outbound priority channels, live JPEG thumbnails, and Phase 4 collect state.
#[derive(Default)]
pub struct LiveSessions {
    pub senders: HashMap<String, ClientTx>,
    /// Shared, so that looking for new ones costs a pointer comparison.
    pub thumbs: HashMap<String, Arc<Vec<u8>>>,
    pub collected_files: HashMap<(String, String), Vec<u8>>,
    pub collect_total_bytes: usize,
    pub collect_dir: Option<std::path::PathBuf>,
    pub collect_folder_name: Option<String>,
    pub collect_naming: Option<CollectNaming>,
    pub collect_job_id: Option<String>,
    pub collect_saved: Vec<CollectedFileRecord>,
    /// Files go straight into `collect_dir` under free names: no run folder, no CSV
    /// (picked in the file window of one PC).
    pub collect_direct: bool,
    pub collect_progress: crate::files::CollectProgress,
    /// File distribution started in the teacher UI (kept after it ends for its result list).
    pub send_job: Option<crate::files::SendJob>,
    /// Set to stop reading the files of a distribution that has not started yet.
    pub send_stop: Arc<AtomicBool>,
    /// Open `FxList`/`FxOp` requests: `request_id -> (PC, waiter)`.
    pub fx_waiters: HashMap<String, (String, tokio::sync::oneshot::Sender<FxListingHeader>)>,
    /// Commands timed by `elabctl bench`.
    pub probes: crate::bench::Probes,
    /// When looking around on a PC was last audited.
    pub browse_audited: HashMap<String, std::time::Instant>,
    /// The window with the PC cards is minimized or in the tray ([`Self::set_grid_hidden`]).
    grid_hidden: bool,
    /// Refused PCs and when that was last audited ([`Self::refusal_audit_due`]).
    refusals_audited: HashMap<String, std::time::Instant>,
    /// Open client update job (runtime only; the package is not persisted).
    pub client_update: Option<crate::update_job::ClientUpdateJob>,
    /// Signed client package bundled with this ELab version; older PCs get it on connect.
    pub bundled_client: Option<crate::update_job::BundledClientPackage>,
    /// Set by `POST /api/update/restart`; the teacher UI performs the restart.
    pub restart_for_update: bool,
    /// Active teacher screen broadcast (dropped/aborted on stop or replacement).
    pub broadcast: Option<ActiveBroadcast>,
    /// Optional platform screen capture callback registered by `ELab.exe`.
    pub frame_capturer: Option<crate::broadcast::FrameCapturer>,
    /// Keeps the ELab tray menu out of broadcasts (registered by `ELab.exe`).
    pub capture_hold: Option<crate::broadcast::CaptureHold>,
    /// Optional Media Foundation H.264 low-latency encoder factory registered by `ELab.exe`.
    pub h264_encoder_factory: Option<crate::broadcast::VideoEncoderFactory>,
    /// Remote view / control sessions (teacher UI only; no REST/MCP route).
    pub remote: crate::remote::RemoteSessions,
    next_generation: u64,
}

impl LiveSessions {
    /// While nobody sees the PC cards, the PCs send their screen every 15 s instead of every 3 s.
    pub fn set_grid_hidden(&mut self, hidden: bool) {
        if self.grid_hidden != hidden {
            self.grid_hidden = hidden;
            for tx in self.senders.values() {
                tx.offer_thumb_pace(!hidden);
            }
        }
    }

    /// Audit text of a command that is about to be sent: it must not claim more than is known now.
    pub fn reach_note(&self, targets: &[String]) -> String {
        match targets.iter().filter(|id| !self.senders.contains_key(*id)).count() {
            0 => "ok".to_owned(),
            away => format!("{away}/{} bilgisayar çevrimdışı", targets.len()),
        }
    }

    /// Whether this refusal goes to the audit log: once per PC and ten minutes. A refused PC tries
    /// again every few seconds and would push the real history out of the bounded log (OWASP A09).
    fn refusal_audit_due(&mut self, key: &str) -> bool {
        const EVERY: Duration = Duration::from_secs(600);
        self.refusals_audited.retain(|_, at| at.elapsed() < EVERY);
        if self.refusals_audited.contains_key(key) {
            return false;
        }
        self.refusals_audited.insert(key.to_owned(), std::time::Instant::now());
        true
    }

    /// Starts a new Phase 4 collect job into the verified `collect_dir`, in a run folder named after
    /// the time (e.g. `2026-12-18_11-45-00`). Previous in-memory buffers are dropped so memory never
    /// grows unbounded across jobs (OWASP A04).
    pub fn begin_collect_job(
        &mut self,
        job_id: String,
        collect_dir: Option<std::path::PathBuf>,
        naming: CollectNaming,
    ) {
        self.collected_files.clear();
        self.collect_total_bytes = 0;
        self.collect_saved.clear();
        self.collect_direct = false;
        self.collect_progress = Default::default();
        self.collect_job_id = Some(job_id);
        self.collect_dir = collect_dir;
        self.collect_folder_name = Some(chrono::Local::now().format("%Y-%m-%d_%H-%M-%S").to_string());
        self.collect_naming = Some(naming);
    }

    /// Shows the teacher that a PC of the active collect job was not collected.
    pub fn push_collect_failure(&mut self, host_id: &str, reason: &str) {
        self.collect_progress.set(host_id, crate::files::TransferPhase::Failed, reason);
        if self.collect_saved.len() < MAX_COLLECT_SAVED_RECORDS {
            self.collect_saved.push(CollectedFileRecord {
                host_id: host_id.to_owned(),
                rel_path: "(toplanamadı)".into(),
                bytes: 0,
                disk_path: None,
                write_error: Some(reason.to_owned()),
                motw_warning: None,
            });
        }
    }

    /// The connection of this PC is gone: nothing it was doing will be answered.
    pub(crate) fn fail_file_work(&mut self, host_id: &str) {
        const LOST: &str = "bağlantı koptu";
        if let Some(job) = &mut self.send_job {
            job.stop_pc(host_id, LOST);
        }
        self.collect_progress.stop_pc(host_id, LOST);
        self.fx_waiters.retain(|_, (pc, _)| pc != host_id);
        self.probes.drop_pc(host_id);
    }

    /// Consumes the tracked short action name for `(host_id, request_id)` on the active session.
    pub fn take_pending_action(&self, host_id: &str, request_id: &str) -> Option<&'static str> {
        self.senders
            .get(host_id)
            .and_then(|tx| tx.remove_pending_action(request_id))
    }
}

/// Short, stable action label logged on `HostRecord::last_result` and `cmd.result_error` audits.
pub fn client_action_short_name(action: &ClientAction) -> &'static str {
    match action {
        ClientAction::Lock { .. } => "lock",
        ClientAction::Unlock => "unlock",
        ClientAction::Message { .. } => "message",
        ClientAction::Screenshot => "screenshot",
        ClientAction::Power { kind } => match kind {
            PowerKind::Shutdown => "shutdown",
            PowerKind::Reboot => "reboot",
        },
        ClientAction::FreezeSetup { .. } => "freeze_setup",
        ClientAction::FreezeSet { enabled: true, .. } => "freeze_on",
        ClientAction::FreezeSet { enabled: false, .. } => "freeze_off",
        ClientAction::FreezeVolumes { .. } => "freeze_volumes",
        ClientAction::FreezeCommit { .. } => "freeze_commit",
        ClientAction::FreezeExclude { .. } => "freeze_exclude",
        ClientAction::FreezeTeardown => "freeze_teardown",
        ClientAction::FolderClear => "folder_clear",
        ClientAction::UsbSet { blocked: true } => "usb_block",
        ClientAction::UsbSet { blocked: false } => "usb_unblock",
        ClientAction::InternetSet { blocked: true, .. } => "internet_off",
        ClientAction::InternetSet { blocked: false, .. } => "internet_on",
        ClientAction::SitesSet { enabled: true, .. } => "sites_on",
        ClientAction::SitesSet { enabled: false, .. } => "sites_off",
        ClientAction::SitesCheck => "sites_check",
        ClientAction::Update { .. } => "update",
        ClientAction::Uninstall { .. } => "uninstall",
        ClientAction::Config { .. } => "config",
        ClientAction::OpenUrl { .. } => "open_url",
        ClientAction::OpenApp { .. } => "open_app",
        ClientAction::CloseApps => "close_apps",
        ClientAction::Mute { on: true } => "mute",
        ClientAction::Mute { on: false } => "unmute",
        ClientAction::Exec { .. } => "exec",
    }
}

/// How long a command waits for room in one PC's queue (64 frames).
const CONTROL_QUEUE_WAIT: Duration = Duration::from_secs(2);
/// Longest time one frame may take on the wire before the connection counts as dead.
const FRAME_WRITE_TIMEOUT: Duration = Duration::from_secs(30);

/// `(request_id, short action name, results still expected)`.
type PendingAction = (String, &'static str, usize);

#[derive(Clone)]
pub struct ClientTx {
    pub control: mpsc::Sender<Frame>,
    pub bulk: mpsc::Sender<Frame>,
    /// Signals the session reader loop to close immediately (e.g. on host revoke or writer error).
    pub shutdown: tokio::sync::watch::Sender<bool>,
    /// Distinguishes reconnects so an old session's teardown never removes a newer session.
    pub generation: u64,
    /// Teacher server's local LAN IP that accepted this student PC's TLS connection (used for WFP permit).
    pub server_local_ip: String,
    /// Student PC's observed IPv4 address from the accepted TLS socket (used for low-latency UDP unicast).
    pub peer_ip: Option<Ipv4Addr>,
    /// `Hello.list_payload`: long lists may be sent in the frame payload.
    pub list_payload: bool,
    /// `Hello.signed_stream`: the client can check broadcast packets and may be sent `ShowStart`.
    pub signed_stream: bool,
    /// `Hello.file_browser`: the client answers `FxList`/`FxOp` and honours the overwrite policy.
    pub file_browser: bool,
    /// `Hello.lesson_tools`: the client knows the commands of `ClientAction::needs_lesson_tools`.
    pub lesson_tools: bool,
    /// `Hello.large_files`: files above [`OLD_CLIENT_MAX_FILE_BYTES`] may be sent.
    pub large_files: bool,
    /// `Hello.stream_repair`: see [`crate::broadcast::RepairSupport`].
    pub stream_repair: bool,
    /// Bounded `request_id -> (short action name, expected results)` ring for this session
    /// (dropped on disconnect). A file job answers once per file under one id.
    pending_actions: Arc<std::sync::Mutex<VecDeque<PendingAction>>>,
}

/// Outcome of `send_files_to_targets`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FilesDispatch {
    /// PCs that were sent every file.
    pub dispatched: usize,
    /// PCs skipped because their client is too old for a file list of this length.
    pub outdated: usize,
}

pub(crate) fn collect_broadcast_peer_ips(
    senders: &HashMap<String, ClientTx>,
    excluded: &std::collections::BTreeSet<String>,
) -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = senders
        .iter()
        .filter(|(id, tx)| tx.signed_stream && !excluded.contains(*id))
        .filter_map(|(_, tx)| tx.peer_ip)
        .collect();
    ips.sort_unstable();
    ips.dedup();
    ips
}

impl ActiveBroadcast {
    /// Tells the sender who receives the broadcast. Called whenever a PC comes or goes.
    pub(crate) fn sync_audience(&self, senders: &HashMap<String, ClientTx>) {
        let Some(sender) = self.sender.as_ref() else { return };
        sender.set_unicast_peers(collect_broadcast_peer_ips(senders, &self.excluded_hosts));
        let mut viewers = senders
            .iter()
            .filter(|(id, tx)| tx.signed_stream && !self.excluded_hosts.contains(*id))
            .map(|(_, tx)| tx.stream_repair)
            .peekable();
        let mut support = crate::broadcast::RepairSupport { any: false, all: viewers.peek().is_some() };
        for repairs in viewers {
            support.any |= repairs;
            support.all &= repairs;
        }
        sender.set_repair(support);
    }
}

/// Starts (or replaces) the live teacher screen broadcast over `7445/udp` (TTL=1, AES-256-GCM)
/// and returns the matching `ShowStartMsg` control payload to fan out to target student PCs.
///
/// Online hosts that are NOT in `included_targets` (when `Some` and non-empty) are recorded in
/// `excluded_hosts` so they never auto-join on reconnect, whereas rebooted participants and
/// late-arriving students (offline at start) auto-join when their `Hello` arrives.
pub fn start_live_broadcast(
    hub: &mut ServerHub,
    sessions: &mut LiveSessions,
    windowed: bool,
    group_override: Option<&str>,
    included_targets: Option<&[String]>,
) -> elab_proto::messages::ShowStartMsg {
    start_live_broadcast_with_source(hub, sessions, windowed, group_override, included_targets, None, None)
}

/// Starts a live `7445/udp` screen broadcast from either the teacher's display (`source_host_id = None`)
/// or a specific student PC (`source_host_id = Some(id)` + `custom_capturer`).
/// When `source_host_id` is set, that student PC is automatically added to `excluded_hosts` so it
/// never receives its own mirrored screen.
pub fn start_live_broadcast_with_source(
    hub: &mut ServerHub,
    sessions: &mut LiveSessions,
    windowed: bool,
    group_override: Option<&str>,
    included_targets: Option<&[String]>,
    source_host_id: Option<String>,
    custom_capturer: Option<crate::broadcast::FrameCapturer>,
) -> elab_proto::messages::ShowStartMsg {
    hub.broadcast_active = true;
    // Stop any previous sender first before spawning a fresh session key.
    sessions.broadcast = None;
    let multicast_group = group_override
        .and_then(|s| s.parse::<Ipv4Addr>().ok())
        .filter(|ip| ip.is_multicast())
        .unwrap_or_else(|| crate::broadcast::multicast_group_for_ca(&hub.ca_sha256))
        .to_string();

    let freeze = Arc::new(crate::broadcast::BroadcastFreeze::default());
    let effective_capturer = custom_capturer.or_else(|| sessions.frame_capturer.clone()).map(|c| {
        crate::broadcast::freezable_capturer(c, freeze.clone(), sessions.capture_hold.clone())
    });
    let (width, height) = effective_capturer
        .as_ref()
        .and_then(|cap| {
            let mut probe = crate::broadcast::CapturedFrame::default();
            cap(Some(&mut probe)).then_some((probe.width.clamp(320, 3840), probe.height.clamp(240, 2160)))
        })
        .unwrap_or((1920, 1080));

    let signer = crate::broadcast::new_stream_signer();
    let msg = elab_proto::messages::ShowStartMsg {
        sign_pub_b64: B64.encode(signer.public_key()),
        session_id: Uuid::new_v4().to_string(),
        multicast_group,
        udp_port: elab_proto::PORT_STREAM_UDP,
        width,
        height,
        session_key_b64: crate::rest::new_show_session_key_b64(),
        windowed,
    };
    let mut excluded_hosts = std::collections::BTreeSet::new();
    if let Some(ref src) = source_host_id {
        excluded_hosts.insert(src.clone());
    }
    if let Some(ids) = included_targets
        && !ids.is_empty()
    {
        for id in sessions.senders.keys() {
            if !ids.iter().any(|t| t == id) {
                excluded_hosts.insert(id.clone());
            }
        }
        for host in hub.hosts.values() {
            if host.online && !ids.iter().any(|t| t == &host.id) {
                excluded_hosts.insert(host.id.clone());
            }
        }
    }
    let initial_peers = collect_broadcast_peer_ips(&sessions.senders, &excluded_hosts);
    let h264_factory = sessions.h264_encoder_factory.clone();
    let options = crate::broadcast::BroadcastOptions {
        fps: hub.broadcast_fps,
        mode: hub.broadcast_mode,
    };
    let sender = effective_capturer.map(|capturer| {
        crate::broadcast::start_broadcast_sender(
            msg.clone(),
            signer,
            capturer,
            h264_factory,
            initial_peers,
            options,
        )
    });
    let active = ActiveBroadcast {
        sender,
        start_msg: msg.clone(),
        excluded_hosts,
        source_host_id,
        source_label: None,
        freeze,
    };
    active.sync_audience(&sessions.senders);
    sessions.broadcast = Some(active);
    msg
}

/// Pushes the server's authoritative `ClientAction::Config` (including the Argon2id emergency
/// hash and `unlock_on_disconnect`) to every currently connected student PC (plan.md §6).
pub async fn broadcast_client_config(
    hub: &Arc<Mutex<ServerHub>>,
    sessions: &Arc<Mutex<LiveSessions>>,
) {
    let pairs: Vec<(ClientTx, ClientAction)> = {
        let h = hub.lock().await;
        let s = sessions.lock().await;
        s.senders
            .iter()
            .map(|(id, tx)| (tx.clone(), h.build_client_config_action(id)))
            .collect()
    };
    for (tx, action) in pairs {
        let _ = tx.send_action(action).await;
    }
}

/// Connected PCs that a newly started broadcast does not reach. If they were showing the previous
/// one they need a `ShowStop`: the client has no timeout and would keep its last picture.
pub fn show_dropouts(sessions: &LiveSessions, receiving: &[String]) -> Vec<ClientTx> {
    sessions.senders.iter().filter(|(id, _)| !receiving.contains(id)).map(|(_, tx)| tx.clone()).collect()
}

/// Runs all sends at the same time: a PC that does not take its frame in time
/// ([`CONTROL_QUEUE_WAIT`]) must not hold up the others. Returns how many worked.
async fn send_together<F>(sends: impl Iterator<Item = F>) -> usize
where
    F: Future<Output = bool> + Send + 'static,
{
    let running: tokio::task::JoinSet<bool> = sends.collect();
    running.join_all().await.into_iter().filter(|ok| *ok).count()
}

/// Sends each PC its command; returns how many took it.
pub async fn send_actions(jobs: Vec<(ClientTx, ClientAction)>) -> usize {
    send_together(jobs.into_iter().map(|(tx, action)| async move { tx.send_action(action).await.is_ok() })).await
}

/// Sends the same frame to many PCs; returns how many took it.
pub async fn send_frame_to(targets: Vec<ClientTx>, frame: &Frame) -> usize {
    send_together(targets.into_iter().map(|tx| {
        let frame = frame.clone();
        async move { tx.send_control(frame).await.is_ok() }
    }))
    .await
}

/// Ends the broadcast window on the given PCs.
pub async fn send_show_stop(targets: Vec<ClientTx>) {
    let frame = Frame { kind: FrameKind::ShowStop, header_json: "{}".into(), payload: Vec::new() };
    send_frame_to(targets, &frame).await;
}

/// How far a changed blocked-sites list got.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SitesPush {
    pub dispatched: usize,
    /// Not connected: they get the list when they reconnect.
    pub offline: usize,
    /// Connected, but the list could not be sent (connection closing or client too old).
    pub failed: usize,
}

/// Sends the current blocked-sites list to every PC whose site block is on.
pub async fn push_blocked_sites(hub: &Arc<Mutex<ServerHub>>, sessions: &Arc<Mutex<LiveSessions>>) -> SitesPush {
    let mut push = SitesPush::default();
    let pairs: Vec<(ClientTx, ClientAction)> = {
        let h = hub.lock().await;
        let s = sessions.lock().await;
        h.hosts
            .keys()
            .filter_map(|id| h.build_client_sites_action(id).map(|action| (id, action)))
            .filter_map(|(id, action)| {
                let tx = s.senders.get(id).cloned();
                push.offline += usize::from(tx.is_none());
                Some((tx?, action))
            })
            .collect()
    };
    let connected = pairs.len();
    push.dispatched = send_actions(pairs).await;
    push.failed = connected - push.dispatched;
    push
}

/// Stops any active screen broadcast task cleanly and returns the previous student `source_host_id`
/// if the broadcast was rebroadcasting a student PC.
pub fn stop_live_broadcast(hub: &mut ServerHub, sessions: &mut LiveSessions) -> Option<String> {
    hub.broadcast_active = false;
    sessions.broadcast.take().and_then(|b| b.source_host_id)
}

fn remote_ctl_frame(msg: &RemoteCtlMsg) -> Result<Frame, String> {
    Ok(Frame {
        kind: FrameKind::RemoteCtl,
        header_json: serde_json::to_string(msg).map_err(|e| e.to_string())?,
        payload: Vec::new(),
    })
}

fn audit_and_persist(
    h: &mut ServerHub,
    store: Option<&ServerStore>,
    actor: &str,
    action: &str,
    host_id: &str,
    result: &str,
) {
    let entry = h.audit.record(actor, action, vec![host_id.to_owned()], result);
    if let Some(st) = store {
        let _ = st.append_audit(&entry);
    }
}

/// Starts remote view (`control = false`) or remote control of one connected PC.
/// **Teacher UI only** — there is deliberately no REST/MCP route (plan.md §13 "Güvenlik").
pub async fn remote_start(
    hub: &Arc<Mutex<ServerHub>>,
    sessions: &Arc<Mutex<LiveSessions>>,
    store: Option<&ServerStore>,
    host_id: &str,
    actor: &str,
    control: bool,
    max_fps: u8,
) -> Result<(), String> {
    let now = chrono::Utc::now().timestamp();
    let (tx, msg) = {
        let mut s = sessions.lock().await;
        let tx = s.senders.get(host_id).cloned().ok_or("PC çevrimiçi değil")?;
        let msg = s.remote.start(host_id, actor, control, max_fps, now)?;
        (tx, msg)
    };
    let RemoteCtlMsg::Start { session_id, .. } = &msg else {
        return Err("beklenmeyen uzaktan oturum iletisi".into());
    };
    let sent = match remote_ctl_frame(&msg) {
        Ok(frame) => tx.send_control(frame).await.is_ok(),
        Err(_) => false,
    };
    if !sent {
        sessions.lock().await.remote.end_session(host_id, session_id);
        return Err("istemci bağlantısı kapalı".into());
    }
    let action = if control { "remote.control_start" } else { "remote.view_start" };
    let mut h = hub.lock().await;
    audit_and_persist(&mut h, store, actor, action, host_id, session_id);
    Ok(())
}

/// Ends the remote session for `host_id` (viewer closed). No-op if none is active.
pub async fn remote_stop(
    hub: &Arc<Mutex<ServerHub>>,
    sessions: &Arc<Mutex<LiveSessions>>,
    store: Option<&ServerStore>,
    host_id: &str,
    actor: &str,
) {
    let (tx, msg) = {
        let mut s = sessions.lock().await;
        let msg = s.remote.stop(host_id);
        (s.senders.get(host_id).cloned(), msg)
    };
    let Some(msg) = msg else { return };
    if let (Some(tx), Ok(frame)) = (tx, remote_ctl_frame(&msg)) {
        let _ = tx.send_control(frame).await;
    }
    let mut h = hub.lock().await;
    audit_and_persist(&mut h, store, actor, "remote.stop", host_id, "öğretmen durdurdu");
}

/// Forwards one teacher input event (validated, control sessions only, rate limited).
/// Not audited per event; start/stop are.
pub async fn remote_input(
    sessions: &Arc<Mutex<LiveSessions>>,
    host_id: &str,
    event: RemoteInputMsg,
) -> Result<(), String> {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let (tx, input) = {
        let mut s = sessions.lock().await;
        let input = s.remote.check_input(host_id, event, now_ms)?;
        (s.senders.get(host_id).cloned().ok_or("PC çevrimiçi değil")?, input)
    };
    let frame = Frame {
        kind: FrameKind::Input,
        header_json: serde_json::to_string(&input).map_err(|e| e.to_string())?,
        payload: Vec::new(),
    };
    tx.send_control(frame).await
}

impl ClientTx {
    pub fn new(
        control: mpsc::Sender<Frame>,
        bulk: mpsc::Sender<Frame>,
        generation: u64,
        server_local_ip: String,
    ) -> Self {
        let (shutdown, _) = tokio::sync::watch::channel(false);
        Self::with_shutdown(control, bulk, shutdown, generation, server_local_ip, None)
    }

    pub fn with_shutdown(
        control: mpsc::Sender<Frame>,
        bulk: mpsc::Sender<Frame>,
        shutdown: tokio::sync::watch::Sender<bool>,
        generation: u64,
        server_local_ip: String,
        peer_ip: Option<Ipv4Addr>,
    ) -> Self {
        Self {
            control,
            bulk,
            shutdown,
            generation,
            server_local_ip,
            peer_ip,
            list_payload: false,
            signed_stream: false,
            file_browser: false,
            lesson_tools: false,
            large_files: false,
            stream_repair: false,
            pending_actions: Arc::new(std::sync::Mutex::new(VecDeque::with_capacity(
                MAX_PENDING_ACTIONS_PER_HOST,
            ))),
        }
    }

    /// Never waits: a PC whose queue is full merely keeps its pace.
    fn offer_thumb_pace(&self, watched: bool) {
        if let Ok(header_json) = serde_json::to_string(&elab_proto::messages::ThumbPaceMsg { watched }) {
            let _ = self.control.try_send(Frame { kind: FrameKind::Thumb, header_json, payload: Vec::new() });
        }
    }

    /// Queues a control frame. A PC that stopped reading fills its queue; waiting for it would hold
    /// up the commands for every other PC, so its connection is closed instead (it reconnects).
    pub async fn send_control(&self, frame: Frame) -> Result<(), String> {
        if *self.shutdown.borrow() {
            return Err("istemci bağlantısı kapalı".to_owned());
        }
        match tokio::time::timeout(CONTROL_QUEUE_WAIT, self.control.send(frame)).await {
            Ok(sent) => sent.map_err(|_| "istemci bağlantısı kapalı".to_owned()),
            Err(_) => {
                self.shutdown.send_replace(true);
                Err("istemci yanıt vermiyor; bağlantısı kapatıldı".to_owned())
            }
        }
    }

    /// Sends an `FxGet` and expects one `Result`, so a failed collection reaches the teacher.
    /// (Clients before 0.1.1-beta.4 never answer; their entry simply ages out of the ring.)
    pub async fn send_collect(&self, job_id: &str, fx_get: Frame) -> bool {
        self.record_pending_action(job_id.to_owned(), "fx_get", 1);
        let sent = self.send_control(fx_get).await.is_ok();
        if !sent {
            let _ = self.remove_pending_action(job_id);
        }
        sent
    }

    fn record_pending_action(&self, req_id: String, action: &'static str, results: usize) {
        if let Ok(mut q) = self.pending_actions.lock() {
            while q.len() >= MAX_PENDING_ACTIONS_PER_HOST {
                q.pop_front();
            }
            q.push_back((req_id, action, results.max(1)));
        }
    }

    pub fn remove_pending_action(&self, req_id: &str) -> Option<&'static str> {
        let mut q = self.pending_actions.lock().ok()?;
        let pos = q.iter().position(|(id, _, _)| id == req_id)?;
        let entry = q.get_mut(pos)?;
        let action = entry.1;
        entry.2 = entry.2.saturating_sub(1);
        if entry.2 == 0 {
            q.remove(pos);
        }
        Some(action)
    }

    #[cfg(test)]
    fn pending_action_count(&self) -> usize {
        self.pending_actions.lock().map_or(0, |q| q.len())
    }

    pub async fn send_action(&self, action: ClientAction) -> Result<String, String> {
        self.send_action_with_id(Uuid::new_v4().to_string(), action).await
    }

    /// Like `send_action` with a caller-chosen `request_id`, so the caller can register it
    /// (e.g. the update job) **before** the command can reach the client.
    pub async fn send_action_with_id(&self, req_id: String, action: ClientAction) -> Result<String, String> {
        let action_name = client_action_short_name(&action);
        if action.needs_lesson_tools() && !self.lesson_tools {
            // It would drop the command without a word (AGENTS.md §4.6).
            return Err("istemci sürümü bu komutu bilmiyor; istemciyi güncelleyin".to_owned());
        }
        let (header_json, payload) = encode_list_header(CommandMsg {
            request_id: req_id.clone(),
            action,
        })?;
        if !payload.is_empty() && !self.list_payload {
            return Err("istemci sürümü bu uzunlukta listeyi desteklemiyor; istemciyi güncelleyin".to_owned());
        }
        let frame = Frame {
            kind: FrameKind::Cmd,
            header_json,
            payload,
        };
        // Register before queuing so a fast client Result never races ahead of lookup.
        self.record_pending_action(req_id.clone(), action_name, 1);
        if let Err(e) = self.send_control(frame).await {
            let _ = self.remove_pending_action(&req_id);
            return Err(e);
        }
        Ok(req_id)
    }
}

pub async fn read_frame<R: AsyncRead + Unpin>(
    rd: &mut R,
    max_frame_bytes: usize,
) -> std::io::Result<Frame> {
    let mut len_buf = [0u8; 4];
    rd.read_exact(&mut len_buf).await?;
    let body_len = u32::from_be_bytes(len_buf) as usize;
    if body_len > max_frame_bytes || body_len < 3 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("frame size out of bounds: {body_len}"),
        ));
    }
    let mut meta = [0u8; 3];
    rd.read_exact(&mut meta).await?;
    let kind = FrameKind::from_u8(meta[0]).ok_or_else(|| {
        std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("unknown frame kind: {}", meta[0]),
        )
    })?;
    let hdr_len = u16::from_be_bytes([meta[1], meta[2]]) as usize;
    if hdr_len > MAX_HEADER_BYTES {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("header too large: {hdr_len} > {MAX_HEADER_BYTES}"),
        ));
    }
    if 3 + hdr_len > body_len {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "header exceeds frame length",
        ));
    }
    let mut hdr_buf = vec![0u8; hdr_len];
    if hdr_len > 0 {
        rd.read_exact(&mut hdr_buf).await?;
    }
    let header_json = String::from_utf8(hdr_buf).map_err(|_| {
        std::io::Error::new(std::io::ErrorKind::InvalidData, "invalid UTF-8 in frame header")
    })?;
    let payload_len = body_len - 3 - hdr_len;
    let mut payload = vec![0u8; payload_len];
    if payload_len > 0 {
        rd.read_exact(&mut payload).await?;
    }
    Ok(Frame { kind, header_json, payload })
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    wr: &mut W,
    frame: &Frame,
    max_frame_bytes: usize,
) -> std::io::Result<()> {
    let bytes = encode_frame(frame, max_frame_bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    wr.write_all(&bytes).await?;
    wr.flush().await
}

/// Sends a real Wake-on-LAN magic packet (`6x 0xFF + 16x MAC`) on UDP ports 9 & 7.
/// When `peer_ip` (last known IPv4 of the target PC) is provided, probes the OS routing table
/// to bind directly to the lab NIC's local IPv4 and transmits to both the directed `/24` subnet
/// broadcast and `255.255.255.255` in 2 bursts (prevents multi-NIC Windows from sending WoL out
/// the wrong virtual/Wi-Fi adapter).
pub async fn send_wol_packet(target: WolTarget) -> std::io::Result<()> {
    send_wol_packet_with_mask(target, None).await
}

/// Sends a real Wake-on-LAN magic packet (`6x 0xFF + 16x MAC`) on UDP ports 9 & 7 using the
/// target's real subnet mask (e.g. `/21` -> `192.168.23.255`) when known, plus `/24` fallback
/// and `255.255.255.255`.
pub async fn send_wol_packet_with_mask(
    (mac, peer_ip): WolTarget,
    netmask: Option<Ipv4Addr>,
) -> std::io::Result<()> {
    let pkt = build_magic_packet(mac);

    let mut bind_ips: Vec<Ipv4Addr> = Vec::new();
    let mut dest_ips: Vec<Ipv4Addr> = vec![Ipv4Addr::BROADCAST];

    if let Some(ip) = peer_ip {
        if let Some(mask) = netmask
            && let Some(bcast) = crate::wol::directed_broadcast(ip, mask)
            && !dest_ips.contains(&bcast)
        {
            dest_ips.push(bcast);
        }
        let o = ip.octets();
        let bcast24 = Ipv4Addr::new(o[0], o[1], o[2], 255);
        if !dest_ips.contains(&bcast24) {
            dest_ips.push(bcast24);
        }
        if !dest_ips.contains(&ip) {
            dest_ips.push(ip);
        }
        // Learn the exact local IPv4 of the NIC that routes to `ip` (0.05 ms, no shell/unsafe).
        if let Ok(probe) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await
            && probe.connect(SocketAddrV4::new(ip, 9)).await.is_ok()
            && let Ok(SocketAddr::V4(local)) = probe.local_addr()
            && !local.ip().is_unspecified()
            && !local.ip().is_loopback()
        {
            bind_ips.push(*local.ip());
        }
    }
    bind_ips.push(Ipv4Addr::UNSPECIFIED);

    let mut sent_any = false;
    let mut last_err: Option<std::io::Error> = None;
    for burst in 0..2 {
        if burst > 0 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        for &bind_ip in &bind_ips {
            let sock = match UdpSocket::bind(SocketAddrV4::new(bind_ip, 0)).await {
                Ok(s) => s,
                Err(e) => {
                    last_err = Some(e);
                    continue;
                }
            };
            if let Err(e) = sock.set_broadcast(true) {
                last_err = Some(e);
                continue;
            }
            for &dst_ip in &dest_ips {
                for port in [9u16, 7u16] {
                    match sock.send_to(&pkt, SocketAddrV4::new(dst_ip, port)).await {
                        Ok(_) => sent_any = true,
                        Err(e) => last_err = Some(e),
                    }
                }
            }
        }
    }
    if sent_any {
        Ok(())
    } else {
        Err(last_err.unwrap_or_else(|| std::io::Error::other("WoL paketi gönderilemedi")))
    }
}

/// Wakes many PCs at once (each packet is repeated after a pause); returns how many were sent.
pub async fn wake_all(targets: Vec<WolTarget>) -> usize {
    send_together(targets.into_iter().map(|t| async move { send_wol_packet(t).await.is_ok() })).await
}

/// Wakes many PCs at once using each host's known IPv4 subnet mask when available.
pub async fn wake_all_with_mask(targets: Vec<(WolTarget, Option<Ipv4Addr>)>) -> usize {
    send_together(
        targets
            .into_iter()
            .map(|(t, mask)| async move { send_wol_packet_with_mask(t, mask).await.is_ok() }),
    )
    .await
}

/// On (re)connect of a PC targeted by the open update job: sends the package if it is still on
/// an older version, records "güncel" when it reports the target version, and powers it down
/// again if the server woke it for the update (plan.md §8.1 step 8).
pub async fn resume_client_update(
    hub: &Arc<Mutex<ServerHub>>,
    sessions: &Arc<Mutex<LiveSessions>>,
    store: Option<&Arc<ServerStore>>,
    host_id: &str,
    installed_version: &str,
) {
    use crate::update_job::{HelloDecision, send_update_command, send_update_payload};
    let now = chrono::Utc::now().timestamp();
    let mut s = sessions.lock().await;
    let Some(tx) = s.senders.get(host_id).cloned() else {
        return;
    };
    let auto_started = match s.bundled_client.clone() {
        Some(pkg) => crate::update_job::ClientUpdateJob::enroll_auto(
            &mut s.client_update,
            &pkg,
            host_id,
            installed_version,
            now,
        )
        .then(|| pkg.manifest.version.clone()),
        None => None,
    };
    if let Some(ver) = auto_started {
        drop(s);
        audit_and_persist(
            &mut *hub.lock().await,
            store.map(Arc::as_ref),
            "server",
            "update.clients_auto",
            host_id,
            &ver,
        );
        s = sessions.lock().await;
    }
    let Some(job) = s.client_update.as_mut() else {
        return;
    };
    let decision = job.on_hello(host_id, installed_version, now);
    let woken = job.hosts.get(host_id).is_some_and(|e| e.woken_by_wol);
    match decision {
        HelloDecision::Send => {
            let (job_id, manifest, payload) = (job.job_id.clone(), job.manifest.clone(), job.payload.clone());
            drop(s);
            let (hub, sessions, host_id) = (hub.clone(), sessions.clone(), host_id.to_owned());
            let store = store.cloned();
            // Transfer runs in its own task: never block this session's reader or hold the lock.
            tokio::spawn(async move {
                let mut cur_tx = tx;
                for attempt in 0..2 {
                    let now = chrono::Utc::now().timestamp();
                    // Register the request_id before the command is queued: an immediate client
                    // `Result` (e.g. "update already in progress") must match the job.
                    let req_id = Uuid::new_v4().to_string();
                    let sent = {
                        let mut s = sessions.lock().await;
                        match s.client_update.as_mut() {
                            Some(j) if j.job_id == job_id => {
                                if attempt > 0
                                    && j.hosts.get(&host_id).is_none_or(|e| {
                                        e.status != elab_update::HostUpdateStatus::Bekliyor
                                    })
                                {
                                    return;
                                }
                                j.mark_sent(&host_id, req_id.clone(), now)
                            }
                            _ => return, // cancelled/replaced meanwhile
                        }
                    };
                    let mut next_tx_if_reconnected: Option<ClientTx> = None;
                    let detail = match send_update_command(&cur_tx, req_id.clone(), &manifest, payload.len(), woken).await {
                        Ok(req_id) => {
                            match send_update_payload(&cur_tx, &req_id, &payload, &sent).await {
                                Ok(()) => format!("{} gönderildi ({} bayt)", manifest.version, payload.len()),
                                Err(e) => {
                                    // Session closed mid-transfer: retry on the next Hello (only if still Gonderildi).
                                    let mut s = sessions.lock().await;
                                    let reverted = s
                                        .client_update
                                        .as_mut()
                                        .filter(|j| j.job_id == job_id)
                                        .is_some_and(|j| {
                                            j.mark_retry(&host_id, &req_id, &e, chrono::Utc::now().timestamp())
                                        });
                                    if reverted {
                                        next_tx_if_reconnected = s
                                            .senders
                                            .get(&host_id)
                                            .filter(|newer| newer.generation != cur_tx.generation)
                                            .cloned();
                                    }
                                    e
                                }
                            }
                        }
                        Err(e) => {
                            // `on_hello` already claimed the PC as "gönderildi"; release it.
                            let mut s = sessions.lock().await;
                            let reverted = s
                                .client_update
                                .as_mut()
                                .filter(|j| j.job_id == job_id)
                                .is_some_and(|j| j.mark_retry(&host_id, &req_id, &e, now));
                            if reverted {
                                next_tx_if_reconnected = s
                                    .senders
                                    .get(&host_id)
                                    .filter(|newer| newer.generation != cur_tx.generation)
                                    .cloned();
                            }
                            e
                        }
                    };
                    audit_and_persist(
                        &mut *hub.lock().await,
                        store.as_deref(),
                        "server",
                        "update.client_sent",
                        &host_id,
                        &detail,
                    );
                    if let Some(newer_tx) = next_tx_if_reconnected {
                        cur_tx = newer_tx;
                        continue;
                    }
                    break;
                }
            });
        }
        HelloDecision::DoneShutdown => {
            drop(s);
            let _ = tx.send_action(ClientAction::Power { kind: elab_proto::messages::PowerKind::Shutdown }).await;
            audit_and_persist(
                &mut *hub.lock().await,
                store.map(Arc::as_ref),
                "server",
                "update.client_done_shutdown",
                host_id,
                "WoL ile açılmıştı",
            );
        }
        HelloDecision::Done => {
            drop(s);
            audit_and_persist(
                &mut *hub.lock().await,
                store.map(Arc::as_ref),
                "server",
                "update.client_done",
                host_id,
                installed_version,
            );
        }
        HelloDecision::NotTargeted | HelloDecision::Wait => {}
    }
}

/// Writes `Zone.Identifier` (`ZoneId=3`) NTFS Alternate Data Stream onto a collected file (plan.md §13).
pub fn write_zone_identifier_ads(file_path: &str) -> std::io::Result<()> {
    std::fs::write(zone_identifier_ads_path(file_path), ZONE_IDENTIFIER_ADS_CONTENT)
}

/// Computes the destination file path for a collected student file under `base_dir/run_folder`.
/// - `ByPc`: `<run_folder>/<PC-01>/<rel_path>`
/// - `ByStudentFolder`: `<run_folder>/<StudentFolder> (<PC-01>)/<inner_rel>` when `rel_path` has
///   a student-named subfolder, or `<run_folder>/_adsiz/<PC-01>/<rel_path>` for loose root files.
fn collect_dest_path(
    base_dir: &std::path::Path,
    run_folder: &str,
    naming: CollectNaming,
    host_id: &str,
    rel_path: &str,
) -> std::path::PathBuf {
    let run_dir = base_dir.join(run_folder);
    match naming {
        CollectNaming::ByPc => run_dir.join(host_id).join(rel_path),
        CollectNaming::ByStudentFolder => {
            let norm = rel_path.replace('/', "\\");
            if let Some((first, rest)) = norm.split_once('\\')
                && !first.is_empty()
                && !rest.is_empty()
            {
                let safe_first = elab_proto::validate::sanitize_student_folder_name(first);
                run_dir.join(format!("{safe_first} ({host_id})")).join(rest)
            } else {
                run_dir.join("_adsiz").join(host_id).join(rel_path)
            }
        }
    }
}

/// `path`, or the first free `name (2).ext` next to it.
fn free_path(path: &std::path::Path) -> std::path::PathBuf {
    let taken = |p: &std::path::Path| std::fs::symlink_metadata(p).is_ok();
    if !taken(path) {
        return path.to_owned();
    }
    let stem = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = path.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2u32..)
        .map(|n| path.with_file_name(format!("{stem} ({n}){ext}")))
        .find(|p| !taken(p))
        .unwrap_or_else(|| path.to_owned())
}

/// Appends one CSV-injection-safe row to `<run_dir>/_liste.csv` (creating it with UTF-8 BOM on first row).
fn append_collect_csv_row(
    run_dir: &std::path::Path,
    host_id: &str,
    rel_path: &str,
    bytes: usize,
    disk_path: &str,
    status: &str,
) {
    use std::io::Write as _;
    let Ok(_guard) = COLLECT_CSV_LOCK.lock() else { return };
    let _ = std::fs::create_dir_all(run_dir);
    let csv_path = run_dir.join("_liste.csv");
    let needs_header = !csv_path.exists();
    let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&csv_path) else {
        return;
    };
    if needs_header {
        let _ = f.write_all("\u{FEFF}PC,Göreli Yol,Boyut (Bayt),Kayıt Yolu,Durum\r\n".as_bytes());
    }
    let line = [
        elab_proto::validate::escape_csv_cell(host_id),
        elab_proto::validate::escape_csv_cell(rel_path),
        bytes.to_string(),
        elab_proto::validate::escape_csv_cell(disk_path),
        elab_proto::validate::escape_csv_cell(status),
    ]
    .join(",");
    let _ = f.write_all(format!("{line}\r\n").as_bytes());
}

/// Announces the files (`FxPut`) and sends them in 16 KB `FxData` chunks over the low-priority
/// `bulk` channel so control frames (`Lock`/`Message`) always preempt file transfer (plan.md §3).
pub async fn send_files_to_targets(
    sessions: &Arc<Mutex<LiveSessions>>,
    targets: &[String],
    job_id: &str,
    target_dir: &str,
    policy: OverwritePolicy,
    files: Vec<LocalFile>,
) -> FilesDispatch {
    let put = |files| {
        let header = FxPutHeader { job_id: job_id.to_owned(), target_dir: target_dir.to_owned(), overwrite: policy, files };
        encode_list_header(header).map(|(header_json, payload)| Frame { kind: FrameKind::FxPut, header_json, payload })
    };
    let metas = files
        .iter()
        .map(|f| FxFileMeta { rel_path: f.rel.clone(), size: f.size, sha256: f.sha256.clone() })
        .collect();
    let (Ok(put_frame), Ok(cancel_frame)) = (put(metas), put(Vec::new())) else {
        if let Some(job) = sessions.lock().await.send_job.as_mut().filter(|j| j.job_id == job_id) {
            for id in targets {
                job.stop_pc(id, "dosya listesi gönderilemeyecek kadar uzun");
            }
        }
        return FilesDispatch::default();
    };
    let needs_list_payload = !put_frame.payload.is_empty();
    let needs_large_files = files.iter().any(|f| f.size > OLD_CLIENT_MAX_FILE_BYTES);

    // Older clients always overwrite, so any other choice would be silently ignored there.
    let supported = |tx: &ClientTx| {
        (tx.list_payload || !needs_list_payload)
            && (tx.file_browser || policy == OverwritePolicy::Overwrite)
            && (tx.large_files || !needs_large_files)
    };
    let mut senders: Vec<(String, ClientTx, Arc<Upload>)> = Vec::new();
    let mut outdated = 0usize;
    {
        let mut guard = sessions.lock().await;
        let s = &mut *guard;
        let mut job = s.send_job.as_mut().filter(|j| j.job_id == job_id);
        for id in targets {
            let refused = match s.senders.get(id) {
                None => "çevrimdışı",
                Some(tx) if !supported(tx) => {
                    outdated += 1;
                    "istemci sürümü eski; önce güncelleyin"
                }
                Some(tx) => {
                    let upload = job.as_ref().and_then(|j| j.pcs.get(id)).map(|pc| pc.upload.clone());
                    senders.push((id.clone(), tx.clone(), upload.unwrap_or_default()));
                    continue;
                }
            };
            if let Some(job) = job.as_mut() {
                job.stop_pc(id, refused);
            }
        }
    }
    let sem = Arc::new(tokio::sync::Semaphore::new(8));
    let files: Arc<[LocalFile]> = files.into();
    let mut handles = Vec::with_capacity(senders.len());
    for (pc_id, tx, upload) in senders {
        let permit = sem.clone().acquire_owned().await.ok();
        tx.record_pending_action(job_id.to_owned(), "fx_put", files.len());
        let (files, put, cancel) = (files.clone(), put_frame.clone(), cancel_frame.clone());
        let (job_id, sessions) = (job_id.to_owned(), sessions.clone());
        handles.push(tokio::spawn(async move {
            let _permit = permit;
            let done = upload_to_pc(&tx, put, cancel, &job_id, &files, &upload).await;
            if let Some(job) = sessions.lock().await.send_job.as_mut().filter(|j| j.job_id == job_id) {
                match &done {
                    Ok(()) => job.uploaded(&pc_id),
                    Err(why) => job.stop_pc(&pc_id, why),
                }
            }
            done.is_ok()
        }));
    }
    let mut dispatched = 0usize;
    for h in handles {
        if matches!(h.await, Ok(true)) {
            dispatched += 1;
        }
    }
    FilesDispatch { dispatched, outdated }
}

/// Queues the announcement and all chunks for one PC; `Err` says why it got less than that.
async fn upload_to_pc(
    tx: &ClientTx,
    put: Frame,
    cancel: Frame,
    job_id: &str,
    files: &[LocalFile],
    upload: &Upload,
) -> Result<(), String> {
    const CHUNK_TIMEOUT: Duration = Duration::from_secs(30);
    const STALLED: &str = "gönderim yarıda kaldı (bağlantı yavaş ya da koptu)";
    let send = |f: Frame| async move {
        match tokio::time::timeout(CHUNK_TIMEOUT, tx.bulk.send(f)).await {
            Ok(Ok(())) => Ok(()),
            _ => Err(STALLED.to_owned()),
        }
    };
    // Lets the PC throw away what it has of an unfinished file. Older clients keep it in memory
    // until the next job.
    let give_up = |why: String| async move {
        if tx.large_files {
            let _ = send(cancel).await;
        }
        Err(why)
    };
    if upload.stopped() {
        return Err(STOPPED_TEXT.into());
    }
    send(put).await?;
    for file in files {
        let header_json = serde_json::json!({ "job_id": job_id, "rel_path": &file.rel }).to_string();
        let data = |payload: Vec<u8>| Frame { kind: FrameKind::FxData, header_json: header_json.clone(), payload };
        if file.size == 0 {
            send(data(Vec::new())).await?;
        }
        let (mut source, mut left) = (None, file.size);
        while left > 0 {
            if upload.stopped() {
                return give_up(STOPPED_TEXT.into()).await;
            }
            if upload.settled(&file.rel) {
                upload.queued.fetch_add(left, Ordering::Relaxed);
                break;
            }
            let (from, open) = (file.clone(), source.take());
            let read = tokio::task::spawn_blocking(move || from.next_block(open, left)).await;
            let (open, block) = match read.unwrap_or_else(|e| Err(e.to_string())) {
                Ok(next) => next,
                Err(why) => return give_up(why).await,
            };
            for chunk in block.chunks(BULK_CHUNK_BYTES) {
                send(data(chunk.to_vec())).await?;
                upload.queued.fetch_add(chunk.len() as u64, Ordering::Relaxed);
            }
            left -= block.len() as u64;
            source = Some(open);
        }
    }
    Ok(())
}

/// [`handle_tls_connection_with_addrs`] for an in-memory `DuplexStream` (no addresses).
#[cfg(test)]
async fn handle_tls_connection<IO>(
    stream: IO,
    acceptor: TlsAcceptor,
    server_cert_der: Arc<Vec<u8>>,
    ca: Arc<LabCa>,
    hub: Arc<Mutex<ServerHub>>,
    sessions: Arc<Mutex<LiveSessions>>,
    store: Option<Arc<ServerStore>>,
) -> std::io::Result<()>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    handle_tls_connection_with_addrs(
        stream,
        String::new(),
        None,
        acceptor,
        server_cert_der,
        ca,
        hub,
        sessions,
        store,
    )
    .await
}

/// Handles a single TLS 1.3 connection: enrollment or a session, chosen by ALPN.
#[allow(clippy::too_many_arguments)]
pub async fn handle_tls_connection_with_addrs<IO>(
    stream: IO,
    server_local_ip: String,
    peer_ip: Option<Ipv4Addr>,
    acceptor: TlsAcceptor,
    server_cert_der: Arc<Vec<u8>>,
    ca: Arc<LabCa>,
    hub: Arc<Mutex<ServerHub>>,
    sessions: Arc<Mutex<LiveSessions>>,
    store: Option<Arc<ServerStore>>,
) -> std::io::Result<()>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let mut tls = tokio::time::timeout(TLS_HANDSHAKE_TIMEOUT, acceptor.accept(stream))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "TLS el sıkışma zaman aşımı"))??;
    let alpn = tls.get_ref().1.alpn_protocol().map(|b| b.to_vec());
    let client_cert_sha256 = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .map(|c| elab_pki::sha256_hex(c.as_ref()));

    match alpn.as_deref() {
        Some(ALPN_ENROLL) => {
            handle_enroll_stream(&mut tls, &server_cert_der, &ca, &hub, store.as_deref()).await
        }
        Some(ALPN_V1) => {
            let Some(fp) = client_cert_sha256 else {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "mTLS istemci sertifikası zorunlu",
                ));
            };
            handle_mtls_session(tls, fp, server_local_ip, peer_ip, hub, sessions, store).await
        }
        _ => Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "bilinmeyen veya eksik ALPN",
        )),
    }
}

fn enroll_err(kind: std::io::ErrorKind, msg: &str) -> std::io::Error {
    std::io::Error::new(kind, msg.to_owned())
}

async fn read_enroll_frame<IO: AsyncRead + Unpin>(tls: &mut IO) -> std::io::Result<Frame> {
    let f = tokio::time::timeout(ENROLL_STEP_TIMEOUT, read_frame(tls, MAX_ENROLL_FRAME_BYTES))
        .await
        .map_err(|_| enroll_err(std::io::ErrorKind::TimedOut, "kayıt adımı zaman aşımı"))??;
    if !f.kind.allowed_in_enroll() || f.kind != FrameKind::Enroll {
        return Err(enroll_err(std::io::ErrorKind::PermissionDenied, "kayıt kanalında izin verilmeyen çerçeve"));
    }
    Ok(f)
}

async fn handle_enroll_stream<IO: AsyncRead + AsyncWrite + Unpin>(
    tls: &mut IO,
    server_cert_der: &[u8],
    ca: &LabCa,
    hub: &Arc<Mutex<ServerHub>>,
    store: Option<&ServerStore>,
) -> std::io::Result<()> {
    // Read and parse client step1 BEFORE acquiring `ENROLL_GATE` so unauthenticated idle
    // connections cannot DoS the global enrollment lock for 15s at a time (OWASP A04).
    let f1 = read_enroll_frame(tls).await?;
    let step1: EnrollClientStep1 = serde_json::from_str(&f1.header_json)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let peer_spake = B64
        .decode(step1.spake_msg_b64.as_bytes())
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;

    let _gate = tokio::time::timeout(ENROLL_GATE_WAIT, ENROLL_GATE.lock())
        .await
        .map_err(|_| enroll_err(std::io::ErrorKind::TimedOut, "kayıt kuyruğu meşgul"))?;

    let (active_code, lab_name) = {
        let mut h = hub.lock().await;
        let Some(code) = h.enroll.active_code().map(str::to_owned) else {
            return Err(enroll_err(std::io::ErrorKind::PermissionDenied, "kayıt modu kapalı"));
        };
        (code, h.lab_name.clone())
    };

    if step1.lab_name != lab_name {
        return Err(enroll_err(std::io::ErrorKind::PermissionDenied, "lab adı uyuşmuyor"));
    }
    let binding = cert_channel_binding_sha256(server_cert_der);
    let side = SpakeSide::start_server(&active_code, &lab_name, &binding);
    let server_spake_b64 = B64.encode(&side.outbound_msg);
    let shared_key = side
        .finish(&peer_spake)
        .map_err(|_| enroll_err(std::io::ErrorKind::PermissionDenied, "SPAKE2 başarısız"))?;

    // From the moment our SPAKE2 message leaves, anything other than a verified client
    // confirmation (wrong code, disconnect, timeout, garbage) is counted as a failed guess.
    let confirmed = confirm_enroll_client(tls, server_spake_b64, &shared_key).await;
    let step2 = match confirmed {
        Ok(s) => s,
        Err(e) => {
            {
                let mut h = hub.lock().await;
                if h.enroll.record_failure().is_some() {
                    h.audit.record("enroll", "enroll.rotated_after_5_failures", vec![], "rotated");
                    if let Some(st) = &store
                        && let Some(last) = h.audit.recent(1).last()
                    {
                        let _ = st.append_audit(last);
                    }
                }
                if h.enroll.active_code().is_none() {
                    h.audit.record("enroll", "enroll.closed_after_failures", vec![], "closed");
                    if let Some(st) = &store
                        && let Some(last) = h.audit.recent(1).last()
                    {
                        let _ = st.append_audit(last);
                    }
                }
            }
            tokio::time::sleep(ENROLL_FAIL_PENALTY).await;
            return Err(e);
        }
    };

    let display_hostname = sanitize_display_text(&step2.hostname, 64);
    let (host_id, signed) = {
        let mut h = hub.lock().await;
        let host_id = elab_pki::make_host_id(&step2.hostname, |c| {
            h.hosts.keys().any(|k| k.eq_ignore_ascii_case(c))
        });
        let signed = ca
            .sign_client_csr(&step2.csr_pem, &host_id)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
        h.upsert_host(HostRecord::enrolled(&host_id, &display_hostname, &signed.serial_hex, &signed.sha256_hex));
        h.client_secrets
            .insert(host_id.clone(), elab_pki::derive_uninstall_secret_hex(&shared_key));
        h.audit.record("enroll", "enroll.ok", vec![host_id.clone(), display_hostname.clone()], "ok");
        if let Some(st) = store {
            let _ = st.save_state(&h);
            if let Some(last) = h.audit.recent(1).last() {
                let _ = st.append_audit(last);
            }
        }
        (host_id, signed)
    };

    let reply2 = Frame {
        kind: FrameKind::EnrollOk,
        header_json: serde_json::to_string(&EnrollServerStep2 {
            key_confirm_hex: elab_pki::enroll_confirm_hex(&shared_key, true),
            host_id,
            ca_cert_pem: ca.cert_pem.clone(),
            client_cert_pem: signed.cert_pem,
            serial_hex: signed.serial_hex,
        })
        .map_err(std::io::Error::other)?,
        payload: Vec::new(),
    };
    write_frame(tls, &reply2, MAX_ENROLL_FRAME_BYTES).await
}

/// Sends the server SPAKE2 message and requires the client's key confirmation.
async fn confirm_enroll_client<IO: AsyncRead + AsyncWrite + Unpin>(
    tls: &mut IO,
    server_spake_b64: String,
    shared_key: &[u8; 32],
) -> std::io::Result<EnrollClientStep2> {
    let reply1 = Frame {
        kind: FrameKind::EnrollOk,
        header_json: serde_json::to_string(&EnrollServerStep1 { spake_msg_b64: server_spake_b64 })
            .map_err(std::io::Error::other)?,
        payload: Vec::new(),
    };
    write_frame(tls, &reply1, MAX_ENROLL_FRAME_BYTES).await?;
    let f2 = read_enroll_frame(tls).await?;
    let step2: EnrollClientStep2 = serde_json::from_str(&f2.header_json)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let expected = elab_pki::enroll_confirm_hex(shared_key, false);
    if !elab_pki::constant_time_eq(step2.key_confirm_hex.as_bytes(), expected.as_bytes()) {
        return Err(enroll_err(std::io::ErrorKind::PermissionDenied, "kayıt kodu yanlış"));
    }
    Ok(step2)
}

async fn handle_mtls_session<IO>(
    tls: IO,
    client_cert_sha256: String,
    server_local_ip: String,
    peer_ip: Option<Ipv4Addr>,
    hub: Arc<Mutex<ServerHub>>,
    sessions: Arc<Mutex<LiveSessions>>,
    store: Option<Arc<ServerStore>>,
) -> std::io::Result<()>
where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    // Identity comes ONLY from the CA-signed certificate registered at enrollment;
    // unknown or revoked certificates are refused before any Hello is read.
    let host_id = {
        let mut h = hub.lock().await;
        match h.certs.lookup(&client_cert_sha256).map(str::to_owned) {
            Some(id) => id,
            None => {
                if sessions.lock().await.refusal_audit_due(&client_cert_sha256) {
                    let entry = h.audit.record(
                        "mtls",
                        "mtls.rejected_unknown_or_revoked_cert",
                        vec![],
                        &client_cert_sha256[..16],
                    );
                    if let Some(st) = &store {
                        let _ = st.append_audit(&entry);
                    }
                }
                return Err(std::io::Error::new(
                    std::io::ErrorKind::PermissionDenied,
                    "tanınmayan veya iptal edilmiş istemci sertifikası",
                ));
            }
        }
    };

    let (mut rd, mut wr) = tokio::io::split(tls);

    // First frame on mTLS session must be Hello
    let first = tokio::time::timeout(Duration::from_secs(15), read_frame(&mut rd, MAX_SESSION_FRAME_BYTES))
        .await
        .map_err(|_| std::io::Error::new(std::io::ErrorKind::TimedOut, "hello zaman aşımı"))??;
    if first.kind != FrameKind::Hello {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "ilk çerçeve Hello olmalı"));
    }
    let hello: HelloMsg = serde_json::from_str(&first.header_json)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    if hello.protocol_version != elab_proto::PROTOCOL_VERSION {
        let mut h = hub.lock().await;
        if sessions.lock().await.refusal_audit_due(&client_cert_sha256) {
            let versions = format!("client={} server={}", hello.protocol_version, elab_proto::PROTOCOL_VERSION);
            audit_and_persist(&mut h, store.as_deref(), &host_id, "mtls.protocol_mismatch", &host_id, &versions);
        }
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidData, "protokol sürümü uyuşmuyor"));
    }

    let (ctrl_tx, mut ctrl_rx) = mpsc::channel::<Frame>(64);
    let ctrl_tx_pong = ctrl_tx.clone();
    let (bulk_tx, mut bulk_rx) = mpsc::channel::<Frame>(32);

    let (shutdown_tx, mut shutdown_rx) = tokio::sync::watch::channel(false);
    let (generation, cfg_action, sites_action, mute_again, auto_show_frame, session_tx) = {
        let mut h = hub.lock().await;
        let mut s = sessions.lock().await;
        // Re-verify certificate registration under the combined lock so a host revoked while
        // waiting for Hello can never resurrect itself in `hub.hosts` or `sessions.senders` (OWASP A01/A07).
        if h.certs.lookup(&client_cert_sha256) != Some(host_id.as_str()) {
            h.audit.record("mtls", "mtls.rejected_revoked_during_hello", vec![host_id.clone()], "revoked");
            if let Some(st) = &store
                && let Some(last) = h.audit.recent(1).last()
            {
                let _ = st.append_audit(last);
            }
            return Err(std::io::Error::new(
                std::io::ErrorKind::PermissionDenied,
                "istemci sertifikası iptal edilmiş",
            ));
        }
        let mut rec = h
            .hosts
            .get(&host_id)
            .cloned()
            .unwrap_or_else(|| HostRecord::enrolled(&host_id, "", "", &client_cert_sha256));
        // Hello fields are display data only; they never change the identity (`rec.id`).
        rec.hostname = sanitize_display_text(&hello.hostname, 64);
        rec.account_name = sanitize_display_text(&hello.account_name, 64);
        rec.room = sanitize_display_text(&hello.room, 64);
        rec.os_version = sanitize_display_text(&hello.os_version, 64);
        rec.os_edition = sanitize_display_text(&hello.os_edition, 48);
        rec.is_win10 = hello.is_win10;
        rec.online = true;
        rec.last_seen_unix = chrono::Utc::now().timestamp();
        rec.locked = hello.locked;
        // The PC frees its sound when the connection is lost; a short break must not end the
        // teacher's command.
        let wanted = *rec.muted.get_or_insert(hello.muted);
        let mute_again = (hello.lesson_tools && wanted != hello.muted).then_some(wanted);
        let new_mac = sanitize_display_text(&hello.mac, 32);
        if !new_mac.is_empty() && crate::wol::parse_mac(&new_mac).is_ok() {
            rec.mac = new_mac;
        }
        let new_ip = sanitize_display_text(&hello.ip, 48);
        if !new_ip.is_empty() {
            rec.ip = new_ip;
        }
        let new_mask = sanitize_display_text(&hello.netmask, 24);
        if !new_mask.is_empty() && new_mask.parse::<Ipv4Addr>().is_ok() {
            rec.netmask = new_mask;
        }
        if rec.fg_app.is_empty() {
            rec.fg_app = "Masaüstü".into();
        }
        rec.folder_used_mb = hello.folder_used_mb;
        rec.folder_total_mb = hello.folder_total_mb;
        rec.cert_sha256 = client_cert_sha256.clone();
        rec.app_version = sanitize_display_text(&hello.app_version, 32);
        // The PC may have been restarted for another student: it says the name again right away.
        rec.student_name.clear();
        h.upsert_host(rec);
        let mut clean_freeze = hello.freeze;
        clean_freeze.protected_volumes = clean_freeze
            .protected_volumes
            .into_iter()
            .take(16)
            .map(|v| sanitize_display_text(&v, 8))
            .filter(|v| !v.is_empty())
            .collect();
        h.update_freeze_state(&host_id, clean_freeze);

        s.next_generation += 1;
        let g = s.next_generation;
        let mut tx = ClientTx::with_shutdown(ctrl_tx, bulk_tx, shutdown_tx.clone(), g, server_local_ip, peer_ip);
        tx.list_payload = hello.list_payload;
        tx.signed_stream = hello.signed_stream;
        tx.file_browser = hello.file_browser;
        tx.lesson_tools = hello.lesson_tools;
        tx.large_files = hello.large_files;
        tx.stream_repair = hello.stream_repair;
        let cfg = h.build_client_config_action(&host_id);
        let sites = h.build_client_sites_action(&host_id);
        if let Some(prev) = s.senders.insert(host_id.clone(), tx.clone()) {
            let _ = prev.shutdown.send(true);
            s.fail_file_work(&host_id);
        }
        if s.grid_hidden {
            tx.offer_thumb_pace(false);
        }
        // Keep active broadcast's unicast peer list in sync when students connect/reconnect.
        if let Some(active) = s.broadcast.as_ref() {
            active.sync_audience(&s.senders);
        }
        // A remote session of the previous connection cannot continue on this one.
        if s.remote.on_disconnect(&host_id).is_some() {
            audit_and_persist(&mut h, store.as_deref(), &host_id, "remote.ended", &host_id, "yeniden bağlandı");
        }
        // If a teacher screen broadcast is active and this PC was not explicitly excluded,
        // automatically enroll it into the live stream. The full-frame refresh pulse is scheduled
        // after `writer_handle` is spawned so the student has time to receive `ShowStart` and join
        // UDP multicast first.
        let show_frame = if let Some(active) = s.broadcast.as_ref()
            && hello.signed_stream
            && !active.excluded_hosts.contains(&host_id)
            && let Ok(header_json) = serde_json::to_string(&active.start_msg)
        {
            Some((
                active.start_msg.session_id.clone(),
                Frame {
                    kind: FrameKind::ShowStart,
                    header_json,
                    payload: Vec::new(),
                },
            ))
        } else {
            None
        };
        (g, cfg, sites, mute_again, show_frame, tx)
    };
    // Push authoritative server config (emergency Argon2id hash, hotkey, safety-net) on every Hello.
    let _ = session_tx.send_action(cfg_action).await;
    // Then the current blocked-sites list, so a PC that missed list edits while offline catches up.
    if let Some(sites_action) = sites_action
        && let Err(e) = session_tx.send_action(sites_action).await
    {
        audit_and_persist(&mut *hub.lock().await, store.as_deref(), &host_id, "sites.push_failed", &host_id, &e);
    }
    if let Some(on) = mute_again {
        let _ = session_tx.send_action(ClientAction::Mute { on }).await;
    }
    let auto_show_session_id = if let Some((sid, show_frame)) = auto_show_frame {
        let _ = session_tx.send_control(show_frame).await;
        Some(sid)
    } else {
        None
    };
    drop(session_tx);
    resume_client_update(&hub, &sessions, store.as_ref(), &host_id, &hello.app_version).await;

    // Priority writer task: control frames strictly preempt bulk frames (plan.md §3)
    let writer_shutdown = shutdown_tx.clone();
    let writer_handle = tokio::spawn(async move {
        loop {
            let next = tokio::select! {
                biased;
                Some(ctrl) = ctrl_rx.recv() => ctrl,
                Some(bulk) = bulk_rx.recv() => bulk,
                else => break,
            };
            let written = tokio::time::timeout(
                FRAME_WRITE_TIMEOUT,
                write_frame(&mut wr, &next, MAX_SESSION_FRAME_BYTES),
            )
            .await;
            if !matches!(written, Ok(Ok(()))) {
                let _ = writer_shutdown.send(true);
                break;
            }
        }
    });
    if let Some(show_sid) = auto_show_session_id {
        let sessions_ref = sessions.clone();
        tokio::spawn(async move {
            for delay_ms in [350u64, 900u64, 3000u64] {
                tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                let s = sessions_ref.lock().await;
                if let Some(active) = s.broadcast.as_ref()
                    && active.start_msg.session_id == show_sid
                    && let Some(sender) = active.sender.as_ref()
                {
                    sender.request_full_refresh();
                } else {
                    break;
                }
            }
        });
    }

    // Reader loop with 60s idle timeout + immediate termination on revoke/writer error (plan.md §3)
    let mut fx_partial: HashMap<(String, String), Vec<u8>> = HashMap::new();
    let mut restrict_audit_window = (tokio::time::Instant::now(), 0u32);
    loop {
        if *shutdown_rx.borrow() {
            break;
        }
        let frame = tokio::select! {
            biased;
            _ = shutdown_rx.changed() => {
                if *shutdown_rx.borrow() {
                    break;
                }
                continue;
            }
            res = tokio::time::timeout(Duration::from_secs(60), read_frame(&mut rd, MAX_SESSION_FRAME_BYTES)) => {
                match res {
                    Ok(Ok(f)) => f,
                    _ => break,
                }
            }
        };
        match frame.kind {
            FrameKind::RemoteCtl => {
                // Only `Status` is meaningful from a client; `Start`/`Stop` are ignored by `on_status`.
                if let Ok(msg) = serde_json::from_str::<RemoteCtlMsg>(&frame.header_json)
                    && validate_ctl(&msg).is_ok()
                {
                    let ended = sessions.lock().await.remote.on_status(&host_id, &msg);
                    if let Some(e) = ended {
                        let mut h = hub.lock().await;
                        audit_and_persist(&mut h, store.as_deref(), &host_id, "remote.ended", &host_id, &e.reason);
                    }
                }
            }
            FrameKind::ShowReport => {
                if let Ok(report) = serde_json::from_str::<ShowReportMsg>(&frame.header_json)
                    && let Some(active) = sessions.lock().await.broadcast.as_ref()
                    && active.start_msg.session_id == report.session_id
                    && !active.excluded_hosts.contains(&host_id)
                    && let Some(sender) = active.sender.as_ref()
                {
                    sender.on_report(report.lost, report.expected, report.refresh);
                }
            }
            FrameKind::RemoteFrame => {
                if let Ok(header) = serde_json::from_str::<RemoteFrameHeader>(&frame.header_json)
                    && sessions.lock().await.remote.accepts(&host_id, &header)
                {
                    let now = chrono::Utc::now().timestamp();
                    let applied = if header.h264 {
                        // H.264 decode is CPU/COM work: lend the decoder out, decode on a blocking
                        // thread, then hand it back. The sessions lock is never held across it.
                        let job = sessions.lock().await.remote.take_h264_job(&host_id, &header, frame.payload.len());
                        match job {
                            Ok(Some(job)) => {
                                let payload = frame.payload;
                                let hdr = header.clone();
                                match tokio::task::spawn_blocking(move || job.run(&hdr, &payload)).await {
                                    Ok(done) => Ok(sessions.lock().await.remote.finish_h264(&host_id, &header, done, now)),
                                    Err(e) => Err(format!("H.264 çözme görevi: {e}")),
                                }
                            }
                            Ok(None) => Ok(false),
                            Err(e) => Err(e),
                        }
                    } else {
                        // Decompression is CPU work: never under the async sessions lock.
                        let payload = frame.payload;
                        let hdr = header.clone();
                        let decoded = tokio::task::spawn_blocking(move || crate::remote::decode_frame_tiles(&hdr, &payload))
                            .await
                            .unwrap_or_else(|e| Err(format!("karo açma görevi: {e}")));
                        match decoded {
                            Ok(d) => sessions.lock().await.remote.apply_decoded(&host_id, &header, &d, now),
                            Err(e) => Err(e),
                        }
                    };
                    if let Err(e) = applied {
                        // Malformed frame from an authenticated client: end that session.
                        let (tx, ended) = {
                            let mut s = sessions.lock().await;
                            (s.senders.get(&host_id).cloned(), s.remote.end_session(&host_id, &header.session_id))
                        };
                        if ended {
                            let stop = RemoteCtlMsg::Stop { session_id: header.session_id.clone() };
                            if let (Some(tx), Ok(f)) = (tx, remote_ctl_frame(&stop)) {
                                let _ = tx.send_control(f).await;
                            }
                            let mut h = hub.lock().await;
                            let reason = sanitize_display_text(&e, 200);
                            audit_and_persist(&mut h, store.as_deref(), &host_id, "remote.bad_frame", &host_id, &reason);
                        }
                    }
                }
            }
            FrameKind::Ping => {
                if let Ok(p) = serde_json::from_str::<PingMsg>(&frame.header_json) {
                    let mut h = hub.lock().await;
                    if let Some(host) = h.hosts.get_mut(&host_id) {
                        // Non-finite floats serialize as `null` and would make clients.json
                        // unreadable on the next start (permanent DoS from one bad Ping).
                        let finite = |v: f32| if v.is_finite() { v } else { 0.0 };
                        host.service_ram_mb = finite(p.service_ram_mb);
                        host.helper_ram_mb = finite(p.helper_ram_mb);
                        host.cpu_percent = finite(p.cpu_percent);
                        host.last_seen_unix = chrono::Utc::now().timestamp();
                        host.freeze.overlay_used_mb = p.overlay_used_mb;
                    }
                    drop(h);
                    let _ = ctrl_tx_pong.try_send(Frame {
                        kind: FrameKind::Ping,
                        header_json: "{}".into(),
                        payload: Vec::new(),
                    });
                }
            }
            FrameKind::FgApp => {
                if frame.payload.len() <= MAX_FG_ICON_BYTES
                    && let Ok(fg) = serde_json::from_str::<FgAppMsg>(&frame.header_json)
                {
                    let mut h = hub.lock().await;
                    if let Some(host) = h.hosts.get_mut(&host_id) {
                        host.fg_app = sanitize_display_text(&fg.display_name, 64);
                        if let Some(name) = fg.student_name {
                            host.student_name = elab_proto::validate::clean_student_name(&name).unwrap_or_default();
                        }
                    }
                }
            }
            FrameKind::Result => {
                if let Ok(r) = serde_json::from_str::<CommandResultMsg>(&frame.header_json) {
                    let now = chrono::Utc::now().timestamp();
                    let clean_msg = sanitize_display_text(&r.message, 200);
                    let (matched_update, action_name) = {
                        let mut s = sessions.lock().await;
                        let matched = s
                            .client_update
                            .as_mut()
                            .is_some_and(|j| j.on_result(&host_id, &r.request_id, r.ok, &clean_msg, now));
                        let action = s.take_pending_action(&host_id, &r.request_id);
                        if action.is_some() {
                            s.probes.answer(&host_id, &r.request_id, r.ok, &clean_msg);
                        }
                        match action {
                            Some("fx_put") => {
                                if let Some(job) = s.send_job.as_mut().filter(|j| j.job_id == r.request_id) {
                                    job.on_result(&host_id, r.ok, &r.message);
                                }
                            }
                            Some("fx_get") if s.collect_job_id.as_deref() == Some(r.request_id.as_str()) => {
                                s.collect_progress.finish(&host_id, r.ok, &clean_msg);
                            }
                            _ => {}
                        }
                        (matched, action)
                    };
                    if matched_update {
                        if !r.ok {
                            let mut h = hub.lock().await;
                            h.audit.record(&host_id, "update.client_error", vec![host_id.clone()], clean_msg);
                            if let Some(st) = &store
                                && let Some(last) = h.audit.recent(1).last()
                            {
                                let _ = st.append_audit(last);
                            }
                        }
                    } else if let Some(action_label) = action_name {
                        // Automatic post-Hello `config` ok replies must never erase an earlier
                        // command failure (e.g. `freeze_setup` failed before reboot).
                        if action_label == "config" && r.ok {
                            continue;
                        }
                        let mut h = hub.lock().await;
                        if action_label == "fx_get"
                            && let Some(job) = h.active_collect.as_mut().filter(|j| j.job_id == r.request_id)
                        {
                            job.finish_pc(&host_id);
                            if job.lock_after
                                && r.ok
                                && let Some(host) = h.hosts.get_mut(&host_id)
                            {
                                host.locked = true;
                            }
                        }
                        if let "mute" | "unmute" = action_label
                            && !r.ok
                            && let Some(host) = h.hosts.get_mut(&host_id)
                        {
                            host.muted = Some(action_label == "unmute");
                        }
                        let result_msg = if action_label == "exec" {
                            sanitize_display_text(&r.message, 3500)
                        } else {
                            clean_msg
                        };
                        h.record_command_result(&host_id, &r.request_id, action_label, r.ok, &result_msg, now);
                        // The client lifted its restrictions: otherwise the next `Hello` would answer
                        // with the old flags and block everything again.
                        let torn_down = action_label == "freeze_teardown" && r.ok;
                        if torn_down
                            && let Some(host) = h.hosts.get_mut(&host_id)
                        {
                            host.usb_blocked = false;
                            host.internet_blocked = false;
                            host.sites_enabled = false;
                        }
                        // Persist to disk only on failure so normal ok traffic cannot hammer disk I/O (A04).
                        if (!r.ok || torn_down)
                            && let Some(st) = &store
                        {
                            let _ = st.save_state(&h);
                            if !r.ok
                                && let Some(last) = h.audit.recent(1).last() {
                                let _ = st.append_audit(last);
                            }
                        }
                    }
                    // Unmatched request_id results are silently ignored (prevents spoofed Result flood / A04).
                }
            }
            FrameKind::Thumb => {
                // Bound thumbnail RAM per host (OWASP A04) so a compromised client cannot pin 16 MiB.
                const MAX_THUMB_BYTES: usize = 2 * 1024 * 1024;
                if frame.payload.len() <= MAX_THUMB_BYTES {
                    let mut s = sessions.lock().await;
                    if frame.payload.is_empty() {
                        s.thumbs.remove(&host_id); // Nobody is logged on any more.
                    } else {
                        s.probes.picture(&host_id);
                        s.thumbs.insert(host_id.clone(), Arc::new(frame.payload));
                    }
                }
            }
            FrameKind::FreezeState => {
                if let Ok(ev) = serde_json::from_str::<FreezeStateEvent>(&frame.header_json) {
                    let mut h = hub.lock().await;
                    let mut summary = h.hosts.get(&host_id).map(|x| x.freeze.clone()).unwrap_or_default();
                    if let Some(sup) = ev.supported {
                        summary.supported = sup;
                    }
                    if let Some(uwf) = ev.uwf_enabled {
                        summary.uwf_enabled = uwf;
                    }
                    summary.current_enabled = ev.current_enabled;
                    summary.next_enabled = ev.next_enabled;
                    summary.authorized = ev.authorized && !ev.persistent_overlay;
                    summary.protected_volumes = ev
                        .protected_volumes
                        .into_iter()
                        .take(16)
                        .map(|v| sanitize_display_text(&v, 8))
                        .filter(|v| !v.is_empty())
                        .collect();
                    summary.canary = ev.canary;
                    h.update_freeze_state(&host_id, summary);
                }
            }
            FrameKind::RestrictEvent => {
                if let Ok(ev) = serde_json::from_str::<RestrictEventMsg>(&frame.header_json) {
                    let mut h = hub.lock().await;
                    if restrict_audit_window.0.elapsed() >= Duration::from_secs(60) {
                        restrict_audit_window = (tokio::time::Instant::now(), 0);
                    }
                    restrict_audit_window.1 = restrict_audit_window.1.saturating_add(1);
                    let audit_store =
                        store.as_deref().filter(|_| restrict_audit_window.1 <= MAX_RESTRICT_AUDITS_PER_MIN);
                    match ev {
                        RestrictEventMsg::UsbTamperRestored => {
                            h.push_alert(AlertRecord {
                                host_id: host_id.clone(),
                                kind: AlertKind::UsbTamper,
                                first_detected: chrono::Utc::now().to_rfc3339(),
                                unprotected_boots: 0,
                                detail: "USB engeli kurcalandı ve geri uygulandı".into(),
                                sticky: false,
                            });
                            audit_and_persist(&mut h, audit_store, &host_id, "restrict.usb_tamper", &host_id, "geri uygulandı");
                        }
                        RestrictEventMsg::InternetTamperRestored => {
                            h.push_alert(AlertRecord {
                                host_id: host_id.clone(),
                                kind: AlertKind::InternetTamper,
                                first_detected: chrono::Utc::now().to_rfc3339(),
                                unprotected_boots: 0,
                                detail: "İnternet engeli kurcalandı ve geri uygulandı".into(),
                                sticky: false,
                            });
                            audit_and_persist(&mut h, audit_store, &host_id, "restrict.internet_tamper", &host_id, "geri uygulandı");
                        }
                    }
                }
            }
            FrameKind::FxListing => {
                if let Ok(listing) = decode_list_header::<FxListingHeader>(&frame.header_json, &frame.payload) {
                    let mut s = sessions.lock().await;
                    // Only the PC that was asked may answer.
                    if s.fx_waiters.get(&listing.request_id).is_some_and(|(pc, _)| pc == &host_id)
                        && let Some((_, waiter)) = s.fx_waiters.remove(&listing.request_id)
                    {
                        let _ = waiter.send(listing);
                    }
                }
            }
            FrameKind::FxManifest => {
                let Ok(manifest) = decode_list_header::<FxManifestHeader>(&frame.header_json, &frame.payload) else {
                    let mut h = hub.lock().await;
                    audit_and_persist(&mut h, store.as_deref(), &host_id, "fx.bad_manifest", &host_id, "dropped");
                    break;
                };
                let mut h = hub.lock().await;
                let accepted = match &mut h.active_collect {
                    Some(job) if job.job_id == manifest.job_id => {
                        job.register_manifest(&host_id, manifest.files).is_ok()
                    }
                    _ => false,
                };
                if !accepted {
                    audit_and_persist(&mut h, store.as_deref(), &host_id, "fx.unsolicited_or_quota_drop", &host_id, "dropped");
                    break; // Immediate disconnect on unsolicited/quota violation (plan.md §13)
                }
                let blocked = h.active_collect.as_ref().map_or(0, |j| j.ignored_count(&host_id));
                if blocked > 0 {
                    let detail = format!("{blocked} dosya türü nedeniyle alınmadı");
                    audit_and_persist(&mut h, store.as_deref(), &host_id, "fx.blocked_type", &host_id, &detail);
                }
            }
            FrameKind::FxData => {
                let Ok(hdr) = serde_json::from_str::<serde_json::Value>(&frame.header_json) else {
                    break;
                };
                let Some(req_job_id) = hdr.get("job_id").and_then(|v| v.as_str()) else {
                    break;
                };
                let Some(rel_path) = hdr.get("rel_path").and_then(|v| v.as_str()) else {
                    break;
                };
                let (accepted, expected_size, job_id) = {
                    let mut h = hub.lock().await;
                    if h.active_collect
                        .as_mut()
                        .is_some_and(|j| j.job_id == req_job_id && j.is_ignored(&host_id, rel_path))
                    {
                        continue;
                    }
                    let res = match &mut h.active_collect {
                        Some(job) if job.job_id == req_job_id => {
                            let ok = job.accept_chunk(&host_id, rel_path, frame.payload.len() as u64).is_ok();
                            let exp = job.declared.get(&(host_id.clone(), rel_path.to_owned())).map(|m| m.size);
                            (ok, exp, job.job_id.clone())
                        }
                        _ => (false, None, String::new()),
                    };
                    if !res.0 {
                        let path = sanitize_display_text(rel_path, 200);
                        audit_and_persist(&mut h, store.as_deref(), &host_id, "fx.unsolicited_data_drop", &host_id, &path);
                    }
                    res
                };
                if !accepted {
                    break;
                }
                fx_partial.retain(|(j, _), _| j == &job_id);
                let partial_key = (job_id.clone(), rel_path.to_owned());
                let buf = fx_partial.entry(partial_key.clone()).or_default();
                buf.extend_from_slice(&frame.payload);
                if expected_size.is_some_and(|sz| buf.len() as u64 >= sz) {
                    let mut completed = fx_partial.remove(&partial_key).unwrap_or_default();
                    let verified = {
                        let h = hub.lock().await;
                        h.active_collect
                            .as_ref()
                            .is_some_and(|j| j.verify_complete_file(&host_id, rel_path, &completed).is_ok())
                    };
                    if !verified {
                        // A dropped file must be visible to the teacher, not silently missing.
                        let mut h = hub.lock().await;
                        let path = sanitize_display_text(rel_path, 200);
                        audit_and_persist(&mut h, store.as_deref(), &host_id, "fx.hash_mismatch", &host_id, &path);
                        let mut s = sessions.lock().await;
                        if s.collect_job_id.as_deref() == Some(job_id.as_str()) {
                            s.collect_progress.note_file(&host_id, rel_path, Some("bozuk geldi"));
                        }
                    }
                    if verified {
                        let byte_len = completed.len();
                        let mut write_err: Option<String> = None;
                        let mut motw_warn: Option<String> = None;
                        let mut disk_path: Option<String> = None;
                        let (collect_dir, run_folder, naming, direct) = {
                            let s = sessions.lock().await;
                            if s.collect_job_id.as_deref() == Some(job_id.as_str()) {
                                (
                                    s.collect_dir.clone(),
                                    s.collect_folder_name.clone().unwrap_or_else(|| job_id.clone()),
                                    s.collect_naming.unwrap_or(CollectNaming::ByPc),
                                    s.collect_direct,
                                )
                            } else {
                                continue;
                            }
                        };
                        if let Some(dir) = &collect_dir {
                            let dir_c = dir.clone();
                            let run_folder_c = run_folder.clone();
                            let host_c = host_id.clone();
                            let rel_c = rel_path.to_owned();
                            let bytes_for_disk = std::mem::take(&mut completed);
                            let (dp, we, mw) = tokio::task::spawn_blocking(move || {
                                let dest = if direct {
                                    free_path(&dir_c.join(&rel_c))
                                } else {
                                    collect_dest_path(&dir_c, &run_folder_c, naming, &host_c, &rel_c)
                                };
                                let run_dir = dir_c.join(&run_folder_c);
                                let csv_row = |disk_path: &str, status: &str| {
                                    if !direct {
                                        append_collect_csv_row(&run_dir, &host_c, &rel_c, bytes_for_disk.len(), disk_path, status);
                                    }
                                };
                                match crate::store::write_atomic(&dest, &bytes_for_disk) {
                                    Ok(()) => {
                                        let dest_str = dest.to_string_lossy().into_owned();
                                        let motw = write_zone_identifier_ads(&dest_str).err().map(|e| {
                                            format!("dosya kaydedildi ancak Zone.Identifier (MOTW) yazılamadı: {e}")
                                        });
                                        csv_row(
                                            &dest_str,
                                            if motw.is_some() { "kaydedildi (MOTW uyarısı)" } else { "kaydedildi" },
                                        );
                                        (Some(dest_str), None, motw)
                                    }
                                    Err(e) => {
                                        let err_s = e.to_string();
                                        csv_row("", &format!("hata: {err_s}"));
                                        (None, Some(err_s), None)
                                    }
                                }
                            })
                            .await
                            .unwrap_or_else(|_| (None, Some("disk yazma görevi iptal edildi".into()), None));
                            disk_path = dp;
                            write_err = we;
                            motw_warn = mw;
                        }
                        if write_err.is_some() || motw_warn.is_some() {
                            let mut h = hub.lock().await;
                            if let Some(err) = &write_err {
                                h.audit.record(
                                    &host_id,
                                    "fx.write_failed",
                                    vec![host_id.clone(), rel_path.to_owned()],
                                    err.as_str(),
                                );
                                if let Some(st) = store.as_ref()
                                    && let Some(last) = h.audit.recent(1).last()
                                {
                                    let _ = st.append_audit(last);
                                }
                            }
                            if let Some(warn) = &motw_warn {
                                h.audit.record(
                                    &host_id,
                                    "fx.motw_failed",
                                    vec![host_id.clone(), rel_path.to_owned()],
                                    warn.as_str(),
                                );
                                if let Some(st) = store.as_ref()
                                    && let Some(last) = h.audit.recent(1).last()
                                {
                                    let _ = st.append_audit(last);
                                }
                            }
                        }
                        let mut s = sessions.lock().await;
                        if s.collect_job_id.as_deref() != Some(job_id.as_str()) {
                            continue;
                        }
                        s.collect_progress.note_file(&host_id, rel_path, write_err.as_deref());
                        if s.collect_saved.len() < MAX_COLLECT_SAVED_RECORDS {
                            s.collect_saved.push(CollectedFileRecord {
                                host_id: host_id.clone(),
                                rel_path: rel_path.to_owned(),
                                bytes: byte_len,
                                disk_path,
                                write_error: write_err,
                                motw_warning: motw_warn,
                            });
                        }
                        // Only buffer raw bytes in memory when no disk `collect_dir` is configured
                        // (e.g. pure in-memory unit tests), bounded by `MAX_IN_MEMORY_COLLECT_BYTES`.
                        if collect_dir.is_none()
                            && s.collect_total_bytes.saturating_add(byte_len) <= MAX_IN_MEMORY_COLLECT_BYTES
                        {
                            s.collect_total_bytes = s.collect_total_bytes.saturating_add(byte_len);
                            s.collected_files.insert((host_id.clone(), rel_path.to_owned()), completed);
                        }
                    }
                }
            }
            _ => {}
        }
    }

    writer_handle.abort();
    // Keep the canonical lock order (`hub` -> `sessions`) so a concurrent reconnect cannot set
    // `host.online = true` between `senders.remove` and `host.online = false`.
    {
        let mut h = hub.lock().await;
        let mut s = sessions.lock().await;
        let still_current = s.senders.get(&host_id).is_some_and(|t| t.generation == generation);
        if still_current {
            s.senders.remove(&host_id);
            // Otherwise the card would show the screen from before a restart until someone logs on.
            s.thumbs.remove(&host_id);
            s.fail_file_work(&host_id);
            if let Some(active) = s.broadcast.as_ref() {
                active.sync_audience(&s.senders);
            }
            let mut stop_broadcast_targets: Vec<ClientTx> = Vec::new();
            let mut stopped_student_broadcast = false;
            if s.broadcast
                .as_ref()
                .is_some_and(|b| b.source_host_id.as_deref() == Some(host_id.as_str()))
            {
                let _ = s.broadcast.take();
                h.broadcast_active = false;
                stopped_student_broadcast = true;
                stop_broadcast_targets = s.senders.values().cloned().collect();
            }
            let remote_ended = s.remote.on_disconnect(&host_id);
            if let Some(host) = h.hosts.get_mut(&host_id) {
                host.online = false;
                host.student_name.clear();
                host.last_seen_unix = chrono::Utc::now().timestamp();
            }
            if let Some(e) = remote_ended {
                audit_and_persist(&mut h, store.as_deref(), &host_id, "remote.ended", &host_id, &e.reason);
            }
            if stopped_student_broadcast {
                audit_and_persist(&mut h, store.as_deref(), &host_id, "broadcast.source_disconnected", &host_id, "stopped");
                drop(s);
                drop(h);
                send_show_stop(stop_broadcast_targets).await;
            }
        }
    }
    Ok(())
}

/// Runs the live UDP 7444 discovery responder (only called in real server runtime at school).
pub async fn run_udp_discovery_responder(hub: Arc<Mutex<ServerHub>>, hostname: String) -> std::io::Result<()> {
    let sock = UdpSocket::bind(SocketAddr::from(([0, 0, 0, 0], PORT_DISCOVER_UDP))).await?;
    let mut buf = [0u8; 2048];
    loop {
        let Ok((n, peer)) = sock.recv_from(&mut buf).await else {
            continue;
        };
        let Ok(query) = serde_json::from_slice::<DiscoverQuery>(&buf[..n]) else {
            continue;
        };
        let reply = {
            let mut h = hub.lock().await;
            let enroll_open = h.enroll.active_code().is_some();
            match query {
                DiscoverQuery::EnrollOpen if enroll_open => Some(DiscoverReply {
                    lab_name: h.lab_name.clone(),
                    server_hostname: hostname.clone(),
                    ca_sha256: h.ca_sha256.clone(),
                    tls_port: PORT_TLS_TCP,
                    enroll_open: true,
                }),
                DiscoverQuery::ByCaHash { ca_sha256 }
                    if elab_pki::constant_time_eq(ca_sha256.as_bytes(), h.ca_sha256.as_bytes()) =>
                {
                    Some(DiscoverReply {
                        lab_name: h.lab_name.clone(),
                        server_hostname: hostname.clone(),
                        ca_sha256: h.ca_sha256.clone(),
                        tls_port: PORT_TLS_TCP,
                        enroll_open,
                    })
                }
                _ => None, // Silent isolation for other labs on the same subnet (plan.md §4)
            }
        };
        if let Some(rep) = reply
            && let Ok(bytes) = serde_json::to_vec(&rep)
        {
            let _ = sock.send_to(&bytes, peer).await;
        }
    }
}

/// Open connections per address.
#[derive(Clone, Default)]
struct PeerSlots(Arc<std::sync::Mutex<HashMap<std::net::IpAddr, usize>>>);

/// One open connection; dropping it frees its place.
struct PeerSlot {
    slots: PeerSlots,
    ip: std::net::IpAddr,
}

impl PeerSlots {
    fn take(&self, ip: std::net::IpAddr) -> Option<PeerSlot> {
        let mut open = self.0.lock().ok()?;
        let count = open.entry(ip).or_default();
        if *count >= MAX_CONNECTIONS_PER_PEER {
            return None;
        }
        *count += 1;
        Some(PeerSlot { slots: self.clone(), ip })
    }
}

impl Drop for PeerSlot {
    fn drop(&mut self) {
        let Ok(mut open) = self.slots.0.lock() else { return };
        if let Some(count) = open.get_mut(&self.ip) {
            *count -= 1;
            if *count == 0 {
                open.remove(&self.ip);
            }
        }
    }
}

/// Runs the live TCP 7443 TLS 1.3 server listener (only called in real server runtime at school).
pub async fn run_tls_server(
    ca: Arc<LabCa>,
    server_cert_pem: &str,
    server_key_pem: &str,
    hub: Arc<Mutex<ServerHub>>,
    sessions: Arc<Mutex<LiveSessions>>,
    store: Option<Arc<ServerStore>>,
) -> std::io::Result<()> {
    let conn_limit = Arc::new(tokio::sync::Semaphore::new(MAX_CONCURRENT_CONNECTIONS));
    let peers = PeerSlots::default();
    let (tls_cfg, server_cert_der) = build_server_tls_config(&ca.cert_pem, server_cert_pem, server_key_pem)
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    let acceptor = TlsAcceptor::from(tls_cfg);
    let cert_der = Arc::new(server_cert_der);
    let listener = TcpListener::bind(SocketAddr::from(([0, 0, 0, 0], PORT_TLS_TCP))).await?;

    loop {
        let Ok((tcp, peer)) = listener.accept().await else {
            tokio::time::sleep(Duration::from_millis(50)).await;
            continue;
        };
        // Over a cap: refuse immediately (dropping `tcp` closes it).
        let Some(slot) = peers.take(peer.ip()) else { continue };
        let Ok(permit) = conn_limit.clone().try_acquire_owned() else { continue };
        let _ = tcp.set_nodelay(true);
        let local_ip = tcp.local_addr().ok().map(|a| a.ip().to_string()).unwrap_or_default();
        let peer_v4 = match peer.ip() {
            std::net::IpAddr::V4(v4) => Some(v4),
            std::net::IpAddr::V6(v6) => v6.to_ipv4_mapped(),
        };
        let st = store.clone();
        let acc = acceptor.clone();
        let cd = cert_der.clone();
        let ca_c = ca.clone();
        let h = hub.clone();
        let s = sessions.clone();
        tokio::spawn(async move {
            let _ = handle_tls_connection_with_addrs(tcp, local_ip, peer_v4, acc, cd, ca_c, h, s, st).await;
            drop((permit, slot));
        });
    }
}

/// Starts all three live teacher server listeners (`7443/tcp` TLS 1.3, `7444/udp` discovery,
/// and `127.0.0.1:7080` local REST API) in background tasks on the current Tokio runtime.
/// Invoked ONLY by `ELab.exe` at runtime — never called in unit tests.
pub async fn start_live_server_tasks(
    store: Arc<crate::store::ServerStore>,
    hub: Arc<Mutex<ServerHub>>,
    sessions: Arc<Mutex<LiveSessions>>,
) -> std::io::Result<Vec<tokio::task::JoinHandle<()>>> {
    let (ca, server_crt, server_key, hostname) = {
        let h = hub.lock().await;
        let ca = Arc::new(
            LabCa::from_pem(&h.ca_cert_pem, &h.ca_key_pem)
                .map_err(|e| std::io::Error::other(e.to_string()))?,
        );
        let host = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "OGRETMEN-PC".into());
        let (crt, key) = store.load_or_issue_server_cert(&ca, &host)?;
        (ca, crt, key, host)
    };

    let tls_store = store.clone();
    let shared = crate::rest::SharedHub::live(hub.clone(), sessions.clone(), store);
    let router = crate::rest::build_router(shared);
    let rest_listener = TcpListener::bind(SocketAddr::from((
        [127, 0, 0, 1],
        elab_proto::PORT_REST_LOCAL,
    )))
    .await?;

    let h_rest = tokio::spawn(async move {
        let _ = axum::serve(rest_listener, router).await;
    });

    let hub_udp = hub.clone();
    let host_udp = hostname.clone();
    let h_udp = tokio::spawn(async move {
        let _ = run_udp_discovery_responder(hub_udp, host_udp).await;
    });

    let h_tls = tokio::spawn(async move {
        let _ = run_tls_server(ca, &server_crt, &server_key, hub, sessions, Some(tls_store)).await;
    });

    Ok(vec![h_rest, h_udp, h_tls])
}

#[cfg(test)]
mod tests {
    use sha2::{Digest, Sha256};

    use super::*;
    use elab_pki::generate_client_csr;
    use elab_pki::tls::{build_client_enroll_config, build_client_mtls_config};
    use elab_proto::PROTOCOL_VERSION;
    use rustls::pki_types::ServerName;
    use tokio_rustls::TlsConnector;

    #[tokio::test]
    async fn files_are_streamed_and_an_answered_or_stopped_one_is_not_sent_to_the_end() {
        const BLOCK: usize = crate::files::SEND_BLOCK_BYTES as usize;
        let dir = std::env::temp_dir().join(format!("elab-upload-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let content: Vec<u8> = (0..BLOCK * 4 + 5).map(|i| (i % 251) as u8).collect();
        std::fs::write(dir.join("film.mp4"), &content).unwrap();
        std::fs::write(dir.join("boş.txt"), b"").unwrap();
        let go = AtomicBool::new(false);
        let file = |name: &str| LocalFile::read(name.into(), &dir.join(name), &go).unwrap().unwrap();
        let (film, empty) = (file("film.mp4"), file("boş.txt"));

        let sessions = Arc::new(Mutex::new(LiveSessions::default()));
        let (control, _control) = mpsc::channel(4);
        let (bulk, mut sent) = mpsc::channel(4);
        let mut tx = ClientTx::new(control, bulk, 1, "192.168.1.10".into());
        tx.large_files = true;
        sessions.lock().await.senders.insert("PC-01".into(), tx);
        let start = |job_id: &'static str, files: Vec<LocalFile>| {
            let sessions = sessions.clone();
            tokio::spawn(async move {
                let mut job =
                    crate::files::SendJob::new(job_id.into(), "Masaüstü".into(), Vec::new(), OverwritePolicy::Overwrite);
                job.add_pc("PC-01", &files.iter().map(|f| (f.rel.clone(), f.size)).collect::<Vec<_>>());
                sessions.lock().await.send_job = Some(job);
                let to = ["PC-01".to_owned()];
                send_files_to_targets(&sessions, &to, job_id, "Masaüstü", OverwritePolicy::Overwrite, files).await
            })
        };

        let sending = start("bir", vec![empty.clone(), film.clone()]);
        let put = sent.recv().await.unwrap();
        assert_eq!(decode_list_header::<FxPutHeader>(&put.header_json, &put.payload).unwrap().files.len(), 2);
        assert!(sent.recv().await.unwrap().payload.is_empty(), "an empty file is announced by one empty chunk");
        let mut got = Vec::new();
        while got.len() < content.len() {
            let f = sent.recv().await.unwrap();
            assert!(f.header_json.contains("film.mp4") && f.payload.len() <= BULK_CHUNK_BYTES);
            got.extend(f.payload);
        }
        assert_eq!(got, content);
        assert_eq!(sending.await.unwrap().dispatched, 1);

        // The PC refuses the big file at its first chunk: the next file follows at once.
        let sending = start("iki", vec![film.clone(), empty]);
        sent.recv().await.unwrap();
        let mut film_bytes = sent.recv().await.unwrap().payload.len();
        sessions.lock().await.send_job.as_mut().unwrap().on_result("PC-01", false, "fx_put:film.mp4: disk dolu");
        while let Some(f) = sent.recv().await.filter(|f| f.header_json.contains("film.mp4")) {
            film_bytes += f.payload.len();
        }
        assert!(film_bytes <= BLOCK * 2, "{film_bytes}");
        assert_eq!(sending.await.unwrap().dispatched, 1);
        assert_eq!(sessions.lock().await.send_job.as_ref().unwrap().bytes_by_pc()["PC-01"], (film.size, film.size));

        // Stopped by the teacher: the PC is told to drop what it has.
        let sending = start("üç", vec![film]);
        sent.recv().await.unwrap();
        sessions.lock().await.send_job.as_mut().unwrap().cancel();
        let mut last = None;
        while !sending.is_finished() {
            if let Ok(Some(f)) = tokio::time::timeout(Duration::from_millis(50), sent.recv()).await {
                last = Some(f);
            }
        }
        while let Ok(f) = sent.try_recv() {
            last = Some(f);
        }
        let last = last.unwrap();
        assert_eq!(last.kind, FrameKind::FxPut);
        assert!(decode_list_header::<FxPutHeader>(&last.header_json, &last.payload).unwrap().files.is_empty());
        assert_eq!(sending.await.unwrap().dispatched, 0);
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn an_old_client_is_not_sent_a_file_it_would_refuse() {
        let sessions = Arc::new(Mutex::new(LiveSessions::default()));
        let (control, _control) = mpsc::channel(4);
        let (bulk, mut sent) = mpsc::channel(4);
        sessions.lock().await.senders.insert("PC-01".into(), ClientTx::new(control, bulk, 1, String::new()));
        let huge = LocalFile {
            rel: "film.mp4".into(),
            path: "yok".into(),
            size: OLD_CLIENT_MAX_FILE_BYTES + 1,
            sha256: String::new(),
        };
        let to = ["PC-01".to_owned()];
        let done = send_files_to_targets(&sessions, &to, "j", "Masaüstü", OverwritePolicy::Overwrite, vec![huge]).await;
        assert_eq!(done, FilesDispatch { dispatched: 0, outdated: 1 });
        assert!(sent.try_recv().is_err());
    }

    #[tokio::test]
    async fn an_old_client_is_not_sent_commands_it_would_drop() {
        let (control, mut sent) = mpsc::channel(4);
        let (bulk, _bulk) = mpsc::channel(4);
        let mut old = ClientTx::new(control, bulk, 1, String::new());
        assert!(old.send_action(ClientAction::Mute { on: true }).await.is_err());
        assert!(sent.try_recv().is_err());
        assert_eq!(old.pending_action_count(), 0);
        old.lesson_tools = true;
        assert!(old.send_action(ClientAction::Mute { on: true }).await.is_ok());
        assert!(sent.try_recv().is_ok());
    }

    #[test]
    fn one_pc_cannot_take_every_connection() {
        let peers = PeerSlots::default();
        let (greedy, other) = (Ipv4Addr::new(10, 0, 0, 5).into(), Ipv4Addr::new(10, 0, 0, 6).into());
        let mut held: Vec<_> = (0..MAX_CONNECTIONS_PER_PEER).map(|_| peers.take(greedy).unwrap()).collect();
        assert!(peers.take(greedy).is_none());
        assert!(peers.take(other).is_some());
        held.pop();
        assert!(peers.take(greedy).is_some());
        held.clear();
        assert!(peers.0.lock().unwrap().is_empty(), "closed connections leave nothing behind");
    }

    #[test]
    fn a_refused_pc_is_audited_once_not_on_every_retry() {
        let mut s = LiveSessions::default();
        assert!(s.refusal_audit_due("aa"));
        assert!((0..100).all(|_| !s.refusal_audit_due("aa")));
        assert!(s.refusal_audit_due("bb"));
    }

    /// Pure in-memory `tokio::io::duplex` end-to-end test (ZERO OS sockets opened on dev PC):
    /// 1) ALPN `elab-enroll` channel-bound SPAKE2 -> CSR -> CA signs client cert
    /// 2) ALPN `elab-v1` mTLS handshake -> Hello -> Server dispatches Lock command
    #[tokio::test]
    async fn full_in_memory_tls13_spake2_enroll_then_mtls_session() {
        let ca = Arc::new(LabCa::generate("BT Lab 1").unwrap());
        let srv_cert = ca.issue_server_cert("localhost").unwrap();
        let (srv_tls_cfg, srv_der) = build_server_tls_config(&ca.cert_pem, &srv_cert.cert_pem, &srv_cert.key_pem).unwrap();
        let acceptor = TlsAcceptor::from(srv_tls_cfg);
        let srv_der = Arc::new(srv_der);

        let mut hub_inner = ServerHub::new("BT Lab 1", "adm", "mcp");
        let enroll_code = hub_inner.enroll.open();
        let hub = Arc::new(Mutex::new(hub_inner));
        let mut live = LiveSessions::default();
        live.begin_collect_job("job-99".into(), None, CollectNaming::ByPc);
        let sessions = Arc::new(Mutex::new(live));

        // --- Phase 1: Enrollment over ALPN `elab-enroll` ---
        let (cli_io, srv_io) = tokio::io::duplex(64 * 1024);
        let srv_task = tokio::spawn(handle_tls_connection(
            srv_io,
            acceptor.clone(),
            srv_der.clone(),
            ca.clone(),
            hub.clone(),
            sessions.clone(),
            None,
        ));

        let enroll_conn = TlsConnector::from(build_client_enroll_config().unwrap());
        let mut cli_tls = enroll_conn
            .connect(ServerName::try_from("localhost").unwrap(), cli_io)
            .await
            .unwrap();
        let peer_der = cli_tls.get_ref().1.peer_certificates().unwrap()[0].as_ref().to_vec();
        let binding = cert_channel_binding_sha256(&peer_der);

        let spake = SpakeSide::start_client(&enroll_code, "BT Lab 1", &binding);
        let step1 = Frame {
            kind: FrameKind::Enroll,
            header_json: serde_json::to_string(&EnrollClientStep1 {
                lab_name: "BT Lab 1".into(),
                spake_msg_b64: B64.encode(&spake.outbound_msg),
            })
            .unwrap(),
            payload: Vec::new(),
        };
        write_frame(&mut cli_tls, &step1, MAX_ENROLL_FRAME_BYTES).await.unwrap();

        let resp1_frame = read_frame(&mut cli_tls, MAX_ENROLL_FRAME_BYTES).await.unwrap();
        let resp1: EnrollServerStep1 = serde_json::from_str(&resp1_frame.header_json).unwrap();
        let srv_spake = B64.decode(resp1.spake_msg_b64.as_bytes()).unwrap();
        let shared = spake.finish(&srv_spake).unwrap();
        let cli_confirm = elab_pki::enroll_confirm_hex(&shared, false);
        let (csr_pem, cli_key_pem) = generate_client_csr("pc-test01").unwrap();
        let step2 = Frame {
            kind: FrameKind::Enroll,
            header_json: serde_json::to_string(&EnrollClientStep2 {
                key_confirm_hex: cli_confirm,
                csr_pem,
                hostname: "PC-01".into(),
            })
            .unwrap(),
            payload: Vec::new(),
        };
        write_frame(&mut cli_tls, &step2, MAX_ENROLL_FRAME_BYTES).await.unwrap();

        let resp2_frame = read_frame(&mut cli_tls, MAX_ENROLL_FRAME_BYTES).await.unwrap();
        let enrolled: EnrollServerStep2 = serde_json::from_str(&resp2_frame.header_json).unwrap();
        assert_eq!(enrolled.key_confirm_hex, elab_pki::enroll_confirm_hex(&shared, true));
        assert_eq!(enrolled.host_id, "PC-01");
        srv_task.await.unwrap().unwrap();

        // --- Phase 2: Operational mTLS over ALPN `elab-v1` ---
        let (cli_io2, srv_io2) = tokio::io::duplex(64 * 1024);
        let srv_task2 = tokio::spawn(handle_tls_connection(
            srv_io2,
            acceptor,
            srv_der,
            ca,
            hub.clone(),
            sessions.clone(),
            None,
        ));

        let mtls_cfg = build_client_mtls_config(&enrolled.ca_cert_pem, &enrolled.client_cert_pem, &cli_key_pem).unwrap();
        let mut cli_mtls = TlsConnector::from(mtls_cfg)
            .connect(ServerName::try_from("localhost").unwrap(), cli_io2)
            .await
            .unwrap();
        let hello = HelloMsg {
            protocol_version: PROTOCOL_VERSION,
            app_version: "0.1.0".into(),
            hostname: "PC-01".into(),
            account_name: "LAB5-OGRENCI01".into(),
            os_version: "Windows 11 26H2".into(),
            os_edition: "Education".into(),
            os_build: 28000,
            is_win10: false,
            room: "BT Lab 1".into(),
            locked: false,
            mac: "AA:BB:CC:11:22:33".into(),
            ip: "192.168.1.31".into(),
            netmask: "255.255.255.0".into(),
            freeze: Default::default(),
            folder_used_mb: 120,
            folder_total_mb: 1024,
            list_payload: true,
            signed_stream: true,
            file_browser: true,
            lesson_tools: true,
            large_files: true,
            stream_repair: true,
            muted: false,
        };
        write_frame(
            &mut cli_mtls,
            &Frame {
                kind: FrameKind::Hello,
                header_json: serde_json::to_string(&hello).unwrap(),
                payload: Vec::new(),
            },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        // Wait briefly for server session registration, then dispatch a Lock command
        tokio::time::sleep(Duration::from_millis(30)).await;
        let tx = sessions.lock().await.senders.get("PC-01").cloned().expect("PC-01 must be registered");
        tx.send_action(ClientAction::Lock { text: Some("Ders başlıyor".into()) }).await.unwrap();

        // First frame pushed by the server right after Hello is the authoritative Config snapshot.
        let cfg_frame = read_frame(&mut cli_mtls, MAX_SESSION_FRAME_BYTES).await.unwrap();
        assert_eq!(cfg_frame.kind, FrameKind::Cmd);
        assert!(cfg_frame.header_json.contains("\"config\""));

        let cmd_frame = read_frame(&mut cli_mtls, MAX_SESSION_FRAME_BYTES).await.unwrap();
        assert_eq!(cmd_frame.kind, FrameKind::Cmd);
        assert!(cmd_frame.header_json.contains("\"lock\""));

        drop(cli_mtls);
        let _ = srv_task2.await;
    }

    #[tokio::test]
    async fn in_memory_fx_collect_verifies_sha256_and_drops_unsolicited_data() {
        let ca = Arc::new(LabCa::generate("BT Lab 1").unwrap());
        let srv_cert = ca.issue_server_cert("localhost").unwrap();
        let (srv_tls_cfg, srv_der) = build_server_tls_config(&ca.cert_pem, &srv_cert.cert_pem, &srv_cert.key_pem).unwrap();
        let acceptor = TlsAcceptor::from(srv_tls_cfg);
        let (csr_pem, cli_key_pem) = generate_client_csr("PC-02").unwrap();
        let signed = ca.sign_client_csr(&csr_pem, "PC-02").unwrap();

        let mut hub_inner = ServerHub::new("BT Lab 1", "adm", "mcp");
        hub_inner.upsert_host(HostRecord::enrolled("PC-02", "PC-02", &signed.serial_hex, &signed.sha256_hex));
        hub_inner.active_collect = Some(crate::files::ActiveCollectJob::new("job-99", 1024 * 1024));
        let hub = Arc::new(Mutex::new(hub_inner));
        let mut live = LiveSessions::default();
        live.begin_collect_job("job-99".into(), None, CollectNaming::ByPc);
        let sessions = Arc::new(Mutex::new(live));

        let (cli_io, srv_io) = tokio::io::duplex(64 * 1024);
        let srv_task = tokio::spawn(handle_tls_connection(
            srv_io,
            acceptor,
            Arc::new(srv_der),
            ca.clone(),
            hub.clone(),
            sessions.clone(),
            None,
        ));

        let mtls_cfg = build_client_mtls_config(&ca.cert_pem, &signed.cert_pem, &cli_key_pem).unwrap();
        let mut cli = TlsConnector::from(mtls_cfg)
            .connect(ServerName::try_from("localhost").unwrap(), cli_io)
            .await
            .unwrap();

        let hello = HelloMsg {
            protocol_version: PROTOCOL_VERSION,
            app_version: "0.1.0".into(),
            hostname: "PC-02".into(),
            account_name: "OGRENCI02".into(),
            os_version: "Windows 11".into(),
            os_edition: "Education".into(),
            os_build: 26100,
            is_win10: false,
            room: "BT Lab 1".into(),
            locked: false,
            mac: "AA:BB:CC:11:22:34".into(),
            ip: "192.168.1.32".into(),
            netmask: "255.255.255.0".into(),
            freeze: Default::default(),
            folder_used_mb: 10,
            folder_total_mb: 1024,
            list_payload: true,
            signed_stream: true,
            file_browser: true,
            lesson_tools: true,
            large_files: true,
            stream_repair: true,
            muted: false,
        };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::Hello, header_json: serde_json::to_string(&hello).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        // Send declared student file -> server verifies SHA-256 and stores it
        let answer = b"Sinav cevabi: soru 1 tamam.";
        let sha = hex::encode(Sha256::digest(answer));
        let manifest = FxManifestHeader {
            job_id: "job-99".into(),
            files: vec![FxFileMeta { rel_path: "cevap.txt".into(), size: answer.len() as u64, sha256: sha }],
            total_bytes: answer.len() as u64,
        };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::FxManifest, header_json: serde_json::to_string(&manifest).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();
        write_frame(
            &mut cli,
            &Frame {
                kind: FrameKind::FxData,
                header_json: serde_json::json!({ "job_id": "job-99", "rel_path": "cevap.txt" }).to_string(),
                payload: answer.to_vec(),
            },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        tokio::time::sleep(Duration::from_millis(30)).await;
        assert_eq!(
            sessions.lock().await.collected_files.get(&("PC-02".into(), "cevap.txt".into())).map(Vec::as_slice),
            Some(&answer[..])
        );

        // Sending unsolicited file must drop connection immediately and log audit entry
        let _ = write_frame(
            &mut cli,
            &Frame {
                kind: FrameKind::FxData,
                header_json: serde_json::json!({ "job_id": "job-99", "rel_path": "evil.exe" }).to_string(),
                payload: b"MZ...".to_vec(),
            },
            MAX_SESSION_FRAME_BYTES,
        )
        .await;
        let _ = tokio::time::timeout(Duration::from_secs(2), srv_task).await.expect("server must drop unsolicited peer");
        assert!(hub.lock().await.audit.recent(5).iter().any(|e| e.action == "fx.unsolicited_data_drop"));
    }

    #[tokio::test]
    async fn fx_collect_writes_verified_file_to_disk_without_retaining_ram_copy() {
        let ca = Arc::new(LabCa::generate("BT Lab 1").unwrap());
        let srv_cert = ca.issue_server_cert("localhost").unwrap();
        let (srv_tls_cfg, srv_der) = build_server_tls_config(&ca.cert_pem, &srv_cert.cert_pem, &srv_cert.key_pem).unwrap();
        let acceptor = TlsAcceptor::from(srv_tls_cfg);
        let (csr_pem, cli_key_pem) = generate_client_csr("PC-03").unwrap();
        let signed = ca.sign_client_csr(&csr_pem, "PC-03").unwrap();

        let tmp_dir = std::env::temp_dir().join(format!("elab-collect-disk-{}", Uuid::new_v4()));
        let mut hub_inner = ServerHub::new("BT Lab 1", "adm", "mcp");
        hub_inner.upsert_host(HostRecord::enrolled("PC-03", "PC-03", &signed.serial_hex, &signed.sha256_hex));
        hub_inner.active_collect = Some(crate::files::ActiveCollectJob::new("job-disk", 1024 * 1024));
        let hub = Arc::new(Mutex::new(hub_inner));
        let mut live = LiveSessions::default();
        live.begin_collect_job("job-disk".into(), Some(tmp_dir.clone()), CollectNaming::ByPc);
        let sessions = Arc::new(Mutex::new(live));

        let (cli_io, srv_io) = tokio::io::duplex(64 * 1024);
        let srv_task = tokio::spawn(handle_tls_connection(
            srv_io,
            acceptor,
            Arc::new(srv_der),
            ca.clone(),
            hub.clone(),
            sessions.clone(),
            None,
        ));

        let mtls_cfg = build_client_mtls_config(&ca.cert_pem, &signed.cert_pem, &cli_key_pem).unwrap();
        let mut cli = TlsConnector::from(mtls_cfg)
            .connect(ServerName::try_from("localhost").unwrap(), cli_io)
            .await
            .unwrap();
        let hello = HelloMsg {
            protocol_version: PROTOCOL_VERSION,
            app_version: "0.1.0".into(),
            hostname: "PC-03".into(),
            account_name: "OGRENCI03".into(),
            os_version: "Windows 11".into(),
            os_edition: "Education".into(),
            os_build: 26100,
            is_win10: false,
            room: "BT Lab 1".into(),
            locked: false,
            mac: "AA:BB:CC:11:22:35".into(),
            ip: "192.168.1.33".into(),
            netmask: "255.255.255.0".into(),
            freeze: Default::default(),
            folder_used_mb: 10,
            folder_total_mb: 1024,
            list_payload: true,
            signed_stream: true,
            file_browser: true,
            lesson_tools: true,
            large_files: true,
            stream_repair: true,
            muted: false,
        };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::Hello, header_json: serde_json::to_string(&hello).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        let answer = b"Disk yazim dogrulama icerigi";
        let sha = hex::encode(Sha256::digest(answer));
        let manifest = FxManifestHeader {
            job_id: "job-disk".into(),
            files: vec![FxFileMeta { rel_path: "odev.txt".into(), size: answer.len() as u64, sha256: sha }],
            total_bytes: answer.len() as u64,
        };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::FxManifest, header_json: serde_json::to_string(&manifest).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();
        write_frame(
            &mut cli,
            &Frame {
                kind: FrameKind::FxData,
                header_json: serde_json::json!({ "job_id": "job-disk", "rel_path": "odev.txt" }).to_string(),
                payload: answer.to_vec(),
            },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        // Keep the client open until the server has stored the file: dropping it right away
        // lets the session end on the broken write side before the FxData frame is read.
        let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while sessions.lock().await.collect_saved.is_empty() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        drop(cli);
        let _ = tokio::time::timeout(Duration::from_secs(2), srv_task)
            .await
            .expect("server session must close cleanly after client EOF");

        let run_folder = sessions
            .lock()
            .await
            .collect_folder_name
            .clone()
            .expect("collect_folder_name must be set");
        let expected_path = tmp_dir.join(run_folder).join("PC-03").join("odev.txt");
        assert_eq!(std::fs::read(&expected_path).unwrap(), answer);
        {
            let s = sessions.lock().await;
            assert!(s.collected_files.is_empty(), "disk mode must not duplicate file bytes in RAM");
            assert_eq!(s.collect_total_bytes, 0);
            assert_eq!(s.collect_saved.len(), 1);
            assert!(s.collect_saved[0].write_error.is_none());
            assert_eq!(s.collect_saved[0].bytes, answer.len());
        }

        let _ = std::fs::remove_dir_all(&tmp_dir);
    }

    #[tokio::test]
    async fn non_update_command_results_are_tracked_recorded_audited_and_bounded() {
        // 1. Pending action ring is bounded to MAX_PENDING_ACTIONS_PER_HOST (32).
        let (ctrl_tx, mut ctrl_rx) = mpsc::channel(64);
        let (bulk_tx, _bulk_rx) = mpsc::channel(4);
        let tx_ring = ClientTx::new(ctrl_tx, bulk_tx, 1, "192.168.1.10".into());
        let mut ids = Vec::new();
        for _ in 0..(MAX_PENDING_ACTIONS_PER_HOST + 8) {
            ids.push(tx_ring.send_action(ClientAction::Unlock).await.unwrap());
            let _ = ctrl_rx.try_recv();
        }
        assert_eq!(tx_ring.pending_action_count(), MAX_PENDING_ACTIONS_PER_HOST);
        assert_eq!(tx_ring.remove_pending_action(&ids[0]), None, "oldest entry must be evicted");
        assert_eq!(tx_ring.remove_pending_action(ids.last().unwrap()), Some("unlock"));
        // A file job answers once per file; it must take one slot and match exactly that often.
        tx_ring.record_pending_action("job".into(), "fx_put", 100);
        assert!(tx_ring.pending_action_count() <= MAX_PENDING_ACTIONS_PER_HOST);
        for _ in 0..100 {
            assert_eq!(tx_ring.remove_pending_action("job"), Some("fx_put"));
        }
        assert_eq!(tx_ring.remove_pending_action("job"), None);

        // Old client: a list it would read as empty is refused, never sent.
        let long = ClientAction::SitesSet {
            enabled: true,
            version: 1,
            domains: (0..2000).map(|i| format!("site{i}.example.com")).collect(),
        };
        assert!(tx_ring.send_action(long.clone()).await.is_err());
        assert!(ctrl_rx.try_recv().is_err());
        let mut tx_new = tx_ring.clone();
        tx_new.list_payload = true;
        tx_new.send_action(long).await.unwrap();
        assert!(!ctrl_rx.try_recv().unwrap().payload.is_empty());

        // 2. End-to-end mTLS: client Result updates HostRecord::last_result and logs cmd.result_error.
        let ca = Arc::new(LabCa::generate("BT Lab 1").unwrap());
        let srv_cert = ca.issue_server_cert("localhost").unwrap();
        let (srv_tls_cfg, srv_der) = build_server_tls_config(&ca.cert_pem, &srv_cert.cert_pem, &srv_cert.key_pem).unwrap();
        let acceptor = TlsAcceptor::from(srv_tls_cfg);
        let (csr_pem, cli_key_pem) = generate_client_csr("PC-04").unwrap();
        let signed = ca.sign_client_csr(&csr_pem, "PC-04").unwrap();

        let mut hub_inner = ServerHub::new("BT Lab 1", "adm", "mcp");
        let mut enrolled = HostRecord::enrolled("PC-04", "PC-04", &signed.serial_hex, &signed.sha256_hex);
        enrolled.muted = Some(true);
        hub_inner.upsert_host(enrolled);
        let hub = Arc::new(Mutex::new(hub_inner));
        let mut live = LiveSessions::default();
        live.begin_collect_job("job-99".into(), None, CollectNaming::ByPc);
        let sessions = Arc::new(Mutex::new(live));

        let (cli_io, srv_io) = tokio::io::duplex(64 * 1024);
        let srv_task = tokio::spawn(handle_tls_connection(
            srv_io,
            acceptor,
            Arc::new(srv_der),
            ca.clone(),
            hub.clone(),
            sessions.clone(),
            None,
        ));

        let mtls_cfg = build_client_mtls_config(&ca.cert_pem, &signed.cert_pem, &cli_key_pem).unwrap();
        let mut cli = TlsConnector::from(mtls_cfg)
            .connect(ServerName::try_from("localhost").unwrap(), cli_io)
            .await
            .unwrap();
        let hello = HelloMsg {
            protocol_version: PROTOCOL_VERSION,
            app_version: "0.1.0".into(),
            hostname: "PC-04".into(),
            account_name: "OGRENCI04".into(),
            os_version: "Windows 11".into(),
            os_edition: "Education".into(),
            os_build: 26100,
            is_win10: false,
            room: "BT Lab 1".into(),
            locked: false,
            mac: "AA:BB:CC:11:22:36".into(),
            ip: "192.168.1.34".into(),
            netmask: "255.255.255.0".into(),
            freeze: Default::default(),
            folder_used_mb: 10,
            folder_total_mb: 1024,
            list_payload: true,
            signed_stream: true,
            file_browser: true,
            lesson_tools: true,
            large_files: true,
            stream_repair: true,
            muted: false,
        };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::Hello, header_json: serde_json::to_string(&hello).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        // Drain the automatic post-Hello Config command frame and keep its request_id.
        let cfg_frame = read_frame(&mut cli, MAX_SESSION_FRAME_BYTES).await.unwrap();
        assert_eq!(cfg_frame.kind, FrameKind::Cmd);
        let cfg_cmd: CommandMsg = serde_json::from_str(&cfg_frame.header_json).unwrap();

        // The PC comes back with its sound on, but the teacher had switched it off.
        let mute_frame = read_frame(&mut cli, MAX_SESSION_FRAME_BYTES).await.unwrap();
        let mute: CommandMsg = serde_json::from_str(&mute_frame.header_json).unwrap();
        assert!(matches!(mute.action, ClientAction::Mute { on: true }));
        let refused = CommandResultMsg { request_id: mute.request_id, ok: false, message: "ses değiştirilemedi".into() };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::Result, header_json: serde_json::to_string(&refused).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(10), async {
            while hub.lock().await.hosts["PC-04"].muted != Some(false) {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("a command that failed is not shown as if it held");

        for (sent, shown) in [
            (Some("  Şule   Öğrenci "), "Şule Öğrenci"),
            (None, "Şule Öğrenci"),
            (Some("=CMD|'x'"), ""),
            (Some("Ali Veli"), "Ali Veli"),
        ] {
            let fg = FgAppMsg { display_name: "Word".into(), has_icon_png: false, student_name: sent.map(Into::into) };
            let header_json = serde_json::to_string(&fg).unwrap();
            let f = Frame { kind: FrameKind::FgApp, header_json, payload: vec![] };
            write_frame(&mut cli, &f, MAX_SESSION_FRAME_BYTES).await.unwrap();
            let arrived = async {
                while hub.lock().await.hosts["PC-04"].student_name != shown {
                    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
                }
            };
            tokio::time::timeout(std::time::Duration::from_secs(10), arrived).await.expect(shown);
        }
        {
            let h = hub.lock().await;
            assert!(!serde_json::to_string(&h.hosts["PC-04"]).unwrap().contains("Ali"), "not stored, not in REST");
            assert!(h.resolve_targets(&crate::hub::TargetSelector { ids: vec!["Ali Veli".into()], ..Default::default() }).is_err());
        }

        let tx = sessions.lock().await.senders.get("PC-04").cloned().expect("PC-04 registered");
        let req_err = tx
            .send_action(ClientAction::FreezeSet { enabled: true, reboot: false })
            .await
            .unwrap();
        let cmd_frame = read_frame(&mut cli, MAX_SESSION_FRAME_BYTES).await.unwrap();
        let cmd: CommandMsg = serde_json::from_str(&cmd_frame.header_json).unwrap();
        assert_eq!(cmd.request_id, req_err);

        // Client replies with an error containing control/bidi chars.
        let res_err = CommandResultMsg {
            request_id: req_err.clone(),
            ok: false,
            message: "\u{202E}uwfmgr hata (5): erişim engellendi\n".into(),
        };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::Result, header_json: serde_json::to_string(&res_err).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        // Scenario A: an `ok=true` reply to automatic `config` must NOT erase the prior `freeze_on` error.
        let res_cfg_ok = CommandResultMsg {
            request_id: cfg_cmd.request_id,
            ok: true,
            message: "yapılandırma kaydedildi".into(),
        };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::Result, header_json: serde_json::to_string(&res_cfg_ok).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        // Scenario B: an unmatched/spoofed `request_id` Result must be ignored (no overwrite, no audit).
        let res_spoof = CommandResultMsg {
            request_id: "spoofed-unknown-req-id".into(),
            ok: false,
            message: "sahte hata seli".into(),
        };
        write_frame(
            &mut cli,
            &Frame { kind: FrameKind::Result, header_json: serde_json::to_string(&res_spoof).unwrap(), payload: vec![] },
            MAX_SESSION_FRAME_BYTES,
        )
        .await
        .unwrap();

        drop(cli);
        let _ = tokio::time::timeout(Duration::from_secs(2), srv_task)
            .await
            .expect("session closes cleanly");

        // Disconnect clears sender (and its pending action ring).
        assert!(!sessions.lock().await.senders.contains_key("PC-04"));

        let h = hub.lock().await;
        // Exactly one `cmd.result_error` (the real freeze_on error; spoofed Result must not audit).
        let err_audits: Vec<_> = h
            .audit
            .recent(10)
            .iter()
            .filter(|e| e.action == "cmd.result_error" && e.actor == "PC-04" && !e.result.starts_with("mute: "))
            .collect();
        assert_eq!(err_audits.len(), 1);
        assert!(err_audits[0].result.starts_with("freeze_on: uwfmgr hata (5):"));
        assert!(!err_audits[0].result.contains('\u{202E}') && !err_audits[0].result.contains('\n'));

        // `last_result` still shows the `freeze_on` error (neither `config ok` nor spoofed Result overwrote it).
        let last = h.hosts["PC-04"].last_result.as_ref().expect("last_result must be set");
        assert_eq!(last.request_id, req_err);
        assert_eq!(last.action, "freeze_on");
        assert!(!last.ok);
        assert_eq!(last.message, "uwfmgr hata (5): erişim engellendi");
    }
}
