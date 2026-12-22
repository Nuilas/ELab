// SPDX-License-Identifier: GPL-3.0-or-later
//! Domain model for the ELab teacher console (wired with server-core & pki).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};

use elab_pki::generate_6_digit_code;
use elab_proto::messages::{FREEZE_SETUP_RERUN, PowerKind, UNDECIDED_VOLUMES_PREFIX};
use elab_proto::validate::validate_domain;
use elab_server_core::audit::AuditLog;
use elab_server_core::hub::LastCommandResult;
use elab_update::HostUpdateStatus;
use rune::TextEdit;

use crate::bridge::{FreezeAction, LiveBridge, UiCommand};
use crate::source_capture::{CaptureTarget, SourceKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Enroll,
    Freeze,
    Restrictions,
    Security,
    Maintenance,
    Audit,
}

impl SettingsTab {
    pub fn title(self) -> &'static str {
        match self {
            Self::General => "Genel",
            Self::Enroll => "Kayıt & Kaldırma",
            Self::Freeze => "Dondurma & O:",
            Self::Restrictions => "Kısıtlamalar",
            Self::Security => "Güvenlik",
            Self::Maintenance => "Güncelleme & Yedek",
            Self::Audit => "Denetim Kayıtları",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorLayout {
    Grid,
    List,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterKind {
    All,
    Online,
    Locked,
    Offline,
    Alarm,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileSubTab {
    Send,
    Collect,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CollectStatusSummary {
    pub job_id: String,
    pub out_dir: String,
    pub saved_count: usize,
    pub failed_count: usize,
    pub total_bytes: u64,
    pub recent_items: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PcStatus {
    Online,
    Locked,
    Offline,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FreezeStatus {
    Frozen,
    TamperedAlarm,
    ThawedByTeacher,
    UwfDisabled,
    UnsupportedPro,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteSessionSummary {
    pub host_id: String,
    pub control: bool,
    pub stalled: bool,
}

#[derive(Clone, Debug)]
pub struct UpdateHostItem {
    pub host_id: String,
    pub status: HostUpdateStatus,
    pub message: String,
    pub woken_by_wol: bool,
}

#[derive(Clone, Debug)]
pub struct UpdateJobSummary {
    pub version: String,
    pub package_kb: usize,
    pub hosts: Vec<UpdateHostItem>,
}

impl UpdateJobSummary {
    pub fn done_count(&self) -> usize {
        self.hosts.iter().filter(|h| h.status == HostUpdateStatus::Guncel).count()
    }

    pub fn failed_count(&self) -> usize {
        self.hosts
            .iter()
            .filter(|h| matches!(h.status, HostUpdateStatus::Hata | HostUpdateStatus::GeriAlindi | HostUpdateStatus::Ulasilamadi))
            .count()
    }

    pub fn is_finished(&self) -> bool {
        !self.hosts.is_empty() && (self.done_count() + self.failed_count()) >= self.hosts.len()
    }

    pub fn progress_ratio(&self) -> f32 {
        if self.hosts.is_empty() {
            0.0
        } else {
            (self.done_count() as f32 / self.hosts.len() as f32).clamp(0.0, 1.0)
        }
    }
}

#[derive(Clone, Debug)]
pub struct PcEntry {
    pub id: String,
    pub account: String,
    pub fg_app: String,
    pub app_hue: f32,
    pub os_label: String,
    pub status: PcStatus,
    pub freeze: FreezeStatus,
    pub alarm_note: Option<String>,
    pub overlay_gb: f32,
    pub folder_mb: u32,
    pub usb_blocked: bool,
    pub wan_blocked: bool,
    pub sites_blocked: bool,
    pub usb_event: Option<String>,
    pub ram_label: String,
    pub thumb: Option<rune::Image>,
    pub update_status: Option<HostUpdateStatus>,
    pub last_result: Option<LastCommandResult>,
    /// Installed ELab client version reported in the last `Hello` (`""` = unknown).
    pub app_version: String,
}

impl PcEntry {
    fn freeze_setup_message(&self) -> Option<&str> {
        self.last_result.as_ref().filter(|r| r.action == "freeze_setup").map(|r| r.message.as_str())
    }

    /// The PC asked for another `freeze setup` run (volumes to decide, or a restart in between).
    pub fn freeze_setup_unfinished(&self) -> bool {
        self.freeze_setup_message()
            .is_some_and(|m| m.contains(FREEZE_SETUP_RERUN) || m.contains(UNDECIDED_VOLUMES_PREFIX))
    }
}

/// Extra volumes named in a `freeze setup` refusal. The text comes from the client: only plain
/// drive letters other than `C:` are taken from it.
fn undecided_volumes(message: &str) -> Vec<String> {
    let Some((_, list)) = message.split_once(UNDECIDED_VOLUMES_PREFIX) else {
        return Vec::new();
    };
    let found: BTreeSet<String> = list
        .split(|c: char| c.is_whitespace() || matches!(c, '[' | ']' | '"' | ','))
        .filter(|t| matches!(t.as_bytes(), [l, b':'] if l.is_ascii_alphabetic()))
        .map(str::to_ascii_uppercase)
        .filter(|v| v != "C:")
        .collect();
    found.into_iter().collect()
}

/// `C: donuk, D: açık` for the audit log and the status banner.
pub fn describe_volumes(volumes: &BTreeMap<String, bool>) -> String {
    let parts: Vec<String> =
        volumes.iter().map(|(v, frozen)| format!("{v} {}", if *frozen { "donuk" } else { "açık" })).collect();
    parts.join(", ")
}

#[derive(Clone, Debug)]
pub struct MarqueeDrag {
    pub start: [f32; 2],
    pub current: [f32; 2],
    pub active: bool,
    pub additive: bool,
    pub base_selection: BTreeSet<String>,
}

impl MarqueeDrag {
    pub fn rect(&self) -> [f32; 4] {
        let x0 = self.start[0].min(self.current[0]);
        let y0 = self.start[1].min(self.current[1]);
        let x1 = self.start[0].max(self.current[0]);
        let y1 = self.start[1].max(self.current[1]);
        [x0, y0, (x1 - x0).max(0.0), (y1 - y0).max(0.0)]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PowerConfirmAction {
    Wake,
    Reboot,
    Shutdown,
}

#[derive(Clone, Debug)]
pub struct PendingPowerConfirm {
    pub action: PowerConfirmAction,
    pub targets: Vec<String>,
}

/// One monitor or window offered in the broadcast source picker.
#[derive(Clone)]
pub struct SourceChoice {
    pub target: CaptureTarget,
    pub title: String,
    pub subtitle: String,
    pub preview: Option<rune::Pixels>,
}

/// "Uygulamayı göster" / "Ekranı göster" picker.
pub struct SourcePicker {
    pub kind: SourceKind,
    pub loading: bool,
    pub items: Vec<SourceChoice>,
}

pub struct AppState {
    pub settings_open: bool,
    pub settings_tab: SettingsTab,
    pub settings_search: TextEdit,
    pub files_modal_open: bool,
    pub message_modal_open: bool,
    pub pending_power_confirm: Option<PendingPowerConfirm>,
    pub marquee: Option<MarqueeDrag>,
    /// Right-click context menu anchor for a student PC: `(host_id, [window_x, window_y])`.
    pub context_menu: Option<(String, [f32; 2])>,
    /// Anchor of the three-option broadcast menu under the ribbon button.
    pub broadcast_menu: Option<[f32; 2]>,
    pub source_picker: Option<SourcePicker>,
    pub monitor_layout: MonitorLayout,
    pub grid_cols: usize,
    pub filter: FilterKind,
    pub file_tab: FileSubTab,
    pub send_file_paths: Vec<String>,
    pub send_path_edit: rune::TextEdit,
    pub send_target_dir_edit: rune::TextEdit,
    pub collect_source_dir_edit: rune::TextEdit,
    pub collect_pattern_edit: rune::TextEdit,
    pub collect_out_dir_edit: rune::TextEdit,
    pub collect_by_student_folder: bool,
    pub collect_save_warning: bool,
    pub collect_lock_after: bool,
    pub collect_status: Option<CollectStatusSummary>,
    pub pcs: Vec<PcEntry>,
    /// Teacher's choice per PC for its extra internal volumes (`true` = frozen).
    pub freeze_volume_choices: BTreeMap<String, BTreeMap<String, bool>>,
    pub selected_id: String,
    pub selected_ids: BTreeSet<String>,
    pub blocked_sites: Vec<String>,
    pub sites_version: u64,
    pub new_site_edit: rune::TextEdit,
    pub message_edit: rune::TextEdit,
    pub enroll_open: bool,
    pub enroll_code: String,
    pub unlock_on_disconnect: bool,
    pub mcp_screenshot_enabled: bool,
    pub broadcast_fps: u32,
    pub broadcast_mode: elab_server_core::broadcast::BroadcastMode,
    pub emergency_configured: bool,
    pub emergency_pass_edit: rune::TextEdit,
    pub backup_path_edit: rune::TextEdit,
    pub backup_pass_edit: rune::TextEdit,
    pub mcp_pending_id: Option<String>,
    /// When the shown request appeared.
    pub mcp_pending_since: Option<std::time::Instant>,
    pub mcp_pending_approval: Option<String>,
    pub broadcast_active: bool,
    pub broadcast_targets: Vec<String>,
    pub broadcast_source_host: Option<String>,
    /// Chosen teacher monitor/window (`None` = primary screen or a student PC).
    pub broadcast_source_label: Option<String>,
    /// Students keep seeing one still picture while the teacher works on.
    pub broadcast_frozen: bool,
    pub remote_sessions: Vec<RemoteSessionSummary>,
    pub update_job: Option<UpdateJobSummary>,
    /// Last answer of the updater service (`None` until the first poll).
    pub updater: Option<elab_update::ipc::UpdaterStatus>,
    /// Why the updater service could not be reached (service missing / stopped).
    pub updater_error: Option<String>,
    /// Set while "Yeniden başlat" is running so the button cannot fire twice.
    pub restart_pending: bool,
    pub status_banner: Option<String>,
    pub dismissed_banners: BTreeSet<String>,
    pub dark_override: Option<bool>,
    pub server_rss_mb: u64,
    pub audit: AuditLog,
    pub bridge: Option<LiveBridge>,
}

impl AppState {
    /// Clean initial state for the live desktop application (`ELab.exe`).
    /// Never pre-populates fake demo PCs or fake tamper alarms on a fresh teacher install.
    pub fn live_initial() -> Self {
        Self {
            settings_open: false,
            settings_tab: SettingsTab::Restrictions,
            settings_search: TextEdit::new(""),
            files_modal_open: false,
            message_modal_open: false,
            pending_power_confirm: None,
            marquee: None,
            context_menu: None,
            broadcast_menu: None,
            source_picker: None,
            monitor_layout: MonitorLayout::Grid,
            grid_cols: 5,
            filter: FilterKind::Online,
            file_tab: FileSubTab::Send,
            send_file_paths: Vec::new(),
            send_path_edit: rune::TextEdit::default(),
            send_target_dir_edit: rune::TextEdit::new(r"Masaüstü\Sınav"),
            collect_source_dir_edit: rune::TextEdit::new(r"Masaüstü\Sınav"),
            collect_pattern_edit: rune::TextEdit::new("*.*"),
            collect_out_dir_edit: rune::TextEdit::default(),
            collect_by_student_folder: true,
            collect_save_warning: false,
            collect_lock_after: false,
            collect_status: None,
            pcs: Vec::new(),
            freeze_volume_choices: BTreeMap::new(),
            selected_id: String::new(),
            selected_ids: BTreeSet::new(),
            blocked_sites: Vec::new(),
            sites_version: 0,
            new_site_edit: rune::TextEdit::default(),
            message_edit: rune::TextEdit::default(),
            enroll_open: false,
            enroll_code: "------".into(),
            unlock_on_disconnect: true,
            mcp_screenshot_enabled: false,
            broadcast_fps: 30,
            broadcast_mode: elab_server_core::broadcast::BroadcastMode::Auto,
            emergency_configured: false,
            emergency_pass_edit: rune::TextEdit::default(),
            backup_path_edit: rune::TextEdit::default(),
            backup_pass_edit: rune::TextEdit::default(),
            mcp_pending_id: None,
            mcp_pending_since: None,
            mcp_pending_approval: None,
            broadcast_active: false,
            broadcast_targets: Vec::new(),
            broadcast_source_host: None,
            broadcast_source_label: None,
            broadcast_frozen: false,
            remote_sessions: Vec::new(),
            update_job: None,
            updater: None,
            updater_error: None,
            restart_pending: false,
            status_banner: None,
            dismissed_banners: BTreeSet::new(),
            dark_override: Some(false),
            server_rss_mb: 0,
            audit: AuditLog::default(),
            bridge: None,
        }
    }

    #[cfg(test)]
    pub fn sample_lab() -> Self {
        let apps = [
            ("Microsoft Word", 250.0),
            ("Microsoft Excel", 150.0),
            ("Google Chrome", 65.0),
            ("Microsoft Word", 250.0),
            ("Scratch", 45.0),
            ("Microsoft Excel", 150.0),
            ("Microsoft Word", 250.0),
            ("Paint", 300.0),
            ("Masaüstü", 220.0),
            ("Visual Studio Code", 235.0),
            ("Microsoft Excel", 150.0),
            ("Google Chrome", 65.0),
            ("Microsoft Word", 250.0),
            ("Microsoft Excel", 150.0),
            ("Microsoft Word", 250.0),
        ];

        let mut pcs = Vec::with_capacity(15);
        for (i, (app_name, hue)) in apps.iter().enumerate() {
            let n = i + 1;
            pcs.push(PcEntry {
                id: format!("PC-{n:02}"),
                account: format!("LAB5-OGRENCI{n:02}"),
                fg_app: (*app_name).into(),
                app_hue: *hue,
                os_label: if n == 12 {
                    "Win 10 Education 22H2".into()
                } else if n == 15 {
                    "Win 11 Pro 26H2".into()
                } else {
                    "Win 11 Education 26H2".into()
                },
                status: match n {
                    7 => PcStatus::Locked,
                    9 => PcStatus::Offline,
                    _ => PcStatus::Online,
                },
                freeze: match n {
                    4 | 13 => FreezeStatus::TamperedAlarm,
                    6 => FreezeStatus::ThawedByTeacher,
                    15 => FreezeStatus::UnsupportedPro,
                    _ => FreezeStatus::Frozen,
                },
                alarm_note: match n {
                    4 => Some("14:32'den beri · 2 açılış korumasız".into()),
                    13 => Some("09:15'ten beri · sonraki açılışta kapalı".into()),
                    _ => None,
                },
                overlay_gb: match n {
                    4 | 6 | 9 | 15 => 0.0,
                    10 => 5.9,
                    _ => 1.2 + (n as f32 % 1.4),
                },
                folder_mb: if n == 15 { 0 } else { 80 + (n as u32 * 22) % 340 },
                usb_blocked: true,
                wan_blocked: false,
                sites_blocked: true,
                usb_event: if n == 11 { Some("USB takıldı (engellendi) 10:42".into()) } else { None },
                ram_label: if n == 9 { "—".into() } else { "6+12 MB".into() },
                thumb: None,
                update_status: None,
                last_result: None,
                app_version: env!("CARGO_PKG_VERSION").into(),
            });
        }

        let mut audit = AuditLog::default();
        audit.record("app", "enroll.ok", vec!["PC-15".into()], "Kayıtlı (Pro)");
        audit.record("alarm", "freeze.disabled", vec!["PC-04".into(), "PC-13".into()], "İzinsiz kapatıldı");

        let initial_online_ids: BTreeSet<String> = pcs
            .iter()
            .filter(|p| p.status != PcStatus::Offline)
            .map(|p| p.id.clone())
            .collect();

        Self {
            settings_open: false,
            settings_tab: SettingsTab::Restrictions,
            settings_search: TextEdit::new(""),
            files_modal_open: false,
            message_modal_open: false,
            pending_power_confirm: None,
            marquee: None,
            context_menu: None,
            broadcast_menu: None,
            source_picker: None,
            monitor_layout: MonitorLayout::Grid,
            grid_cols: 5,
            filter: FilterKind::Online,
            file_tab: FileSubTab::Send,
            send_file_paths: Vec::new(),
            send_path_edit: rune::TextEdit::default(),
            send_target_dir_edit: rune::TextEdit::new(r"Masaüstü\Sınav"),
            collect_source_dir_edit: rune::TextEdit::new(r"Masaüstü\Sınav"),
            collect_pattern_edit: rune::TextEdit::new("*.*"),
            collect_out_dir_edit: rune::TextEdit::default(),
            collect_by_student_folder: true,
            collect_save_warning: false,
            collect_lock_after: false,
            collect_status: None,
            pcs,
            freeze_volume_choices: BTreeMap::new(),
            selected_id: "PC-04".into(),
            selected_ids: initial_online_ids,
            blocked_sites: vec![
                "youtube.com".into(),
                "www.youtube.com".into(),
                "instagram.com".into(),
                "poki.com".into(),
            ],
            sites_version: 7,
            new_site_edit: rune::TextEdit::default(),
            message_edit: rune::TextEdit::default(),
            enroll_open: true,
            enroll_code: "482 917".into(),
            unlock_on_disconnect: true,
            mcp_screenshot_enabled: false,
            broadcast_fps: 30,
            broadcast_mode: elab_server_core::broadcast::BroadcastMode::Auto,
            emergency_configured: false,
            emergency_pass_edit: rune::TextEdit::default(),
            backup_path_edit: rune::TextEdit::default(),
            backup_pass_edit: rune::TextEdit::default(),
            mcp_pending_id: None,
            mcp_pending_since: None,
            mcp_pending_approval: Some("mcp → freeze_set (on, reboot=true): PC-04, PC-13".into()),
            broadcast_active: false,
            broadcast_targets: Vec::new(),
            broadcast_source_host: None,
            broadcast_source_label: None,
            broadcast_frozen: false,
            remote_sessions: Vec::new(),
            update_job: None,
            updater: None,
            updater_error: None,
            restart_pending: false,
            status_banner: None,
            dismissed_banners: BTreeSet::new(),
            dark_override: Some(false),
            server_rss_mb: procwatch::memory_usage().footprint.unwrap_or(0) / (1024 * 1024),
            audit,
            bridge: None,
        }
    }

    pub fn alarm_ids(&self) -> Vec<&str> {
        self.pcs
            .iter()
            .filter(|p| p.freeze == FreezeStatus::TamperedAlarm)
            .map(|p| p.id.as_str())
            .collect()
    }

    pub fn close_settings(&mut self) {
        self.settings_open = false;
    }

    pub fn toggle_settings(&mut self) {
        self.settings_open = !self.settings_open;
        if self.settings_open {
            self.files_modal_open = false;
            self.marquee = None;
        }
    }

    pub fn open_settings_tab(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
        self.settings_open = true;
        self.files_modal_open = false;
        self.marquee = None;
    }

    pub fn close_files_modal(&mut self) {
        self.files_modal_open = false;
    }

    pub fn toggle_files_modal(&mut self) {
        self.files_modal_open = !self.files_modal_open;
        if self.files_modal_open {
            self.settings_open = false;
            self.marquee = None;
        }
    }

    pub fn open_files_tab(&mut self, tab: FileSubTab) {
        self.file_tab = tab;
        self.files_modal_open = true;
        self.settings_open = false;
        self.marquee = None;
    }

    pub fn open_message_modal(&mut self) {
        self.message_modal_open = true;
        self.marquee = None;
    }

    pub fn close_message_modal(&mut self) {
        self.message_modal_open = false;
    }

    pub fn dismiss_banner(&mut self, key: &str) {
        if key == "status-banner" {
            self.status_banner = None;
        } else {
            self.dismissed_banners.insert(key.to_owned());
        }
    }

    pub fn is_banner_dismissed(&self, key: &str) -> bool {
        self.dismissed_banners.contains(key)
    }

    pub fn selected_pc(&self) -> Option<&PcEntry> {
        self.pcs.iter().find(|p| p.id == self.selected_id)
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selected_ids.contains(id)
    }

    pub fn selected_count(&self) -> usize {
        self.selected_ids.len()
    }

    pub fn target_ids(&self) -> Vec<String> {
        self.selected_ids.iter().cloned().collect()
    }

    pub fn select_only_pc(&mut self, id: String) {
        self.selected_ids.clear();
        self.selected_ids.insert(id.clone());
        self.selected_id = id;
    }

    /// Karta veya liste satırına tıklandığında çoklu seçimi (`len > 1`) bozmadan odağı günceller.
    /// Seçim boşsa veya tek PC seçiliyse tıklanan PC'yi seçer (böylece tekli görünüm ile hedef
    /// asla birbirinden kopmaz).
    pub fn focus_or_select_pc(&mut self, id: String) {
        self.selected_id = id.clone();
        if self.selected_ids.len() <= 1 {
            self.selected_ids.clear();
            self.selected_ids.insert(id);
        }
    }

    pub fn toggle_select_pc(&mut self, id: String) {
        if !self.selected_ids.remove(&id) {
            self.selected_ids.insert(id.clone());
            self.selected_id = id;
        } else if self.selected_id == id {
            self.selected_id = self.selected_ids.iter().next().cloned().unwrap_or_default();
        }
    }

    pub fn select_all_filtered(&mut self) {
        let ids: Vec<String> = self.filtered_indices().into_iter().map(|i| self.pcs[i].id.clone()).collect();
        if let Some(first) = ids.first()
            && (self.selected_id.is_empty() || !ids.contains(&self.selected_id))
        {
            self.selected_id = first.clone();
        }
        self.selected_ids.extend(ids);
    }

    pub fn clear_selection(&mut self) {
        self.selected_ids.clear();
        self.selected_id.clear();
    }

    pub fn all_filtered_selected(&self) -> bool {
        let indices = self.filtered_indices();
        !indices.is_empty() && indices.iter().all(|&i| self.selected_ids.contains(&self.pcs[i].id))
    }

    pub fn toggle_lock_selected(&mut self) {
        let targets = self.target_ids();
        if targets.is_empty() {
            self.status_banner = Some("Önce kilitlemek istediğiniz PC'leri seçin.".into());
            return;
        }
        let any_online = self
            .pcs
            .iter()
            .any(|p| targets.contains(&p.id) && p.status == PcStatus::Online);
        let lock_action = any_online;
        let mut changed = Vec::new();
        for pc in &mut self.pcs {
            if !targets.contains(&pc.id) {
                continue;
            }
            if lock_action && pc.status == PcStatus::Online {
                pc.status = PcStatus::Locked;
                changed.push(pc.id.clone());
            } else if !lock_action && pc.status == PcStatus::Locked {
                pc.status = PcStatus::Online;
                changed.push(pc.id.clone());
            }
        }
        if changed.is_empty() {
            self.status_banner = Some("Seçili PC'ler kapalı — önce WoL ile açın.".into());
            return;
        }
        if let Some(b) = &self.bridge {
            for id in &changed {
                b.send(UiCommand::SetLock { host_id: id.clone(), locked: lock_action });
            }
        }
        let act = if lock_action { "lock" } else { "unlock" };
        let msg = if changed.len() == 1 {
            format!("{} {}.", changed[0], if lock_action { "kilitlendi" } else { "kilidi açıldı" })
        } else {
            format!(
                "{} PC {}: {}.",
                changed.len(),
                if lock_action { "kilitlendi" } else { "kilidi açıldı" },
                changed.join(", ")
            )
        };
        self.audit.record("app", act, changed, "ok");
        self.status_banner = Some(msg);
    }

    pub fn refreeze_all_alarms(&mut self) {
        let ids: Vec<String> = self
            .pcs
            .iter()
            .filter(|p| p.freeze == FreezeStatus::TamperedAlarm)
            .map(|p| p.id.clone())
            .collect();
        if ids.is_empty() {
            return;
        }
        let cnt = ids.len();
        if let Some(b) = &self.bridge {
            b.send(UiCommand::RefreezeAllAlarms);
            self.status_banner = Some(format!("{cnt} PC'ye yeniden dondurma komutu gönderildi."));
            return;
        }
        for pc in &mut self.pcs {
            if pc.freeze == FreezeStatus::TamperedAlarm {
                pc.freeze = FreezeStatus::Frozen;
                pc.alarm_note = None;
                pc.overlay_gb = 0.4;
            }
        }
        self.audit.record("app", "freeze.refreeze", ids, "ok");
        self.status_banner = Some(format!("{cnt} PC yeniden donduruldu (kanarya doğrulandı)."));
    }

    pub fn request_power_confirm(&mut self, action: PowerConfirmAction) {
        let targets = self.target_ids();
        let effective_targets = match action {
            PowerConfirmAction::Wake => {
                let offline: Vec<String> = self
                    .pcs
                    .iter()
                    .filter(|p| targets.contains(&p.id) && p.status == PcStatus::Offline)
                    .map(|p| p.id.clone())
                    .collect();
                if offline.is_empty() {
                    self.status_banner = Some(if targets.is_empty() {
                        "Önce uyandırmak istediğiniz kapalı PC'leri seçin.".into()
                    } else {
                        "Seçili PC'ler zaten açık.".into()
                    });
                    return;
                }
                offline
            }
            PowerConfirmAction::Reboot | PowerConfirmAction::Shutdown => {
                let online: Vec<String> = self
                    .pcs
                    .iter()
                    .filter(|p| targets.contains(&p.id) && p.status != PcStatus::Offline)
                    .map(|p| p.id.clone())
                    .collect();
                if online.is_empty() {
                    self.status_banner = Some(if targets.is_empty() {
                        "Önce hedef PC'leri seçin.".into()
                    } else {
                        "Seçili PC'ler çevrimdışı.".into()
                    });
                    return;
                }
                online
            }
        };
        self.pending_power_confirm = Some(PendingPowerConfirm {
            action,
            targets: effective_targets,
        });
    }

    pub fn cancel_power_confirm(&mut self) {
        self.pending_power_confirm = None;
    }

    pub fn execute_power_confirm(&mut self) {
        let Some(pending) = self.pending_power_confirm.take() else {
            return;
        };
        match pending.action {
            PowerConfirmAction::Wake => self.wake_hosts(pending.targets),
            PowerConfirmAction::Reboot => self.power_hosts(pending.targets, PowerKind::Reboot),
            PowerConfirmAction::Shutdown => self.power_hosts(pending.targets, PowerKind::Shutdown),
        }
    }

    fn wake_hosts(&mut self, woken: Vec<String>) {
        if woken.is_empty() {
            return;
        }
        if let Some(b) = &self.bridge {
            for id in &woken {
                b.send(UiCommand::WakeHost { host_id: id.clone() });
            }
            self.status_banner = Some(if woken.len() == 1 {
                format!("{} için Wake-on-LAN paketi gönderildi.", woken[0])
            } else {
                format!("{} PC için Wake-on-LAN paketi gönderildi: {}.", woken.len(), woken.join(", "))
            });
            return;
        }
        for pc in &mut self.pcs {
            if woken.contains(&pc.id) {
                pc.status = PcStatus::Online;
                pc.ram_label = "6+11 MB".into();
            }
        }
        let msg = if woken.len() == 1 {
            format!("{} Wake-on-LAN ile uyandırıldı.", woken[0])
        } else {
            format!("{} PC Wake-on-LAN ile uyandırıldı: {}.", woken.len(), woken.join(", "))
        };
        self.audit.record("app", "wake", woken, "ok");
        self.status_banner = Some(msg);
    }

    pub fn toggle_global_usb(&mut self) {
        if self.pcs.is_empty() {
            self.status_banner = Some("Önce en az bir öğrenci bilgisayarı kaydedin.".into());
            return;
        }
        let next = !self.pcs.iter().all(|p| p.usb_blocked);
        for p in &mut self.pcs {
            p.usb_blocked = next;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetGlobalUsb { blocked: next });
        }
        self.audit.record("app", if next { "usb.block" } else { "usb.unblock" }, vec!["all".into()], "ok");
        self.status_banner = Some(if next { "Tüm sınıfta USB depolama engellendi." } else { "Tüm sınıfta USB serbest bırakıldı." }.into());
    }

    pub fn toggle_global_wan(&mut self) {
        if self.pcs.is_empty() {
            self.status_banner = Some("Önce en az bir öğrenci bilgisayarı kaydedin.".into());
            return;
        }
        let next = !self.pcs.iter().all(|p| p.wan_blocked);
        for p in &mut self.pcs {
            p.wan_blocked = next;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetGlobalWan { blocked: next });
        }
        self.audit.record("app", if next { "internet.off" } else { "internet.on" }, vec!["all".into()], "ok");
        self.status_banner = Some(if next { "Dış internet (WAN) kapatıldı; yerel ağ açık." } else { "İnternet erişimi açıldı." }.into());
    }

    pub fn toggle_global_sites(&mut self) {
        if self.pcs.is_empty() {
            self.status_banner = Some("Önce en az bir öğrenci bilgisayarı kaydedin.".into());
            return;
        }
        let next = !self.pcs.iter().all(|p| p.sites_blocked);
        for p in &mut self.pcs {
            p.sites_blocked = next;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetGlobalSites { enabled: next });
        }
        self.audit.record("app", if next { "sites.on" } else { "sites.off" }, vec!["all".into()], "ok");
        self.status_banner = Some(if next { "hosts site engeli uygulandı." } else { "hosts site engeli kaldırıldı." }.into());
    }

    pub fn add_site(&mut self) {
        let raw = self.new_site_edit.text.trim().to_owned();
        if raw.is_empty() {
            return;
        }
        match validate_domain(&raw) {
            Ok(norm) => {
                if self.blocked_sites.contains(&norm) {
                    self.status_banner = Some(format!("{norm} zaten engelli listesinde."));
                    return;
                }
                self.blocked_sites.push(norm.clone());
                self.sites_version += 1;
                self.new_site_edit.text.clear();
                self.new_site_edit.anchor = 0;
                self.new_site_edit.focus = 0;
                if let Some(b) = &self.bridge {
                    b.send(UiCommand::ReplaceSites { domains: self.blocked_sites.clone() });
                }
                self.audit.record("app", "sites.add", vec![norm.clone()], format!("v{}", self.sites_version));
                self.status_banner = Some(format!("{norm} engelli sitelere eklendi (v{}).", self.sites_version));
            }
            Err(e) => {
                self.status_banner = Some(format!("Geçersiz alan adı: {e}"));
            }
        }
    }

    pub fn send_message(&mut self, all: bool) {
        let msg = self.message_edit.text.trim().to_owned();
        if msg.is_empty() {
            self.status_banner = Some("Gönderilecek mesaj metnini yazın.".into());
            return;
        }
        if all {
            if let Some(b) = &self.bridge {
                b.send(UiCommand::SendMessage {
                    target_host_id: None,
                    text: msg.clone(),
                    timeout_s: Some(30),
                });
            }
            self.audit.record("app", "message", vec!["all".into()], "ok");
            self.status_banner = Some(format!("Mesaj tüm sınıfa gönderildi: {msg}"));
        } else {
            let targets = self.target_ids();
            if targets.is_empty() {
                self.status_banner = Some("Mesaj göndermek için en az bir PC seçin.".into());
                return;
            }
            if let Some(b) = &self.bridge {
                for id in &targets {
                    b.send(UiCommand::SendMessage {
                        target_host_id: Some(id.clone()),
                        text: msg.clone(),
                        timeout_s: Some(30),
                    });
                }
            }
            let label = if targets.len() == 1 {
                targets[0].clone()
            } else {
                format!("{} PC", targets.len())
            };
            self.audit.record("app", "message", targets, "ok");
            self.status_banner = Some(format!("Mesaj gönderildi ({label}): {msg}"));
        }
        self.message_edit.text.clear();
        self.message_edit.anchor = 0;
        self.message_edit.focus = 0;
    }

    fn power_hosts(&mut self, targets: Vec<String>, kind: PowerKind) {
        if targets.is_empty() {
            return;
        }
        if let Some(b) = &self.bridge {
            for id in &targets {
                b.send(UiCommand::PowerHost { host_id: id.clone(), kind });
            }
        }
        let (act, tr) = match kind {
            PowerKind::Reboot => ("reboot", "yeniden başlatılıyor"),
            PowerKind::Shutdown => ("shutdown", "kapatılıyor"),
        };
        let msg = if targets.len() == 1 {
            format!("{} {tr}.", targets[0])
        } else {
            format!("{} PC {tr}: {}.", targets.len(), targets.join(", "))
        };
        self.audit.record("app", act, targets, "ok");
        self.status_banner = Some(msg);
    }

    pub fn save_emergency_password(&mut self) {
        let pw = std::mem::take(&mut self.emergency_pass_edit.text);
        self.emergency_pass_edit.anchor = 0;
        self.emergency_pass_edit.focus = 0;
        if pw.chars().count() < elab_pki::MIN_EMERGENCY_PASSWORD_LEN {
            self.status_banner = Some(format!(
                "Acil durum parolası en az {} karakter olmalı.",
                elab_pki::MIN_EMERGENCY_PASSWORD_LEN
            ));
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetEmergencyPassword { password: pw });
            self.status_banner = Some("Acil durum parolası Argon2id ile özetleniyor ve istemcilere dağıtılıyor...".into());
        } else {
            self.emergency_configured = true;
            self.status_banner = Some("Önizleme kipinde acil durum parolası işaretlendi.".into());
        }
    }

    /// Extra internal volumes of a PC that `freeze setup` needs a decision for, with the current
    /// choice. Frozen is the suggested answer (plan.md §13).
    pub fn freeze_extra_volumes(&self, host_id: &str) -> BTreeMap<String, bool> {
        let mut volumes: BTreeMap<String, bool> = self
            .pcs
            .iter()
            .find(|p| p.id == host_id)
            .and_then(PcEntry::freeze_setup_message)
            .map(undecided_volumes)
            .unwrap_or_default()
            .into_iter()
            .map(|v| (v, true))
            .collect();
        if let Some(chosen) = self.freeze_volume_choices.get(host_id) {
            volumes.extend(chosen.clone());
        }
        volumes
    }

    pub fn toggle_freeze_volume(&mut self, host_id: &str, volume: &str) {
        let mut volumes = self.freeze_extra_volumes(host_id);
        if let Some(frozen) = volumes.get_mut(volume) {
            *frozen = !*frozen;
        }
        self.freeze_volume_choices.insert(host_id.to_owned(), volumes);
    }

    pub fn freeze_setup_host(&mut self, host_id: String) {
        if self.pcs.iter().find(|p| p.id == host_id).is_some_and(|p| p.status == PcStatus::Offline) {
            self.status_banner = Some(format!("{host_id} çevrimdışı — komut gönderilemedi."));
            return;
        }
        // Kept for the second run after the restart, when the PC no longer names the volumes.
        let extras = self.freeze_extra_volumes(&host_id);
        if !extras.is_empty() {
            self.freeze_volume_choices.insert(host_id.clone(), extras.clone());
        }
        let mut volumes = extras;
        volumes.insert("C:".into(), true);
        if let Some(b) = &self.bridge {
            b.send(UiCommand::FreezeSetup { host_id: host_id.clone(), volumes: volumes.clone() });
        }
        let summary = describe_volumes(&volumes);
        self.audit.record("app", "freeze_setup", vec![host_id.clone()], summary.clone());
        self.status_banner = Some(format!(
            "{host_id}: UWF kurulumu başlatıldı ({summary}). Ek birim varsa Dondurma ekranında sorulur; yeniden başlatma gerekebilir."
        ));
    }

    pub fn freeze_host(&mut self, host_id: String, enabled: bool, reboot: bool) {
        if self.pcs.iter().find(|p| p.id == host_id).is_some_and(|p| p.status == PcStatus::Offline) {
            self.status_banner = Some(format!("{host_id} çevrimdışı — komut gönderilemedi."));
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::FreezeHost { host_id: host_id.clone(), enabled, reboot });
        }
        let act = if enabled { "freeze_on" } else { "freeze_off" };
        self.audit.record("app", act, vec![host_id.clone()], if reboot { "reboot" } else { "next-boot" });
        self.status_banner = Some(format!(
            "{host_id}: dondurma {} komutu gönderildi{}.",
            if enabled { "aç" } else { "kapat (bakım)" },
            if reboot { " (yeniden başlatılıyor)" } else { " (sonraki açılışta)" }
        ));
    }

    pub fn folder_clear(&mut self, host_id: String) {
        if self.pcs.iter().find(|p| p.id == host_id).is_some_and(|p| p.status == PcStatus::Offline) {
            self.status_banner = Some(format!("{host_id} çevrimdışı — komut gönderilemedi."));
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::FolderClear { host_id: host_id.clone() });
        }
        self.audit.record("app", "folder_clear", vec![host_id.clone()], "ok");
        self.status_banner = Some(format!("{host_id}: O: Ödevlerim klasörü temizleme komutu gönderildi."));
    }

    pub fn pick_send_files(&mut self) {
        if let Some(b) = &self.bridge {
            b.send(UiCommand::PickSendFiles);
        } else {
            self.status_banner = Some("Önizleme kipinde yerel dosya seçici açılmaz.".into());
        }
    }

    pub fn add_send_file_from_input(&mut self) {
        let raw = std::mem::take(&mut self.send_path_edit.text);
        self.send_path_edit.anchor = 0;
        self.send_path_edit.focus = 0;
        let mut added = 0usize;
        for part in raw.split([';', '\n', '\r']) {
            let p = part.trim().trim_matches('"');
            if !p.is_empty() && !self.send_file_paths.iter().any(|x| x.eq_ignore_ascii_case(p)) {
                self.send_file_paths.push(p.to_owned());
                added += 1;
            }
        }
        if added == 0 && !raw.trim().is_empty() {
            self.status_banner = Some("Dosya yolu zaten listede.".into());
        }
    }

    pub fn remove_send_file(&mut self, idx: usize) {
        if idx < self.send_file_paths.len() {
            self.send_file_paths.remove(idx);
        }
    }

    pub fn clear_send_files(&mut self) {
        self.send_file_paths.clear();
    }

    pub fn set_send_target_dir(&mut self, dir: &str) {
        self.send_target_dir_edit.text = dir.to_owned();
        self.send_target_dir_edit.anchor = 0;
        self.send_target_dir_edit.focus = 0;
    }

    pub fn set_collect_source_dir(&mut self, dir: &str) {
        self.collect_source_dir_edit.text = dir.to_owned();
        self.collect_source_dir_edit.anchor = 0;
        self.collect_source_dir_edit.focus = 0;
    }

    pub fn set_collect_pattern(&mut self, pat: &str) {
        self.collect_pattern_edit.text = pat.to_owned();
        self.collect_pattern_edit.anchor = 0;
        self.collect_pattern_edit.focus = 0;
    }

    pub fn send_files(&mut self, all_online: bool) {
        // Also absorb any path currently typed into the input box.
        if !self.send_path_edit.text.trim().is_empty() {
            self.add_send_file_from_input();
        }
        if self.send_file_paths.is_empty() {
            self.status_banner = Some("Göndermek için önce en az bir dosya seçin veya ekleyin.".into());
            return;
        }
        let to = self.send_target_dir_edit.text.trim().to_owned();
        if to.is_empty() {
            self.status_banner = Some("Öğrenci bilgisayarındaki hedef klasörü belirtin (ör. Masaüstü\\Sınav).".into());
            return;
        }
        let targets: Vec<String> = if all_online {
            self.pcs
                .iter()
                .filter(|p| p.status != PcStatus::Offline)
                .map(|p| p.id.clone())
                .collect()
        } else {
            let sel = self.target_ids();
            self.pcs
                .iter()
                .filter(|p| sel.contains(&p.id) && p.status != PcStatus::Offline)
                .map(|p| p.id.clone())
                .collect()
        };
        if targets.is_empty() {
            self.status_banner = Some("Dosya gönderilecek çevrimiçi PC bulunamadı.".into());
            return;
        }
        let count = self.send_file_paths.len();
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SendFiles {
                to: to.clone(),
                paths: self.send_file_paths.clone(),
                target_host_ids: targets.clone(),
            });
            self.status_banner = Some(format!("{count} dosya {} PC'ye ({to}) gönderiliyor...", targets.len()));
        } else {
            self.status_banner = Some(format!("Önizleme: {count} dosya {} PC'ye ({to}) gönderildi.", targets.len()));
        }
    }

    pub fn collect_files(&mut self, all_online: bool) {
        let from = self.collect_source_dir_edit.text.trim().to_owned();
        if from.is_empty() {
            self.status_banner = Some("Toplanacak öğrenci klasörünü belirtin (ör. Masaüstü\\Sınav).".into());
            return;
        }
        let pattern = {
            let p = self.collect_pattern_edit.text.trim();
            if p.is_empty() { "*.*".to_owned() } else { p.to_owned() }
        };
        let out_dir = {
            let d = self.collect_out_dir_edit.text.trim();
            if d.is_empty() { None } else { Some(d.to_owned()) }
        };
        let targets: Vec<String> = if all_online {
            self.pcs
                .iter()
                .filter(|p| p.status != PcStatus::Offline)
                .map(|p| p.id.clone())
                .collect()
        } else {
            let sel = self.target_ids();
            self.pcs
                .iter()
                .filter(|p| sel.contains(&p.id) && p.status != PcStatus::Offline)
                .map(|p| p.id.clone())
                .collect()
        };
        if targets.is_empty() {
            self.status_banner = Some("Dosya toplanacak çevrimiçi PC bulunamadı.".into());
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::CollectFiles {
                from: from.clone(),
                pattern,
                out_dir,
                by_student_folder: self.collect_by_student_folder,
                save_warning: self.collect_save_warning,
                lock_after: self.collect_lock_after,
                target_host_ids: targets.clone(),
            });
            self.status_banner = Some(format!("{} PC'den ({from}) dosya toplama başlatıldı...", targets.len()));
        } else {
            self.status_banner = Some(format!("Önizleme: {} PC'den ({from}) toplama başlatıldı.", targets.len()));
        }
    }

    pub fn issue_uninstall_code_selected(&mut self) {
        let id = self.selected_id.trim().to_owned();
        if id.is_empty() {
            self.status_banner = Some("Kaldırma kodu üretmek için önce bir PC seçin.".into());
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::IssueUninstallCode { host_id: id });
            self.status_banner = Some("10 dakikalık çevrimdışı kaldırma kodu üretiliyor...".into());
        } else {
            self.status_banner = Some("Önizleme kipinde canlı kaldırma kodu üretilmez.".into());
        }
    }

    pub fn export_backup(&mut self) {
        let path = self.backup_path_edit.text.trim().to_owned();
        let pw = std::mem::take(&mut self.backup_pass_edit.text);
        self.backup_pass_edit.anchor = 0;
        self.backup_pass_edit.focus = 0;
        if path.is_empty() {
            self.status_banner = Some("Yedek dosyasının .lkb tam yolunu girin.".into());
            return;
        }
        if pw.chars().count() < elab_pki::MIN_BACKUP_PASSWORD_LEN {
            self.status_banner = Some(format!(
                "Yedek parolası en az {} karakter olmalı.",
                elab_pki::MIN_BACKUP_PASSWORD_LEN
            ));
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::ExportBackup { path, password: pw });
            self.status_banner = Some("Şifreli .lkb yedeği oluşturuluyor...".into());
        } else {
            self.status_banner = Some("Önizleme kipinde yedek alınmaz.".into());
        }
    }

    pub fn import_backup(&mut self) {
        let path = self.backup_path_edit.text.trim().to_owned();
        let pw = std::mem::take(&mut self.backup_pass_edit.text);
        self.backup_pass_edit.anchor = 0;
        self.backup_pass_edit.focus = 0;
        if path.is_empty() || pw.is_empty() {
            self.status_banner = Some("Geri yükleme için .lkb dosya yolunu ve parolayı girin.".into());
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::ImportBackup { path, password: pw });
            self.status_banner = Some("Şifreli .lkb yedeği çözülüyor ve CA geri yükleniyor...".into());
        } else {
            self.status_banner = Some("Önizleme kipinde yedek geri yüklenmez.".into());
        }
    }

    pub fn remove_site(&mut self, idx: usize) {
        if idx < self.blocked_sites.len() {
            let removed = self.blocked_sites.remove(idx);
            self.sites_version += 1;
            if let Some(b) = &self.bridge {
                b.send(UiCommand::ReplaceSites { domains: self.blocked_sites.clone() });
            }
            self.audit.record("app", "sites.remove", vec![removed], format!("v{}", self.sites_version));
        }
    }

    pub fn regenerate_enroll_code(&mut self) {
        self.enroll_open = true;
        if let Some(b) = &self.bridge {
            // Live mode: let the server generate the authoritative SPAKE2 code and push it back
            // immediately so the UI never shows a fake local code that fails enrollment.
            b.send(UiCommand::RotateEnrollCode);
        } else {
            let raw = generate_6_digit_code();
            self.enroll_code = format!("{} {}", &raw[..3], &raw[3..]);
            self.audit.record("app", "enroll.rotate", vec![], "ok");
        }
    }

    pub fn toggle_enroll(&mut self) {
        self.enroll_open = !self.enroll_open;
        if let Some(b) = &self.bridge {
            b.send(UiCommand::ToggleEnroll { open: self.enroll_open });
        }
    }

    /// Stops the running broadcast, or starts one of the primary screen.
    pub fn toggle_broadcast(&mut self) {
        self.set_broadcast(!self.broadcast_active, None);
    }

    /// `Ctrl+Shift+F8`: freezes the running broadcast or continues it.
    pub fn toggle_broadcast_freeze(&mut self) {
        if let Some(b) = &self.bridge {
            b.send(UiCommand::FreezeBroadcast(FreezeAction::Toggle));
        }
    }

    pub fn open_broadcast_menu(&mut self, pos: [f32; 2]) {
        self.marquee = None;
        self.context_menu = None;
        self.broadcast_menu = Some(pos);
    }

    pub fn close_broadcast_menu(&mut self) {
        self.broadcast_menu = None;
    }

    /// "Yayınla": shares the primary screen right away.
    pub fn broadcast_primary(&mut self) {
        self.broadcast_menu = None;
        self.set_broadcast(true, None);
    }

    /// Asks the backend for the monitors or windows that can be shared.
    pub fn open_source_picker(&mut self, kind: SourceKind) {
        self.broadcast_menu = None;
        let Some(b) = &self.bridge else {
            self.status_banner = Some("Önizleme kipinde kaynak seçilemez.".into());
            return;
        };
        b.send(UiCommand::ListBroadcastSources { kind });
        self.marquee = None;
        self.source_picker = Some(SourcePicker { kind, loading: true, items: Vec::new() });
    }

    pub fn close_source_picker(&mut self) {
        self.source_picker = None;
    }

    /// The monitor picker stays hidden until it is known that there is something to choose.
    pub fn source_picker_visible(&self) -> bool {
        self.source_picker
            .as_ref()
            .is_some_and(|p| p.kind == SourceKind::Window || !p.loading)
    }

    /// Backend answer to [`Self::open_source_picker`]; ignored if the picker was closed meanwhile.
    pub fn sources_loaded(&mut self, kind: SourceKind, items: Vec<SourceChoice>) {
        let Some(p) = self.source_picker.as_mut().filter(|p| p.kind == kind && p.loading) else {
            return;
        };
        if kind == SourceKind::Monitor && items.len() <= 1 {
            // Nothing to choose: the only screen is the primary one.
            self.source_picker = None;
            self.set_broadcast(true, None);
            return;
        }
        p.items = items;
        p.loading = false;
    }

    pub fn broadcast_source(&mut self, target: CaptureTarget, label: String) {
        self.source_picker = None;
        self.set_broadcast(true, Some((target, label)));
    }

    fn set_broadcast(&mut self, active: bool, source: Option<(CaptureTarget, String)>) {
        self.broadcast_active = active;
        self.broadcast_source_host = None;
        self.broadcast_source_label = source.as_ref().map(|(_, label)| label.clone());
        self.broadcast_frozen = false;
        self.dismissed_banners.remove("broadcast-banner");
        let target_host_ids = if active {
            let all_online_selected = self
                .pcs
                .iter()
                .filter(|p| p.status != PcStatus::Offline)
                .all(|p| self.selected_ids.contains(&p.id));
            if !self.selected_ids.is_empty() && !all_online_selected {
                let ids: Vec<String> = self.selected_ids.iter().cloned().collect();
                self.broadcast_targets = ids.clone();
                Some(ids)
            } else {
                self.broadcast_targets.clear();
                None
            }
        } else {
            self.broadcast_targets.clear();
            None
        };
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetBroadcast {
                active,
                target_host_ids,
                source_host_id: None,
                capture: source,
            });
        }
    }

    pub fn open_context_menu(&mut self, host_id: String, pos: [f32; 2]) {
        self.marquee = None;
        self.context_menu = Some((host_id, pos));
    }

    pub fn close_context_menu(&mut self) {
        self.context_menu = None;
    }

    /// Starts broadcasting the given online student PC's screen to all other PCs,
    /// or stops the active broadcast if that exact student is already being broadcast.
    pub fn broadcast_student_host(&mut self, host_id: String) {
        self.context_menu = None;
        if self.broadcast_active && self.broadcast_source_host.as_deref() == Some(host_id.as_str()) {
            self.broadcast_active = false;
            self.broadcast_source_host = None;
            self.broadcast_targets.clear();
            if let Some(b) = &self.bridge {
                b.send(UiCommand::SetBroadcast {
                    active: false,
                    target_host_ids: None,
                    source_host_id: None,
                    capture: None,
                });
            }
            return;
        }
        if self.pcs.iter().find(|p| p.id == host_id).is_some_and(|p| p.status == PcStatus::Offline) {
            self.status_banner = Some(format!("{host_id} çevrimdışı — ekranı yayınlanamaz."));
            return;
        }
        self.broadcast_active = true;
        self.broadcast_source_host = Some(host_id.clone());
        self.broadcast_source_label = None;
        self.broadcast_frozen = false;
        self.broadcast_targets.clear();
        self.dismissed_banners.remove("broadcast-banner");
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetBroadcast {
                active: true,
                target_host_ids: None,
                source_host_id: Some(host_id),
                capture: None,
            });
        }
    }

    pub fn remote_session_for(&self, host_id: &str) -> Option<&RemoteSessionSummary> {
        self.remote_sessions.iter().find(|r| r.host_id == host_id)
    }

    pub fn start_remote_for(&mut self, host_id: &str, control: bool) {
        if host_id.trim().is_empty() {
            self.status_banner = Some("Önce bir PC seçin.".into());
            return;
        }
        self.dismissed_banners.remove(&format!("remote-banner-{host_id}"));
        if self.pcs.iter().find(|p| p.id == host_id).is_some_and(|p| p.status == PcStatus::Offline) {
            self.status_banner = Some(format!("{host_id} çevrimdışı — uzaktan izleme başlatılamaz."));
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::RemoteStart {
                host_id: host_id.to_owned(),
                control,
                max_fps: 20,
            });
            return;
        }
        // Preview / headless test mode state update
        if let Some(existing) = self.remote_sessions.iter_mut().find(|r| r.host_id == host_id) {
            existing.control = control;
        } else {
            if self.remote_sessions.len() >= elab_server_core::remote::MAX_REMOTE_SESSIONS {
                self.status_banner = Some(format!(
                    "Aynı anda en fazla {} PC izlenebilir.",
                    elab_server_core::remote::MAX_REMOTE_SESSIONS
                ));
                return;
            }
            self.remote_sessions.push(RemoteSessionSummary {
                host_id: host_id.to_owned(),
                control,
                stalled: false,
            });
        }
    }

    pub fn stop_remote_for(&mut self, host_id: &str) {
        self.remote_sessions.retain(|r| r.host_id != host_id);
        if let Some(b) = &self.bridge {
            b.send(UiCommand::RemoteStop { host_id: host_id.to_owned() });
        }
    }

    pub fn sync_settings_to_bridge(&self) {
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetSettings {
                unlock_on_disconnect: self.unlock_on_disconnect,
                mcp_screenshot: self.mcp_screenshot_enabled,
                broadcast_fps: self.broadcast_fps,
                broadcast_mode: self.broadcast_mode,
            });
        }
    }

    pub fn cancel_update_job(&mut self) {
        if self.update_job.take().is_some() {
            for pc in &mut self.pcs {
                pc.update_status = None;
            }
            if let Some(b) = &self.bridge {
                b.send(UiCommand::CancelUpdateJob);
            }
            self.audit.record("app", "update.cancel", vec![], "ok");
            self.status_banner = Some("Aktif güncelleme işi iptal edildi.".into());
        }
    }

    /// Retries/wakes every PC that is not on this ELab's client version. Normally not needed:
    /// PCs get the bundled client package automatically when they connect.
    pub fn start_client_update(&mut self) {
        if let Some(b) = &self.bridge {
            b.send(UiCommand::StartClientUpdate);
            self.status_banner = Some("Eski sürümdeki öğrenci PC'leri güncelleniyor (kapalı olanlar WoL ile uyandırılır)...".into());
        } else {
            self.status_banner = Some("Önizleme kipinde canlı güncelleme başlatılmaz.".into());
        }
    }

    pub fn check_updates_now(&mut self) {
        if let Some(b) = &self.bridge {
            if self.updater_error.is_none()
                && let Some(u) = &mut self.updater
                && matches!(u.state, elab_update::ipc::UpdaterState::Idle | elab_update::ipc::UpdaterState::Error)
            {
                u.state = elab_update::ipc::UpdaterState::Checking;
                u.last_error.clear();
            }
            b.send(UiCommand::CheckUpdates);
        }
    }

    pub fn set_update_channel(&mut self, channel: elab_update::github::Channel) {
        if self.updater.as_ref().is_some_and(|u| u.channel == channel) {
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetUpdateChannel { channel });
        }
    }

    /// Version that is downloaded, verified and waiting for the top-bar restart button.
    pub fn ready_update_version(&self) -> Option<&str> {
        let u = self.updater.as_ref()?;
        (u.state == elab_update::ipc::UpdaterState::Ready).then_some(u.ready_version.as_deref()?)
    }

    pub fn restart_for_update(&mut self) {
        if self.restart_pending || self.ready_update_version().is_none() {
            return;
        }
        if let Some(b) = &self.bridge {
            self.restart_pending = true;
            b.send(UiCommand::RestartForUpdate);
            self.status_banner = Some("Güncelleme kuruluyor; ELab birkaç saniye içinde yeni sürümle açılacak...".into());
        }
    }

    pub fn decide_mcp_approval(&mut self, approve: bool) {
        // The next request takes the same place: a click meant for the previous one must not
        // approve it unread.
        if approve && self.mcp_pending_since.is_some_and(|t| t.elapsed() < std::time::Duration::from_secs(1)) {
            return;
        }
        if self.mcp_pending_approval.take().is_some() {
            if let (Some(b), Some(id)) = (&self.bridge, self.mcp_pending_id.take()) {
                b.send(UiCommand::DecideMcpApproval { approval_id: id, approved: approve });
                self.status_banner = Some(if approve {
                    "MCP onay isteği onaylandı.".into()
                } else {
                    "MCP onay isteği reddedildi.".into()
                });
                return;
            }
            if approve {
                self.refreeze_all_alarms();
                self.audit.record("mcp", "approval.approved", vec!["PC-04".into(), "PC-13".into()], "ok");
            } else {
                self.audit.record("mcp", "approval.denied", vec!["PC-04".into(), "PC-13".into()], "exit_4");
                self.status_banner = Some("MCP onay isteği reddedildi (çıkış kodu 4).".into());
            }
        }
    }

    pub fn filtered_indices(&self) -> Vec<usize> {
        self.pcs
            .iter()
            .enumerate()
            .filter(|(_, p)| match self.filter {
                FilterKind::All => true,
                FilterKind::Online => p.status != PcStatus::Offline,
                FilterKind::Locked => p.status == PcStatus::Locked,
                FilterKind::Offline => p.status == PcStatus::Offline,
                FilterKind::Alarm => p.freeze == FreezeStatus::TamperedAlarm,
            })
            .map(|(i, _)| i)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn freeze_setup_asks_for_the_volumes_the_pc_named() {
        assert_eq!(
            undecided_volumes(&format!("{UNDECIDED_VOLUMES_PREFIX} [\"D:\", \"e:\", \"C:\", \"..\\x:\"]")),
            vec!["D:", "E:"]
        );
        assert!(undecided_volumes("BitLocker açık D:").is_empty());

        let mut st = AppState::sample_lab();
        let id = st.pcs[0].id.clone();
        st.pcs[0].last_result = Some(LastCommandResult {
            request_id: "r1".into(),
            action: "freeze_setup".into(),
            ok: false,
            message: format!("{UNDECIDED_VOLUMES_PREFIX} [\"D:\"]"),
            at_unix: 1,
        });
        assert!(st.pcs[0].freeze_setup_unfinished());
        assert_eq!(st.freeze_extra_volumes(&id), BTreeMap::from([("D:".to_owned(), true)]));
        st.toggle_freeze_volume(&id, "D:");
        st.freeze_setup_host(id.clone());
        // The answer of the first run no longer names the volumes; the choice must survive.
        st.pcs[0].last_result = None;
        assert_eq!(st.freeze_extra_volumes(&id), BTreeMap::from([("D:".to_owned(), false)]));
    }
}
