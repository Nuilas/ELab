// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 4 file transfer manager: unsolicited `fx_data` rejection, 4-PC concurrency cap,
//! `Zone.Identifier` ADS (Mark-of-the-Web) payload, and UTF-8 BOM + CSV-safe `_liste.csv`.

#![forbid(unsafe_code)]

use std::collections::{HashMap, HashSet};

use elab_proto::messages::FxFileMeta;
use elab_proto::validate::validate_relative_path;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const DEFAULT_MAX_BYTES_PER_PC: u64 = 200 * 1024 * 1024;
pub const DEFAULT_MAX_FILES_PER_PC: u32 = 500;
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

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct LastSendInfo {
    pub target_dir: String,
    pub file_names: Vec<String>,
    pub target_pcs: Vec<String>,
    pub sent_at_rfc3339: String,
    pub collected: bool,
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
        }
    }

    pub fn register_manifest(&mut self, pc_id: &str, files: Vec<FxFileMeta>) -> Result<(), FileJobError> {
        if !self.open {
            return Err(FileJobError::UnsolicitedJob);
        }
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
        let mut staged: Vec<(String, FxFileMeta)> = Vec::with_capacity(files.len());
        let mut seen_new: std::collections::HashSet<String> = std::collections::HashSet::new();
        for f in files {
            validate_relative_path(&f.rel_path).map_err(|_| FileJobError::UnsafePath)?;
            if !self.allow_executables && elab_proto::validate::is_blocked_collect_extension(&f.rel_path) {
                return Err(FileJobError::UnsafePath);
            }
            if !seen_new.insert(f.rel_path.clone()) {
                return Err(FileJobError::QuotaExceeded);
            }
            if self.declared.contains_key(&(pc_id.to_owned(), f.rel_path.clone())) {
                return Err(FileJobError::QuotaExceeded);
            }
            pc_count += 1;
            pc_total = pc_total.saturating_add(f.size);
            if pc_count > DEFAULT_MAX_FILES_PER_PC as usize || pc_total > self.max_bytes_per_pc {
                return Err(FileJobError::QuotaExceeded);
            }
            staged.push((f.rel_path.clone(), f));
        }
        for (rel, f) in staged {
            self.declared.insert((pc_id.to_owned(), rel), f);
        }
        Ok(())
    }

    /// Validates an incoming `fx_data` chunk from a student PC. Rejects unsolicited,
    /// zero-byte-flood, replayed-after-completion, or oversized data.
    pub fn accept_chunk(&mut self, pc_id: &str, rel_path: &str, chunk_len: u64) -> Result<(), FileJobError> {
        if !self.open {
            return Err(FileJobError::UnsolicitedJob);
        }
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
