// SPDX-License-Identifier: GPL-3.0-or-later
//! "Yenilikler": what an update added, fixed and removed. Opens by itself once after an update
//! (plan.md §8.1) and from Ayarlar → Güncelleme ve yedek. The text is `CHANGELOG.md`, built into `ELab.exe`.

#![forbid(unsafe_code)]

use elab_update::changelog::{self, Kind, Notes, Release};
use rune::{El, col, row, text};
use rune_kit_core::{Badge, BadgeVariant, Button, ButtonVariant, ControlSize, Dialog, Kit};

use crate::bridge::UiCommand;
use crate::model::AppState;

const CHANGELOG: &str = include_str!("../../../CHANGELOG.md");
const CURRENT: &str = env!("CARGO_PKG_VERSION");

pub struct ReleaseNotes {
    /// Newest first, never empty.
    releases: Vec<Release>,
    from_settings: bool,
}

/// Releases that the teacher has not been told about; `seen` as in [`changelog::news`].
pub fn unseen(seen: &str) -> Vec<Release> {
    changelog::parse(CHANGELOG).map(|log| changelog::news(log, seen, CURRENT)).unwrap_or_default()
}

impl AppState {
    pub fn show_release_notes_after_update(&mut self, releases: Vec<Release>) {
        if !releases.is_empty() {
            self.marquee = None;
            self.release_notes = Some(ReleaseNotes { releases, from_settings: false });
        }
    }

    pub fn open_release_notes(&mut self) {
        let releases = unseen("");
        if !releases.is_empty() {
            self.settings_open = false;
            self.release_notes = Some(ReleaseNotes { releases, from_settings: true });
        }
    }

    /// Only closing counts as seen: after a power cut the notes open again.
    pub fn close_release_notes(&mut self) {
        let Some(notes) = self.release_notes.take() else { return };
        if notes.from_settings {
            self.settings_open = true;
        } else if let Some(b) = &self.bridge {
            b.send(UiCommand::ReleaseNotesSeen);
        }
    }
}

/// The sections that have entries, each with its entries as plain lines.
pub fn notes_list(notes: &Notes, k: &Kit) -> El {
    let mut list = col().w_full().gap(14.0);
    for kind in Kind::ALL {
        let entries = notes.of(kind);
        if entries.is_empty() {
            continue;
        }
        let variant = match kind {
            Kind::Added => BadgeVariant::Success,
            Kind::Fixed => BadgeVariant::Accent,
            Kind::Removed => BadgeVariant::Neutral,
        };
        let mut section = col()
            .w_full()
            .gap(6.0)
            .child(row().child(Badge::new(kind.title()).variant(variant).build(k)));
        for entry in entries {
            section = section.child(
                row()
                    .w_full()
                    .gap(8.0)
                    .items_start()
                    .child(text("•").font(k.ty.small).color(k.c.text_faint).a11y_hidden())
                    .child(text(entry.clone()).font(k.ty.small).color(k.c.text_base).wrap().grow(1.0).min_w(0.0)),
            );
        }
        list = list.child(section);
    }
    list
}

pub fn dialog(s: &AppState, k: &Kit, overlays: &mut Vec<El>) {
    let Some(shown) = &s.release_notes else { return };
    let Some(newest) = shown.releases.first() else { return };
    let title = if shown.from_settings { "Sürüm notları" } else { "ELab güncellendi" };
    let several = shown.releases.len() > 1;
    let description = if several {
        format!("Yeni sürüm: {}. Son kullandığınız sürümden bu yana değişenler:", newest.version)
    } else {
        format!("Sürüm {} · {}", newest.version, newest.date)
    };
    let mut body = col().w_full().gap(20.0);
    for release in &shown.releases {
        let mut block = col().w_full().gap(10.0);
        if several {
            block = block.child(
                text(format!("{} · {}", release.version, release.date)).font(k.ty.small_medium).color(k.c.text_muted),
            );
        }
        body = body.child(block.child(notes_list(&release.notes, k)));
    }
    let mut dialog = Dialog::new("release-notes", title)
        .description(description)
        .open(true)
        .width(560.0)
        .fit()
        .body_padded(true)
        .body_scrollable(true)
        .close_label("Kapat")
        .on_close(AppState::close_release_notes)
        .child(body)
        .footer(
            Button::new("Tamam")
                .variant(ButtonVariant::Contrast)
                .control_size(ControlSize::Small)
                .on_press(AppState::close_release_notes)
                .build(k)
                .key("btn-release-notes-ok"),
        );
    if shown.from_settings {
        dialog = dialog.focus_return("btn-release-notes");
    }
    dialog.build(k, overlays);
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fails when `CHANGELOG.md` is malformed or the version was raised without notes
    /// (docs/GELISTIRME.md, "Sürüm notu").
    #[test]
    fn this_version_has_release_notes() {
        let log = changelog::parse(CHANGELOG).unwrap_or_else(|e| panic!("{e}"));
        assert!(
            log.releases.iter().any(|r| r.version.to_string() == CURRENT),
            "CHANGELOG.md içinde \"## [{CURRENT}] - YYYY-AA-GG\" başlığı yok"
        );
    }
}
