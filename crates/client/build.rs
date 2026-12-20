// SPDX-License-Identifier: GPL-3.0-or-later
//! Embeds the shared ELab icon (`../server-ui/assets/elab.ico`) as resource ID 1
//! into `elab-client.exe` on Windows without adding external build dependencies.

use std::env;
use std::path::{Path, PathBuf};
use std::process::Command;

fn find_rc_exe() -> Option<PathBuf> {
    if Command::new("rc.exe").arg("/?").output().is_ok() {
        return Some(PathBuf::from("rc.exe"));
    }
    let kits_bin = Path::new(r"C:\Program Files (x86)\Windows Kits\10\bin");
    let entries = std::fs::read_dir(kits_bin).ok()?;
    let mut versions: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_dir())
        .collect();
    versions.sort();
    for ver in versions.into_iter().rev() {
        let candidate = ver.join("x64").join("rc.exe");
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn main() {
    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let ico_path = manifest_dir
        .join("..")
        .join("server-ui")
        .join("assets")
        .join("elab.ico");
    println!("cargo:rerun-if-changed={}", ico_path.display());

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    if !ico_path.is_file() {
        println!(
            "cargo:warning=elab.ico bulunamadı ({}); elab-client.exe ikonu gömülmedi",
            ico_path.display()
        );
        return;
    }

    let Some(rc) = find_rc_exe() else {
        println!("cargo:warning=rc.exe bulunamadı; elab-client.exe ikonu gömülmedi");
        return;
    };

    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_file = out_dir.join("elab-client.rc");
    let res_file = out_dir.join("elab-client.res");
    let ico_rc = ico_path.to_string_lossy().replace('\\', "/");
    if let Err(e) = std::fs::write(&rc_file, format!("1 ICON \"{ico_rc}\"\n")) {
        println!("cargo:warning=elab-client.rc yazılamadı: {e}");
        return;
    }

    let status = Command::new(&rc)
        .args([
            "/nologo",
            "/fo",
            &res_file.to_string_lossy(),
            &rc_file.to_string_lossy(),
        ])
        .status();

    match status {
        Ok(s) if s.success() && res_file.is_file() => {
            println!("cargo:rustc-link-arg-bin=elab-client={}", res_file.display());
        }
        Ok(s) => {
            println!("cargo:warning=rc.exe başarısız oldu (kod: {s}); elab-client.exe ikonu gömülmedi");
        }
        Err(e) => {
            println!("cargo:warning=rc.exe çalıştırılamadı: {e}");
        }
    }
}
