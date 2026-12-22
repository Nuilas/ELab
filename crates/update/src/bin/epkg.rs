// SPDX-License-Identifier: GPL-3.0-or-later
//! `epkg` — release signing tool for ELab update packages (runs in GitHub Actions).
//!
//!   epkg keygen                                   # prints a new key pair (store the secret in GitHub Secrets)
//!   epkg sign   --component client|server --version X.Y.Z --in <exe> --out <file.epkg> [--requires-unfreeze]
//!   epkg verify --component client|server --current X.Y.Z --in <file.epkg> [--pubkey <hex>]
//!   epkg notes  --version X.Y.Z --in CHANGELOG.md --out <file.md>   # text of the GitHub release
//!
//! The signing key is read ONLY from the `ELAB_UPDATE_SIGNING_KEY_HEX` environment
//! variable (never a CLI argument, which would leak into process listings / CI logs).

#![forbid(unsafe_code)]

use std::io::Read;

use ed25519_dalek::{Signer, SigningKey};
use elab_update::{
    Component, MAX_MANIFEST_BYTES, MAX_PACKAGE_BYTES, UpdateManifest, embedded_release_pubkey,
    encode_package, parse_pubkey_hex, signed_message, verify_package_file,
};
use sha2::{Digest, Sha256};

const MAX_CHANGELOG_BYTES: usize = 1024 * 1024;
const MAX_VERIFY_FILE_BYTES: usize = MAX_PACKAGE_BYTES + MAX_MANIFEST_BYTES + 64;

/// Reads a file with a hard byte cap using `Read::take` (no metadata TOCTOU, no OOM on huge input).
fn read_bounded(path: &str, max_bytes: usize) -> Result<Vec<u8>, String> {
    let f = std::fs::File::open(path).map_err(|e| format!("{path} okunamadı: {e}"))?;
    let mut buf = Vec::new();
    f.take(max_bytes as u64 + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("{path} okunamadı: {e}"))?;
    if buf.len() > max_bytes {
        return Err(format!("{path} boyut sınırını aşıyor (en fazla {max_bytes} bayt)"));
    }
    Ok(buf)
}

/// Best-effort `#![forbid(unsafe_code)]` secret wipe without adding a new crate dependency to
/// `elab-update` (`black_box` prevents dead-store elimination of `fill(0)`).
fn wipe_bytes(buf: &mut [u8]) {
    buf.fill(0);
    std::hint::black_box(buf);
}

fn arg(args: &[String], name: &str) -> Option<String> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).cloned()
}

fn need(args: &[String], name: &str) -> Result<String, String> {
    arg(args, name).ok_or_else(|| format!("eksik parametre: {name}"))
}

fn component(args: &[String]) -> Result<Component, String> {
    match need(args, "--component")?.as_str() {
        "client" => Ok(Component::Client),
        "server" => Ok(Component::Server),
        other => Err(format!("bilinmeyen bileşen: {other}")),
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    match args.get(1).map(String::as_str) {
        Some("keygen") => {
            use rand::rngs::OsRng;
            let sk = SigningKey::generate(&mut OsRng);
            println!("public  (ELAB_UPDATE_PUBKEY_HEX):      {}", hex::encode(sk.verifying_key().to_bytes()));
            println!("secret  (ELAB_UPDATE_SIGNING_KEY_HEX): {}", hex::encode(sk.to_bytes()));
            eprintln!("UYARI: gizli anahtarı yalnız GitHub Secrets'a koyun; diske/sohbete yazmayın.");
            Ok(())
        }
        Some("sign") => {
            let comp = component(&args)?;
            let version = need(&args, "--version")?;
            semver::Version::parse(&version).map_err(|e| format!("geçersiz sürüm: {e}"))?;
            let input = need(&args, "--in")?;
            let output = need(&args, "--out")?;
            let key_hex = std::env::var("ELAB_UPDATE_SIGNING_KEY_HEX")
                .map_err(|_| "ELAB_UPDATE_SIGNING_KEY_HEX tanımlı değil".to_owned())?;
            let decoded = hex::decode(key_hex.trim());
            let mut key_hex_bytes = key_hex.into_bytes();
            wipe_bytes(&mut key_hex_bytes);
            let mut raw_key = decoded.map_err(|_| "imza anahtarı 32 bayt hex olmalı".to_owned())?;
            if raw_key.len() != 32 {
                wipe_bytes(&mut raw_key);
                return Err("imza anahtarı 32 bayt hex olmalı".into());
            }
            let mut key = [0u8; 32];
            key.copy_from_slice(&raw_key);
            wipe_bytes(&mut raw_key);
            let sk = SigningKey::from_bytes(&key);
            wipe_bytes(&mut key);

            let payload = read_bounded(&input, MAX_PACKAGE_BYTES)?;
            let sha = hex::encode(Sha256::digest(&payload));
            // Only for releases that cannot be hot-swapped on a frozen PC (plan.md §8.1).
            let requires_unfreeze = args.iter().any(|a| a == "--requires-unfreeze");
            let sig = sk.sign(signed_message(comp, &version, &sha, requires_unfreeze).as_bytes());
            drop(sk);
            let manifest = UpdateManifest {
                component: comp,
                version,
                sha256_hex: sha,
                sig_hex: hex::encode(sig.to_bytes()),
                requires_unfreeze,
            };
            let pkg = encode_package(&manifest, &payload).map_err(|e| e.to_string())?;
            std::fs::write(&output, pkg).map_err(|e| format!("{output} yazılamadı: {e}"))?;
            println!(
                "{output}: {} {} sha256={} requires_unfreeze={}",
                manifest.component.as_str(),
                manifest.version,
                manifest.sha256_hex,
                manifest.requires_unfreeze
            );
            Ok(())
        }
        Some("verify") => {
            let comp = component(&args)?;
            let current = need(&args, "--current")?;
            let input = need(&args, "--in")?;
            let pk = match arg(&args, "--pubkey") {
                Some(h) => parse_pubkey_hex(&h).map_err(|e| e.to_string())?,
                None => embedded_release_pubkey().map_err(|e| e.to_string())?,
            };
            let bytes = read_bounded(&input, MAX_VERIFY_FILE_BYTES)?;
            let (m, _) = verify_package_file(&current, comp, &bytes, &pk).map_err(|e| e.to_string())?;
            println!("GEÇERLİ: {} {}", m.component.as_str(), m.version);
            Ok(())
        }
        Some("notes") => {
            let version = need(&args, "--version")?;
            let version = semver::Version::parse(&version).map_err(|e| format!("geçersiz sürüm: {e}"))?;
            let output = need(&args, "--out")?;
            let text = String::from_utf8(read_bounded(&need(&args, "--in")?, MAX_CHANGELOG_BYTES)?)
                .map_err(|_| "CHANGELOG.md UTF-8 değil".to_owned())?;
            let release = elab_update::changelog::parse(&text)?
                .releases
                .into_iter()
                .find(|r| r.version == version)
                .ok_or_else(|| format!("CHANGELOG.md içinde {version} başlığı yok"))?;
            std::fs::write(&output, release.notes.to_markdown()).map_err(|e| format!("{output} yazılamadı: {e}"))?;
            println!("{output}: {version} sürüm notu yazıldı");
            Ok(())
        }
        _ => Err("kullanım: epkg keygen | sign ... | verify ... | notes ...".into()),
    }
}

fn main() {
    if let Err(e) = run() {
        eprintln!("epkg: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_bounded_accepts_up_to_limit_and_rejects_oversized_file() {
        let path = std::env::temp_dir().join(format!("epkg-bounded-{}.bin", std::process::id()));
        std::fs::write(&path, vec![0xAA; 16]).unwrap();
        let s = path.to_string_lossy();
        assert_eq!(read_bounded(&s, 16).unwrap().len(), 16);
        assert!(read_bounded(&s, 15).is_err());
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn wipe_bytes_zeroes_secret_buffer() {
        let mut secret = [0x5Au8; 32];
        wipe_bytes(&mut secret);
        assert_eq!(secret, [0u8; 32]);
    }
}
