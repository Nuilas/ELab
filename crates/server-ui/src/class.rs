// SPDX-License-Identifier: GPL-3.0-or-later
//! What the teacher does with the class: who a command goes to, and the lesson commands.

#![forbid(unsafe_code)]

use std::cmp::Ordering;
use std::collections::BTreeMap;

use elab_proto::messages::ClientAction;
use elab_proto::sanitize_display_text;
use elab_server_core::lesson::{QuickItem, QuickTarget};
use rune::TextEdit;

use crate::bridge::UiCommand;
use crate::model::{AppState, FilterKind, FreezeStatus, PcEntry, PcStatus, SortBy};

/// Saved messages, lock notes and quick items per list.
const MAX_SAVED: usize = 12;
const MAX_NAME_CHARS: usize = 24;
/// "Bilgisayar Laboratuvarı 1" has to fit.
const MAX_LAB_NAME_CHARS: usize = 40;
const MAX_NOTE_CHARS: usize = 200;
const MAX_MESSAGE_CHARS: usize = 500;

/// Widths of the side menu: usual, smallest, largest, and where a drag closes it.
pub const MENU_W: f32 = 248.0;
pub const MENU_MIN: f32 = 180.0;
const MENU_MAX: f32 = 420.0;
const MENU_CLOSES: f32 = 120.0;
/// What the page beside it needs for its commands.
const PAGE_MIN: f32 = 872.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetSwitch {
    Internet,
    Usb,
    Sites,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SwitchState {
    Open,
    Blocked,
    Mixed,
}

/// Small windows of the main screen; one at a time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tool {
    Message,
    LockNote,
    Open,
    /// Another name for one PC.
    Alias(String),
    /// Everything known about one PC.
    Info(String),
    Shortcuts,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuKind {
    Lock,
    Broadcast,
    Power,
    Pc(String),
}

/// Which saved list a text belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SavedList {
    Messages,
    LockNotes,
}

/// A PC being moved in the room plan.
#[derive(Clone, Debug, PartialEq)]
pub struct RoomDrag {
    pub host_id: String,
    pub offset: [f32; 2],
}

/// Lower case for searching, with `İ`, `I` and `ı` all as `i`.
pub fn fold(text: &str) -> String {
    text.chars()
        .map(|c| if matches!(c, 'İ' | 'I' | 'ı') { 'i' } else { c })
        .flat_map(char::to_lowercase)
        .collect()
}

/// `PC-2` before `PC-10`: runs of digits are compared as numbers.
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a, b);
    loop {
        let (Some(x), Some(y)) = (a.chars().next(), b.chars().next()) else {
            return a.len().cmp(&b.len());
        };
        if x.is_ascii_digit() && y.is_ascii_digit() {
            let digits = |s: &str| s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
            let ((na, ra), (nb, rb)) = (a.split_at(digits(a)), b.split_at(digits(b)));
            let (ta, tb) = (na.trim_start_matches('0'), nb.trim_start_matches('0'));
            match ta.len().cmp(&tb.len()).then_with(|| ta.cmp(tb)) {
                Ordering::Equal => (a, b) = (ra, rb),
                other => return other,
            }
        } else {
            match fold(&x.to_string()).cmp(&fold(&y.to_string())) {
                Ordering::Equal => (a, b) = (&a[x.len_utf8()..], &b[y.len_utf8()..]),
                other => return other,
            }
        }
    }
}

/// What the typed text is: a web page, or a program by name or path.
pub fn parse_target(typed: &str) -> Option<QuickTarget> {
    let t = typed.trim();
    if t.is_empty() {
        return None;
    }
    let lower = t.to_lowercase();
    let program = t.contains('\\') || lower.ends_with(".exe") || (!t.contains('.') && !t.contains("://"));
    Some(if program { QuickTarget::Program(t.to_owned()) } else { QuickTarget::Page(t.to_owned()) })
}

fn target_help(target: &QuickTarget) -> &'static str {
    match target {
        QuickTarget::Page(_) => "Bu adres açılamaz. Örnek: eba.gov.tr",
        QuickTarget::Program(_) => r"Program adını ya da .exe yolunu yazın. Örnek: Excel veya C:\Uygulama\ders.exe",
    }
}

/// Name for a quick item the teacher gave none.
fn default_title(target: &QuickTarget) -> String {
    match target {
        QuickTarget::Page(url) => {
            let rest = url.split_once("://").map_or(url.as_str(), |(_, r)| r);
            rest.split(['/', '?']).next().unwrap_or(rest).trim_start_matches("www.").to_owned()
        }
        QuickTarget::Program(p) => {
            let name = p.rsplit('\\').next().unwrap_or(p);
            name.strip_suffix(".exe").unwrap_or(name).to_owned()
        }
    }
}

/// Cells of the room plan: the saved places, and the next free ones for all other PCs.
pub fn room_cells(ids: &[&str], saved: &BTreeMap<String, (i32, i32)>, columns: i32) -> BTreeMap<String, (i32, i32)> {
    let columns = columns.max(1);
    let mut cells: BTreeMap<String, (i32, i32)> = BTreeMap::new();
    let mut taken = std::collections::BTreeSet::new();
    for id in ids {
        if let Some(&cell) = saved.get(*id)
            && taken.insert(cell)
        {
            cells.insert((*id).to_owned(), cell);
        }
    }
    let mut free = (0..).flat_map(|y| (0..columns).map(move |x| (x, y)));
    for id in ids {
        if !cells.contains_key(*id)
            && let Some(cell) = free.find(|c| !taken.contains(c))
        {
            taken.insert(cell);
            cells.insert((*id).to_owned(), cell);
        }
    }
    cells
}

/// Seats side by side in a room nobody has arranged yet, and the most there can be.
pub const ROOM_COLUMNS: i32 = 6;
pub const ROOM_MAX: i32 = 14;

/// The page beside the menu comes first. 8 is the free space right of it.
fn widest_menu(win_w: f32) -> f32 {
    (win_w - PAGE_MIN - 8.0).clamp(MENU_MIN, MENU_MAX)
}

fn clear(edit: &mut TextEdit) {
    *edit = TextEdit::default();
}

/// Turkish name of a command, for the teacher; unknown ones stay as they are.
pub fn action_label(action: &str) -> &str {
    match action {
        "lock" => "Kilitleme",
        "unlock" => "Kilit açma",
        "message" => "Mesaj",
        "screenshot" => "Ekran görüntüsü",
        "wake" => "Uyandırma",
        "reboot" => "Yeniden başlatma",
        "shutdown" => "Kapatma",
        "usb_block" | "usb.block" => "USB kapatma",
        "usb_unblock" | "usb.unblock" => "USB açma",
        "internet_off" | "internet.off" => "İnternet kapatma",
        "internet_on" | "internet.on" => "İnternet açma",
        "sites_on" | "sites.on" => "Site engeli açma",
        "sites_off" | "sites.off" => "Site engeli kapatma",
        "sites.put" | "sites.add" | "sites.remove" => "Site listesi",
        "open_url" => "Sayfa açma",
        "open_app" => "Program açma",
        "close_apps" => "Programları kapatma",
        "mute" => "Ses kapatma",
        "unmute" => "Ses açma",
        // Removed after 0.2.0; entries written before that still have to be readable.
        "timer" => "Süre başlatma",
        "timer_stop" => "Süreyi kaldırma",
        "show_start" => "Yayın başlatma",
        "show_stop" => "Yayın durdurma",
        "freeze_setup" => "Dondurma kurulumu",
        "freeze_on" => "Dondurma",
        "freeze_off" => "Dondurmayı kapatma",
        "freeze.refreeze" => "Yeniden dondurma",
        "freeze.disabled" => "İzinsiz çözülme",
        "folder_clear" => "Ödev klasörü temizleme",
        "update" => "Güncelleme",
        "exec" => "Komut çalıştırma",
        "revoke" => "Kayıt silme",
        "alias" => "Ad değiştirme",
        "enroll.ok" => "Yeni kayıt",
        "enroll.rotate" => "Yeni kayıt kodu",
        "settings.update" => "Ayar değişikliği",
        "layout.put" => "Oda yerleşimi",
        other => other,
    }
}

impl PcEntry {
    /// Who sits at the PC; the name of the PC while the student has given none.
    pub fn name(&self) -> &str {
        if self.student.is_empty() { self.pc_name() } else { &self.student }
    }

    /// The teacher's name for this PC, else its current Windows name, else its enrollment id.
    /// Places in the class go by it: they must not move when a student gives a name.
    pub fn pc_name(&self) -> &str {
        if !self.alias.trim().is_empty() {
            &self.alias
        } else if !self.hostname.trim().is_empty() {
            &self.hostname
        } else {
            &self.id
        }
    }

    pub fn is_on(&self) -> bool {
        self.status != PcStatus::Offline
    }

    /// "Son görülme 14:32", "dün 14:32", "3 gün önce".
    pub fn last_seen(&self) -> Option<String> {
        use chrono::{DateTime, Local};
        let at = DateTime::from_timestamp(self.last_seen_unix, 0).filter(|_| self.last_seen_unix > 0)?;
        let at = at.with_timezone(&Local);
        let days = Local::now().date_naive().signed_duration_since(at.date_naive()).num_days();
        Some(match days {
            ..=0 => format!("bugün {}", at.format("%H:%M")),
            1 => format!("dün {}", at.format("%H:%M")),
            2..=30 => format!("{days} gün önce"),
            _ => at.format("%d.%m.%Y").to_string(),
        })
    }
}

impl AppState {
    // ---- Who a command goes to -------------------------------------------------------------

    /// The PCs a command is for; `None` = the whole class. In this order: the PC whose menu was
    /// opened, the one shown large, the chosen ones, those the filter shows.
    pub fn chosen_ids(&self) -> Option<Vec<String>> {
        if let Some(id) = self.menu_pc.as_ref().or(self.zoom.as_ref()) {
            return Some(vec![id.clone()]);
        }
        if !self.selected_ids.is_empty() {
            return Some(self.selected_ids.iter().cloned().collect());
        }
        let filtered = self.shown_filter() != FilterKind::All;
        filtered.then(|| self.filtered_indices().into_iter().map(|i| self.pcs[i].id.clone()).collect())
    }

    pub fn target_ids(&self) -> Vec<String> {
        self.chosen_ids().unwrap_or_else(|| self.pcs.iter().map(|p| p.id.clone()).collect())
    }

    pub fn targets(&self) -> Vec<&PcEntry> {
        let chosen = self.chosen_ids();
        self.pcs.iter().filter(|p| chosen.as_ref().is_none_or(|ids| ids.contains(&p.id))).collect()
    }

    pub fn targets_on(&self) -> usize {
        self.targets().iter().filter(|p| p.is_on()).count()
    }

    /// "Tüm sınıf", the name of the PC, or how many.
    pub fn target_label(&self) -> String {
        self.chosen_ids().map_or_else(|| "Tüm sınıf".into(), |ids| self.who(&ids))
    }

    /// A command worked as far as this PC can tell: its answer gets the green tick.
    pub fn done(&mut self, msg: impl Into<String>) {
        let msg = msg.into();
        self.banner_done = Some(msg.clone());
        self.status_banner = Some(msg);
    }

    pub fn name_of(&self, id: &str) -> String {
        self.pcs.iter().find(|p| p.id == id).map_or(id, |p| p.name()).to_owned()
    }

    pub fn pc_name_of(&self, id: &str) -> String {
        self.pcs.iter().find(|p| p.id == id).map_or(id, |p| p.pc_name()).to_owned()
    }

    /// Whether a command can reach anybody; says so if not.
    fn anybody_on(&mut self) -> bool {
        if self.targets_on() > 0 {
            return true;
        }
        self.status_banner = Some(if self.pcs.is_empty() {
            "Önce en az bir öğrenci bilgisayarı kaydedin.".into()
        } else {
            match self.chosen_ids().as_deref() {
                None => "Açık bilgisayar yok.".into(),
                Some([one]) => format!("{} kapalı.", self.name_of(one)),
                Some(_) => "Seçili bilgisayarlar kapalı.".into(),
            }
        });
        false
    }

    // ---- Selecting -------------------------------------------------------------------------

    /// Shift+click: everything shown from the last chosen PC to this one.
    pub fn extend_selection_to(&mut self, id: &str) {
        let shown: Vec<String> = self.filtered_indices().into_iter().map(|i| self.pcs[i].id.clone()).collect();
        let at = |wanted: &str| shown.iter().position(|x| x == wanted);
        match (at(&self.selected_id), at(id)) {
            (Some(a), Some(b)) => {
                self.selected_ids.extend(shown[a.min(b)..=a.max(b)].iter().cloned());
                self.selected_id = id.to_owned();
            }
            _ => self.select_only_pc(id.to_owned()),
        }
    }

    /// The live backend has a new list of PCs: natural order, and no selection of a PC that is gone.
    pub fn set_pcs(&mut self, mut pcs: Vec<PcEntry>) {
        pcs.sort_by(|a, b| natural_cmp(a.pc_name(), b.pc_name()).then_with(|| natural_cmp(&a.id, &b.id)));
        self.pcs = pcs;
        let known = |id: &String| self.pcs.iter().any(|p| &p.id == id);
        self.selected_ids.retain(known);
        if !self.selected_ids.contains(&self.selected_id) {
            self.selected_id = self.selected_ids.first().cloned().unwrap_or_default();
        }
        for gone in [&mut self.zoom, &mut self.menu_pc] {
            if gone.as_ref().is_some_and(|id| !self.pcs.iter().any(|p| &p.id == id)) {
                *gone = None;
            }
        }
    }

    // ---- Menus and small windows -----------------------------------------------------------

    pub fn open_menu(&mut self, kind: MenuKind, pos: [f32; 2]) {
        self.marquee = None;
        self.menu_pc = match &kind {
            MenuKind::Pc(id) if !self.selected_ids.contains(id) => Some(id.clone()),
            _ => None,
        };
        self.menu = Some((kind, pos));
    }

    /// Right click: on a chosen PC the menu is about all chosen ones, else about this one.
    pub fn open_pc_menu(&mut self, id: String, pos: [f32; 2]) {
        self.open_menu(MenuKind::Pc(id), pos);
    }

    pub fn close_menu(&mut self) {
        self.menu = None;
        if self.tool.is_none() {
            self.menu_pc = None;
        }
    }

    /// Runs a menu row. The command still goes to the PC the menu was opened on, also from the
    /// small window it may open.
    pub fn run_menu_item(&mut self, f: impl Fn(&mut Self)) {
        self.menu = None;
        f(self);
        self.close_menu();
    }

    pub fn open_tool(&mut self, tool: Tool) {
        self.menu = None;
        self.marquee = None;
        match &tool {
            Tool::Alias(id) => {
                let now = self.pcs.iter().find(|p| &p.id == id).map_or("", |p| p.alias.as_str());
                self.name_edit = TextEdit::new(now);
            }
            Tool::Open => {
                clear(&mut self.open_edit);
                clear(&mut self.name_edit);
            }
            _ => {}
        }
        self.tool = Some(tool);
    }

    pub fn close_tool(&mut self) {
        self.tool = None;
        self.menu_pc = None;
    }

    /// Something else is shown where the cards are, or over them: they must not react.
    pub fn covered(&self) -> bool {
        self.settings_open || self.files_modal_open || self.window_open()
    }

    /// A small window lies over the page.
    pub fn window_open(&self) -> bool {
        self.tool.is_some()
            || self.palette_open
            || self.pending_power_confirm.is_some()
            || self.source_picker_visible()
            || self.release_notes.is_some()
    }

    // ---- Lock ------------------------------------------------------------------------------

    fn locked_targets(&self) -> usize {
        self.targets().iter().filter(|p| p.status == PcStatus::Locked).count()
    }

    /// The lock button opens the lock: everybody meant who is on is locked.
    pub fn lock_button_unlocks(&self) -> bool {
        let locked = self.locked_targets();
        locked > 0 && locked == self.targets_on()
    }

    pub fn toggle_lock(&mut self) {
        let locked = !self.lock_button_unlocks();
        self.set_lock(&self.target_ids(), locked, None);
    }

    pub fn lock_with_note(&mut self, note: &str) {
        let note = sanitize_display_text(note.trim(), MAX_NOTE_CHARS);
        let ids = self.target_ids();
        self.close_tool();
        clear(&mut self.lock_edit);
        self.set_lock(&ids, true, (!note.is_empty()).then_some(note));
    }

    pub fn set_lock(&mut self, ids: &[String], locked: bool, text: Option<String>) {
        let mut changed = Vec::new();
        for pc in &mut self.pcs {
            // A new text also goes to those who are locked already.
            let due = if locked { pc.status == PcStatus::Online || text.is_some() } else { pc.status == PcStatus::Locked };
            if pc.is_on() && due && ids.contains(&pc.id) {
                pc.status = if locked { PcStatus::Locked } else { PcStatus::Online };
                changed.push(pc.id.clone());
            }
        }
        if changed.is_empty() {
            if self.anybody_on() {
                self.status_banner =
                    Some(if locked { "Zaten kilitli." } else { "Kilitli bilgisayar yok." }.into());
            }
            return;
        }
        let who = self.who(&changed);
        self.done(if locked { format!("{who} kilitlendi.") } else { format!("{who}: kilit açıldı.") });
        match &self.bridge {
            Some(b) => b.send(UiCommand::SetLock { host_ids: changed, locked, text }),
            None => {
                self.audit.record("app", if locked { "lock" } else { "unlock" }, changed, "ok");
            }
        }
    }

    pub(crate) fn who(&self, ids: &[String]) -> String {
        match ids {
            [one] => self.name_of(one),
            many => format!("{} bilgisayar", many.len()),
        }
    }

    // ---- Internet, USB, sites --------------------------------------------------------------

    pub fn blocked(pc: &PcEntry, sw: NetSwitch) -> bool {
        match sw {
            NetSwitch::Internet => pc.wan_blocked,
            NetSwitch::Usb => pc.usb_blocked,
            NetSwitch::Sites => pc.sites_blocked,
        }
    }

    /// State at the PCs a command would go to; at those that are on, if any is.
    pub fn switch_state(&self, sw: NetSwitch) -> SwitchState {
        state_of(&self.targets(), |p| Self::blocked(p, sw))
    }

    /// The same rule for the whole class, whatever is selected: the settings page must not
    /// contradict the command bar because of a PC that is off.
    pub fn class_switch_state(&self, sw: NetSwitch) -> SwitchState {
        state_of(&self.pcs.iter().collect::<Vec<_>>(), |p| Self::blocked(p, sw))
    }

    /// The switch shows "on" for internet and USB when they are open, for the site list when it
    /// blocks. Mixed becomes "on" for everybody.
    pub fn toggle_switch(&mut self, sw: NetSwitch) {
        let state = self.switch_state(sw);
        let block = if sw == NetSwitch::Sites { state != SwitchState::Blocked } else { state == SwitchState::Open };
        self.set_switch(sw, block, self.chosen_ids());
    }

    /// Of the PCs a command would go to; only those that are on have sound.
    pub fn sound_state(&self) -> SwitchState {
        let on: Vec<&PcEntry> = self.targets().into_iter().filter(|p| p.is_on()).collect();
        state_of(&on, |p| p.muted)
    }

    pub fn toggle_sound(&mut self) {
        self.set_mute(self.sound_state() == SwitchState::Open);
    }

    /// The switch in a row of the list.
    pub fn toggle_sound_of(&mut self, id: &str) {
        let on = !self.pcs.iter().any(|p| p.id == id && p.muted);
        self.mute_hosts(Some(vec![id.to_owned()]), on);
    }

    /// Settings page: always the whole class.
    pub fn toggle_global_sites(&mut self) {
        let block = self.class_switch_state(NetSwitch::Sites) != SwitchState::Blocked;
        self.set_switch(NetSwitch::Sites, block, None);
    }

    /// PCs without the site block while others have it; a PC that is off counts too.
    pub fn sites_left_open(&self) -> Vec<&str> {
        if !self.pcs.iter().any(|p| p.sites_blocked) {
            return Vec::new();
        }
        self.pcs.iter().filter(|p| !p.sites_blocked).map(PcEntry::name).collect()
    }

    pub fn set_switch(&mut self, sw: NetSwitch, block: bool, host_ids: Option<Vec<String>>) {
        if self.pcs.is_empty() {
            self.status_banner = Some("Önce en az bir öğrenci bilgisayarı kaydedin.".into());
            return;
        }
        for pc in &mut self.pcs {
            if host_ids.as_ref().is_none_or(|ids| ids.contains(&pc.id)) {
                match sw {
                    NetSwitch::Internet => pc.wan_blocked = block,
                    NetSwitch::Usb => pc.usb_blocked = block,
                    NetSwitch::Sites => pc.sites_blocked = block,
                }
            }
        }
        let who = host_ids.as_deref().map_or_else(|| "Tüm sınıf".to_owned(), |ids| self.who(ids));
        self.done(match (sw, block) {
            (NetSwitch::Internet, true) => format!("{who}: internet kapatıldı, okul ağı açık."),
            (NetSwitch::Internet, false) => format!("{who}: internet açıldı."),
            (NetSwitch::Usb, true) => format!("{who}: USB bellek engellendi."),
            (NetSwitch::Usb, false) => format!("{who}: USB bellek serbest."),
            (NetSwitch::Sites, true) => format!("{who}: listedeki siteler engellendi."),
            (NetSwitch::Sites, false) => format!("{who}: site engeli kaldırıldı."),
        });
        match &self.bridge {
            Some(b) => b.send(UiCommand::SetSwitch { switch: sw, blocked: block, host_ids }),
            None => {
                let action = match (sw, block) {
                    (NetSwitch::Internet, true) => "internet_off",
                    (NetSwitch::Internet, false) => "internet_on",
                    (NetSwitch::Usb, true) => "usb_block",
                    (NetSwitch::Usb, false) => "usb_unblock",
                    (NetSwitch::Sites, true) => "sites_on",
                    (NetSwitch::Sites, false) => "sites_off",
                };
                self.audit.record("app", action, host_ids.unwrap_or_else(|| vec!["all".into()]), "ok");
            }
        }
    }

    // ---- Lesson tools ----------------------------------------------------------------------

    fn send_tool(&mut self, host_ids: Option<Vec<String>>, action: ClientAction) {
        match &self.bridge {
            Some(b) => b.send(UiCommand::Lesson { host_ids, action }),
            None => {
                let name = elab_server_core::transport::client_action_short_name(&action);
                self.audit.record("app", name, host_ids.unwrap_or_else(|| vec!["all".into()]), "ok");
            }
        }
    }

    pub fn open_target(&mut self, target: &QuickTarget) {
        if !self.anybody_on() {
            return;
        }
        match target.action() {
            Ok(action) => {
                let msg = format!("{}: {} açılıyor.", self.target_label(), default_title(target));
                self.send_tool(self.chosen_ids(), action);
                self.close_tool();
                self.done(msg);
            }
            Err(_) => self.status_banner = Some(target_help(target).into()),
        }
    }

    pub fn open_typed(&mut self) {
        match parse_target(&self.open_edit.text) {
            Some(t) => self.open_target(&t),
            None => self.status_banner = Some("Web adresi ya da program adı yazın.".into()),
        }
    }

    pub fn save_typed_target(&mut self) {
        let Some(target) = parse_target(&self.open_edit.text) else {
            self.status_banner = Some("Web adresi ya da program adı yazın.".into());
            return;
        };
        if target.action().is_err() {
            self.status_banner = Some(target_help(&target).into());
            return;
        }
        let named = sanitize_display_text(self.name_edit.text.trim(), MAX_NAME_CHARS);
        let title = if named.is_empty() { default_title(&target) } else { named };
        self.prefs.quick.retain(|q| q.target != target);
        if self.prefs.quick.len() >= MAX_SAVED {
            self.status_banner = Some(format!("Listede en çok {MAX_SAVED} öğe olabilir; önce birini silin."));
            return;
        }
        self.prefs.quick.push(QuickItem { title, target });
        clear(&mut self.open_edit);
        clear(&mut self.name_edit);
        self.save_prefs();
    }

    pub fn remove_quick(&mut self, index: usize) {
        if index < self.prefs.quick.len() {
            self.prefs.quick.remove(index);
            self.save_prefs();
        }
    }

    pub fn open_quick(&mut self, index: usize) {
        if let Some(q) = self.prefs.quick.get(index).cloned() {
            self.open_target(&q.target);
        }
    }

    pub fn set_mute(&mut self, on: bool) {
        if self.anybody_on() {
            self.mute_hosts(self.chosen_ids(), on);
        }
    }

    fn mute_hosts(&mut self, hosts: Option<Vec<String>>, on: bool) {
        let meant = |p: &&mut PcEntry| (p.is_on() || !on) && hosts.as_ref().is_none_or(|ids| ids.contains(&p.id));
        self.pcs.iter_mut().filter(meant).for_each(|p| p.muted = on);
        let who = hosts.as_deref().map_or_else(|| "Tüm sınıf".to_owned(), |ids| self.who(ids));
        self.send_tool(hosts, ClientAction::Mute { on });
        self.done(format!("{who}: ses {}.", if on { "kapatılıyor" } else { "açılıyor" }));
    }

    pub fn close_apps(&mut self, ids: Vec<String>) {
        let who = self.who(&ids);
        self.send_tool(Some(ids), ClientAction::CloseApps);
        self.done(format!("{who}: açık programlar kapatılıyor; kaydedilmemiş iş öğrenciye sorulur."));
    }

    pub fn send_message(&mut self) {
        let text = sanitize_display_text(self.message_edit.text.trim(), MAX_MESSAGE_CHARS);
        if text.is_empty() {
            self.status_banner = Some("Gönderilecek mesajı yazın.".into());
            return;
        }
        if !self.anybody_on() {
            return;
        }
        let host_ids = self.chosen_ids();
        self.done(format!("Mesaj gönderildi: {}.", self.target_label()));
        match &self.bridge {
            Some(b) => b.send(UiCommand::SendMessage { host_ids, text, timeout_s: self.message_secs }),
            None => {
                self.audit.record("app", "message", host_ids.unwrap_or_else(|| vec!["all".into()]), "ok");
            }
        }
        clear(&mut self.message_edit);
        self.close_tool();
    }

    pub fn save_text(&mut self, list: SavedList) {
        let typed = match list {
            SavedList::Messages => &self.message_edit.text,
            SavedList::LockNotes => &self.lock_edit.text,
        };
        let text = sanitize_display_text(typed.trim(), MAX_NOTE_CHARS);
        let saved = self.saved_mut(list);
        if text.is_empty() || saved.contains(&text) {
            return;
        }
        if saved.len() >= MAX_SAVED {
            self.status_banner = Some(format!("Listede en çok {MAX_SAVED} metin olabilir; önce birini silin."));
            return;
        }
        saved.push(text);
        self.save_prefs();
    }

    pub fn remove_text(&mut self, list: SavedList, index: usize) {
        let saved = self.saved_mut(list);
        if index < saved.len() {
            saved.remove(index);
            self.save_prefs();
        }
    }

    fn saved_mut(&mut self, list: SavedList) -> &mut Vec<String> {
        match list {
            SavedList::Messages => &mut self.prefs.messages,
            SavedList::LockNotes => &mut self.prefs.lock_notes,
        }
    }

    // ---- Names ------------------------------------------------------------------------------

    pub fn save_alias(&mut self, id: &str) {
        let alias = sanitize_display_text(self.name_edit.text.trim(), MAX_NAME_CHARS);
        let lower = fold(&alias);
        let clash = self.pcs.iter().any(|p| p.id != id && (fold(&p.id) == lower || fold(&p.alias) == lower));
        if !alias.is_empty() && clash {
            self.status_banner = Some(format!("“{alias}” adını başka bir bilgisayar kullanıyor."));
            return;
        }
        if let Some(pc) = self.pcs.iter_mut().find(|p| p.id == id) {
            pc.alias = alias.clone();
        }
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetAlias { host_id: id.to_owned(), alias });
        }
        self.close_tool();
    }

    // ---- Room plan -------------------------------------------------------------------------

    pub fn room_plan(&self) -> BTreeMap<String, (i32, i32)> {
        let ids: Vec<&str> = self.pcs.iter().map(|p| p.id.as_str()).collect();
        room_cells(&ids, &self.layout, ROOM_COLUMNS)
    }

    /// Puts a PC on a seat; a PC that sits there takes the free one.
    pub fn move_in_room(&mut self, id: &str, to: (i32, i32)) {
        let to = (to.0.clamp(0, ROOM_MAX - 1), to.1.clamp(0, ROOM_MAX - 1));
        let mut plan = self.room_plan();
        let Some(from) = plan.get(id).copied().filter(|from| *from != to) else { return };
        if let Some(other) = plan.iter().find(|(_, cell)| **cell == to).map(|(other, _)| other.clone()) {
            plan.insert(other, from);
        }
        plan.insert(id.to_owned(), to);
        self.layout = plan;
    }

    pub fn finish_room(&mut self) {
        self.room_edit = false;
        self.room_drag = None;
        self.layout = self.room_plan();
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetLayout { cells: self.layout.clone() });
        }
    }

    // ---- How the window looks --------------------------------------------------------------

    pub fn save_prefs(&self) {
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SavePrefs(Box::new(self.prefs.clone())));
        }
    }

    pub fn set_theme(&mut self, dark: Option<bool>) {
        self.prefs.dark = dark;
        self.save_prefs();
    }

    // ---- What is on the page ---------------------------------------------------------------

    /// Nothing that was begun on the page goes on after it changed.
    pub fn leave_page(&mut self) {
        self.marquee = None;
        self.size_anchor = None;
        self.size_drag = None;
        self.wheel_rest = 0.0;
    }

    /// Another part of the class is shown; what was chosen or shown large belonged to the last one.
    pub fn set_filter(&mut self, filter: FilterKind) {
        self.filter = filter;
        self.zoom = None;
        self.clear_selection();
        self.leave_page();
    }

    /// Shows one PC large in place of the cards.
    pub fn open_zoom(&mut self, id: &str) {
        if self.pcs.iter().any(|p| p.id == id) {
            self.leave_page();
            self.clear_selection();
            self.zoom = Some(id.to_owned());
        }
    }

    pub fn close_zoom(&mut self) {
        self.zoom = None;
    }

    pub fn zoomed(&self) -> Option<&PcEntry> {
        let id = self.zoom.as_ref()?;
        self.pcs.iter().find(|p| &p.id == id)
    }

    /// The next (or last) PC in the order of the cards, large; round at the ends.
    pub fn zoom_step(&mut self, back: bool) {
        let Some(now) = self.zoom.clone() else { return };
        let shown: Vec<&str> = self.filtered_indices().into_iter().map(|i| self.pcs[i].id.as_str()).collect();
        if shown.is_empty() {
            return;
        }
        let at = shown.iter().position(|id| *id == now).unwrap_or(0);
        let next = if back { at + shown.len() - 1 } else { at + 1 } % shown.len();
        self.zoom = Some(shown[next].to_owned());
    }

    /// Press on the head of a list column; again: the other way round.
    pub fn sort_by(&mut self, by: SortBy) {
        self.sort = (by, self.sort.0 == by && !self.sort.1);
    }

    // ---- Side menu -------------------------------------------------------------------------

    /// Width of the side menu in a window this wide, 0 when it is closed.
    pub fn menu_width(&self, win_w: f32) -> f32 {
        if self.prefs.menu_hidden {
            return 0.0;
        }
        let wanted = if self.prefs.menu_width == 0 { MENU_W } else { self.prefs.menu_width as f32 };
        wanted.clamp(MENU_MIN, widest_menu(win_w))
    }

    /// The edge is being dragged to this width. Nothing is saved before it is let go.
    pub fn drag_menu_to(&mut self, width: f32, win_w: f32) {
        self.prefs.menu_hidden = width < MENU_CLOSES;
        if !self.prefs.menu_hidden {
            self.prefs.menu_width = width.clamp(MENU_MIN, widest_menu(win_w)).round() as u32;
        }
    }

    pub fn toggle_side_menu(&mut self) {
        self.prefs.menu_hidden = !self.prefs.menu_hidden;
        self.save_prefs();
    }

    /// A new installation: the lab has no PC and nobody has named it.
    pub fn lab_unnamed(&self) -> bool {
        self.loaded && !self.prefs.lab_named && self.pcs.is_empty()
    }

    /// Names a new lab from the main screen.
    pub fn name_new_lab(&mut self) {
        self.lab_edit = rune::TextEdit::new(&self.new_lab_edit.text);
        self.start_new_lab();
    }

    /// Saves the name of a new lab and shows the code for its first PC.
    pub fn start_new_lab(&mut self) {
        self.save_lab_name();
        if !self.prefs.lab_named {
            self.status_banner = Some("Önce laboratuvarın adını yazın.".into());
        } else if !self.enroll_open {
            self.toggle_enroll();
        }
    }

    pub fn save_lab_name(&mut self) {
        let name = sanitize_display_text(self.lab_edit.text.trim(), MAX_LAB_NAME_CHARS);
        if name.is_empty() {
            return;
        }
        if !self.prefs.lab_named {
            self.prefs.lab_named = true;
            self.save_prefs();
        }
        if name == self.lab_name {
            return;
        }
        self.lab_name = name.clone();
        if let Some(b) = &self.bridge {
            b.send(UiCommand::SetLabName { name });
        }
        self.done("Laboratuvarın adı kaydedildi.");
    }

    // ---- What needs the teacher ------------------------------------------------------------

    /// Why this PC needs a look, in one line.
    pub fn problem_of(&self, pc: &PcEntry) -> Option<String> {
        use elab_update::HostUpdateStatus as U;
        if pc.freeze == FreezeStatus::TamperedAlarm {
            return Some("Dondurma kapatılmış".into());
        }
        if let Some(r) = pc.last_result.as_ref().filter(|r| !r.ok && !self.seen_results.contains(&r.request_id)) {
            return Some(format!("{} olmadı: {}", action_label(&r.action), r.message));
        }
        matches!(pc.update_status, Some(U::Hata | U::GeriAlindi)).then(|| "Güncellenemedi".to_owned())
    }

    /// "Tamam" under a failed command: the PC no longer counts as a problem because of it.
    pub fn mark_result_seen(&mut self, id: &str) {
        let known: std::collections::BTreeSet<String> =
            self.pcs.iter().filter_map(|p| Some(p.last_result.as_ref()?.request_id.clone())).collect();
        self.seen_results.retain(|r| known.contains(r));
        if let Some(r) = self.pcs.iter().find(|p| p.id == id).and_then(|p| p.last_result.as_ref()) {
            self.seen_results.insert(r.request_id.clone());
        }
    }

    pub fn save_screenshot(&mut self, id: String) {
        match &self.bridge {
            Some(b) => b.send(UiCommand::SaveScreenshot { host_id: id }),
            None => self.status_banner = Some("Önizleme kipinde görüntü kaydedilmez.".into()),
        }
    }

    /// The disk of one PC in the file window.
    pub fn open_files_of(&mut self, id: String) {
        self.open_files_modal();
        self.choose_files_target(Some(id));
    }
}

/// One switch for many PCs. Those that are off count only when nobody is on.
fn state_of(pcs: &[&PcEntry], blocked: impl Fn(&PcEntry) -> bool) -> SwitchState {
    let any_on = pcs.iter().any(|p| p.is_on());
    let (mut open, mut closed) = (false, false);
    for pc in pcs.iter().filter(|p| p.is_on() || !any_on) {
        if blocked(pc) { closed = true } else { open = true }
    }
    match (open, closed) {
        (true, true) => SwitchState::Mixed,
        (false, true) => SwitchState::Blocked,
        _ => SwitchState::Open,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::{MonitorLayout, PowerConfirmAction};

    #[test]
    fn pcs_are_listed_the_way_people_count() {
        let mut names = ["PC-10", "pc-2", "PC-1", "Öğretmen", "PC-02b"];
        names.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(names, ["PC-1", "pc-2", "PC-02b", "PC-10", "Öğretmen"]);
        assert_eq!(fold("ISPARTA İzmir ılık"), "isparta izmir ilik");
    }

    #[test]
    fn a_student_name_is_shown_but_does_not_move_the_pc() {
        let mut s = AppState::sample_lab();
        let order = |s: &AppState| s.pcs.iter().map(|p| p.id.clone()).collect::<Vec<_>>();
        let before = (order(&s), s.room_plan());
        let mut pcs = s.pcs.clone();
        pcs[0].student = "Zeynep Yılmaz".into();
        pcs[14].student = "Ahmet Ak".into();
        pcs.reverse();
        s.set_pcs(pcs);
        assert_eq!((order(&s), s.room_plan()), before);
        assert_eq!((s.name_of("PC-01"), s.pc_name_of("PC-01")), ("Zeynep Yılmaz".into(), "PC-01".into()));
        assert_eq!(s.name_of("PC-02"), "PC-02", "no name given: the PC");
        s.set_view(MonitorLayout::List);
        assert_eq!(s.filtered_indices(), (0..15).collect::<Vec<_>>(), "also in the list");
    }

    #[test]
    fn a_command_goes_to_the_chosen_pcs_or_to_everybody() {
        let mut s = AppState::sample_lab();
        let ids = |ids: &[&str]| Some(ids.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>());
        assert_eq!((s.chosen_ids(), s.targets_on()), (None, 14));
        assert_eq!(s.target_label(), "Tüm sınıf");
        s.toggle_select_pc("PC-03".into());
        s.open_zoom("PC-02");
        assert_eq!((s.zoom.as_deref(), s.chosen_ids()), (Some("PC-02"), ids(&["PC-02"])));
        assert!(s.selected_ids.is_empty());
        s.close_zoom();
        s.toggle_select_pc("PC-05".into());
        s.toggle_select_pc("PC-06".into());
        assert_eq!(s.chosen_ids(), ids(&["PC-05", "PC-06"]));
        s.clear_selection();
        assert_eq!(s.chosen_ids(), None);
        s.select_only_pc("PC-02".into());
        s.extend_selection_to("PC-05");
        assert_eq!(s.selected_ids.len(), 4);

        s.set_filter(FilterKind::Problem);
        assert_eq!(s.chosen_ids(), ids(&["PC-04", "PC-13"]), "what is shown is what is meant");
        s.refreeze_all_alarms();
        assert_eq!((s.shown_filter(), s.chosen_ids()), (FilterKind::All, None), "an empty filter is the class again");
    }

    #[test]
    fn the_menu_of_a_pc_is_about_that_pc_only() {
        let mut s = AppState::sample_lab();
        s.open_pc_menu("PC-03".into(), [0.0, 0.0]);
        assert_eq!(s.target_ids(), ["PC-03"]);
        s.run_menu_item(|st| st.open_tool(Tool::Message));
        assert_eq!(s.target_ids(), ["PC-03"], "also from the window the menu opened");
        s.message_edit = TextEdit::new("Merhaba");
        s.send_message();
        assert_eq!(s.chosen_ids(), None, "nothing stays behind for the next command");
        s.open_pc_menu("PC-03".into(), [0.0, 0.0]);
        s.close_menu();
        assert_eq!(s.chosen_ids(), None);

        s.selected_ids.extend(["PC-03".to_owned(), "PC-05".to_owned()]);
        s.open_pc_menu("PC-03".into(), [0.0, 0.0]);
        assert_eq!(s.target_ids(), ["PC-03", "PC-05"], "on a chosen PC it is about all of them");
        s.open_pc_menu("PC-01".into(), [0.0, 0.0]);
        s.run_menu_item(|st| st.request_power_confirm(PowerConfirmAction::Reboot));
        assert_eq!(s.pending_power_confirm.as_ref().unwrap().targets, ["PC-01"]);
        assert_eq!(s.target_ids(), ["PC-03", "PC-05"]);
    }

    #[test]
    fn the_teachers_screen_goes_to_the_class_while_a_pc_is_large() {
        let mut s = AppState::sample_lab();
        s.open_zoom("PC-02");
        s.broadcast_primary();
        assert!(s.broadcast_active && s.broadcast_targets.is_empty());
        s.toggle_broadcast();
        s.close_zoom();
        s.select_only_pc("PC-02".into());
        s.broadcast_primary();
        assert_eq!(s.broadcast_targets, ["PC-02"]);
    }

    #[test]
    fn the_sound_switch_shows_what_holds_on_the_pcs() {
        let mut s = AppState::sample_lab();
        let muted = |s: &AppState| s.pcs.iter().filter(|p| p.muted).count();
        s.toggle_sound();
        assert_eq!((s.sound_state(), muted(&s)), (SwitchState::Blocked, 14), "the PC that is off got nothing");
        s.pcs[1].status = PcStatus::Offline;
        assert_eq!(s.sound_state(), SwitchState::Blocked);
        s.toggle_sound_of("PC-01");
        assert_eq!(s.sound_state(), SwitchState::Mixed);
        s.toggle_sound();
        assert_eq!((s.sound_state(), muted(&s)), (SwitchState::Open, 0), "a PC that is away does not come back muted");
    }

    #[test]
    fn the_side_menu_keeps_its_width_and_closes_when_pushed_in() {
        let mut s = AppState::sample_lab();
        assert_eq!(s.menu_width(1280.0), MENU_W);
        s.drag_menu_to(330.0, 1280.0);
        assert_eq!(s.menu_width(1280.0), 330.0);
        assert_eq!(s.menu_width(1080.0), 200.0, "a narrow window keeps room for the commands");
        s.drag_menu_to(150.0, 1280.0);
        assert_eq!(s.menu_width(1280.0), MENU_MIN);
        s.drag_menu_to(60.0, 1280.0);
        assert_eq!(s.menu_width(1280.0), 0.0);
        s.toggle_side_menu();
        assert_eq!(s.menu_width(1280.0), MENU_MIN);
    }

    #[test]
    fn internet_can_be_closed_for_some_pcs_only() {
        let mut s = AppState::sample_lab();
        s.select_only_pc("PC-01".into());
        s.toggle_switch(NetSwitch::Internet);
        assert_eq!(s.switch_state(NetSwitch::Internet), SwitchState::Blocked);
        s.clear_selection();
        assert_eq!(s.switch_state(NetSwitch::Internet), SwitchState::Mixed);
        s.toggle_switch(NetSwitch::Internet);
        assert!(s.pcs.iter().all(|p| !p.wan_blocked), "mixed is on for everybody first");
        s.toggle_switch(NetSwitch::Internet);
        assert!(s.pcs.iter().all(|p| p.wan_blocked));
        s.pcs[0].sites_blocked = false;
        s.toggle_switch(NetSwitch::Sites);
        assert!(s.pcs.iter().all(|p| p.sites_blocked), "the site list is on when it blocks");
    }

    #[test]
    fn the_settings_show_the_site_block_like_the_command_bar() {
        let mut s = AppState::sample_lab();
        let off = s.pcs.iter().position(|p| !p.is_on()).unwrap();
        s.pcs[off].sites_blocked = false;
        assert_eq!(s.switch_state(NetSwitch::Sites), SwitchState::Blocked);
        assert_eq!(s.class_switch_state(NetSwitch::Sites), SwitchState::Blocked);
        assert_eq!(s.sites_left_open(), [s.pcs[off].name()], "the PC that is off is named");

        s.set_switch(NetSwitch::Sites, true, None);
        assert!(s.sites_left_open().is_empty());
        s.toggle_global_sites();
        assert!(s.pcs.iter().all(|p| !p.sites_blocked));
        assert!(s.sites_left_open().is_empty(), "open for everybody is not an exception");
    }

    #[test]
    fn typed_text_is_a_page_or_a_program() {
        assert_eq!(parse_target(" eba.gov.tr/ders "), Some(QuickTarget::Page("eba.gov.tr/ders".into())));
        assert_eq!(parse_target("Excel"), Some(QuickTarget::Program("Excel".into())));
        assert_eq!(parse_target(r"C:\Oyun\a.exe"), Some(QuickTarget::Program(r"C:\Oyun\a.exe".into())));
        assert_eq!(parse_target("  "), None);
        assert_eq!(default_title(&QuickTarget::Page("https://www.eba.gov.tr/a".into())), "eba.gov.tr");

        let mut s = AppState::sample_lab();
        s.open_edit = TextEdit::new("javascript:alert(1).x");
        let before = s.prefs.quick.len();
        s.save_typed_target();
        assert_eq!(s.prefs.quick.len(), before, "only what can be opened is saved");
    }

    #[test]
    fn moving_a_pc_onto_another_swaps_them() {
        let mut s = AppState::sample_lab();
        let plan = s.room_plan();
        assert_eq!((plan["PC-01"], plan["PC-07"]), ((0, 0), (0, 1)));
        s.move_in_room("PC-01", (0, 1));
        let plan = s.room_plan();
        assert_eq!((plan["PC-01"], plan["PC-07"]), ((0, 1), (0, 0)));
        s.move_in_room("PC-01", (99, -5));
        assert_eq!(s.room_plan()["PC-01"], (ROOM_MAX - 1, 0));
        let all: std::collections::BTreeSet<_> = s.room_plan().into_values().collect();
        assert_eq!(all.len(), s.pcs.len(), "nobody shares a seat");
    }

    #[test]
    fn an_alias_must_be_unique() {
        let mut s = AppState::sample_lab();
        s.open_tool(Tool::Alias("PC-01".into()));
        s.name_edit = TextEdit::new("pc-02");
        s.save_alias("PC-01");
        assert_eq!(s.name_of("PC-01"), "PC-01");
        s.name_edit = TextEdit::new("Kapı yanı");
        s.save_alias("PC-01");
        assert_eq!(s.name_of("PC-01"), "Kapı yanı");
        assert!(s.tool.is_none());
    }

    #[test]
    fn a_pc_that_is_gone_is_no_longer_shown_large() {
        let mut s = AppState::sample_lab();
        s.open_zoom("PC-15");
        s.zoom_step(false);
        assert_eq!(s.zoom.as_deref(), Some("PC-01"), "round at the end");
        s.zoom_step(true);
        assert_eq!(s.zoom.as_deref(), Some("PC-15"));
        let rest = s.pcs[..14].to_vec();
        s.set_pcs(rest);
        assert_eq!((s.zoom.as_deref(), s.chosen_ids()), (None, None));
    }

    #[test]
    fn a_failed_command_is_a_problem_until_it_was_seen() {
        let mut s = AppState::sample_lab();
        let alarms = s.count_of(FilterKind::Problem);
        s.pcs[0].last_result = Some(elab_server_core::hub::LastCommandResult {
            request_id: "r1".into(),
            action: "open_app".into(),
            ok: false,
            message: "bulunamadı".into(),
            at_unix: 1,
        });
        assert_eq!(s.count_of(FilterKind::Problem), alarms + 1);
        assert_eq!(s.problem_of(&s.pcs[0]).as_deref(), Some("Program açma olmadı: bulunamadı"));
        s.mark_result_seen("PC-01");
        assert_eq!(s.count_of(FilterKind::Problem), alarms);
    }
}
