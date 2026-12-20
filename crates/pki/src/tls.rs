// SPDX-License-Identifier: GPL-3.0-or-later
//! Real TLS 1.3 (`rustls`) server & client builders with strict ALPN separation:
//! - `elab-v1`: mandatory mTLS verified against the lab CA
//! - `elab-enroll`: server-auth-only TLS 1.3 channel where SPAKE2 binds to server cert hash

#![forbid(unsafe_code)]

use std::io::BufReader;
use std::sync::Arc;

use elab_proto::{ALPN_ENROLL, ALPN_V1};
use rustls::client::danger::{HandshakeSignatureValid, ServerCertVerified, ServerCertVerifier};
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName, UnixTime};
use rustls::server::WebPkiClientVerifier;
use rustls::{ClientConfig, DigitallySignedStruct, RootCertStore, ServerConfig, SignatureScheme};

use crate::PkiError;

#[allow(deprecated)]
fn ring_provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn parse_certs(pem: &str) -> Result<Vec<CertificateDer<'static>>, PkiError> {
    let mut rd = BufReader::new(pem.as_bytes());
    let certs: Vec<_> = rustls_pemfile::certs(&mut rd)
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| PkiError::Cert(e.to_string()))?;
    if certs.is_empty() {
        return Err(PkiError::Cert("PEM contains no certificates".into()));
    }
    Ok(certs)
}

fn parse_key(pem: &str) -> Result<PrivateKeyDer<'static>, PkiError> {
    let mut rd = BufReader::new(pem.as_bytes());
    rustls_pemfile::private_key(&mut rd)
        .map_err(|e| PkiError::Cert(e.to_string()))?
        .ok_or_else(|| PkiError::Cert("PEM contains no private key".into()))
}

/// Builds the teacher server's TLS 1.3 `ServerConfig`:
/// accepts optional client certs at TLS layer so `elab-enroll` can run SPAKE2,
/// while application layer enforces mandatory client cert on `elab-v1` (plan.md §5).
pub fn build_server_tls_config(
    ca_cert_pem: &str,
    server_cert_pem: &str,
    server_key_pem: &str,
) -> Result<(Arc<ServerConfig>, Vec<u8>), PkiError> {
    let provider = ring_provider();
    let ca_certs = parse_certs(ca_cert_pem)?;
    let mut roots = RootCertStore::empty();
    for c in ca_certs {
        roots.add(c).map_err(|e| PkiError::Cert(e.to_string()))?;
    }
    let client_verifier = WebPkiClientVerifier::builder_with_provider(Arc::new(roots), provider.clone())
        .allow_unauthenticated()
        .build()
        .map_err(|e| PkiError::Cert(e.to_string()))?;

    let server_certs = parse_certs(server_cert_pem)?;
    let server_cert_der = server_certs[0].as_ref().to_vec();
    let server_key = parse_key(server_key_pem)?;

    let mut cfg = ServerConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| PkiError::Cert(e.to_string()))?
        .with_client_cert_verifier(client_verifier)
        .with_single_cert(server_certs, server_key)
        .map_err(|e| PkiError::Cert(e.to_string()))?;
    cfg.alpn_protocols = vec![ALPN_V1.to_vec(), ALPN_ENROLL.to_vec()];
    Ok((Arc::new(cfg), server_cert_der))
}

/// Builds an operational student mTLS TLS 1.3 `ClientConfig` pinned to the lab CA.
pub fn build_client_mtls_config(
    ca_cert_pem: &str,
    client_cert_pem: &str,
    client_key_pem: &str,
) -> Result<Arc<ClientConfig>, PkiError> {
    let provider = ring_provider();
    let ca_certs = parse_certs(ca_cert_pem)?;
    let mut roots = RootCertStore::empty();
    for c in ca_certs {
        roots.add(c).map_err(|e| PkiError::Cert(e.to_string()))?;
    }
    let client_certs = parse_certs(client_cert_pem)?;
    let client_key = parse_key(client_key_pem)?;

    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| PkiError::Cert(e.to_string()))?
        .with_root_certificates(roots)
        .with_client_auth_cert(client_certs, client_key)
        .map_err(|e| PkiError::Cert(e.to_string()))?;
    cfg.alpn_protocols = vec![ALPN_V1.to_vec()];
    Ok(Arc::new(cfg))
}

/// Verifier used ONLY during initial `elab-enroll` BEFORE the client has the lab CA.
/// Security comes from binding SPAKE2 directly to the observed server certificate SHA-256 hash.
#[derive(Debug)]
struct EnrollPeerCertCapture {
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl ServerCertVerifier for EnrollPeerCertCapture {
    fn verify_server_cert(
        &self,
        _end_entity: &CertificateDer<'_>,
        _intermediates: &[CertificateDer<'_>],
        _server_name: &ServerName<'_>,
        _ocsp: &[u8],
        _now: UnixTime,
    ) -> Result<ServerCertVerified, rustls::Error> {
        Ok(ServerCertVerified::assertion())
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &DigitallySignedStruct,
    ) -> Result<HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(message, cert, dss, &self.provider.signature_verification_algorithms)
    }

    fn supported_verify_schemes(&self) -> Vec<SignatureScheme> {
        self.provider.signature_verification_algorithms.supported_schemes()
    }
}

/// Builds a TLS 1.3 `ClientConfig` for initial `elab-enroll` (SPAKE2 channel-bound).
pub fn build_client_enroll_config() -> Result<Arc<ClientConfig>, PkiError> {
    let provider = ring_provider();
    let verifier = Arc::new(EnrollPeerCertCapture { provider: provider.clone() });
    let mut cfg = ClientConfig::builder_with_provider(provider)
        .with_protocol_versions(&[&rustls::version::TLS13])
        .map_err(|e| PkiError::Cert(e.to_string()))?
        .dangerous()
        .with_custom_certificate_verifier(verifier)
        .with_no_client_auth();
    cfg.alpn_protocols = vec![ALPN_ENROLL.to_vec()];
    Ok(Arc::new(cfg))
}

/// Computes the 32-byte SHA-256 channel-binding digest of a peer DER certificate.
pub fn cert_channel_binding_sha256(cert_der: &[u8]) -> [u8; 32] {
    use sha2::{Digest, Sha256};
    Sha256::digest(cert_der).into()
}
