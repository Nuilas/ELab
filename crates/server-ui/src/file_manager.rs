// SPDX-License-Identifier: GPL-3.0-or-later
//! File window: the teacher's disk on the left, the whole class or one student PC on the right.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::rc::Rc;

use elab_proto::messages::{FxEntry, FxOp, OverwritePolicy};
use elab_proto::sanitize_display_text;
use elab_proto::validate::{split_profile_shortcut, validate_file_name};
use elab_server_core::files::{TransferPhase, TransferRow};
use rune::{Color, DragPayload, El, GrowthSpec, Mods, ScrollSpec, TextEdit, Tx, col, el, icon, row, text};
use rune_kit_core::{
    Button, ButtonVariant, Checkbox, ControlSize, Kit, Progress, SegmentedControl, State, Switch, TextInput,
};

use crate::bridge::UiCommand;
use crate::icons;
use crate::model::{AppState, FreezeStatus, PcStatus};
use crate::theme::SettingsPalette;

const SHORTCUTS: [&str; 3] = ["Masaüstü", "Belgeler", "İndirilenler"];
const MAX_LOCAL_ENTRIES: usize = 5000;
const MAX_RECENT: usize = 4;
const ROW_H: f32 = 28.0;
const POLICIES: [(OverwritePolicy, &str); 3] = [
    (OverwritePolicy::Rename, "Yeni adla kaydet"),
    (OverwritePolicy::Overwrite, "Üzerine yaz"),
    (OverwritePolicy::Skip, "Atla"),
];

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
    /// `None` = the whole class.
    pub target: Option<String>,
    choosing_target: bool,
    /// PCs left out of a class transfer.
    pub unchecked: BTreeSet<String>,
    pub class_dir: TextEdit,
    recent: Vec<String>,
    pub policy: OverwritePolicy,
    options_open: bool,
    pub save_warning: bool,
    pub lock_after: bool,
    pub by_student_folder: bool,
    pub pattern: TextEdit,
    pub out_dir: TextEdit,
    pub prompt: Option<Prompt>,
    pub prompt_edit: TextEdit,
    /// A command was given and its answer has not arrived yet.
    pub busy: bool,
    last_op: Option<LastOp>,
    transfers: TransferSnapshot,
    /// Finished job after which the folder view was read again.
    seen_job: String,
    /// `(went well, text)`
    pub notice: Option<(bool, String)>,
    drop_hover: bool,
    next_token: u64,
}

impl Default for FileManager {
    fn default() -> Self {
        Self {
            local: Pane::default(),
            remote: Pane::default(),
            target: None,
            choosing_target: false,
            unchecked: BTreeSet::new(),
            class_dir: TextEdit::new(SHORTCUTS[0]),
            recent: Vec::new(),
            policy: OverwritePolicy::Rename,
            options_open: false,
            save_warning: true,
            lock_after: false,
            by_student_folder: false,
            pattern: TextEdit::new("*.*"),
            out_dir: TextEdit::default(),
            prompt: None,
            prompt_edit: TextEdit::default(),
            busy: false,
            last_op: None,
            transfers: TransferSnapshot::default(),
            seen_job: String::new(),
            notice: None,
            drop_hover: false,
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

    fn all_rows(&self) -> &BTreeMap<String, TransferRow> {
        const NONE: &BTreeMap<String, TransferRow> = &BTreeMap::new();
        match self.last_op {
            Some(LastOp::Send) => &self.transfers.sends,
            Some(LastOp::Collect) => &self.transfers.collects,
            None => NONE,
        }
    }

    /// Result of the last command per PC; hidden until a new command has replaced the old rows.
    fn row(&self, pc: &str) -> Option<&TransferRow> {
        if self.busy && !self.running() { None } else { self.all_rows().get(pc) }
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
        let path = self.files.local.path.clone();
        self.load_folder(false, path);
    }

    /// Online PCs the next transfer goes to.
    pub fn files_targets(&self) -> Vec<String> {
        self.pcs
            .iter()
            .filter(|p| p.status != PcStatus::Offline)
            .map(|p| p.id.clone())
            .filter(|id| self.files.target.as_ref().map_or(!self.files.unchecked.contains(id), |t| t == id))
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
            Err(e) => pane.error = Some(e),
        }
    }

    pub fn open_folder(&mut self, remote: bool, path: String) {
        let pane = self.files.pane(remote);
        let from = pane.path.clone();
        if from != path {
            pane.back.push(from);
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

    pub fn choose_files_target(&mut self, target: Option<String>) {
        self.files.choosing_target = false;
        self.files.options_open = false;
        self.files.prompt = None;
        self.files.notice = None;
        if self.files.target == target {
            return;
        }
        // A new pane also drops the answer the previous PC still owes.
        self.files.remote = Pane::default();
        self.files.target = target;
        self.load_folder(true, SHORTCUTS[0].to_owned());
    }

    fn begin_transfer(&mut self, op: LastOp, cmd: UiCommand) {
        self.files.notice = None;
        if self.send_file_command(cmd) {
            self.files.busy = true;
            self.files.last_op = Some(op);
        }
    }

    pub fn send_selected(&mut self) {
        let pane = &self.files.local;
        let paths: Vec<String> = pane.selected.iter().map(|n| pane.child(n)).collect();
        self.send_paths(paths);
    }

    pub fn send_paths(&mut self, paths: Vec<String>) {
        if self.files.busy || self.files.running() {
            return self.files_notice(false, "Önceki aktarım sürüyor; bitmesini bekleyin.".into());
        }
        if self.files.remote.loading {
            return self.files_notice(false, "Sağdaki klasör açılıyor; bir an bekleyin.".into());
        }
        if paths.is_empty() {
            return self.files_notice(false, "Soldan gönderilecek dosya ya da klasörü seçin.".into());
        }
        let to = match &self.files.target {
            Some(_) => self.files.remote.path.clone(),
            None => self.files.class_dir.text.trim().to_owned(),
        };
        if to.is_empty() {
            return self.files_notice(false, "Sağda hedef klasörü açın.".into());
        }
        let targets = self.files_targets();
        if targets.is_empty() {
            return self.files_notice(false, "Gönderilecek çevrimiçi bilgisayar yok.".into());
        }
        if self.files.target.is_none() {
            self.remember_folder(&to);
        }
        let policy = self.files.policy;
        self.begin_transfer(LastOp::Send, UiCommand::SendFiles { to, paths, policy, target_host_ids: targets });
    }

    fn remember_folder(&mut self, dir: &str) {
        let recent = &mut self.files.recent;
        if SHORTCUTS.contains(&dir) {
            return;
        }
        recent.retain(|d| !d.eq_ignore_ascii_case(dir));
        recent.insert(0, dir.to_owned());
        recent.truncate(MAX_RECENT);
    }

    pub fn retry_failed(&mut self) {
        if !self.files.busy && !self.files.running() {
            self.begin_transfer(LastOp::Send, UiCommand::RetrySend);
        }
    }

    /// Class: collects the folder of every checked PC. One PC: takes the selection.
    pub fn take_files(&mut self) {
        let names = self.files.remote.selected.iter().cloned().collect();
        self.take_names(names);
    }

    fn take_names(&mut self, names: Vec<String>) {
        if self.files.busy || self.files.running() {
            return self.files_notice(false, "Önceki aktarım sürüyor; bitmesini bekleyin.".into());
        }
        let cmd = if let Some(host_id) = self.files.target.clone() {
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
            let from = self.files.class_dir.text.trim().to_owned();
            let targets = self.files_targets();
            if from.is_empty() || targets.is_empty() {
                return self.files_notice(false, "Klasörü yazın ve en az bir çevrimiçi bilgisayar seçin.".into());
            }
            self.remember_folder(&from);
            let out_dir = self.files.out_dir.text.trim();
            UiCommand::CollectFiles {
                from,
                pattern: self.files.pattern.text.trim().to_owned(),
                out_dir: (!out_dir.is_empty()).then(|| out_dir.to_owned()),
                by_student_folder: self.files.by_student_folder,
                save_warning: self.files.save_warning,
                lock_after: self.files.lock_after,
                target_host_ids: targets,
            }
        };
        self.begin_transfer(LastOp::Collect, cmd);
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
        let fm = &self.files;
        if fm.job_id().is_empty() || fm.running() || fm.seen_job == fm.job_id() {
            return;
        }
        // Finished: show the new files where they arrived.
        self.files.seen_job = self.files.job_id().to_owned();
        let remote = self.files.last_op == Some(LastOp::Send);
        if self.files_modal_open && (!remote || self.files.target.is_some()) {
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
        let any_unchecked = !self.files.unchecked.is_empty();
        self.files.unchecked.clear();
        if !any_unchecked {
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
        return Err("Klasör henüz oluşmadı.".into());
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
        1_048_576..1_073_741_824 => format!("{:.1} MB", bytes as f64 / 1_048_576.0),
        _ => format!("{:.1} GB", bytes as f64 / 1_073_741_824.0),
    }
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

fn entry_row(pane: &Pane, remote: bool, e: &FxEntry, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let side = if remote { "r" } else { "l" };
    let root = pane.path.is_empty();
    let selected = pane.selected.contains(&e.name);
    let ic = match (e.is_dir, root && e.name.ends_with('\\')) {
        (_, true) => &icons::DRIVE,
        (true, _) => &icons::FOLDER,
        (false, _) => &icons::FILE,
    };
    let (pick, add, open, drag) = (e.name.clone(), e.name.clone(), pane.child(&e.name), e.name.clone());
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
            if !root {
                st.files.pane(remote).select_only(&pick);
            }
        })
        .on_press_with(Mods::CTRL, move |st: &mut AppState| {
            if !root {
                st.files.pane(remote).toggle(&add);
            }
        })
        .on_double_press(move |st: &mut AppState| {
            if is_dir {
                st.open_folder(remote, open.clone());
            }
        });
    if !root {
        let tick = e.name.clone();
        item = item
            .on_drag_payload(move |st: &AppState| {
                let pane = if remote { &st.files.remote } else { &st.files.local };
                let names = pane.dragged(&drag);
                Some(DragPayload::new(if remote {
                    Dragged::Remote(names)
                } else {
                    Dragged::Local(names.iter().map(|n| pane.child(n)).collect())
                }))
            })
            .drag_preview_label(sanitize_display_text(&e.name, 60))
            .child(
                Checkbox::new(selected)
                    .label(sanitize_display_text(&e.name, 255))
                    .hide_label()
                    .on_toggle(move |st: &mut AppState| st.files.pane(remote).toggle(&tick))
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
            .child(text(if is_dir { String::new() } else { size_text(e.size) }).font(k.ty.small).color(c.text_faint).w(COL_SIZE));
    }
    let bg = if selected { sp.nav_active_bg } else { Color::TRANSPARENT };
    k.surface_state(item, State::Rest, bg, c.hover, c.pressed, true)
}

const COL_TIME: f32 = 104.0;
const COL_SIZE: f32 = 58.0;

fn pane_view(pane: &Pane, remote: bool, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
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
                    let pane = if remote { &st.files.remote } else { &st.files.local };
                    keys.get(i).and_then(|&n| pane.entries.get(n)).map_or("", |e| e.name.as_str()).into()
                },
                move |st: &AppState, i| {
                    let pane = if remote { &st.files.remote } else { &st.files.local };
                    match rows.get(i).and_then(|&n| pane.entries.get(n)) {
                        Some(e) => entry_row(pane, remote, e, sp, &kit),
                        None => el(),
                    }
                },
            ),
        );
    }
    let bytes: u64 = pane.entries.iter().filter(|e| pane.selected.contains(&e.name)).map(|e| e.size).sum();
    let mut status = match pane.selected.len() {
        0 => format!("{} öğe", shown.len()),
        n if bytes > 0 => format!("{n} öğe seçili · {}", size_text(bytes)),
        n => format!("{n} öğe seçili"),
    };
    if pane.truncated {
        status.push_str(" · klasör çok kalabalık, hepsi gösterilmiyor");
    }

    let mut view = col().w_full().grow(1.0).min_h(0.0).child(toolbar);
    if !at_root {
        view = view.child(
            row()
                .w_full()
                .h(24.0)
                .px(14.0)
                .gap(8.0)
                .center_y()
                .child(head("Ad", SortBy::Name).grow(1.0))
                .child(head("Değiştirme", SortBy::Modified).w(COL_TIME))
                .child(head("Boyut", SortBy::Size).w(COL_SIZE)),
        );
    }
    view.child(list).child(row().w_full().h(24.0).px(14.0).center_y().child(text(status).font(k.ty.small).color(c.text_faint)))
}

fn target_list(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let item = |key: String, label: String, hint: &'static str, target: Option<String>, on: bool| {
        let active = s.files.target == target;
        let r = row()
            .key(key)
            .role("option")
            .label(label.clone())
            .focusable(on)
            .disabled(!on)
            .w_full()
            .h(34.0)
            .px(12.0)
            .gap(9.0)
            .center_y()
            .radius(6.0)
            .on_press(move |st: &mut AppState| st.choose_files_target(target.clone()))
            .child(icon(&icons::MONITOR, 14.0).color(if on { sp.accent } else { c.text_faint }))
            .child(text(label).font(k.ty.small_medium).color(if on { c.text_base } else { c.text_faint }))
            .child(el().grow(1.0))
            .child(text(hint).font(k.ty.small).color(c.text_faint));
        let bg = if active { sp.nav_active_bg } else { Color::TRANSPARENT };
        k.surface_state(r, State::Rest, bg, c.hover, c.pressed, on)
    };
    let mut list = col().w_full().grow(1.0).min_h(0.0).padding(8.0).gap(2.0).scroll(ScrollSpec { stick_bottom: false });
    list = list.child(item("fm-target-all".into(), "Tüm sınıf".into(), "gönder ve topla", None, true));
    for p in &s.pcs {
        let on = p.status != PcStatus::Offline;
        let hint = if on { "diskini aç" } else { "çevrimdışı" };
        list = list.child(item(format!("fm-target-{}", p.id), p.id.clone(), hint, Some(p.id.clone()), on));
    }
    list
}

fn class_view(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let c = &k.c;
    let fm = &s.files;
    let mut presets = row().w_full().gap(6.0).flex_wrap();
    for dir in SHORTCUTS.iter().map(|d| (*d).to_owned()).chain(fm.recent.iter().cloned()) {
        let active = fm.class_dir.text.trim().eq_ignore_ascii_case(&dir);
        let variant = if active { ButtonVariant::Contrast } else { ButtonVariant::Neutral };
        let value = dir.clone();
        presets = presets.child(button(&format!("fm-dir-{dir}"), dir.clone(), variant, false, k, move |st| {
            st.files.class_dir = TextEdit::new(&value);
        }));
    }
    let mut top = col()
        .w_full()
        .px(12.0)
        .py(8.0)
        .gap(8.0)
        .child(
            TextInput::new(&fm.class_dir)
                .text_style(k.ty.small)
                .label("Öğrenci bilgisayarındaki klasör")
                .placeholder(r"ör. Masaüstü\Sınav")
                .width(None)
                .clear_button()
                .on_edit(|st: &mut AppState| &mut st.files.class_dir)
                .build(k)
                .key("fm-class-dir"),
        )
        .child(presets);
    let targets = s.files_targets();
    let on_c = split_profile_shortcut(fm.class_dir.text.trim()).is_some()
        || fm.class_dir.text.trim().to_lowercase().starts_with("c:");
    if on_c && s.pcs.iter().any(|p| p.freeze == FreezeStatus::Frozen && targets.contains(&p.id)) {
        top = top.child(
            text("Bu klasör donuk: bilgisayar yeniden başlarsa içindekiler silinir. Ders bitmeden toplayın.")
                .font(k.ty.small)
                .color(c.text_muted)
                .wrap(),
        );
    }

    let mut list = col().w_full().grow(1.0).min_h(0.0).px(8.0).gap(1.0).scroll(ScrollSpec { stick_bottom: false });
    if s.pcs.is_empty() {
        list = list.child(note("Henüz kayıtlı bilgisayar yok.", c.text_faint, k));
    }
    for p in &s.pcs {
        let online = p.status != PcStatus::Offline;
        let checked = online && !fm.unchecked.contains(&p.id);
        let id = p.id.clone();
        let mut line = row()
            .w_full()
            .min_h(30.0)
            .px(6.0)
            .gap(10.0)
            .center_y()
            .child(
                Checkbox::new(checked)
                    .label(p.id.clone())
                    .disabled(!online)
                    .on_toggle(move |st: &mut AppState| {
                        if !st.files.unchecked.remove(&id) {
                            st.files.unchecked.insert(id.clone());
                        }
                    })
                    .build(k)
                    .key(format!("fm-pc-{}", p.id)),
            )
            .child(el().grow(1.0));
        if let Some(r) = fm.row(&p.id) {
            let (mark, color) = match r.phase {
                TransferPhase::Done => ("✓ ", c.text_accent),
                TransferPhase::Failed => ("✕ ", c.danger.fg),
                _ => ("", c.text_muted),
            };
            if let TransferPhase::Running(Some(pct)) = r.phase {
                line = line.child(Progress::new(Some(f32::from(pct) / 100.0)).build(k).w(90.0));
            }
            line = line.child(text(format!("{mark}{}", r.text)).font(k.ty.small).color(color).truncate().min_w(0.0));
        } else if !online {
            line = line.child(text("çevrimdışı").font(k.ty.small).color(c.text_faint));
        }
        list = list.child(line);
    }
    let all_label = if fm.unchecked.is_empty() { "Hiçbirini seçme" } else { "Tümünü seç" };
    let mut view = col().w_full().grow(1.0).min_h(0.0).child(top);
    if fm.options_open {
        view = view.child(options_view(s, sp, k));
    }
    view.child(
        row()
            .w_full()
            .px(14.0)
            .py(4.0)
            .center_y()
            .child(text(format!("{} bilgisayar seçili", targets.len())).font(k.ty.small_medium).color(c.text_base))
            .child(el().grow(1.0))
            .child(button("fm-all", all_label, ButtonVariant::Ghost, false, k, AppState::toggle_all_targets)),
    )
    .child(list)
}

fn options_view(s: &AppState, sp: SettingsPalette, k: &Kit) -> El {
    let fm = &s.files;
    let toggle = |key: &'static str, label: &'static str, on: bool, f: fn(&mut FileManager)| {
        row()
            .w_full()
            .center_y()
            .child(text(label).font(k.ty.small).color(k.c.text_base).grow(1.0))
            .child(Switch::new(on).label(label).hide_label().on_toggle(move |st: &mut AppState| f(&mut st.files)).build(k).key(key))
    };
    col()
        .w_full()
        .px(14.0)
        .py(10.0)
        .gap(8.0)
        .fill(sp.sidebar_bg)
        .child(toggle("fm-save-warning", "Toplamadan önce 30 sn kaydet uyarısı", fm.save_warning, |f| {
            f.save_warning = !f.save_warning;
        }))
        .child(toggle("fm-lock-after", "Toplayınca öğrenci ekranını kilitle", fm.lock_after, |f| {
            f.lock_after = !f.lock_after;
        }))
        .child(toggle("fm-by-student", "Öğrencinin ad klasörüne göre düzenle", fm.by_student_folder, |f| {
            f.by_student_folder = !f.by_student_folder;
        }))
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(
                    TextInput::new(&fm.pattern)
                        .text_style(k.ty.small)
                        .label("Toplanacak tür")
                        .placeholder("*.*")
                        .width(None)
                        .on_edit(|st: &mut AppState| &mut st.files.pattern)
                        .build(k)
                        .w(110.0)
                        .key("fm-pattern"),
                )
                .child(
                    TextInput::new(&fm.out_dir)
                        .text_style(k.ty.small)
                        .label("Toplananların kayıt yeri")
                        .placeholder(r"Belgeler\ELab-Toplananlar")
                        .width(None)
                        .clear_button()
                        .on_edit(|st: &mut AppState| &mut st.files.out_dir)
                        .build(k)
                        .grow(1.0)
                        .key("fm-out-dir"),
                ),
        )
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
    view.child(pane_view(pane, true, sp, k))
}

pub(crate) fn files_view(s: &AppState, dark: bool, k: &Kit) -> El {
    let c = &k.c;
    let sp = SettingsPalette::for_mode(dark);
    let fm = &s.files;
    let working = fm.busy || fm.running();
    let one_pc = fm.target.is_some();

    let close = icon_btn("btn-close-files".into(), &icons::CLEAR, "Kapat", true, k, AppState::close_files_modal);
    let title = |label: &'static str| text(label).font(k.ty.small_medium).color(c.text_muted);
    let target_label = match &fm.target {
        None => "Tüm sınıf ▾".to_owned(),
        Some(id) => format!("{id} ▾"),
    };
    let left = col()
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .child(row().w_full().h(44.0).px(14.0).center_y().child(title("BENİM BİLGİSAYARIM")))
        .child(pane_view(&fm.local, false, sp, k));
    let left = left
        .accepts_payload(|_: &AppState, p: &DragPayload| matches!(p.downcast_ref::<Dragged>(), Some(Dragged::Remote(_))))
        .on_payload_drop(|st: &mut AppState, p: &DragPayload, _, _: &mut Tx| {
            if let Some(Dragged::Remote(names)) = p.downcast_ref::<Dragged>() {
                st.take_names(names.clone());
            }
        });

    let right_body = if fm.choosing_target {
        target_list(s, sp, k)
    } else if one_pc {
        pc_view(s, sp, k)
    } else {
        class_view(s, sp, k)
    };
    let mut right_head = row().w_full().h(44.0).px(12.0).gap(8.0).center_y().child(title("HEDEF")).child(button(
        "fm-target",
        target_label,
        ButtonVariant::Neutral,
        false,
        k,
        |st| st.files.choosing_target = !st.files.choosing_target,
    ));
    if !one_pc && !fm.choosing_target {
        right_head = right_head.child(button("fm-options", "Seçenekler", ButtonVariant::Ghost, false, k, |st| {
            st.files.options_open = !st.files.options_open;
        }));
    }
    let right = col()
        .key("fm-right")
        .grow(1.0)
        .flex_basis(0.0)
        .min_w(0.0)
        .h_full()
        .min_h(0.0)
        .fill(if fm.drop_hover { sp.nav_active_bg } else { sp.content_bg })
        .child(right_head.child(el().grow(1.0)).child(close))
        .child(right_body)
        .accepts_payload(|_: &AppState, p: &DragPayload| matches!(p.downcast_ref::<Dragged>(), Some(Dragged::Local(_))))
        .on_payload_drop(|st: &mut AppState, p: &DragPayload, _, _: &mut Tx| {
            if let Some(Dragged::Local(paths)) = p.downcast_ref::<Dragged>() {
                st.send_paths(paths.clone());
            }
        })
        .on_drop_hover(|st: &mut AppState, over, _: &mut Tx| st.files.drop_hover = over)
        .on_drop_files(|st: &mut AppState, files: &[PathBuf], _: &mut Tx| {
            st.files.drop_hover = false;
            st.send_paths(files.iter().map(|p| p.to_string_lossy().into_owned()).collect());
        });

    let labels: Vec<&str> = POLICIES.iter().map(|(_, l)| *l).collect();
    let current = POLICIES.iter().position(|(p, _)| *p == fm.policy);
    let failed = fm.failed_count();
    let mut state_line = row().w_full().h(26.0).px(14.0).gap(8.0).center_y();
    // One PC has no result list of its own: its line is shown here.
    let single = fm.target.as_ref().and_then(|id| fm.row(id));
    let (message, color) = match (&fm.notice, single) {
        (Some((ok, msg)), _) => (msg.clone(), if *ok { c.text_base } else { c.danger.fg }),
        (None, Some(r)) => {
            let color = if r.phase == TransferPhase::Failed { c.danger.fg } else { c.text_base };
            let verb = if fm.last_op == Some(LastOp::Send) { "Gönderme" } else { "Alma" };
            (format!("{verb}: {}", r.text), color)
        }
        (None, None) if fm.busy => ("Hazırlanıyor…".to_owned(), c.text_muted),
        (None, None) if fm.last_op.is_some() && !one_pc && !fm.running() => {
            let done = fm.all_rows().len() - failed;
            let msg = if failed == 0 { format!("{done} bilgisayar tamam") } else { format!("{done} tamam, {failed} başarısız") };
            (msg, if failed == 0 { c.text_base } else { c.danger.fg })
        }
        _ => ("Sürükleyip bırakabilir, çift tıklayarak klasöre girebilirsiniz.".to_owned(), c.text_faint),
    };
    state_line = state_line.child(text(message).font(k.ty.small).color(color).truncate().grow(1.0).min_w(0.0));
    if fm.last_op == Some(LastOp::Send) && failed > 0 && !working {
        state_line = state_line.child(button(
            "fm-retry",
            format!("Başarısızlara yeniden gönder ({failed})"),
            ButtonVariant::Neutral,
            false,
            k,
            AppState::retry_failed,
        ));
    }
    if fm.last_op == Some(LastOp::Collect) && !fm.transfers.collect_dir.is_empty() && !working {
        let dir = fm.transfers.collect_dir.clone();
        state_line = state_line.child(button("fm-open-dir", "Klasörü aç", ButtonVariant::Neutral, false, k, move |st| {
            st.send_file_command(UiCommand::OpenLocalFolder { path: dir.clone() });
        }));
    }

    let count = s.files_targets().len();
    let (send_label, take_label) = if one_pc {
        ("Gönder →".to_owned(), "← Al".to_owned())
    } else {
        (format!("Gönder → ({count} PC)"), format!("← Topla ({count} PC)"))
    };
    let footer = row()
        .w_full()
        .h(48.0)
        .px(14.0)
        .gap(10.0)
        .center_y()
        .child(text("Aynı ad varsa:").font(k.ty.small).color(c.text_muted))
        .child(
            SegmentedControl::new(&labels, current)
                .key("fm-policy")
                .label("Aynı adlı dosya varsa")
                .fit()
                .on_pick(|st: &mut AppState, i, _: &mut Tx| {
                    if let Some((p, _)) = POLICIES.get(i) {
                        st.files.policy = *p;
                    }
                })
                .build(k),
        )
        .child(el().grow(1.0))
        .child(button("fm-take", take_label, ButtonVariant::Neutral, working || count == 0, k, AppState::take_files))
        .child(button("fm-send", send_label, ButtonVariant::Contrast, working || count == 0, k, AppState::send_selected));

    let line = || el().w_full().h(1.0).fill(sp.divider).a11y_hidden();
    col()
        .w_full()
        .max_w(1160.0)
        .h(680.0)
        .min_h(0.0)
        .radius(12.0)
        .fill(sp.content_bg)
        .border(1.0, sp.card_border)
        .child(
            row()
                .w_full()
                .grow(1.0)
                .min_h(0.0)
                .child(left)
                .child(el().w(1.0).h_full().fill(sp.divider).a11y_hidden())
                .child(right),
        )
        .child(line())
        .child(state_line)
        .child(line())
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
}
