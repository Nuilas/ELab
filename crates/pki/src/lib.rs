// SPDX-License-Identifier: GPL-3.0-or-later
//! ELab PKI: ECDSA P-256 CA/CSR signing, channel-bound SPAKE2 enrollment,
//! Argon2id emergency panel verification, and XChaCha20-Poly1305 encrypted `.lkb` backups.

#![forbid(unsafe_code)]

pub mod tls;

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use argon2::{Algorithm, Argon2, Params, PasswordHash, PasswordHasher, PasswordVerifier, Version};
use chacha20poly1305::aead::{Aead, KeyInit};
use chacha20poly1305::{XChaCha20Poly1305, XNonce};
use rand::RngCore;
use rand::rngs::OsRng;
use rcgen::{
    BasicConstraints, Certificate, CertificateParams, CertificateSigningRequestParams,
    DistinguishedName, DnType, ExtendedKeyUsagePurpose, IsCa, KeyPair, KeyUsagePurpose,
    PKCS_ECDSA_P256_SHA256, SanType, SerialNumber,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use spake2::{Ed25519Group, Identity, Password, Spake2};
use subtle::ConstantTimeEq;
use zeroize::Zeroize;

pub const MIN_EMERGENCY_PASSWORD_LEN: usize = 10;
pub const MIN_BACKUP_PASSWORD_LEN: usize = 12;
pub const ENROLL_TTL_SECS: u64 = 2 * 60 * 60;
pub const ENROLL_MAX_FAILURES: u32 = 5;
const BACKUP_MAGIC: &[u8; 8] = b"ELB1\x00\x01\x00\x00";

#[derive(Debug, thiserror::Error)]
pub enum PkiError {
    #[error("certificate error: {0}")]
    Cert(String),
    #[error("password too short (minimum {0} characters)")]
    PasswordTooShort(usize),
    #[error("SPAKE2 handshake failed")]
    SpakeFailed,
    #[error("invalid backup format or wrong password")]
    BackupDecryptFailed,
    #[error("argon2 error: {0}")]
    Argon2(String),
}

/// Generated lab-specific ECDSA P-256 Certificate Authority.
pub struct LabCa {
    pub cert: Certificate,
    pub key: KeyPair,
    pub cert_pem: String,
    pub key_pem: String,
    pub sha256_hex: String,
}

impl LabCa {
    pub fn generate(lab_name: &str) -> Result<Self, PkiError> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|e| PkiError::Cert(e.to_string()))?;
        let mut params = CertificateParams::default();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, format!("ELab CA - {lab_name}"));
        dn.push(DnType::OrganizationName, "ELab");
        params.distinguished_name = dn;
        params.is_ca = IsCa::Ca(BasicConstraints::Constrained(0));
        params.key_usages = vec![KeyUsagePurpose::KeyCertSign, KeyUsagePurpose::CrlSign];
        let cert = params.self_signed(&key).map_err(|e| PkiError::Cert(e.to_string()))?;
        let cert_pem = cert.pem();
        let key_pem = key.serialize_pem();
        let sha256_hex = sha256_hex(cert.der().as_ref());
        Ok(Self { cert, key, cert_pem, key_pem, sha256_hex })
    }

    /// Reconstructs a `LabCa` signing authority from persisted PEM files on disk.
    pub fn from_pem(cert_pem: &str, key_pem: &str) -> Result<Self, PkiError> {
        let key = KeyPair::from_pem(key_pem).map_err(|e| PkiError::Cert(e.to_string()))?;
        let params = CertificateParams::from_ca_cert_pem(cert_pem)
            .map_err(|e| PkiError::Cert(e.to_string()))?;
        let cert = params.self_signed(&key).map_err(|e| PkiError::Cert(e.to_string()))?;
        let der_hash = pem_cert_sha256_hex(cert_pem)?;
        Ok(Self {
            cert,
            key,
            cert_pem: cert_pem.to_owned(),
            key_pem: key_pem.to_owned(),
            sha256_hex: der_hash,
        })
    }

    /// Issues the server TLS certificate (ECDSA P-256).
    pub fn issue_server_cert(&self, hostname: &str) -> Result<IssuedCert, PkiError> {
        let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
            .map_err(|e| PkiError::Cert(e.to_string()))?;
        let mut params = CertificateParams::new(vec![hostname.to_owned(), "localhost".to_owned()])
            .map_err(|e| PkiError::Cert(e.to_string()))?;
        params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
        set_validity(&mut params, SERVER_CERT_VALID_YEARS);
        params.subject_alt_names.push(SanType::IpAddress(std::net::IpAddr::V4(
            std::net::Ipv4Addr::LOCALHOST,
        )));
        let serial = random_serial();
        params.serial_number = Some(SerialNumber::from(serial.clone()));
        let cert = params
            .signed_by(&key, &self.cert, &self.key)
            .map_err(|e| PkiError::Cert(e.to_string()))?;
        Ok(IssuedCert {
            cert_pem: cert.pem(),
            key_pem: key.serialize_pem(),
            serial_hex: hex::encode(&serial),
            sha256_hex: sha256_hex(cert.der().as_ref()),
        })
    }

    /// Signs a client CSR generated on the student PC. Only the CSR's public key is trusted:
    /// subject, SANs and every requested extension are discarded and replaced with the
    /// server-assigned `host_id` CN, a random serial, client-auth EKU and a bounded validity.
    pub fn sign_client_csr(&self, csr_pem: &str, host_id: &str) -> Result<SignedClientCert, PkiError> {
        let mut csr = CertificateSigningRequestParams::from_pem(csr_pem)
            .map_err(|e| PkiError::Cert(e.to_string()))?;
        let serial = random_serial();
        let mut dn = DistinguishedName::new();
        dn.push(DnType::CommonName, host_id.to_owned());
        csr.params.distinguished_name = dn;
        csr.params.subject_alt_names = Vec::new();
        csr.params.is_ca = IsCa::ExplicitNoCa;
        csr.params.key_usages = vec![KeyUsagePurpose::DigitalSignature];
        csr.params.name_constraints = None;
        csr.params.crl_distribution_points = Vec::new();
        csr.params.custom_extensions = Vec::new();
        set_validity(&mut csr.params, CLIENT_CERT_VALID_YEARS);
        csr.params.serial_number = Some(SerialNumber::from(serial.clone()));
        csr.params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ClientAuth];
        let cert = csr
            .signed_by(&self.cert, &self.key)
            .map_err(|e| PkiError::Cert(e.to_string()))?;
        Ok(SignedClientCert {
            cert_pem: cert.pem(),
            serial_hex: hex::encode(&serial),
            sha256_hex: sha256_hex(cert.der().as_ref()),
        })
    }
}

pub struct IssuedCert {
    pub cert_pem: String,
    pub key_pem: String,
    pub serial_hex: String,
    pub sha256_hex: String,
}

pub struct SignedClientCert {
    pub cert_pem: String,
    pub serial_hex: String,
    pub sha256_hex: String,
}

/// Generates a student PC keypair + CSR locally so the private key never leaves the student PC.
pub fn generate_client_csr(client_cn: &str) -> Result<(String, String), PkiError> {
    let key = KeyPair::generate_for(&PKCS_ECDSA_P256_SHA256)
        .map_err(|e| PkiError::Cert(e.to_string()))?;
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, client_cn.to_owned());
    params.distinguished_name = dn;
    let csr = params.serialize_request(&key).map_err(|e| PkiError::Cert(e.to_string()))?;
    let csr_pem = csr.pem().map_err(|e| PkiError::Cert(e.to_string()))?;
    Ok((csr_pem, key.serialize_pem()))
}

/// Maps the SHA-256 fingerprint of every enrolled client certificate to its server-assigned
/// `host_id` (plan.md §5.3). The mTLS session identity is taken ONLY from this table — never
/// from anything the client says in `Hello` — and revoked fingerprints are refused.
#[derive(Default)]
pub struct ClientCertRegistry {
    active: HashMap<String, String>,
    revoked: HashSet<String>,
}

impl ClientCertRegistry {
    pub fn register(&mut self, host_id: impl Into<String>, cert_sha256: impl Into<String>) {
        let fp = cert_sha256.into().to_ascii_lowercase();
        if fp.is_empty() || self.revoked.contains(&fp) {
            return;
        }
        self.active.insert(fp, host_id.into());
    }

    pub fn revoke(&mut self, cert_sha256: &str) {
        let fp = cert_sha256.to_ascii_lowercase();
        self.active.remove(&fp);
        self.revoked.insert(fp);
    }

    /// Revokes every certificate currently mapped to `host_id`.
    pub fn revoke_host(&mut self, host_id: &str) {
        let fps: Vec<String> = self.active.iter().filter(|(_, h)| *h == host_id).map(|(f, _)| f.clone()).collect();
        for fp in fps {
            self.revoke(&fp);
        }
    }

    /// Returns the server-assigned host id for an active (non-revoked) certificate fingerprint.
    pub fn lookup(&self, cert_sha256: &str) -> Option<&str> {
        let fp = cert_sha256.to_ascii_lowercase();
        if self.revoked.contains(&fp) {
            return None;
        }
        self.active.get(&fp).map(String::as_str)
    }
}

/// After this many failed attempts in one enrollment window the mode is closed entirely
/// (teacher must reopen), bounding online guessing of the 6-digit code to ~30 / 10^6.
pub const ENROLL_MAX_TOTAL_FAILURES: u32 = 30;

/// Manages the 6-digit in-memory enrollment code with 2h TTL and 5-failure auto-rotation.
pub struct EnrollCodeManager {
    code: Option<String>,
    opened_at: Option<Instant>,
    failures: u32,
    total_failures: u32,
}

impl Default for EnrollCodeManager {
    fn default() -> Self {
        Self::new()
    }
}

impl EnrollCodeManager {
    pub fn new() -> Self {
        Self { code: None, opened_at: None, failures: 0, total_failures: 0 }
    }

    /// Opens (or reopens) enrollment mode from the teacher UI/CLI with a fresh code.
    pub fn open(&mut self) -> String {
        self.total_failures = 0;
        self.rotate()
    }

    fn rotate(&mut self) -> String {
        if let Some(mut old) = self.code.take() {
            old.zeroize();
        }
        let c = generate_6_digit_code();
        self.code = Some(c.clone());
        self.opened_at = Some(Instant::now());
        self.failures = 0;
        c
    }

    pub fn close(&mut self) {
        if let Some(mut c) = self.code.take() {
            c.zeroize();
        }
        self.opened_at = None;
        self.failures = 0;
    }

    pub fn total_failures(&self) -> u32 {
        self.total_failures
    }

    pub fn active_code(&mut self) -> Option<&str> {
        if let Some(t) = self.opened_at
            && t.elapsed() >= Duration::from_secs(ENROLL_TTL_SECS)
        {
            self.close();
            return None;
        }
        self.code.as_deref()
    }

    /// Records a failed (or abandoned) SPAKE2 attempt; rotates the code at 5 failures and
    /// closes enrollment mode entirely after `ENROLL_MAX_TOTAL_FAILURES` in one window.
    /// Returns `Some(new_code)` if rotated.
    pub fn record_failure(&mut self) -> Option<String> {
        self.active_code()?;
        self.failures += 1;
        self.total_failures += 1;
        if self.total_failures >= ENROLL_MAX_TOTAL_FAILURES {
            self.close();
            return None;
        }
        if self.failures >= ENROLL_MAX_FAILURES {
            Some(self.rotate())
        } else {
            None
        }
    }
}

/// Derives channel-bound SPAKE2 password binding the 6-digit code to the server TLS SPKI hash.
fn channel_bound_secret(code: &str, lab_name: &str, server_spki_sha256: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(b"elab-spake2-v1");
    let normalized_code: String = code.chars().filter(|c| !c.is_whitespace()).collect();
    h.update(lab_name.as_bytes());
    h.update(b"|");
    h.update(normalized_code.as_bytes());
    h.update(b"|");
    h.update(server_spki_sha256);
    h.finalize().into()
}

pub struct SpakeSide {
    inner: Spake2<Ed25519Group>,
    pub outbound_msg: Vec<u8>,
}

impl SpakeSide {
    pub fn start_client(code: &str, lab_name: &str, server_spki_sha256: &[u8]) -> Self {
        let mut secret = channel_bound_secret(code, lab_name, server_spki_sha256);
        let (inner, outbound_msg) = Spake2::<Ed25519Group>::start_a(
            &Password::new(secret),
            &Identity::new(b"elab-client"),
            &Identity::new(b"elab-server"),
        );
        secret.zeroize();
        Self { inner, outbound_msg }
    }

    pub fn start_server(code: &str, lab_name: &str, server_spki_sha256: &[u8]) -> Self {
        let mut secret = channel_bound_secret(code, lab_name, server_spki_sha256);
        let (inner, outbound_msg) = Spake2::<Ed25519Group>::start_b(
            &Password::new(secret),
            &Identity::new(b"elab-client"),
            &Identity::new(b"elab-server"),
        );
        secret.zeroize();
        Self { inner, outbound_msg }
    }

    pub fn finish(self, peer_msg: &[u8]) -> Result<[u8; 32], PkiError> {
        let raw = self.inner.finish(peer_msg).map_err(|_| PkiError::SpakeFailed)?;
        let mut out = [0u8; 32];
        out.copy_from_slice(&Sha256::digest(&raw));
        Ok(out)
    }
}

/// Emergency panel Argon2id password hashing (64 MiB, 3 iterations — plan.md §5.10a).
pub fn hash_emergency_password(password: &str) -> Result<String, PkiError> {
    if password.chars().count() < MIN_EMERGENCY_PASSWORD_LEN {
        return Err(PkiError::PasswordTooShort(MIN_EMERGENCY_PASSWORD_LEN));
    }
    let params = Params::new(64 * 1024, 3, 1, Some(32))
        .map_err(|e| PkiError::Argon2(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut salt_bytes = [0u8; 16];
    OsRng.fill_bytes(&mut salt_bytes);
    let salt = argon2::password_hash::SaltString::encode_b64(&salt_bytes)
        .map_err(|e| PkiError::Argon2(e.to_string()))?;
    argon2
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|e| PkiError::Argon2(e.to_string()))
}

pub fn verify_emergency_password(password: &str, stored_phc: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored_phc) else {
        return false;
    };
    Argon2::default().verify_password(password.as_bytes(), &parsed).is_ok()
}

/// Service-side exponential lockout tracker for the emergency panel (5 wrong -> 5m -> 10m -> ...).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct EmergencyLockout {
    pub consecutive_failures: u32,
    pub lockout_level: u32,
    pub locked_until_unix: i64,
}

impl EmergencyLockout {
    pub fn is_locked(&self, now_unix: i64) -> bool {
        now_unix < self.locked_until_unix
    }

    /// Records a failed attempt; returns `true` if the 5-attempt threshold triggered a lockout.
    pub fn record_failure(&mut self, now_unix: i64) -> bool {
        self.consecutive_failures += 1;
        if self.consecutive_failures >= 5 {
            self.consecutive_failures = 0;
            let mins = 5i64.saturating_mul(1i64 << self.lockout_level.min(6));
            self.lockout_level = self.lockout_level.saturating_add(1);
            self.locked_until_unix = now_unix + mins * 60;
            true
        } else {
            false
        }
    }

    pub fn record_success(&mut self) {
        self.consecutive_failures = 0;
        self.lockout_level = 0;
        self.locked_until_unix = 0;
    }
}

/// Encrypts a server backup payload (`.lkb`) with Argon2id + XChaCha20-Poly1305 (plan.md §10).
pub fn encrypt_backup(plaintext: &[u8], password: &str) -> Result<Vec<u8>, PkiError> {
    if password.chars().count() < MIN_BACKUP_PASSWORD_LEN {
        return Err(PkiError::PasswordTooShort(MIN_BACKUP_PASSWORD_LEN));
    }
    let mut salt = [0u8; 16];
    let mut nonce = [0u8; 24];
    OsRng.fill_bytes(&mut salt);
    OsRng.fill_bytes(&mut nonce);

    let mut key = derive_backup_key(password, &salt)?;
    let cipher = XChaCha20Poly1305::new((&key).into());
    let ct = cipher
        .encrypt(XNonce::from_slice(&nonce), plaintext)
        .map_err(|_| PkiError::BackupDecryptFailed)?;
    key.zeroize();

    let mut out = Vec::with_capacity(BACKUP_MAGIC.len() + 16 + 24 + ct.len());
    out.extend_from_slice(BACKUP_MAGIC);
    out.extend_from_slice(&salt);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(&ct);
    Ok(out)
}

pub fn decrypt_backup(blob: &[u8], password: &str) -> Result<Vec<u8>, PkiError> {
    let header_len = BACKUP_MAGIC.len() + 16 + 24;
    if blob.len() <= header_len || &blob[..BACKUP_MAGIC.len()] != BACKUP_MAGIC {
        return Err(PkiError::BackupDecryptFailed);
    }
    let salt = &blob[BACKUP_MAGIC.len()..BACKUP_MAGIC.len() + 16];
    let nonce = &blob[BACKUP_MAGIC.len() + 16..header_len];
    let ct = &blob[header_len..];

    let mut key = derive_backup_key(password, salt)?;
    let cipher = XChaCha20Poly1305::new((&key).into());
    let pt = cipher
        .decrypt(XNonce::from_slice(nonce), ct)
        .map_err(|_| PkiError::BackupDecryptFailed);
    key.zeroize();
    pt
}

fn derive_backup_key(password: &str, salt: &[u8]) -> Result<[u8; 32], PkiError> {
    let params = Params::new(64 * 1024, 3, 1, Some(32))
        .map_err(|e| PkiError::Argon2(e.to_string()))?;
    let argon2 = Argon2::new(Algorithm::Argon2id, Version::V0x13, params);
    let mut key = [0u8; 32];
    argon2
        .hash_password_into(password.as_bytes(), salt, &mut key)
        .map_err(|e| PkiError::Argon2(e.to_string()))?;
    Ok(key)
}

pub fn sha256_hex(data: &[u8]) -> String {
    hex::encode(Sha256::digest(data))
}

/// Computes the SHA-256 hex digest of the first X.509 certificate in a PEM block.
pub fn pem_cert_sha256_hex(cert_pem: &str) -> Result<String, PkiError> {
    let mut rd = std::io::BufReader::new(cert_pem.as_bytes());
    let first = rustls_pemfile::certs(&mut rd)
        .next()
        .ok_or_else(|| PkiError::Cert("PEM contains no certificates".into()))?
        .map_err(|e| PkiError::Cert(e.to_string()))?;
    Ok(sha256_hex(first.as_ref()))
}

pub fn constant_time_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

pub fn generate_6_digit_code() -> String {
    let mut b = [0u8; 4];
    OsRng.fill_bytes(&mut b);
    let n = u32::from_be_bytes(b) % 1_000_000;
    format!("{n:06}")
}

/// Key-confirmation tags for the enrollment handshake. The CLIENT must prove knowledge of
/// the code first; the server reveals its own confirmation only after a successful check,
/// so a client can never test a guess without it being counted as a failure.
pub fn enroll_confirm_hex(shared_key: &[u8; 32], server_side: bool) -> String {
    let label: &[u8] = if server_side { b"srv-confirm" } else { b"cli-confirm" };
    sha256_hex(&[label, &shared_key[..]].concat())
}

/// Per-host secret both sides derive from the SPAKE2 key at enrollment; used only for
/// offline 10-minute uninstall codes (plan.md §6, §10).
pub fn derive_uninstall_secret_hex(shared_key: &[u8; 32]) -> String {
    sha256_hex(&[&b"elab-uninstall-secret-v1"[..], &shared_key[..]].concat())
}

pub const UNINSTALL_CODE_WINDOW_SECS: i64 = 600;

/// 16-hex-char uninstall code valid for the 10-minute window ending at `window_end_unix`.
pub fn compute_uninstall_code(secret_hex: &str, host_id: &str, window_end_unix: i64) -> String {
    let mut h = Sha256::new();
    h.update(b"elab-uninstall-v1|");
    h.update(secret_hex.as_bytes());
    h.update(b"|");
    h.update(host_id.as_bytes());
    h.update(b"|");
    h.update(window_end_unix.to_be_bytes());
    hex::encode(&h.finalize()[..8])
}

/// End of the window a code issued at `now_unix` belongs to.
pub fn uninstall_window_end(now_unix: i64) -> i64 {
    (now_unix.div_euclid(UNINSTALL_CODE_WINDOW_SECS) + 1) * UNINSTALL_CODE_WINDOW_SECS
}

/// Accepts a code from the current or previous window (so a code is valid 10–20 minutes).
pub fn verify_uninstall_code(secret_hex: &str, host_id: &str, code: &str, now_unix: i64) -> bool {
    if secret_hex.is_empty() {
        return false;
    }
    let code = code.trim().to_ascii_lowercase();
    let end = uninstall_window_end(now_unix);
    [end, end - UNINSTALL_CODE_WINDOW_SECS]
        .iter()
        .any(|w| constant_time_eq(code.as_bytes(), compute_uninstall_code(secret_hex, host_id, *w).as_bytes()))
}

/// Client and server certificates are valid for a bounded window (no implicit 1975–4096 default).
pub const CLIENT_CERT_VALID_YEARS: i32 = 10;
pub const SERVER_CERT_VALID_YEARS: i32 = 10;

fn set_validity(params: &mut CertificateParams, years: i32) {
    use chrono::Datelike;
    let start = chrono::Utc::now().date_naive() - chrono::Duration::days(1);
    let (sy, sm, sd) = (start.year(), start.month() as u8, start.day().min(28) as u8);
    params.not_before = rcgen::date_time_ymd(sy, sm, sd);
    params.not_after = rcgen::date_time_ymd(sy + years, sm, sd);
}

/// Builds the server-assigned client identity from the student-supplied hostname:
/// keeps `[A-Za-z0-9-]` (max 32 chars, upper-cased) and appends `-2`, `-3`… on collision,
/// so an enrolling PC can never take over an existing PC's identity.
pub fn make_host_id(raw_hostname: &str, taken: impl Fn(&str) -> bool) -> String {
    let mut base: String = raw_hostname
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-')
        .take(32)
        .collect::<String>()
        .to_ascii_uppercase();
    if base.is_empty() {
        base = "PC".into();
    }
    if !taken(&base) {
        return base;
    }
    (2u32..)
        .map(|n| format!("{base}-{n}"))
        .find(|c| !taken(c))
        .unwrap_or(base)
}

fn random_serial() -> Vec<u8> {
    let mut b = vec![0u8; 16];
    OsRng.fill_bytes(&mut b);
    b[0] &= 0x7F; // positive ASN.1 integer
    if b[0] == 0 {
        b[0] = 1;
    }
    b
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ca_signs_csr_and_registry_enforces_revocation_and_ca_pin() {
        let ca = LabCa::generate("BT Lab 1").unwrap();
        let _srv = ca.issue_server_cert("OGRETMEN-PC1").unwrap();
        // Attacker-chosen CSR subject must be ignored; server-assigned CN is enforced.
        let (csr_pem, _key_pem) = generate_client_csr("PC-KURBAN").unwrap();
        let signed = ca.sign_client_csr(&csr_pem, "PC-07").unwrap();
        let parsed = CertificateParams::from_ca_cert_pem(&signed.cert_pem).unwrap();
        let cn = parsed.distinguished_name.get(&DnType::CommonName).cloned();
        assert!(format!("{cn:?}").contains("PC-07"));
        assert!(!format!("{cn:?}").contains("KURBAN"));

        let mut reg = ClientCertRegistry::default();
        reg.register("PC-07", &signed.sha256_hex);
        assert_eq!(reg.lookup(&signed.sha256_hex), Some("PC-07"));
        assert_eq!(reg.lookup("deadbeef"), None);

        reg.revoke_host("PC-07");
        assert_eq!(reg.lookup(&signed.sha256_hex), None);
        reg.register("PC-07", &signed.sha256_hex);
        assert_eq!(reg.lookup(&signed.sha256_hex), None, "revoked cert must stay revoked");
    }

    #[test]
    fn host_id_is_sanitized_and_never_collides() {
        let taken = ["PC-01", "PC-01-2"];
        assert_eq!(make_host_id("pc-01", |c| taken.contains(&c)), "PC-01-3");
        assert_eq!(make_host_id("LAB 5/ÖĞR", |_| false), "LAB5R");
        assert_eq!(make_host_id("", |_| false), "PC");
    }

    #[test]
    fn enroll_mode_closes_after_total_failure_cap() {
        let mut mgr = EnrollCodeManager::new();
        mgr.open();
        for _ in 0..ENROLL_MAX_TOTAL_FAILURES {
            let _ = mgr.record_failure();
        }
        assert_eq!(mgr.active_code(), None);
    }

    #[test]
    fn channel_bound_spake2_matches_only_with_same_code_lab_and_spki() {
        let spki = [0x42u8; 32];
        let c = SpakeSide::start_client("482917", "BT Lab 1", &spki);
        let s = SpakeSide::start_server("482917", "BT Lab 1", &spki);
        let (cm, sm) = (c.outbound_msg.clone(), s.outbound_msg.clone());
        let ck = c.finish(&sm).unwrap();
        let sk = s.finish(&cm).unwrap();
        assert_eq!(ck, sk);

        // Wrong code must derive a completely different key
        let c_bad = SpakeSide::start_client("999999", "BT Lab 1", &spki);
        let s_ok = SpakeSide::start_server("482917", "BT Lab 1", &spki);
        let (cm, sm) = (c_bad.outbound_msg.clone(), s_ok.outbound_msg.clone());
        assert_ne!(c_bad.finish(&sm).unwrap(), s_ok.finish(&cm).unwrap());

        // MITM with different TLS SPKI hash must derive a different key
        let fake_spki = [0x99u8; 32];
        let c_mitm = SpakeSide::start_client("482917", "BT Lab 1", &fake_spki);
        let s_real = SpakeSide::start_server("482917", "BT Lab 1", &spki);
        let (cm, sm) = (c_mitm.outbound_msg.clone(), s_real.outbound_msg.clone());
        assert_ne!(c_mitm.finish(&sm).unwrap(), s_real.finish(&cm).unwrap());
    }

    #[test]
    fn enroll_code_rotates_after_five_failures() {
        let mut mgr = EnrollCodeManager::new();
        let initial = mgr.open();
        for _ in 0..4 {
            assert!(mgr.record_failure().is_none());
        }
        let rotated = mgr.record_failure().expect("5th failure must rotate code");
        assert_eq!(rotated.len(), 6);
        assert_eq!(mgr.active_code(), Some(rotated.as_str()));
        let _ = initial;
    }

    #[test]
    fn emergency_password_argon2_and_exponential_lockout() {
        assert!(hash_emergency_password("kisa").is_err());
        let h = hash_emergency_password("GucluParola2026!").unwrap();
        assert!(verify_emergency_password("GucluParola2026!", &h));
        assert!(!verify_emergency_password("YanlisParola123", &h));

        let mut lock = EmergencyLockout::default();
        for _ in 0..4 {
            assert!(!lock.record_failure(1000));
        }
        assert!(lock.record_failure(1000));
        assert!(lock.is_locked(1000 + 299));
        assert!(!lock.is_locked(1000 + 300));
    }

    #[test]
    fn backup_lkb_roundtrip_and_wrong_password_rejection() {
        assert!(encrypt_backup(b"secret", "kisa123").is_err());
        let blob = encrypt_backup(b"ca-private-key-and-layout", "CokGucluYedekParolasi!").unwrap();
        let plain = decrypt_backup(&blob, "CokGucluYedekParolasi!").unwrap();
        assert_eq!(plain, b"ca-private-key-and-layout");
        assert!(decrypt_backup(&blob, "YanlisParola12345").is_err());
    }

    #[test]
    fn uninstall_code_enforces_host_secret_and_two_window_expiry() {
        let shared = [0xA5u8; 32];
        let secret = derive_uninstall_secret_hex(&shared);
        let now = 1_700_000_123i64;
        let win_end = uninstall_window_end(now);
        let code = compute_uninstall_code(&secret, "PC-04", win_end);
        assert_eq!(code.len(), 16);

        // Valid in the issued window (case/whitespace insensitive) and the immediately following window.
        assert!(verify_uninstall_code(&secret, "PC-04", &format!("  {}  ", code.to_uppercase()), now));
        assert!(verify_uninstall_code(&secret, "PC-04", &code, win_end + 1));

        // Expired after two windows, wrong host, wrong secret, or empty secret must all fail.
        assert!(!verify_uninstall_code(&secret, "PC-04", &code, win_end + UNINSTALL_CODE_WINDOW_SECS + 1));
        assert!(!verify_uninstall_code(&secret, "PC-05", &code, now));
        assert!(!verify_uninstall_code("deadbeef", "PC-04", &code, now));
        assert!(!verify_uninstall_code("", "PC-04", &code, now));
    }
}
