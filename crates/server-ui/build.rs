// SPDX-License-Identifier: GPL-3.0-or-later
//! Compiles `assets/elab.rc` (embedding `assets/elab.ico` as icon resource ID 1)
//! into `ELab.exe` on Windows without adding external crates to the locked dependency tree.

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
    println!("cargo:rerun-if-changed=assets/elab.rc");
    println!("cargo:rerun-if-changed=assets/elab.ico");

    if env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("windows") {
        return;
    }

    let Some(rc) = find_rc_exe() else {
        println!("cargo:warning=rc.exe bulunamadı; ELab.exe ikonu gömülmedi");
        return;
    };

    let manifest_dir = PathBuf::from(env::var("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(env::var("OUT_DIR").expect("OUT_DIR"));
    let rc_file = manifest_dir.join("assets").join("elab.rc");
    let res_file = out_dir.join("elab.res");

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
            println!("cargo:rustc-link-arg-bin=ELab={}", res_file.display());
        }
        Ok(s) => {
            println!("cargo:warning=rc.exe başarısız oldu (kod: {s}); ikon gömülmedi");
        }
        Err(e) => {
            println!("cargo:warning=rc.exe çalıştırılamadı: {e}");
        }
    }
}
