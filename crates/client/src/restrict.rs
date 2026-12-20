// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 3 hosts-file tamper detection helper (actual 4-tier WFP rules live in `win.rs`).

#![forbid(unsafe_code)]

use std::collections::HashSet;

use elab_proto::validate::{
    HOSTS_BEGIN_MARKER, HOSTS_END_MARKER, build_hosts_content, expand_hosts_names,
};

/// Names already redirected inside the current `hosts` ELab block (`0.0.0.0 name` lines).
fn names_in_elab_block(current_hosts: &str) -> HashSet<String> {
    let mut inside = false;
    let mut out = HashSet::new();
    for line in current_hosts.lines().map(str::trim) {
        if line == HOSTS_BEGIN_MARKER {
            inside = true;
        } else if line == HOSTS_END_MARKER {
            inside = false;
        } else if inside && let Some(name) = line.strip_prefix("0.0.0.0 ") {
            out.insert(name.trim().to_ascii_lowercase());
        }
    }
    out
}

/// Names the new list blocks that the current `hosts` does not block yet — the only ones whose
/// open connections need dropping (re-applying an unchanged list must not cut anything).
pub fn newly_blocked_names(current_hosts: &str, domains: &[String]) -> Vec<String> {
    let already = names_in_elab_block(current_hosts);
    expand_hosts_names(domains)
        .unwrap_or_default()
        .into_iter()
        .filter(|n| !already.contains(n))
        .collect()
}

/// Checks if the entire `hosts` file matches the expected ELab content (including lines
/// outside the `# ELab` markers so prepending an override above the block is detected).
pub fn hosts_matches_expected(current_hosts: &str, original_hosts: &str, domains: &[String]) -> bool {
    let Ok(expected) = build_hosts_content(original_hosts, domains) else {
        return false;
    };
    current_hosts.replace("\r\n", "\n").trim_end() == expected.replace("\r\n", "\n").trim_end()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hosts_tamper_detection_spots_student_edits() {
        let orig = "127.0.0.1 localhost";
        let domains = vec!["youtube.com".into()];
        let generated = build_hosts_content(orig, &domains).unwrap();
        assert!(hosts_matches_expected(&generated, orig, &domains));
        let tampered = generated.replace("0.0.0.0 youtube.com", "# removed");
        assert!(!hosts_matches_expected(&tampered, orig, &domains));
    }

    #[test]
    fn newly_blocked_skips_names_already_in_block() {
        let orig = "127.0.0.1 localhost";
        let current = build_hosts_content(orig, &["oyun.com".into()]).unwrap();
        let fresh = newly_blocked_names(&current, &["oyun.com".into(), "video.net".into()]);
        assert_eq!(fresh, ["video.net", "www.video.net"]);
        assert!(newly_blocked_names(&current, &["www.oyun.com".into()]).is_empty());
    }
}
