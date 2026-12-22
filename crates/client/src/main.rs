// SPDX-License-Identifier: GPL-3.0-or-later
//! `elab-client.exe` entrypoint (install | uninstall | service | ui | update-apply).

#![forbid(unsafe_code)]

use std::path::PathBuf;
use std::sync::Arc;

use clap::{Parser, Subcommand};
use elab_client::net::{enroll_and_save, run_service_loop};
use elab_client::os_exec;
use elab_client::state::{ClientStore, default_client_dir};
use elab_client::win::{
    UiPipeHandle, run_secure_desktop_worker, run_ui_helper, run_windows_service,
};

#[derive(Parser, Debug)]
#[command(name = "elab-client", version, about = "ELab öğrenci istemcisi")]
struct ClientCli {
    #[command(subcommand)]
    cmd: ClientCmd,
}

#[derive(Subcommand, Debug)]
enum ClientCmd {
    /// Öğrenci PC'yi SPAKE2 ile laboratuvara kaydet ve servisi kur
    Install {
        #[arg(long, default_value = "")]
        lab: String,
        #[arg(long)]
        code: String,
        #[arg(long)]
        server: Option<String>,
    },
    /// Tek kullanımlık kod ile istemciyi kaldır (isteğe bağlı sistem geri alma)
    Uninstall {
        #[arg(long)]
        code: Option<String>,
        #[arg(long)]
        restore: bool,
    },
    /// Session 0 Windows servisi (mTLS bağlantı + yardımcı süreç gözetimi)
    Service,
    /// Aktif kullanıcı oturumu Win32 yardımcı arayüzü
    Ui {
        #[arg(long)]
        updating: bool,
        /// Servisin verdiği kanal adı eki
        #[arg(long)]
        pipe: Option<String>,
    },
    /// Yalnız aktif uzaktan oturumda UAC / Winlogon güvenli masaüstü yakalama ve giriş yardımcısı
    SecureDesktop {
        #[arg(long)]
        pipe: Option<String>,
    },
    /// İmzalı güncelleme paketini uygula ve Winlogon\Shell'i geri yükle
    UpdateApply {
        #[arg(long)]
        package: String,
    },
    /// UWF özelliğini etkinleştir ve O: öğrenci VHDX bölümünü kur (ELab-Setup.exe tarafından çağrılır)
    FreezeSetup {
        #[arg(long, default_value_t = 1024)]
        folder_size_mb: u32,
        /// Desteklenmeyen (Pro/Home) sürümlerde hata yerine 0 ile çık; yeniden başlatma gerekirse 3010 döner
        #[arg(long)]
        best_effort: bool,
    },
}

fn use_pipe_suffix(suffix: Option<&str>) {
    if let Some(Err(e)) = suffix.map(elab_client::win::set_pipe_suffix) {
        eprintln!("Yardımcı başlatılamadı: {e}");
        std::process::exit(2);
    }
}

fn main() {
    let cli = ClientCli::parse();
    let store = Arc::new(ClientStore::new(default_client_dir()));

    match cli.cmd {
        ClientCmd::Install { lab, code, server } => {
            // H1/OWASP A01/A02: harden the client data dir ACL BEFORE writing `client.key`
            // and `uninstall_secret` so standard student users can never read them in a TOCTOU window.
            if let Err(e) = std::fs::create_dir_all(&store.dir) {
                eprintln!("Veri klasörü oluşturulamadı: {e}");
                std::process::exit(1);
            }
            if let Err(e) = os_exec::apply_admin_only_acl(&store.dir) {
                eprintln!("Klasör izinleri sıkılaştırılamadı (Yönetici olarak çalıştırın): {e}");
                std::process::exit(1);
            }
            let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
            match rt.block_on(enroll_and_save(&store, &lab, &code, server.as_deref())) {
                Ok(cfg) => {
                    let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("elab-client.exe"));
                    if let Err(e) = os_exec::provision_service_and_acl(&exe, &store.dir) {
                        eprintln!("Kayıt başarılı ({}), ancak servis kurulumu uyarı verdi: {e}", cfg.host_id);
                        std::process::exit(1);
                    }
                    println!("ELab istemcisi kuruldu: {} (lab: {})", cfg.host_id, cfg.lab_name);
                }
                Err(e) => {
                    eprintln!("Kurulum hatası: {e}");
                    std::process::exit(1);
                }
            }
        }
        ClientCmd::Uninstall { code: None, .. } => {
            eprintln!("Hata: Yerel kaldırma öğretmen uygulamasından alınan tek kullanımlık kod gerektirir.");
            std::process::exit(2);
        }
        ClientCmd::Uninstall { code: Some(code), restore } => {
            // The code is derived from a per-host secret set at enrollment and is valid for one
            // 10-minute window (plan.md §6/§10): it is checked offline, in constant time.
            let cfg = store.load_config().unwrap_or_default();
            let now = chrono::Utc::now().timestamp();
            if !elab_pki::verify_uninstall_code(&cfg.uninstall_secret, &cfg.host_id, &code, now) {
                eprintln!("Hata: Geçersiz veya süresi dolmuş kaldırma kodu.");
                std::process::exit(2);
            }
            if let Err(e) = os_exec::uninstall_cleanup(&store, restore) {
                eprintln!("Kaldırma hatası: {e}");
                std::process::exit(1);
            }
            println!("ELab istemcisi kaldırıldı.");
        }
        ClientCmd::Service => {
            // H1: `%ProgramData%\ELabIstemci` holds `client.key` and the offline uninstall
            // secret. Install-time provisioning already restricts it to SYSTEM+Administrators;
            // re-applying at every service start also fixes PCs enrolled before that change.
            // A failure is logged but must not take the classroom client offline.
            if let Err(e) = os_exec::apply_admin_only_acl(&store.dir) {
                eprintln!("UYARI: istemci klasörü izinleri sıkılaştırılamadı: {e}");
            }
            let store_c = store.clone();
            let exe = std::env::current_exe().unwrap_or_else(|_| PathBuf::from("elab-client.exe"));
            if let Err(e) = run_windows_service(move || {
                let ui_pipe = Arc::new(UiPipeHandle::new());
                let sup_handle = elab_client::win::start_pipe_server_and_supervisor(exe, ui_pipe.clone());
                let rt = tokio::runtime::Runtime::new().expect("tokio runtime");
                rt.block_on(run_service_loop(store_c, ui_pipe));
                elab_client::win::signal_service_stop();
                if let Some(h) = sup_handle {
                    let _ = h.join();
                }
            }) {
                eprintln!("Servis hatası: {e}");
                std::process::exit(1);
            }
        }
        ClientCmd::Ui { updating, pipe } => {
            use_pipe_suffix(pipe.as_deref());
            if let Err(e) = run_ui_helper(updating) {
                eprintln!("Yardımcı UI hatası: {e}");
                std::process::exit(1);
            }
        }
        ClientCmd::SecureDesktop { pipe } => {
            use_pipe_suffix(pipe.as_deref());
            if let Err(e) = run_secure_desktop_worker() {
                eprintln!("Güvenli masaüstü yardımcısı hatası: {e}");
                std::process::exit(1);
            }
        }
        ClientCmd::UpdateApply { package } => {
            // Re-verifies the Ed25519 signature from disk, swaps the exe with rollback
            // (plan.md §8.1 steps 4–5). Only the service's own pending package is accepted.
            match elab_client::update_flow::run_update_apply(&store, std::path::Path::new(&package)) {
                Ok(msg) => println!("{msg}"),
                Err(e) => {
                    eprintln!("Güncelleme uygulanmadı: {e}");
                    std::process::exit(3);
                }
            }
        }
        ClientCmd::FreezeSetup { folder_size_mb, best_effort } => {
            match os_exec::execute_freeze_setup_default(folder_size_mb, &store.dir) {
                Ok(msg) => {
                    println!("{msg}");
                    if best_effort && msg.contains("yeniden başlat") {
                        // Standard Windows ERROR_SUCCESS_REBOOT_REQUIRED so ELab-Setup.exe prompts for reboot.
                        std::process::exit(3010);
                    }
                }
                Err(e) => {
                    eprintln!("Dondurma/O: kurulumu: {e}");
                    if best_effort && e.contains("desteklenmiyor") {
                        std::process::exit(0);
                    }
                    std::process::exit(1);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use elab_client::{reconnect_backoff_secs, win};

    #[test]
    fn reconnect_backoff_caps_at_5_seconds() {
        assert_eq!(reconnect_backoff_secs(0), 1);
        assert_eq!(reconnect_backoff_secs(1), 2);
        assert_eq!(reconnect_backoff_secs(2), 4);
        assert_eq!(reconnect_backoff_secs(3), 5);
        assert_eq!(reconnect_backoff_secs(12), 5);
    }

    #[test]
    fn named_pipe_pid_guard_matches_only_spawned_helper() {
        assert!(win::verify_pipe_client_pid(4242, Some(4242)));
        assert!(!win::verify_pipe_client_pid(9999, Some(4242)));
        assert!(!win::verify_pipe_client_pid(0, Some(0)));
        assert!(!win::verify_pipe_client_pid(4242, None));
    }
}
