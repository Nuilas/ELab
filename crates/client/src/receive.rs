// SPDX-License-Identifier: GPL-3.0-or-later
//! Files the teacher sends (`FxPut`, `FxData`). They go to disk as they arrive, on a thread of
//! their own, so their size is limited by the free space and not by memory (OWASP A04).

#![forbid(unsafe_code)]

use std::collections::HashMap;

use elab_proto::messages::{CommandResultMsg, FX_PUT_SKIPPED, FxFileMeta, FxPutHeader, OverwritePolicy, decode_list_header};
use elab_proto::{Frame, FrameKind};
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;

use crate::files::WriteOutcome;
use crate::os_exec;
use crate::win::safe_fs::Incoming;

const MAX_PUT_FILES: usize = 500;

/// Takes frames until the session closes `frames`; an unfinished file is then deleted.
/// `answers` must not block: the session loop that empties it also fills `frames`.
pub fn run(mut frames: mpsc::Receiver<Frame>, answers: &mpsc::UnboundedSender<CommandResultMsg>) {
    let mut job: Option<Job> = None;
    while let Some(f) = frames.blocking_recv() {
        if f.kind != FrameKind::FxPut {
            if let Some(answer) = job.as_mut().and_then(|j| j.on_data(&f)) {
                let _ = answers.send(answer);
            }
            continue;
        }
        let Ok(header) = decode_list_header::<FxPutHeader>(&f.header_json, &f.payload) else { continue };
        if header.files.is_empty() {
            // The teacher stopped this job.
            job = job.filter(|j| j.id != header.job_id);
            continue;
        }
        // Closes the file of the job before, if any, so that its space counts as free.
        drop(job.take());
        let request_id = header.job_id.clone();
        match resolve_target(&header.target_dir).and_then(|dir| Job::start(header, dir)) {
            Ok(new) => job = Some(new),
            Err(e) => {
                let _ = answers.send(CommandResultMsg { request_id, ok: false, message: format!("fx_put: {e}") });
            }
        }
    }
}

fn resolve_target(dir: &str) -> Result<String, String> {
    crate::files::resolve_local_profile_path(&crate::net::resolve_active_profile_root(), dir)
        .map_err(|e| format!("hedef dizin reddedildi: {e}"))
}

struct Job {
    id: String,
    target_dir: String,
    policy: OverwritePolicy,
    /// Announced and not answered for yet.
    files: HashMap<String, FxFileMeta>,
    open: Option<Open>,
}

struct Open {
    meta: FxFileMeta,
    file: Incoming,
    hash: Sha256,
    received: u64,
}

impl Job {
    fn start(header: FxPutHeader, target_dir: String) -> Result<Self, String> {
        if header.files.len() > MAX_PUT_FILES {
            return Err("dosya sayısı sınırı aşıldı".into());
        }
        let total = header.files.iter().fold(0u64, |sum, f| sum.saturating_add(f.size));
        if let Some(why) = os_exec::no_room_for(&target_dir, total) {
            return Err(why);
        }
        let files = header.files.into_iter().map(|f| (f.rel_path.clone(), f)).collect();
        Ok(Self { id: header.job_id, target_dir, policy: header.overwrite, files, open: None })
    }

    /// The answer for a file, once it is complete or cannot be completed.
    fn on_data(&mut self, f: &Frame) -> Option<CommandResultMsg> {
        #[derive(serde::Deserialize)]
        struct DataHeader {
            job_id: String,
            rel_path: String,
        }
        let header: DataHeader = serde_json::from_str(&f.header_json).ok()?;
        if header.job_id != self.id {
            return None;
        }
        let rel = header.rel_path;
        let result = self.take(&rel, &f.payload).transpose()?;
        self.open = None;
        Some(CommandResultMsg {
            request_id: self.id.clone(),
            ok: result.is_ok(),
            message: match result {
                Ok(WriteOutcome::Written) => format!("fx_put:{rel}"),
                Ok(WriteOutcome::Skipped) => format!("fx_put:{rel}{FX_PUT_SKIPPED}"),
                Ok(WriteOutcome::Renamed(name)) => format!("fx_put:{rel}: yeni ad {name}"),
                Err(e) => format!("fx_put:{rel}: {e}"),
            },
        })
    }

    /// `None` while more of the file is to come, and for data nobody asked for.
    fn take(&mut self, rel: &str, bytes: &[u8]) -> Result<Option<WriteOutcome>, String> {
        if self.open.as_ref().is_none_or(|o| o.meta.rel_path != rel) {
            // Files come one after the other: a new one means that the last one ends here.
            self.open = None;
            let Some(meta) = self.files.remove(rel) else { return Ok(None) };
            let Some(file) = os_exec::open_received_file(&self.target_dir, rel, self.policy)? else {
                return Ok(Some(WriteOutcome::Skipped));
            };
            self.open = Some(Open { meta, file, hash: Sha256::new(), received: 0 });
        }
        let Some(open) = self.open.as_mut() else { return Ok(None) };
        open.received = open.received.saturating_add(bytes.len() as u64);
        if open.received > open.meta.size {
            return Err("bildirilenden fazla veri geldi".into());
        }
        open.file.write(bytes)?;
        open.hash.update(bytes);
        if open.received < open.meta.size {
            return Ok(None);
        }
        let Some(done) = self.open.take() else { return Ok(None) };
        if !hex::encode(done.hash.finalize()).eq_ignore_ascii_case(&done.meta.sha256) {
            return Err("içerik doğrulanamadı".into());
        }
        done.file.finish().map(Some)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn data(job: &str, rel: &str, bytes: &[u8]) -> Frame {
        let header_json = serde_json::json!({ "job_id": job, "rel_path": rel }).to_string();
        Frame { kind: FrameKind::FxData, header_json, payload: bytes.to_vec() }
    }

    fn meta(rel: &str, bytes: &[u8]) -> FxFileMeta {
        FxFileMeta { rel_path: rel.into(), size: bytes.len() as u64, sha256: hex::encode(Sha256::digest(bytes)) }
    }

    #[test]
    fn files_are_written_as_they_arrive_and_answered_one_by_one() {
        // Under SYSTEM runners, `temp_dir()` points inside `C:\Windows` or `C:\ProgramData`,
        // which `safe_fs` refuses by design. Fall back to `C:\elab-ci-temp` in tests only.
        let mut temp_root = std::env::var_os("TEMP")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(std::env::temp_dir);
        let lower = temp_root.to_string_lossy().to_ascii_lowercase();
        if lower.starts_with(r"c:\windows") || lower.starts_with(r"c:\programdata") {
            temp_root = std::path::PathBuf::from(r"C:\elab-ci-temp");
        }
        let base = temp_root.join(format!("elab-receive-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&base).unwrap();
        // The temp path may contain a short name (`RUNNER~1`), which is refused on purpose.
        let base = std::fs::canonicalize(&base).unwrap();
        let dir = base.to_string_lossy().trim_start_matches(r"\\?\").to_owned();
        let header = |files| FxPutHeader {
            job_id: "j".into(),
            target_dir: dir.clone(),
            overwrite: OverwritePolicy::Skip,
            files,
        };
        std::fs::write(base.join("var.txt"), b"eski").unwrap();
        let files = vec![
            meta(r"Ek\büyük.bin", b"abcdef"),
            meta("boş.txt", b""),
            meta("var.txt", b"yeni"),
            meta("bozuk.txt", b"12"),
            meta("uzun.txt", b"1"),
            meta("yarım.txt", b"1234"),
        ];
        let mut job = Job::start(header(files), dir.clone()).unwrap();
        let mut put = |rel: &str, bytes: &[u8]| job.on_data(&data("j", rel, bytes)).map(|a| (a.ok, a.message));

        assert_eq!(put(r"Ek\büyük.bin", b"abc"), None);
        assert_eq!(put(r"Ek\büyük.bin", b"def"), Some((true, r"fx_put:Ek\büyük.bin".into())));
        assert_eq!(std::fs::read(base.join(r"Ek\büyük.bin")).unwrap(), b"abcdef");
        assert_eq!(put("boş.txt", b""), Some((true, "fx_put:boş.txt".into())));
        assert_eq!(put("var.txt", b"ye"), Some((true, format!("fx_put:var.txt{FX_PUT_SKIPPED}"))));
        assert_eq!(put("var.txt", b"ni"), None, "answered already");
        assert!(put("bozuk.txt", b"21").is_some_and(|(ok, m)| !ok && m.contains("doğrulanamadı")));
        assert!(put("uzun.txt", b"12").is_some_and(|(ok, _)| !ok));
        assert_eq!(put("istenmeyen.exe", b"x"), None);
        assert_eq!(put("yarım.txt", b"12"), None);
        assert!(job.on_data(&data("başka", "yarım.txt", b"34")).is_none());
        drop(job);

        let mut left: Vec<String> =
            std::fs::read_dir(&base).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
        left.sort();
        assert_eq!(left, ["Ek", "boş.txt", "var.txt"]);
        assert_eq!(std::fs::read(base.join("var.txt")).unwrap(), b"eski");

        let huge = FxFileMeta { size: u64::MAX, ..meta("dev.iso", b"") };
        assert!(Job::start(header(vec![huge]), dir.clone()).is_err_and(|e| e.contains("yer yok")));
        let _ = std::fs::remove_dir_all(&base);
    }
}
