// SPDX-License-Identifier: GPL-3.0-or-later
//! MCP high-impact approval queue (60-second timeout -> denied / exit code 4, plan.md §8, §9.2).

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};
use uuid::Uuid;

pub const APPROVAL_TIMEOUT_SECS: u64 = 60;
const APPROVAL_RETENTION_SECS: u64 = 10 * 60;
const MAX_APPROVAL_RECORDS: usize = 256;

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

#[derive(Default)]
pub struct ApprovalQueue {
    items: BTreeMap<String, ApprovalRecord>,
}

impl ApprovalQueue {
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

    pub fn pending(&mut self) -> Vec<ApprovalRecord> {
        self.expire_stale(Instant::now());
        self.items.values().filter(|r| r.state == ApprovalState::Pending).cloned().collect()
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
