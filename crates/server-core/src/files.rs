// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 4 file transfer manager: unsolicited `fx_data` rejection, 4-PC concurrency and 4 GB caps,
//! `Zone.Identifier` ADS (Mark-of-the-Web) payload, and UTF-8 BOM + CSV-safe `_liste.csv`.

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashMap, HashSet};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use elab_proto::messages::{FX_PUT_SKIPPED, FxFileMeta, OverwritePolicy};
use elab_proto::validate::validate_relative_path;
use sha2::{Digest, Sha256};

pub const DEFAULT_MAX_BYTES_PER_PC: u64 = 200 * 1024 * 1024;
pub const DEFAULT_MAX_FILES_PER_PC: u32 = 500;
/// Whole job, all PCs together (plan.md §13).
pub const MAX_BYTES_PER_JOB: u64 = 4 * 1024 * 1024 * 1024;
/// PCs that send at the same time; the rest wait their turn (plan.md §13).
pub const MAX_COLLECTING_PCS: usize = 4;
/// A PC that sends nothing for this long gives up its slot (clients before 0.1.1-beta.4 never
/// report the end). Files that arrive later are still accepted.
const COLLECT_IDLE: Duration = Duration::from_secs(60);
pub const ZONE_IDENTIFIER_ADS_CONTENT: &str = "[ZoneTransfer]\r\nZoneId=3\r\n";

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum FileJobError {
    #[error("unsolicited or closed file job id — drop connection and audit")]
    UnsolicitedJob,
    #[error("received data exceeds declared manifest or quota limit — drop connection")]
    QuotaExceeded,
    #[error("SHA-256 mismatch on collected file — discard file")]
    HashMismatch,
    #[error("unsafe relative path from client")]
    UnsafePath,
}

/// A PC that got every file but reports nothing for this long counts as failed.
const SEND_ANSWER_TIMEOUT: Duration = Duration::from_secs(120);
/// A class collection without any news for this long no longer blocks a new one.
/// One big file over a slow network gives no news until it is complete.
const COLLECT_STALE: Duration = Duration::from_secs(300);

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum TransferPhase {
    Waiting,
    /// Percent sent; `None` = unknown.
    Running(Option<u8>),
    Done,
    /// Finished, but not everything (or nothing) was there to take.
    Partial,
    Failed,
}

/// Shown on every PC while the students are asked to save their work.
pub const SAVE_WARNING_TEXT: &str = "kaydet uyarısı gösteriliyor";

/// One PC's line in the teacher's file window.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TransferRow {
    pub phase: TransferPhase,
    pub text: String,
}

/// Read from disk and handed on at once while sending.
pub const SEND_BLOCK_BYTES: u64 = 1024 * 1024;
/// Largest file a client without `Hello.large_files` takes.
pub const OLD_CLIENT_MAX_FILE_BYTES: u64 = 200 * 1024 * 1024;

/// A file on the teacher PC on its way to the students. It is read block by block for every PC, so
/// neither its size nor the number of PCs costs memory (OWASP A04).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalFile {
    /// Path below the target folder.
    pub rel: String,
    pub path: PathBuf,
    pub size: u64,
    pub sha256: String,
}

impl LocalFile {
    /// Reads the file once for its checksum; `None` when `stop` was set meanwhile.
    pub fn read(rel: String, path: &Path, stop: &AtomicBool) -> std::io::Result<Option<Self>> {
        let mut source = std::fs::File::open(path)?;
        let mut block = vec![0u8; SEND_BLOCK_BYTES as usize];
        let (mut hash, mut size) = (Sha256::new(), 0u64);
        loop {
            if stop.load(Ordering::Relaxed) {
                return Ok(None);
            }
            let n = source.read(&mut block)?;
            if n == 0 {
                break;
            }
            hash.update(&block[..n]);
            size += n as u64;
        }
        Ok(Some(Self { rel, path: path.to_owned(), size, sha256: hex::encode(hash.finalize()) }))
    }

    /// The next block, given the open file and how much of it is still to be sent.
    pub fn next_block(&self, source: Option<std::fs::File>, left: u64) -> Result<(std::fs::File, Vec<u8>), String> {
        let failed = |e: std::io::Error| format!("{}: okunamadı: {e}", self.rel);
        let source = match source {
            Some(open) => open,
            None => std::fs::File::open(&self.path).map_err(failed)?,
        };
        let want = left.min(SEND_BLOCK_BYTES);
        let mut block = Vec::with_capacity(want as usize);
        (&source).take(want).read_to_end(&mut block).map_err(failed)?;
        if (block.len() as u64) < want {
            return Err(format!("{}: gönderilirken değişti", self.rel));
        }
        Ok((source, block))
    }
}

/// Shared by a job's bookkeeping and the running upload to one PC.
#[derive(Debug, Default)]
pub struct Upload {
    /// Bytes handed to the connection.
    pub queued: AtomicU64,
    stop: AtomicBool,
    /// Files the PC has answered for; what is left of them need not be sent.
    settled: Mutex<HashSet<String>>,
}

impl Upload {
    pub fn stopped(&self) -> bool {
        self.stop.load(Ordering::Relaxed)
    }

    pub fn settled(&self, rel: &str) -> bool {
        self.settled.lock().is_ok_and(|s| s.contains(rel))
    }
}

/// Result of a PC whose upload the teacher stopped.
pub const STOPPED_TEXT: &str = "durduruldu";

/// Progress of one PC in a [`SendJob`].
#[derive(Debug)]
pub struct PcSend {
    files: HashSet<String>,
    bytes: u64,
    pub upload: Arc<Upload>,
    /// Files the PC has (written, or kept because the name was taken).
    ok: HashSet<String>,
    skipped: usize,
    failed: BTreeMap<String, String>,
    /// Why nothing more will arrive.
    stopped: Option<String>,
    /// Last news after everything was sent.
    waiting_since: Option<Instant>,
}

impl PcSend {
    fn answered(&self) -> bool {
        self.ok.len() + self.failed.len() >= self.files.len()
    }

    fn silent(&self) -> bool {
        self.waiting_since.is_some_and(|t| t.elapsed() > SEND_ANSWER_TIMEOUT)
    }

    fn active(&self) -> bool {
        !self.answered() && self.stopped.is_none() && !self.silent()
    }

    fn missing(&self) -> HashSet<String> {
        self.files.difference(&self.ok).cloned().collect()
    }

    fn row(&self) -> TransferRow {
        let problem = if self.answered() {
            self.failed.iter().next().map(|(rel, why)| format!("{rel}: {why}"))
        } else if let Some(why) = &self.stopped {
            Some(why.clone())
        } else {
            self.silent().then(|| "yanıt gelmedi".to_owned())
        };
        if let Some(why) = problem {
            let text = if self.ok.is_empty() { why } else { format!("{}/{} dosya; {why}", self.ok.len(), self.files.len()) };
            return TransferRow { phase: TransferPhase::Failed, text };
        }
        if self.answered() {
            let mut text = format!("{} dosya", self.ok.len() - self.skipped);
            if self.skipped > 0 {
                text.push_str(&format!(", {} atlandı", self.skipped));
            }
            return TransferRow { phase: TransferPhase::Done, text };
        }
        let queued = self.upload.queued.load(Ordering::Relaxed);
        if queued == 0 && self.ok.is_empty() && self.waiting_since.is_none() {
            return TransferRow { phase: TransferPhase::Waiting, text: "sırada".into() };
        }
        // 100 % is reserved for "the PC confirmed every file".
        let percent = (queued.saturating_mul(100) / self.bytes.max(1)).min(99) as u8;
        let text = if self.waiting_since.is_some() {
            format!("yazılıyor, {}/{} dosya", self.ok.len(), self.files.len())
        } else {
            format!("%{percent}")
        };
        TransferRow { phase: TransferPhase::Running(Some(percent)), text }
    }
}

/// The teacher's current (or last) file distribution, PC by PC.
#[derive(Debug)]
pub struct SendJob {
    pub job_id: String,
    pub to: String,
    pub paths: Vec<String>,
    pub policy: OverwritePolicy,
    pub pcs: BTreeMap<String, PcSend>,
}

impl SendJob {
    /// `files`: per PC the relative paths and sizes it will be sent.
    pub fn new(job_id: String, to: String, paths: Vec<String>, policy: OverwritePolicy) -> Self {
        Self { job_id, to, paths, policy, pcs: BTreeMap::new() }
    }

    pub fn add_pc(&mut self, pc_id: &str, files: &[(String, u64)]) {
        let pc = PcSend {
            files: files.iter().map(|(rel, _)| rel.clone()).collect(),
            bytes: files.iter().map(|(_, size)| size).sum(),
            upload: Arc::default(),
            ok: HashSet::new(),
            skipped: 0,
            failed: BTreeMap::new(),
            stopped: None,
            waiting_since: None,
        };
        self.pcs.insert(pc_id.to_owned(), pc);
    }

    pub fn is_active(&self) -> bool {
        self.pcs.values().any(PcSend::active)
    }

    /// Everything was handed to the connection of this PC.
    pub fn uploaded(&mut self, pc_id: &str) {
        if let Some(pc) = self.pcs.get_mut(pc_id) {
            pc.waiting_since = Some(Instant::now());
        }
    }

    pub fn stop_pc(&mut self, pc_id: &str, reason: &str) {
        if let Some(pc) = self.pcs.get_mut(pc_id)
            && !pc.answered()
            && pc.stopped.is_none()
        {
            pc.stopped = Some(reason.to_owned());
            pc.upload.stop.store(true, Ordering::Relaxed);
        }
    }

    /// The teacher had enough: PCs that are not finished get nothing more.
    pub fn cancel(&mut self) {
        let ids: Vec<String> = self.pcs.keys().cloned().collect();
        for id in ids {
            self.stop_pc(&id, STOPPED_TEXT);
        }
    }

    /// `fx_put:<file>[: detail]` for one file, `fx_put: <reason>` for the whole job.
    pub fn on_result(&mut self, pc_id: &str, ok: bool, message: &str) {
        let Some(pc) = self.pcs.get_mut(pc_id) else { return };
        let rest = message.strip_prefix("fx_put:").unwrap_or(message);
        // Relative paths never contain a colon (`validate_relative_path`).
        let (rel, detail) = rest.split_once(':').unwrap_or((rest, ""));
        if !pc.files.contains(rel) {
            if !ok {
                let why = elab_proto::sanitize_display_text(rest.trim(), 200);
                self.stop_pc(pc_id, &why);
            }
            return;
        }
        if pc.waiting_since.is_some() {
            pc.waiting_since = Some(Instant::now());
        }
        if let Ok(mut settled) = pc.upload.settled.lock() {
            settled.insert(rel.to_owned());
        }
        if ok {
            pc.failed.remove(rel);
            if pc.ok.insert(rel.to_owned()) && rest.ends_with(FX_PUT_SKIPPED) {
                pc.skipped += 1;
            }
        } else if !pc.ok.contains(rel) {
            pc.failed.insert(rel.to_owned(), elab_proto::sanitize_display_text(detail.trim(), 200));
        }
    }

    pub fn rows(&self) -> BTreeMap<String, TransferRow> {
        self.pcs.iter().map(|(id, pc)| (id.clone(), pc.row())).collect()
    }

    /// `(sent, total)` bytes per PC.
    pub fn bytes_by_pc(&self) -> BTreeMap<String, (u64, u64)> {
        self.pcs.iter().map(|(id, pc)| (id.clone(), (pc.upload.queued.load(Ordering::Relaxed).min(pc.bytes), pc.bytes))).collect()
    }

    /// PCs that did not get everything, with the files they still miss.
    pub fn failed_pcs(&self) -> Vec<(String, HashSet<String>)> {
        self.pcs
            .iter()
            .filter(|(_, pc)| pc.row().phase == TransferPhase::Failed)
            .map(|(id, pc)| (id.clone(), pc.missing()))
            .collect()
    }
}

/// PC states of the current collection, for the teacher's file window.
#[derive(Debug, Default)]
pub struct CollectProgress {
    pcs: BTreeMap<String, TransferRow>,
    /// Files stored on the teacher PC, and the first one that could not be.
    stored: HashMap<String, (usize, Option<String>)>,
    last_news: Option<Instant>,
}

impl CollectProgress {
    pub fn set(&mut self, pc_id: &str, phase: TransferPhase, text: impl Into<String>) {
        self.last_news = Some(Instant::now());
        self.pcs.insert(pc_id.to_owned(), TransferRow { phase, text: text.into() });
    }

    /// One received file was written (or not).
    pub fn note_file(&mut self, pc_id: &str, rel_path: &str, error: Option<&str>) {
        self.last_news = Some(Instant::now());
        let (stored, problem) = self.stored.entry(pc_id.to_owned()).or_default();
        match error {
            None => *stored += 1,
            Some(e) if problem.is_none() => {
                *problem = Some(elab_proto::sanitize_display_text(&format!("{rel_path}: {e}"), 200));
            }
            Some(_) => {}
        }
    }

    /// The PC reported the end of its files. What counts is what was stored here, not what it sent.
    pub fn finish(&mut self, pc_id: &str, ok: bool, message: &str) {
        let (stored, problem) = self.stored.get(pc_id).cloned().unwrap_or_default();
        let detail = message.strip_prefix("fx_get: ").unwrap_or(message);
        if !ok {
            self.set(pc_id, TransferPhase::Failed, detail);
        } else if let Some(why) = problem {
            self.set(pc_id, TransferPhase::Failed, format!("{stored} dosya alındı; {why}"));
        } else {
            // `N dosya gönderildi, M alınamadı (possible reasons); K program/kısayol atlandı`
            let (detail, note) = match detail.split_once("; ") {
                Some((detail, note)) => (detail, format!(", {note}")),
                None => (detail, String::new()),
            };
            let left_out = detail.split_once(", ").map(|(_, rest)| rest.split(" (").next().unwrap_or(rest));
            match left_out {
                Some(rest) => self.set(pc_id, TransferPhase::Partial, format!("{stored} dosya alındı, {rest}{note}")),
                None if stored == 0 => self.set(pc_id, TransferPhase::Partial, format!("alınacak dosya yok{note}")),
                None => self.set(pc_id, TransferPhase::Done, format!("{stored} dosya{note}")),
            }
        }
    }

    /// Files stored on the teacher PC so far.
    pub fn stored_total(&self) -> usize {
        self.stored.values().map(|(n, _)| n).sum()
    }

    fn open(row: &TransferRow) -> bool {
        matches!(row.phase, TransferPhase::Waiting | TransferPhase::Running(_))
    }

    /// Fails the PC unless it is already done.
    pub fn stop_pc(&mut self, pc_id: &str, reason: &str) {
        if self.pcs.get(pc_id).is_some_and(Self::open) {
            self.set(pc_id, TransferPhase::Failed, reason);
        }
    }

    pub fn is_active(&self) -> bool {
        self.pcs.values().any(Self::open) && self.last_news.is_some_and(|t| t.elapsed() < COLLECT_STALE)
    }

    pub fn rows(&self) -> BTreeMap<String, TransferRow> {
        let mut rows = self.pcs.clone();
        if !self.is_active() {
            for row in rows.values_mut().filter(|r| Self::open(r)) {
                *row = TransferRow { phase: TransferPhase::Failed, text: "yanıt gelmedi".into() };
            }
        }
        rows
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CollectSlot {
    Free,
    Busy,
    /// No PC is sending and the next one might not fit into [`MAX_BYTES_PER_JOB`].
    TotalReached,
}

#[derive(Clone, Debug)]
pub struct ActiveCollectJob {
    pub job_id: String,
    pub open: bool,
    pub allow_executables: bool,
    pub max_bytes_per_pc: u64,
    pub declared: HashMap<(String, String), FxFileMeta>,
    pub received_bytes: HashMap<(String, String), u64>,
    pub completed: HashSet<(String, String)>,
    pub total_received_by_pc: HashMap<String, u64>,
    /// `Some`: only PCs whose turn has come may send ([`Self::start_pc`]).
    started: Option<HashSet<String>>,
    /// PCs sending right now and when they last sent something.
    running: HashMap<String, Instant>,
    /// Announced files of a blocked type. Older clients still send some of them; their data is
    /// dropped instead of losing the whole PC.
    ignored: HashSet<(String, String)>,
    /// Picked entries (lower case): a PC may only send files that are or lie below one of them.
    only: Option<HashSet<String>>,
    /// The PCs lock their screen once they are done; their cards have to show that.
    pub lock_after: bool,
}

impl ActiveCollectJob {
    pub fn new(job_id: impl Into<String>, max_bytes_per_pc: u64) -> Self {
        Self {
            job_id: job_id.into(),
            open: true,
            allow_executables: false,
            max_bytes_per_pc,
            declared: HashMap::new(),
            received_bytes: HashMap::new(),
            completed: HashSet::new(),
            total_received_by_pc: HashMap::new(),
            started: None,
            running: HashMap::new(),
            ignored: HashSet::new(),
            only: None,
            lock_after: false,
        }
    }

    /// Refuses files outside the entries the teacher picked.
    pub fn restrict_to(mut self, names: &[String]) -> Self {
        self.only = Some(names.iter().map(|n| n.to_lowercase()).collect());
        self
    }

    /// Job whose PCs are let in one by one with [`Self::start_pc`].
    pub fn queued(job_id: impl Into<String>) -> Self {
        Self { started: Some(HashSet::new()), ..Self::new(job_id, DEFAULT_MAX_BYTES_PER_PC) }
    }

    pub fn start_pc(&mut self, pc_id: &str) {
        self.running.insert(pc_id.to_owned(), Instant::now());
        if let Some(started) = &mut self.started {
            started.insert(pc_id.to_owned());
        }
    }

    /// The PC reported the end of its files.
    pub fn finish_pc(&mut self, pc_id: &str) {
        self.running.remove(pc_id);
    }

    fn touch(&mut self, pc_id: &str) {
        if let Some(at) = self.running.get_mut(pc_id) {
            *at = Instant::now();
        }
    }

    /// `(received, announced)` bytes per PC.
    pub fn bytes_by_pc(&self) -> BTreeMap<String, (u64, u64)> {
        let mut out: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for ((pc, _), meta) in &self.declared {
            let total = &mut out.entry(pc.clone()).or_default().1;
            *total = total.saturating_add(meta.size);
        }
        for (pc, received) in &self.total_received_by_pc {
            if let Some(entry) = out.get_mut(pc) {
                entry.0 = *received;
            }
        }
        out
    }

    fn declared_bytes(&self) -> u64 {
        self.declared.values().fold(0, |sum, m| sum.saturating_add(m.size))
    }

    /// May another PC start? A PC that has not announced its files yet counts with its full quota.
    pub fn next_slot(&mut self, online: impl Fn(&str) -> bool) -> CollectSlot {
        self.running.retain(|pc, at| online(pc) && at.elapsed() < COLLECT_IDLE);
        if self.running.len() >= MAX_COLLECTING_PCS {
            return CollectSlot::Busy;
        }
        let announced: HashSet<&str> = self.declared.keys().map(|(pc, _)| pc.as_str()).collect();
        let unknown = self.running.keys().filter(|pc| !announced.contains(pc.as_str())).count() as u64;
        let reserved = (unknown + 1).saturating_mul(self.max_bytes_per_pc);
        if self.declared_bytes().saturating_add(reserved) <= MAX_BYTES_PER_JOB {
            CollectSlot::Free
        } else if self.running.is_empty() {
            CollectSlot::TotalReached
        } else {
            CollectSlot::Busy
        }
    }

    /// `true` when this data belongs to an announced file of a blocked type and must be dropped.
    pub fn is_ignored(&mut self, pc_id: &str, rel_path: &str) -> bool {
        if self.ignored.is_empty() || !self.ignored.contains(&(pc_id.to_owned(), rel_path.to_owned())) {
            return false;
        }
        self.touch(pc_id);
        true
    }

    /// Announced files of this PC that are not collected because of their type.
    pub fn ignored_count(&self, pc_id: &str) -> usize {
        self.ignored.iter().filter(|(pc, _)| pc == pc_id).count()
    }

    pub fn register_manifest(&mut self, pc_id: &str, files: Vec<FxFileMeta>) -> Result<(), FileJobError> {
        if !self.open {
            return Err(FileJobError::UnsolicitedJob);
        }
        // The save countdown is a request for zero files and is answered before the PC's turn.
        if files.is_empty() {
            return Ok(());
        }
        if self.started.as_ref().is_some_and(|s| !s.contains(pc_id)) {
            return Err(FileJobError::UnsolicitedJob);
        }
        self.touch(pc_id);
        let mut job_total = self.declared_bytes();
        // Account for any previously registered files for this PC so repeated manifests
        // cannot bypass file-count or per-PC byte quotas (OWASP A04).
        let mut pc_count: usize = 0;
        let mut pc_total: u64 = 0;
        for ((existing_pc, _), meta) in &self.declared {
            if existing_pc == pc_id {
                pc_count += 1;
                pc_total = pc_total.saturating_add(meta.size);
            }
        }
        if files.len() > DEFAULT_MAX_FILES_PER_PC as usize {
            return Err(FileJobError::QuotaExceeded);
        }
        let mut staged: Vec<(String, FxFileMeta)> = Vec::with_capacity(files.len());
        let mut blocked: Vec<String> = Vec::new();
        let mut seen_new: std::collections::HashSet<String> = std::collections::HashSet::new();
        let existing_norm: std::collections::HashSet<String> = self
            .declared
            .keys()
            .filter(|(p, _)| p == pc_id)
            .map(|(_, rel)| rel.replace('/', "\\").to_ascii_lowercase())
            .collect();
        for f in files {
            let parts = validate_relative_path(&f.rel_path).map_err(|_| FileJobError::UnsafePath)?;
            if let Some(only) = &self.only
                && !parts.first().is_some_and(|top| only.contains(&top.to_lowercase()))
            {
                return Err(FileJobError::UnsolicitedJob);
            }
            if !self.allow_executables && elab_proto::validate::is_blocked_collect_extension(&f.rel_path) {
                blocked.push(f.rel_path);
                continue;
            }
            let norm_key = f.rel_path.replace('/', "\\").to_ascii_lowercase();
            if !seen_new.insert(norm_key.clone()) || existing_norm.contains(&norm_key) {
                return Err(FileJobError::QuotaExceeded);
            }
            pc_count += 1;
            pc_total = pc_total.saturating_add(f.size);
            job_total = job_total.saturating_add(f.size);
            if job_total > MAX_BYTES_PER_JOB {
                return Err(FileJobError::QuotaExceeded);
            }
            if pc_count > DEFAULT_MAX_FILES_PER_PC as usize || pc_total > self.max_bytes_per_pc {
                return Err(FileJobError::QuotaExceeded);
            }
            staged.push((f.rel_path.clone(), f));
        }
        if self.ignored_count(pc_id) + blocked.len() > DEFAULT_MAX_FILES_PER_PC as usize {
            return Err(FileJobError::QuotaExceeded);
        }
        for (rel, f) in staged {
            self.declared.insert((pc_id.to_owned(), rel), f);
        }
        self.ignored.extend(blocked.into_iter().map(|rel| (pc_id.to_owned(), rel)));
        Ok(())
    }

    /// Validates an incoming `fx_data` chunk from a student PC. Rejects unsolicited,
    /// zero-byte-flood, replayed-after-completion, or oversized data.
    pub fn accept_chunk(&mut self, pc_id: &str, rel_path: &str, chunk_len: u64) -> Result<(), FileJobError> {
        if !self.open {
            return Err(FileJobError::UnsolicitedJob);
        }
        self.touch(pc_id);
        let key = (pc_id.to_owned(), rel_path.to_owned());
        let meta = self.declared.get(&key).ok_or(FileJobError::UnsolicitedJob)?;
        if self.completed.contains(&key) {
            return Err(FileJobError::QuotaExceeded);
        }
        if chunk_len == 0 && meta.size > 0 {
            return Err(FileJobError::QuotaExceeded);
        }
        let pc_total = self.total_received_by_pc.entry(pc_id.to_owned()).or_insert(0);
        let next_pc_total = pc_total.saturating_add(chunk_len);
        if next_pc_total > self.max_bytes_per_pc {
            return Err(FileJobError::QuotaExceeded);
        }
        let entry = self.received_bytes.entry(key.clone()).or_insert(0);
        let next_file_total = entry.saturating_add(chunk_len);
        if next_file_total > meta.size || next_file_total > self.max_bytes_per_pc {
            return Err(FileJobError::QuotaExceeded);
        }
        *pc_total = next_pc_total;
        *entry = next_file_total;
        if next_file_total == meta.size {
            self.completed.insert(key);
        }
        Ok(())
    }

    pub fn verify_complete_file(&self, pc_id: &str, rel_path: &str, bytes: &[u8]) -> Result<(), FileJobError> {
        let key = (pc_id.to_owned(), rel_path.to_owned());
        let meta = self.declared.get(&key).ok_or(FileJobError::UnsolicitedJob)?;
        let actual = hex::encode(Sha256::digest(bytes));
        if actual.eq_ignore_ascii_case(&meta.sha256) {
            Ok(())
        } else {
            Err(FileJobError::HashMismatch)
        }
    }
}

/// Formats `path:Zone.Identifier` NTFS Alternate Data Stream path on Windows.
pub fn zone_identifier_ads_path(file_path: &str) -> String {
    format!("{file_path}:Zone.Identifier")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_unsolicited_oversized_and_corrupt_fx_data() {
        let mut job = ActiveCollectJob::new("job-1", 1024);
        let content = b"student-answer";
        let sha = hex::encode(Sha256::digest(content));
        job.register_manifest(
            "PC-01",
            vec![FxFileMeta { rel_path: "cevap.docx".into(), size: content.len() as u64, sha256: sha }],
        )
        .unwrap();

        // Unknown file rejected
        assert_eq!(job.accept_chunk("PC-01", "evil.exe", 10), Err(FileJobError::UnsolicitedJob));
        // Valid chunk accepted
        assert!(job.accept_chunk("PC-01", "cevap.docx", content.len() as u64).is_ok());
        // Extra byte beyond manifest size rejected
        assert_eq!(job.accept_chunk("PC-01", "cevap.docx", 1), Err(FileJobError::QuotaExceeded));
        // Hash check passes for real data, fails for corrupt data
        assert!(job.verify_complete_file("PC-01", "cevap.docx", content).is_ok());
        assert_eq!(job.verify_complete_file("PC-01", "cevap.docx", b"tampered"), Err(FileJobError::HashMismatch));

        // Closed job rejects everything
        job.open = false;
        assert_eq!(job.accept_chunk("PC-01", "cevap.docx", 1), Err(FileJobError::UnsolicitedJob));
    }

    fn file(rel_path: &str, size: u64) -> FxFileMeta {
        FxFileMeta { rel_path: rel_path.into(), size, sha256: "00".into() }
    }

    #[test]
    fn only_four_pcs_send_at_once_and_only_when_it_is_their_turn() {
        let mut job = ActiveCollectJob::queued("job-q");
        assert_eq!(job.register_manifest("PC-01", vec![file("a.txt", 1)]), Err(FileJobError::UnsolicitedJob));
        assert!(job.register_manifest("PC-01", Vec::new()).is_ok());
        for i in 1..=MAX_COLLECTING_PCS {
            assert_eq!(job.next_slot(|_| true), CollectSlot::Free);
            job.start_pc(&format!("PC-0{i}"));
        }
        assert!(job.register_manifest("PC-01", vec![file("a.txt", 1)]).is_ok());
        assert_eq!(job.next_slot(|_| true), CollectSlot::Busy);
        job.finish_pc("PC-01");
        assert_eq!(job.next_slot(|_| true), CollectSlot::Free);
        job.start_pc("PC-05");
        assert_eq!(job.next_slot(|_| true), CollectSlot::Busy);
        // A PC that went offline frees its slot.
        assert_eq!(job.next_slot(|pc| pc != "PC-05"), CollectSlot::Free);
    }

    #[test]
    fn send_job_reports_every_pc_on_its_own() {
        let files = [("a.txt".to_owned(), 60), (r"Ek\b.txt".to_owned(), 40)];
        let mut job = SendJob::new("j".into(), "Masaüstü".into(), Vec::new(), OverwritePolicy::Rename);
        for pc in ["PC-01", "PC-02", "PC-03", "PC-04"] {
            job.add_pc(pc, &files);
        }
        assert_eq!(job.rows()["PC-01"].phase, TransferPhase::Waiting);
        job.pcs["PC-01"].upload.queued.store(100, Ordering::Relaxed);
        assert_eq!(job.rows()["PC-01"].phase, TransferPhase::Running(Some(99)));
        assert_eq!(job.bytes_by_pc()["PC-01"], (100, 100));
        assert_eq!(job.bytes_by_pc()["PC-02"], (0, 100));

        job.on_result("PC-01", true, "fx_put:a.txt: yeni ad a (2).txt");
        job.on_result("PC-01", true, &format!(r"fx_put:Ek\b.txt{FX_PUT_SKIPPED}"));
        assert_eq!(job.rows()["PC-01"], TransferRow { phase: TransferPhase::Done, text: "1 dosya, 1 atlandı".into() });
        job.stop_pc("PC-01", "bağlantı koptu");
        assert_eq!(job.rows()["PC-01"].phase, TransferPhase::Done);

        job.on_result("PC-02", true, "fx_put:a.txt");
        job.on_result("PC-02", false, r"fx_put:Ek\b.txt: disk dolu");
        job.on_result("PC-03", false, "fx_put: hedef dizin reddedildi: korumalı");
        job.on_result("PC-04", true, "fx_put:baska.txt");
        assert!(job.is_active());
        job.stop_pc("PC-04", "çevrimdışı");
        assert!(!job.is_active());
        assert!(job.rows()["PC-03"].text.contains("hedef dizin"));
        let failed = job.failed_pcs();
        assert_eq!(failed.iter().map(|(pc, _)| pc.as_str()).collect::<Vec<_>>(), ["PC-02", "PC-03", "PC-04"]);
        assert_eq!(failed[0].1, HashSet::from([r"Ek\b.txt".to_owned()]));
        assert_eq!(failed[1].1.len(), 2);
    }

    #[test]
    fn stopping_keeps_finished_pcs_and_ends_the_other_uploads() {
        let mut job = SendJob::new("j".into(), "Masaüstü".into(), Vec::new(), OverwritePolicy::Rename);
        for pc in ["PC-01", "PC-02"] {
            job.add_pc(pc, &[("a.txt".to_owned(), 1), ("b.txt".to_owned(), 1)]);
        }
        job.on_result("PC-01", true, "fx_put:a.txt");
        assert!(job.pcs["PC-01"].upload.settled("a.txt") && !job.pcs["PC-01"].upload.settled("b.txt"));
        job.on_result("PC-01", true, "fx_put:b.txt");
        job.on_result("PC-02", false, "fx_put:a.txt: disk dolu");
        job.cancel();
        assert!(!job.is_active());
        assert_eq!(job.rows()["PC-01"].phase, TransferPhase::Done);
        assert_eq!(job.rows()["PC-02"], TransferRow { phase: TransferPhase::Failed, text: STOPPED_TEXT.into() });
        assert!(job.pcs["PC-02"].upload.stopped() && !job.pcs["PC-01"].upload.stopped());
        assert_eq!(job.failed_pcs()[0].1.len(), 2, "it can be sent again");
    }

    #[test]
    fn a_file_is_sent_in_blocks_and_a_change_on_the_way_is_noticed() {
        let path = std::env::temp_dir().join(format!("elab-send-{}.bin", uuid::Uuid::new_v4()));
        let bytes: Vec<u8> = (0..SEND_BLOCK_BYTES + 10).map(|i| i as u8).collect();
        std::fs::write(&path, &bytes).unwrap();
        let file = LocalFile::read("a.bin".into(), &path, &AtomicBool::new(false)).unwrap().unwrap();
        assert_eq!((file.size, file.sha256.as_str()), (bytes.len() as u64, hex::encode(Sha256::digest(&bytes)).as_str()));
        assert!(LocalFile::read("a.bin".into(), &path, &AtomicBool::new(true)).unwrap().is_none());

        let (open, first) = file.next_block(None, file.size).unwrap();
        let (open, second) = file.next_block(Some(open), 10).unwrap();
        assert_eq!((first.len() as u64, second.len()), (SEND_BLOCK_BYTES, 10));
        assert_eq!([first, second].concat(), bytes);
        assert!(file.next_block(Some(open), 5).unwrap_err().contains("değişti"));
        std::fs::remove_file(&path).unwrap();
        assert!(file.next_block(None, 1).is_err());
    }

    #[test]
    fn picked_files_job_refuses_everything_else() {
        let mut job = ActiveCollectJob::new("job-p", 1024).restrict_to(&["Ödev".into(), "a.txt".into()]);
        assert!(job.register_manifest("PC-01", vec![file(r"ödev\b.txt", 1), file("A.txt", 1)]).is_ok());
        assert_eq!(job.register_manifest("PC-01", vec![file("c.txt", 1)]), Err(FileJobError::UnsolicitedJob));
    }

    #[test]
    fn collection_progress_keeps_finished_pcs() {
        let mut p = CollectProgress::default();
        p.set("PC-01", TransferPhase::Done, "2 dosya");
        p.set("PC-02", TransferPhase::Running(None), "alınıyor");
        assert!(p.is_active());
        p.note_file("PC-03", "a.txt", None);
        p.note_file("PC-03", "b.txt", Some("disk dolu"));
        p.finish("PC-03", true, "fx_get: 2 dosya gönderildi");
        assert_eq!(p.rows()["PC-03"].phase, TransferPhase::Failed);
        p.note_file("PC-04", "a.txt", None);
        p.finish("PC-04", true, "fx_get: 1 dosya gönderildi, 2 alınamadı (tür)");
        assert_eq!(p.rows()["PC-04"].text, "1 dosya alındı, 2 alınamadı");
        assert_eq!(p.rows()["PC-04"].phase, TransferPhase::Partial);
        // Programs and shortcuts are never taken: a note, not a problem.
        p.finish("PC-04", true, "fx_get: 1 dosya gönderildi; 3 program/kısayol atlandı");
        assert_eq!(p.rows()["PC-04"].phase, TransferPhase::Done);
        assert_eq!(p.rows()["PC-04"].text, "1 dosya, 3 program/kısayol atlandı");
        p.finish("PC-05", true, "fx_get: 0 dosya gönderildi");
        assert_eq!(p.rows()["PC-05"].phase, TransferPhase::Partial);
        assert_eq!(p.stored_total(), 2);
        p.stop_pc("PC-01", "bağlantı koptu");
        p.stop_pc("PC-02", "bağlantı koptu");
        assert!(!p.is_active());
        assert_eq!(p.rows()["PC-01"].phase, TransferPhase::Done);
        assert_eq!(p.rows()["PC-02"].phase, TransferPhase::Failed);
    }

    #[test]
    fn job_stops_before_the_total_limit() {
        let mut job = ActiveCollectJob::queued("job-total");
        let mut pcs = 0u64;
        while job.next_slot(|_| true) == CollectSlot::Free {
            let pc = format!("PC-{pcs}");
            job.start_pc(&pc);
            job.register_manifest(&pc, vec![file("a.zip", DEFAULT_MAX_BYTES_PER_PC)]).unwrap();
            job.finish_pc(&pc);
            pcs += 1;
        }
        assert_eq!(pcs, MAX_BYTES_PER_JOB / DEFAULT_MAX_BYTES_PER_PC);
        assert_eq!(job.next_slot(|_| true), CollectSlot::TotalReached);
        job.start_pc("PC-x");
        assert_eq!(
            job.register_manifest("PC-x", vec![file("a.zip", DEFAULT_MAX_BYTES_PER_PC)]),
            Err(FileJobError::QuotaExceeded)
        );
    }

    #[test]
    fn blocked_types_are_dropped_without_losing_the_other_files() {
        let mut job = ActiveCollectJob::new("job-b", 1024);
        job.register_manifest("PC-01", vec![file("odev.url", 5), file("odev.docx", 5)]).unwrap();
        assert_eq!(job.ignored_count("PC-01"), 1);
        assert!(job.is_ignored("PC-01", "odev.url"));
        assert!(!job.is_ignored("PC-02", "odev.url"));
        assert!(job.accept_chunk("PC-01", "odev.url", 5).is_err());
        assert!(job.accept_chunk("PC-01", "odev.docx", 5).is_ok());
    }

    #[test]
    fn register_manifest_enforces_file_count_and_cumulative_bytes_across_manifests() {
        let mut job = ActiveCollectJob::new("job-quota", 100);
        // Cumulative bytes across two manifests must not bypass `max_bytes_per_pc`.
        job.register_manifest(
            "PC-01",
            vec![FxFileMeta { rel_path: "a.txt".into(), size: 60, sha256: "00".into() }],
        )
        .unwrap();
        assert_eq!(
            job.register_manifest(
                "PC-01",
                vec![FxFileMeta { rel_path: "b.txt".into(), size: 41, sha256: "00".into() }],
            ),
            Err(FileJobError::QuotaExceeded)
        );
        // Failed manifest must be atomic: b.txt must not have been partially inserted.
        assert!(!job.declared.contains_key(&("PC-01".into(), "b.txt".into())));

        // Duplicate rel_path within one manifest is rejected.
        assert_eq!(
            job.register_manifest(
                "PC-02",
                vec![
                    FxFileMeta { rel_path: "dup.txt".into(), size: 1, sha256: "00".into() },
                    FxFileMeta { rel_path: "dup.txt".into(), size: 1, sha256: "00".into() },
                ],
            ),
            Err(FileJobError::QuotaExceeded)
        );

        // File count cap (`DEFAULT_MAX_FILES_PER_PC` = 500) must reject the 501st 0-byte file.
        let mut job2 = ActiveCollectJob::new("job-count", DEFAULT_MAX_BYTES_PER_PC);
        let too_many: Vec<FxFileMeta> = (0..=DEFAULT_MAX_FILES_PER_PC)
            .map(|i| FxFileMeta { rel_path: format!("f{i}.txt"), size: 0, sha256: "e3".into() })
            .collect();
        assert_eq!(job2.register_manifest("PC-03", too_many), Err(FileJobError::QuotaExceeded));
    }
}
