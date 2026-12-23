// SPDX-License-Identifier: GPL-3.0-or-later
//! Lesson countdown and the teacher's own saved lists.

#![forbid(unsafe_code)]

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use elab_proto::messages::{ClientAction, MAX_TIMER_SECS};
use elab_proto::validate::{ValidationError, validate_lesson_url, validate_program};
use serde::{Deserialize, Serialize};

/// Running countdown. The server keeps it so that a PC that restarts gets the time that is left.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LessonTimer {
    pub ends_at: Instant,
    pub text: String,
    /// `None`: the whole class, also PCs that connect later.
    pub hosts: Option<Vec<String>>,
}

impl LessonTimer {
    pub fn new(seconds: u32, text: &str, hosts: Option<Vec<String>>) -> Self {
        let seconds = seconds.clamp(1, MAX_TIMER_SECS);
        Self {
            ends_at: Instant::now() + Duration::from_secs(u64::from(seconds)),
            text: elab_proto::sanitize_display_text(text.trim(), 80),
            hosts,
        }
    }

    pub fn left_secs(&self) -> u32 {
        let left = self.ends_at.saturating_duration_since(Instant::now());
        u32::try_from(left.as_millis().div_ceil(1000)).unwrap_or(MAX_TIMER_SECS)
    }

    /// What this PC is sent when it connects while the countdown runs.
    pub fn action_for(&self, host_id: &str) -> Option<ClientAction> {
        let meant = self.hosts.as_ref().is_none_or(|ids| ids.iter().any(|id| id == host_id));
        let seconds = self.left_secs();
        (meant && seconds > 0).then(|| ClientAction::Timer { seconds, text: self.text.clone() })
    }
}

/// A page or program the teacher opens on the student PCs again and again.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct QuickItem {
    pub title: String,
    pub target: QuickTarget,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum QuickTarget {
    Page(String),
    Program(String),
}

impl QuickTarget {
    pub fn text(&self) -> &str {
        match self {
            Self::Page(t) | Self::Program(t) => t,
        }
    }

    /// Checked command for the student PCs.
    pub fn action(&self) -> Result<ClientAction, ValidationError> {
        Ok(match self {
            Self::Page(url) => ClientAction::OpenUrl { url: validate_lesson_url(url)? },
            Self::Program(program) => ClientAction::OpenApp { program: validate_program(program)? },
        })
    }
}

/// How the teacher set up the window, and saved lists. Kept apart from `config.json`: if the file
/// cannot be read only these comforts are lost, never the start of the server.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TeacherPrefs {
    /// `None`: like Windows.
    pub dark: Option<bool>,
    /// `screens`, `room` or `list`.
    pub view: String,
    /// Cards side by side; 0 = as many as fit.
    pub columns: usize,
    /// The panel beside the cards is closed.
    pub panel_hidden: bool,
    pub quick: Vec<QuickItem>,
    pub lock_notes: Vec<String>,
    pub messages: Vec<String>,
    /// Group name -> PCs.
    pub groups: BTreeMap<String, Vec<String>>,
    /// The teacher has named the lab; until then the main screen asks for it.
    pub lab_named: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_late_pc_gets_the_time_that_is_left() {
        let all = LessonTimer::new(300, " Etkinlik ", None);
        assert!(matches!(
            all.action_for("PC-01"),
            Some(ClientAction::Timer { seconds: 299..=300, text }) if text == "Etkinlik"
        ));
        let some = LessonTimer::new(300, "", Some(vec!["PC-02".into()]));
        assert!(some.action_for("PC-01").is_none());
        assert!(some.action_for("PC-02").is_some());
        let over = LessonTimer { ends_at: Instant::now(), ..all };
        assert!(over.action_for("PC-01").is_none());
    }

    #[test]
    fn saved_items_are_checked_again_before_they_are_sent() {
        let page = QuickTarget::Page("eba.gov.tr".into());
        assert_eq!(page.action(), Ok(ClientAction::OpenUrl { url: "https://eba.gov.tr".into() }));
        assert!(QuickTarget::Page("javascript:alert(1)".into()).action().is_err());
        assert!(QuickTarget::Program(r"\\sunucu\a.exe".into()).action().is_err());
    }

    #[test]
    fn prefs_of_another_version_stay_readable() {
        let p: TeacherPrefs = serde_json::from_str(r#"{"view":"room","yeni_alan":1}"#).unwrap();
        assert_eq!((p.view.as_str(), p.dark, p.columns), ("room", None, 0));
    }
}
