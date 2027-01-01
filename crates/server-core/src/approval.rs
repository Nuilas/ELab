// SPDX-License-Identifier: GPL-3.0-or-later
//! MCP high-impact approval queue (60-second timeout -> denied / exit code 4, plan.md §8, §9.2).

#![forbid(unsafe_code)]

use std::collections::{BTreeMap, HashSet, VecDeque};
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const APPROVAL_TIMEOUT_SECS: u64 = 60;
const APPROVAL_RETENTION_SECS: u64 = 10 * 60;
const MAX_APPROVAL_RECORDS: usize = 256;
/// PCs one MCP action may reach without approval within [`UNAPPROVED_WINDOW`] (plan.md §9.2).
pub const MAX_UNAPPROVED_PCS: usize = 3;
/// The limit counts over time: otherwise three PCs at a time would cover the whole class.
const UNAPPROVED_WINDOW: Duration = Duration::from_secs(10 * 60);

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ApprovalState {
    Pending,
    Approved,
    Denied,
    Expired,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ApprovalRecord {
    pub id: String,
    pub actor: String,
    pub action: String,
    pub targets: Vec<String>,
    pub state: ApprovalState,
    /// Original request parameters (message text, lock text…) re-used verbatim on approval.
    /// Not exposed through the API (may contain free text the teacher has not reviewed yet).
    #[serde(skip)]
    pub params: serde_json::Value,
    #[serde(skip, default = "Instant::now")]
    pub created_at: Instant,
}

/// Program and arguments of an `exec` request on one line, for the approval strip and the audit log
/// (OWASP A09). Arguments with spaces are quoted so their borders stay visible; a shortened line
/// says how much is hidden.
pub fn exec_command_line(params: &serde_json::Value, max_chars: usize) -> String {
    let program = params.get("program").and_then(|v| v.as_str()).unwrap_or_default().trim();
    let args = params.get("args").and_then(|v| v.as_array()).into_iter().flatten().filter_map(|v| v.as_str());
    let line = std::iter::once(program)
        .chain(args)
        .map(|word| {
            // A line break separates commands in a script: it must not glue two words together.
            let word: String = word.chars().map(|c| if c.is_control() { ' ' } else { c }).collect();
            if word.is_empty() || word.contains(char::is_whitespace) { format!("“{word}”") } else { word }
        })
        .collect::<Vec<_>>()
        .join(" ");
    let total = line.chars().count();
    let mut shown = elab_proto::sanitize_display_text(&line, max_chars);
    if total > max_chars {
        shown.push_str(&format!(" (+{} karakter daha)", total - max_chars));
    }
    shown
}

impl ApprovalRecord {
    /// What the teacher approves besides action and PCs: message or lock text, the command and
    /// options. One line without control characters; a shortened text says how much is hidden.
    pub fn detail(&self) -> String {
        const MAX_TEXT: usize = 200;
        const MAX_COMMAND: usize = 600;
        let p = &self.params;
        let mut parts = Vec::new();
        if self.action == "exec" {
            parts.push(format!("komut: {}", exec_command_line(p, MAX_COMMAND)));
        }
        if let Some(text) = p.get("text").and_then(|v| v.as_str()).filter(|t| !t.trim().is_empty()) {
            let total = text.chars().count();
            let mut shown = format!("metin: “{}”", elab_proto::sanitize_display_text(text, MAX_TEXT));
            if total > MAX_TEXT {
                shown.push_str(&format!(" (+{} karakter daha)", total - MAX_TEXT));
            }
            parts.push(shown);
        }
        if let Some(s) = p.get("timeout").and_then(|v| v.as_u64()) {
            parts.push(format!("süre: {s} sn"));
        }
        if let Some(op) = p.get("op").and_then(|v| v.as_str()) {
            parts.push(format!("işlem: {}", elab_proto::sanitize_display_text(op, 32)));
        }
        if p.get("windowed").and_then(|v| v.as_bool()) == Some(true) {
            parts.push("pencerede".into());
        }
        if p.get("reboot").and_then(|v| v.as_bool()) == Some(true) {
            parts.push("hemen yeniden başlatır".into());
        }
        parts.join(", ")
    }
}

#[derive(Default)]
pub struct ApprovalQueue {
    items: BTreeMap<String, ApprovalRecord>,
    /// `(when, action, PC)` of MCP actions that ran without approval.
    unapproved: VecDeque<(Instant, String, String)>,
}

impl ApprovalQueue {
    /// Books an MCP action that needs no approval by itself. Returns `false`, booking nothing, when
    /// it would take this action past [`MAX_UNAPPROVED_PCS`] different PCs in the window.
    pub fn take_unapproved(&mut self, action: &str, targets: &[String], now: Instant) -> bool {
        self.unapproved.retain(|(at, _, _)| now.saturating_duration_since(*at) < UNAPPROVED_WINDOW);
        let known: HashSet<&str> =
            self.unapproved.iter().filter(|(_, a, _)| a == action).map(|(_, _, pc)| pc.as_str()).collect();
        let fresh: HashSet<&str> =
            targets.iter().map(String::as_str).filter(|t| !known.contains(t)).collect();
        if known.len() + fresh.len() > MAX_UNAPPROVED_PCS {
            return false;
        }
        let fresh: Vec<String> = fresh.into_iter().map(str::to_owned).collect();
        // Repeats restart the window, so a steady trickle cannot rotate through the class.
        for entry in self.unapproved.iter_mut().filter(|(_, a, pc)| a == action && targets.contains(pc)) {
            entry.0 = now;
        }
        self.unapproved.extend(fresh.into_iter().map(|pc| (now, action.to_owned(), pc)));
        true
    }

    pub fn request(
        &mut self,
        actor: impl Into<String>,
        action: impl Into<String>,
        targets: Vec<String>,
        params: serde_json::Value,
    ) -> ApprovalRecord {
        self.expire_stale(Instant::now());
        if self.items.len() >= MAX_APPROVAL_RECORDS {
            // Evict oldest finished record first; if all are pending, evict the oldest record.
            let drop_key = self
                .items
                .iter()
                .filter(|(_, r)| r.state != ApprovalState::Pending)
                .min_by_key(|(_, r)| r.created_at)
                .or_else(|| self.items.iter().min_by_key(|(_, r)| r.created_at))
                .map(|(k, _)| k.clone());
            if let Some(k) = drop_key {
                self.items.remove(&k);
            }
        }
        let id = Uuid::new_v4().to_string();
        let rec = ApprovalRecord {
            id: id.clone(),
            actor: actor.into(),
            action: action.into(),
            targets,
            state: ApprovalState::Pending,
            params,
            created_at: Instant::now(),
        };
        self.items.insert(id, rec.clone());
        rec
    }

    pub fn expire_stale(&mut self, now: Instant) {
        let ttl = Duration::from_secs(APPROVAL_TIMEOUT_SECS);
        let retain = Duration::from_secs(APPROVAL_RETENTION_SECS);
        for rec in self.items.values_mut() {
            if rec.state == ApprovalState::Pending && now.saturating_duration_since(rec.created_at) >= ttl {
                rec.state = ApprovalState::Expired;
            }
        }
        self.items.retain(|_, rec| {
            rec.state == ApprovalState::Pending || now.saturating_duration_since(rec.created_at) < retain
        });
    }

    /// Decides a pending request. Returns the resulting state and whether THIS call moved it
    /// from `Pending` (so an approved action is dispatched exactly once, never on a repeat call).
    pub fn decide(&mut self, id: &str, approve: bool) -> Option<(ApprovalState, bool)> {
        self.expire_stale(Instant::now());
        let rec = self.items.get_mut(id)?;
        if rec.state == ApprovalState::Pending {
            rec.state = if approve { ApprovalState::Approved } else { ApprovalState::Denied };
            return Some((rec.state, true));
        }
        Some((rec.state, false))
    }

    pub fn get(&mut self, id: &str) -> Option<ApprovalRecord> {
        self.expire_stale(Instant::now());
        self.items.get(id).cloned()
    }

    /// Oldest first, so a new request never takes the place of the one on the teacher's screen.
    pub fn pending(&mut self) -> Vec<ApprovalRecord> {
        self.expire_stale(Instant::now());
        let mut list: Vec<_> =
            self.items.values().filter(|r| r.state == ApprovalState::Pending).cloned().collect();
        list.sort_by_key(|r| r.created_at);
        list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn approval_times_out_after_60_seconds() {
        let mut q = ApprovalQueue::default();
        let rec = q.request("mcp", "power.reboot", vec!["PC-01".into()], serde_json::Value::Null);
        assert_eq!(q.get(&rec.id).unwrap().state, ApprovalState::Pending);
        let later = rec.created_at + Duration::from_secs(APPROVAL_TIMEOUT_SECS + 1);
        q.expire_stale(later);
        assert_eq!(q.items.get(&rec.id).unwrap().state, ApprovalState::Expired);
    }

    #[test]
    fn approval_runs_once_and_keeps_params() {
        let mut q = ApprovalQueue::default();
        let rec = q.request("mcp", "message", vec!["PC-01".into()], serde_json::json!({"text": "Merhaba"}));
        assert_eq!(q.decide(&rec.id, true), Some((ApprovalState::Approved, true)));
        assert_eq!(q.decide(&rec.id, true), Some((ApprovalState::Approved, false)));
        assert_eq!(q.get(&rec.id).unwrap().params["text"], "Merhaba");
    }

    #[test]
    fn splitting_a_class_into_small_requests_does_not_avoid_approval() {
        let mut q = ApprovalQueue::default();
        let now = Instant::now();
        let pcs = |ids: &[u8]| ids.iter().map(|i| format!("PC-{i}")).collect::<Vec<_>>();
        assert!(q.take_unapproved("lock", &pcs(&[1, 2]), now));
        assert!(q.take_unapproved("lock", &pcs(&[2, 3]), now));
        assert!(!q.take_unapproved("lock", &pcs(&[4]), now));
        // Same PCs again and other actions stay free.
        assert!(q.take_unapproved("lock", &pcs(&[1, 2, 3]), now));
        assert!(q.take_unapproved("message", &pcs(&[4]), now));
        assert!(!q.take_unapproved("message", &pcs(&[1, 2, 3]), now));
        assert!(q.take_unapproved("lock", &pcs(&[4]), now + UNAPPROVED_WINDOW));
    }

    #[test]
    fn teacher_sees_the_oldest_request_first_and_its_text() {
        let mut q = ApprovalQueue::default();
        let params = serde_json::json!({"text": "Sınav\nbitti", "timeout": 30});
        let first = q.request("mcp", "message", vec!["PC-01".into()], params);
        for _ in 0..20 {
            std::thread::sleep(Duration::from_millis(1));
            q.request("mcp", "reboot", vec!["PC-01".into()], serde_json::Value::Null);
            assert_eq!(q.pending()[0].id, first.id);
        }
        assert!(first.detail().contains("Sınav") && first.detail().contains("30 sn"));
        assert!(!first.detail().contains('\n'));
        let long = q.request("mcp", "message", vec![], serde_json::json!({"text": "a".repeat(250)}));
        assert!(long.detail().contains("+50 karakter"));
    }

    #[test]
    fn teacher_sees_the_command_that_an_exec_request_runs() {
        let mut q = ApprovalQueue::default();
        let params = serde_json::json!({
            "program": "powershell.exe", "args": ["-Command", "Get-Date\nRestart-Computer"], "timeout_s": 30
        });
        let detail = q.request("mcp", "exec", vec!["PC-01".into()], params).detail();
        assert_eq!(detail, "komut: powershell.exe -Command “Get-Date Restart-Computer”");

        // Padding cannot push the rest out of sight unnoticed.
        let params = serde_json::json!({"program": "a.exe", "args": ["x".repeat(700), "gizli"]});
        let detail = q.request("mcp", "exec", vec![], params).detail();
        assert!(!detail.contains("gizli") && detail.ends_with("karakter daha)"));
    }

    #[test]
    fn approval_queue_evicts_old_finished_records_and_enforces_memory_cap() {
        let mut q = ApprovalQueue::default();
        let rec = q.request("mcp", "reboot", vec!["PC-01".into()], serde_json::Value::Null);
        assert_eq!(q.decide(&rec.id, false), Some((ApprovalState::Denied, true)));
        // After retention window, finished records are pruned.
        q.expire_stale(rec.created_at + Duration::from_secs(APPROVAL_RETENTION_SECS + 1));
        assert!(!q.items.contains_key(&rec.id));

        // Burst of requests never exceeds `MAX_APPROVAL_RECORDS`.
        for i in 0..(MAX_APPROVAL_RECORDS + 40) {
            q.request("mcp", "reboot", vec![format!("PC-{i}")], serde_json::Value::Null);
        }
        assert!(q.items.len() <= MAX_APPROVAL_RECORDS);
    }
}
