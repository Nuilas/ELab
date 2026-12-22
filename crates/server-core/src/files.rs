// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 4 file transfer manager: unsolicited `fx_data` rejection, 4-PC concurrency and 4 GB caps,
//! `Zone.Identifier` ADS (Mark-of-the-Web) payload, and UTF-8 BOM + CSV-safe `_liste.csv`.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use elab_proto::messages::FxFileMeta;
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
        }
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
            validate_relative_path(&f.rel_path).map_err(|_| FileJobError::UnsafePath)?;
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
