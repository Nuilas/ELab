// SPDX-License-Identifier: GPL-3.0-or-later
//! `CHANGELOG.md` is the only source of release notes: ELab shows them after an update, `epkg
//! notes` turns them into the text of the GitHub release, and a test in `server-ui` fails while
//! the current version has none. The rules for writing them are in `docs/GELISTIRME.md`.

use semver::Version;

/// Heading of the changes that no release contains yet.
pub const UNRELEASED: &str = "Yayınlanmadı";
/// One entry is one short sentence.
pub const MAX_ENTRY_CHARS: usize = 160;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Added,
    Fixed,
    Removed,
}

impl Kind {
    pub const ALL: [Self; 3] = [Self::Added, Self::Fixed, Self::Removed];

    pub fn title(self) -> &'static str {
        match self {
            Self::Added => "Eklendi",
            Self::Fixed => "Düzeltildi",
            Self::Removed => "Çıkarıldı",
        }
    }
}

/// The entries of one release, by [`Kind`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Notes([Vec<String>; 3]);

impl Notes {
    pub fn of(&self, kind: Kind) -> &[String] {
        &self.0[kind as usize]
    }

    pub fn is_empty(&self) -> bool {
        self.0.iter().all(Vec::is_empty)
    }

    /// The text of the GitHub release; [`parse_notes`] reads it back.
    pub fn to_markdown(&self) -> String {
        let sections: Vec<String> = Kind::ALL
            .into_iter()
            .filter(|k| !self.of(*k).is_empty())
            .map(|k| format!("### {}\n\n- {}\n", k.title(), self.of(k).join("\n- ")))
            .collect();
        sections.join("\n")
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Release {
    pub version: Version,
    /// "23 Aralık 2026".
    pub date: String,
    pub notes: Notes,
}

#[derive(Debug, Default)]
pub struct Changelog {
    pub unreleased: Notes,
    /// Newest first.
    pub releases: Vec<Release>,
}

#[derive(Default)]
struct NotesReader {
    notes: Notes,
    seen: [bool; 3],
    kind: Option<Kind>,
}

impl NotesReader {
    fn line(&mut self, line: &str) -> Result<(), String> {
        if line.trim().is_empty() {
            return Ok(());
        }
        if let Some(title) = line.strip_prefix("### ") {
            let kind = Kind::ALL
                .into_iter()
                .find(|k| k.title() == title.trim())
                .ok_or_else(|| format!("bilinmeyen bölüm \"{}\" (Eklendi, Düzeltildi, Çıkarıldı)", title.trim()))?;
            if std::mem::replace(&mut self.seen[kind as usize], true) {
                return Err(format!("\"{}\" bölümü iki kez yazılmış", kind.title()));
            }
            self.kind = Some(kind);
            return Ok(());
        }
        let Some(kind) = self.kind else {
            return Err("madde bir bölümün (Eklendi, Düzeltildi, Çıkarıldı) altında olmalı".into());
        };
        let entries = &mut self.notes.0[kind as usize];
        if let Some(entry) = line.strip_prefix("- ") {
            entries.push(entry.trim().to_owned());
        } else if let (Some(more), Some(last)) = (line.strip_prefix("  "), entries.last_mut()) {
            last.push(' ');
            last.push_str(more.trim());
        } else {
            return Err(format!("madde \"- \" ile başlamalı: {line}"));
        }
        let entry = entries.last().map_or("", String::as_str);
        if entry.is_empty() {
            return Err("boş madde".into());
        }
        if entry.chars().count() > MAX_ENTRY_CHARS {
            return Err(format!("madde {MAX_ENTRY_CHARS} karakterden uzun: {entry}"));
        }
        // The window shows plain text.
        if ["`", "**", "](", "<"].iter().any(|m| entry.contains(m)) {
            return Err(format!("madde düz metin olmalı (biçim işareti yok): {entry}"));
        }
        Ok(())
    }
}

/// Sections without a version heading, as in the text of a GitHub release. `None` for the texts
/// that GitHub generated for older releases.
pub fn parse_notes(text: &str) -> Option<Notes> {
    let mut reader = NotesReader::default();
    for line in text.lines() {
        reader.line(line).ok()?;
    }
    (!reader.notes.is_empty()).then_some(reader.notes)
}

fn turkish_date(iso: &str) -> Option<String> {
    const MONTHS: [&str; 12] = [
        "Ocak", "Şubat", "Mart", "Nisan", "Mayıs", "Haziran", "Temmuz", "Ağustos", "Eylül", "Ekim", "Kasım",
        "Aralık",
    ];
    let parts: Vec<&str> = iso.split('-').collect();
    let [y, m, d] = parts[..] else { return None };
    let digits = |s: &str, n: usize| s.len() == n && s.bytes().all(|b| b.is_ascii_digit());
    if !(digits(y, 4) && digits(m, 2) && digits(d, 2)) {
        return None;
    }
    let month = MONTHS.get(m.parse::<usize>().ok()?.checked_sub(1)?)?;
    let day: u8 = d.parse().ok()?;
    (1..=31).contains(&day).then(|| format!("{day} {month} {y}"))
}

/// Strict on purpose: a mistake must fail in CI, not show up in a teacher's window.
pub fn parse(text: &str) -> Result<Changelog, String> {
    /// `None` while reading [`UNRELEASED`].
    type Head = Option<(Version, String)>;
    fn close(log: &mut Changelog, open: Option<(Head, NotesReader)>) -> Result<(), String> {
        let Some((head, reader)) = open else { return Ok(()) };
        let Some((version, date)) = head else {
            log.unreleased = reader.notes;
            return Ok(());
        };
        if reader.notes.is_empty() {
            return Err(format!("{version} sürümünün notu yok"));
        }
        if log.releases.last().is_some_and(|newer| newer.version <= version) {
            return Err(format!("{version} yanlış yerde: en yeni sürüm en üstte olmalı"));
        }
        log.releases.push(Release { version, date, notes: reader.notes });
        Ok(())
    }

    let mut log = Changelog::default();
    let mut open: Option<(Head, NotesReader)> = None;
    for (i, line) in text.lines().enumerate() {
        let at = |e: String| format!("CHANGELOG.md satır {}: {e}", i + 1);
        if let Some(title) = line.strip_prefix("## ") {
            let title = title.trim();
            let head = if title == format!("[{UNRELEASED}]") {
                if open.is_some() {
                    return Err(at(format!("[{UNRELEASED}] yalnız bir kez ve en üstte olur")));
                }
                None
            } else {
                let (version, date) = title
                    .strip_prefix('[')
                    .and_then(|t| t.split_once("] - "))
                    .and_then(|(v, d)| Some((Version::parse(v).ok()?, turkish_date(d)?)))
                    .ok_or_else(|| at(format!("başlık \"## [1.2.3] - 2026-12-23\" biçiminde olmalı: {title}")))?;
                Some((version, date))
            };
            close(&mut log, open.take()).map_err(at)?;
            open = Some((head, NotesReader::default()));
        } else if let Some((_, reader)) = &mut open {
            reader.line(line).map_err(at)?;
        }
    }
    close(&mut log, open).map_err(|e| format!("CHANGELOG.md: {e}"))?;
    Ok(log)
}

/// What is new since the version `seen`, newest first. A version before this feature did not
/// record what it had shown (`seen` is empty): then only the notes of `current`.
pub fn news(log: Changelog, seen: &str, current: &str) -> Vec<Release> {
    let Ok(current) = Version::parse(current) else { return Vec::new() };
    let seen = Version::parse(seen).ok();
    log.releases
        .into_iter()
        .filter(|r| match &seen {
            Some(seen) => r.version > *seen && r.version <= current,
            None => r.version == current,
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const LOG: &str = "# Sürüm notları\n\nAçıklama.\n\n## [Yayınlanmadı]\n\n### Eklendi\n\n- Henüz çıkmadı.\n\n\
        ## [0.2.0] - 2026-12-23\n\n### Eklendi\n\n- Bir özellik\n  iki satırda.\n- İkincisi.\n\n### Çıkarıldı\n\n- Eski ekran.\n\n\
        ## [0.2.0-beta.1] - 2026-12-01\n\n### Düzeltildi\n\n- Bir hata.\n\n## [0.1.0] - 2026-11-09\n\n### Eklendi\n\n- İlk sürüm.\n";

    fn versions(releases: &[Release]) -> Vec<String> {
        releases.iter().map(|r| r.version.to_string()).collect()
    }

    #[test]
    fn reads_versions_dates_and_sections() {
        let log = parse(LOG).unwrap();
        assert_eq!(log.unreleased.of(Kind::Added), ["Henüz çıkmadı."]);
        assert_eq!(versions(&log.releases), ["0.2.0", "0.2.0-beta.1", "0.1.0"]);
        assert_eq!(log.releases[0].date, "23 Aralık 2026");
        assert_eq!(log.releases[2].date, "9 Kasım 2026");
        assert_eq!(log.releases[0].notes.of(Kind::Added), ["Bir özellik iki satırda.", "İkincisi."]);
        assert!(log.releases[0].notes.of(Kind::Fixed).is_empty());
        assert_eq!(log.releases[0].notes.of(Kind::Removed), ["Eski ekran."]);
    }

    #[test]
    fn github_text_reads_back_and_foreign_text_does_not() {
        let notes = parse(LOG).unwrap().releases.remove(0).notes;
        assert_eq!(parse_notes(&notes.to_markdown()), Some(notes));
        assert_eq!(parse_notes("## What's Changed\n* fix by someone"), None);
        assert_eq!(parse_notes(""), None);
    }

    #[test]
    fn news_covers_every_skipped_version_once() {
        let news = |seen, current| versions(&news(parse(LOG).unwrap(), seen, current));
        assert_eq!(news("0.1.0", "0.2.0"), ["0.2.0", "0.2.0-beta.1"]);
        assert_eq!(news("0.2.0-beta.1", "0.2.0"), ["0.2.0"]);
        assert_eq!(news("0.1.0", "0.2.0-beta.1"), ["0.2.0-beta.1"]);
        assert!(news("0.2.0", "0.2.0").is_empty());
        assert!(news("0.3.0", "0.2.0").is_empty(), "older version started again");
        assert_eq!(news("", "0.2.0"), ["0.2.0"]);
    }

    #[test]
    fn mistakes_are_named() {
        let release = |body: &str| format!("## [0.1.0] - 2026-12-23\n{body}");
        for (text, want) in [
            (release(""), "notu yok"),
            (release("### Değişti\n- a"), "bilinmeyen bölüm"),
            (release("### Eklendi\n- a\n### Eklendi\n- b"), "iki kez"),
            (release("- a"), "altında olmalı"),
            (release("### Eklendi\n* a"), "ile başlamalı"),
            (release("### Eklendi\n- `kod`"), "düz metin"),
            (release(&format!("### Eklendi\n- {}", "a".repeat(MAX_ENTRY_CHARS + 1))), "uzun"),
            ("## 0.1.0\n### Eklendi\n- a".into(), "biçiminde"),
            ("## [0.1.0] - 23.12.2026\n### Eklendi\n- a".into(), "biçiminde"),
            (format!("{}\n## [0.2.0] - 2026-12-24\n### Eklendi\n- b", release("### Eklendi\n- a")), "yanlış yerde"),
            (format!("{}\n## [Yayınlanmadı]", release("### Eklendi\n- a")), "en üstte"),
        ] {
            let e = parse(&text).unwrap_err();
            assert!(e.contains(want), "{text:?} → {e}");
        }
    }
}
