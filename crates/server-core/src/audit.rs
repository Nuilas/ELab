// SPDX-License-Identifier: GPL-3.0-or-later
//! Structured JSON-line audit logger (plan.md §5 A09).

#![forbid(unsafe_code)]

use chrono::Utc;
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct AuditEntry {
    pub timestamp: String,
    pub actor: String,
    pub action: String,
    pub targets: Vec<String>,
    pub result: String,
}

/// Cap for in-memory audit entries (full history is retained on disk with rotation).
pub const MAX_IN_MEMORY_AUDIT_ENTRIES: usize = 2000;

#[derive(Clone, Default)]
pub struct AuditLog {
    entries: Vec<AuditEntry>,
}

impl AuditLog {
    pub fn record(
        &mut self,
        actor: impl Into<String>,
        action: impl Into<String>,
        targets: Vec<String>,
        result: impl Into<String>,
    ) -> AuditEntry {
        let e = AuditEntry {
            timestamp: Utc::now().to_rfc3339(),
            actor: actor.into(),
            action: action.into(),
            targets,
            result: result.into(),
        };
        if self.entries.len() >= MAX_IN_MEMORY_AUDIT_ENTRIES {
            let drop_n = MAX_IN_MEMORY_AUDIT_ENTRIES / 2;
            self.entries.drain(..drop_n);
        }
        self.entries.push(e.clone());
        e
    }

    pub fn recent(&self, limit: usize) -> &[AuditEntry] {
        let start = self.entries.len().saturating_sub(limit);
        &self.entries[start..]
    }

    /// A copy of the last `limit` entries, for a view that shows only those.
    pub fn tail(&self, limit: usize) -> Self {
        Self { entries: self.recent(limit).to_vec() }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn in_memory_audit_log_is_bounded_and_keeps_latest_entries() {
        let mut log = AuditLog::default();
        for i in 0..(MAX_IN_MEMORY_AUDIT_ENTRIES + 500) {
            log.record("app", "lock", vec![format!("PC-{i}")], "ok");
        }
        assert!(log.entries.len() <= MAX_IN_MEMORY_AUDIT_ENTRIES);
        let last = log.recent(1).last().expect("latest entry present");
        assert_eq!(last.targets, vec![format!("PC-{}", MAX_IN_MEMORY_AUDIT_ENTRIES + 499)]);
        let tail = log.tail(3);
        assert_eq!(tail.entries.len(), 3);
        assert_eq!(tail.recent(1)[0].targets, log.recent(1)[0].targets);
    }
}
