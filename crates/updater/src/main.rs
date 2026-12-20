// SPDX-License-Identifier: GPL-3.0-or-later
//! `elab-updater.exe` — teacher-PC updater (plan.md §8.1).
//!
//! * `service`   — run as the SYSTEM service `ELabGuncelleyici` (started by the SCM).
//! * `install` / `uninstall` — register/remove the service (called by the Inno installer).
//! * `apply --version X` — internal: a copy in `guncelleme\` runs the verified Setup.exe.
//! * `relaunch --pid N --version X --app <ELab.exe>` — internal, user mode: reopens ELab
//!   after the installation (started by ELab's "Yeniden başlat").
//! * `status` — prints the service status (diagnostics).

#![deny(unsafe_code)]

mod core;
#[cfg(windows)]
mod win;

use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use elab_update::ipc::{SERVICE_NAME, UpdaterRequest, UpdaterState};

/// Longest the relaunch helper waits for the new version before reopening ELab anyway.
const RELAUNCH_MAX_WAIT: Duration = Duration::from_secs(15 * 60);

fn arg_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.iter().position(|a| a == name).and_then(|i| args.get(i + 1)).map(String::as_str)
}

fn valid_version(v: &str) -> bool {
    // Only digits, dots, letters and '-' (SemVer with pre-release); never a path.
    !v.is_empty() && v.len() <= 40 && v.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'.' || b == b'-') && !v.contains("..")
}

fn run_bin(bin: &str, args: &[&str]) -> Result<(), String> {
    let out = std::process::Command::new(bin).args(args).output().map_err(|e| format!("{bin}: {e}"))?;
    if out.status.success() {
        Ok(())
    } else {
        Err(format!("{bin} {} başarısız ({})", args.first().copied().unwrap_or(""), out.status))
    }
}

fn wait_service_gone_or_stopped() {
    // `sc query` output is localized, so we only wait a fixed, short time.
    std::thread::sleep(Duration::from_secs(2));
}

fn install_service() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dir = exe.parent().ok_or("kurulum klasörü bulunamadı")?;
    core::ensure_staging_dir(dir)?;
    let _ = run_bin("sc.exe", &["stop", SERVICE_NAME]);
    let _ = run_bin("sc.exe", &["delete", SERVICE_NAME]);
    wait_service_gone_or_stopped();
    let bin_path = format!("\"{}\" service", exe.display());
    run_bin(
        "sc.exe",
        &["create", SERVICE_NAME, "binPath=", &bin_path, "start=", "delayed-auto", "obj=", "LocalSystem", "DisplayName=", "ELab Güncelleyici"],
    )?;
    let _ = run_bin("sc.exe", &["description", SERVICE_NAME, "ELab öğretmen uygulamasını GitHub'dan imzalı sürümlerle günceller."]);
    let _ = run_bin("sc.exe", &["failure", SERVICE_NAME, "reset=", "86400", "actions=", "restart/60000/restart/60000/restart/600000"]);
    run_bin("sc.exe", &["start", SERVICE_NAME])
}

fn uninstall_service() -> Result<(), String> {
    let _ = run_bin("sc.exe", &["stop", SERVICE_NAME]);
    wait_service_gone_or_stopped();
    run_bin("sc.exe", &["delete", SERVICE_NAME])
}

/// Runner: `C:\Program Files\ELab\guncelleme\elab-updater-run.exe apply --version X`.
fn apply(version: &str) -> Result<(), String> {
    let me = std::env::current_exe().map_err(|e| e.to_string())?;
    let staging = me.parent().ok_or("kurulum klasörü bulunamadı")?;
    let install_dir = staging.parent().ok_or("kurulum klasörü bulunamadı")?;
    if core::staging_dir(install_dir) != staging {
        return Err("kurulum yardımcısı yalnız güncelleme klasöründen çalışır".into());
    }
    let setup = core::staged_setup_path(install_dir, version);
    if !setup.is_file() {
        return Err(format!("{} bulunamadı", setup.display()));
    }
    // ELab exits right after asking for the installation; give it a moment.
    std::thread::sleep(Duration::from_secs(3));
    let log = core::staging_dir(install_dir).join("kurulum.log");
    let status = std::process::Command::new(&setup)
        .args(["/VERYSILENT", "/SUPPRESSMSGBOXES", "/NORESTART", "/SP-"])
        .arg(format!("/LOG={}", log.display()))
        .status();
    let exit_code = match &status {
        Ok(s) => s.code().unwrap_or(-1),
        Err(_) => -1,
    };
    let rec = core::LastInstall { version: version.to_owned(), exit_code, finished_unix: chrono::Utc::now().timestamp() };
    if let Ok(b) = serde_json::to_vec_pretty(&rec) {
        let _ = core::write_atomic(&core::last_install_path(install_dir), &b);
    }
    let _ = std::fs::remove_file(&setup);
    // Setup registers and starts the service itself; this covers a failed Setup that left
    // the old service stopped.
    let _ = run_bin("sc.exe", &["start", SERVICE_NAME]);
    status.map_err(|e| format!("kurulum çalıştırılamadı: {e}"))?;
    if exit_code == 0 { Ok(()) } else { Err(format!("kurulum çıkış kodu {exit_code}")) }
}

/// User-mode helper: waits for ELab to exit and for the service to report the new version
/// (or a failed installation), then reopens ELab.
fn relaunch(pid: u32, version: &str, app: &Path) -> Result<(), String> {
    let is_elab = app.file_name().is_some_and(|n| n.eq_ignore_ascii_case("ELab.exe"));
    if !is_elab || !app.is_absolute() {
        return Err("yalnız ELab.exe yeniden açılabilir".into());
    }
    #[cfg(windows)]
    win::wait_for_pid(pid, Duration::from_secs(60));
    #[cfg(not(windows))]
    let _ = pid;
    let deadline = Instant::now() + RELAUNCH_MAX_WAIT;
    // Give Setup time to stop the old service before reading its status.
    std::thread::sleep(Duration::from_secs(10));
    while Instant::now() < deadline {
        if let Ok(r) = elab_update::ipc::call(&UpdaterRequest::Status) {
            let s = r.status;
            let installed = s.installed_version == version;
            let failed = s.state != UpdaterState::Installing && s.last_install.starts_with(version) && s.last_install.contains("kurulamadı");
            if installed || failed {
                break;
            }
        }
        std::thread::sleep(Duration::from_secs(3));
    }
    if !app.is_file() {
        return Err(format!("{} bulunamadı", app.display()));
    }
    #[cfg(windows)]
    {
        win::spawn_detached(app, &[])
    }
    #[cfg(not(windows))]
    {
        Err("yalnız Windows".into())
    }
}

fn print_status() -> Result<(), String> {
    let r = elab_update::ipc::call(&UpdaterRequest::Status)?;
    println!("{}", serde_json::to_string_pretty(&r.status).map_err(|e| e.to_string())?);
    Ok(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let cmd = args.first().map_or("status", String::as_str);
    let res = match cmd {
        #[cfg(windows)]
        "service" => win::run_service(),
        "install" => install_service(),
        "uninstall" => uninstall_service(),
        "apply" => match arg_value(&args, "--version") {
            Some(v) if valid_version(v) => apply(v),
            _ => Err("kullanım: apply --version X.Y.Z".into()),
        },
        "relaunch" => {
            let pid = arg_value(&args, "--pid").and_then(|p| p.parse::<u32>().ok());
            let ver = arg_value(&args, "--version").filter(|v| valid_version(v));
            let app = arg_value(&args, "--app").map(PathBuf::from);
            match (pid, ver, app) {
                (Some(p), Some(v), Some(a)) => relaunch(p, v, &a),
                _ => Err("kullanım: relaunch --pid N --version X.Y.Z --app <ELab.exe>".into()),
            }
        }
        "status" => print_status(),
        other => Err(format!("bilinmeyen komut: {other}")),
    };
    if let Err(e) = res {
        eprintln!("elab-updater: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_argument_cannot_smuggle_paths() {
        assert!(valid_version("0.3.0"));
        assert!(valid_version("0.3.0-beta.2"));
        assert!(!valid_version("..\\..\\x"));
        assert!(!valid_version("0.3.0/../a"));
        assert!(!valid_version(""));
    }

    #[test]
    fn relaunch_refuses_anything_but_elab() {
        assert!(relaunch(1, "0.3.0", Path::new(r"C:\Windows\System32\cmd.exe")).is_err());
        assert!(relaunch(1, "0.3.0", Path::new("ELab.exe")).is_err());
    }
}
