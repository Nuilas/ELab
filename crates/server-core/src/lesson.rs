// SPDX-License-Identifier: GPL-3.0-or-later
//! The teacher's own saved lists and window settings.

#![forbid(unsafe_code)]

use elab_proto::messages::ClientAction;
use elab_proto::validate::{ValidationError, validate_lesson_url, validate_program};
use serde::{Deserialize, Serialize};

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
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct TeacherPrefs {
    /// `None`: like Windows, `Some(false)`: light (default), `Some(true)`: dark.
    pub dark: Option<bool>,
    /// `screens`, `room` or `list`.
    pub view: String,
    /// Cards side by side; 0 = as many as fit.
    pub columns: usize,
    /// Width of the menu at the side, in points; 0 = the usual one.
    pub menu_width: u32,
    pub menu_hidden: bool,
    pub quick: Vec<QuickItem>,
    pub lock_notes: Vec<String>,
    pub messages: Vec<String>,
    /// The teacher has named the lab; until then the main screen asks for it.
    pub lab_named: bool,
}

impl Default for TeacherPrefs {
    fn default() -> Self {
        Self {
            dark: Some(false),
            view: String::new(),
            columns: 0,
            menu_width: 0,
            menu_hidden: false,
            quick: Vec::new(),
            lock_notes: Vec::new(),
            messages: Vec::new(),
            lab_named: false,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!((p.view.as_str(), p.dark, p.columns, p.menu_hidden), ("room", Some(false), 0, false));
        // 0.3.1 still saved the closed panel and the groups.
        let old = r#"{"view":"list","panel_hidden":true,"groups":{"Ön sıra":["PC-01"]},"messages":["Kaydedin"]}"#;
        let p: TeacherPrefs = serde_json::from_str(old).unwrap();
        assert_eq!((p.view.as_str(), p.messages.len(), p.menu_width), ("list", 1, 0));
    }
}
