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
use crate::class::{MenuKind, RoomDrag, Tool};
use crate::source_capture::{CaptureTarget, SourceKind};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SettingsTab {
    General,
    Enroll,
    Freeze,
    Restrictions,
    Security,
    Mcp,
    Maintenance,
    Audit,
}

impl SettingsTab {
    pub fn title(self) -> &'static str {
        match self {
            Self::General => "Genel",
            Self::Enroll => "Bilgisayarlar",
            Self::Freeze => "Dondurma",
            Self::Restrictions => "Kısıtlamalar",
            Self::Security => "Güvenlik",
            Self::Mcp => "MCP",
            Self::Maintenance => "Güncelleme ve yedek",
            Self::Audit => "İşlem kayıtları",
        }
    }

    /// One line under the title of the page.
    pub fn about(self) -> &'static str {
        match self {
            Self::General => "Laboratuvarın adı, görünüm ve yayın",
            Self::Enroll => "Öğrenci bilgisayarı ekleme ve kaldırma",
            Self::Freeze => "Yeniden başlatınca eski hâline dönen bilgisayarlar",
            Self::Restrictions => "Öğrencilerin açamayacağı siteler",
            Self::Security => "Bağlantı yokken öğrenci bilgisayarını açan parola",
            Self::Mcp => "Yapay zekâ ajanlarının bağlantısı ve izinleri",
            Self::Maintenance => "Sürümler ve parolalı yedek",
            Self::Audit => "Son 50 işlem, en yenisi üstte; tamamı audit.log dosyasında",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MonitorLayout {
    /// Cards with the student screens.
    Screens,
    /// The cards where the PCs stand in the room.
    Room,
    List,
}

impl MonitorLayout {
    pub fn id(self) -> &'static str {
        match self {
            Self::Screens => "screens",
            Self::Room => "room",
            Self::List => "list",
        }
    }

    pub fn from_id(id: &str) -> Self {
        match id {
            "room" => Self::Room,
            "list" => Self::List,
            _ => Self::Screens,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FilterKind {
    All,
    Locked,
    Offline,
    /// Needs a look: tampered freeze, failed command or update.
    Problem,
}

/// Column the list is sorted by.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SortBy {
    Name,
    Doing,
    Status,
    Freeze,
}

/// The card that stays where it is while the size of the cards changes.
#[derive(Clone, Debug)]
pub struct SizeAnchor {
    /// Point of the page the teacher meant; `None` = its middle.
    pub at: Option<[f32; 2]>,
    pub host_id: String,
    /// Which part of the card lies at that point (0 = its top, 1 = its end).
    pub part: f32,
    pub used: std::time::Instant,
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
    /// Percent of the package sent while the transfer runs.
    pub sending_percent: Option<u8>,
    /// Whole minutes in the current state.
    pub minutes: i64,
}

impl UpdateHostItem {
    /// One line for the teacher: what is happening on this PC, or why it stopped.
    pub fn status_text(&self) -> String {
        let with_reason = |text: &str| {
            if self.message.is_empty() { text.to_owned() } else { format!("{text}: {}", self.message) }
        };
        match (self.status, self.sending_percent) {
            (HostUpdateStatus::Gonderildi, Some(p)) => format!("Paket gönderiliyor · %{p}"),
            (HostUpdateStatus::Gonderildi, None) if self.minutes > 0 => format!("Kuruluyor · {} dk", self.minutes),
            (HostUpdateStatus::Gonderildi, None) => "Kuruluyor".into(),
            (HostUpdateStatus::Bekliyor, _) if !self.message.is_empty() => with_reason("Yeniden bağlanması bekleniyor"),
            (HostUpdateStatus::Bekliyor, _) if self.woken_by_wol => "Uyandırıldı, bağlanması bekleniyor".into(),
            (HostUpdateStatus::Bekliyor, _) => "Bağlanması bekleniyor".into(),
            (HostUpdateStatus::Ulasilamadi, _) => "Ulaşılamadı; bağlanınca kendiliğinden güncellenir".into(),
            (HostUpdateStatus::GeriAlindi, _) => with_reason("Eski sürümde kaldı"),
            (HostUpdateStatus::Hata, _) => with_reason("Güncellenemedi"),
            (HostUpdateStatus::Guncel, _) => "Güncel".into(),
        }
    }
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
    /// Current Windows computer name reported by the client's `Hello`.
    pub hostname: String,
    /// The teacher's own name for this PC (`""` = none).
    pub alias: String,
    /// What the student typed as their name on this logon (`""` = nothing).
    pub student: String,
    pub account: String,
    pub fg_app: String,
    pub os_label: String,
    pub status: PcStatus,
    pub freeze: FreezeStatus,
    pub alarm_note: Option<String>,
    pub overlay_gb: f32,
    pub folder_mb: u32,
    pub usb_blocked: bool,
    pub wan_blocked: bool,
    pub sites_blocked: bool,
    pub ram_label: String,
    pub thumb: Option<rune::Image>,
    pub update_status: Option<HostUpdateStatus>,
    pub last_result: Option<LastCommandResult>,
    /// Installed ELab client version reported in the last `Hello` (`""` = unknown).
    pub app_version: String,
    pub last_seen_unix: i64,
    /// The teacher switched the sound off. It stays so after the PC was away.
    pub muted: bool,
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
    CloseApps,
    /// All PCs whose freeze was switched off without the teacher; they restart at once.
    Refreeze,
    /// Freeze and thaw restart the PC at once.
    Freeze,
    Thaw,
    /// Deletes the homework folder of the PC.
    ClearFolder,
    /// Removes the PC from the class; it has to be enrolled again.
    Forget,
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
    pub lab_name: String,
    /// The saved state has arrived: until then an empty class says nothing about the lab.
    pub loaded: bool,
    /// Saved with the server: look of the window, saved texts.
    pub prefs: elab_server_core::lesson::TeacherPrefs,
    /// Seat (column, row) of each PC in the room plan.
    pub layout: BTreeMap<String, (i32, i32)>,
    pub tool: Option<Tool>,
    pub menu: Option<(MenuKind, [f32; 2])>,
    /// The PC whose menu was opened while it was not one of the chosen: what the menu, or the
    /// small window opened from it, does is for this PC only.
    pub menu_pc: Option<String>,
    pub palette_open: bool,
    pub palette_edit: TextEdit,
    pub palette_index: usize,
    pub lock_edit: TextEdit,
    pub open_edit: TextEdit,
    /// Name typed for a PC or a quick item.
    pub name_edit: TextEdit,
    pub lab_edit: TextEdit,
    /// Name typed on the main screen of a new lab. Not `lab_edit`: of two fields on the screen that
    /// share one text, the one in the window on top would never get the focus.
    pub new_lab_edit: TextEdit,
    /// How long a message stays; `None` = until the student closes it.
    pub message_secs: Option<u32>,
    pub room_edit: bool,
    pub room_drag: Option<RoomDrag>,
    /// Failed commands the teacher has read (`request_id`).
    pub seen_results: BTreeSet<String>,
    /// `(PC, code, end of its 10 minutes)`.
    pub uninstall_code: Option<(String, String, std::time::Instant)>,
    pub pending_power_confirm: Option<PendingPowerConfirm>,
    pub marquee: Option<MarqueeDrag>,
    /// Wheel movement for the size of the cards that is not a whole step yet.
    pub wheel_rest: f32,
    pub size_anchor: Option<SizeAnchor>,
    /// Place of the knob while the size slider is being dragged.
    pub size_drag: Option<f32>,
    /// Width of the side menu when a drag of its edge began.
    pub menu_drag: Option<f32>,
    /// How far the cards are scrolled, and the farthest they can be.
    pub cards_scroll: std::rc::Rc<std::cell::Cell<[f32; 2]>>,
    /// Width and height the cards have, as the window was last drawn; for the keys.
    pub cards_area: std::rc::Rc<std::cell::Cell<[f32; 2]>>,
    pub source_picker: Option<SourcePicker>,
    pub release_notes: Option<crate::release_notes::ReleaseNotes>,
    pub filter: FilterKind,
    /// The PC shown large in place of the cards.
    pub zoom: Option<String>,
    /// Order of the list; `true` = from the end.
    pub sort: (SortBy, bool),
    pub files: crate::file_manager::FileManager,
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
    pub mcp_enabled: bool,
    pub mcp_bind: String,
    pub mcp_port: u16,
    pub mcp_bind_edit: TextEdit,
    pub mcp_port_edit: TextEdit,
    pub mcp_token: String,
    pub mcp_token_edit: TextEdit,
    pub mcp_token_visible: bool,
    pub mcp_status: String,
    pub mcp_screenshot_enabled: bool,
    pub mcp_exec_enabled: bool,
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
    pub broadcast_since: Option<std::time::Instant>,
    pub remote_sessions: Vec<RemoteSessionSummary>,
    pub update_job: Option<UpdateJobSummary>,
    /// Last answer of the updater service (`None` until the first poll).
    pub updater: Option<elab_update::ipc::UpdaterStatus>,
    /// Why the updater service could not be reached (service missing / stopped).
    pub updater_error: Option<String>,
    /// Set while "Yeniden başlat" is running so the button cannot fire twice.
    pub restart_pending: bool,
    /// Short answer to what the teacher just did; goes away by itself.
    pub status_banner: Option<String>,
    /// The last of these answers that reported success: only that one gets the green tick.
    pub banner_done: Option<String>,
    pub audit: AuditLog,
    pub bridge: Option<LiveBridge>,
}

impl AppState {
    /// Clean initial state for the live desktop application (`ELab.exe`).
    /// Never pre-populates fake demo PCs or fake tamper alarms on a fresh teacher install.
    pub fn live_initial() -> Self {
        Self {
            settings_open: false,
            settings_tab: SettingsTab::General,
            settings_search: TextEdit::new(""),
            files_modal_open: false,
            lab_name: elab_server_core::hub::DEFAULT_LAB_NAME.into(),
            loaded: false,
            prefs: Default::default(),
            layout: BTreeMap::new(),
            tool: None,
            menu: None,
            menu_pc: None,
            palette_open: false,
            palette_edit: TextEdit::default(),
            palette_index: 0,
            lock_edit: TextEdit::default(),
            open_edit: TextEdit::default(),
            name_edit: TextEdit::default(),
            lab_edit: TextEdit::default(),
            new_lab_edit: TextEdit::default(),
            message_secs: Some(30),
            room_edit: false,
            room_drag: None,
            seen_results: BTreeSet::new(),
            uninstall_code: None,
            pending_power_confirm: None,
            marquee: None,
            wheel_rest: 0.0,
            size_anchor: None,
            size_drag: None,
            menu_drag: None,
            cards_scroll: Default::default(),
            cards_area: Default::default(),
            source_picker: None,
            release_notes: None,
            filter: FilterKind::All,
            zoom: None,
            sort: (SortBy::Name, false),
            files: Default::default(),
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
            mcp_enabled: false,
            mcp_bind: "127.0.0.1".into(),
            mcp_port: 7081,
            mcp_bind_edit: {
                let mut e = TextEdit::default();
                e.text = "127.0.0.1".into();
                e
            },
            mcp_port_edit: {
                let mut e = TextEdit::default();
                e.text = "7081".into();
                e
            },
            mcp_token: String::new(),
            mcp_token_edit: TextEdit::default(),
            mcp_token_visible: false,
            mcp_status: "Kapalı".into(),
            mcp_screenshot_enabled: false,
            mcp_exec_enabled: false,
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
            broadcast_since: None,
            remote_sessions: Vec::new(),
            update_job: None,
            updater: None,
            updater_error: None,
            restart_pending: false,
            status_banner: None,
            banner_done: None,
            audit: AuditLog::default(),
            bridge: None,
        }
    }

    /// Made-up class for the tests and for looking at the window (`ELAB_DEMO=1`, debug builds).
    #[cfg(any(test, debug_assertions))]
    pub fn sample_lab() -> Self {
        let apps = [
            "Microsoft Word",
            "Microsoft Excel",
            "Google Chrome",
            "Microsoft Word",
            "Scratch",
            "Microsoft Excel",
            "Microsoft Word",
            "Paint",
            "Masaüstü",
            "Visual Studio Code",
            "Microsoft Excel",
            "Google Chrome",
            "Microsoft Word",
            "Microsoft Excel",
            "Microsoft Word",
        ];

        let mut pcs = Vec::with_capacity(15);
        for (i, app_name) in apps.into_iter().enumerate() {
            let n = i + 1;
            pcs.push(PcEntry {
                id: format!("PC-{n:02}"),
                hostname: format!("PC-{n:02}"),
                alias: String::new(),
                student: String::new(),
                account: format!("LAB5-OGRENCI{n:02}"),
                fg_app: app_name.into(),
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
                ram_label: if n == 9 { "—".into() } else { "6+12 MB".into() },
                thumb: None,
                update_status: None,
                last_result: None,
                app_version: env!("CARGO_PKG_VERSION").into(),
                last_seen_unix: chrono::Utc::now().timestamp() - if n == 9 { 3 * 86_400 } else { 0 },
                muted: false,
            });
        }

        let mut audit = AuditLog::default();
        audit.record("app", "enroll.ok", vec!["PC-15".into()], "Kayıtlı (Pro)");
        audit.record("alarm", "freeze.disabled", vec!["PC-04".into(), "PC-13".into()], "İzinsiz kapatıldı");

        let page = |title: &str, url: &str| elab_server_core::lesson::QuickItem {
            title: title.into(),
            target: elab_server_core::lesson::QuickTarget::Page(url.into()),
        };
        let program = |title: &str, name: &str| elab_server_core::lesson::QuickItem {
            title: title.into(),
            target: elab_server_core::lesson::QuickTarget::Program(name.into()),
        };
        Self {
            pcs,
            loaded: true,
            lab_edit: TextEdit::new("BT Lab 1"),
            prefs: elab_server_core::lesson::TeacherPrefs {
                quick: vec![page("EBA", "https://www.eba.gov.tr"), page("Scratch", "https://scratch.mit.edu"), program("Excel", "Excel")],
                lock_notes: vec!["Lütfen tahtaya bakın".into()],
                messages: vec!["Kaydedip çıkın".into(), "5 dakika kaldı".into()],
                lab_named: true,
                ..Default::default()
            },
            blocked_sites: ["youtube.com", "www.youtube.com", "instagram.com", "poki.com"].map(String::from).into(),
            sites_version: 7,
            enroll_open: true,
            enroll_code: "482 917".into(),
            mcp_pending_approval: Some("Dondurma (hemen yeniden başlatır): PC-04, PC-13".into()),
            mcp_pending_since: std::time::Instant::now().checked_sub(std::time::Duration::from_secs(2)),
            audit,
            ..Self::live_initial()
        }
    }

    /// Turns the sample into a new installation.
    #[cfg(any(test, debug_assertions))]
    pub fn forget_lab(&mut self) {
        self.pcs.clear();
        self.prefs = Default::default();
        self.lab_edit = TextEdit::default();
        self.enroll_open = false;
        self.mcp_pending_approval = None;
    }

    /// [`Self::sample_lab`] with a drawn screen on every card, to judge the window as it is in class.
    #[cfg(debug_assertions)]
    pub fn demo_lab() -> Self {
        let mut s = Self::sample_lab();
        let cache = rune::ImageCache::new(std::sync::Arc::new(|| {}));
        for pc in s.pcs.iter_mut().filter(|p| p.status != PcStatus::Offline) {
            pc.thumb = Some(cache.rgba(480, 270, demo_screen(&pc.fg_app)));
        }
        s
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
        if self.settings_open {
            self.settings_open = false;
        } else {
            self.open_settings_tab(SettingsTab::General);
        }
    }

    pub fn open_settings_tab(&mut self, tab: SettingsTab) {
        self.settings_tab = tab;
        // A search left over from last time could hide this page from the list.
        self.settings_search = TextEdit::new("");
        self.settings_open = true;
        self.files_modal_open = false;
        self.marquee = None;
    }

    pub fn close_files_modal(&mut self) {
        self.files_modal_open = false;
    }

    pub fn open_files_modal(&mut self) {
        self.files_modal_open = true;
        self.settings_open = false;
        self.marquee = None;
        self.files_opened();
    }

    pub fn view(&self) -> MonitorLayout {
        MonitorLayout::from_id(&self.prefs.view)
    }

    pub fn set_view(&mut self, view: MonitorLayout) {
        self.prefs.view = view.id().into();
        self.room_edit = false;
        self.room_drag = None;
        self.zoom = None;
        self.leave_page();
        self.save_prefs();
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selected_ids.contains(id)
    }

    pub fn select_only_pc(&mut self, id: String) {
        self.selected_ids.clear();
        self.selected_ids.insert(id.clone());
        self.selected_id = id;
    }

    pub fn toggle_select_pc(&mut self, id: String) {
        if !self.selected_ids.remove(&id) {
            self.selected_ids.insert(id.clone());
            self.selected_id = id;
        } else if self.selected_id == id {
            self.selected_id = self.selected_ids.iter().next().cloned().unwrap_or_default();
        }
    }

    /// Everybody who is on, among those shown; again: nobody.
    pub fn toggle_select_all(&mut self) {
        self.zoom = None;
        let before = self.selected_ids.clone();
        self.select_all_filtered();
        if self.selected_ids == before {
            self.clear_selection();
        }
    }

    pub fn select_all_filtered(&mut self) {
        let shown = self.filtered_indices().into_iter().map(|i| &self.pcs[i]);
        let ids: Vec<String> = shown.filter(|p| p.is_on()).map(|p| p.id.clone()).collect();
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
            self.done(format!("{cnt} bilgisayara yeniden dondurma komutu gönderildi."));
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
        self.done(format!("{cnt} bilgisayar yeniden donduruldu."));
    }

    pub fn request_power_confirm(&mut self, action: PowerConfirmAction) {
        self.menu = None;
        let targets = self.target_ids();
        let effective_targets = match action {
            // Never the whole class by mistake.
            PowerConfirmAction::Forget => self.chosen_ids().unwrap_or_default(),
            // Asked for one PC of the freeze page, see `ask_for_pc`.
            PowerConfirmAction::Freeze | PowerConfirmAction::Thaw | PowerConfirmAction::ClearFolder => return,
            PowerConfirmAction::Refreeze => self.alarm_ids().into_iter().map(str::to_owned).collect(),
            PowerConfirmAction::Wake => {
                let offline: Vec<String> = self
                    .pcs
                    .iter()
                    .filter(|p| targets.contains(&p.id) && p.status == PcStatus::Offline)
                    .map(|p| p.id.clone())
                    .collect();
                if offline.is_empty() {
                    self.status_banner = Some(if targets.is_empty() {
                        "Kayıtlı bilgisayar yok.".into()
                    } else {
                        "Bilgisayarlar zaten açık.".into()
                    });
                    return;
                }
                offline
            }
            PowerConfirmAction::Reboot | PowerConfirmAction::Shutdown | PowerConfirmAction::CloseApps => {
                let online: Vec<String> = self
                    .pcs
                    .iter()
                    .filter(|p| targets.contains(&p.id) && p.status != PcStatus::Offline)
                    .map(|p| p.id.clone())
                    .collect();
                if online.is_empty() {
                    self.status_banner = Some(if self.chosen_ids().is_none() {
                        "Açık bilgisayar yok.".into()
                    } else {
                        "Seçili bilgisayarlar kapalı.".into()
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

    /// The same question for one PC, whatever is chosen on the main screen.
    pub fn ask_for_pc(&mut self, action: PowerConfirmAction, host_id: String) {
        if self.pcs.iter().any(|p| p.id == host_id && p.status == PcStatus::Offline) {
            self.status_banner = Some(format!("{} kapalı; komut gönderilmedi.", self.name_of(&host_id)));
            return;
        }
        self.pending_power_confirm = Some(PendingPowerConfirm { action, targets: vec![host_id] });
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
            PowerConfirmAction::CloseApps => self.close_apps(pending.targets),
            PowerConfirmAction::Refreeze => self.refreeze_all_alarms(),
            PowerConfirmAction::Freeze => pending.targets.into_iter().for_each(|id| self.freeze_host(id, true, true)),
            PowerConfirmAction::Thaw => pending.targets.into_iter().for_each(|id| self.freeze_host(id, false, true)),
            PowerConfirmAction::ClearFolder => pending.targets.into_iter().for_each(|id| self.folder_clear(id)),
            PowerConfirmAction::Forget => self.forget_hosts(pending.targets),
        }
    }

    fn forget_hosts(&mut self, ids: Vec<String>) {
        self.pcs.retain(|p| !ids.contains(&p.id));
        self.clear_selection();
        self.done(format!("{} bilgisayarın kaydı silindi.", ids.len()));
        match &self.bridge {
            Some(b) => b.send(UiCommand::ForgetHosts { host_ids: ids }),
            None => {
                self.audit.record("app", "revoke", ids, "ok");
            }
        }
    }

    fn wake_hosts(&mut self, woken: Vec<String>) {
        if woken.is_empty() {
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::WakeHosts { host_ids: woken.clone() });
            self.done(format!("{} açılıyor. Bir iki dakika sürebilir.", self.who(&woken)));
            return;
        }
        for pc in &mut self.pcs {
            if woken.contains(&pc.id) {
                pc.status = PcStatus::Online;
                pc.ram_label = "6+11 MB".into();
            }
        }
        self.done(format!("{} açıldı.", self.who(&woken)));
        self.audit.record("app", "wake", woken, "ok");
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

    fn power_hosts(&mut self, targets: Vec<String>, kind: PowerKind) {
        if targets.is_empty() {
            return;
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::PowerHosts { host_ids: targets.clone(), kind });
        }
        let (act, tr) = match kind {
            PowerKind::Reboot => ("reboot", "yeniden başlatılıyor"),
            PowerKind::Shutdown => ("shutdown", "kapatılıyor"),
        };
        let msg = format!("{} {tr}.", self.who(&targets));
        self.audit.record("app", act, targets, "ok");
        self.done(msg);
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
            "{}: {} komutu gönderildi; {}.",
            self.name_of(&host_id),
            if enabled { "dondurma" } else { "çözme" },
            if reboot { "bilgisayar yeniden başlıyor" } else { "sonraki açılışta geçerli olur" }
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
        self.status_banner = Some(format!("{}: ödev klasörünü temizleme komutu gönderildi.", self.name_of(&host_id)));
    }

    pub fn issue_uninstall_code(&mut self, id: String) {
        match &self.bridge {
            Some(b) => b.send(UiCommand::IssueUninstallCode { host_id: id }),
            None => self.status_banner = Some("Önizleme kipinde kaldırma kodu üretilmez.".into()),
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

    /// "Yayınla": shares the primary screen right away.
    pub fn broadcast_primary(&mut self) {
        self.menu = None;
        self.set_broadcast(true, None);
    }

    /// Asks the backend for the monitors or windows that can be shared.
    pub fn open_source_picker(&mut self, kind: SourceKind) {
        self.menu = None;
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
        self.broadcast_since = active.then(std::time::Instant::now);
        self.broadcast_source_host = None;
        self.broadcast_source_label = source.as_ref().map(|(_, label)| label.clone());
        self.broadcast_frozen = false;
        let target_host_ids = if active {
            // The teacher's screen is for everybody, also while one PC is shown large.
            let chosen = self.chosen_ids().filter(|_| self.zoom.is_none());
            let some = chosen.filter(|ids| self.pcs.iter().any(|p| p.is_on() && !ids.contains(&p.id)));
            self.broadcast_targets = some.clone().unwrap_or_default();
            some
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

    /// Starts broadcasting the given online student PC's screen to all other PCs,
    /// or stops the active broadcast if that exact student is already being broadcast.
    pub fn broadcast_student_host(&mut self, host_id: String) {
        self.menu = None;
        if self.broadcast_active && self.broadcast_source_host.as_deref() == Some(host_id.as_str()) {
            self.broadcast_active = false;
            self.broadcast_since = None;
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
        self.broadcast_since = Some(std::time::Instant::now());
        self.broadcast_source_host = Some(host_id.clone());
        self.broadcast_source_label = None;
        self.broadcast_frozen = false;
        self.broadcast_targets.clear();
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
        self.menu = None;
        if host_id.trim().is_empty() {
            self.status_banner = Some("Önce bir PC seçin.".into());
            return;
        }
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

    pub fn save_mcp_settings(&mut self) {
        let bind = self.mcp_bind_edit.text.trim().to_owned();
        let port: u16 = match self.mcp_port_edit.text.trim().parse::<u16>() {
            Ok(p) if p > 0 => p,
            _ => {
                self.status_banner = Some("MCP portu 1–65535 arasında geçerli bir sayı olmalı.".into());
                return;
            }
        };
        if let Err(e) = elab_server_core::mcp_http::parse_mcp_addr(&bind, port) {
            self.status_banner = Some(e);
            return;
        }
        let token_raw = self.mcp_token_edit.text.trim().to_owned();
        let new_token = if token_raw.is_empty() {
            None
        } else {
            if let Err(e) = elab_server_core::mcp_http::validate_mcp_token(&token_raw) {
                self.status_banner = Some(e.into());
                return;
            }
            Some(token_raw)
        };
        self.mcp_bind = bind.clone();
        self.mcp_port = port;
        if let Some(ref t) = new_token {
            self.mcp_token = t.clone();
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SaveMcpSettings {
                enabled: self.mcp_enabled,
                bind,
                port,
                new_token,
                exec_enabled: self.mcp_exec_enabled,
                screenshot_enabled: self.mcp_screenshot_enabled,
            });
        } else {
            self.mcp_status = if self.mcp_enabled {
                format!("Önizleme: {}:{}/mcp", self.mcp_bind, self.mcp_port)
            } else {
                "Kapalı".into()
            };
        }
        self.status_banner = Some("MCP ayarları kaydedildi.".into());
    }

    pub fn toggle_mcp_enabled(&mut self) {
        self.mcp_enabled = !self.mcp_enabled;
        self.save_mcp_settings();
    }

    pub fn toggle_mcp_exec_enabled(&mut self) {
        self.mcp_exec_enabled = !self.mcp_exec_enabled;
        self.save_mcp_settings();
    }

    pub fn regenerate_mcp_token(&mut self) {
        if let Some(b) = &self.bridge {
            b.send(UiCommand::RegenerateMcpToken);
        } else {
            let t = "preview-token-0123456789abcdef0123456789".to_owned();
            self.mcp_token = t.clone();
            self.mcp_token_edit.text = t;
        }
        self.status_banner = Some("MCP şifresi/token yenilendi.".into());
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
            self.status_banner = Some("Öğrenci PC'leri bu sürüme geçiriliyor (kapalı olanlar WoL ile uyandırılır)...".into());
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
        let Some(version) = self.ready_update_version().filter(|_| !self.restart_pending).map(str::to_owned) else {
            return;
        };
        if let Some(b) = &self.bridge {
            self.restart_pending = true;
            b.send(UiCommand::RestartForUpdate);
            self.status_banner = Some(format!("ELab {version} kuruluyor; birkaç saniye içinde bu sürümle açılacak..."));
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
                if approve {
                    self.done("Yapay zekâ isteği onaylandı.");
                } else {
                    self.status_banner = Some("Yapay zekâ isteği reddedildi.".into());
                }
                return;
            }
            if approve {
                self.refreeze_all_alarms();
                self.audit.record("mcp", "approval.approved", vec!["PC-04".into(), "PC-13".into()], "ok");
            } else {
                self.audit.record("mcp", "approval.denied", vec!["PC-04".into(), "PC-13".into()], "exit_4");
                self.status_banner = Some("Yapay zekâ isteği reddedildi.".into());
            }
        }
    }

    fn passes(&self, filter: FilterKind, p: &PcEntry) -> bool {
        match filter {
            FilterKind::All => true,
            FilterKind::Locked => p.status == PcStatus::Locked,
            FilterKind::Offline => p.status == PcStatus::Offline,
            FilterKind::Problem => self.problem_of(p).is_some(),
        }
    }

    pub fn count_of(&self, filter: FilterKind) -> usize {
        self.pcs.iter().filter(|p| self.passes(filter, p)).count()
    }

    /// The chosen filter, as long as any PC passes it; then the whole class again.
    pub fn shown_filter(&self) -> FilterKind {
        if self.count_of(self.filter) > 0 { self.filter } else { FilterKind::All }
    }

    /// PCs that pass the filter, in the order they are shown.
    pub fn filtered_indices(&self) -> Vec<usize> {
        let filter = self.shown_filter();
        let mut shown: Vec<usize> = (0..self.pcs.len()).filter(|&i| self.passes(filter, &self.pcs[i])).collect();
        if self.view() != MonitorLayout::List {
            return shown;
        }
        // Equal ones stay in the order of their names.
        let (by, turned) = self.sort;
        let rank = |p: &PcEntry| match by {
            SortBy::Name | SortBy::Doing => 0,
            SortBy::Status if self.problem_of(p).is_some() => 0,
            SortBy::Status => match p.status {
                PcStatus::Locked => 1,
                PcStatus::Online => 2,
                PcStatus::Offline => 3,
            },
            SortBy::Freeze => match p.freeze {
                FreezeStatus::TamperedAlarm => 0,
                FreezeStatus::ThawedByTeacher => 1,
                FreezeStatus::UwfDisabled | FreezeStatus::UnsupportedPro => 2,
                FreezeStatus::Frozen => 3,
            },
        };
        let order = |&a: &usize, &b: &usize| {
            let (a, b) = (&self.pcs[a], &self.pcs[b]);
            let by = match by {
                SortBy::Doing => crate::class::fold(&a.fg_app).cmp(&crate::class::fold(&b.fg_app)),
                _ => rank(a).cmp(&rank(b)),
            };
            if turned { by.reverse() } else { by }
        };
        match by {
            SortBy::Name if turned => shown.reverse(),
            SortBy::Name => {}
            // What a PC that is off last did says nothing: those come last either way.
            SortBy::Doing => shown.sort_by(|a, b| {
                let off = |i: &usize| !self.pcs[*i].is_on();
                off(a).cmp(&off(b)).then_with(|| order(a, b))
            }),
            SortBy::Status | SortBy::Freeze => shown.sort_by(order),
        }
        shown
    }
}

/// A rough drawing of a program on a 480×270 screen.
#[cfg(debug_assertions)]
fn demo_screen(app: &str) -> Vec<u8> {
    const W: usize = 480;
    const H: usize = 270;
    let mut px = vec![255u8; W * H * 4];
    let mut fill = |x: usize, y: usize, w: usize, h: usize, rgb: u32| {
        for row in y..(y + h).min(H) {
            for col in x..(x + w).min(W) {
                let at = (row * W + col) * 4;
                px[at..at + 3].copy_from_slice(&rgb.to_be_bytes()[1..]);
            }
        }
    };
    match app {
        "Microsoft Word" => {
            fill(0, 0, W, H, 0xE6E6E6);
            fill(0, 0, W, 14, 0x2B579A);
            fill(0, 14, W, 30, 0xF3F3F3);
            fill(120, 54, 240, 216, 0xFFFFFF);
            fill(145, 70, 120, 8, 0x333333);
            for line in 0..14 {
                fill(145, 90 + line * 12, if line % 5 == 4 { 110 } else { 190 }, 4, 0x9A9A9A);
            }
        }
        "Microsoft Excel" => {
            fill(0, 0, W, 14, 0x217346);
            fill(0, 14, W, 30, 0xF3F3F3);
            for row in 0..19 {
                fill(0, 44 + row * 12, W, 1, 0xD4D4D4);
            }
            for col in 0..11 {
                fill(col * 48, 44, 1, H, 0xD4D4D4);
            }
            fill(48, 56, 144, 12, 0xC6E0B4);
            for row in 0..9 {
                fill(54, 72 + row * 12, 30, 4, 0x555555);
                fill(104, 72 + row * 12, 22, 4, 0x555555);
            }
            for (bar, tall) in [60, 95, 40, 110, 75].into_iter().enumerate() {
                fill(270 + bar * 32, 220 - tall, 20, tall, 0x4472C4);
            }
        }
        "Google Chrome" => {
            fill(0, 0, W, 16, 0xDEE1E6);
            fill(8, 4, 90, 12, 0xFFFFFF);
            fill(90, 20, 300, 10, 0xF1F3F4);
            fill(0, 34, W, 80, 0x1A73E8);
            fill(30, 56, 170, 10, 0xFFFFFF);
            fill(30, 76, 120, 6, 0xC6DAFC);
            for card in 0..4 {
                fill(30 + card * 108, 130, 96, 64, [0xFBBC04, 0x34A853, 0xEA4335, 0x4285F4][card]);
                fill(30 + card * 108, 202, 80, 5, 0x777777);
                fill(30 + card * 108, 213, 56, 4, 0xAAAAAA);
            }
        }
        "Scratch" => {
            fill(0, 0, W, 18, 0x855CD6);
            fill(0, 18, 80, H, 0xF9F9F9);
            fill(300, 24, 174, 130, 0xCDE8FF);
            fill(370, 90, 34, 40, 0xFFAB19);
            for (n, color) in [0xFFBF00, 0x4C97FF, 0x4C97FF, 0xFFAB19, 0x9966FF, 0xCF63CF].into_iter().enumerate() {
                fill(8, 30 + n * 30, 60, 16, color);
                fill(110 + (n / 3) * 12, 50 + n * 22, 120, 20, color);
            }
        }
        "Paint" => {
            fill(0, 0, W, 40, 0xF5F6F7);
            fill(0, 40, W, 150, 0xBFE3FF);
            fill(0, 180, W, 90, 0x7CC36A);
            fill(150, 120, 110, 80, 0xE07A5F);
            fill(190, 155, 28, 45, 0x6B3F2A);
            fill(380, 60, 40, 40, 0xFFD43B);
        }
        _ => {
            fill(0, 0, W, H, 0x1E1E1E);
            fill(0, 0, W, 14, 0x323233);
            fill(0, 14, 90, H, 0x252526);
            for line in 0..18 {
                let color = [0x569CD6, 0xCE9178, 0x9CDCFE, 0x6A9955][line % 4];
                fill(110 + (line % 3) * 16, 28 + line * 13, 60 + (line * 37) % 150, 5, color);
            }
        }
    }
    px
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
