// SPDX-License-Identifier: GPL-3.0-or-later
//! Live server runtime bridge (`ServerHub` + `LiveSessions` + `ServerStore`) and
//! Rune built-in system tray (`rune::tray::Tray`) for `ELab.exe`.
//! Never invoked during headless `cargo test` runs on the developer PC.

#![forbid(unsafe_code)]

use std::sync::{Arc, OnceLock, Weak};
use std::time::Duration;

use elab_proto::messages::{CanaryStatus, ClientAction, OverwritePolicy, PowerKind, RemoteInputMsg};
use elab_proto::{Frame, FrameKind};
use elab_server_core::hub::{DEFAULT_LAB_NAME, HostRecord, LayoutPosition, ServerHub, TargetSelector};
use elab_server_core::lesson::TeacherPrefs;
use elab_server_core::store::{ServerStore, default_data_dir};
use elab_server_core::transport::{
    LiveSessions, broadcast_client_config, remote_input, remote_start, remote_stop, send_actions,
    start_live_server_tasks, stop_live_broadcast, wake_all_with_mask,
};
use elab_update::HostUpdateStatus;
use rune::tray::{Tray, TrayEvent, TrayIcon, TrayItem, TraySpec};
use rune::{AppHandle, Image, ImageCache};
use tokio::sync::{Mutex, mpsc as tokio_mpsc};

use crate::model::{
    AppState, FreezeStatus, PcEntry, PcStatus, RemoteSessionSummary,
    SourceChoice, UpdateHostItem, UpdateJobSummary,
};
use crate::class::{NetSwitch, ROOM_MAX};
use crate::file_manager::{self, TransferSnapshot};
use crate::source_capture::{self, CaptureTarget, SourceKind, TargetState};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreezeAction {
    /// Shortcut: freeze when live, continue when frozen.
    Toggle,
    Freeze,
    Resume,
    /// Replaces the frozen picture with the current screen.
    NewFrame,
}

#[derive(Clone, Debug)]
pub enum UiCommand {
    /// `text`: shown on the lock screen instead of the usual line.
    SetLock { host_ids: Vec<String>, locked: bool, text: Option<String> },
    /// `host_ids: None`: the whole class, also PCs that are off (they get it when they connect).
    SetSwitch { switch: NetSwitch, blocked: bool, host_ids: Option<Vec<String>> },
    /// Page, program, sound: needs a client that knows lesson tools.
    Lesson { host_ids: Option<Vec<String>>, action: ClientAction },
    SavePrefs(Box<TeacherPrefs>),
    SetAlias { host_id: String, alias: String },
    SetLayout { cells: std::collections::BTreeMap<String, (i32, i32)> },
    SetLabName { name: String },
    SaveScreenshot { host_id: String },
    ForgetHosts { host_ids: Vec<String> },
    RefreezeAllAlarms,
    WakeHosts { host_ids: Vec<String> },
    PowerHosts { host_ids: Vec<String>, kind: PowerKind },
    /// `host_ids: None`: every connected PC.
    SendMessage { host_ids: Option<Vec<String>>, text: String, timeout_s: Option<u32> },
    /// `volumes`: `C:` and every extra internal volume (`true` = frozen).
    FreezeSetup { host_id: String, volumes: std::collections::BTreeMap<String, bool> },
    FreezeHost { host_id: String, enabled: bool, reboot: bool },
    FolderClear { host_id: String },
    IssueUninstallCode { host_id: String },
    ExportBackup { path: String, password: String },
    ImportBackup { path: String, password: String },
    ReplaceSites { domains: Vec<String> },
    SetBroadcast {
        active: bool,
        target_host_ids: Option<Vec<String>>,
        source_host_id: Option<String>,
        /// Chosen teacher monitor/window and its label; `None` = primary screen.
        capture: Option<(CaptureTarget, String)>,
    },
    ListBroadcastSources { kind: SourceKind },
    /// The shared window was closed or the monitor was removed; ignored once another
    /// broadcast has replaced `session_id`.
    BroadcastSourceLost { session_id: String, message: String },
    FreezeBroadcast(FreezeAction),
    ToggleEnroll { open: bool },
    RotateEnrollCode,
    DecideMcpApproval { approval_id: String, approved: bool },
    SetSettings {
        unlock_on_disconnect: bool,
        mcp_screenshot: bool,
        broadcast_fps: u32,
        broadcast_mode: elab_server_core::broadcast::BroadcastMode,
    },
    SaveMcpSettings {
        enabled: bool,
        bind: String,
        port: u16,
        new_token: Option<String>,
        exec_enabled: bool,
        screenshot_enabled: bool,
    },
    RegenerateMcpToken,
    SetEmergencyPassword { password: String },
    StartClientUpdate,
    CheckUpdates,
    SetUpdateChannel { channel: elab_update::github::Channel },
    RestartForUpdate,
    ReleaseNotesSeen,
    CancelUpdateJob,
    RemoteStart { host_id: String, control: bool, max_fps: u8 },
    RemoteStop { host_id: String },
    RemoteInput { host_id: String, event: RemoteInputMsg },
    /// Folder content for the file window; `host_id: None` = this PC. `token` marks the request.
    ListFolder { host_id: Option<String>, path: String, token: u64 },
    /// New folder, rename or delete on one student PC.
    ChangeFiles { host_id: String, op: elab_proto::messages::FxOp },
    SendFiles { to: String, paths: Vec<String>, policy: OverwritePolicy, target_host_ids: Vec<String> },
    RetrySend,
    StopSend,
    FetchFiles { host_id: String, source_dir: String, names: Vec<String>, out_dir: String },
    OpenLocalFolder { path: String },
    CollectFiles {
        from: String,
        out_dir: Option<String>,
        by_student_folder: bool,
        save_warning: bool,
        lock_after: bool,
        target_host_ids: Vec<String>,
    },
}

#[derive(Clone)]
pub struct LiveBridge {
    tx: tokio_mpsc::UnboundedSender<UiCommand>,
}

impl LiveBridge {
    pub fn send(&self, cmd: UiCommand) {
        let _ = self.tx.send(cmd);
    }
}

/// Generates a crisp 32x32 RGBA ELab monitor-badge icon matching `assets/elab.ico` for `rune::tray`.
pub fn build_tray_icon() -> TrayIcon {
    let w = 32u32;
    let h = 32u32;
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    for y in 0..h {
        for x in 0..w {
            let idx = ((y * w + x) * 4) as usize;
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            // Rounded square badge (r = 6)
            let dx = (fx - 16.0).abs() - 9.0;
            let dy = (fy - 16.0).abs() - 9.0;
            let dist = dx.max(0.0).hypot(dy.max(0.0)) + dx.max(dy).min(0.0) - 6.0;
            if dist > 0.0 {
                continue;
            }
            // Monitor bezel (x: 7..25, y: 7..19, 2px stroke)
            let in_mon_outer = (7..25).contains(&x) && (7..19).contains(&y);
            let in_mon_inner = (9..23).contains(&x) && (9..17).contains(&y);
            let on_stand = ((15..17).contains(&x) && (19..24).contains(&y))
                || ((11..21).contains(&x) && (23..25).contains(&y));
            let on_dot = (fx - 16.0).hypot(fy - 13.0) <= 2.2;
            if (in_mon_outer && !in_mon_inner) || on_stand {
                rgba[idx..idx + 4].copy_from_slice(&[255, 255, 255, 255]);
            } else if on_dot {
                rgba[idx..idx + 4].copy_from_slice(&[96, 218, 255, 255]);
            } else {
                // Navy-to-blue gradient
                let t = ((fx + fy) / 64.0).clamp(0.0, 1.0);
                let r = (37.0 * (1.0 - t) + 17.0 * t) as u8;
                let g = (99.0 * (1.0 - t) + 37.0 * t) as u8;
                let b = (235.0 * (1.0 - t) + 99.0 * t) as u8;
                rgba[idx..idx + 4].copy_from_slice(&[r, g, b, 255]);
            }
        }
    }
    TrayIcon::rgba(w, h, rgba)
}

/// What the tray menu and tooltip currently describe.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TrayMode {
    Idle,
    Live,
    Frozen,
}

pub fn build_tray_menu(mode: TrayMode) -> Vec<TrayItem> {
    let mut menu = vec![TrayItem::action("open", "ELab'u Göster"), TrayItem::Separator];
    match mode {
        TrayMode::Idle => {}
        TrayMode::Live => {
            menu.push(TrayItem::action("freeze", "Yayını Dondur\tCtrl+Shift+F8"));
            menu.push(TrayItem::Separator);
        }
        TrayMode::Frozen => {
            menu.push(TrayItem::action("resume", "Yayına Devam Et\tCtrl+Shift+F8"));
            menu.push(TrayItem::action("new_frame", "Yeni Donuk Kare"));
            menu.push(TrayItem::Separator);
        }
    }
    menu.push(TrayItem::action("quit", "Çıkış"));
    menu
}

/// `main` owns the tray (dropping it removes the icon); the backend only borrows it.
static TRAY: OnceLock<Weak<Tray>> = OnceLock::new();

/// Spawns Rune's native Windows system tray (`Shell_NotifyIcon`) wired to `AppHandle` + `LiveBridge`.
pub fn spawn_system_tray(handle: AppHandle<AppState>, bridge: LiveBridge) -> Option<Arc<Tray>> {
    let spec = TraySpec::new("tr.meb.elab", "ELab", build_tray_icon())
        .tooltip("ELab — Öğretmen Konsolu")
        .menu(build_tray_menu(TrayMode::Idle));

    let tray = Tray::new(spec, move |ev| match ev {
        TrayEvent::Activate { .. } => handle.open(),
        TrayEvent::Menu(id) => match id.as_str() {
            "open" => handle.open(),
            "freeze" => bridge.send(UiCommand::FreezeBroadcast(FreezeAction::Freeze)),
            "resume" => bridge.send(UiCommand::FreezeBroadcast(FreezeAction::Resume)),
            "new_frame" => bridge.send(UiCommand::FreezeBroadcast(FreezeAction::NewFrame)),
            "quit" => handle.quit(),
            _ => {}
        },
        _ => {}
    })
    .ok()
    .map(Arc::new)?;
    let _ = TRAY.set(Arc::downgrade(&tray));
    Some(tray)
}

/// Brings the tray menu in line with the broadcast, whoever started or stopped it.
async fn sync_tray(sessions: &Arc<Mutex<LiveSessions>>, shown: &mut TrayMode) {
    let mode = match sessions.lock().await.broadcast.as_ref() {
        None => TrayMode::Idle,
        Some(b) if b.freeze.is_frozen() => TrayMode::Frozen,
        Some(_) => TrayMode::Live,
    };
    if mode == *shown {
        return;
    }
    let Some(tray) = TRAY.get().and_then(Weak::upgrade) else {
        return;
    };
    tray.set_menu(build_tray_menu(mode));
    tray.set_tooltip(match mode {
        TrayMode::Idle => "ELab — Öğretmen Konsolu",
        TrayMode::Live => "ELab — Yayın canlı",
        TrayMode::Frozen => "ELab — Yayın donduruldu",
    });
    *shown = mode;
}

/// Reports whether the requested still picture really reached the stream.
fn spawn_freeze_report(
    handle: AppHandle<AppState>,
    freeze: Arc<elab_server_core::broadcast::BroadcastFreeze>,
    done: &'static str,
) {
    tokio::spawn(async move {
        for tick in 1..=600 {
            tokio::time::sleep(Duration::from_millis(100)).await;
            // Only this task still holds the switch once the broadcast has ended.
            if !freeze.is_frozen() || Arc::strong_count(&freeze) == 1 {
                return;
            }
            if !freeze.is_pending() {
                handle.update(move |ui, _| ui.status_banner = Some(done.into()));
                return;
            }
            if tick == 30 {
                handle.update(|ui, _| {
                    ui.status_banner = Some(
                        "Yeni kare bekleniyor, öğrenciler önceki kareyi görüyor. Gizli simgeler paneli açıksa kapatın."
                            .into(),
                    );
                });
            }
        }
    });
}

async fn poll_updater(handle: &AppHandle<AppState>) -> bool {
    let r = elab_server_core::rest::updater_call(elab_update::ipc::UpdaterRequest::Status).await;
    let busy = matches!(
        r.as_ref().map(|resp| resp.status.state),
        Ok(
            elab_update::ipc::UpdaterState::Checking
                | elab_update::ipc::UpdaterState::Downloading
                | elab_update::ipc::UpdaterState::Installing
        )
    );
    apply_updater_reply(handle, r, false);
    busy
}

/// Stores the updater answer in the UI; `announce` also shows its message as a toast.
fn apply_updater_reply(
    handle: &AppHandle<AppState>,
    r: Result<elab_update::ipc::UpdaterResponse, String>,
    announce: bool,
) {
    handle.update(move |ui, _| match r {
        Ok(resp) => {
            if announce && !resp.message.is_empty() {
                ui.status_banner = Some(resp.message.clone());
            }
            if ui.updater.as_ref() != Some(&resp.status) {
                ui.updater = Some(resp.status);
            }
            ui.updater_error = None;
        }
        Err(e) => {
            if announce {
                ui.status_banner = Some(format!("Güncelleme servisi: {e}"));
            }
            if ui.updater_error.as_deref() != Some(e.as_str()) {
                ui.updater_error = Some(e);
            }
        }
    });
}

/// "Yeniden başlat": hands the staged package to the updater service, starts the relaunch
/// helper and exits. On any error ELab keeps running and says why.
async fn run_restart_for_update(
    handle: &AppHandle<AppState>,
    store: &Arc<ServerStore>,
    hub: &Arc<Mutex<ServerHub>>,
) {
    let status = elab_server_core::rest::updater_call(elab_update::ipc::UpdaterRequest::Status).await;
    let target = match status {
        Ok(r) if r.status.state == elab_update::ipc::UpdaterState::Ready => r.status.ready_version.clone(),
        Ok(_) => None,
        Err(e) => {
            let msg = format!("Güncelleme kurulamadı: {e}");
            handle.update(move |ui, _| {
                ui.restart_pending = false;
                ui.status_banner = Some(msg);
            });
            return;
        }
    };
    let Some(target) = target else {
        handle.update(|ui, _| {
            ui.restart_pending = false;
            ui.status_banner = Some("Kurulmaya hazır güncelleme yok.".into());
        });
        return;
    };
    {
        let mut h = hub.lock().await;
        h.audit.record("app", "update.server_restart", vec![], target.clone());
        persist_hub_and_audit(store, &h);
    }
    let t = target.clone();
    match tokio::task::spawn_blocking(move || crate::self_update::restart_into_update(&t)).await {
        Ok(Ok(())) => std::process::exit(0),
        Ok(Err(e)) => {
            let msg = format!("ELab {target} kurulamadı: {e}");
            handle.update(move |ui, _| {
                ui.restart_pending = false;
                ui.status_banner = Some(msg);
            });
        }
        Err(_) => handle.update(|ui, _| ui.restart_pending = false),
    }
}

/// Ends the broadcast when its window is closed or its monitor is removed, so students are never
/// left looking at a dead picture. A minimized window is still alive: its last frame stays.
fn spawn_source_watcher(
    sessions: Arc<Mutex<LiveSessions>>,
    bridge: LiveBridge,
    session_id: String,
    target: CaptureTarget,
    label: String,
) {
    tokio::spawn(async move {
        // Some apps hide their window for a moment while switching to full screen.
        const HIDDEN_LIMIT: u8 = 4;
        let mut hidden = 0u8;
        loop {
            tokio::time::sleep(Duration::from_millis(500)).await;
            let frozen = sessions
                .lock()
                .await
                .broadcast
                .as_ref()
                .filter(|b| b.start_msg.session_id == session_id)
                .map(|b| b.freeze.is_frozen());
            let Some(frozen) = frozen else {
                return;
            };
            if frozen {
                // The still picture does not need its source; checked again once live.
                hidden = 0;
                continue;
            }
            hidden = match source_capture::target_state(&target) {
                TargetState::Present => 0,
                TargetState::Hidden => hidden + 1,
                TargetState::Gone => HIDDEN_LIMIT,
            };
            if hidden >= HIDDEN_LIMIT {
                bridge.send(UiCommand::BroadcastSourceLost {
                    session_id,
                    message: format!("{label} kapandı; yayın durduruldu."),
                });
                return;
            }
        }
    });
}

fn host_to_pc_entry(
    h: &HostRecord,
    thumb: Option<Image>,
    update_status: Option<HostUpdateStatus>,
) -> PcEntry {
    let freeze = if !h.freeze.supported {
        FreezeStatus::UnsupportedPro
    } else if !h.freeze.uwf_enabled {
        FreezeStatus::UwfDisabled
    } else if !h.freeze.authorized || h.freeze.canary == CanaryStatus::Fail {
        FreezeStatus::TamperedAlarm
    } else if h.freeze.current_enabled && h.freeze.next_enabled && !h.freeze.protected_volumes.is_empty() {
        FreezeStatus::Frozen
    } else {
        FreezeStatus::ThawedByTeacher
    };

    let status = if !h.online {
        PcStatus::Offline
    } else if h.locked {
        PcStatus::Locked
    } else {
        PcStatus::Online
    };

    PcEntry {
        id: h.id.clone(),
        hostname: h.hostname.clone(),
        alias: h.alias.clone(),
        student: h.student_name.clone(),
        account: h.account_name.clone(),
        fg_app: h.fg_app.clone(),
        os_label: format!("{} {}", h.os_version, h.os_edition).trim().to_owned(),
        status,
        freeze,
        alarm_note: if freeze == FreezeStatus::TamperedAlarm {
            Some("Dondurma izinsiz kapatıldı veya kanarya başarısız".into())
        } else {
            None
        },
        overlay_gb: h.freeze.overlay_used_mb as f32 / 1024.0,
        folder_mb: h.folder_used_mb,
        usb_blocked: h.usb_blocked,
        wan_blocked: h.internet_blocked,
        sites_blocked: h.sites_enabled,
        ram_label: if h.online {
            format!("{:.0}+{:.0} MB", h.service_ram_mb, h.helper_ram_mb)
        } else {
            "—".into()
        },
        thumb,
        update_status,
        last_result: h.last_result.clone(),
        app_version: h.app_version.clone(),
        last_seen_unix: h.last_seen_unix,
        muted: h.muted == Some(true),
    }
}

/// Starts the background Tokio runtime (TLS 7443, UDP 7444, REST 127.0.0.1:7080) and bridges
/// live state back into Rune's `AppHandle`. Returns `LiveBridge` for UI command dispatch.
pub fn start_live_backend(handle: AppHandle<AppState>) -> LiveBridge {
    let (tx, mut rx) = tokio_mpsc::unbounded_channel::<UiCommand>();
    let viewer_bridge = LiveBridge { tx: tx.clone() };
    std::thread::spawn(move || {
        let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
        rt.block_on(async move {
            let store = Arc::new(ServerStore::new(default_data_dir()));
            let mut initial_hub = store.load_or_init(DEFAULT_LAB_NAME).unwrap_or_else(|_| {
                // Never fall back to predictable static tokens if disk init fails (OWASP A02).
                let fallback_admin = elab_server_core::rest::new_show_session_key_b64();
                let fallback_mcp = elab_server_core::rest::new_show_session_key_b64();
                ServerHub::new(DEFAULT_LAB_NAME, fallback_admin, fallback_mcp)
            });
            let news = crate::release_notes::unseen(&initial_hub.notes_seen_version);
            if news.is_empty() {
                initial_hub.notes_seen_version = env!("CARGO_PKG_VERSION").into();
            } else {
                handle.update(move |ui, _| ui.show_release_notes_after_update(news));
            }
            let (prefs, lab_name) = (initial_hub.prefs.clone(), initial_hub.lab_name.clone());
            let pcs = initial_hub.hosts.values().map(|h| host_to_pc_entry(h, None, None)).collect();
            handle.update(move |ui, _| {
                if prefs.lab_named {
                    ui.lab_edit = rune::TextEdit::new(&lab_name);
                }
                ui.lab_name = lab_name;
                ui.prefs = prefs;
                ui.set_pcs(pcs);
                ui.loaded = true;
            });
            let hub = Arc::new(Mutex::new(initial_hub));
            let mut initial_sessions = LiveSessions::default();
            initial_sessions.frame_capturer =
                Some(Arc::new(crate::capture::capture_primary_screen_bgra));
            initial_sessions.capture_hold = Some(source_capture::own_menu_guard());
            initial_sessions.h264_encoder_factory =
                Some(crate::h264_enc::make_h264_encoder_factory());
            initial_sessions
                .remote
                .set_h264_decoder_factory(crate::h264_enc::make_h264_decoder_factory());
            // Signed client package shipped next to ELab.exe by the GitHub release: older PCs
            // are updated automatically on connect (plan.md §8.1).
            let exe_dir = std::env::current_exe().ok().and_then(|p| p.parent().map(std::path::Path::to_path_buf));
            if let Some(dir) = &exe_dir {
                match elab_server_core::update_job::load_bundled_client_package(dir) {
                    Ok(pkg) => initial_sessions.bundled_client = pkg,
                    Err(e) => {
                        let mut h = hub.lock().await;
                        h.audit.record("app", "update.bundled_invalid", vec![], e);
                        persist_hub_and_audit(&store, &h);
                    }
                }
            }
            crate::self_update::cleanup_old_relaunchers();
            let sessions = Arc::new(Mutex::new(initial_sessions));
            let mcp_listener: elab_server_core::mcp_http::SharedMcpListener =
                Arc::new(Mutex::new(None));

            let _tasks = match start_live_server_tasks(store.clone(), hub.clone(), sessions.clone()).await {
                Ok(t) => Some(t),
                Err(e) => {
                    let msg = format!("Sunucu dinleyicisi (7080/7443) başlatılamadı: {e}");
                    {
                        let mut h = hub.lock().await;
                        h.audit.record("app", "server.start_error", vec![], &msg);
                    }
                    handle.update(move |ui, _| {
                        ui.status_banner = Some(msg);
                    });
                    None
                }
            };

            // Sync initial MCP listener + fields into UI state.
            {
                let shared_mcp =
                    elab_server_core::rest::SharedHub::live(hub.clone(), sessions.clone(), store.clone());
                let mut slot = mcp_listener.lock().await;
                let mcp_status =
                    elab_server_core::mcp_http::reconcile_mcp_listener(&mut slot, shared_mcp).await;
                drop(slot);
                let (en, bind, port, tok, shot, exec_en) = {
                    let h = hub.lock().await;
                    (
                        h.mcp_enabled,
                        h.mcp_bind.clone(),
                        h.mcp_port,
                        h.mcp_token.clone(),
                        h.mcp_screenshot_enabled,
                        h.mcp_exec_enabled,
                    )
                };
                handle.update(move |ui, _| {
                    ui.mcp_enabled = en;
                    ui.mcp_bind = bind.clone();
                    ui.mcp_port = port;
                    ui.mcp_bind_edit.text = bind;
                    ui.mcp_port_edit.text = port.to_string();
                    ui.mcp_token = tok.clone();
                    ui.mcp_token_edit.text = tok;
                    ui.mcp_screenshot_enabled = shot;
                    ui.mcp_exec_enabled = exec_en;
                    ui.mcp_status = mcp_status;
                });
            }

            // Dedicated ~60 Hz poller for open remote viewer windows (a picture is handed over, not
            // copied); sleeps 250 ms when idle.
            let remote_sessions_arc = sessions.clone();
            tokio::spawn(async move {
                let mut open_hosts: Vec<String> = Vec::new();
                loop {
                    let sleep_ms = if open_hosts.is_empty() { 250 } else { 16 };
                    tokio::time::sleep(Duration::from_millis(sleep_ms)).await;
                    let now = chrono::Utc::now().timestamp();
                    let active_hosts: Vec<String> = {
                        let s = remote_sessions_arc.lock().await;
                        s.remote.active_hosts()
                    };
                    // Close viewer windows for sessions that ended on the server/client side.
                    for old in &open_hosts {
                        if !active_hosts.iter().any(|h| h == old) {
                            crate::remote_viewer::close_viewer(old);
                        }
                    }
                    open_hosts = active_hosts.clone();
                    if active_hosts.is_empty() {
                        continue;
                    }
                    let s = remote_sessions_arc.lock().await;
                    for host_id in &active_hosts {
                        let known_gen = crate::remote_viewer::known_frame_gen(host_id).unwrap_or(0);
                        if let Some(view) = s.remote.view_if_changed(host_id, known_gen, now) {
                            crate::remote_viewer::push_view(host_id, view);
                        }
                    }
                }
            });

            let wake_handle = handle.clone();
            let image_cache = ImageCache::new(Arc::new(move || wake_handle.wake()));

            let mut tick = tokio::time::interval(Duration::from_millis(500));
            let mut last_digest: Option<u64> = None;
            let mut thumbs = ThumbPictures::default();
            let mut updater_tick: u32 = 0;
            let mut updater_fast_ticks: u8 = 0;
            // A 16 MB package arrives in about a second on a fast line: at the 2 Hz main tick the
            // percentage would jump from 0 to done, so it is sampled faster while busy.
            let mut updater_busy = false;
            let mut updater_progress = tokio::time::interval(Duration::from_millis(100));
            updater_progress.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            let toast_shown: Arc<std::sync::Mutex<Option<(String, std::time::Instant)>>> = Arc::default();

            let mut tray_mode = TrayMode::Idle;

            loop {
                tokio::select! {
                    biased;
                    maybe_cmd = rx.recv() => {
                        let Some(cmd) = maybe_cmd else { break };
                        if matches!(cmd, UiCommand::CheckUpdates | UiCommand::SetUpdateChannel { .. }) {
                            updater_fast_ticks = 20;
                        }
                        apply_ui_command(&handle, &store, &hub, &sessions, &viewer_bridge, &mcp_listener, cmd).await;
                        while let Ok(more) = rx.try_recv() {
                            if matches!(more, UiCommand::CheckUpdates | UiCommand::SetUpdateChannel { .. }) {
                                updater_fast_ticks = 20;
                            }
                            apply_ui_command(&handle, &store, &hub, &sessions, &viewer_bridge, &mcp_listener, more).await;
                        }
                        sync_tray(&sessions, &mut tray_mode).await;
                        continue;
                    }
                    _ = tick.tick() => {
                        let hidden = !handle.is_visible() || handle.is_minimized() == Some(true);
                        sessions.lock().await.set_grid_hidden(hidden);
                    }
                    _ = updater_progress.tick(), if updater_busy => {
                        updater_busy = poll_updater(&handle).await;
                        continue;
                    }
                }

                sync_tray(&sessions, &mut tray_mode).await;
                if !handle.take_shortcut_errors().is_empty() {
                    handle.update(|ui, _| {
                        ui.status_banner = Some(
                            "Ctrl+Shift+F8 başka bir programda kullanılıyor; yayını tepsi menüsünden dondurun."
                                .into(),
                        );
                    });
                }

                // Poll updater at 2 Hz while a check/download/install is active (and for ~10 s
                // after a manual check or channel switch), dropping back to every ~10 s when idle.
                if updater_fast_ticks > 0 || updater_tick.is_multiple_of(20) {
                    updater_busy = poll_updater(&handle).await;
                    if updater_busy {
                        updater_fast_ticks = updater_fast_ticks.max(4);
                    } else {
                        updater_fast_ticks = updater_fast_ticks.saturating_sub(1);
                    }
                }
                updater_tick = updater_tick.wrapping_add(1);
                if std::mem::take(&mut sessions.lock().await.restart_for_update) {
                    run_restart_for_update(&handle, &store, &hub).await;
                }

                let toast = toast_shown.clone();
                handle.update(move |ui, _| hide_old_toast(ui, &toast));

                // Zero-allocation u64 digest first: avoid cloning JPEG thumbnails or building
                // PcEntry vecs when nothing changed.
                use std::collections::hash_map::DefaultHasher;
                use std::hash::{Hash, Hasher};

                let now_unix = chrono::Utc::now().timestamp();
                let mut hasher = DefaultHasher::new();
                let collect_bytes =
                    hub.lock().await.active_collect.as_ref().map(|j| j.bytes_by_pc()).unwrap_or_default();
                let (update_view, mut remote_summaries, transfers, broadcast_source_host, broadcast_source_label, broadcast_frozen) = {
                    let s = sessions.lock().await;
                    let bcast_src = s.broadcast.as_ref().and_then(|b| b.source_host_id.clone());
                    bcast_src.hash(&mut hasher);
                    let bcast_label = s.broadcast.as_ref().and_then(|b| b.source_label.clone());
                    bcast_label.hash(&mut hasher);
                    let bcast_frozen = s.broadcast.as_ref().is_some_and(|b| b.freeze.is_frozen());
                    bcast_frozen.hash(&mut hasher);
                    let view = s.client_update.as_ref().map(|j| j.view(now_unix));
                    let mut remotes = Vec::new();
                    for hid in s.remote.active_hosts() {
                        if let Some(rs) = s.remote.get(&hid) {
                            remotes.push(RemoteSessionSummary {
                                host_id: hid,
                                control: rs.control,
                                stalled: now_unix.saturating_sub(rs.last_frame_unix)
                                    >= elab_server_core::remote::REMOTE_STALL_SECS,
                            });
                        }
                    }
                    let transfers = TransferSnapshot {
                        send_id: s.send_job.as_ref().map(|j| j.job_id.clone()).unwrap_or_default(),
                        sends: s.send_job.as_ref().map(|j| j.rows()).unwrap_or_default(),
                        collect_id: s.collect_job_id.clone().unwrap_or_default(),
                        collects: s.collect_progress.rows(),
                        send_bytes: s.send_job.as_ref().map(|j| j.bytes_by_pc()).unwrap_or_default(),
                        collect_bytes,
                        collected: s.collect_progress.stored_total(),
                        // Keeps the shown speed current even while nothing moves.
                        tick: if s.collect_progress.is_active() || s.send_job.as_ref().is_some_and(|j| j.is_active()) {
                            now_unix
                        } else {
                            0
                        },
                        collect_dir: match (&s.collect_dir, &s.collect_folder_name) {
                            (Some(d), Some(f)) if !s.collect_direct => d.join(f).to_string_lossy().into_owned(),
                            (Some(d), _) => d.to_string_lossy().into_owned(),
                            _ => String::new(),
                        },
                    };
                    transfers.hash(&mut hasher);
                    (view, remotes, transfers, bcast_src, bcast_label, bcast_frozen)
                };
                let received = sessions.lock().await.thumbs.clone();
                thumbs.update(&received, |jpeg| image_cache.load(jpeg));
                thumbs.changes.hash(&mut hasher);
                remote_summaries.sort_by(|a, b| a.host_id.cmp(&b.host_id));
                for r in &remote_summaries {
                    r.host_id.hash(&mut hasher);
                    r.control.hash(&mut hasher);
                    r.stalled.hash(&mut hasher);
                }
                if let Some(v) = &update_view {
                    v.version.hash(&mut hasher);
                    (v.package_bytes / 1024).hash(&mut hasher);
                    for (id, e) in &v.hosts {
                        id.hash(&mut hasher);
                        std::mem::discriminant(&e.status).hash(&mut hasher);
                        e.message.hash(&mut hasher);
                        e.woken_by_wol.hash(&mut hasher);
                        e.sending_percent(v.package_bytes).hash(&mut hasher);
                        (now_unix.saturating_sub(e.since_unix) / 60).hash(&mut hasher);
                    }
                }

                {
                    let mut h = hub.lock().await;
                    h.hosts.len().hash(&mut hasher);
                    h.sites_version.hash(&mut hasher);
                    h.lab_name.hash(&mut hasher);
                    for (id, at) in &h.layout {
                        id.hash(&mut hasher);
                        (at.x.to_bits(), at.y.to_bits()).hash(&mut hasher);
                    }
                    h.enroll.active_code().hash(&mut hasher);
                    h.approvals.pending().into_iter().next().map(|a| a.id).hash(&mut hasher);
                    h.broadcast_active.hash(&mut hasher);
                    (!h.emergency_hash.is_empty()).hash(&mut hasher);
                    h.unlock_on_disconnect.hash(&mut hasher);
                    h.mcp_screenshot_enabled.hash(&mut hasher);
                    h.broadcast_fps.hash(&mut hasher);
                    h.broadcast_mode.hash(&mut hasher);
                    h.alerts.len().hash(&mut hasher);
                    if let Some(e) = h.audit.recent(1).last() {
                        e.timestamp.hash(&mut hasher);
                        e.action.hash(&mut hasher);
                        e.result.hash(&mut hasher);
                    }
                    for p in h.hosts.values() {
                        p.id.hash(&mut hasher);
                        p.hostname.hash(&mut hasher);
                        p.alias.hash(&mut hasher);
                        p.student_name.hash(&mut hasher);
                        p.online.hash(&mut hasher);
                        p.locked.hash(&mut hasher);
                        p.muted.hash(&mut hasher);
                        p.freeze.supported.hash(&mut hasher);
                        p.freeze.uwf_enabled.hash(&mut hasher);
                        p.freeze.current_enabled.hash(&mut hasher);
                        p.freeze.next_enabled.hash(&mut hasher);
                        p.freeze.protected_volumes.hash(&mut hasher);
                        std::mem::discriminant(&p.freeze.canary).hash(&mut hasher);
                        p.freeze.authorized.hash(&mut hasher);
                        p.freeze.overlay_used_mb.hash(&mut hasher);
                        p.app_version.hash(&mut hasher);
                        // Only shown for a PC that is off; it changes all the time for the others.
                        (!p.online).then_some(p.last_seen_unix).hash(&mut hasher);
                        p.os_version.hash(&mut hasher);
                        p.os_edition.hash(&mut hasher);
                        p.usb_blocked.hash(&mut hasher);
                        p.internet_blocked.hash(&mut hasher);
                        p.sites_enabled.hash(&mut hasher);
                        p.fg_app.hash(&mut hasher);
                        p.account_name.hash(&mut hasher);
                        p.folder_used_mb.hash(&mut hasher);
                        p.service_ram_mb.to_bits().hash(&mut hasher);
                        p.helper_ram_mb.to_bits().hash(&mut hasher);
                        if let Some(r) = &p.last_result {
                            r.request_id.hash(&mut hasher);
                            r.ok.hash(&mut hasher);
                            r.at_unix.hash(&mut hasher);
                        }
                    }
                }
                let quick_digest = hasher.finish();

                if last_digest != Some(quick_digest) {
                    last_digest = Some(quick_digest);
                    let update_summary: Option<UpdateJobSummary> = update_view.as_ref().map(|v| UpdateJobSummary {
                        version: v.version.clone(),
                        package_kb: v.package_bytes / 1024,
                        hosts: v
                            .hosts
                            .iter()
                            .map(|(id, e)| UpdateHostItem {
                                host_id: id.clone(),
                                status: e.status,
                                message: e.message.clone(),
                                woken_by_wol: e.woken_by_wol,
                                sending_percent: e.sending_percent(v.package_bytes),
                                minutes: now_unix.saturating_sub(e.since_unix) / 60,
                            })
                            .collect(),
                    });
                    let (
                        pcs,
                        sites,
                        sites_ver,
                        enroll_open,
                        enroll_code,
                        pending_approval,
                        broadcast,
                        emergency_configured,
                        unlock_on_disconnect,
                        mcp_screenshot_enabled,
                        broadcast_fps,
                        broadcast_mode,
                        audit_snap,
                        lab_name,
                        layout,
                    ) = {
                        let mut h = hub.lock().await;
                        let pcs: Vec<PcEntry> = h
                            .hosts
                            .values()
                            .map(|host| {
                                let img = thumbs.shown.get(&host.id).cloned();
                                let u_st = update_view
                                    .as_ref()
                                    .and_then(|v| v.hosts.get(&host.id))
                                    .map(|e| e.status);
                                host_to_pc_entry(host, img, u_st)
                            })
                            .collect();
                        let code = h.enroll.active_code().map(str::to_owned);
                        let pending = h.approvals.pending().into_iter().next();
                        (
                            pcs,
                            h.blocked_sites.clone(),
                            h.sites_version,
                            code.is_some(),
                            code.unwrap_or_else(|| "------".into()),
                            pending,
                            h.broadcast_active,
                            !h.emergency_hash.is_empty(),
                            h.unlock_on_disconnect,
                            h.mcp_screenshot_enabled,
                            h.broadcast_fps,
                            h.broadcast_mode,
                            h.audit.tail(UI_AUDIT_ENTRIES),
                            h.lab_name.clone(),
                            h.layout.iter().map(|(id, at)| (id.clone(), seat(at))).collect(),
                        )
                    };
                    let formatted_code = if enroll_code.len() == 6 {
                        format!("{} {}", &enroll_code[..3], &enroll_code[3..])
                    } else {
                        enroll_code
                    };
                    handle.update(move |ui, _| {
                        ui.set_pcs(pcs);
                        ui.lab_name = lab_name;
                        // The teacher is moving PCs around: the saved plan must not undo it.
                        if !ui.room_edit {
                            ui.layout = layout;
                        }
                        ui.blocked_sites = sites;
                        ui.sites_version = sites_ver;
                        ui.enroll_open = enroll_open;
                        ui.enroll_code = formatted_code;
                        ui.transfers_updated(transfers);
                        if !broadcast {
                            ui.broadcast_targets.clear();
                            ui.broadcast_source_host = None;
                            ui.broadcast_source_label = None;
                        } else {
                            ui.broadcast_source_host = broadcast_source_host;
                            ui.broadcast_source_label = broadcast_source_label;
                        }
                        ui.broadcast_active = broadcast;
                        ui.broadcast_frozen = broadcast && broadcast_frozen;
                        ui.remote_sessions = remote_summaries;
                        ui.emergency_configured = emergency_configured;
                        ui.unlock_on_disconnect = unlock_on_disconnect;
                        ui.mcp_screenshot_enabled = mcp_screenshot_enabled;
                        ui.broadcast_fps = broadcast_fps;
                        ui.broadcast_mode = broadcast_mode;
                        ui.audit = audit_snap;
                        ui.update_job = update_summary;
                        if let Some(p) = pending_approval {
                            if ui.mcp_pending_id.as_deref() != Some(p.id.as_str()) {
                                ui.mcp_pending_since = Some(std::time::Instant::now());
                            }
                            let mut detail = p.detail();
                            if !detail.is_empty() {
                                detail = format!(" ({detail})");
                            }
                            let who: Vec<String> = p.targets.iter().map(|id| ui.name_of(id)).collect();
                            let what = crate::class::action_label(&p.action);
                            ui.mcp_pending_approval = Some(format!("{what}{detail}: {}", who.join(", ")));
                            ui.mcp_pending_id = Some(p.id);
                        } else {
                            ui.mcp_pending_id = None;
                            ui.mcp_pending_approval = None;
                        }
                    });
                }
            }
        });
    });

    LiveBridge { tx }
}

/// Seat of the room plan; positions written by other tools are brought into the room.
fn seat(at: &LayoutPosition) -> (i32, i32) {
    let cell = |v: f32| (v.round() as i32).clamp(0, ROOM_MAX - 1);
    (cell(at.x), cell(at.y))
}

/// The short answer at the bottom goes away by itself, long ones later.
fn hide_old_toast(ui: &mut AppState, shown: &std::sync::Mutex<Option<(String, std::time::Instant)>>) {
    let Ok(mut shown) = shown.lock() else { return };
    let Some(msg) = &ui.status_banner else {
        *shown = None;
        return;
    };
    match shown.as_ref() {
        Some((known, since)) if known == msg => {
            let stay = Duration::from_millis(3000 + 45 * msg.chars().count() as u64);
            if since.elapsed() >= stay {
                ui.status_banner = None;
                *shown = None;
            }
        }
        _ => *shown = Some((msg.clone(), std::time::Instant::now())),
    }
}

/// The pictures on the PC cards. The toolkit draws nothing while a picture is being decoded, so
/// the old one stays until the new one is ready: otherwise every card would flash every 3 s.
#[derive(Default)]
struct ThumbPictures {
    shown: std::collections::HashMap<String, Image>,
    decoding: std::collections::HashMap<String, Image>,
    received: std::collections::HashMap<String, Arc<Vec<u8>>>,
    /// Goes up whenever `shown` changes.
    changes: u64,
}

impl ThumbPictures {
    fn update(
        &mut self,
        received: &std::collections::HashMap<String, Arc<Vec<u8>>>,
        load: impl Fn(&[u8]) -> Image,
    ) {
        let before = self.shown.len();
        self.shown.retain(|id, _| received.contains_key(id));
        self.decoding.retain(|id, _| received.contains_key(id));
        self.received.retain(|id, _| received.contains_key(id));
        self.changes += (before - self.shown.len()) as u64;
        for (id, jpeg) in received {
            if self.received.get(id).is_none_or(|known| !Arc::ptr_eq(known, jpeg)) {
                self.received.insert(id.clone(), jpeg.clone());
                self.decoding.insert(id.clone(), load(jpeg));
            }
        }
        for (id, img) in self.decoding.extract_if(|_, img| img.size().is_some()) {
            self.shown.insert(id, img);
            self.changes += 1;
        }
    }
}

#[cfg(test)]
mod thumb_picture_tests {
    use std::collections::HashMap;

    use super::*;

    #[test]
    fn a_card_keeps_its_picture_until_the_next_one_is_decoded() {
        let cache = ImageCache::new(Arc::new(|| {}));
        // One byte = a finished picture of that shade, anything else = never decodes.
        let load = |b: &[u8]| match b {
            [shade] => {
                let img = cache.rgba(4, 4, vec![*shade; 64]);
                img.wait().unwrap();
                img
            }
            _ => cache.load(b),
        };
        let mut t = ThumbPictures::default();
        let mut got = HashMap::from([("PC-01".to_owned(), Arc::new(vec![1u8]))]);
        t.update(&got, load);
        let first = t.shown["PC-01"].id();
        assert_eq!(t.changes, 1);
        t.update(&got, load);
        assert_eq!(t.changes, 1, "the same picture is not loaded twice");

        got.insert("PC-01".into(), Arc::new(b"bozuk".to_vec()));
        t.update(&got, load);
        assert_eq!((t.shown["PC-01"].id(), t.changes), (first, 1));

        got.insert("PC-01".into(), Arc::new(vec![2u8]));
        t.update(&got, load);
        assert_ne!(t.shown["PC-01"].id(), first);
        assert_eq!(t.changes, 2);

        t.update(&HashMap::new(), load);
        assert!(t.shown.is_empty() && t.decoding.is_empty() && t.received.is_empty());
        assert_eq!(t.changes, 3);
    }
}

/// Audit entries handed to the window on every refresh (it shows the last 20).
const UI_AUDIT_ENTRIES: usize = 50;

fn persist_hub_and_audit(store: &ServerStore, hub: &ServerHub) {
    let _ = store.save_state(hub);
    if let Some(last) = hub.audit.recent(1).last() {
        let _ = store.append_audit(last);
    }
}

fn report_sites_push_failures(handle: &AppHandle<AppState>, failed: usize) {
    if failed > 0 {
        handle.update(move |ui, _| {
            ui.status_banner = Some(format!(
                "Site listesi {failed} PC'ye gönderilemedi (bağlantı kapalı ya da istemci sürümü eski)."
            ));
        });
    }
}

fn report_outdated(handle: &AppHandle<AppState>, missed: usize) {
    if missed > 0 {
        handle.update(move |ui, _| {
            ui.status_banner =
                Some(format!("{missed} bilgisayar komutu almadı: öğrenci programı güncellenince çalışır."));
        });
    }
}

/// Asks the PC for a fresh picture of its screen and writes it to the teacher's documents.
async fn save_screenshot(sessions: &Mutex<LiveSessions>, host_id: &str) -> Result<String, String> {
    const WAIT: Duration = Duration::from_secs(5);
    let before = sessions.lock().await.thumbs.get(host_id).cloned();
    let tx = sender_of(sessions, host_id).await.ok_or("bilgisayar kapalı")?;
    tx.send_action(ClientAction::Screenshot).await.map_err(|_| "bilgisayara ulaşılamadı")?;
    let asked = std::time::Instant::now();
    let jpeg = loop {
        tokio::time::sleep(Duration::from_millis(150)).await;
        let now = sessions.lock().await.thumbs.get(host_id).cloned();
        match (now, &before) {
            (Some(new), Some(old)) if Arc::ptr_eq(&new, old) => {}
            (Some(new), _) => break new,
            (None, _) => {}
        }
        if asked.elapsed() > WAIT {
            // An unchanged screen is not sent again: the picture shown is the current one.
            break before.ok_or("görüntü gelmedi")?;
        }
    };
    let name: String = host_id.chars().filter(|c| c.is_alphanumeric() || matches!(c, '-' | '_')).collect();
    let stamp = chrono::Local::now().format("%Y-%m-%d %H.%M.%S");
    tokio::task::spawn_blocking(move || {
        let documents = crate::capture::known_folder(elab_proto::validate::ProfileShortcut::Documents)
            .ok_or("Belgeler klasörü bulunamadı")?;
        let dir = std::path::Path::new(&documents).join("ELab Ekran Görüntüleri");
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let file = dir.join(format!("{name} {stamp}.jpg"));
        std::fs::write(&file, jpeg.as_slice()).map_err(|e| e.to_string())?;
        Ok(file.to_string_lossy().into_owned())
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Records a command to some PCs (`None`: all) before it is sent, with those it cannot reach.
async fn record_command(
    store: &ServerStore,
    hub: &mut ServerHub,
    sessions: &Mutex<LiveSessions>,
    action: &str,
    host_ids: Option<&[String]>,
    detail: &str,
) {
    let ids: Vec<String> = host_ids.map_or_else(|| hub.hosts.keys().cloned().collect(), <[String]>::to_vec);
    let reach = sessions.lock().await.reach_note(&ids);
    let result = match detail {
        "" => reach,
        d if reach == "ok" => d.to_owned(),
        d => format!("{d}; {reach}"),
    };
    let targets = if host_ids.is_some() { ids } else { vec!["all".into()] };
    hub.audit.record("app", action, targets, result);
    persist_hub_and_audit(store, hub);
}

/// The PC's sender, without keeping the sessions lock: a `lock().await` inside an `if let` would
/// hold it for the whole body, so one unresponsive PC would hold up all others.
async fn sender_of(
    sessions: &Mutex<LiveSessions>,
    host_id: &str,
) -> Option<elab_server_core::transport::ClientTx> {
    sessions.lock().await.senders.get(host_id).cloned()
}

/// Sends a command to these PCs (`None`: all connected ones); returns how many did not take it.
async fn send_to_pcs(
    sessions: &Mutex<LiveSessions>,
    host_ids: Option<&[String]>,
    action: impl Fn(&elab_server_core::transport::ClientTx) -> ClientAction,
) -> usize {
    let jobs: Vec<_> = {
        let s = sessions.lock().await;
        let wanted = s.senders.iter().filter(|(id, _)| host_ids.is_none_or(|ids| ids.contains(id)));
        wanted.map(|(_, tx)| (tx.clone(), action(tx))).collect()
    };
    let connected = jobs.len();
    connected - send_actions(jobs).await
}

async fn apply_ui_command(
    handle: &AppHandle<AppState>,
    store: &Arc<ServerStore>,
    hub: &Arc<Mutex<ServerHub>>,
    sessions: &Arc<Mutex<LiveSessions>>,
    viewer_bridge: &LiveBridge,
    mcp_listener: &elab_server_core::mcp_http::SharedMcpListener,
    cmd: UiCommand,
) {
    match cmd {
        UiCommand::SetLock { host_ids, locked, text } => {
            {
                let mut h = hub.lock().await;
                for id in &host_ids {
                    if let Some(host) = h.hosts.get_mut(id).filter(|x| x.online) {
                        host.locked = locked;
                    }
                }
                let action = if locked { "lock" } else { "unlock" };
                record_command(store, &mut h, sessions, action, Some(&host_ids), "").await;
            }
            let act = if locked { ClientAction::Lock { text } } else { ClientAction::Unlock };
            send_to_pcs(sessions, Some(&host_ids), |_| act.clone()).await;
        }
        UiCommand::RefreezeAllAlarms => {
            let alarm_ids: Vec<String> = {
                let mut h = hub.lock().await;
                // Only freeze-tamper alarms (what the UI counts); USB/internet tamper alerts must
                // not trigger a freeze + forced reboot. Deduplicated: one command per PC.
                let mut ids: Vec<String> = h
                    .alerts
                    .iter()
                    .filter(|a| {
                        matches!(
                            a.kind,
                            elab_server_core::hub::AlertKind::FreezeDisabled
                                | elab_server_core::hub::AlertKind::CanaryFail
                        )
                    })
                    .map(|a| a.host_id.clone())
                    .collect();
                ids.sort();
                ids.dedup();
                if !ids.is_empty() {
                    let reach = sessions.lock().await.reach_note(&ids);
                    h.audit.record("app", "freeze.refreeze", ids.clone(), reach);
                    persist_hub_and_audit(store, &h);
                }
                ids
            };
            let refreeze = ClientAction::FreezeSet { enabled: true, reboot: true };
            send_to_pcs(sessions, Some(&alarm_ids), |_| refreeze.clone()).await;
        }
        UiCommand::WakeHosts { host_ids } => {
            let (mut targets, mut unknown) = (Vec::new(), Vec::new());
            {
                let mut h = hub.lock().await;
                for id in &host_ids {
                    match h.hosts.get(id).and_then(|x| Some((x.wol_target()?, x.wol_netmask()))) {
                        Some(target) => targets.push(target),
                        None => unknown.push(id.clone()),
                    }
                }
                let result = elab_server_core::wol::wake_note(unknown.len(), host_ids.len());
                h.audit.record("app", "wake", host_ids, result);
                persist_hub_and_audit(store, &h);
            }
            let known = targets.len();
            let unsent = known - wake_all_with_mask(targets).await;
            let problem = if !unknown.is_empty() {
                let names = unknown.join(", ");
                format!("Uyandırılamadı, MAC adresi bilinmiyor: {names} (bir kez açılıp bağlanınca öğrenilir).")
            } else if unsent > 0 {
                format!("{unsent} PC'ye uyandırma paketi gönderilemedi (ağ hatası).")
            } else {
                return;
            };
            handle.update(move |ui, _| ui.status_banner = Some(problem));
        }
        UiCommand::PowerHosts { host_ids, kind } => {
            {
                let mut h = hub.lock().await;
                let act = match kind {
                    PowerKind::Reboot => "reboot",
                    PowerKind::Shutdown => "shutdown",
                };
                record_command(store, &mut h, sessions, act, Some(&host_ids), "").await;
            }
            send_to_pcs(sessions, Some(&host_ids), |_| ClientAction::Power { kind }).await;
        }
        UiCommand::SendMessage { host_ids, text, timeout_s } => {
            {
                let mut h = hub.lock().await;
                record_command(store, &mut h, sessions, "message", host_ids.as_deref(), "").await;
            }
            let message = ClientAction::Message { text, timeout_s };
            send_to_pcs(sessions, host_ids.as_deref(), |_| message.clone()).await;
        }
        UiCommand::FreezeSetup { host_id, volumes } => {
            {
                let mut h = hub.lock().await;
                let detail = crate::model::describe_volumes(&volumes);
                record_command(store, &mut h, sessions, "freeze_setup", Some(std::slice::from_ref(&host_id)), &detail).await;
            }
            let tx = sender_of(sessions, &host_id).await;
            if let Some(tx) = tx {
                let _ = tx
                    .send_action(ClientAction::FreezeSetup {
                        volumes,
                        folder_size_mb: 1024,
                    })
                    .await;
            }
        }
        UiCommand::FreezeHost { host_id, enabled, reboot } => {
            {
                let mut h = hub.lock().await;
                let act = if enabled { "freeze_on" } else { "freeze_off" };
                let when = if reboot { "reboot" } else { "next-boot" };
                record_command(store, &mut h, sessions, act, Some(std::slice::from_ref(&host_id)), when).await;
            }
            let tx = sender_of(sessions, &host_id).await;
            if let Some(tx) = tx {
                let _ = tx.send_action(ClientAction::FreezeSet { enabled, reboot }).await;
            }
        }
        UiCommand::FolderClear { host_id } => {
            {
                let mut h = hub.lock().await;
                record_command(store, &mut h, sessions, "folder_clear", Some(std::slice::from_ref(&host_id)), "").await;
            }
            let tx = sender_of(sessions, &host_id).await;
            if let Some(tx) = tx {
                let _ = tx.send_action(ClientAction::FolderClear).await;
            }
        }
        UiCommand::IssueUninstallCode { host_id } => {
            let shared = elab_server_core::rest::SharedHub::live(
                hub.clone(),
                sessions.clone(),
                store.clone(),
            );
            let banner = {
                let mut h = hub.lock().await;
                match elab_server_core::rest::issue_uninstall_code_for_host(&shared, &mut h, "app", &host_id) {
                    Ok((code, _)) => {
                        let until = std::time::Instant::now() + Duration::from_secs(600);
                        handle.update(move |ui, _| ui.uninstall_code = Some((host_id, code, until)));
                        return;
                    }
                    Err(axum_code) if axum_code.as_u16() == 409 => {
                        format!("{host_id}: eski kayıt (kaldırma sırrı yok — yeniden kaydedin).")
                    }
                    Err(_) => format!("{host_id}: kaldırma kodu üretilemedi (kayıtlı değil)."),
                }
            };
            handle.update(move |ui, _| {
                ui.status_banner = Some(banner);
            });
        }
        UiCommand::ExportBackup { path, password } => {
            let shared = elab_server_core::rest::SharedHub::live(
                hub.clone(),
                sessions.clone(),
                store.clone(),
            );
            let banner = match elab_server_core::rest::export_backup_to_path(&shared, "app", &path, password).await {
                Ok(bytes) => format!("Şifreli yedek kaydedildi ({} KB): {path}", bytes / 1024),
                Err(e) => format!("Yedek alınamadı: {e}"),
            };
            handle.update(move |ui, _| {
                ui.status_banner = Some(banner);
            });
        }
        UiCommand::ImportBackup { path, password } => {
            let shared = elab_server_core::rest::SharedHub::live(
                hub.clone(),
                sessions.clone(),
                store.clone(),
            );
            let banner = match elab_server_core::rest::import_backup_from_path(&shared, "app", &path, password).await {
                Ok(lab) => format!("Yedek geri yüklendi ({lab}). CA değişikliği için ELab'ü yeniden başlatın."),
                Err(e) => format!("Yedek geri yüklenemedi: {e}"),
            };
            handle.update(move |ui, _| {
                ui.status_banner = Some(banner);
            });
        }
        UiCommand::SetSwitch { switch, blocked, host_ids } => {
            let sites = {
                let mut h = hub.lock().await;
                for host in h.hosts.values_mut() {
                    if host_ids.as_ref().is_none_or(|ids| ids.contains(&host.id)) {
                        match switch {
                            NetSwitch::Internet => host.internet_blocked = blocked,
                            NetSwitch::Usb => host.usb_blocked = blocked,
                            NetSwitch::Sites => host.sites_enabled = blocked,
                        }
                    }
                }
                let action = match (switch, blocked) {
                    (NetSwitch::Internet, true) => "internet_off",
                    (NetSwitch::Internet, false) => "internet_on",
                    (NetSwitch::Usb, true) => "usb_block",
                    (NetSwitch::Usb, false) => "usb_unblock",
                    (NetSwitch::Sites, true) => "sites_on",
                    (NetSwitch::Sites, false) => "sites_off",
                };
                record_command(store, &mut h, sessions, action, host_ids.as_deref(), "").await;
                ClientAction::SitesSet { enabled: blocked, version: h.sites_version, domains: h.blocked_sites.clone() }
            };
            let failed = send_to_pcs(sessions, host_ids.as_deref(), |tx| match switch {
                NetSwitch::Usb => ClientAction::UsbSet { blocked },
                NetSwitch::Sites => sites.clone(),
                NetSwitch::Internet => ClientAction::InternetSet {
                    blocked,
                    teacher_ip: if blocked { tx.server_local_ip.clone() } else { String::new() },
                    proxy_addr: None,
                },
            })
            .await;
            if switch == NetSwitch::Sites {
                report_sites_push_failures(handle, failed);
            }
        }
        UiCommand::Lesson { host_ids, action } => {
            {
                let mut h = hub.lock().await;
                if let ClientAction::Mute { on } = action {
                    // One that is off gets no command, but must not come back muted later.
                    let meant = |x: &&mut elab_server_core::hub::HostRecord| {
                        (x.online || !on) && host_ids.as_ref().is_none_or(|ids| ids.contains(&x.id))
                    };
                    h.hosts.values_mut().filter(meant).for_each(|x| x.muted = Some(on));
                }
                let name = elab_server_core::transport::client_action_short_name(&action);
                let detail = match &action {
                    ClientAction::OpenUrl { url } => url.clone(),
                    ClientAction::OpenApp { program } => program.clone(),
                    _ => String::new(),
                };
                record_command(store, &mut h, sessions, name, host_ids.as_deref(), &detail).await;
            }
            let missed = send_to_pcs(sessions, host_ids.as_deref(), |_| action.clone()).await;
            report_outdated(handle, missed);
        }
        UiCommand::SavePrefs(prefs) => {
            let mut h = hub.lock().await;
            h.prefs = *prefs;
            if let Err(e) = store.save_prefs(&h.prefs) {
                handle.update(move |ui, _| ui.status_banner = Some(format!("Tercihler kaydedilemedi: {e}")));
            }
        }
        UiCommand::SetAlias { host_id, alias } => {
            let mut h = hub.lock().await;
            if let Some(host) = h.hosts.get_mut(&host_id) {
                host.alias = alias;
                h.audit.record("app", "alias", vec![host_id], "ok");
                persist_hub_and_audit(store, &h);
            }
        }
        UiCommand::SetLayout { cells } => {
            let mut h = hub.lock().await;
            h.layout = cells
                .into_iter()
                .map(|(id, (x, y))| (id, LayoutPosition { x: x as f32, y: y as f32 }))
                .collect();
            h.audit.record("app", "layout.put", vec![], "ok");
            persist_hub_and_audit(store, &h);
        }
        UiCommand::SetLabName { name } => {
            let mut h = hub.lock().await;
            h.lab_name = name.clone();
            h.audit.record("app", "settings.update", vec![], format!("lab_name={name}"));
            persist_hub_and_audit(store, &h);
        }
        UiCommand::SaveScreenshot { host_id } => {
            {
                let mut h = hub.lock().await;
                record_command(store, &mut h, sessions, "screenshot", Some(std::slice::from_ref(&host_id)), "").await;
            }
            let (handle, sessions) = (handle.clone(), sessions.clone());
            // Beside this loop: the picture takes a moment.
            tokio::spawn(async move {
                let done = save_screenshot(&sessions, &host_id).await;
                handle.update(move |ui, _| {
                    ui.status_banner = Some(match done {
                        Ok(path) => format!("{} ekranı kaydedildi: {path}", ui.name_of(&host_id)),
                        Err(e) => format!("{} ekranı kaydedilemedi: {e}", ui.name_of(&host_id)),
                    });
                });
            });
        }
        UiCommand::ForgetHosts { host_ids } => {
            let shared = elab_server_core::rest::SharedHub::live(hub.clone(), sessions.clone(), store.clone());
            for id in host_ids {
                crate::remote_viewer::close_viewer(&id);
                let _ = elab_server_core::rest::revoke_live_host(&shared, "app", &id).await;
            }
        }
        UiCommand::ReplaceSites { domains } => {
            {
                let mut h = hub.lock().await;
                if let Err(e) = h.replace_blocked_sites("app", &domains) {
                    // The UI edited its own copy first: show the list that is really in force.
                    let (current, ver) = (h.blocked_sites.clone(), h.sites_version);
                    drop(h);
                    handle.update(move |ui, _| {
                        ui.blocked_sites = current;
                        ui.sites_version = ver;
                        ui.status_banner = Some(format!("Site listesi kaydedilemedi: {e}"));
                    });
                    return;
                }
                persist_hub_and_audit(store, &h);
            }
            let push = elab_server_core::transport::push_blocked_sites(hub, sessions).await;
            report_sites_push_failures(handle, push.failed);
        }
        UiCommand::SetBroadcast { active, target_host_ids, source_host_id, capture } => {
            // Open the chosen monitor/window first: if it yields no picture nothing is started.
            let capture = capture.filter(|_| active && source_host_id.is_none());
            let teacher_source = if let Some((target, label)) = capture {
                let t = target.clone();
                let opened = tokio::task::spawn_blocking(move || source_capture::open_capturer(&t))
                    .await
                    .unwrap_or_else(|e| Err(e.to_string()));
                match opened {
                    Ok(capturer) => Some((target, label, capturer)),
                    Err(msg) => {
                        let still_active = hub.lock().await.broadcast_active;
                        let banner = format!("{label} yayınlanamadı: {msg}");
                        handle.update(move |ui, _| {
                            ui.broadcast_active = still_active;
                            ui.broadcast_source_label = None;
                            ui.broadcast_targets.clear();
                            ui.status_banner = Some(banner);
                        });
                        return;
                    }
                }
            } else {
                None
            };

            let prev_student_src = sessions
                .lock()
                .await
                .broadcast
                .as_ref()
                .and_then(|b| b.source_host_id.clone());

            if active && let Some(ref src_id) = source_host_id {
                // Start controllable remote capture from the source student PC and open it in
                // a separate windowed viewer on the teacher PC (not fullscreen).
                if let Err(msg) =
                    remote_start(hub, sessions, Some(store.as_ref()), src_id, "app", true, 30).await
                {
                    let banner = format!("{src_id} ekranı yayınlanamadı: {msg}");
                    let still_active = hub.lock().await.broadcast_active;
                    handle.update(move |ui, _| {
                        ui.broadcast_active = still_active;
                        ui.broadcast_source_host = None;
                        ui.status_banner = Some(banner);
                    });
                    return;
                }
                crate::remote_viewer::open_or_update_viewer(
                    src_id.clone(),
                    true,
                    viewer_bridge.clone(),
                );
            }

            let student_capturer: Option<elab_server_core::broadcast::FrameCapturer> =
                if active {
                    source_host_id.as_ref().map(|src_id| {
                        let sess_ref = sessions.clone();
                        let src_key = src_id.clone();
                        let cap: elab_server_core::broadcast::FrameCapturer =
                            Arc::new(move |out: Option<&mut elab_server_core::broadcast::CapturedFrame>| {
                                let Some(out) = out else { return true };
                                let Ok(s) = sess_ref.try_lock() else {
                                    return false;
                                };
                                let Some(r) = s.remote.get(&src_key) else {
                                    return false;
                                };
                                let fb = r.framebuffer();
                                let sw = usize::from(r.screen_w);
                                let sh = usize::from(r.screen_h);
                                let ew = sw & !1;
                                let eh = sh & !1;
                                if ew < 64 || eh < 64 || fb.len() != sw * sh * 4 {
                                    return false;
                                }
                                if r.frame_gen != 0 && out.stamp == r.frame_gen {
                                    return true;
                                }
                                out.stamp = r.frame_gen;
                                let needed = ew * eh * 4;
                                if out.bgra.len() != needed {
                                    out.bgra.resize(needed, 0);
                                }
                                if ew == sw && eh == sh {
                                    out.bgra.copy_from_slice(fb);
                                } else {
                                    let src_stride = sw * 4;
                                    let dst_stride = ew * 4;
                                    for y in 0..eh {
                                        out.bgra[y * dst_stride..(y + 1) * dst_stride]
                                            .copy_from_slice(&fb[y * src_stride..y * src_stride + dst_stride]);
                                    }
                                }
                                out.width = ew as u16;
                                out.height = eh as u16;
                                true
                            });
                        cap
                    })
                } else {
                    None
                };

            let (frame, target_tx, dropouts, stopped_src, outdated) = {
                let mut h = hub.lock().await;
                let mut s = sessions.lock().await;
                let replaces_running = active && h.broadcast_active;
                let (frame, stopped_src) = if active {
                    let msg = elab_server_core::transport::start_live_broadcast_with_source(
                        &mut h,
                        &mut s,
                        false,
                        None,
                        target_host_ids.as_deref(),
                        source_host_id.clone(),
                        student_capturer.or_else(|| teacher_source.as_ref().map(|(_, _, c)| c.clone())),
                    );
                    if let Some((target, label, _)) = &teacher_source {
                        if let Some(b) = s.broadcast.as_mut() {
                            b.source_label = Some(label.clone());
                        }
                        spawn_source_watcher(
                            sessions.clone(),
                            viewer_bridge.clone(),
                            msg.session_id.clone(),
                            target.clone(),
                            label.clone(),
                        );
                    }
                    (
                        Frame {
                            kind: FrameKind::ShowStart,
                            header_json: serde_json::to_string(&msg).unwrap_or_default(),
                            payload: Vec::new(),
                        },
                        prev_student_src.filter(|p| source_host_id.as_deref() != Some(p.as_str())),
                    )
                } else {
                    let prev = stop_live_broadcast(&mut h, &mut s);
                    (
                        Frame {
                            kind: FrameKind::ShowStop,
                            header_json: "{}".into(),
                            payload: Vec::new(),
                        },
                        prev,
                    )
                };
                let (audit_targets, receiving): (Vec<String>, Vec<String>) = match (active, target_host_ids) {
                    (true, Some(ids)) if !ids.is_empty() => {
                        let list = ids
                            .iter()
                            .filter(|id| source_host_id.as_deref() != Some(id.as_str()))
                            .cloned()
                            .collect();
                        (ids, list)
                    }
                    _ => {
                        let list = s
                            .senders
                            .keys()
                            .filter(|id| !active || source_host_id.as_deref() != Some(id.as_str()))
                            .cloned()
                            .collect();
                        let targets = if let Some(ref src) = source_host_id {
                            vec![format!("from:{src}")]
                        } else {
                            vec!["all".into()]
                        };
                        (targets, list)
                    }
                };
                let mut senders: Vec<_> = receiving.iter().filter_map(|id| s.senders.get(id).cloned()).collect();
                let dropouts = if replaces_running {
                    elab_server_core::transport::show_dropouts(&s, &receiving)
                } else {
                    Vec::new()
                };
                h.audit.record("app", if active { "show_start" } else { "show_stop" }, audit_targets, "ok");
                persist_hub_and_audit(store, &h);
                // Older clients cannot check the teacher's signature and would show a black screen.
                let all = senders.len();
                if active {
                    senders.retain(|tx| tx.signed_stream);
                }
                let outdated = all - senders.len();
                (frame, senders, dropouts, stopped_src, outdated)
            };
            elab_server_core::transport::send_show_stop(dropouts).await;
            if outdated > 0 {
                handle.update(move |ui, _| {
                    ui.status_banner = Some(format!(
                        "{outdated} PC'nin istemcisi eski; güncellenene kadar yayını göremez."
                    ));
                });
            }
            elab_server_core::transport::send_frame_to(target_tx, &frame).await;
            if let Some(old_src) = stopped_src {
                remote_stop(hub, sessions, Some(store.as_ref()), &old_src, "app").await;
                crate::remote_viewer::close_viewer(&old_src);
            }
        }
        UiCommand::ListBroadcastSources { kind } => {
            let handle_c = handle.clone();
            tokio::task::spawn_blocking(move || {
                let items: Vec<SourceChoice> = source_capture::list_sources(kind)
                    .into_iter()
                    .map(|i| SourceChoice {
                        target: i.target,
                        title: i.title,
                        subtitle: i.subtitle,
                        preview: i.preview.map(|(w, h, rgba)| rune::Pixels::from_rgba(w, h, rgba)),
                    })
                    .collect();
                handle_c.update(move |ui, _| ui.sources_loaded(kind, items));
            });
        }
        UiCommand::BroadcastSourceLost { session_id, message } => {
            let current = sessions
                .lock()
                .await
                .broadcast
                .as_ref()
                .is_some_and(|b| b.start_msg.session_id == session_id);
            if !current {
                return;
            }
            let stop = UiCommand::SetBroadcast {
                active: false,
                target_host_ids: None,
                source_host_id: None,
                capture: None,
            };
            Box::pin(apply_ui_command(handle, store, hub, sessions, viewer_bridge, mcp_listener, stop)).await;
            handle.update(move |ui, _| {
                ui.broadcast_active = false;
                ui.broadcast_source_label = None;
                ui.broadcast_targets.clear();
                ui.status_banner = Some(message);
            });
        }
        UiCommand::FreezeBroadcast(action) => {
            let mut h = hub.lock().await;
            let Some(freeze) = sessions.lock().await.broadcast.as_ref().map(|b| b.freeze.clone()) else {
                return;
            };
            let was_frozen = freeze.is_frozen();
            let frozen = match action {
                FreezeAction::Toggle => !was_frozen,
                FreezeAction::Freeze => true,
                FreezeAction::Resume => false,
                // The broadcast may have been continued while the menu was open.
                FreezeAction::NewFrame if !was_frozen => return,
                FreezeAction::NewFrame => true,
            };
            if frozen {
                freeze.freeze();
                let done = if was_frozen {
                    "Donuk kare yenilendi."
                } else {
                    "Yayın donduruldu; öğrenciler sabit kareyi görüyor."
                };
                spawn_freeze_report(handle.clone(), freeze, done);
            } else {
                freeze.resume();
            }
            if frozen != was_frozen {
                h.audit.record("app", if frozen { "show_freeze" } else { "show_resume" }, vec![], "ok");
                persist_hub_and_audit(store, &h);
            }
            handle.update(move |ui, _| {
                ui.broadcast_frozen = frozen;
                if !frozen {
                    ui.status_banner = Some("Yayın yeniden canlı.".into());
                }
            });
        }
        UiCommand::ToggleEnroll { open } => {
            let formatted = {
                let mut h = hub.lock().await;
                let code = if open {
                    Some(h.enroll.open().to_owned())
                } else {
                    h.enroll.close();
                    None
                };
                h.audit.record("app", if open { "enroll.open" } else { "enroll.close" }, vec![], "ok");
                persist_hub_and_audit(store, &h);
                match code {
                    Some(c) if c.len() == 6 => format!("{} {}", &c[..3], &c[3..]),
                    Some(c) => c,
                    None => "------".into(),
                }
            };
            handle.update(move |ui, _| {
                ui.enroll_open = open;
                ui.enroll_code = formatted;
            });
        }
        UiCommand::RotateEnrollCode => {
            let formatted = {
                let mut h = hub.lock().await;
                let c = h.enroll.open().to_owned();
                h.audit.record("app", "enroll.rotate", vec![], "ok");
                persist_hub_and_audit(store, &h);
                if c.len() == 6 { format!("{} {}", &c[..3], &c[3..]) } else { c }
            };
            handle.update(move |ui, _| {
                ui.enroll_open = true;
                ui.enroll_code = formatted;
            });
        }
        UiCommand::DecideMcpApproval { approval_id, approved } => {
            // Must go through the shared path so an approved MCP request is actually dispatched
            // (with its original parameters) instead of only being marked "approved".
            let shared = elab_server_core::rest::SharedHub::live(hub.clone(), sessions.clone(), store.clone());
            let _ = elab_server_core::rest::decide_approval(&shared, "app", &approval_id, approved).await;
        }
        UiCommand::SetSettings {
            unlock_on_disconnect,
            mcp_screenshot,
            broadcast_fps,
            broadcast_mode,
        } => {
            let fps = elab_server_core::broadcast::normalize_broadcast_fps(broadcast_fps);
            {
                let mut h = hub.lock().await;
                h.unlock_on_disconnect = unlock_on_disconnect;
                h.mcp_screenshot_enabled = mcp_screenshot;
                h.broadcast_fps = fps;
                h.broadcast_mode = broadcast_mode;
                h.audit.record(
                    "app",
                    "settings.update",
                    vec![],
                    format!(
                        "unlock_on_disconnect={unlock_on_disconnect} mcp_screenshot={mcp_screenshot} broadcast_fps={fps} broadcast_mode={}",
                        broadcast_mode.as_str()
                    ),
                );
                persist_hub_and_audit(store, &h);
            }
            if let Some(active) = sessions.lock().await.broadcast.as_ref()
                && let Some(sender) = active.sender.as_ref()
            {
                sender.set_mode(broadcast_mode);
                sender.set_fps(fps);
            }
            broadcast_client_config(hub, sessions).await;
        }
        UiCommand::SaveMcpSettings {
            enabled,
            bind,
            port,
            new_token,
            exec_enabled,
            screenshot_enabled,
        } => {
            if let Err(e) = elab_server_core::mcp_http::parse_mcp_addr(&bind, port) {
                handle.update(move |ui, _| {
                    ui.mcp_status = format!("Hata: {e}");
                    ui.status_banner = Some(e);
                });
                return;
            }
            if let Some(ref tok) = new_token {
                if let Err(e) = elab_server_core::mcp_http::validate_mcp_token(tok) {
                    handle.update(move |ui, _| ui.status_banner = Some(e.into()));
                    return;
                }
                if let Err(e) = store.save_mcp_token(tok) {
                    handle.update(move |ui, _| ui.status_banner = Some(format!("Token kaydedilemedi: {e}")));
                    return;
                }
            }
            let cur_token = {
                let mut h = hub.lock().await;
                h.mcp_enabled = enabled;
                h.mcp_bind = bind.clone();
                h.mcp_port = port;
                h.mcp_exec_enabled = exec_enabled;
                h.mcp_screenshot_enabled = screenshot_enabled;
                if let Some(tok) = new_token {
                    h.mcp_token = tok;
                }
                h.audit.record(
                    "app",
                    "mcp.settings",
                    vec![],
                    format!("enabled={enabled} addr={bind}:{port} exec={exec_enabled} shot={screenshot_enabled}"),
                );
                persist_hub_and_audit(store, &h);
                h.mcp_token.clone()
            };
            let shared_mcp =
                elab_server_core::rest::SharedHub::live(hub.clone(), sessions.clone(), store.clone());
            let mut slot = mcp_listener.lock().await;
            let mcp_status =
                elab_server_core::mcp_http::reconcile_mcp_listener(&mut slot, shared_mcp).await;
            drop(slot);
            handle.update(move |ui, _| {
                ui.mcp_enabled = enabled;
                ui.mcp_bind = bind.clone();
                ui.mcp_port = port;
                ui.mcp_exec_enabled = exec_enabled;
                ui.mcp_screenshot_enabled = screenshot_enabled;
                ui.mcp_token = cur_token.clone();
                ui.mcp_token_edit.text = cur_token;
                ui.mcp_status = mcp_status;
            });
        }
        UiCommand::RegenerateMcpToken => {
            let new_tok = elab_server_core::mcp_http::generate_mcp_token();
            if let Err(e) = store.save_mcp_token(&new_tok) {
                handle.update(move |ui, _| ui.status_banner = Some(format!("Token kaydedilemedi: {e}")));
                return;
            }
            {
                let mut h = hub.lock().await;
                h.mcp_token = new_tok.clone();
                h.audit.record("app", "mcp.token_rotated", vec![], "ok");
                persist_hub_and_audit(store, &h);
            }
            handle.update(move |ui, _| {
                ui.mcp_token = new_tok.clone();
                ui.mcp_token_edit.text = new_tok;
            });
        }
        UiCommand::ReleaseNotesSeen => {
            let mut h = hub.lock().await;
            h.notes_seen_version = env!("CARGO_PKG_VERSION").into();
            let _ = store.save_state(&h); // Not saved: the notes open once more.
        }
        UiCommand::SetEmergencyPassword { password } => {
            let shared = elab_server_core::rest::SharedHub::live(
                hub.clone(),
                sessions.clone(),
                store.clone(),
            );
            let (ok, banner) = match elab_server_core::rest::update_emergency_settings(
                &shared,
                "app",
                password,
                None,
            )
            .await
            {
                Ok(()) => (true, "Acil durum parolası güncellendi (yalnız Argon2id özeti istemcilere dağıtıldı).".into()),
                Err((_, msg)) => (false, format!("Acil durum parolası kaydedilemedi: {msg}")),
            };
            handle.update(move |ui, _| {
                if ok {
                    ui.emergency_configured = true;
                }
                ui.status_banner = Some(banner);
            });
        }
        UiCommand::StartClientUpdate => {
            let shared = elab_server_core::rest::SharedHub::live(
                hub.clone(),
                sessions.clone(),
                store.clone(),
            );
            let selector = TargetSelector { all: true, ..Default::default() };
            let banner = match elab_server_core::rest::start_client_update(&shared, "app", &selector, true, false)
                .await
            {
                Ok(val) => {
                    let ver = val["job"]["version"].as_str().unwrap_or("?");
                    let woken = val["woken"].as_u64().unwrap_or(0);
                    format!("İstemci güncellemesi v{ver} başlatıldı (WoL ile uyandırılan: {woken}).")
                }
                Err((_, msg)) => format!("İstemci güncellemesi reddedildi: {msg}"),
            };
            handle.update(move |ui, _| {
                ui.status_banner = Some(banner);
            });
        }
        UiCommand::CheckUpdates => {
            let r = elab_server_core::rest::updater_call(elab_update::ipc::UpdaterRequest::Check).await;
            apply_updater_reply(handle, r, true);
        }
        UiCommand::SetUpdateChannel { channel } => {
            let r = elab_server_core::rest::updater_call(elab_update::ipc::UpdaterRequest::SetChannel { channel }).await;
            if r.as_ref().is_ok_and(|r| r.ok) {
                let mut h = hub.lock().await;
                h.audit.record("app", "update.channel", vec![], channel.as_str().to_owned());
                persist_hub_and_audit(store, &h);
            }
            apply_updater_reply(handle, r, true);
        }
        UiCommand::RestartForUpdate => run_restart_for_update(handle, store, hub).await,
        UiCommand::CancelUpdateJob => {
            // Drop the `sessions` lock BEFORE acquiring `hub` to preserve the canonical
            // `hub -> sessions` lock order and avoid AB-BA async deadlocks.
            let job = sessions.lock().await.client_update.take();
            if let Some(job) = job {
                let mut h = hub.lock().await;
                h.audit.record(
                    "app",
                    "update.clients_cancel",
                    job.hosts.keys().cloned().collect(),
                    job.version().to_owned(),
                );
                persist_hub_and_audit(store, &h);
            }
        }
        UiCommand::RemoteStart { host_id, control, max_fps } => {
            match remote_start(hub, sessions, Some(store.as_ref()), &host_id, "app", control, max_fps).await {
                Ok(()) => {
                    crate::remote_viewer::open_or_update_viewer(
                        host_id.clone(),
                        control,
                        viewer_bridge.clone(),
                    );
                }
                Err(msg) => {
                    let banner = format!("{host_id} uzaktan oturum başlatılamadı: {msg}");
                    handle.update(move |ui, _| ui.status_banner = Some(banner));
                }
            }
        }
        UiCommand::RemoteStop { host_id } => {
            remote_stop(hub, sessions, Some(store.as_ref()), &host_id, "app").await;
            crate::remote_viewer::close_viewer(&host_id);
            // If this host was the active student-broadcast source, stop the broadcast too so
            // other students are not left frozen on the last frame.
            let stop_bcast_senders = {
                let mut h = hub.lock().await;
                let mut s = sessions.lock().await;
                let is_src = s
                    .broadcast
                    .as_ref()
                    .and_then(|b| b.source_host_id.as_deref())
                    == Some(host_id.as_str());
                if is_src {
                    let _ = stop_live_broadcast(&mut h, &mut s);
                    h.audit.record("app", "show_stop", vec![format!("from:{host_id}")], "ok");
                    persist_hub_and_audit(store, &h);
                    Some(s.senders.values().cloned().collect::<Vec<_>>())
                } else {
                    None
                }
            };
            if let Some(senders) = stop_bcast_senders {
                elab_server_core::transport::send_show_stop(senders).await;
                handle.update(|ui, _| {
                    ui.broadcast_active = false;
                    ui.broadcast_source_host = None;
                    ui.broadcast_targets.clear();
                });
            }
        }
        UiCommand::RemoteInput { host_id, event } => {
            let _ = remote_input(sessions, &host_id, event).await;
        }
        UiCommand::OpenLocalFolder { path } => {
            let handle = handle.clone();
            tokio::task::spawn_blocking(move || {
                if let Err(e) = file_manager::open_in_explorer(&path) {
                    handle.update(move |ui, _| ui.files_notice(false, e));
                }
            });
        }
        // The file window's work runs beside this loop: a big transfer or a slow PC must not hold
        // up the other commands.
        UiCommand::ListFolder { .. }
        | UiCommand::ChangeFiles { .. }
        | UiCommand::SendFiles { .. }
        | UiCommand::RetrySend
        | UiCommand::StopSend
        | UiCommand::FetchFiles { .. }
        | UiCommand::CollectFiles { .. } => {
            let shared = elab_server_core::rest::SharedHub::live(hub.clone(), sessions.clone(), store.clone());
            let handle = handle.clone();
            tokio::spawn(async move { run_file_command(handle, shared, cmd).await });
        }
    }
}

async fn run_file_command(handle: AppHandle<AppState>, shared: elab_server_core::rest::SharedHub, cmd: UiCommand) {
    use elab_server_core::{browse, rest};
    match cmd {
        UiCommand::ListFolder { host_id: None, path, token } => {
            let listing = tokio::task::spawn_blocking(move || file_manager::list_local(&path))
                .await
                .unwrap_or_else(|e| Err(e.to_string()));
            handle.update(move |ui, _| ui.folder_loaded(false, token, listing));
        }
        UiCommand::ListFolder { host_id: Some(host), path, token } => {
            let listing = browse::list_folder(&shared, &host, &path)
                .await
                .map(|l| file_manager::Listing { path: l.path, entries: l.entries, truncated: l.truncated });
            handle.update(move |ui, _| ui.folder_loaded(true, token, listing));
        }
        UiCommand::ChangeFiles { host_id, op } => {
            let result = browse::change(&shared, &host_id, op).await;
            handle.update(move |ui, _| ui.remote_changed(&host_id, result));
        }
        UiCommand::SendFiles { to, paths, policy, target_host_ids } => {
            let result = rest::send_files_from_ui(&shared, to, paths, policy, target_host_ids).await;
            handle.update(move |ui, _| ui.transfer_dispatched(result));
        }
        UiCommand::RetrySend => {
            let result = rest::retry_failed_send(&shared).await;
            handle.update(move |ui, _| ui.transfer_dispatched(result));
        }
        // The answer comes from the transfer itself.
        UiCommand::StopSend => rest::stop_send(&shared).await,
        UiCommand::FetchFiles { host_id, source_dir, names, out_dir } => {
            let result = rest::fetch_from_pc(&shared, host_id, source_dir, names, out_dir).await;
            handle.update(move |ui, _| ui.transfer_dispatched(result.map(|()| Vec::new())));
        }
        UiCommand::CollectFiles { from, out_dir, by_student_folder, save_warning, lock_after, target_host_ids } => {
            let selector = TargetSelector { ids: target_host_ids, ..Default::default() };
            let result = rest::collect_files_from_ui(
                &shared,
                from,
                out_dir,
                by_student_folder,
                save_warning,
                lock_after,
                &selector,
            )
            .await;
            handle.update(move |ui, _| ui.transfer_dispatched(result.map(|_| Vec::new())));
        }
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tray_icon_and_turkish_menu_are_valid() {
        let icon = build_tray_icon();
        let ids = |mode| -> Vec<String> {
            build_tray_menu(mode)
                .into_iter()
                .filter_map(|i| match i {
                    TrayItem::Action { id, .. } => Some(id),
                    _ => None,
                })
                .collect()
        };
        assert_eq!(ids(TrayMode::Idle), ["open", "quit"]);
        assert_eq!(ids(TrayMode::Live), ["open", "freeze", "quit"]);
        assert_eq!(ids(TrayMode::Frozen), ["open", "resume", "new_frame", "quit"]);
        let _ = icon;
    }

    #[test]
    fn host_to_pc_entry_maps_freeze_tamper_pro_and_live_status() {
        use elab_proto::messages::{CanaryStatus, FreezeSummary};

        let mut host = HostRecord::enrolled("PC-09", "PC-09", "01", "deadbeef");
        host.online = true;
        host.locked = true;
        host.service_ram_mb = 7.0;
        host.helper_ram_mb = 14.0;
        host.freeze = FreezeSummary {
            supported: true,
            uwf_enabled: true,
            current_enabled: false,
            next_enabled: false,
            authorized: false,
            canary: CanaryStatus::Fail,
            overlay_used_mb: 2048,
            overlay_max_mb: 8192,
            ..Default::default()
        };
        host.last_result = Some(elab_server_core::hub::LastCommandResult {
            request_id: "req-41".into(),
            action: "freeze_setup".into(),
            ok: false,
            message: "BitLocker açık".into(),
            at_unix: 1_700_000_000,
        });
        let entry = host_to_pc_entry(&host, None, None);
        assert_eq!(entry.status, PcStatus::Locked);
        assert_eq!(entry.freeze, FreezeStatus::TamperedAlarm);
        assert!(entry.alarm_note.is_some());
        assert_eq!(entry.ram_label, "7+14 MB");
        assert!((entry.overlay_gb - 2.0).abs() < 0.01);
        let lr = entry.last_result.as_ref().expect("last_result mapped");
        assert!(!lr.ok);
        assert_eq!(lr.action, "freeze_setup");
        assert_eq!(lr.message, "BitLocker açık");

        host.online = false;
        host.freeze.supported = true;
        host.freeze.uwf_enabled = false;
        let uwf_off_entry = host_to_pc_entry(&host, None, None);
        assert_eq!(uwf_off_entry.freeze, FreezeStatus::UwfDisabled);

        host.freeze.supported = false;
        let pro_entry = host_to_pc_entry(&host, None, None);
        assert_eq!(pro_entry.status, PcStatus::Offline);
        assert_eq!(pro_entry.freeze, FreezeStatus::UnsupportedPro);
        assert_eq!(pro_entry.ram_label, "—");
    }
}
