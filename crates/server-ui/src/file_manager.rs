// SPDX-License-Identifier: GPL-3.0-or-later
//! File window: send files from the teacher's folders to the class, collect a folder from it, or
//! browse one student PC.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use elab_proto::messages::{FxEntry, FxOp, OverwritePolicy};
use elab_proto::sanitize_display_text;
use elab_proto::validate::{ensure_not_system_folder, split_profile_shortcut, validate_file_name};
use elab_server_core::files::{SAVE_WARNING_TEXT, STOPPED_TEXT, TransferPhase, TransferRow};
use elab_server_core::rest::{MAX_SEND_FILES, default_collect_dir};
use rune::{Color, DragPayload, El, FileDialogOptions, FileDialogResult, GrowthSpec, Mods, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use rune_kit_core::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, Progress, State, Switch, TextInput,
};

use crate::bridge::UiCommand;
use crate::icons;
use crate::model::{AppState, FreezeStatus, PcEntry, PcStatus};
use crate::theme::SettingsPalette;
use crate::views::seg_btn;

const SHORTCUTS: [&str; 3] = ["Masaüstü", "Belgeler", "İndirilenler"];
const MAX_LOCAL_ENTRIES: usize = 5000;
const MAX_RECENT: usize = 4;
const ROW_H: f32 = 28.0;
const BIG_ROW_H: f32 = 38.0;
/// Rows of the list to send that are visible without scrolling.
const BASKET_ROWS: usize = 3;
const POLICIES: [(OverwritePolicy, &str); 3] = [
    (OverwritePolicy::Rename, "Yeni adla kaydet"),
    (OverwritePolicy::Overwrite, "Üzerine yaz"),
    (OverwritePolicy::Skip, "Atla"),
];

/// The shown speed is the average of this last stretch.
const SPEED_WINDOW: Duration = Duration::from_secs(4);

/// `(moved, total)` bytes per PC.
type PcBytes = BTreeMap<String, (u64, u64)>;

/// What the teacher came to do; every mode shows only what it needs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Send,
    Collect,
    OnePc,
}

pub struct Listing {
    pub path: String,
    pub entries: Vec<FxEntry>,
    pub truncated: bool,
}

/// What the live backend knows about running and finished transfers.
#[derive(Clone, Debug, Default, Hash)]
pub struct TransferSnapshot {
    pub send_id: String,
    pub sends: BTreeMap<String, TransferRow>,
    pub collect_id: String,
    pub collects: BTreeMap<String, TransferRow>,
    pub collect_dir: String,
    pub send_bytes: PcBytes,
    pub collect_bytes: PcBytes,
    /// Files stored by the current collection.
    pub collected: usize,
    pub tick: i64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SortBy {
    #[default]
    Name,
    Modified,
    Size,
}

/// One folder view. `path` is empty on the start page (shortcuts and drives).
#[derive(Default)]
pub struct Pane {
    pub path: String,
    pub entries: Vec<FxEntry>,
    pub selected: BTreeSet<String>,
    pub loading: bool,
    pub error: Option<String>,
    truncated: bool,
    back: Vec<String>,
    forward: Vec<String>,
    pub search: TextEdit,
    sort: SortBy,
    descending: bool,
    token: u64,
}

impl Pane {
    fn child(&self, name: &str) -> String {
        join(&self.path, name)
    }

    /// Indices of the shown entries: filtered, folders first, sorted.
    fn visible(&self) -> Vec<usize> {
        let needle = self.search.text.trim().to_lowercase();
        let mut shown: Vec<usize> =
            (0..self.entries.len()).filter(|&i| self.entries[i].name.to_lowercase().contains(&needle)).collect();
        if self.path.is_empty() {
            return shown;
        }
        let entry = |i: &usize| &self.entries[*i];
        shown.sort_by_cached_key(|i| entry(i).name.to_lowercase());
        match self.sort {
            SortBy::Name => {}
            SortBy::Modified => shown.sort_by_key(|i| entry(i).modified),
            SortBy::Size => shown.sort_by_key(|i| entry(i).size),
        }
        if self.descending {
            shown.reverse();
        }
        shown.sort_by_key(|i| !entry(i).is_dir);
        shown
    }

    fn sort_by(&mut self, by: SortBy) {
        self.descending = self.sort == by && !self.descending;
        self.sort = by;
    }

    fn select_only(&mut self, name: &str) {
        self.selected = BTreeSet::from([name.to_owned()]);
    }

    fn toggle(&mut self, name: &str) {
        if !self.selected.remove(name) {
            self.selected.insert(name.to_owned());
        }
    }

    /// The dragged entry, together with the selection it belongs to.
    fn dragged(&self, name: &str) -> Vec<String> {
        if self.selected.contains(name) { self.selected.iter().cloned().collect() } else { vec![name.to_owned()] }
    }
}

fn join(dir: &str, name: &str) -> String {
    if dir.is_empty() || dir.ends_with('\\') { format!("{dir}{name}") } else { format!("{dir}\\{name}") }
}

fn parent(path: &str) -> String {
    let trimmed = path.trim_end_matches('\\');
    match trimmed.rsplit_once('\\') {
        None => String::new(),
        Some((dir, _)) if dir.ends_with(':') => format!("{dir}\\"),
        Some((dir, _)) if dir.trim_start_matches('\\').is_empty() => String::new(),
        Some((dir, _)) => dir.to_owned(),
    }
}

/// `D:\Ders\A` → (`D:`, `D:\`), (`Ders`, `D:\Ders`), (`A`, `D:\Ders\A`)
fn crumbs(path: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let mut at = path.trim_end_matches('\\').to_owned();
    while !at.is_empty() {
        let name = at.trim_end_matches('\\').rsplit('\\').next().unwrap_or_default().to_owned();
        let target = if name.ends_with(':') { format!("{name}\\") } else { at.clone() };
        out.push((name, target));
        at = parent(&at);
    }
    out.reverse();
    out
}

/// A file or folder on the list to send.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Picked {
    pub path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

impl Picked {
    fn read(path: &Path) -> Result<Self, String> {
        let shown = sanitize_display_text(&path.to_string_lossy(), 120);
        let (Some(full), Some(name)) = (path.to_str(), path.file_name().and_then(|n| n.to_str())) else {
            return Err(format!("{shown} gönderilemez; içindeki dosya ya da klasörleri seçin."));
        };
        let meta = std::fs::metadata(path).map_err(|e| format!("{shown} okunamadı: {e}"))?;
        let is_dir = meta.is_dir();
        Ok(Self { path: full.to_owned(), name: name.to_owned(), is_dir, size: if is_dir { 0 } else { meta.len() } })
    }
}

/// `path` is `dir` or lies below it.
fn is_inside(path: &str, dir: &str) -> bool {
    let dir = dir.trim_end_matches('\\');
    path.get(..dir.len()).is_some_and(|p| p.eq_ignore_ascii_case(dir))
        && matches!(path.as_bytes().get(dir.len()), None | Some(b'\\'))
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Prompt {
    NewFolder,
    Rename(String),
    Delete(Vec<String>),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LastOp {
    Send,
    Collect,
}

pub struct FileManager {
    pub local: Pane,
    pub remote: Pane,
    /// Name and path of the teacher's own folders and drives, always one click away.
    places: Vec<(String, String)>,
    pub mode: Mode,
    /// What [`Mode::Send`] sends.
    pub basket: Vec<Picked>,
    /// The PC opened in [`Mode::OnePc`].
    pub target: Option<String>,
    /// PCs left out of a class transfer.
    pub unchecked: BTreeSet<String>,
    pub class_dir: TextEdit,
    /// The folder is typed instead of picked from the buttons.
    custom_dir: bool,
    recent: Vec<String>,
    pub policy: OverwritePolicy,
    pub save_warning: bool,
    pub lock_after: bool,
    pub by_student_folder: bool,
    /// Where collected files go; `None` is the default folder.
    pub out_dir: Option<String>,
    pub prompt: Option<Prompt>,
    pub prompt_edit: TextEdit,
    /// A command was given and its answer has not arrived yet.
    pub busy: bool,
    last_op: Option<LastOp>,
    transfers: TransferSnapshot,
    /// Job that was there before the last command: its rows are not the answer to it.
    old_job: String,
    samples: VecDeque<(Instant, PcBytes)>,
    started: Option<Instant>,
    took: Duration,
    /// Finished job after which the folder view was read again.
    seen_job: String,
    /// `(went well, text)`
    pub notice: Option<(bool, String)>,
    /// Files from Explorer hover over the left (`false`) or the right (`true`) half.
    drop_hover: Option<bool>,
    next_token: u64,
}

impl Default for FileManager {
    fn default() -> Self {
        Self {
            local: Pane::default(),
            remote: Pane::default(),
            places: Vec::new(),
            mode: Mode::Send,
            basket: Vec::new(),
            target: None,
            unchecked: BTreeSet::new(),
            class_dir: TextEdit::new(SHORTCUTS[0]),
            custom_dir: false,
            recent: Vec::new(),
            policy: OverwritePolicy::Rename,
            save_warning: true,
            lock_after: false,
            by_student_folder: false,
            out_dir: None,
            prompt: None,
            prompt_edit: TextEdit::default(),
            busy: false,
            last_op: None,
            transfers: TransferSnapshot::default(),
            old_job: String::new(),
            samples: VecDeque::new(),
            started: None,
            took: Duration::ZERO,
            seen_job: String::new(),
            notice: None,
            drop_hover: None,
            next_token: 0,
        }
    }
}

fn is_open(row: &TransferRow) -> bool {
    matches!(row.phase, TransferPhase::Waiting | TransferPhase::Running(_))
}

impl FileManager {
    fn pane(&mut self, remote: bool) -> &mut Pane {
        if remote { &mut self.remote } else { &mut self.local }
    }

    fn pane_ref(&self, remote: bool) -> &Pane {
        if remote { &self.remote } else { &self.local }
    }

    /// Ticks of this half go to the list to send, which outlives a change of folder.
    fn fills_basket(&self, remote: bool) -> bool {
        self.mode == Mode::Send && !remote
    }

    fn ticked(&self, remote: bool, name: &str) -> bool {
        let pane = self.pane_ref(remote);
        if self.fills_basket(remote) {
            return self.basket.iter().any(|p| p.name == name && p.path.eq_ignore_ascii_case(&pane.child(name)));
        }
        pane.selected.contains(name)
    }

    /// Everything shown in the folder is ticked.
    fn all_ticked(&self, remote: bool, shown: &[usize]) -> bool {
        let pane = self.pane_ref(remote);
        let ticked: BTreeSet<&str> = if self.fills_basket(remote) {
            let here = |p: &&Picked| p.path.eq_ignore_ascii_case(&pane.child(&p.name));
            self.basket.iter().filter(here).map(|p| p.name.as_str()).collect()
        } else {
            pane.selected.iter().map(String::as_str).collect()
        };
        !shown.is_empty() && shown.iter().all(|&i| ticked.contains(pane.entries[i].name.as_str()))
    }

    /// The dragged entry, together with the ticked ones it belongs to.
    fn dragged(&self, remote: bool, name: &str) -> Dragged {
        let pane = self.pane_ref(remote);
        if remote {
            return Dragged::Remote(pane.dragged(name));
        }
        if self.fills_basket(remote) && self.ticked(remote, name) {
            return Dragged::Local(self.basket.iter().map(|p| p.path.clone()).collect());
        }
        let names = if self.fills_basket(remote) { vec![name.to_owned()] } else { pane.dragged(name) };
        Dragged::Local(names.iter().map(|n| pane.child(n)).collect())
    }

    /// Folder on the student PCs; a typed closing backslash means nothing.
    fn class_path(&self) -> String {
        let cut = self.class_dir.text.trim().trim_end_matches('\\');
        if cut.ends_with(':') { format!("{cut}\\") } else { cut.to_owned() }
    }

    fn preset_dirs(&self) -> impl Iterator<Item = String> + '_ {
        SHORTCUTS.iter().map(|d| (*d).to_owned()).chain(self.recent.iter().cloned())
    }

    /// The order changed after a finished transfer: its result no longer describes what is on screen.
    fn forget_result(&mut self) {
        self.notice = None;
        if !self.working() {
            self.last_op = None;
        }
    }

    fn all_rows(&self) -> &BTreeMap<String, TransferRow> {
        const NONE: &BTreeMap<String, TransferRow> = &BTreeMap::new();
        match self.last_op.filter(|_| self.answered()) {
            Some(LastOp::Send) => &self.transfers.sends,
            Some(LastOp::Collect) => &self.transfers.collects,
            None => NONE,
        }
    }

    /// The rows of the last command have replaced those of the one before.
    fn answered(&self) -> bool {
        self.job_id() != self.old_job
    }

    fn working(&self) -> bool {
        self.busy || self.running() || (self.last_op.is_some() && !self.answered())
    }

    /// The last command belongs to what is on screen: a finished collection says nothing about sending.
    fn op_shown(&self) -> bool {
        match self.mode {
            Mode::Send => self.last_op == Some(LastOp::Send),
            Mode::Collect => self.last_op == Some(LastOp::Collect),
            Mode::OnePc => self.last_op.is_some(),
        }
    }

    /// Result of the last command per PC.
    fn row(&self, pc: &str) -> Option<&TransferRow> {
        if self.op_shown() { self.all_rows().get(pc) } else { None }
    }

    fn bytes(&self) -> &PcBytes {
        if self.last_op == Some(LastOp::Collect) { &self.transfers.collect_bytes } else { &self.transfers.send_bytes }
    }

    fn note_speed(&mut self, now: Instant) {
        let bytes = self.bytes().clone();
        self.samples.push_back((now, bytes));
        // One sample older than the window stays as its start.
        while self.samples.len() > 2 && now.duration_since(self.samples[1].0) >= SPEED_WINDOW {
            self.samples.pop_front();
        }
    }

    /// Bytes per second of one PC, or of all together; `None` until it can be measured.
    fn speed(&self, pc: Option<&str>) -> Option<f64> {
        let (Some((from, old)), Some((to, new))) = (self.samples.front(), self.samples.back()) else { return None };
        let moved = |m: &PcBytes| -> u64 {
            m.iter().filter(|(id, _)| pc.is_none_or(|p| p == id.as_str())).map(|(_, (sent, _))| sent).sum()
        };
        let secs = to.duration_since(*from).as_secs_f64();
        let delta = moved(new).saturating_sub(moved(old));
        (secs >= 0.5 && delta > 0).then_some(delta as f64 / secs)
    }

    /// One line about the last command and, while it runs, its overall progress.
    fn summary(&self) -> Option<(TransferPhase, String, Option<f32>)> {
        if !self.op_shown() {
            return None;
        }
        let send = self.last_op == Some(LastOp::Send);
        let rows = self.all_rows();
        if rows.is_empty() {
            let text = if send { "Dosyalar okunuyor…" } else { "Hazırlanıyor…" };
            return self.working().then(|| (TransferPhase::Waiting, text.to_owned(), None));
        }
        let count = |phase: TransferPhase| rows.values().filter(|r| r.phase == phase).count();
        let (failed, partial) = (count(TransferPhase::Failed), count(TransferPhase::Partial));
        let (moved, total) = self.bytes().values().fold((0u64, 0u64), |(m, t), (sent, all)| (m + sent, t + all));
        if self.running() {
            if rows.values().any(|r| r.text == SAVE_WARNING_TEXT) {
                let text = "Öğrencilere kaydet uyarısı gösteriliyor; toplama 30 saniye sonra başlar.";
                return Some((TransferPhase::Waiting, text.to_owned(), None));
            }
            let finished = rows.values().filter(|r| !is_open(r)).count();
            let verb = if send { "Gönderiliyor" } else { "Alınıyor" };
            let mut text = format!("{verb}: {finished}/{} bilgisayar bitti", rows.len());
            if total > 0 {
                text.push_str(&format!(" · {} / {}", size_text(moved), size_text(total)));
            }
            if let Some(speed) = self.speed(None) {
                text.push_str(&format!(" · {}/sn", size_text(speed as u64)));
                // The other PCs of a collection have not announced their files yet.
                if send {
                    let left = (total.saturating_sub(moved) as f64 / speed).ceil() as u64;
                    text.push_str(&format!(" · kalan {}", duration_text(left)));
                }
            }
            let ratio = send.then(|| (moved as f32 / total.max(1) as f32).min(0.99));
            return Some((TransferPhase::Running(None), text, ratio));
        }
        let ok = rows.len() - failed - partial;
        let what = if send { "Gönderme" } else { "Alma" };
        if failed > 0 {
            let stopped = send && rows.values().any(|r| r.text.ends_with(STOPPED_TEXT));
            let end = if stopped { "durduruldu" } else { "bitti" };
            let text = format!("{what} {end}: {} bilgisayar tamam, {failed} başarısız.", ok + partial);
            return Some((TransferPhase::Failed, text, None));
        }
        if send {
            let secs = self.took.as_secs_f64().max(0.1);
            let text = format!(
                "Gönderme tamamlandı: {ok} bilgisayar, {}, {} ({}/sn).",
                size_text(total),
                duration_text(secs.ceil() as u64),
                size_text((total as f64 / secs) as u64)
            );
            return Some((TransferPhase::Done, text, None));
        }
        let mut text = format!("Alma tamamlandı: {} dosya.", self.transfers.collected);
        if partial == 0 {
            return Some((TransferPhase::Done, text, None));
        }
        if rows.values().any(|r| r.text.contains("alınamadı")) {
            text.push_str(" Alınamayanlar: izin verilmeyen tür, boyut ya da sayı sınırı veya açık dosya.");
        }
        Some((TransferPhase::Partial, text, None))
    }

    fn running(&self) -> bool {
        self.all_rows().values().any(is_open)
    }

    fn failed_count(&self) -> usize {
        self.all_rows().values().filter(|r| r.phase == TransferPhase::Failed).count()
    }

    fn job_id(&self) -> &str {
        match self.last_op {
            Some(LastOp::Send) => &self.transfers.send_id,
            Some(LastOp::Collect) => &self.transfers.collect_id,
            None => "",
        }
    }
}

impl AppState {
    /// The window was opened: PCs that are not selected in the main view start unchecked.
    pub fn files_opened(&mut self) {
        self.files.unchecked = if self.selected_ids.is_empty() {
            BTreeSet::new()
        } else {
            self.pcs.iter().map(|p| p.id.clone()).filter(|id| !self.selected_ids.contains(id)).collect()
        };
        let local = &self.files.local;
        let first = local.path.is_empty() && local.entries.is_empty();
        let path = if first { SHORTCUTS[0].to_owned() } else { local.path.clone() };
        self.load_folder(false, path);
        if self.files.places.is_empty() {
            let own = |name: &str| split_profile_shortcut(name).and_then(|(kind, _)| crate::capture::known_folder(kind));
            self.files.places =
                SHORTCUTS.iter().map(|&n| (n.to_owned(), own(n).unwrap_or_else(|| n.to_owned()))).collect();
        }
        if let Some(b) = &self.bridge {
            // The start page holds the drives; no pane waits for token 0.
            b.send(UiCommand::ListFolder { host_id: None, path: String::new(), token: 0 });
        }
    }

    /// Puts files and folders on the list to send; what cannot be added is told.
    pub fn add_to_basket(&mut self, paths: &[PathBuf]) {
        self.put_in_basket(paths.iter().map(|p| Picked::read(p)));
    }

    fn put_in_basket(&mut self, items: impl Iterator<Item = Result<Picked, String>>) {
        self.files.forget_result();
        let mut refused = Vec::new();
        for item in items {
            if self.files.basket.len() >= MAX_SEND_FILES {
                refused.push(format!("Listeye en çok {MAX_SEND_FILES} öğe eklenebilir."));
                continue;
            }
            match item {
                Err(e) => refused.push(e),
                Ok(new) => match self.files.basket.iter().find(|p| p.name.to_lowercase() == new.name.to_lowercase()) {
                    Some(old) if old.path.eq_ignore_ascii_case(&new.path) => {}
                    // Both would land under the same name.
                    Some(_) => refused.push(format!("Listede zaten \"{}\" adlı bir öğe var.", sanitize_display_text(&new.name, 80))),
                    None => self.files.basket.push(new),
                },
            }
        }
        if let Some(first) = refused.first() {
            let more = refused.len() - 1;
            let msg = if more > 0 { format!("{first} ({more} öğe daha eklenemedi)") } else { first.clone() };
            self.files_notice(false, msg);
        }
    }

    fn tick(&mut self, remote: bool, name: &str) {
        if !self.files.fills_basket(remote) {
            return self.files.pane(remote).toggle(name);
        }
        let pane = &self.files.local;
        let path = pane.child(name);
        if self.files.ticked(remote, name) {
            self.files.basket.retain(|p| !p.path.eq_ignore_ascii_case(&path));
            return self.files.forget_result();
        }
        let Some(e) = pane.entries.iter().find(|e| e.name == name) else { return };
        let new = Picked { path, name: e.name.clone(), is_dir: e.is_dir, size: e.size };
        self.put_in_basket(std::iter::once(Ok(new)));
    }

    /// Ticks everything the folder shows, or clears those ticks.
    fn tick_all(&mut self, remote: bool) {
        let pane = self.files.pane_ref(remote);
        let shown = pane.visible();
        let all = self.files.all_ticked(remote, &shown);
        let items: Vec<Picked> = shown
            .iter()
            .map(|&i| &pane.entries[i])
            .map(|e| Picked { path: pane.child(&e.name), name: e.name.clone(), is_dir: e.is_dir, size: e.size })
            .collect();
        match (self.files.fills_basket(remote), all) {
            (true, true) => {
                let gone: BTreeSet<String> = items.into_iter().map(|p| p.path.to_lowercase()).collect();
                self.files.basket.retain(|p| !gone.contains(&p.path.to_lowercase()));
                self.files.forget_result();
            }
            (true, false) => self.put_in_basket(items.into_iter().map(Ok)),
            (false, true) => self.files.pane(remote).selected.retain(|n| !items.iter().any(|p| &p.name == n)),
            (false, false) => self.files.pane(remote).selected.extend(items.into_iter().map(|p| p.name)),
        }
    }

    fn hover_files(&mut self, right: bool, over: bool) {
        if over {
            self.files.drop_hover = Some(right);
        } else if self.files.drop_hover == Some(right) {
            self.files.drop_hover = None;
        }
    }

    fn all_targets_checked(&self) -> bool {
        self.pcs.iter().filter(|p| p.status != PcStatus::Offline).all(|p| !self.files.unchecked.contains(&p.id))
    }

    /// Online PCs the next transfer goes to.
    pub fn files_targets(&self) -> Vec<String> {
        self.pcs
            .iter()
            .filter(|p| p.status != PcStatus::Offline)
            .map(|p| p.id.clone())
            .filter(|id| match self.files.mode {
                Mode::OnePc => self.files.target.as_ref() == Some(id),
                _ => !self.files.unchecked.contains(id),
            })
            .collect()
    }

    pub fn files_notice(&mut self, ok: bool, message: String) {
        self.files.notice = Some((ok, message));
    }

    fn send_file_command(&mut self, cmd: UiCommand) -> bool {
        match &self.bridge {
            Some(b) => b.send(cmd),
            None => self.files.notice = Some((false, "Önizleme kipinde dosya işlemi yapılmaz.".into())),
        }
        self.bridge.is_some()
    }

    fn load_folder(&mut self, remote: bool, path: String) {
        let host_id = if remote { self.files.target.clone() } else { None };
        if remote && host_id.is_none() {
            return;
        }
        self.files.next_token += 1;
        let token = self.files.next_token;
        let pane = self.files.pane(remote);
        pane.token = token;
        pane.error = None;
        if let Some(b) = &self.bridge {
            pane.loading = true;
            b.send(UiCommand::ListFolder { host_id, path, token });
        }
    }

    pub fn folder_loaded(&mut self, remote: bool, token: u64, listing: Result<Listing, String>) {
        if !remote
            && let Ok(start) = listing.as_ref()
            && start.path.is_empty()
        {
            let drives = start.entries.iter().filter(|e| e.name.ends_with('\\'));
            let drives = drives.map(|e| (format!("Disk {}", e.name.trim_end_matches('\\')), e.name.clone()));
            self.files.places.truncate(SHORTCUTS.len());
            self.files.places.extend(drives);
        }
        let pane = self.files.pane(remote);
        if pane.token != token {
            return; // Another folder or PC was opened meanwhile.
        }
        pane.loading = false;
        match listing {
            Ok(l) => {
                pane.selected.retain(|n| pane.path == l.path && l.entries.iter().any(|e| &e.name == n));
                pane.path = l.path;
                pane.entries = l.entries;
                pane.truncated = l.truncated;
            }
            Err(e) => {
                pane.error = Some(e);
                // Still in the old folder: "Geri" and "İleri" must not lead to where we are.
                for history in [&mut pane.back, &mut pane.forward] {
                    if history.last() == Some(&pane.path) {
                        history.pop();
                    }
                }
                // Without a desktop the window still has to start somewhere: at the drives.
                if !remote && pane.path.is_empty() && pane.entries.is_empty() {
                    match list_local("") {
                        Ok(l) => pane.entries = l.entries,
                        Err(e) => pane.error = Some(e),
                    }
                }
            }
        }
    }

    pub fn open_folder(&mut self, remote: bool, path: String) {
        let pane = self.files.pane(remote);
        let from = pane.path.clone();
        if from != path {
            // The same again if another folder is opened before the first one has answered.
            if pane.back.last() != Some(&from) {
                pane.back.push(from);
            }
            pane.forward.clear();
        }
        pane.selected.clear();
        pane.search = TextEdit::default();
        self.files.prompt = self.files.prompt.take().filter(|_| !remote);
        self.load_folder(remote, path);
    }

    fn go_history(&mut self, remote: bool, forward: bool) {
        let pane = self.files.pane(remote);
        let (from, to) =
            if forward { (&mut pane.forward, &mut pane.back) } else { (&mut pane.back, &mut pane.forward) };
        let Some(path) = from.pop() else { return };
        to.push(pane.path.clone());
        pane.selected.clear();
        pane.search = TextEdit::default();
        self.files.prompt = self.files.prompt.take().filter(|_| !remote);
        self.load_folder(remote, path);
    }

    pub fn set_files_mode(&mut self, mode: Mode) {
        self.files.mode = mode;
        self.files.drop_hover = None;
        self.files.prompt = None;
        self.files.notice = None;
    }

    /// Opens the disk of one PC, or (`None`) the list to choose one from.
    pub fn choose_files_target(&mut self, target: Option<String>) {
        self.open_pc(target, SHORTCUTS[0].to_owned());
    }

    fn open_pc(&mut self, target: Option<String>, dir: String) {
        self.set_files_mode(Mode::OnePc);
        // A new pane also drops the answer the previous PC still owes.
        self.files.remote = Pane::default();
        self.files.target = target;
        self.load_folder(true, dir);
    }

    fn begin_transfer(&mut self, op: LastOp, cmd: UiCommand) {
        self.files.notice = None;
        if self.send_file_command(cmd) {
            let fm = &mut self.files;
            fm.busy = true;
            fm.last_op = Some(op);
            fm.old_job = fm.job_id().to_owned();
            fm.samples.clear();
            fm.started = None;
        }
    }

    pub fn send_selected(&mut self) {
        let fm = &self.files;
        if fm.mode == Mode::Send {
            let paths = fm.basket.iter().map(|p| p.path.clone()).collect();
            return self.send_paths(paths);
        }
        let paths = fm.local.selected.iter().map(|n| fm.local.child(n)).collect();
        self.send_paths(paths);
    }

    pub fn send_paths(&mut self, paths: Vec<String>) {
        if self.files.mode == Mode::Collect {
            return self.files_notice(false, "Dosya göndermek için \"Sınıfa gönder\" sekmesine geçin.".into());
        }
        if self.files.mode == Mode::OnePc && self.files.target.is_none() {
            return self.files_notice(false, "Önce sağdan bir bilgisayar seçin.".into());
        }
        if self.files.working() {
            return self.files_notice(false, "Önceki aktarım sürüyor; bitmesini bekleyin.".into());
        }
        if self.files.remote.loading {
            return self.files_notice(false, "Sağdaki klasör açılıyor; bir an bekleyin.".into());
        }
        if paths.is_empty() {
            return self.files_notice(false, "Önce gönderilecek dosya ya da klasörü seçin.".into());
        }
        let one_pc = self.files.mode == Mode::OnePc;
        let to = if one_pc { self.files.remote.path.clone() } else { self.files.class_path() };
        if to.is_empty() {
            return self.files_notice(false, "Dosyaların gideceği klasörü seçin.".into());
        }
        let targets = self.files_targets();
        if targets.is_empty() {
            return self.files_notice(false, "Gönderilecek çevrimiçi bilgisayar yok.".into());
        }
        if !one_pc {
            self.remember_folder(&to);
        }
        let policy = self.files.policy;
        self.begin_transfer(LastOp::Send, UiCommand::SendFiles { to, paths, policy, target_host_ids: targets });
    }

    fn remember_folder(&mut self, dir: &str) {
        // From now on the typed folder is one of the buttons.
        self.files.custom_dir = false;
        let recent = &mut self.files.recent;
        if SHORTCUTS.contains(&dir) {
            return;
        }
        recent.retain(|d| !d.eq_ignore_ascii_case(dir));
        recent.insert(0, dir.to_owned());
        recent.truncate(MAX_RECENT);
    }

    pub fn retry_failed(&mut self) {
        if !self.files.working() {
            self.begin_transfer(LastOp::Send, UiCommand::RetrySend);
        }
    }

    /// A send to three PCs that is under way, to look at the window without a class.
    #[cfg(any(test, debug_assertions))]
    pub fn show_running_send(&mut self) {
        self.open_files_modal();
        let fm = &mut self.files;
        let item = |name: &str, size| Picked { path: format!(r"D:\Ders\{name}"), name: name.into(), is_dir: false, size };
        fm.basket = vec![item("Ders videosu.mp4", 3 << 30), item("Ödev.docx", 48_000)];
        fm.last_op = Some(LastOp::Send);
        fm.transfers.send_id = "örnek".into();
        let total = (3 << 30) + 48_000;
        for (id, percent) in [("PC-01", 100u64), ("PC-02", 64), ("PC-03", 31)] {
            let done = percent == 100;
            let phase = if done { TransferPhase::Done } else { TransferPhase::Running(Some(percent as u8)) };
            let text = if done { "2 dosya".to_owned() } else { format!("%{percent}") };
            fm.transfers.sends.insert(id.into(), TransferRow { phase, text });
            fm.transfers.send_bytes.insert(id.into(), (total / 100 * percent, total));
        }
    }

    pub fn stop_send(&mut self) {
        self.send_file_command(UiCommand::StopSend);
    }

    /// Class: collects the folder of every checked PC. One PC: takes the selection.
    pub fn take_files(&mut self) {
        let names = self.files.remote.selected.iter().cloned().collect();
        self.take_names(names);
    }

    fn take_names(&mut self, names: Vec<String>) {
        if self.files.working() {
            return self.files_notice(false, "Önceki aktarım sürüyor; bitmesini bekleyin.".into());
        }
        let cmd = if self.files.mode == Mode::OnePc {
            let Some(host_id) = self.files.target.clone() else {
                return self.files_notice(false, "Önce sağdan bir bilgisayar seçin.".into());
            };
            if names.is_empty() {
                return self.files_notice(false, "Sağdan alınacak dosya ya da klasörü seçin.".into());
            }
            if self.files.local.path.is_empty() {
                return self.files_notice(false, "Solda dosyaların ineceği klasörü açın.".into());
            }
            UiCommand::FetchFiles {
                host_id,
                source_dir: self.files.remote.path.clone(),
                names,
                out_dir: self.files.local.path.clone(),
            }
        } else {
            let from = self.files.class_path();
            let targets = self.files_targets();
            if from.is_empty() || targets.is_empty() {
                return self.files_notice(false, "Klasörü ve en az bir açık bilgisayarı seçin.".into());
            }
            self.remember_folder(&from);
            UiCommand::CollectFiles {
                from,
                out_dir: self.files.out_dir.clone(),
                by_student_folder: self.files.by_student_folder,
                save_warning: self.files.save_warning,
                lock_after: self.files.lock_after,
                target_host_ids: targets,
            }
        };
        self.begin_transfer(LastOp::Collect, cmd);
    }

    /// Answer of the Windows folder picker; a cancelled one changes nothing.
    fn out_dir_picked(&mut self, answer: FileDialogResult) {
        match answer {
            Ok(None) => {}
            Ok(Some(path)) => match path.to_str().filter(|p| ensure_not_system_folder(p).is_ok()) {
                Some(dir) => {
                    self.files.out_dir = Some(dir.to_owned());
                    self.files.notice = None;
                }
                None => self.files_notice(
                    false,
                    "Bu klasöre kaydedilemez. Belgeler'den ya da D: gibi bir diskten klasör seçin; ağ ve Windows klasörleri olmaz.".into(),
                ),
            },
            Err(e) => self.files_notice(false, format!("Klasör seçme penceresi açılamadı: {e}")),
        }
    }

    /// The backend accepted (with the local files it had to leave out) or refused a transfer.
    pub fn transfer_dispatched(&mut self, result: Result<Vec<String>, String>) {
        self.files.busy = false;
        match result {
            Ok(left_out) if left_out.is_empty() => {}
            Ok(left_out) => {
                let more = left_out.len().saturating_sub(3);
                let mut msg = format!("Gönderilmeyen: {}", left_out[..left_out.len() - more].join("; "));
                if more > 0 {
                    msg.push_str(&format!("; ve {more} öğe daha"));
                }
                self.files_notice(false, msg);
            }
            Err(e) => {
                self.files.last_op = None;
                self.files_notice(false, e);
            }
        }
    }

    pub fn transfers_updated(&mut self, transfers: TransferSnapshot) {
        self.files.transfers = transfers;
        let fm = &mut self.files;
        if fm.job_id().is_empty() || !fm.answered() || fm.seen_job == fm.job_id() {
            return;
        }
        let now = Instant::now();
        let started = *fm.started.get_or_insert(now);
        fm.note_speed(now);
        if fm.running() {
            return;
        }
        fm.took = now.duration_since(started);
        // Finished: show the new files where they arrived.
        self.files.seen_job = self.files.job_id().to_owned();
        let remote = self.files.last_op == Some(LastOp::Send);
        if self.files_modal_open && self.files.mode == Mode::OnePc {
            let path = self.files.pane(remote).path.clone();
            self.load_folder(remote, path);
        }
    }

    pub fn ask_prompt(&mut self, prompt: Prompt) {
        let name = if let Prompt::Rename(name) = &prompt { name.as_str() } else { "" };
        self.files.prompt_edit = TextEdit::new(name);
        self.files.prompt = Some(prompt);
        self.files.notice = None;
    }

    pub fn confirm_prompt(&mut self) {
        let (Some(prompt), Some(host_id)) = (self.files.prompt.clone(), self.files.target.clone()) else { return };
        let name = self.files.prompt_edit.text.trim().to_owned();
        if !matches!(prompt, Prompt::Delete(_)) && validate_file_name(&name).is_err() {
            return self.files_notice(false, "Bu ad kullanılamaz.".into());
        }
        let pane = &self.files.remote;
        let ops: Vec<FxOp> = match prompt {
            Prompt::NewFolder => vec![FxOp::NewFolder { parent: pane.path.clone(), name }],
            Prompt::Rename(old) => vec![FxOp::Rename { path: pane.child(&old), new_name: name }],
            Prompt::Delete(names) => names.iter().map(|n| FxOp::Delete { path: pane.child(n) }).collect(),
        };
        self.files.prompt = None;
        self.files.notice = None;
        for op in ops {
            if !self.send_file_command(UiCommand::ChangeFiles { host_id: host_id.clone(), op }) {
                break;
            }
        }
    }

    pub fn remote_changed(&mut self, host_id: &str, result: Result<(), String>) {
        if self.files.target.as_deref() != Some(host_id) {
            return;
        }
        if let Err(e) = result {
            self.files_notice(false, e);
        }
        let path = self.files.remote.path.clone();
        self.load_folder(true, path);
    }

    fn toggle_all_targets(&mut self) {
        let all = self.all_targets_checked();
        self.files.unchecked.clear();
        if all {
            self.files.unchecked = self.pcs.iter().map(|p| p.id.clone()).collect();
        }
    }
}

/// Folders and files of the teacher PC; an empty path gives the shortcuts and drives.
pub fn list_local(path: &str) -> Result<Listing, String> {
    if path.is_empty() {
        let drives = ('A'..='Z').map(|d| format!("{d}:\\")).filter(|d| Path::new(d).is_dir());
        let entries = SHORTCUTS
            .into_iter()
            .map(str::to_owned)
            .chain(drives)
            .map(|name| FxEntry { name, is_dir: true, size: 0, modified: 0 })
            .collect();
        return Ok(Listing { path: String::new(), entries, truncated: false });
    }
    let dir = match split_profile_shortcut(path) {
        Some((kind, "")) => crate::capture::known_folder(kind).ok_or("klasör bulunamadı")?,
        _ => path.to_owned(),
    };
    let mut entries = Vec::new();
    let mut truncated = false;
    for entry in std::fs::read_dir(&dir).map_err(|e| format!("klasör açılamadı: {e}"))?.flatten() {
        // Follows links, so that a linked folder opens like in Explorer.
        let (Ok(meta), Ok(name)) = (std::fs::metadata(entry.path()), entry.file_name().into_string()) else {
            continue;
        };
        if is_hidden(&entry) {
            continue;
        }
        if entries.len() >= MAX_LOCAL_ENTRIES {
            truncated = true;
            break;
        }
        let modified = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(std::time::UNIX_EPOCH).ok())
            .map_or(0, |d| d.as_secs() as i64);
        let is_dir = meta.is_dir();
        entries.push(FxEntry { name, is_dir, size: if is_dir { 0 } else { meta.len() }, modified });
    }
    Ok(Listing { path: dir, entries, truncated })
}

#[cfg(windows)]
fn is_hidden(entry: &std::fs::DirEntry) -> bool {
    use std::os::windows::fs::MetadataExt as _;
    const HIDDEN_OR_SYSTEM: u32 = 0x2 | 0x4;
    entry.metadata().is_ok_and(|m| m.file_attributes() & HIDDEN_OR_SYSTEM != 0)
}

#[cfg(not(windows))]
fn is_hidden(_entry: &std::fs::DirEntry) -> bool {
    false
}

pub fn open_in_explorer(path: &str) -> Result<(), String> {
    let dir = PathBuf::from(path);
    if !dir.is_absolute() || !dir.is_dir() {
        return Err("Klasör bulunamadı; silinmiş ya da taşınmış olabilir.".into());
    }
    let explorer = std::env::var_os("SystemRoot").map(PathBuf::from).ok_or("Windows klasörü bulunamadı")?;
    std::process::Command::new(explorer.join("explorer.exe"))
        .arg(dir)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("Klasör açılamadı: {e}"))
}

/// Files dragged inside the window.
enum Dragged {
    Local(Vec<String>),
    Remote(Vec<String>),
}

fn size_text(bytes: u64) -> String {
    match bytes {
        0..1024 => format!("{bytes} B"),
        1024..1_048_576 => format!("{} KB", bytes.div_ceil(1024)),
        1_048_576..1_073_741_824 => format!("{:.1} MB", bytes as f64 / 1_048_576.0).replace('.', ","),
        _ => format!("{:.1} GB", bytes as f64 / 1_073_741_824.0).replace('.', ","),
    }
}

fn duration_text(secs: u64) -> String {
    if secs < 60 { format!("{secs} sn") } else { format!("{} dk {} sn", secs / 60, secs % 60) }
}

fn time_text(unix: i64) -> String {
    chrono::DateTime::from_timestamp(unix, 0)
        .filter(|_| unix > 0)
        .map(|t| t.with_timezone(&chrono::Local).format("%d.%m.%Y %H:%M").to_string())
        .unwrap_or_default()
}

fn icon_btn(
    key: String,
    ic: &'static rune::Icon,
    label: &'static str,
    enabled: bool,
    k: &Kit,
    f: impl Fn(&mut AppState) + 'static,
) -> El {
    let color = if enabled { k.c.text_base } else { k.c.text_faint };
    let b = row()
        .key(key)
        .role("button")
        .label(label.to_owned())
        .focusable(enabled)
        .disabled(!enabled)
        .size(26.0, 26.0)
        .center()
        .radius(6.0)
        .on_press(move |st: &mut AppState| f(st))
        .child(icon(ic, 14.0).color(color));
    k.surface_state(b, State::Rest, Color::TRANSPARENT, k.c.hover, k.c.pressed, enabled)
}

fn button(key: &str, label: impl Into<String>, variant: ButtonVariant, off: bool, k: &Kit, f: impl Fn(&mut AppState) + 'static) -> El {
    Button::new(label.into())
        .variant(variant)
        .control_size(ControlSize::Small)
        .disabled(off)
        .on_press(move |st: &mut AppState| f(st))
        .build(k)
        .key(key.to_owned())
}

fn note(message: impl Into<String>, color: Color, k: &Kit) -> El {
    row().w_full().px(14.0).py(12.0).child(text(message.into()).font(k.ty.small).color(color).wrap())
}

fn entry_row(fm: &FileManager, remote: bool, e: &FxEntry, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let pane = fm.pane_ref(remote);
    let to_basket = fm.fills_basket(remote);
    let side = if remote { "r" } else { "l" };
    let root = pane.path.is_empty();
    let selected = fm.ticked(remote, &e.name);
    let ic = match (e.is_dir, root && e.name.ends_with('\\')) {
        (_, true) => &icons::DRIVE,
        (true, _) => &icons::FOLDER,
        (false, _) => &icons::FILE,
    };
    let (pick, add, twice, open, drag) =
        (e.name.clone(), e.name.clone(), e.name.clone(), pane.child(&e.name), e.name.clone());
    let is_dir = e.is_dir;
    let mut item = row()
        .role("option")
        .label(sanitize_display_text(&e.name, 255))
        .focusable(true)
        .w_full()
        .h(ROW_H)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .on_press(move |st: &mut AppState| {
            match (root, to_basket) {
                (true, _) => {}
                (_, false) => st.files.pane(remote).select_only(&pick),
                // A folder is only ticked with its box: the click may be the first half of opening it.
                (_, true) if is_dir => {}
                (_, true) => st.tick(remote, &pick),
            }
        })
        .on_press_with(Mods::CTRL, move |st: &mut AppState| {
            if !root {
                st.tick(remote, &add);
            }
        })
        .on_double_press(move |st: &mut AppState| {
            if is_dir {
                st.open_folder(remote, open.clone());
            } else if to_basket && !st.files.ticked(remote, &twice) {
                // Both clicks ticked and unticked it again.
                st.tick(remote, &twice);
            }
        });
    if !root {
        let tick = e.name.clone();
        item = item
            .on_drag_payload(move |st: &AppState| {
                Some(DragPayload::new(st.files.dragged(remote, &drag)))
            })
            .drag_preview_label(sanitize_display_text(&e.name, 60))
            .child(
                Checkbox::new(selected)
                    .label(sanitize_display_text(&e.name, 255))
                    .hide_label()
                    .on_toggle(move |st: &mut AppState| st.tick(remote, &tick))
                    .build(k)
                    .key(format!("fm-tick-{side}-{}", e.name)),
            );
    }
    item = item
        .child(icon(ic, 14.0).color(if is_dir { sp.accent } else { c.text_muted }))
        .child(
            text(sanitize_display_text(&e.name, 255)).font(k.ty.small).color(c.text_base).truncate().grow(1.0).min_w(0.0),
        );
    if !root {
        item = item
            .child(text(time_text(e.modified)).font(k.ty.small).color(c.text_faint).w(COL_TIME))
            .child(
                text(if is_dir { String::new() } else { size_text(e.size) })
                    .font(k.ty.small)
                    .color(c.text_faint)
                    .w(COL_SIZE),
            );
    }
    let bg = if selected { sp.row_active_bg } else { Color::TRANSPARENT };
    k.surface_state(item, State::Rest, bg, c.hover, c.pressed, true)
}

const COL_TIME: f32 = 104.0;
const COL_SIZE: f32 = 58.0;

/// The teacher's folders and drives beside the folder list.
fn places_view(fm: &FileManager, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let here = &fm.local.path;
    let inside = fm.places.iter().filter(|(_, path)| is_inside(here, path));
    let current = inside.max_by_key(|(_, path)| path.len()).map(|(_, path)| path);
    let mut list = col()
        .key("fm-places")
        .w(126.0)
        .h_full()
        .min_h(0.0)
        .px(6.0)
        .py(4.0)
        .gap(1.0)
        .scroll(ScrollSpec { stick_bottom: false });
    for (name, path) in &fm.places {
        let active = current == Some(path);
        let ic = match (name.as_str(), path.ends_with('\\')) {
            (_, true) => &icons::DRIVE,
            (n, _) if n == SHORTCUTS[0] => &icons::MONITOR,
            _ => &icons::FOLDER,
        };
        let target = path.clone();
        let place = row()
            .key(format!("fm-place-{name}"))
            .role("link")
            .label(name.clone())
            .focusable(true)
            .w_full()
            .h(ROW_H)
            .px(8.0)
            .gap(8.0)
            .center_y()
            .radius(5.0)
            .on_press(move |st: &mut AppState| st.open_folder(false, target.clone()))
            .child(icon(ic, 14.0).color(if active { sp.accent } else { c.text_muted }))
            .child(
                text(name.clone())
                    .font(if active { k.ty.small_medium } else { k.ty.small })
                    .color(c.text_base)
                    .truncate()
                    .grow(1.0)
                    .min_w(0.0),
            );
        let bg = if active { sp.row_active_bg } else { Color::TRANSPARENT };
        list = list.child(k.surface_state(place, State::Rest, bg, c.hover, c.pressed, true));
    }
    list
}

fn pane_view(fm: &FileManager, remote: bool, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let pane = fm.pane_ref(remote);
    let to_basket = fm.fills_basket(remote);
    let side = if remote { "r" } else { "l" };
    let at_root = pane.path.is_empty();
    let up = parent(&pane.path);
    let here = pane.path.clone();

    let mut path_row = row().grow(1.0).min_w(0.0).gap(2.0).center_y();
    let all = crumbs(&pane.path);
    let hidden = all.len().saturating_sub(3);
    if at_root {
        path_row = path_row.child(text("Bilgisayar").font(k.ty.small_medium).color(c.text_base));
    }
    if hidden > 0 {
        path_row = path_row.child(text("… ›").font(k.ty.small).color(c.text_faint));
    }
    for (n, (name, target)) in all.into_iter().enumerate().skip(hidden) {
        if n > hidden {
            path_row = path_row.child(text("›").font(k.ty.small).color(c.text_faint));
        }
        let crumb = row()
            .key(format!("fm-crumb-{side}-{n}"))
            .role("link")
            .label(sanitize_display_text(&name, 255))
            .min_w(0.0)
            .px(4.0)
            .py(2.0)
            .radius(4.0)
            .hover_fill(c.hover)
            .cursor(rune::Cursor::Pointer)
            .on_press(move |st: &mut AppState| st.open_folder(remote, target.clone()))
            .child(text(sanitize_display_text(&name, 60)).font(k.ty.small_medium).color(c.text_base).truncate());
        path_row = path_row.child(crumb);
    }

    let toolbar = row()
        .w_full()
        .h(36.0)
        .px(8.0)
        .gap(2.0)
        .center_y()
        .child(icon_btn(format!("fm-back-{side}"), &icons::BACK, "Geri", !pane.back.is_empty(), k, move |st| {
            st.go_history(remote, false);
        }))
        .child(icon_btn(format!("fm-fwd-{side}"), &icons::FORWARD, "İleri", !pane.forward.is_empty(), k, move |st| {
            st.go_history(remote, true);
        }))
        .child(icon_btn(format!("fm-up-{side}"), &icons::UP, "Üst klasör", !at_root, k, move |st| {
            st.open_folder(remote, up.clone());
        }))
        .child(icon_btn(format!("fm-reload-{side}"), &icons::REFRESH, "Yenile", true, k, move |st| {
            st.load_folder(remote, here.clone());
        }))
        .child(path_row)
        .child(
            TextInput::new(&pane.search)
                .text_style(k.ty.small)
                .label("Klasörde ara")
                .placeholder("Ara")
                .width(None)
                .clear_button()
                .on_edit(move |st: &mut AppState| &mut st.files.pane(remote).search)
                .build(k)
                .w(118.0)
                .key(format!("fm-search-{side}")),
        );

    let head = |label: &'static str, by: SortBy| {
        let arrow = match (pane.sort == by, pane.descending) {
            (false, _) => "",
            (true, false) => " ▲",
            (true, true) => " ▼",
        };
        row()
            .key(format!("fm-sort-{side}-{by:?}"))
            .role("button")
            .label(format!("{label} sırala"))
            .cursor(rune::Cursor::Pointer)
            .on_press(move |st: &mut AppState| st.files.pane(remote).sort_by(by))
            .child(text(format!("{label}{arrow}")).font(k.ty.small).color(c.text_faint))
    };
    let shown = Rc::new(pane.visible());
    let mut list = col()
        .key(format!("fm-list-{side}-{}", pane.path))
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(4.0)
        .scroll(ScrollSpec { stick_bottom: false });
    if let Some(e) = &pane.error {
        list = list.child(note(e.clone(), c.danger.fg, k));
    } else if pane.loading && pane.entries.is_empty() {
        list = list.child(note("Açılıyor…", c.text_faint, k));
    } else if shown.is_empty() {
        let msg = if pane.entries.is_empty() { "Bu klasör boş." } else { "Aramaya uyan öğe yok." };
        list = list.child(note(msg, c.text_faint, k));
    } else {
        let (keys, rows, kit) = (shown.clone(), shown.clone(), k.clone());
        list = list.child(
            col().w_full().key(format!("fm-rows-{side}")).growth(GrowthSpec::default()).virtual_rows(
                shown.len(),
                ROW_H,
                move |st: &AppState, i| {
                    let pane = st.files.pane_ref(remote);
                    keys.get(i).and_then(|&n| pane.entries.get(n)).map_or("", |e| e.name.as_str()).into()
                },
                move |st: &AppState, i| {
                    match rows.get(i).and_then(|&n| st.files.pane_ref(remote).entries.get(n)) {
                        Some(e) => entry_row(&st.files, remote, e, sp, &kit),
                        None => el(),
                    }
                },
            ),
        );
    }
    let bytes: u64 = pane.entries.iter().filter(|e| pane.selected.contains(&e.name)).map(|e| e.size).sum();
    let mut status = match pane.selected.len() {
        _ if to_basket => String::new(), // The list below counts what is ticked.
        0 => format!("{} öğe", shown.len()),
        n if bytes > 0 => format!("{n} öğe seçili · {}", size_text(bytes)),
        n => format!("{n} öğe seçili"),
    };
    if pane.truncated {
        status.push_str(if status.is_empty() { "Klasör" } else { " · klasör" });
        status.push_str(" çok kalabalık, hepsi gösterilmiyor");
    }

    let mut view = col().grow(1.0).min_w(0.0).h_full().min_h(0.0);
    if !at_root {
        view = view.child(
            row()
                .w_full()
                .h(24.0)
                .px(14.0)
                .gap(8.0)
                .center_y()
                .child(
                    Checkbox::new(fm.all_ticked(remote, &shown))
                        .label("Klasördekilerin tümünü işaretle")
                        .hide_label()
                        .on_toggle(move |st: &mut AppState| st.tick_all(remote))
                        .build(k)
                        .key(format!("fm-tick-all-{side}")),
                )
                .child(head("Ad", SortBy::Name).grow(1.0))
                .child(head("Değiştirme", SortBy::Modified).w(COL_TIME))
                .child(head("Boyut", SortBy::Size).w(COL_SIZE)),
        );
    }
    view = view.child(list);
    if !status.is_empty() {
        view = view.child(
            row().w_full().h(24.0).px(14.0).center_y().child(text(status).font(k.ty.small).color(c.text_faint)),
        );
    }
    let mut body = row().w_full().grow(1.0).min_h(0.0);
    if !remote {
        body = body
            .child(places_view(fm, sp, k))
            .child(el().w(1.0).h_full().fill(sp.divider).a11y_hidden());
    }
    col().w_full().grow(1.0).min_h(0.0).child(toolbar).child(body.child(view))
}

fn heading(label: impl Into<String>, k: &Kit) -> El {
    text(label.into()).font(k.ty.ui_medium).color(k.c.text_base)
}

fn hint(label: impl Into<String>, k: &Kit) -> El {
    text(label.into()).font(k.ty.small).color(k.c.text_muted).wrap()
}

fn divider(sp: SettingsPalette) -> El {
    el().w_full().h(1.0).fill(sp.divider).a11y_hidden()
}

/// Numbered question: the numbers lead through the window.
fn step(n: u8, label: &'static str, sp: SettingsPalette, k: &Kit) -> El {
    let badge = row()
        .size(20.0, 20.0)
        .center()
        .radius(10.0)
        .fill(sp.accent)
        .child(text(n.to_string()).font(k.ty.small_medium).color(sp.badge_fg));
    row().gap(9.0).center_y().child(badge).child(heading(label, k))
}

fn card(bg: Color, sp: SettingsPalette) -> El {
    col().grow(1.0).flex_basis(0.0).min_w(0.0).h_full().min_h(0.0).radius(10.0).fill(bg).border(1.0, sp.card_border)
}

/// Centered message of a list that has nothing to show.
fn no_pc_on(k: &Kit) -> El {
    col()
        .w_full()
        .center()
        .gap(6.0)
        .px(16.0)
        .py(48.0)
        .child(icon(&icons::MONITOR, 28.0).color(k.c.text_faint))
        .child(heading("Açık bilgisayar yok", k))
        .child(hint("Öğrenci bilgisayarları açılınca burada kendiliğinden görünür.", k))
}

/// Online PCs first, so that switched off ones do not hide them.
fn online_first(s: &AppState) -> (Vec<&PcEntry>, Vec<&PcEntry>) {
    s.pcs.iter().partition(|p| p.status != PcStatus::Offline)
}

/// Switched off PCs share one line instead of a row each.
fn offline_line(offline: &[&PcEntry], k: &Kit) -> Option<El> {
    if offline.is_empty() {
        return None;
    }
    let names = offline.iter().map(|p| p.name()).collect::<Vec<_>>().join(", ");
    let line = text(format!("Kapalı ({}): {names}", offline.len())).font(k.ty.small).color(k.c.text_faint).wrap();
    Some(row().w_full().px(10.0).py(10.0).child(line))
}

fn pc_picker(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let mut list = col().w_full().grow(1.0).min_h(0.0).px(8.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    let (online, offline) = online_first(s);
    if online.is_empty() {
        list = list.child(no_pc_on(k));
    }
    for p in online {
        let target = p.id.clone();
        let r = row()
            .key(format!("fm-target-{}", p.id))
            .role("option")
            .label(p.name().to_owned())
            .focusable(true)
            .w_full()
            .h(BIG_ROW_H)
            .px(10.0)
            .gap(10.0)
            .center_y()
            .radius(6.0)
            .on_press(move |st: &mut AppState| st.choose_files_target(Some(target.clone())))
            .child(icon(&icons::MONITOR, 16.0).color(sp.accent))
            .child(text(p.name().to_owned()).font(k.ty.small_medium).color(c.text_base))
            .child(el().grow(1.0))
            .child(text("Aç ›").font(k.ty.small).color(c.text_muted));
        list = list.child(k.surface_state(r, State::Rest, Color::TRANSPARENT, c.hover, c.pressed, true));
    }
    list.children(offline_line(&offline, k))
}

/// Folder on the student PCs: used to send to and to collect from.
fn class_folder(fm: &FileManager, k: &Kit) -> El {
    let dir = fm.class_path();
    let custom = fm.custom_dir || !fm.preset_dirs().any(|d| d.eq_ignore_ascii_case(&dir));
    let variant = |active| if active { ButtonVariant::Contrast } else { ButtonVariant::Neutral };
    let mut presets = row().w_full().gap(6.0).flex_wrap();
    for preset in fm.preset_dirs() {
        let active = !custom && dir.eq_ignore_ascii_case(&preset);
        let value = preset.clone();
        presets = presets.child(button(&format!("fm-dir-{preset}"), preset, variant(active), false, k, move |st| {
            st.files.class_dir = TextEdit::new(&value);
            st.files.custom_dir = false;
            st.files.forget_result();
        }));
    }
    presets = presets.child(button("fm-dir-other", "Başka klasör…", variant(custom), false, k, move |st| {
        if !custom {
            // The usual case is a folder inside the chosen one.
            let start = format!("{}\\", st.files.class_path());
            st.files.class_dir = TextEdit::new(&start);
            st.files.custom_dir = true;
        }
        st.files.forget_result();
    }));
    let view = col().w_full().gap(8.0).child(presets);
    if !custom {
        return view;
    }
    view.child(
        TextInput::new(&fm.class_dir)
            .text_style(k.ty.small)
            .label("Öğrenci bilgisayarındaki klasör")
            .placeholder("Klasörün yolu")
            .width(None)
            .clear_button()
            .on_edit(|st: &mut AppState| &mut st.files.class_dir)
            .build(k)
            .key("fm-class-dir"),
    )
    .child(hint(r"Örnek: Masaüstü\Sınav ya da D:\Ders", k))
}

fn policy_row(fm: &FileManager, sp: SettingsPalette, k: &Kit) -> El {
    let mut policies = row().padding(2.0).gap(2.0).radius(8.0).fill(sp.seg_bg).border(1.0, sp.card_border);
    for (policy, label) in POLICIES {
        policies = policies.child(seg_btn(
            format!("fm-policy-{policy:?}"),
            label,
            fm.policy == policy,
            sp,
            k,
            move |st: &mut AppState| st.files.policy = policy,
        ));
    }
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(text("Aynı adlı dosya varsa").font(k.ty.small).color(k.c.text_muted))
        .child(policies)
}

fn basket_row(p: &Picked, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let path = p.path.clone();
    let detail = if p.is_dir { "klasör".to_owned() } else { size_text(p.size) };
    let from = parent(&p.path);
    let from = from.trim_end_matches('\\').rsplit('\\').next().unwrap_or_default();
    row()
        .w_full()
        .h(ROW_H)
        .px(10.0)
        .gap(8.0)
        .center_y()
        .radius(5.0)
        .hover_fill(c.hover)
        .child(
            icon(if p.is_dir { &icons::FOLDER } else { &icons::FILE }, 14.0)
                .color(if p.is_dir { sp.accent } else { c.text_muted }),
        )
        .child(text(sanitize_display_text(&p.name, 255)).font(k.ty.small).color(c.text_base).truncate().grow(1.0).min_w(0.0))
        .child(text(sanitize_display_text(from, 60)).font(k.ty.small).color(c.text_faint).truncate().max_w(130.0))
        .child(text(detail).font(k.ty.small).color(c.text_muted))
        .child(icon_btn(format!("fm-drop-{}", p.path), &icons::CLEAR, "Listeden çıkar", true, k, move |st| {
            st.files.basket.retain(|b| b.path != path);
            st.files.forget_result();
        }))
}

/// Below the folders: what was ticked in any of them.
fn basket_view(fm: &FileManager, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let view = col()
        .key("fm-basket")
        .w_full()
        .fill(if fm.drop_hover == Some(false) { sp.row_active_bg } else { Color::TRANSPARENT })
        .accepts_payload(|_: &AppState, p: &DragPayload| matches!(p.downcast_ref::<Dragged>(), Some(Dragged::Local(_))))
        .on_payload_drop(|st: &mut AppState, p: &DragPayload, _, _: &mut Tx| {
            if let Some(Dragged::Local(paths)) = p.downcast_ref::<Dragged>() {
                let paths: Vec<PathBuf> = paths.iter().map(PathBuf::from).collect();
                st.add_to_basket(&paths);
            }
        });
    if fm.basket.is_empty() {
        let msg = "Göndereceklerinizi işaretleyin; burada listelenir.";
        return view.child(row().w_full().min_h(40.0).px(16.0).py(8.0).center_y().child(hint(msg, k)));
    }
    let bytes: u64 = fm.basket.iter().map(|p| p.size).sum();
    let mut total = format!("{} öğe", fm.basket.len());
    if bytes > 0 {
        total.push_str(&format!(" · {}", size_text(bytes)));
    }
    if fm.basket.iter().any(|p| p.is_dir) {
        total.push_str(" + klasörlerin içi");
    }
    let clear = button("fm-basket-clear", "Listeyi temizle", ButtonVariant::Ghost, false, k, |st| {
        st.files.basket.clear();
        st.files.forget_result();
    });
    let head = row()
        .w_full()
        .h(36.0)
        .px(16.0)
        .gap(8.0)
        .center_y()
        .child(text("Gönderilecekler").font(k.ty.small_medium).color(c.text_base))
        .child(text(total).font(k.ty.small).color(c.text_muted))
        .child(el().grow(1.0))
        .child(clear);
    let kit = k.clone();
    let list = col()
        .key("fm-basket-list")
        .w_full()
        .h(ROW_H * fm.basket.len().min(BASKET_ROWS) as f32)
        .px(6.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(col().w_full().key("fm-basket-rows").growth(GrowthSpec::default()).virtual_rows(
            fm.basket.len(),
            ROW_H,
            |st: &AppState, i| st.files.basket.get(i).map_or("", |p| p.path.as_str()).into(),
            move |st: &AppState, i| match st.files.basket.get(i) {
                Some(p) => basket_row(p, sp, &kit),
                None => el(),
            },
        ));
    view.child(head).child(list).child(el().h(6.0))
}

/// Left card while sending: the teacher's folders, and below them what was ticked.
fn send_source_view(fm: &FileManager, sp: SettingsPalette, k: &Kit) -> El {
    let head = row()
        .w_full()
        .h(44.0)
        .px(16.0)
        .gap(10.0)
        .center_y()
        .child(step(1, "Ne gönderilecek?", sp, k))
        .child(el().grow(1.0))
        .child(text("İşaretleyin ya da sağa sürükleyin").font(k.ty.small).color(k.c.text_faint).truncate());
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(head)
        .child(pane_view(fm, false, sp, k))
        .child(divider(sp))
        .child(basket_view(fm, sp, k))
}

/// One PC of the class with its check box and what happened on it.
fn class_row(s: &AppState, p: &PcEntry, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let fm = &s.files;
    let on = p.status != PcStatus::Offline;
    let checked = on && !fm.unchecked.contains(&p.id);
    let toggle = |id: String| {
        move |st: &mut AppState| {
            if !st.files.unchecked.remove(&id) {
                st.files.unchecked.insert(id.clone());
            }
        }
    };
    let color = if on { c.text_base } else { c.text_faint };
    let mut name = col()
        .grow(1.0)
        .min_w(0.0)
        .gap(2.0)
        .child(text(p.name().to_owned()).font(k.ty.small_medium).color(color).truncate());
    let mut side = Vec::new();
    if let Some(r) = fm.row(&p.id) {
        let (line, color) = row_text(fm, &p.id, r, k);
        let line = text(line).font(k.ty.small).color(color);
        if let TransferPhase::Running(Some(pct)) = r.phase {
            side.push(Progress::new(Some(f32::from(pct) / 100.0)).build(k).w(110.0));
        }
        // A reason needs room: it goes below the name.
        if matches!(r.phase, TransferPhase::Failed | TransferPhase::Partial) {
            name = name.child(line.wrap());
        } else {
            side.push(line);
        }
    }
    if on && fm.mode == Mode::Collect {
        let id = p.id.clone();
        side.push(button(&format!("fm-look-{}", p.id), "İçine bak", ButtonVariant::Ghost, false, k, move |st| {
            let dir = st.files.class_path();
            st.open_pc(Some(id.clone()), if dir.is_empty() { SHORTCUTS[0].to_owned() } else { dir });
        }));
    }
    let line = row()
        .key(format!("fm-pc-row-{}", p.id))
        .w_full()
        .min_h(BIG_ROW_H)
        .px(10.0)
        .py(5.0)
        .gap(10.0)
        .center_y()
        .radius(6.0)
        .disabled(!on)
        .on_press(toggle(p.id.clone()))
        .child(
            Checkbox::new(checked)
                .label(p.name().to_owned())
                .hide_label()
                .disabled(!on)
                .on_toggle(toggle(p.id.clone()))
                .build(k)
                .key(format!("fm-pc-{}", p.id)),
        )
        .child(icon(&icons::MONITOR, 16.0).color(if checked { sp.accent } else { c.text_faint }))
        .child(name)
        .children(side);
    k.surface_state(line, State::Rest, Color::TRANSPARENT, c.hover, c.pressed, on)
}

/// The PCs of the class with the state of each one.
fn class_list(s: &AppState, n: u8, title: &'static str, sp: SettingsPalette, k: &Kit) -> El {
    let (online, offline) = online_first(s);
    // A PC that was switched off during the transfer keeps its result.
    let (told, offline): (Vec<_>, Vec<_>) = offline.into_iter().partition(|p| s.files.row(&p.id).is_some());
    let mut list = col().w_full().grow(1.0).min_h(0.0).px(8.0).gap(1.0).scroll(ScrollSpec { stick_bottom: false });
    if online.is_empty() && told.is_empty() {
        list = list.child(no_pc_on(k));
    }
    list = list.children(online.iter().chain(&told).map(|p| class_row(s, p, sp, k))).children(offline_line(&offline, k));
    let mut head = row().w_full().h(48.0).px(16.0).gap(8.0).center_y().child(step(n, title, sp, k)).child(el().grow(1.0));
    if !online.is_empty() {
        let label = if s.all_targets_checked() { "Hiçbirini seçme" } else { "Tümünü seç" };
        let count = format!("{}/{} seçili", s.files_targets().len(), online.len());
        head = head
            .child(text(count).font(k.ty.small).color(k.c.text_muted))
            .child(button("fm-all", label, ButtonVariant::Ghost, false, k, AppState::toggle_all_targets));
    }
    col().w_full().grow(1.0).min_h(0.0).child(head).child(list)
}

fn row_text(fm: &FileManager, pc: &str, r: &TransferRow, k: &Kit) -> (String, Color) {
    let c = &k.c;
    match r.phase {
        TransferPhase::Done => (format!("✓ Tamamlandı · {}", r.text), c.success.fg),
        TransferPhase::Partial => (format!("! {}", r.text), c.warning.fg),
        TransferPhase::Failed => (format!("✕ {}", r.text), c.danger.fg),
        TransferPhase::Waiting => (r.text.clone(), c.text_muted),
        TransferPhase::Running(_) => {
            let speed = fm.speed(Some(pc)).map(|s| format!(" · {}/sn", size_text(s as u64))).unwrap_or_default();
            (format!("{}{speed}", r.text), c.text_muted)
        }
    }
}

fn send_target_view(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let fm = &s.files;
    let mut top = col()
        .w_full()
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .child(step(2, "Hangi klasöre gitsin?", sp, k))
        .child(class_folder(fm, k));
    let targets = s.files_targets();
    let dir = fm.class_path();
    let on_c = split_profile_shortcut(&dir).is_some() || dir.to_lowercase().starts_with("c:");
    if on_c && s.pcs.iter().any(|p| p.freeze == FreezeStatus::Frozen && targets.contains(&p.id)) {
        let warning = "Bu klasör donuk: bilgisayar yeniden başlarsa gönderilenler silinir.";
        top = top.child(text(warning).font(k.ty.small).color(k.c.warning.fg).wrap());
    }
    col()
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .child(top.child(policy_row(fm, sp, k)))
        .child(divider(sp))
        .child(class_list(s, 3, "Hangi bilgisayarlara?", sp, k))
}

/// Left half while collecting: what is taken and where it goes.
fn collect_form(fm: &FileManager, sp: SettingsPalette, k: &Kit) -> El {
    let toggle = |key: &'static str, label: &'static str, on: bool, f: fn(&mut FileManager)| {
        row()
            .w_full()
            .gap(10.0)
            .center_y()
            .child(text(label).font(k.ty.small).color(k.c.text_base).wrap().grow(1.0).min_w(0.0))
            .child(Switch::new(on).label(label).hide_label().on_toggle(move |st: &mut AppState| f(&mut st.files)).build(k).key(key))
    };
    let default_dir = default_collect_dir().to_string_lossy().into_owned();
    let shown = fm.out_dir.as_deref().unwrap_or(&default_dir).to_owned();
    let start = PathBuf::from(&shown);
    let mut place = row()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(10.0)
        .center_y()
        .radius(8.0)
        .fill(sp.seg_bg)
        .child(icon(&icons::FOLDER, 16.0).color(sp.accent))
        .child(text(sanitize_display_text(&shown, 260)).font(k.ty.small).color(k.c.text_base).wrap().grow(1.0).min_w(0.0));
    if fm.out_dir.is_some() {
        place = place.child(button("fm-out-dir-default", "Varsayılan", ButtonVariant::Ghost, false, k, |st| {
            st.files.out_dir = None;
        }));
    }
    let place = place.child(
        Button::new("Klasör seç…")
            .variant(ButtonVariant::Neutral)
            .control_size(ControlSize::Small)
            .on_press(move |_: &mut AppState, tx: &mut Tx| {
                // Before the first collection the default folder does not exist yet.
                let directory = start.ancestors().find(|p| p.is_dir()).map(Path::to_path_buf);
                let options = FileDialogOptions {
                    title: "Toplananlar nereye kaydedilsin?".into(),
                    directory,
                    ..Default::default()
                };
                tx.open_folder(options, |st: &mut AppState, answer, _| st.out_dir_picked(answer));
            })
            .build(k)
            .key("fm-out-dir-pick"),
    );
    col()
        .key("fm-collect-form")
        .w_full()
        .grow(1.0)
        .min_h(0.0)
        .px(16.0)
        .py(14.0)
        .gap(10.0)
        .scroll(ScrollSpec { stick_bottom: false })
        .child(step(1, "Hangi klasör toplansın?", sp, k))
        .child(class_folder(fm, k))
        .child(hint("Alt klasörler de alınır; programlar (.exe) ve kısayollar alınmaz. Öğrencideki dosyalar silinmez.", k))
        .child(el().h(8.0))
        .child(step(2, "Nereye kaydedilsin?", sp, k))
        .child(place)
        .child(hint("Her toplama için tarihli yeni bir klasör açılır.", k))
        .child(naming_row(fm, sp, k))
        .child(hint(
            if fm.by_student_folder {
                "Öğrenci, toplanan klasörün içinde kendi adıyla bir klasör açmış olmalı: Ahmet Yılmaz\\cevap.docx. Açmayanların dosyaları _adsız\\PC-05 içine konur."
            } else {
                "Her bilgisayarın dosyaları kendi klasöründe durur: PC-05\\cevap.docx."
            },
            k,
        ))
        .child(el().h(8.0))
        .child(heading("Seçenekler", k))
        .child(toggle("fm-save-warning", "Önce 30 saniyelik kaydet uyarısı göster", fm.save_warning, |f| {
            f.save_warning = !f.save_warning;
        }))
        .child(toggle("fm-lock-after", "Toplayınca öğrenci ekranını kilitle", fm.lock_after, |f| {
            f.lock_after = !f.lock_after;
        }))
}

/// How the collected files are kept apart.
fn naming_row(fm: &FileManager, sp: SettingsPalette, k: &Kit) -> El {
    let mut options = row().padding(2.0).gap(2.0).radius(8.0).fill(sp.seg_bg).border(1.0, sp.card_border);
    for (key, label, by_student) in [("fm-by-pc", "Bilgisayar adıyla", false), ("fm-by-student", "Öğrenci adıyla", true)] {
        options = options.child(seg_btn(key.into(), label, fm.by_student_folder == by_student, sp, k, move |st: &mut AppState| {
            st.files.by_student_folder = by_student;
        }));
    }
    row()
        .w_full()
        .gap(10.0)
        .center_y()
        .flex_wrap()
        .child(text("Klasörler").font(k.ty.small).color(k.c.text_muted))
        .child(options)
}

fn prompt_bar(fm: &FileManager, sp: SettingsPalette, k: &Kit) -> Option<El> {
    let prompt = fm.prompt.as_ref()?;
    let bar = row().key("fm-prompt").w_full().px(12.0).py(8.0).gap(8.0).center_y().fill(sp.sidebar_bg);
    let cancel = button("fm-prompt-cancel", "Vazgeç", ButtonVariant::Ghost, false, k, |st| st.files.prompt = None);
    let input = |label: &'static str| {
        TextInput::new(&fm.prompt_edit)
            .text_style(k.ty.small)
            .label(label)
            .placeholder(label)
            .width(None)
            .on_edit(|st: &mut AppState| &mut st.files.prompt_edit)
            .build(k)
            .grow(1.0)
            .key("fm-prompt-name")
    };
    let ok = |label: &'static str, variant| button("fm-prompt-ok", label, variant, false, k, AppState::confirm_prompt);
    Some(match prompt {
        Prompt::NewFolder => bar.child(input("Yeni klasörün adı")).child(ok("Oluştur", ButtonVariant::Contrast)).child(cancel),
        Prompt::Rename(_) => bar.child(input("Yeni ad")).child(ok("Adını değiştir", ButtonVariant::Contrast)).child(cancel),
        Prompt::Delete(names) => {
            let what = match names.as_slice() {
                [one] => format!("\"{}\"", sanitize_display_text(one, 60)),
                many => format!("{} öğe", many.len()),
            };
            bar.child(
                text(format!("{what} kalıcı olarak silinsin mi? Geri Dönüşüm Kutusu'na gitmez."))
                    .font(k.ty.small_medium)
                    .color(k.c.danger.fg)
                    .wrap()
                    .grow(1.0),
            )
            .child(ok("Sil", ButtonVariant::Danger))
            .child(cancel)
        }
    })
}

fn pc_view(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let fm = &s.files;
    let pane = &fm.remote;
    let chosen: Vec<String> = pane.selected.iter().cloned().collect();
    let one = (chosen.len() == 1).then(|| chosen[0].clone());
    let tools = row()
        .w_full()
        .px(10.0)
        .py(4.0)
        .gap(6.0)
        .child(button("fm-new-folder", "Yeni klasör", ButtonVariant::Neutral, pane.path.is_empty(), k, |st| {
            st.ask_prompt(Prompt::NewFolder);
        }))
        .child(button("fm-rename", "Yeniden adlandır", ButtonVariant::Neutral, one.is_none(), k, move |st| {
            if let Some(name) = &one {
                st.ask_prompt(Prompt::Rename(name.clone()));
            }
        }))
        .child(button("fm-delete", "Sil", ButtonVariant::Neutral, chosen.is_empty(), k, move |st| {
            st.ask_prompt(Prompt::Delete(chosen.clone()));
        }));
    let mut view = col().w_full().grow(1.0).min_h(0.0).child(tools);
    if let Some(bar) = prompt_bar(fm, sp, k) {
        view = view.child(bar);
    }
    view.child(pane_view(fm, true, sp, k))
}

/// What will happen, or what is still missing.
fn next_step(s: &AppState) -> Result<String, &'static str> {
    let fm = &s.files;
    let count = s.files_targets().len();
    let dir = fm.class_path();
    if fm.mode == Mode::OnePc {
        return match fm.target {
            None => Err("Dosyalarına bakmak istediğiniz bilgisayarı açın."),
            Some(_) if count == 0 => Err("Bu bilgisayar kapalı."),
            Some(_) => Ok("Bir taraftan seçip öbür tarafa sürükleyin ya da sağdaki düğmeleri kullanın.".into()),
        };
    }
    if fm.mode == Mode::Send && fm.basket.is_empty() {
        return Err("Soldan gönderilecek dosya ya da klasörleri işaretleyin.");
    }
    if dir.is_empty() {
        return Err("Öğrenci bilgisayarındaki klasörü seçin.");
    }
    if count == 0 {
        return Err("En az bir açık bilgisayar seçin.");
    }
    Ok(match fm.mode {
        Mode::Collect => format!("Hazır: \"{dir}\" klasöründeki dosyalar alınacak."),
        _ => format!("Hazır: \"{dir}\" klasörüne gönderilecek."),
    })
}

/// Bottom line: what happens now, the result of the last transfer, or what to do next.
fn status_area(s: &AppState, k: &Kit) -> El {
    let c = &k.c;
    let fm = &s.files;
    let mut area = col().grow(1.0).min_w(0.0).gap(6.0);
    if let Some((ok, msg)) = &fm.notice {
        let color = if *ok { c.text_base } else { c.danger.fg };
        area = area.child(text(msg.clone()).font(k.ty.small_medium).color(color).wrap());
    }
    let Some((phase, message, ratio)) = fm.summary() else {
        if fm.notice.is_none() {
            let (Ok(msg) | Err(msg)) = if fm.working() {
                Err("Başka bir aktarım sürüyor; bitince devam edebilirsiniz.".to_owned())
            } else {
                next_step(s).map_err(str::to_owned)
            };
            area = area.child(hint(msg, k));
        }
        return area;
    };
    let color = match phase {
        TransferPhase::Done => c.success.fg,
        TransferPhase::Partial => c.warning.fg,
        TransferPhase::Failed => c.danger.fg,
        _ => c.text_base,
    };
    // One PC has no result list of its own: its problem is shown here.
    if fm.mode == Mode::OnePc
        && let Some(r) = fm.target.as_ref().and_then(|id| fm.row(id))
        && matches!(r.phase, TransferPhase::Failed | TransferPhase::Partial)
    {
        area = area.child(text(r.text.clone()).font(k.ty.small).color(color).wrap());
    }
    area = area.child(text(message).font(k.ty.small_medium).color(color).wrap());
    if let Some(ratio) = ratio {
        area = area.child(Progress::new(Some(ratio)).build(k).w_full());
    }
    area
}

/// What can be done with a running or finished transfer.
fn result_buttons(fm: &FileManager, k: &Kit) -> Vec<El> {
    let mut out = Vec::new();
    if !fm.op_shown() {
        return out;
    }
    if fm.working() {
        if fm.last_op == Some(LastOp::Send) {
            out.push(button("fm-stop", "Gönderimi durdur", ButtonVariant::Neutral, false, k, AppState::stop_send));
        }
        return out;
    }
    let failed = fm.failed_count();
    if fm.last_op == Some(LastOp::Send) && failed > 0 {
        let label = format!("Başarısızlara yeniden gönder ({failed})");
        out.push(button("fm-retry", label, ButtonVariant::Neutral, false, k, AppState::retry_failed));
    }
    if fm.last_op == Some(LastOp::Collect) && fm.transfers.collected > 0 && !fm.transfers.collect_dir.is_empty() {
        let dir = fm.transfers.collect_dir.clone();
        out.push(button("fm-open-dir", "Alınanları aç", ButtonVariant::Neutral, false, k, move |st| {
            st.files.notice = None;
            st.send_file_command(UiCommand::OpenLocalFolder { path: dir.clone() });
        }));
    }
    out
}

/// The one big button of the window; it names exactly what it does.
fn main_button(key: &'static str, label: String, off: bool, k: &Kit, f: fn(&mut AppState)) -> El {
    Button::new(label)
        .variant(ButtonVariant::Contrast)
        .control_size(ControlSize::Large)
        .disabled(off)
        .on_press(move |st: &mut AppState| f(st))
        .build(k)
        .key(key)
}

/// Both disks side by side, for one PC.
fn one_pc_cards(s: &AppState, id: &str, surface: Color, sp: SettingsPalette, k: &Kit) -> [El; 2] {
    let fm = &s.files;
    let title = |label: &str| row().w_full().h(44.0).px(16.0).gap(8.0).center_y().child(heading(label, k));
    let left = card(surface, sp)
        .child(title("Bu bilgisayar"))
        .child(pane_view(fm, false, sp, k))
        .child(divider(sp))
        .child(row().w_full().px(16.0).py(8.0).child(policy_row(fm, sp, k)))
        .accepts_payload(|_: &AppState, p: &DragPayload| matches!(p.downcast_ref::<Dragged>(), Some(Dragged::Remote(_))))
        .on_payload_drop(|st: &mut AppState, p: &DragPayload, _, _: &mut Tx| {
            if let Some(Dragged::Remote(names)) = p.downcast_ref::<Dragged>() {
                st.take_names(names.clone());
            }
        });
    let other = button("fm-target", "Başka bilgisayar", ButtonVariant::Ghost, false, k, |st| st.choose_files_target(None));
    let right = card(if fm.drop_hover == Some(true) { sp.row_active_bg } else { surface }, sp)
        .key("fm-right")
        .child(title(&s.name_of(id)).child(el().grow(1.0)).child(other))
        .child(pc_view(s, sp, k));
    [left, sends_drops(right)]
}

/// What is dropped here is sent at once, from the left half as well as from Explorer.
fn sends_drops(right: El) -> El {
    right
        .accepts_payload(|_: &AppState, p: &DragPayload| matches!(p.downcast_ref::<Dragged>(), Some(Dragged::Local(_))))
        .on_payload_drop(|st: &mut AppState, p: &DragPayload, _, _: &mut Tx| {
            if let Some(Dragged::Local(paths)) = p.downcast_ref::<Dragged>() {
                st.send_paths(paths.clone());
            }
        })
        .on_drop_hover(|st: &mut AppState, over, _: &mut Tx| st.hover_files(true, over))
        .on_drop_files(|st: &mut AppState, files: &[PathBuf], _: &mut Tx| {
            st.files.drop_hover = None;
            st.send_paths(files.iter().map(|p| p.to_string_lossy().into_owned()).collect());
        })
}

pub(crate) fn files_view(s: &AppState, dark: bool, k: &Kit) -> El {
    let sp = SettingsPalette::for_mode(dark);
    let fm = &s.files;
    let working = fm.working();
    // The cards stand out from the canvas behind them in both themes.
    let (canvas, surface) = if dark { (sp.content_bg, sp.card_bg) } else { (sp.sidebar_bg, sp.content_bg) };

    let mut modes = row().padding(2.0).gap(2.0).radius(8.0).fill(sp.seg_bg).border(1.0, sp.card_border);
    for (mode, label) in
        [(Mode::Send, "Sınıfa gönder"), (Mode::Collect, "Sınıftan topla"), (Mode::OnePc, "Tek bilgisayar")]
    {
        modes = modes.child(seg_btn(format!("fm-mode-{mode:?}"), label, fm.mode == mode, sp, k, move |st: &mut AppState| {
            st.set_files_mode(mode);
        }));
    }
    let header = row()
        .w_full()
        .h(52.0)
        .px(16.0)
        .gap(14.0)
        .center_y()
        .child(heading("Dosyalar", k))
        .child(modes)
        .child(el().grow(1.0))
        .child(icon_btn("btn-close-files".into(), &icons::CLEAR, "Kapat", true, k, AppState::close_files_modal));

    let body = row().key("fm-body").w_full().grow(1.0).min_h(0.0).padding(12.0).gap(12.0).fill(canvas);
    let body = match (fm.mode, &fm.target) {
        (Mode::Send, _) => {
            let left = card(surface, sp)
                .child(send_source_view(fm, sp, k))
                .on_drop_hover(|st: &mut AppState, over, _: &mut Tx| st.hover_files(false, over))
                .on_drop_files(|st: &mut AppState, files: &[PathBuf], _: &mut Tx| {
                    st.files.drop_hover = None;
                    st.add_to_basket(files);
                });
            let right = card(if fm.drop_hover == Some(true) { sp.row_active_bg } else { surface }, sp)
                .key("fm-class")
                .child(send_target_view(s, sp, k));
            body.child(left).child(sends_drops(right))
        }
        (Mode::Collect, _) => body
            .child(card(surface, sp).child(collect_form(fm, sp, k)))
            .child(card(surface, sp).child(class_list(s, 3, "Hangi bilgisayarlardan?", sp, k))),
        (Mode::OnePc, None) => body.child(
            card(surface, sp)
                .child(row().w_full().h(48.0).px(16.0).center_y().child(heading("Hangi bilgisayarın dosyalarına bakılsın?", k)))
                .child(pc_picker(s, sp, k)),
        ),
        (Mode::OnePc, Some(id)) => body.children(one_pc_cards(s, id, surface, sp, k)),
    };

    let count = s.files_targets().len();
    let missing = next_step(s).is_err();
    let off = working || missing;
    let label = |busy: &str, idle: &str, ready: String| {
        if fm.op_shown() && working {
            busy.to_owned()
        } else if missing {
            idle.to_owned()
        } else {
            ready
        }
    };
    let footer = row()
        .w_full()
        .min_h(64.0)
        .px(16.0)
        .py(10.0)
        .gap(12.0)
        .center_y()
        .child(status_area(s, k))
        .children(result_buttons(fm, k));
    let footer = match fm.mode {
        Mode::Send => {
            let ready = format!("{} öğeyi {count} bilgisayara gönder", fm.basket.len());
            footer.child(main_button("fm-send", label("Gönderiliyor…", "Gönder", ready), off, k, AppState::send_selected))
        }
        Mode::Collect => {
            let ready = format!("{count} bilgisayardan topla");
            footer.child(main_button("fm-take", label("Toplanıyor…", "Topla", ready), off, k, AppState::take_files))
        }
        Mode::OnePc if fm.target.is_none() => footer,
        Mode::OnePc => {
            let (none_there, none_here) = (fm.remote.selected.is_empty(), fm.local.selected.is_empty());
            footer
                .child(button("fm-take", "← Bu bilgisayara al", ButtonVariant::Neutral, off || none_there, k, AppState::take_files))
                .child(button("fm-send", "Öğrenciye gönder →", ButtonVariant::Contrast, off || none_here, k, AppState::send_selected))
        }
    };

    col()
        .w_full()
        .max_w(1160.0)
        .min_h(0.0)
        .radius(12.0)
        .fill(surface)
        .border(1.0, sp.card_border)
        .child(header)
        .child(divider(sp))
        .child(body)
        .child(divider(sp))
        .child(footer)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(name: &str, is_dir: bool, size: u64) -> FxEntry {
        FxEntry { name: name.into(), is_dir, size, modified: 0 }
    }

    #[test]
    fn paths_join_split_and_go_up() {
        assert_eq!(join("", r"D:\"), r"D:\");
        assert_eq!(join(r"D:\", "Ders"), r"D:\Ders");
        assert_eq!(join(r"D:\Ders", "a.txt"), r"D:\Ders\a.txt");
        assert_eq!(parent(r"D:\Ders\A"), r"D:\Ders");
        assert_eq!(parent(r"D:\Ders"), r"D:\");
        assert_eq!(parent(r"D:\"), "");
        assert_eq!(parent(r"\\sunucu\paylas"), r"\\sunucu");
        assert_eq!(parent(r"\\sunucu"), "");
        let c = crumbs(r"D:\Ders\A");
        assert_eq!(c[0], ("D:".to_owned(), r"D:\".to_owned()));
        assert_eq!(c[2], ("A".to_owned(), r"D:\Ders\A".to_owned()));
        assert_eq!(crumbs(r"\\sunucu\paylas").len(), 2);
    }

    #[test]
    fn folders_stay_first_in_every_order() {
        let mut p = Pane {
            path: r"D:\".into(),
            entries: vec![entry("b.txt", false, 1), entry("a.txt", false, 9), entry("Z", true, 0)],
            ..Default::default()
        };
        let names = |p: &Pane| -> Vec<String> { p.visible().iter().map(|&i| p.entries[i].name.clone()).collect() };
        assert_eq!(names(&p), ["Z", "a.txt", "b.txt"]);
        p.sort_by(SortBy::Size);
        assert_eq!(names(&p), ["Z", "b.txt", "a.txt"]);
        p.sort_by(SortBy::Size);
        assert_eq!(names(&p), ["Z", "a.txt", "b.txt"]);
        p.search = TextEdit::new("B.T");
        assert_eq!(names(&p), ["b.txt"]);
        p.selected.insert("a.txt".into());
        assert_eq!(p.dragged("b.txt"), ["b.txt"]);
    }

    #[test]
    fn late_answers_of_another_folder_are_ignored() {
        let mut s = AppState::sample_lab();
        s.choose_files_target(Some("PC-01".into()));
        let old = s.files.remote.token;
        s.choose_files_target(Some("PC-02".into()));
        let listing = |path: &str| Ok(Listing { path: path.into(), entries: Vec::new(), truncated: false });
        s.folder_loaded(true, old, listing(r"C:\Eski"));
        assert!(s.files.remote.path.is_empty());
        let now = s.files.remote.token;
        s.folder_loaded(true, now, listing(r"C:\Yeni"));
        assert_eq!(s.files.remote.path, r"C:\Yeni");
        assert_eq!(s.files_targets(), ["PC-02"]);
    }

    #[test]
    fn back_never_leads_to_the_folder_that_is_open() {
        let mut s = AppState::sample_lab();
        let answer = |s: &mut AppState, listing: Result<&str, &str>| {
            let token = s.files.local.token;
            let listing = listing
                .map(|path| Listing { path: path.into(), entries: Vec::new(), truncated: false })
                .map_err(str::to_owned);
            s.folder_loaded(false, token, listing);
        };
        s.open_folder(false, r"D:\A".into());
        answer(&mut s, Ok(r"D:\A"));
        s.open_folder(false, r"D:\B".into());
        s.open_folder(false, r"D:\C".into());
        answer(&mut s, Ok(r"D:\C"));
        assert_eq!(s.files.local.back.last().map(String::as_str), Some(r"D:\A"));
        assert_eq!(s.files.local.back.iter().filter(|p| *p == r"D:\A").count(), 1);

        s.open_folder(false, r"D:\Silinmis".into());
        answer(&mut s, Err("klasör açılamadı"));
        assert_eq!(s.files.local.path, r"D:\C");
        s.go_history(false, false);
        answer(&mut s, Err("klasör açılamadı"));
        assert!(s.files.local.forward.is_empty());
    }

    #[test]
    fn class_targets_skip_offline_and_unchecked_pcs() {
        let mut s = AppState::sample_lab();
        s.open_files_modal();
        assert_eq!(s.files_targets().len(), 14);
        s.files.unchecked.insert("PC-01".into());
        assert_eq!(s.files_targets().len(), 13);
        s.toggle_all_targets();
        assert_eq!(s.files_targets().len(), 14);
        s.toggle_all_targets();
        assert!(s.files_targets().is_empty());
    }

    #[test]
    fn speed_and_result_of_a_send_are_told() {
        let mut fm = FileManager { last_op: Some(LastOp::Send), old_job: "eski".into(), ..Default::default() };
        let row = |phase, text: &str| TransferRow { phase, text: text.into() };
        fm.transfers.send_id = "eski".into();
        fm.transfers.sends.insert("PC-01".into(), row(TransferPhase::Done, "9 dosya"));
        assert!(fm.working() && fm.row("PC-01").is_none(), "rows of the previous job are not shown");

        fm.transfers.send_id = "yeni".into();
        fm.transfers.sends.insert("PC-01".into(), row(TransferPhase::Running(Some(50)), "%50"));
        let t0 = Instant::now();
        fm.transfers.send_bytes.insert("PC-01".into(), (0, 4 << 20));
        fm.note_speed(t0);
        assert_eq!(fm.speed(None), None);
        fm.transfers.send_bytes.insert("PC-01".into(), (2 << 20, 4 << 20));
        fm.note_speed(t0 + Duration::from_secs(1));
        assert_eq!(fm.speed(Some("PC-01")), Some(2_097_152.0));
        let (_, text, ratio) = fm.summary().unwrap();
        assert!(text.contains("2,0 MB/sn") && text.contains("kalan 1 sn"), "{text}");
        assert_eq!(ratio, Some(0.5));

        fm.transfers.sends.insert("PC-01".into(), row(TransferPhase::Failed, "1/2 dosya; durduruldu"));
        assert!(fm.summary().unwrap().1.starts_with("Gönderme durduruldu: 0 bilgisayar tamam, 1"));
        fm.transfers.sends.insert("PC-01".into(), row(TransferPhase::Done, "1 dosya"));
        fm.took = Duration::from_secs(2);
        let (phase, text, _) = fm.summary().unwrap();
        assert_eq!(phase, TransferPhase::Done);
        assert!(text.starts_with("Gönderme tamamlandı: 1 bilgisayar"), "{text}");
        fm.mode = Mode::Collect;
        assert!(fm.summary().is_none());
    }

    #[test]
    fn list_to_send_takes_every_name_once() {
        let mut s = AppState::sample_lab();
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let (toml, src) = (here.join("Cargo.toml"), here.join("src"));
        s.add_to_basket(&[toml.clone(), src, toml]);
        assert_eq!(s.files.basket.len(), 2, "the same file is added once");
        assert!(s.files.notice.is_none());
        assert!(s.files.basket[0].size > 0 && s.files.basket[1].is_dir);
        // Another file of the same name would not arrive beside the first one.
        s.add_to_basket(&[here.join("../proto/Cargo.toml")]);
        assert_eq!(s.files.basket.len(), 2);
        assert!(s.files.notice.as_ref().is_some_and(|(ok, _)| !ok));
        s.add_to_basket(&[here.join("yok.txt")]);
        assert_eq!(s.files.basket.len(), 2);
        let filler = s.files.basket[0].clone();
        s.files.basket.resize(MAX_SEND_FILES, filler);
        s.add_to_basket(&[here.join("build.rs")]);
        assert_eq!(s.files.basket.len(), MAX_SEND_FILES);
    }

    #[test]
    fn ticks_stay_on_the_list_when_the_folder_changes() {
        let mut s = AppState::sample_lab();
        s.files.local.path = r"D:\Ders".into();
        s.files.local.entries = vec![entry("a.txt", false, 10), entry("Sınav", true, 0)];
        s.tick(false, "a.txt");
        assert!(s.files.ticked(false, "a.txt") && !s.files.ticked(false, "Sınav"));
        s.tick_all(false);
        assert_eq!(s.files.basket.len(), 2);
        s.open_folder(false, r"E:\".into());
        s.files.local.path = r"E:\".into();
        assert_eq!(s.files.basket.len(), 2);
        // The same name in another folder is another file.
        assert!(!s.files.ticked(false, "a.txt"));
        s.files.local.path = r"D:\Ders".into();
        s.tick_all(false);
        assert!(s.files.basket.is_empty());
        // One PC works with the selection of the open folder instead.
        s.files.mode = Mode::OnePc;
        s.tick(false, "a.txt");
        assert!(s.files.basket.is_empty() && s.files.local.selected.contains("a.txt"));
    }

    #[test]
    fn drives_join_the_places() {
        let mut s = AppState::sample_lab();
        s.files_opened();
        assert_eq!(s.files.places.len(), SHORTCUTS.len());
        for _ in 0..2 {
            let entries = ["Masaüstü", "C:\\", "D:\\"].map(|n| entry(n, true, 0)).into();
            s.folder_loaded(false, 0, Ok(Listing { path: String::new(), entries, truncated: false }));
        }
        let drives: Vec<_> = s.files.places[SHORTCUTS.len()..].iter().map(|(n, p)| (n.as_str(), p.as_str())).collect();
        assert_eq!(drives, [("Disk C:", "C:\\"), ("Disk D:", "D:\\")]);
        assert!(is_inside(r"D:\Ders", "D:\\") && is_inside("D:\\", "D:\\"));
        assert!(!is_inside(r"C:\Dersler", r"C:\Ders"));
    }

    #[test]
    fn typed_folder_loses_its_closing_backslash() {
        let path = |t: &str| FileManager { class_dir: TextEdit::new(t), ..Default::default() }.class_path();
        assert_eq!(path("Masaüstü\\"), "Masaüstü");
        assert_eq!(path(" D:\\Ders\\ "), r"D:\Ders");
        assert_eq!(path("D:"), "D:\\");
        assert_eq!(path("D:\\"), "D:\\");
    }

    #[test]
    fn main_button_says_what_is_missing() {
        let mut s = AppState::sample_lab();
        s.open_files_modal();
        assert!(next_step(&s).unwrap_err().contains("işaretleyin"));
        let item = |name: &str, size| Picked { path: format!(r"D:\{name}"), name: name.into(), is_dir: false, size };
        s.files.basket.push(item("a.txt", 10));
        assert!(next_step(&s).unwrap().contains("Masaüstü"));
        s.files.basket.push(item("film.mp4", 50 << 30));
        assert!(next_step(&s).is_ok(), "the size is not limited");
        s.set_files_mode(Mode::Collect);
        assert!(next_step(&s).unwrap().contains("dosyalar alınacak"));
        s.send_paths(vec![r"D:\a.txt".into()]);
        assert!(s.files.notice.is_some() && !s.files.busy);
        s.set_files_mode(Mode::OnePc);
        assert!(next_step(&s).is_err());
        assert!(s.files_targets().is_empty());
    }
}
