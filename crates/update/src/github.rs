// SPDX-License-Identifier: GPL-3.0-or-later
//! GitHub Releases selection for the teacher-PC updater (plan.md §8.1). Pure logic only:
//! the HTTP request lives in `elab-updater`. Downloaded assets are never trusted because of
//! where they came from; every package is verified with the embedded Ed25519 key afterwards.

use semver::Version;
use serde::{Deserialize, Serialize};

use crate::{check_upgrade_version, is_older};

/// `GET` this (newest first, includes pre-releases); the channel filters locally.
pub const RELEASES_API_URL: &str = "https://api.github.com/repos/Nuilas/ELab/releases?per_page=20";
/// Asset downloads must come from GitHub (they redirect to its CDN, which WinHTTP follows).
pub const ALLOWED_ASSET_PREFIX: &str = "https://github.com/Nuilas/ELab/releases/download/";
/// Hard cap on the API response we parse.
pub const MAX_RELEASES_JSON_BYTES: usize = 2 * 1024 * 1024;
/// Release notes shown in the version screen are truncated to this many characters.
pub const MAX_NOTES_CHARS: usize = 4000;

#[derive(Clone, Copy, Debug, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    /// Normal releases only (`vX.Y.Z`): every school.
    #[default]
    Stable,
    /// Also pre-releases (`vX.Y.Z-beta.N`): the developer's pilot lab.
    Beta,
}

impl Channel {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }

    /// Whether this channel offers `target` to a PC that runs `current`. Stable takes a PC with
    /// a test release back even to a lower number; Test only moves forward.
    pub fn offers(self, current: &str, target: &str) -> bool {
        match self {
            Self::Stable => {
                Version::parse(target).is_ok_and(|t| t.pre.is_empty()) && check_upgrade_version(current, target).is_ok()
            }
            Self::Beta => is_older(current, target),
        }
    }
}

#[derive(Clone, Debug, Deserialize)]
pub struct GhAsset {
    pub name: String,
    pub browser_download_url: String,
    #[serde(default)]
    pub size: u64,
}

#[derive(Clone, Debug, Deserialize)]
pub struct GhRelease {
    pub tag_name: String,
    #[serde(default)]
    pub draft: bool,
    #[serde(default)]
    pub prerelease: bool,
    #[serde(default)]
    pub body: Option<String>,
    #[serde(default)]
    pub html_url: String,
    #[serde(default)]
    pub published_at: Option<String>,
    #[serde(default)]
    pub assets: Vec<GhAsset>,
}

/// What the updater downloads for one release.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ReleaseChoice {
    pub version: String,
    pub prerelease: bool,
    pub notes: String,
    pub html_url: String,
    pub published_at: String,
    /// `ELab-<version>.epkg` (signed server installer).
    pub server_pkg_url: String,
    pub server_pkg_size: u64,
}

pub fn server_asset_name(version: &str) -> String {
    format!("ELab-{version}.epkg")
}

pub fn parse_releases(json: &[u8]) -> Result<Vec<GhRelease>, String> {
    if json.len() > MAX_RELEASES_JSON_BYTES {
        return Err("GitHub yanıtı çok büyük".into());
    }
    serde_json::from_slice(json).map_err(|e| format!("GitHub yanıtı okunamadı: {e}"))
}

fn truncate_chars(s: &str, max: usize) -> String {
    match s.char_indices().nth(max) {
        Some((i, _)) => format!("{}…", &s[..i]),
        None => s.to_owned(),
    }
}

/// Newest release that `channel` offers to `current` (see [`Channel::offers`]) and that carries a server
/// package from our own release download path. Drafts never count; a tag that is not
/// `v<semver>` is ignored rather than guessed at.
pub fn select_release(releases: &[GhRelease], channel: Channel, current: &str) -> Option<ReleaseChoice> {
    Version::parse(current).ok()?;
    let mut best: Option<(Version, ReleaseChoice)> = None;
    for r in releases {
        if r.draft || (r.prerelease && channel == Channel::Stable) {
            continue;
        }
        let Some(ver_str) = r.tag_name.strip_prefix('v') else { continue };
        let Ok(ver) = Version::parse(ver_str) else { continue };
        // A tag marked pre-release must carry a pre-release version and vice versa: a stable
        // channel must never install `0.3.0-beta.1` because someone forgot the checkbox.
        if r.prerelease != !ver.pre.is_empty() || !channel.offers(current, ver_str) {
            continue;
        }
        let want = server_asset_name(ver_str);
        let Some(asset) = r.assets.iter().find(|a| a.name == want) else { continue };
        if !asset.browser_download_url.starts_with(ALLOWED_ASSET_PREFIX) {
            continue;
        }
        if best.as_ref().is_some_and(|(b, _)| *b >= ver) {
            continue;
        }
        let choice = ReleaseChoice {
            version: ver_str.to_owned(),
            prerelease: r.prerelease,
            notes: truncate_chars(r.body.as_deref().unwrap_or("").trim(), MAX_NOTES_CHARS),
            html_url: r.html_url.clone(),
            published_at: r.published_at.clone().unwrap_or_default(),
            server_pkg_url: asset.browser_download_url.clone(),
            server_pkg_size: asset.size,
        };
        best = Some((ver, choice));
    }
    best.map(|(_, c)| c)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rel(tag: &str, pre: bool, draft: bool) -> GhRelease {
        let v = tag.trim_start_matches('v');
        GhRelease {
            tag_name: tag.into(),
            draft,
            prerelease: pre,
            body: Some("notlar".into()),
            html_url: String::new(),
            published_at: None,
            assets: vec![GhAsset {
                name: server_asset_name(v),
                browser_download_url: format!("{ALLOWED_ASSET_PREFIX}{tag}/{}", server_asset_name(v)),
                size: 10,
            }],
        }
    }

    #[test]
    fn channels_pick_newest_eligible_release() {
        let rs = vec![
            rel("v0.3.0-beta.2", true, false),
            rel("v0.2.1", false, false),
            rel("v0.4.0", false, true),
            rel("v0.2.0", false, false),
        ];
        assert_eq!(select_release(&rs, Channel::Stable, "0.2.0").unwrap().version, "0.2.1");
        assert_eq!(select_release(&rs, Channel::Beta, "0.2.0").unwrap().version, "0.3.0-beta.2");
        assert!(select_release(&rs, Channel::Stable, "0.2.1").is_none());
        // Beta lab moves on to the final release once it is out.
        let rs2 = vec![rel("v0.3.0", false, false), rel("v0.3.0-beta.2", true, false)];
        assert_eq!(select_release(&rs2, Channel::Beta, "0.3.0-beta.2").unwrap().version, "0.3.0");
    }

    #[test]
    fn stable_channel_takes_a_test_lab_back_and_test_never_goes_back() {
        let rs = vec![
            rel("v0.3.0-beta.2", true, false),
            rel("v0.2.1", false, false),
            rel("v0.2.0", false, false),
            rel("v0.1.0", false, false),
        ];
        let pick = |channel, current| select_release(&rs, channel, current).map(|c| c.version);
        assert_eq!(pick(Channel::Stable, "0.3.0-beta.2").as_deref(), Some("0.2.1"));
        assert_eq!(pick(Channel::Stable, "0.3.0"), None);
        assert_eq!(pick(Channel::Beta, "0.3.0-beta.2"), None);
        assert_eq!(pick(Channel::Beta, "0.3.0-beta.3"), None);
        assert_eq!(pick(Channel::Beta, "0.2.1").as_deref(), Some("0.3.0-beta.2"));
        assert_eq!(select_release(&rs[3..], Channel::Stable, "0.3.0-beta.2"), None);
        assert!(!Channel::Stable.offers("0.2.0", "0.3.0-beta.2"));
    }

    #[test]
    fn rejects_mislabeled_foreign_or_assetless_releases() {
        let mut unchecked_beta = rel("v0.3.0-beta.1", false, false);
        let mut foreign = rel("v0.5.0", false, false);
        foreign.assets[0].browser_download_url = "https://evil.example/ELab-0.5.0.epkg".into();
        let mut no_asset = rel("v0.6.0", false, false);
        no_asset.assets.clear();
        let bad_tag = rel("latest", false, false);
        unchecked_beta.prerelease = false;
        let rs = vec![unchecked_beta, foreign, no_asset, bad_tag];
        assert!(select_release(&rs, Channel::Stable, "0.2.0").is_none());
        assert!(select_release(&rs, Channel::Beta, "0.2.0").is_none());
    }

    #[test]
    fn notes_are_truncated_on_char_boundary() {
        let s = "ğ".repeat(10);
        assert_eq!(truncate_chars(&s, 3), "ğğğ…");
        assert_eq!(truncate_chars("kısa", 10), "kısa");
    }
}
