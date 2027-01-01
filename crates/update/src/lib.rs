// SPDX-License-Identifier: GPL-3.0-or-later
//! ELab signed update verification (Ed25519 + anti-downgrade + component binding),
//! the `.epkg` package container, the release public key embedded at build time, and the
//! crash-safe client update state machine (`update.json` + temporary `Winlogon\Shell` rollback).

#![forbid(unsafe_code)]

pub mod changelog;
pub mod github;
pub mod ipc;

use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Maximum time an in-progress update may remain unfinished before forcing rollback + re-freeze.
pub const UPDATE_SAFETY_TIMEOUT_SECS: i64 = 10 * 60;

/// `.epkg` = MAGIC | u32 BE manifest length | manifest JSON | payload (the exe / installer).
pub const PACKAGE_MAGIC: &[u8; 8] = b"EPKG001\n";
pub const MAX_MANIFEST_BYTES: usize = 4 * 1024;
/// Upper bound for a package (client exe or server installer); also bounds memory on receive.
pub const MAX_PACKAGE_BYTES: usize = 96 * 1024 * 1024;

/// Hex Ed25519 release public key, injected by `release.yml` at compile time
/// (`ELAB_UPDATE_PUBKEY_HEX`). Not set (local/dev builds) → updates are disabled:
/// the verifier fails closed instead of trusting a placeholder key.
pub const EMBEDDED_PUBKEY_HEX: Option<&str> = option_env!("ELAB_UPDATE_PUBKEY_HEX");

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum UpdateError {
    #[error("invalid semver: {0}")]
    InvalidVersion(String),
    #[error("downgrade or same-version rejected: target {target} <= current {current}")]
    DowngradeRejected { current: String, target: String },
    #[error("package hash mismatch")]
    HashMismatch,
    #[error("invalid Ed25519 signature or public key")]
    SignatureInvalid,
    #[error("package is for component {found:?}, expected {expected:?}")]
    WrongComponent { expected: Component, found: Component },
    #[error("bad package format: {0}")]
    Format(String),
    #[error("updates disabled: this build has no embedded release public key")]
    UpdatesDisabled,
}

/// Which binary a package carries. Part of the signed message, so a validly signed server
/// installer can never be replayed to students as a client binary (or vice versa).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Component {
    Client,
    Server,
}

impl Component {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Server => "server",
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct UpdateManifest {
    pub component: Component,
    pub version: String,
    pub sha256_hex: String,
    pub sig_hex: String,
    /// The release changes something that cannot be hot-swapped on a frozen PC (driver, UWF
    /// configuration, service account, …): clients must use the two-reboot unfreeze flow
    /// (plan.md §8.1). Part of the signed message, so the server cannot flip it.
    #[serde(default)]
    pub requires_unfreeze: bool,
}

/// Exact bytes covered by the release signature (v3 adds `requires_unfreeze`).
pub fn signed_message(component: Component, version: &str, sha256_hex: &str, requires_unfreeze: bool) -> String {
    format!(
        "elab-update-v3|{}|{}|{}|ru={}",
        component.as_str(),
        version,
        sha256_hex.to_ascii_lowercase(),
        u8::from(requires_unfreeze)
    )
}

/// The embedded release key, or `UpdatesDisabled` for builds without one.
pub fn embedded_release_pubkey() -> Result<[u8; 32], UpdateError> {
    parse_pubkey_hex(EMBEDDED_PUBKEY_HEX.ok_or(UpdateError::UpdatesDisabled)?)
}

pub fn parse_pubkey_hex(hex_str: &str) -> Result<[u8; 32], UpdateError> {
    let raw = hex::decode(hex_str.trim()).map_err(|_| UpdateError::SignatureInvalid)?;
    raw.try_into().map_err(|_| UpdateError::SignatureInvalid)
}

/// Oldest stable release a test release may be left for. Raise it with every stable release that
/// closes a security hole, so that switching channels cannot bring the hole back.
const SWITCH_FLOOR: Version = Version::new(0, 2, 0);

/// Whether `target` may replace `current`: a newer version always; an older one only when it
/// takes a test release (`-beta.N`) back to a stable one. Everything else is a downgrade.
fn may_replace(current: &Version, target: &Version) -> bool {
    let leaves_test = !current.pre.is_empty() && target.pre.is_empty() && *target >= SWITCH_FLOOR;
    target > current || leaves_test
}

/// Validates that `target` may be installed over `current` (see [`may_replace`]).
pub fn check_upgrade_version(current: &str, target: &str) -> Result<Version, UpdateError> {
    let cur = Version::parse(current).map_err(|_| UpdateError::InvalidVersion(current.into()))?;
    let tgt = Version::parse(target).map_err(|_| UpdateError::InvalidVersion(target.into()))?;
    if !may_replace(&cur, &tgt) {
        return Err(UpdateError::DowngradeRejected {
            current: current.into(),
            target: target.into(),
        });
    }
    Ok(tgt)
}

/// `true` when `installed` is a valid SemVer strictly older than `target`. An unparsable
/// installed version (old/odd client) counts as older so it can still be updated.
pub fn is_older(installed: &str, target: &str) -> bool {
    match (Version::parse(installed.trim()), Version::parse(target.trim())) {
        (Ok(i), Ok(t)) => i < t,
        (Err(_), Ok(_)) => true,
        _ => false,
    }
}

/// Whether a student PC with `installed` should get `target`, the version of its server: when it
/// is older, or runs a test release while the server went back to a stable one.
pub fn should_follow(installed: &str, target: &str) -> bool {
    is_older(installed, target) || check_upgrade_version(installed.trim(), target.trim()).is_ok()
}

/// Verifies component, version (no downgrade), SHA-256 and the Ed25519 signature.
pub fn verify_signed_package(
    current_version: &str,
    expected: Component,
    manifest: &UpdateManifest,
    package_bytes: &[u8],
    pubkey: &[u8; 32],
) -> Result<Version, UpdateError> {
    if manifest.component != expected {
        return Err(UpdateError::WrongComponent { expected, found: manifest.component });
    }
    let new_ver = check_upgrade_version(current_version, &manifest.version)?;
    let actual_hash = hex::encode(Sha256::digest(package_bytes));
    if !actual_hash.eq_ignore_ascii_case(&manifest.sha256_hex) {
        return Err(UpdateError::HashMismatch);
    }
    let vk = VerifyingKey::from_bytes(pubkey).map_err(|_| UpdateError::SignatureInvalid)?;
    let sig_bytes = hex::decode(&manifest.sig_hex).map_err(|_| UpdateError::SignatureInvalid)?;
    let sig_arr: [u8; 64] = sig_bytes.try_into().map_err(|_| UpdateError::SignatureInvalid)?;
    let sig = Signature::from_bytes(&sig_arr);
    let msg = signed_message(manifest.component, &manifest.version, &actual_hash, manifest.requires_unfreeze);
    vk.verify_strict(msg.as_bytes(), &sig)
        .map_err(|_| UpdateError::SignatureInvalid)?;
    Ok(new_ver)
}

/// Builds a `.epkg` container (used by the release signing tool).
pub fn encode_package(manifest: &UpdateManifest, payload: &[u8]) -> Result<Vec<u8>, UpdateError> {
    let json = serde_json::to_vec(manifest).map_err(|e| UpdateError::Format(e.to_string()))?;
    if json.len() > MAX_MANIFEST_BYTES || payload.len() > MAX_PACKAGE_BYTES {
        return Err(UpdateError::Format("package too large".into()));
    }
    let mut out = Vec::with_capacity(PACKAGE_MAGIC.len() + 4 + json.len() + payload.len());
    out.extend_from_slice(PACKAGE_MAGIC);
    out.extend_from_slice(&(json.len() as u32).to_be_bytes());
    out.extend_from_slice(&json);
    out.extend_from_slice(payload);
    Ok(out)
}

/// Parses a `.epkg` container with strict bounds (no allocation driven by untrusted lengths).
pub fn decode_package(bytes: &[u8]) -> Result<(UpdateManifest, &[u8]), UpdateError> {
    let fmt = |m: &str| UpdateError::Format(m.into());
    if bytes.len() > PACKAGE_MAGIC.len() + 4 + MAX_MANIFEST_BYTES + MAX_PACKAGE_BYTES {
        return Err(fmt("package too large"));
    }
    let rest = bytes.strip_prefix(PACKAGE_MAGIC.as_slice()).ok_or_else(|| fmt("bad magic"))?;
    let (len_raw, rest) = rest.split_at_checked(4).ok_or_else(|| fmt("truncated header"))?;
    let len = u32::from_be_bytes(len_raw.try_into().map_err(|_| fmt("truncated header"))?) as usize;
    if len == 0 || len > MAX_MANIFEST_BYTES {
        return Err(fmt("manifest length out of bounds"));
    }
    let (json, payload) = rest.split_at_checked(len).ok_or_else(|| fmt("truncated manifest"))?;
    let manifest: UpdateManifest = serde_json::from_slice(json).map_err(|e| UpdateError::Format(e.to_string()))?;
    if payload.is_empty() {
        return Err(fmt("empty payload"));
    }
    Ok((manifest, payload))
}

/// Parses + fully verifies a `.epkg` against the embedded (or given) key.
pub fn verify_package_file<'a>(
    current_version: &str,
    expected: Component,
    bytes: &'a [u8],
    pubkey: &[u8; 32],
) -> Result<(UpdateManifest, &'a [u8]), UpdateError> {
    let (manifest, payload) = decode_package(bytes)?;
    verify_signed_package(current_version, expected, &manifest, payload, pubkey)?;
    Ok((manifest, payload))
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum UpdatePhase {
    Coz,
    Guncelle,
    Dogrula,
    Dondur,
}

/// Persisted in `%ProgramData%\ELabIstemci\update.json` (UWF-excluded) so power loss
/// always restores `Winlogon\Shell` (`explorer.exe`) and re-enables UWF.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct ClientUpdateState {
    pub phase: UpdatePhase,
    pub from_version: String,
    pub to_version: String,
    pub started_at_unix: i64,
    pub had_uwf_enabled: bool,
    pub original_shell: String,
    pub woken_by_wol: bool,
    /// Reboot-less update on a frozen PC: the swapped exe is persisted with
    /// `uwfmgr file commit` instead of turning UWF off (plan.md §8.1). `had_uwf_enabled`
    /// is `false` in this mode, so no phase ever disables or re-enables the filter.
    #[serde(default)]
    pub hot_commit: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RecoveryAction {
    Continue(UpdatePhase),
    ForceRollbackRestoreShellAndRefreeze,
}

impl ClientUpdateState {
    pub fn evaluate_on_boot(&self, now_unix: i64) -> RecoveryAction {
        if now_unix.saturating_sub(self.started_at_unix) >= UPDATE_SAFETY_TIMEOUT_SECS {
            RecoveryAction::ForceRollbackRestoreShellAndRefreeze
        } else {
            RecoveryAction::Continue(self.phase)
        }
    }
}

/// Per-PC progress of a server-driven client update job (plan.md §8.1 card states).
#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum HostUpdateStatus {
    /// Offline; waiting for it to connect (WoL sent where possible).
    Bekliyor,
    /// Command + package sent; the PC is working through `update.json` phases.
    Gonderildi,
    /// Reconnected with the target version.
    Guncel,
    /// Reconnected with an older version after the job was sent (client rolled back).
    GeriAlindi,
    /// Did not connect within the reach timeout; still updated whenever it connects.
    Ulasilamadi,
    /// The client reported an error (message kept in the job).
    Hata,
}

#[cfg(test)]
mod tests {
    use super::*;
    use ed25519_dalek::{Signer, SigningKey};

    fn signed(sk: &SigningKey, component: Component, version: &str, pkg: &[u8]) -> UpdateManifest {
        let hash = hex::encode(Sha256::digest(pkg));
        let sig = hex::encode(sk.sign(signed_message(component, version, &hash, false).as_bytes()).to_bytes());
        UpdateManifest { component, version: version.into(), sha256_hex: hash, sig_hex: sig, requires_unfreeze: false }
    }

    #[test]
    fn accepts_valid_upgrade_and_rejects_tamper_wrong_key_downgrade_and_component_swap() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let pkg = b"fake-signed-client-binary";
        let manifest = signed(&sk, Component::Client, "0.2.0", pkg);

        assert!(verify_signed_package("0.1.0", Component::Client, &manifest, pkg, &pk).is_ok());
        assert!(matches!(
            verify_signed_package("0.3.0", Component::Client, &manifest, pkg, &pk),
            Err(UpdateError::DowngradeRejected { .. })
        ));
        let bad_pk = SigningKey::from_bytes(&[9u8; 32]).verifying_key().to_bytes();
        assert_eq!(
            verify_signed_package("0.1.0", Component::Client, &manifest, pkg, &bad_pk),
            Err(UpdateError::SignatureInvalid)
        );
        assert_eq!(
            verify_signed_package("0.1.0", Component::Client, &manifest, b"corrupted", &pk),
            Err(UpdateError::HashMismatch)
        );
        // A server installer signature must not be accepted as a client binary.
        assert!(matches!(
            verify_signed_package("0.1.0", Component::Server, &manifest, pkg, &pk),
            Err(UpdateError::WrongComponent { .. })
        ));
        // Relabeling the component breaks the signature.
        let mut relabeled = manifest.clone();
        relabeled.component = Component::Server;
        assert_eq!(
            verify_signed_package("0.1.0", Component::Server, &relabeled, pkg, &pk),
            Err(UpdateError::SignatureInvalid)
        );
        // The server cannot downgrade a "requires unfreeze" release to a hot swap (or back).
        let mut flipped = manifest.clone();
        flipped.requires_unfreeze = true;
        assert_eq!(
            verify_signed_package("0.1.0", Component::Client, &flipped, pkg, &pk),
            Err(UpdateError::SignatureInvalid)
        );
        // Pre-release ordering: a beta upgrades to the same-numbered final release.
        assert!(check_upgrade_version("0.2.0-beta.1", "0.2.0-beta.2").is_ok());
        assert!(check_upgrade_version("0.2.0-beta.2", "0.2.0").is_ok());
        assert!(check_upgrade_version("0.2.0", "0.2.0-beta.3").is_err());
    }

    #[test]
    fn only_a_test_release_goes_back_and_only_to_a_stable_one() {
        assert!(check_upgrade_version("0.3.0-beta.2", "0.2.1").is_ok());
        assert!(check_upgrade_version("0.2.1-beta.1", "0.2.0").is_ok());
        for (current, target) in [
            ("0.3.0", "0.2.1"),
            ("0.3.0-beta.2", "0.3.0-beta.1"),
            ("0.3.0-beta.2", "0.3.0-beta.2"),
            ("0.3.0-beta.2", "0.1.0"),
            ("0.2.0", "0.2.0"),
        ] {
            assert!(check_upgrade_version(current, target).is_err(), "{current} -> {target}");
            assert!(!should_follow(current, target), "{current} -> {target}");
        }
        assert!(should_follow("0.3.0-beta.2", "0.2.1") && should_follow("0.2.0", "0.2.1"));
        assert!(should_follow("", "0.2.1"), "an unreadable version is updated");

        // Going back changes nothing about the signature and hash checks.
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let manifest = signed(&sk, Component::Client, "0.2.1", b"exe");
        assert!(verify_signed_package("0.3.0-beta.2", Component::Client, &manifest, b"exe", &pk).is_ok());
        assert!(verify_signed_package("0.3.0-beta.2", Component::Client, &manifest, b"exE", &pk).is_err());
    }

    #[test]
    fn package_container_roundtrips_and_rejects_garbage() {
        let sk = SigningKey::from_bytes(&[7u8; 32]);
        let pk = sk.verifying_key().to_bytes();
        let pkg = b"exe-bytes";
        let manifest = signed(&sk, Component::Client, "0.2.0", pkg);
        let file = encode_package(&manifest, pkg).unwrap();
        let (m, payload) = verify_package_file("0.1.0", Component::Client, &file, &pk).unwrap();
        assert_eq!(m, manifest);
        assert_eq!(payload, pkg);

        assert!(matches!(decode_package(b"MZ\x90\x00"), Err(UpdateError::Format(_))));
        let mut huge_len = file.clone();
        huge_len[8..12].copy_from_slice(&u32::MAX.to_be_bytes());
        assert!(matches!(decode_package(&huge_len), Err(UpdateError::Format(_))));
        assert!(matches!(decode_package(&file[..20]), Err(UpdateError::Format(_))));
    }

    #[test]
    fn builds_without_embedded_key_fail_closed_and_release_key_decodes() {
        match EMBEDDED_PUBKEY_HEX {
            None => assert_eq!(embedded_release_pubkey(), Err(UpdateError::UpdatesDisabled)),
            Some(_) => {
                let key = embedded_release_pubkey().expect("embedded release pubkey must decode");
                assert!(key.iter().any(|&b| b != 0), "release pubkey must not be all-zero");
            }
        }
    }

    #[test]
    fn boot_safety_net_forces_shell_restore_and_refreeze_after_timeout() {
        let st = ClientUpdateState {
            phase: UpdatePhase::Guncelle,
            from_version: "0.1.0".into(),
            to_version: "0.2.0".into(),
            started_at_unix: 1000,
            had_uwf_enabled: true,
            original_shell: "explorer.exe".into(),
            woken_by_wol: true,
            hot_commit: false,
        };
        assert_eq!(st.evaluate_on_boot(1200), RecoveryAction::Continue(UpdatePhase::Guncelle));
        assert_eq!(
            st.evaluate_on_boot(1000 + UPDATE_SAFETY_TIMEOUT_SECS),
            RecoveryAction::ForceRollbackRestoreShellAndRefreeze
        );
    }
}
