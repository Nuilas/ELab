// SPDX-License-Identifier: GPL-3.0-or-later
//! Live client networking:
//! - UDP `7444` discovery (enrollment listing & pinned-CA server lookup)
//! - TLS 1.3 ALPN `elab-enroll` channel-bound SPAKE2 -> CSR -> CA pin
//! - TLS 1.3 ALPN `elab-v1` mTLS persistent session with 1..30s exponential backoff,
//!   15s telemetry (`Ping`, `FgApp`, `FreezeState`), a screen picture every 3s when it changed,
//!   and `Cmd` dispatch to OS & UI helper.

#![forbid(unsafe_code)]

use std::io::Write as _;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use elab_pki::tls::{
    build_client_enroll_config, build_client_mtls_config, cert_channel_binding_sha256,
};
use elab_pki::{SpakeSide, generate_client_csr, pem_cert_sha256_hex};
use elab_proto::messages::{
    ClientAction, CommandMsg, CommandResultMsg, DiscoverQuery, DiscoverReply, FgAppMsg,
    FreezeStateEvent, FxEntry, FxFileMeta, FxGetHeader, FxListHeader,
    FxListingHeader, FxManifestHeader, FxOp, FxOpHeader, HelloMsg,
    MAX_LISTING_ENTRIES, NO_USER_ON_SCREEN, PingMsg,
    RestrictEventMsg, ShowReportMsg, ShowStartMsg, decode_list_header, encode_list_header,
};
use elab_proto::validate::{ensure_not_system_folder, validate_lesson_url, validate_program};
use elab_proto::{
    Frame, FrameKind, MAX_ENROLL_FRAME_BYTES, MAX_SESSION_FRAME_BYTES, PORT_DISCOVER_UDP,
    PORT_TLS_TCP, PROTOCOL_VERSION, decode_frame, encode_frame,
};
use elab_update::{
    Component, MAX_PACKAGE_BYTES, UpdateManifest, check_upgrade_version, embedded_release_pubkey,
};
use sha2::{Digest, Sha256};
use rustls::pki_types::ServerName;
use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpStream, UdpSocket};
use tokio::sync::{Mutex, RwLock, mpsc};

use crate::win::ScreenDelivery;
use tokio_rustls::TlsConnector;
use zeroize::Zeroize;

use crate::os_exec;
use crate::reconnect_backoff_secs;
use crate::state::{ClientConfig, ClientStore, LessonTool, PipeCommand};

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EnrollClientStep1 {
    lab_name: String,
    spake_msg_b64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EnrollServerStep1 {
    spake_msg_b64: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EnrollClientStep2 {
    key_confirm_hex: String,
    csr_pem: String,
    hostname: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct EnrolledCredentials {
    pub host_id: String,
    pub ca_cert_pem: String,
    pub client_cert_pem: String,
    pub client_key_pem: String,
    pub serial_hex: String,
    pub ca_sha256: String,
    pub uninstall_secret: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct EnrollServerStep2 {
    key_confirm_hex: String,
    host_id: String,
    ca_cert_pem: String,
    client_cert_pem: String,
    serial_hex: String,
}

pub async fn read_frame<R: AsyncRead + Unpin>(
    rd: &mut R,
    max_frame_bytes: usize,
) -> std::io::Result<Frame> {
    let mut len_buf = [0u8; 4];
    rd.read_exact(&mut len_buf).await?;
    let body_len = u32::from_be_bytes(len_buf) as usize;
    if body_len > max_frame_bytes || body_len < 3 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            format!("frame out of bounds: {body_len}"),
        ));
    }
    let mut raw = vec![0u8; 4 + body_len];
    raw[..4].copy_from_slice(&len_buf);
    rd.read_exact(&mut raw[4..]).await?;
    decode_frame(&raw, max_frame_bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))
}

pub async fn write_frame<W: AsyncWrite + Unpin>(
    wr: &mut W,
    frame: &Frame,
    max_frame_bytes: usize,
) -> std::io::Result<()> {
    let bytes = encode_frame(frame, max_frame_bytes)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e.to_string()))?;
    wr.write_all(&bytes).await?;
    wr.flush().await
}

/// Discovers open-enrollment labs or our pinned-CA teacher server on UDP `7444`.
pub async fn discover_servers(query: DiscoverQuery, wait: Duration) -> std::io::Result<Vec<(SocketAddr, DiscoverReply)>> {
    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await?;
    sock.set_broadcast(true)?;
    let bytes = serde_json::to_vec(&query).map_err(std::io::Error::other)?;
    sock.send_to(&bytes, SocketAddrV4::new(Ipv4Addr::BROADCAST, PORT_DISCOVER_UDP))
        .await?;

    let mut found = Vec::new();
    let mut buf = [0u8; 2048];
    let deadline = tokio::time::Instant::now() + wait;
    while tokio::time::Instant::now() < deadline {
        let rem = deadline.saturating_duration_since(tokio::time::Instant::now());
        match tokio::time::timeout(rem, sock.recv_from(&mut buf)).await {
            Ok(Ok((n, peer))) => {
                if let Ok(rep) = serde_json::from_slice::<DiscoverReply>(&buf[..n]) {
                    found.push((peer, rep));
                }
            }
            _ => break,
        }
    }
    Ok(found)
}

/// Runs channel-bound SPAKE2 enrollment over TLS 1.3 ALPN `elab-enroll`.
pub async fn enroll_over_stream<IO>(
    stream: IO,
    server_sni: &str,
    lab_name: &str,
    code: &str,
    hostname: &str,
) -> Result<EnrolledCredentials, String>
where
    IO: AsyncRead + AsyncWrite + Unpin,
{
    let cfg = build_client_enroll_config().map_err(|e| e.to_string())?;
    let sni = ServerName::try_from(server_sni.to_owned())
        .unwrap_or_else(|_| ServerName::try_from("localhost").unwrap());
    let mut tls = TlsConnector::from(cfg)
        .connect(sni, stream)
        .await
        .map_err(|e| format!("TLS kayıt el sıkışması başarısız: {e}"))?;

    let peer_der = tls
        .get_ref()
        .1
        .peer_certificates()
        .and_then(|c| c.first())
        .ok_or_else(|| "sunucu sertifikası alınamadı".to_owned())?
        .as_ref()
        .to_vec();
    let binding = cert_channel_binding_sha256(&peer_der);

    let spake = SpakeSide::start_client(code, lab_name, &binding);
    let step1 = Frame {
        kind: FrameKind::Enroll,
        header_json: serde_json::to_string(&EnrollClientStep1 {
            lab_name: lab_name.to_owned(),
            spake_msg_b64: B64.encode(&spake.outbound_msg),
        })
        .map_err(|e| e.to_string())?,
        payload: Vec::new(),
    };
    write_frame(&mut tls, &step1, MAX_ENROLL_FRAME_BYTES)
        .await
        .map_err(|e| e.to_string())?;

    let f1 = read_frame(&mut tls, MAX_ENROLL_FRAME_BYTES)
        .await
        .map_err(|e| format!("kayıt yanıtı alınamadı: {e}"))?;
    let srv1: EnrollServerStep1 = serde_json::from_str(&f1.header_json).map_err(|e| e.to_string())?;
    let peer_spake = B64
        .decode(srv1.spake_msg_b64.as_bytes())
        .map_err(|e| e.to_string())?;
    let shared = spake.finish(&peer_spake).map_err(|e| e.to_string())?;

    // The client proves the code first; the server only answers with its own confirmation
    // (and the certificate) after that check, so wrong guesses are always counted server-side.
    let cli_confirm = elab_pki::enroll_confirm_hex(&shared, false);
    let (csr_pem, client_key_pem) = generate_client_csr(hostname).map_err(|e| e.to_string())?;
    let step2 = Frame {
        kind: FrameKind::Enroll,
        header_json: serde_json::to_string(&EnrollClientStep2 {
            key_confirm_hex: cli_confirm,
            csr_pem,
            hostname: hostname.to_owned(),
        })
        .map_err(|e| e.to_string())?,
        payload: Vec::new(),
    };
    write_frame(&mut tls, &step2, MAX_ENROLL_FRAME_BYTES)
        .await
        .map_err(|e| e.to_string())?;

    let f2 = read_frame(&mut tls, MAX_ENROLL_FRAME_BYTES)
        .await
        .map_err(|_| "kayıt reddedildi: kod yanlış, süresi dolmuş veya kayıt modu kapalı".to_owned())?;
    let srv2: EnrollServerStep2 = serde_json::from_str(&f2.header_json).map_err(|e| e.to_string())?;
    let expected_srv = elab_pki::enroll_confirm_hex(&shared, true);
    if !elab_pki::constant_time_eq(srv2.key_confirm_hex.as_bytes(), expected_srv.as_bytes()) {
        return Err("sunucu kimliği doğrulanamadı (MITM şüphesi) — sertifika kaydedilmedi".into());
    }
    let ca_sha256 = pem_cert_sha256_hex(&srv2.ca_cert_pem).map_err(|e| e.to_string())?;

    Ok(EnrolledCredentials {
        host_id: srv2.host_id,
        ca_cert_pem: srv2.ca_cert_pem,
        client_cert_pem: srv2.client_cert_pem,
        client_key_pem,
        serial_hex: srv2.serial_hex,
        ca_sha256,
        uninstall_secret: elab_pki::derive_uninstall_secret_hex(&shared),
    })
}

/// Discovers the teacher PC for `lab_name` (or connects to `explicit_server`), runs SPAKE2,
/// and persists pinned CA + client certificate/key to `%ProgramData%\ELabIstemci\`.
pub async fn enroll_and_save(
    store: &ClientStore,
    lab_name: &str,
    code: &str,
    explicit_server: Option<&str>,
) -> Result<ClientConfig, String> {
    let trimmed_lab = lab_name.trim();
    let (target_addr, resolved_lab): (SocketAddr, String) = if let Some(s) = explicit_server {
        let addr: SocketAddr = if s.contains(':') {
            s.parse().map_err(|e| format!("geçersiz sunucu adresi: {e}"))?
        } else {
            format!("{s}:{PORT_TLS_TCP}")
                .parse()
                .map_err(|e| format!("geçersiz sunucu IP: {e}"))?
        };
        let lab = if !trimmed_lab.is_empty() {
            trimmed_lab.to_owned()
        } else {
            // Try a quick UDP discovery to learn the server's lab name when only IP was given.
            discover_servers(DiscoverQuery::EnrollOpen, Duration::from_secs(2))
                .await
                .ok()
                .and_then(|found| {
                    found
                        .into_iter()
                        .find(|(peer, r)| peer.ip() == addr.ip() && !r.lab_name.trim().is_empty())
                        .map(|(_, r)| r.lab_name)
                })
                .unwrap_or_else(|| "BT Lab 1".to_owned())
        };
        (addr, lab)
    } else {
        let found = discover_servers(DiscoverQuery::EnrollOpen, Duration::from_secs(3))
            .await
            .map_err(|e| format!("UDP keşif hatası: {e}"))?;
        let open: Vec<(SocketAddr, elab_proto::messages::DiscoverReply)> = found
            .into_iter()
            .filter(|(_, r)| r.enroll_open)
            .collect();
        if trimmed_lab.is_empty() {
            // Deduplicate by (ip, lab_name) in case multiple NICs answered for the same server.
            let mut uniq: Vec<(SocketAddr, elab_proto::messages::DiscoverReply)> = Vec::new();
            for (peer, rep) in open {
                if !uniq
                    .iter()
                    .any(|(p, r)| p.ip() == peer.ip() && r.lab_name.eq_ignore_ascii_case(&rep.lab_name))
                {
                    uniq.push((peer, rep));
                }
            }
            match uniq.len() {
                0 => {
                    return Err(
                        "Ağda kayıt modu açık bir ELab sunucusu bulunamadı (UDP 7444). Öğretmen PC'de Kayıt Modunu açın veya IP adresini girin."
                            .into(),
                    );
                }
                1 => {
                    let (peer, rep) = uniq.remove(0);
                    (SocketAddr::new(peer.ip(), rep.tls_port), rep.lab_name)
                }
                _ => {
                    let names: Vec<String> = uniq
                        .iter()
                        .map(|(p, r)| format!("{} ({})", r.lab_name, p.ip()))
                        .collect();
                    return Err(format!(
                        "Birden fazla açık laboratuvar bulundu: {}. Lütfen laboratuvar adını yazın.",
                        names.join(", ")
                    ));
                }
            }
        } else {
            let (peer, rep) = open
                .into_iter()
                .find(|(_, r)| r.lab_name.eq_ignore_ascii_case(trimmed_lab))
                .ok_or_else(|| format!("'{trimmed_lab}' laboratuvarı ağda açık kayıt modunda bulunamadı"))?;
            (SocketAddr::new(peer.ip(), rep.tls_port), rep.lab_name)
        }
    };

    let hostname = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "OGRENCI-PC".into());
    let tcp = TcpStream::connect(target_addr)
        .await
        .map_err(|e| format!("sunucuya bağlanılamadı ({target_addr}): {e}"))?;
    let _ = tcp.set_nodelay(true);

    let creds = tokio::time::timeout(
        Duration::from_secs(60),
        enroll_over_stream(tcp, "localhost", &resolved_lab, code, &hostname),
    )
    .await
    .map_err(|_| "kayıt zaman aşımına uğradı".to_owned())??;
    store
        .save_certs(&creds.ca_cert_pem, &creds.client_cert_pem, &creds.client_key_pem)
        .map_err(|e| format!("sertifikalar kaydedilemedi: {e}"))?;

    let cfg = ClientConfig {
        lab_name: resolved_lab.clone(),
        room: resolved_lab,
        host_id: creds.host_id,
        ca_sha256: creds.ca_sha256,
        serial_hex: creds.serial_hex,
        server_hint: Some(target_addr.ip().to_string()),
        uninstall_secret: creds.uninstall_secret,
        ..ClientConfig::default()
    };
    store.save_config(&cfg).map_err(|e| format!("yapılandırma kaydedilemedi: {e}"))?;
    Ok(cfg)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RestrictionFlag {
    Usb,
    Internet,
    Sites,
}

/// Persisted restriction flags whose OS effect must follow `ClientAction::Config`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct RestrictionState {
    usb_blocked: bool,
    internet_blocked: bool,
    sites_enabled: bool,
}

/// Pure diff between the previously persisted flags and the incoming `Config` snapshot.
fn restriction_diff(old: RestrictionState, new: RestrictionState) -> Vec<RestrictionFlag> {
    let mut changed = Vec::with_capacity(3);
    if old.usb_blocked != new.usb_blocked {
        changed.push(RestrictionFlag::Usb);
    }
    if old.internet_blocked != new.internet_blocked {
        changed.push(RestrictionFlag::Internet);
    }
    if old.sites_enabled != new.sites_enabled {
        changed.push(RestrictionFlag::Sites);
    }
    changed
}

/// Longest a lock or message waits for the screen helper (it is restarted every 2 s).
const SCREEN_CONFIRM_WAIT: Duration = Duration::from_secs(5);

/// Commands run one after another: a lesson tool that hangs may hold up a lock only this long.
const TOOL_WAIT: Duration = Duration::from_secs(6);

/// Dispatches an incoming `CommandMsg` from the teacher server to local OS/UI executors.
pub fn execute_command(
    store: &ClientStore,
    cfg: &mut ClientConfig,
    cmd: CommandMsg,
    ui_pipe: &crate::win::UiPipeHandle,
) -> CommandResultMsg {
    let outcome: Result<String, String> = match cmd.action {
        ClientAction::Lock { text } => {
            ui_pipe.send(&PipeCommand::Lock { text });
            match ui_pipe.confirm_shown(SCREEN_CONFIRM_WAIT, crate::win::has_logged_on_user) {
                ScreenDelivery::Delivered => Ok("kilitlendi".into()),
                ScreenDelivery::NoUser => Ok(format!("{NO_USER_ON_SCREEN}; kullanıcı oturum açınca kilitlenecek")),
                ScreenDelivery::NoHelper => {
                    Err("kilit ekrana ulaşmadı: ekran yardımcısı bağlı değil (bağlanınca kilitlenecek)".into())
                }
            }
        }
        ClientAction::Unlock => {
            ui_pipe.send(&PipeCommand::Unlock);
            Ok("kilit açıldı".into())
        }
        ClientAction::Message { text, timeout_s } => {
            ui_pipe.send(&PipeCommand::ShowMessage { text, timeout_s });
            match ui_pipe.confirm_shown(SCREEN_CONFIRM_WAIT, crate::win::has_logged_on_user) {
                ScreenDelivery::Delivered => Ok("mesaj gösterildi".into()),
                ScreenDelivery::NoUser => Ok(format!("{NO_USER_ON_SCREEN}; mesaj oturum açılınca gösterilecek")),
                ScreenDelivery::NoHelper => Err("mesaj ekrana ulaşmadı: ekran yardımcısı bağlı değil".into()),
            }
        }
        ClientAction::OpenUrl { url } => validate_lesson_url(&url)
            .map_err(|e| e.to_string())
            .and_then(|url| ui_pipe.run_tool(LessonTool::OpenUrl { url }, TOOL_WAIT, crate::win::has_logged_on_user)),
        ClientAction::OpenApp { program } => validate_program(&program).map_err(|e| e.to_string()).and_then(|program| {
            ui_pipe.run_tool(LessonTool::OpenApp { program }, TOOL_WAIT, crate::win::has_logged_on_user)
        }),
        ClientAction::CloseApps => {
            ui_pipe.run_tool(LessonTool::CloseApps, TOOL_WAIT, crate::win::has_logged_on_user)
        }
        ClientAction::Mute { on } => {
            ui_pipe.set_muted(on, TOOL_WAIT, crate::win::has_logged_on_user)
        }
        ClientAction::Screenshot => {
            ui_pipe.request_screenshot();
            Ok("ekran görüntüsü istendi".into())
        }
        ClientAction::Power { kind } => crate::win::initiate_forced_power(kind).map(|()| "güç komutu uygulandı".into()),
        ClientAction::FreezeSetup { volumes, folder_size_mb } => {
            os_exec::execute_freeze_setup(&volumes, folder_size_mb, &store.dir)
        }
        ClientAction::FreezeSet { enabled, reboot } => {
            // Persist `freeze_intent_next` BEFORE triggering an immediate forced reboot so the
            // config write never races with `InitiateShutdownW(timeout=0)`.
            os_exec::set_uwf_enabled(enabled, false).and_then(|()| {
                cfg.freeze_intent_next = Some(enabled);
                store
                    .save_config(cfg)
                    .map_err(|e| format!("UWF güncellendi fakat yapılandırma kaydedilemedi: {e}"))?;
                if reboot {
                    crate::win::initiate_forced_power(elab_proto::messages::PowerKind::Reboot)?;
                }
                Ok("UWF güncellendi".into())
            })
        }
        ClientAction::FreezeVolumes { volumes } => os_exec::apply_uwf_volumes(&volumes),
        ClientAction::FreezeCommit { path, reg_key } => {
            os_exec::commit_uwf_target(path.as_deref(), reg_key.as_deref()).map(|()| "kalıcı kaydedildi".into())
        }
        ClientAction::FreezeExclude { add, path } => os_exec::apply_uwf_exclusion(add, &path),
        ClientAction::FreezeTeardown => {
            let mut done = os_exec::execute_freeze_teardown(store);
            // Only what was really undone is recorded as off (AGENTS.md §4.6).
            if done.filter_off {
                cfg.freeze_intent_next = Some(false);
            }
            cfg.usb_blocked &= !done.usb_open;
            cfg.internet_blocked &= !done.internet_open;
            cfg.sites_enabled &= !done.sites_open;
            if let Err(e) = store.save_config(cfg) {
                done.errors.push(format!("yapılandırma kaydedilemedi: {e}"));
            }
            if done.errors.is_empty() {
                Ok("dondurma ve kısıtlamalar devre dışı bırakıldı (tam temizlik için yeniden başlatın)".into())
            } else {
                Err(format!("geri alma eksik kaldı, yeniden deneyin: {}", done.errors.join("; ")))
            }
        }
        ClientAction::FolderClear => os_exec::clear_student_folder().map(|()| "O: temizlendi".into()),
        ClientAction::UsbSet { blocked } => {
            os_exec::set_usb_storage_blocked(blocked).and_then(|()| {
                cfg.usb_blocked = blocked;
                store.save_config(cfg).map_err(|e| format!("yapılandırma kaydedilemedi: {e}"))?;
                Ok("USB politikası uygulandı".into())
            })
        }
        ClientAction::InternetSet { blocked, teacher_ip, proxy_addr } => {
            let res = if blocked {
                os_exec::apply_wan_block_rules(&teacher_ip, proxy_addr.as_deref())
            } else {
                os_exec::remove_wan_block_rules()
            };
            res.and_then(|()| {
                cfg.internet_blocked = blocked;
                cfg.teacher_ip = teacher_ip.clone();
                cfg.proxy_addr = proxy_addr.clone();
                store.save_config(cfg).map_err(|e| format!("yapılandırma kaydedilemedi: {e}"))?;
                Ok(if blocked { "WAN engellendi".into() } else { "internet açıldı".into() })
            })
        }
        ClientAction::SitesSet { enabled, version, domains } => {
            os_exec::apply_blocked_sites(store, enabled, &domains).and_then(|()| {
                cfg.sites_enabled = enabled;
                cfg.sites_version = version;
                cfg.blocked_sites = domains.clone();
                store.save_config(cfg).map_err(|e| format!("yapılandırma kaydedilemedi: {e}"))?;
                Ok("site engeli uygulandı".into())
            })
        }
        ClientAction::SitesCheck => {
            let clean = os_exec::verify_and_restore_hosts_if_tampered(store, cfg);
            Ok(if clean { "hosts temiz".into() } else { "hosts geri yüklendi".into() })
        }
        ClientAction::Update { version, .. } => {
            // Handled in the session reader (it must arm the receiver before `UpdateData`
            // arrives); reaching this arm means the command came through another path.
            Err(format!("güncelleme {version}: paket akışı olmadan uygulanamaz; sistem değiştirilmedi"))
        }
        ClientAction::Uninstall { restore } => {
            os_exec::uninstall_cleanup(store, restore).map(|()| "kaldırma uygulandı".into())
        }
        ClientAction::Config {
            emergency_hotkey,
            emergency_hash,
            unlock_on_disconnect,
            usb_blocked,
            internet_blocked,
            sites_enabled,
            sites_version,
        } => {
            let old_state = RestrictionState {
                usb_blocked: cfg.usb_blocked,
                internet_blocked: cfg.internet_blocked,
                sites_enabled: cfg.sites_enabled,
            };
            let new_state = RestrictionState {
                usb_blocked,
                internet_blocked,
                sites_enabled,
            };
            let changes = restriction_diff(old_state, new_state);
            let meta_changed = cfg.emergency_hotkey != emergency_hotkey
                || cfg.emergency_hash != emergency_hash
                || cfg.unlock_on_disconnect != unlock_on_disconnect
                || cfg.sites_version != sites_version;
            cfg.emergency_hotkey = emergency_hotkey;
            cfg.emergency_hash = emergency_hash;
            cfg.unlock_on_disconnect = unlock_on_disconnect;
            cfg.sites_version = sites_version;
            let mut failures: Vec<String> = Vec::new();
            let mut applied = false;
            for change in changes {
                match change {
                    RestrictionFlag::Usb => {
                        match os_exec::set_usb_storage_blocked(usb_blocked) {
                            Ok(()) => {
                                cfg.usb_blocked = usb_blocked;
                                applied = true;
                            }
                            Err(e) => failures.push(format!("USB kısıtı uygulanamadı: {e}")),
                        }
                    }
                    RestrictionFlag::Internet => {
                        let result = if internet_blocked {
                            let resolved_ip = if !cfg.teacher_ip.trim().is_empty() {
                                cfg.teacher_ip.trim().to_owned()
                            } else {
                                cfg.server_hint.as_deref().unwrap_or("").trim().to_owned()
                            };
                            if resolved_ip.is_empty() {
                                Err("öğretmen IP adresi yok".to_owned())
                            } else {
                                if cfg.teacher_ip.trim().is_empty() {
                                    cfg.teacher_ip = resolved_ip.clone();
                                }
                                os_exec::apply_wan_block_rules(&resolved_ip, cfg.proxy_addr.as_deref())
                            }
                        } else {
                            os_exec::remove_wan_block_rules()
                        };
                        match result {
                            Ok(()) => {
                                cfg.internet_blocked = internet_blocked;
                                applied = true;
                            }
                            Err(e) => failures.push(format!("internet kısıtı uygulanamadı: {e}")),
                        }
                    }
                    RestrictionFlag::Sites => {
                        let result = if sites_enabled {
                            os_exec::apply_blocked_sites(store, true, &cfg.blocked_sites)
                        } else {
                            os_exec::apply_blocked_sites(store, false, &[])
                        };
                        match result {
                            Ok(()) => {
                                cfg.sites_enabled = sites_enabled;
                                applied = true;
                            }
                            Err(e) => failures.push(format!("site kısıtı uygulanamadı: {e}")),
                        }
                    }
                }
            }
            if (meta_changed || applied)
                && let Err(e) = store.save_config(cfg)
            {
                failures.push(format!("yapılandırma kaydedilemedi: {e}"));
            }
            if failures.is_empty() {
                Ok("yapılandırma uygulandı".into())
            } else {
                Err(failures.join("; "))
            }
        }
        ClientAction::Exec { program, args, timeout_s } => {
            exec_direct_command(&program, &args, timeout_s)
        }
    };

    match outcome {
        Ok(message) => CommandResultMsg { request_id: cmd.request_id, ok: true, message },
        Err(message) => CommandResultMsg { request_id: cmd.request_id, ok: false, message },
    }
}

const UPDATE_RX_TIMEOUT: Duration = Duration::from_secs(5 * 60);

/// How long `exec` waits for the rest of the output, and for a killed process to be gone.
const EXEC_GRACE: Duration = Duration::from_secs(2);

/// Output of a running command, collected on its own thread. What came so far is readable at any
/// time: a process left in the background can hold the pipe open long after the command ended.
struct OutputCapture {
    bytes: Arc<std::sync::Mutex<Vec<u8>>>,
    closed: std::sync::mpsc::Receiver<()>,
}

impl OutputCapture {
    /// Keeps the first `cap` bytes and reads the rest away, so the command never blocks on output.
    fn start(stream: Option<impl std::io::Read + Send + 'static>, cap: usize) -> Self {
        let bytes = Arc::new(std::sync::Mutex::new(Vec::new()));
        let (open, closed) = std::sync::mpsc::channel::<()>();
        if let Some(mut stream) = stream {
            let sink = bytes.clone();
            std::thread::spawn(move || {
                let _open = open; // Dropped at the end: `closed` reports it.
                let mut chunk = [0u8; 8192];
                while let Ok(n @ 1..) = stream.read(&mut chunk) {
                    let Ok(mut kept) = sink.lock() else { break };
                    let room = cap.saturating_sub(kept.len());
                    kept.extend_from_slice(&chunk[..n.min(room)]);
                }
            });
        }
        Self { bytes, closed }
    }

    /// The output so far, and whether it is complete; waits for the rest until `until` at most.
    fn finish(self, until: std::time::Instant) -> (String, bool) {
        let left = until.saturating_duration_since(std::time::Instant::now());
        let complete =
            matches!(self.closed.recv_timeout(left), Err(std::sync::mpsc::RecvTimeoutError::Disconnected));
        let bytes = self.bytes.lock().map(|b| b.clone()).unwrap_or_default();
        (String::from_utf8_lossy(&bytes).trim().to_owned(), complete)
    }
}

/// Runs `program` and returns its output. Commands run one after the other, so this must end soon
/// after `timeout_s` whatever the program started (OWASP A04).
fn exec_direct_command(program: &str, args: &[String], timeout_s: u16) -> Result<String, String> {
    use std::process::{Command, Stdio};

    elab_proto::validate::validate_exec(program, args, timeout_s).map_err(str::to_owned)?;
    let mut cmd = Command::new(program.trim());
    cmd.args(args)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd
        .spawn()
        .map_err(|e| format!("komut başlatılamadı ({program}): {e}"))?;
    let tree = crate::win::ProcessTree::adopt(&child);
    let stdout = OutputCapture::start(child.stdout.take(), 64 * 1024);
    let stderr = OutputCapture::start(child.stderr.take(), 32 * 1024);
    let deadline = std::time::Instant::now() + Duration::from_secs(u64::from(timeout_s));
    let wait_until = |child: &mut std::process::Child, until: std::time::Instant| loop {
        match child.try_wait() {
            Ok(None) if std::time::Instant::now() < until => std::thread::sleep(Duration::from_millis(50)),
            Ok(status) => break status,
            Err(_) => break None,
        }
    };
    let mut status = wait_until(&mut child, deadline);
    let timed_out = status.is_none();
    if timed_out {
        tree.kill(&mut child);
        status = wait_until(&mut child, std::time::Instant::now() + EXEC_GRACE);
    }
    let until = std::time::Instant::now() + EXEC_GRACE;
    let (mut combined, out_complete) = stdout.finish(until);
    let (err_text, err_complete) = stderr.finish(until);
    if !err_text.is_empty() {
        if !combined.is_empty() {
            combined.push_str("\n[stderr]\n");
        }
        combined.push_str(&err_text);
    }
    // Cap returned text to fit comfortably inside the control frame header.
    let max_chars = 3500usize;
    if combined.chars().count() > max_chars {
        combined = combined.chars().take(max_chars).collect::<String>() + "…";
    }
    if !(out_complete && err_complete) {
        combined.push_str("\n[arka planda süren süreç var, çıktı eksik olabilir]");
    }
    if timed_out {
        return Err(format!("zaman aşımı ({timeout_s} sn)\n{combined}"));
    }
    let code = status.and_then(|s| s.code()).unwrap_or(-1);
    let msg = if combined.is_empty() {
        format!("[çıkış={code}]")
    } else {
        format!("[çıkış={code}]\n{combined}")
    };
    if code == 0 { Ok(msg) } else { Err(msg) }
}

#[derive(Deserialize)]
struct UpdateDataHeader {
    request_id: String,
    offset: u64,
}

struct ActiveUpdateRx {
    request_id: String,
    manifest: UpdateManifest,
    total_bytes: u64,
    woken_by_wol: bool,
    received: u64,
    staging_path: PathBuf,
    started_at: Instant,
}

impl ActiveUpdateRx {
    fn cleanup(&self) {
        let _ = std::fs::remove_file(&self.staging_path);
    }
}

// Mirrors the fields of `ClientAction::Update` one-to-one; a wrapper struct would only rename them.
#[allow(clippy::too_many_arguments)]
fn begin_update_rx(
    store: &ClientStore,
    request_id: String,
    version: String,
    sha256: String,
    signature: String,
    total_bytes: u64,
    woken_by_wol: bool,
    requires_unfreeze: bool,
) -> Result<ActiveUpdateRx, String> {
    // Fail closed before writing a single byte if this build has no embedded key,
    // if the declared size is out of bounds, or if the target version may not replace this one.
    let _ = embedded_release_pubkey().map_err(|e| format!("güncelleme kapalı: {e}"))?;
    if total_bytes == 0 || total_bytes > MAX_PACKAGE_BYTES as u64 {
        return Err(format!("geçersiz güncelleme paketi boyutu: {total_bytes}"));
    }
    check_upgrade_version(env!("CARGO_PKG_VERSION"), &version)
        .map_err(|e| format!("sürüm reddedildi: {e}"))?;

    std::fs::create_dir_all(&store.dir).map_err(|e| format!("dizin açılamadı: {e}"))?;
    let staging_path = store.dir.join("update-staging.bin");
    std::fs::write(&staging_path, []).map_err(|e| format!("geçici dosya açılamadı: {e}"))?;

    Ok(ActiveUpdateRx {
        request_id,
        manifest: UpdateManifest {
            component: Component::Client,
            version,
            sha256_hex: sha256,
            sig_hex: signature,
            requires_unfreeze,
        },
        total_bytes,
        woken_by_wol,
        received: 0,
        staging_path,
        started_at: Instant::now(),
    })
}

fn append_update_chunk(rx: &mut ActiveUpdateRx, offset: u64, payload: &[u8]) -> Result<bool, String> {
    if rx.started_at.elapsed() > UPDATE_RX_TIMEOUT {
        rx.cleanup();
        return Err("güncelleme paket alımı zaman aşımına uğradı".into());
    }
    if offset != rx.received {
        rx.cleanup();
        return Err(format!("sıra dışı güncelleme parçası (beklenen {}, gelen {offset})", rx.received));
    }
    let next = rx
        .received
        .checked_add(payload.len() as u64)
        .ok_or_else(|| "boyut taşması".to_owned())?;
    if next > rx.total_bytes {
        rx.cleanup();
        return Err("güncelleme paketi bildirilen boyutu aştı".into());
    }
    let mut f = std::fs::OpenOptions::new()
        .append(true)
        .open(&rx.staging_path)
        .map_err(|e| {
            rx.cleanup();
            format!("geçici dosya yazılamadı: {e}")
        })?;
    f.write_all(payload).map_err(|e| {
        rx.cleanup();
        format!("güncelleme parçası yazılamadı: {e}")
    })?;
    rx.received = next;
    Ok(rx.received == rx.total_bytes)
}

fn finalize_and_trigger_update(store: &ClientStore, rx: ActiveUpdateRx) -> Result<String, String> {
    let bytes = std::fs::read(&rx.staging_path).map_err(|e| {
        rx.cleanup();
        format!("geçici paket okunamadı: {e}")
    })?;
    rx.cleanup();
    if bytes.len() as u64 != rx.total_bytes {
        return Err("eksik güncelleme paketi".into());
    }

    // Re-verifies locally, writes `pending.epkg` + `update.json`, then either reboots with
    // UWF off or spawns a detached `update-apply` (plan.md §8.1). Never run `update-apply`
    // synchronously here: it stops this very service.
    crate::update_flow::start_update(store, &rx.manifest, &bytes, rx.woken_by_wol)
}

fn frame_of<T: Serialize>(kind: FrameKind, msg: &T) -> Frame {
    Frame { kind, header_json: serde_json::to_string(msg).unwrap_or_default(), payload: Vec::new() }
}

/// Commands and the emergency panel hold this for reading while they change the OS state and the
/// shared config; the tamper watchdog needs it exclusively. Otherwise the watchdog could judge by
/// a config that a running command is just changing, and put a lifted block back.
/// The watchdog only ever uses `try_write`, so a long command never blocks telemetry.
static ENFORCE_GATE: std::sync::LazyLock<Arc<RwLock<()>>> = std::sync::LazyLock::new(Arc::default);

/// Moves what a command changed (`base` -> `new`) into the shared config and leaves everything
/// else as it is now: the emergency panel or a newer session may have changed it meanwhile.
/// Returns `true` when `new`, which the command may have written to disk, is outdated.
fn merge_command_config(
    current: &mut ClientConfig,
    base: &ClientConfig,
    new: ClientConfig,
    emergency_unblocked: bool,
) -> bool {
    let mut outdated = current.server_hint != base.server_hint
        || current.emergency_lockout.consecutive_failures != base.emergency_lockout.consecutive_failures
        || current.emergency_lockout.locked_until_unix != base.emergency_lockout.locked_until_unix;
    macro_rules! merge {
        ($($field:ident),+) => {$(
            if new.$field != base.$field {
                current.$field = new.$field;
            } else if current.$field != base.$field {
                outdated = true;
            }
        )+};
    }
    merge!(
        emergency_hotkey, emergency_hash, unlock_on_disconnect, teacher_ip, proxy_addr, sites_version,
        blocked_sites, freeze_intent_next
    );
    if emergency_unblocked {
        outdated = true;
    } else {
        merge!(usb_blocked, internet_blocked, sites_enabled);
    }
    outdated
}

/// How often the teacher's screen grid gets a new picture of this PC (only if it changed).
const PICTURE_EVERY: Duration = Duration::from_secs(3);
/// Less than [`PICTURE_EVERY`]: a busy PC skips a picture instead of falling behind.
const PICTURE_WAIT: Duration = Duration::from_secs(2);
/// Covers the largest card of the grid (three per row on a 2560 px screen) pixel for pixel.
const PICTURE_WIDTH: u16 = 960;
const SCREENSHOT_WIDTH: u16 = 1920;

/// Decides on every [`PICTURE_EVERY`] tick whether to take a picture, and how wide.
#[derive(Default)]
struct PicturePace {
    screenshot_stays: u8,
    slow_rest: u8,
}

impl PicturePace {
    /// 15 seconds.
    const SLOW_TICKS: u8 = 5;

    /// `slow`: the line belongs to a broadcast (the students' screens show nothing else anyway),
    /// or nobody looks at the pictures.
    fn next(&mut self, screenshot_wanted: bool, slow: bool) -> Option<u16> {
        if screenshot_wanted {
            // `/api/hosts/{id}/thumb` hands it out: the next small picture must not replace it at once.
            self.screenshot_stays = Self::SLOW_TICKS - 1;
            return Some(SCREENSHOT_WIDTH);
        }
        if self.screenshot_stays > 0 {
            self.screenshot_stays -= 1;
            return None;
        }
        if !slow {
            self.slow_rest = 0;
        } else if self.slow_rest > 0 {
            self.slow_rest -= 1;
            return None;
        } else {
            self.slow_rest = Self::SLOW_TICKS - 1;
        }
        Some(PICTURE_WIDTH)
    }
}

/// The app in front and who sits at the PC.
fn fg_app_frame(ui_pipe: &crate::win::UiPipeHandle, app: String) -> Frame {
    let student_name = Some(ui_pipe.student_name());
    frame_of(FrameKind::FgApp, &FgAppMsg { display_name: app, has_icon_png: false, student_name })
}

/// Sends the screen picture and the app in front, each only when it changed. A requested
/// screenshot is sent at once and in any case: somebody waits for it.
async fn picture_loop(ui_pipe: Arc<crate::win::UiPipeHandle>, out_tx: mpsc::Sender<Frame>) {
    let mut tick = tokio::time::interval(PICTURE_EVERY);
    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut pace = PicturePace::default();
    let mut sent_picture: Option<[u8; 32]> = None;
    let mut sent_app = String::new();
    let mut sent_name = String::new();
    loop {
        let round = tokio::select! {
            _ = tick.tick() => true,
            () = ui_pipe.screenshot_asked() => false,
        };
        // Also while no pictures are taken, and when the student logged off.
        let name = ui_pipe.student_name();
        if name != sent_name {
            sent_name = name;
            let app = ui_pipe.latest_fg_app().unwrap_or_else(|| "Masaüstü".into());
            if out_tx.send(fg_app_frame(&ui_pipe, app)).await.is_err() {
                return;
            }
        }
        if !ui_pipe.is_helper_connected() {
            // Nobody is logged on: an empty picture takes the last user's screen off the card.
            if sent_picture.take().is_some() {
                let f = Frame { kind: FrameKind::Thumb, header_json: "{}".into(), payload: Vec::new() };
                if out_tx.send(f).await.is_err() {
                    return;
                }
            }
            continue;
        }
        let slow = ui_pipe.is_showing() || !ui_pipe.are_pictures_watched();
        let asked = ui_pipe.take_screenshot_request();
        if !round && !asked {
            continue; // The round before has answered it.
        }
        let Some(width) = pace.next(asked, slow) else {
            continue;
        };
        let ui = ui_pipe.clone();
        let Ok(Some(jpg)) =
            tokio::task::spawn_blocking(move || ui.fresh_picture(width, PICTURE_WAIT)).await
        else {
            continue;
        };
        if let Some(app) = ui_pipe.latest_fg_app().filter(|a| *a != sent_app) {
            sent_app.clone_from(&app);
            if out_tx.send(fg_app_frame(&ui_pipe, app)).await.is_err() {
                return;
            }
        }
        let digest: [u8; 32] = Sha256::digest(&jpg).into();
        if sent_picture == Some(digest) && !asked {
            continue;
        }
        sent_picture = Some(digest);
        let f = Frame { kind: FrameKind::Thumb, header_json: "{}".into(), payload: jpg };
        if out_tx.send(f).await.is_err() {
            return;
        }
    }
}

/// One telemetry round (all blocking OS queries): Ping, FgApp, and separately FreezeState.
/// Runs on a blocking thread so it can never stall command handling.
fn collect_telemetry(
    freeze_intent_next: Option<bool>,
    ui_pipe: &crate::win::UiPipeHandle,
) -> (Vec<Frame>, Frame) {
    let mut out = Vec::new();
    let (service_ram_mb, helper_ram_mb, cpu_percent) =
        crate::win::sample_process_metrics(ui_pipe.expected_helper_pid());
    let cur = os_exec::query_freeze_summary(freeze_intent_next);
    out.push(frame_of(
        FrameKind::Ping,
        &PingMsg {
            service_ram_mb,
            helper_ram_mb,
            cpu_percent,
            overlay_used_mb: cur.overlay_used_mb,
        },
    ));

    ui_pipe.send(&PipeCommand::GetForegroundApp);
    let fg_name = ui_pipe.latest_fg_app().unwrap_or_else(crate::win::query_foreground_app_name);
    out.push(fg_app_frame(ui_pipe, fg_name));

    let freeze_state = frame_of(
        FrameKind::FreezeState,
        &FreezeStateEvent {
            supported: Some(cur.supported),
            uwf_enabled: Some(cur.uwf_enabled),
            current_enabled: cur.current_enabled,
            next_enabled: cur.next_enabled,
            protected_volumes: cur.protected_volumes,
            authorized: cur.authorized,
            persistent_overlay: false,
            canary: cur.canary,
        },
    );
    (out, freeze_state)
}

/// Tamper watchdogs. The caller holds [`ENFORCE_GATE`] exclusively and read `cfg` under it.
fn restore_tampered_restrictions(store: &ClientStore, cfg: &ClientConfig) -> Vec<Frame> {
    let mut out = Vec::new();
    let _ = os_exec::verify_and_restore_hosts_if_tampered(store, cfg);
    if !os_exec::verify_and_restore_usb_if_tampered(cfg) {
        out.push(frame_of(FrameKind::RestrictEvent, &RestrictEventMsg::UsbTamperRestored));
    }
    if !os_exec::verify_and_restore_wfp_if_tampered(cfg) {
        out.push(frame_of(FrameKind::RestrictEvent, &RestrictEventMsg::InternetTamperRestored));
    }
    out
}

/// Processes a local Emergency Panel request inside Session 0 service (works fully offline).
/// Verifies Argon2id hash, enforces persistent exponential lockout (5 wrong -> 5m -> 10m -> ...),
/// zeroizes password memory, and executes unlock / restriction removal only after authentication.
pub fn handle_emergency_request(
    store: &ClientStore,
    cfg: &mut ClientConfig,
    ui_pipe: &crate::win::UiPipeHandle,
    mut password: String,
    action: &str,
    now_unix: i64,
) -> (bool, String) {
    if cfg.emergency_hash.trim().is_empty() {
        password.zeroize();
        let msg = "Acil durum parolası tanımlı değil.".to_owned();
        ui_pipe.send(&PipeCommand::EmergencyResult { ok: false, message: msg.clone() });
        return (false, msg);
    }

    if cfg.emergency_lockout.is_locked(now_unix) {
        password.zeroize();
        let rem_secs = cfg.emergency_lockout.locked_until_unix.saturating_sub(now_unix);
        let rem_mins = (rem_secs + 59) / 60;
        let msg = format!("Çok fazla hatalı deneme: {rem_mins} dk sonra tekrar deneyin.");
        ui_pipe.send(&PipeCommand::EmergencyResult { ok: false, message: msg.clone() });
        return (false, msg);
    }

    let valid = elab_pki::verify_emergency_password(&password, &cfg.emergency_hash);
    password.zeroize();

    if !valid {
        let locked_now = cfg.emergency_lockout.record_failure(now_unix);
        let _ = store.save_config(cfg);
        let msg = if locked_now {
            let rem_mins = (cfg.emergency_lockout.locked_until_unix.saturating_sub(now_unix) + 59) / 60;
            format!("5 hatalı deneme: Acil panel {rem_mins} dk kilitlendi.")
        } else {
            let left = 5u32.saturating_sub(cfg.emergency_lockout.consecutive_failures);
            format!("Parola yanlış (kalan deneme: {left}).")
        };
        ui_pipe.send(&PipeCommand::EmergencyResult { ok: false, message: msg.clone() });
        return (false, msg);
    }

    cfg.emergency_lockout.record_success();
    ui_pipe.send(&PipeCommand::Unlock);
    ui_pipe.release_mute();

    let msg = match action {
        "unlock_and_unblock" => {
            cfg.usb_blocked = false;
            cfg.internet_blocked = false;
            cfg.sites_enabled = false;
            let steps = [
                ("ayar kaydı", store.save_config(cfg).map_err(|e| e.to_string())),
                ("USB", os_exec::set_usb_storage_blocked(false)),
                ("internet", os_exec::remove_wan_block_rules()),
                ("site engeli", os_exec::restore_original_hosts(store)),
            ];
            let failed: Vec<&str> = steps.iter().filter(|(_, r)| r.is_err()).map(|(name, _)| *name).collect();
            if !failed.is_empty() {
                let msg = format!("Kilit açıldı, ancak şunlar kaldırılamadı: {}. Yeniden deneyin.", failed.join(", "));
                ui_pipe.send(&PipeCommand::EmergencyResult { ok: false, message: msg.clone() });
                return (false, msg);
            }
            "Kilit, USB, internet ve site kısıtlamaları kaldırıldı.".to_owned()
        }
        _ => {
            let _ = store.save_config(cfg);
            "Ekran kilidi açıldı.".to_owned()
        }
    };
    ui_pipe.send(&PipeCommand::EmergencyResult { ok: true, message: msg.clone() });
    (true, msg)
}

/// Persistent student mTLS service loop (only executed inside `elab-client.exe service` at school).
///
/// Structure per session (cancel-safe, never blocks on OS work):
/// - reader task: owns the read half, forwards frames to `in_rx`
/// - command worker: executes `Cmd` frames one at a time on a blocking thread
/// - telemetry task: 15 s round on a blocking thread
/// - picture task: small screen picture every 3 s ([`picture_loop`])
static EMERGENCY_UNBLOCK_EPOCH: std::sync::atomic::AtomicU64 =
    std::sync::atomic::AtomicU64::new(0);

/// - main loop: the only writer; forwards `out_rx` frames and handles inbound frames
pub async fn run_service_loop(store: Arc<ClientStore>, ui_pipe: Arc<crate::win::UiPipeHandle>) {
    // Safety net: recover Winlogon\Shell if a prior update crashed or timed out >10 min
    os_exec::check_and_rollback_stale_update(&store, chrono::Utc::now().timestamp());
    {
        let st = store.clone();
        let _ = tokio::task::spawn_blocking(move || {
            os_exec::canary_boot_check();
            let _ = os_exec::ensure_student_vhdx_attached(&st.dir);
        })
        .await;
    }

    let cfg = Arc::new(Mutex::new(store.load_config().unwrap_or_default()));
    {
        let st = store.clone();
        let initial_cfg = cfg.lock().await.clone();
        let _ = tokio::task::spawn_blocking(move || {
            os_exec::reapply_persisted_restrictions(&st, &initial_cfg);
        })
        .await;
    }

    // Independent offline-capable Emergency Panel watcher (runs even while disconnected from server)
    {
        let (emg_store, emg_cfg, emg_pipe) = (store.clone(), cfg.clone(), ui_pipe.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_millis(150));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let reqs = emg_pipe.drain_emergency_requests();
                for (password, action) in reqs {
                    let gate = ENFORCE_GATE.clone().read_owned().await;
                    let (st, ui, shared) = (emg_store.clone(), emg_pipe.clone(), emg_cfg.clone());
                    let _ = tokio::task::spawn_blocking(move || {
                        let _gate = gate;
                        let mut updated = shared.blocking_lock().clone();
                        let now = chrono::Utc::now().timestamp();
                        let _ = handle_emergency_request(&st, &mut updated, &ui, password, &action, now);
                        let mut g = shared.blocking_lock();
                        g.emergency_lockout = updated.emergency_lockout;
                        if g.usb_blocked != updated.usb_blocked
                            || g.internet_blocked != updated.internet_blocked
                            || g.sites_enabled != updated.sites_enabled
                        {
                            EMERGENCY_UNBLOCK_EPOCH.fetch_add(1, std::sync::atomic::Ordering::Release);
                        }
                        g.usb_blocked = updated.usb_blocked;
                        g.internet_blocked = updated.internet_blocked;
                        g.sites_enabled = updated.sites_enabled;
                        let _ = st.save_config(&g);
                    })
                    .await;
                }
            }
        });
    }

    let mut attempt = 0u32;

    while !crate::win::is_service_stopping() {
        let (ca_sha256, server_hint) = {
            let c = cfg.lock().await;
            (c.ca_sha256.clone(), c.server_hint.clone())
        };

        let Ok((ca_pem, crt_pem, key_pem)) = store.load_certs() else {
            sleep_unless_stopping(Duration::from_secs(5)).await;
            continue;
        };
        let Ok(tls_cfg) = build_client_mtls_config(&ca_pem, &crt_pem, &key_pem) else {
            sleep_unless_stopping(Duration::from_secs(10)).await;
            continue;
        };

        // Resolve teacher server via UDP 7444 pinned-CA lookup, trying all unique candidates
        // before falling back to last known IP (prevents spoofed UDP reply DoS).
        let mut candidates: Vec<SocketAddr> = Vec::new();
        if let Ok(list) = discover_servers(
            DiscoverQuery::ByCaHash { ca_sha256: ca_sha256.clone() },
            Duration::from_secs(2),
        )
        .await
        {
            for (peer, rep) in list {
                let sa = SocketAddr::new(peer.ip(), rep.tls_port);
                if !candidates.contains(&sa) {
                    candidates.push(sa);
                }
            }
        }
        if let Some(hint_addr) = server_hint
            .as_deref()
            .and_then(|ip| format!("{ip}:{PORT_TLS_TCP}").parse::<SocketAddr>().ok())
            && !candidates.contains(&hint_addr)
        {
            candidates.push(hint_addr);
        }

        if candidates.is_empty() {
            sleep_unless_stopping(Duration::from_secs(reconnect_backoff_secs(attempt))).await;
            attempt = attempt.saturating_add(1);
            continue;
        }

        for addr in candidates {
            if crate::win::is_service_stopping() {
                break;
            }
            let Ok(Ok(tcp)) = tokio::time::timeout(Duration::from_secs(5), TcpStream::connect(addr)).await else {
                continue;
            };
            let _ = tcp.set_nodelay(true);
            let local_ip = tcp.local_addr().ok().map(|a| a.ip());
            let sni = ServerName::try_from("localhost").unwrap();
            let Ok(Ok(tls)) =
                tokio::time::timeout(Duration::from_secs(10), TlsConnector::from(tls_cfg.clone()).connect(sni, tcp))
                    .await
            else {
                continue;
            };
            attempt = 0;
            {
                let mut c = cfg.lock().await;
                c.server_hint = Some(addr.ip().to_string());
                let _ = store.save_config(&c);
            }
            run_session(tls, local_ip, &store, &cfg, &ui_pipe).await;

            // Connection dropped: optionally auto-unlock student PC (plan.md §6)
            if !crate::win::is_service_stopping() && cfg.lock().await.unlock_on_disconnect {
                ui_pipe.send(&PipeCommand::Unlock);
                ui_pipe.release_mute();
            }
            break;
        }

        if crate::win::is_service_stopping() {
            break;
        }
        sleep_unless_stopping(Duration::from_secs(reconnect_backoff_secs(attempt))).await;
        attempt = attempt.saturating_add(1);
    }
}

async fn sleep_unless_stopping(total: Duration) {
    let deadline = tokio::time::Instant::now() + total;
    while !crate::win::is_service_stopping() {
        let now = tokio::time::Instant::now();
        if now >= deadline {
            break;
        }
        tokio::time::sleep((deadline - now).min(Duration::from_millis(250))).await;
    }
}

async fn write_session_frame<W: AsyncWrite + Unpin>(
    wr: &mut W,
    frame: &Frame,
) -> bool {
    matches!(
        tokio::time::timeout(
            Duration::from_secs(10),
            write_frame(wr, frame, MAX_SESSION_FRAME_BYTES),
        )
        .await,
        Ok(Ok(()))
    )
}

async fn run_session<IO>(
    tls: IO,
    local_ip: Option<std::net::IpAddr>,
    store: &Arc<ClientStore>,
    cfg: &Arc<Mutex<ClientConfig>>,
    ui_pipe: &Arc<crate::win::UiPipeHandle>,
) where
    IO: AsyncRead + AsyncWrite + Unpin + Send + 'static,
{
    let (mut rd, mut wr) = tokio::io::split(tls);

    let inv = tokio::task::spawn_blocking(move || os_exec::detect_hello_inventory(local_ip))
        .await
        .unwrap_or_default();
    let intent = cfg.lock().await.freeze_intent_next;
    let freeze = tokio::task::spawn_blocking(move || os_exec::query_freeze_summary(intent))
        .await
        .unwrap_or_default();
    let hostname = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "OGRENCI-PC".into());
    let account = inv.user.rsplit('\\').next().unwrap_or_default().to_owned();
    let mb = |b: i64| u32::try_from(b.max(0) / (1024 * 1024)).unwrap_or(u32::MAX);
    let hello = HelloMsg {
        protocol_version: PROTOCOL_VERSION,
        app_version: env!("CARGO_PKG_VERSION").into(),
        hostname,
        account_name: account,
        os_version: inv.os_version(),
        os_edition: inv.edition.clone(),
        os_build: inv.build,
        is_win10: inv.is_win10(),
        room: cfg.lock().await.room.clone(),
        locked: ui_pipe.is_locked(),
        mac: inv.mac.clone(),
        ip: local_ip.map(|i| i.to_string()).unwrap_or_default(),
        netmask: inv.netmask(),
        freeze,
        folder_used_mb: mb(inv.o_total - inv.o_free),
        folder_total_mb: mb(inv.o_total),
        list_payload: true,
        signed_stream: true,
        file_browser: true,
        lesson_tools: true,
        large_files: true,
        stream_repair: true,
        muted: ui_pipe.is_muted(),
    };
    if !write_session_frame(&mut wr, &frame_of(FrameKind::Hello, &hello)).await {
        return;
    }

    let (in_tx, mut in_rx) = mpsc::channel::<std::io::Result<Frame>>(64);
    let (out_tx, mut out_rx) = mpsc::channel::<Frame>(64);
    let (cmd_tx, mut cmd_rx) = mpsc::channel::<CommandMsg>(32);

    let reader = tokio::spawn(async move {
        loop {
            let r = read_frame(&mut rd, MAX_SESSION_FRAME_BYTES).await;
            let end = r.is_err();
            if in_tx.send(r).await.is_err() || end {
                break;
            }
        }
    });

    let worker = {
        let (store, cfg, ui_pipe, out_tx) = (store.clone(), cfg.clone(), ui_pipe.clone(), out_tx.clone());
        tokio::spawn(async move {
            while let Some(cmd) = cmd_rx.recv().await {
                let gate = ENFORCE_GATE.clone().read_owned().await;
                let (st, ui, shared) = (store.clone(), ui_pipe.clone(), cfg.clone());
                // The shared config is updated on the blocking thread: it finishes even when the
                // connection drops and this task is aborted.
                let joined = tokio::task::spawn_blocking(move || {
                    use std::sync::atomic::Ordering;
                    let _gate = gate;
                    let epoch_before = EMERGENCY_UNBLOCK_EPOCH.load(Ordering::Acquire);
                    let uninstalling = matches!(cmd.action, ClientAction::Uninstall { .. });
                    let base = shared.blocking_lock().clone();
                    let mut new_cfg = base.clone();
                    let res = execute_command(&st, &mut new_cfg, cmd, &ui);
                    let mut g = shared.blocking_lock();
                    let unblocked = EMERGENCY_UNBLOCK_EPOCH.load(Ordering::Acquire) != epoch_before;
                    if merge_command_config(&mut g, &base, new_cfg, unblocked) && !uninstalling {
                        let _ = st.save_config(&g);
                    }
                    res
                })
                .await;
                let Ok(res) = joined else { continue };
                if out_tx.send(frame_of(FrameKind::Result, &res)).await.is_err() {
                    break;
                }
            }
        })
    };

    let telemetry = {
        let (store, cfg, ui_pipe, out_tx) = (store.clone(), cfg.clone(), ui_pipe.clone(), out_tx.clone());
        tokio::spawn(async move {
            let mut tick = tokio::time::interval(Duration::from_secs(15));
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                let intent = cfg.lock().await.freeze_intent_next;
                let ui = ui_pipe.clone();
                let Ok((mut frames, freeze_state)) =
                    tokio::task::spawn_blocking(move || collect_telemetry(intent, &ui)).await
                else {
                    continue;
                };
                // While a command runs, the freeze state and the restrictions are in flux: judge
                // them in the next round.
                if let Ok(gate) = ENFORCE_GATE.clone().try_write_owned() {
                    let (st, shared) = (store.clone(), cfg.clone());
                    let checked = tokio::task::spawn_blocking(move || {
                        let _gate = gate;
                        let now = shared.blocking_lock().clone();
                        (now.freeze_intent_next, restore_tampered_restrictions(&st, &now))
                    })
                    .await;
                    if let Ok((intent_now, alerts)) = checked {
                        // Otherwise the state was read before a freeze command and looks tampered.
                        if intent_now == intent {
                            frames.push(freeze_state);
                        }
                        frames.extend(alerts);
                    }
                }
                for f in frames {
                    if out_tx.send(f).await.is_err() {
                        return;
                    }
                }
            }
        })
    };
    // Until told otherwise; older teacher versions never tell.
    ui_pipe.set_pictures_watched(true);
    let pictures = tokio::spawn(picture_loop(ui_pipe.clone(), out_tx.clone()));
    let fx_out_tx = out_tx.clone();
    drop(out_tx);

    let (put_tx, put_rx) = mpsc::channel::<Frame>(64);
    let (put_answer_tx, mut put_answers) = mpsc::unbounded_channel::<CommandResultMsg>();
    let writer = tokio::task::spawn_blocking(move || crate::receive::run(put_rx, &put_answer_tx));
    let mut active_update: Option<ActiveUpdateRx> = None;
    let mut broadcast_task: Option<tokio::task::JoinHandle<()>> = None;
    let mut fx_tasks: Vec<tokio::task::JoinHandle<()>> = Vec::new();
    let mut remote_state = crate::remote::RemoteClientState::new();
    let mut remote_tick = tokio::time::interval(Duration::from_millis(16));
    remote_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut stop_tick = tokio::time::interval(Duration::from_millis(250));
    stop_tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    // "Öğretmen dosyalarına erişiyor" stays visible for a while after the last request.
    let mut browsing_until: Option<std::time::Instant> = None;
    let mut last_wall = chrono::Utc::now().timestamp();
    let mut last_rx_at = tokio::time::Instant::now();
    let mut server_pong_seen = false;

    loop {
        if crate::win::is_service_stopping() {
            break;
        }
        tokio::select! {
            _ = stop_tick.tick() => {
                if crate::win::is_service_stopping() {
                    break;
                }
                // Detect S3 / Modern Standby / hibernation resume: wall clock jumps forward
                // while the old TLS socket may stay half-open indefinitely.
                let now_wall = chrono::Utc::now().timestamp();
                if now_wall.saturating_sub(last_wall) > 20 {
                    break;
                }
                last_wall = now_wall;
                if server_pong_seen
                    && tokio::time::Instant::now().saturating_duration_since(last_rx_at)
                        > Duration::from_secs(60)
                {
                    break;
                }
                if browsing_until.is_some_and(|t| t <= std::time::Instant::now()) {
                    browsing_until = None;
                    ui_pipe.send(&PipeCommand::SetKvkkOverlay { text: None });
                }
            }
            Some(f) = out_rx.recv() => {
                if !write_session_frame(&mut wr, &f).await {
                    break;
                }
            }
            Some(res) = put_answers.recv() => {
                if !write_session_frame(&mut wr, &frame_of(FrameKind::Result, &res)).await {
                    break;
                }
            }
            _ = remote_tick.tick(), if remote_state.is_active() => {
                let mut write_failed = false;
                for out in remote_state.drain_outbound(ui_pipe) {
                    if !write_session_frame(&mut wr, &out).await {
                        write_failed = true;
                        break;
                    }
                }
                if write_failed {
                    break;
                }
            }
            incoming = in_rx.recv() => {
                let f = match incoming {
                    Some(Ok(f)) => f,
                    _ => break,
                };
                last_rx_at = tokio::time::Instant::now();
                match f.kind {
                    FrameKind::Ping => {
                        server_pong_seen = true;
                    }
                    FrameKind::Cmd => {
                        if let Ok(cmd) = decode_list_header::<CommandMsg>(&f.header_json, &f.payload) {
                            if let ClientAction::Update {
                                version,
                                sha256,
                                signature,
                                total_bytes,
                                woken_by_wol,
                                requires_unfreeze,
                            } = cmd.action
                            {
                                if let Some(prev) = active_update.take() {
                                    prev.cleanup();
                                }
                                let req_id = cmd.request_id;
                                match begin_update_rx(
                                    store,
                                    req_id.clone(),
                                    version,
                                    sha256,
                                    signature,
                                    total_bytes,
                                    woken_by_wol,
                                    requires_unfreeze,
                                ) {
                                    Ok(rx) => {
                                        active_update = Some(rx);
                                    }
                                    Err(message) => {
                                        let err = CommandResultMsg { request_id: req_id, ok: false, message };
                                        if !write_session_frame(&mut wr, &frame_of(FrameKind::Result, &err)).await {
                                            break;
                                        }
                                    }
                                }
                            } else if let Err(mpsc::error::TrySendError::Full(cmd)) = cmd_tx.try_send(cmd) {
                                let busy = CommandResultMsg {
                                    request_id: cmd.request_id,
                                    ok: false,
                                    message: "istemci meşgul (komut kuyruğu dolu)".into(),
                                };
                                if !write_session_frame(&mut wr, &frame_of(FrameKind::Result, &busy)).await {
                                    break;
                                }
                            }
                        }
                    }
                    FrameKind::UpdateData => {
                        let Ok(hdr) = serde_json::from_str::<UpdateDataHeader>(&f.header_json) else {
                            continue;
                        };
                        let Some(rx) = active_update.as_mut() else {
                            continue;
                        };
                        if rx.request_id != hdr.request_id {
                            continue;
                        }
                        match append_update_chunk(rx, hdr.offset, &f.payload) {
                            Ok(false) => {}
                            Ok(true) => {
                                if let Some(done_rx) = active_update.take() {
                                    let req_id = done_rx.request_id.clone();
                                    let st = store.clone();
                                    let outcome = tokio::task::spawn_blocking(move || {
                                        finalize_and_trigger_update(&st, done_rx)
                                    })
                                    .await
                                    .unwrap_or_else(|_| Err("güncelleme doğrulama görevi çöktü".into()));
                                    let res = match outcome {
                                        Ok(message) => CommandResultMsg { request_id: req_id, ok: true, message },
                                        Err(message) => CommandResultMsg { request_id: req_id, ok: false, message },
                                    };
                                    if !write_session_frame(&mut wr, &frame_of(FrameKind::Result, &res)).await {
                                        break;
                                    }
                                }
                            }
                            Err(message) => {
                                let req_id = hdr.request_id;
                                if let Some(bad) = active_update.take() {
                                    bad.cleanup();
                                }
                                let err = CommandResultMsg { request_id: req_id, ok: false, message };
                                if !write_session_frame(&mut wr, &frame_of(FrameKind::Result, &err)).await {
                                    break;
                                }
                            }
                        }
                    }
                    FrameKind::ShowStart => {
                        if let Ok(start) = serde_json::from_str::<ShowStartMsg>(&f.header_json) {
                            if let Some(prev) = broadcast_task.take() {
                                prev.abort();
                                let _ = prev.await;
                            }
                            // Without the teacher's key nothing could be verified: show nothing.
                            let Some(teacher_key) = B64
                                .decode(start.sign_pub_b64.as_bytes())
                                .ok()
                                .and_then(|k| <[u8; 32]>::try_from(k).ok())
                            else {
                                ui_pipe.send(&PipeCommand::ShowStop);
                                continue;
                            };
                            ui_pipe.send(&PipeCommand::ShowStart {
                                width: start.width,
                                height: start.height,
                                windowed: start.windowed,
                            });
                            let bind_v4 = match local_ip {
                                Some(std::net::IpAddr::V4(v4)) => v4,
                                _ => Ipv4Addr::UNSPECIFIED,
                            };
                            broadcast_task = Some(tokio::spawn(run_multicast_receiver(
                                start,
                                teacher_key,
                                bind_v4,
                                ui_pipe.clone(),
                                fx_out_tx.clone(),
                            )));
                        }
                    }
                    FrameKind::ShowStop => {
                        if let Some(prev) = broadcast_task.take() {
                            prev.abort();
                            let _ = prev.await;
                        }
                        ui_pipe.send(&PipeCommand::ShowStop);
                        ui_pipe.send(&PipeCommand::SetKvkkOverlay { text: None });
                    }
                    FrameKind::FxPut | FrameKind::FxData => {
                        // Waits while the disk is behind; the teacher PC then sends more slowly.
                        if put_tx.send(f).await.is_err() {
                            break;
                        }
                    }
                    FrameKind::FxGet => {
                        if let Ok(req) = serde_json::from_str::<FxGetHeader>(&f.header_json) {
                            fx_tasks.retain(|h| !h.is_finished());
                            let ui_pipe_c = ui_pipe.clone();
                            let tx_c = fx_out_tx.clone();
                            fx_tasks.push(tokio::spawn(async move {
                                if req.save_warning_s > 0 {
                                    let wait_s = req.save_warning_s.min(300);
                                    ui_pipe_c.send(&PipeCommand::ShowSaveCountdown { seconds: wait_s });
                                    sleep_unless_stopping(Duration::from_secs(u64::from(wait_s))).await;
                                    if crate::win::is_service_stopping() {
                                        return;
                                    }
                                }
                                let req_c = req.clone();
                                let tx_files = tx_c.clone();
                                let sent = tokio::task::spawn_blocking(move || {
                                    stream_fx_get_frames(&req_c, &tx_files)
                                })
                                .await
                                .unwrap_or_else(|e| Err(e.to_string()));
                                let res = CommandResultMsg {
                                    request_id: req.job_id.clone(),
                                    ok: sent.is_ok(),
                                    message: match &sent {
                                        Ok(summary) => summary.text(),
                                        Err(e) => format!("fx_get: {e}"),
                                    },
                                };
                                // The answer to a mere save countdown carries the id of the real request and
                                // would be taken for its result.
                                if req.max_files > 0 {
                                    let _ = tx_c.send(frame_of(FrameKind::Result, &res)).await;
                                }
                                if sent.is_ok() && req.lock_after {
                                    ui_pipe_c.send(&PipeCommand::Lock { text: Some("Dosyalar toplandı.".into()) });
                                }
                            }));
                        }
                    }
                    FrameKind::FxList | FrameKind::FxOp => {
                        fx_tasks.retain(|h| !h.is_finished());
                        // Sent every time: the end of a broadcast clears the indicator.
                        ui_pipe.send(&PipeCommand::SetKvkkOverlay {
                            text: Some("Öğretmen dosyalarına erişiyor".into()),
                        });
                        browsing_until = Some(std::time::Instant::now() + Duration::from_secs(15));
                        let tx_c = fx_out_tx.clone();
                        fx_tasks.push(tokio::spawn(async move {
                            let answer = tokio::task::spawn_blocking(move || answer_browse(&f)).await;
                            if let Ok(Some(frame)) = answer {
                                let _ = tx_c.send(frame).await;
                            }
                        }));
                    }
                    FrameKind::RemoteCtl => {
                        if let Ok(msg) = serde_json::from_str::<elab_proto::remote::RemoteCtlMsg>(&f.header_json)
                            && let Some(out) = remote_state.handle_ctl(msg, ui_pipe)
                            && !write_session_frame(&mut wr, &out).await
                        {
                            break;
                        }
                    }
                    FrameKind::Thumb => {
                        if let Ok(m) = serde_json::from_str::<elab_proto::messages::ThumbPaceMsg>(&f.header_json) {
                            ui_pipe.set_pictures_watched(m.watched);
                        }
                    }
                    FrameKind::Input => {
                        if let Ok(inp) = serde_json::from_str::<elab_proto::remote::RemoteInputFrame>(&f.header_json) {
                            remote_state.handle_input(inp, chrono::Utc::now().timestamp_millis(), ui_pipe);
                        }
                    }
                    _ => {}
                }
            }
        }
    }

    reader.abort();
    // Deletes what is there of an unfinished file.
    drop(put_tx);
    let _ = writer.await;
    worker.abort();
    telemetry.abort();
    pictures.abort();
    for h in fx_tasks {
        h.abort();
    }
    remote_state.on_disconnect(ui_pipe);
    if browsing_until.is_some() {
        ui_pipe.send(&PipeCommand::SetKvkkOverlay { text: None });
    }
    if let Some(prev) = active_update.take() {
        prev.cleanup();
    }
    if let Some(prev) = broadcast_task.take() {
        prev.abort();
        ui_pipe.send(&PipeCommand::ShowStop);
        ui_pipe.send(&PipeCommand::SetKvkkOverlay { text: None });
    }
}

/// Teacher `--pattern` filter (e.g. `*.docx`): only `*`/`?` wildcards survive and the result is
/// capped. Path separators are stripped so a pattern can never widen the scan root.
fn normalize_collect_pattern(raw: &str) -> String {
    raw.trim()
        .chars()
        .filter(|c| !matches!(c, '\\' | '/' | '<' | '>' | '"' | '|' | ':'))
        .take(64)
        .collect()
}

/// True when the teacher actually asked for a filter (empty, `*` and `*.*` mean "everything").
fn pattern_applies(pattern: &str) -> bool {
    !pattern.is_empty() && pattern != "*" && pattern != "*.*"
}

/// Case-insensitive glob match supporting `*` and `?` (iterative, no recursion — plan.md §13).
fn glob_matches(pattern: &str, name: &str) -> bool {
    let p: Vec<char> = pattern.to_lowercase().chars().collect();
    let n: Vec<char> = name.to_lowercase().chars().collect();
    let (mut pi, mut ni) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut resume = 0usize;
    while ni < n.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == n[ni]) {
            pi += 1;
            ni += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = Some(pi);
            pi += 1;
            resume = ni;
        } else if let Some(s) = star {
            pi = s + 1;
            resume += 1;
            ni = resume;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}
/// Resolves the interactive student user's real profile directory (works under Session 0
/// `LocalSystem`, where `USERPROFILE` points to `C:\Windows\system32\config\systemprofile`).
pub(crate) fn resolve_active_profile_root() -> String {
    if let Ok(dir) = crate::win::active_user_profile_dir() {
        return dir.to_string_lossy().into_owned();
    }
    std::env::var("USERPROFILE").unwrap_or_else(|_| r"C:\Users\Public".into())
}

/// Answers one `FxList` or `FxOp` of the teacher's file window.
fn answer_browse(f: &Frame) -> Option<Frame> {
    let (request_id, result) = if f.kind == FrameKind::FxList {
        let req: FxListHeader = serde_json::from_str(&f.header_json).ok()?;
        (req.request_id, list_for_teacher(&req.path))
    } else {
        let req: FxOpHeader = serde_json::from_str(&f.header_json).ok()?;
        (req.request_id, change_for_teacher(&req.op).map(|()| FxListingHeader::default()))
    };
    let answer = match result {
        Ok(listing) => FxListingHeader { request_id, ok: true, ..listing },
        Err(error) => FxListingHeader { request_id, error, ..Default::default() },
    };
    let (header_json, payload) = encode_list_header(answer).ok()?;
    Some(Frame { kind: FrameKind::FxListing, header_json, payload })
}

#[cfg(not(windows))]
fn list_for_teacher(_path: &str) -> Result<FxListingHeader, String> {
    Err("yalnız Windows'ta desteklenir".into())
}

#[cfg(windows)]
fn list_for_teacher(path: &str) -> Result<FxListingHeader, String> {
    if path.is_empty() {
        let drives = ('C'..='Z').map(|d| format!("{d}:\\")).filter(|d| std::path::Path::new(d).is_dir());
        let entries = ["Masaüstü", "Belgeler", "İndirilenler"]
            .into_iter()
            .map(str::to_owned)
            .chain(drives)
            .map(|name| FxEntry { name, is_dir: true, size: 0, modified: 0 })
            .collect();
        return Ok(FxListingHeader { entries, ..Default::default() });
    }
    let resolved = crate::files::resolve_local_profile_path(&resolve_active_profile_root(), path)
        .map_err(|e| format!("klasör reddedildi: {e}"))?;
    let (path, entries, truncated) =
        crate::win::safe_fs::list_directory(std::path::Path::new(&resolved), MAX_LISTING_ENTRIES)?;
    Ok(FxListingHeader { path, entries, truncated, ..Default::default() })
}

#[cfg(not(windows))]
fn change_for_teacher(_op: &FxOp) -> Result<(), String> {
    Err("yalnız Windows'ta desteklenir".into())
}

#[cfg(windows)]
fn change_for_teacher(op: &FxOp) -> Result<(), String> {
    use crate::win::safe_fs;
    use elab_proto::validate::validate_file_name;

    let modifiable = |path: &str| {
        crate::files::ensure_modifiable(&resolve_active_profile_root(), path)
            .map(|()| std::path::PathBuf::from(path))
            .map_err(|e| e.to_string())
    };
    match op {
        FxOp::NewFolder { parent, name } => {
            ensure_not_system_folder(parent).and_then(|()| validate_file_name(name)).map_err(|e| e.to_string())?;
            safe_fs::create_folder(std::path::Path::new(parent), name)
        }
        FxOp::Rename { path, new_name } => {
            validate_file_name(new_name).map_err(|e| e.to_string())?;
            safe_fs::rename_entry(&modifiable(path)?, new_name)
        }
        FxOp::Delete { path } => safe_fs::delete_entry(&modifiable(path)?),
    }
}

/// Outcome of one `FxGet`.
struct FxGetSummary {
    sent: usize,
    /// Files the teacher wanted but did not get.
    skipped: usize,
    /// Programs and shortcuts, which are never taken.
    refused: usize,
}

impl FxGetSummary {
    /// The teacher side splits this at `; ` and `, ` (`CollectProgress::finish`).
    fn text(&self) -> String {
        let mut text = format!("fx_get: {} dosya gönderildi", self.sent);
        if self.skipped > 0 {
            text.push_str(&format!(", {} alınamadı (boyut, sayı sınırı ya da açık dosya)", self.skipped));
        }
        if self.refused > 0 {
            text.push_str(&format!("; {} program/kısayol atlandı", self.refused));
        }
        text
    }
}

/// Windows keeps this hidden file in every desktop and documents folder; nobody misses it.
fn is_folder_settings_file(name: &str) -> bool {
    name.trim_end_matches(['.', ' ']).eq_ignore_ascii_case("desktop.ini")
}

/// Streams `FxManifest` + 16 KB `FxData` chunks directly into `tx` one file at a time,
/// dropping each file's buffer immediately after chunking so peak RAM stays 1× instead of 2×.
/// Returns what was sent, or the reason shown to the teacher.
#[cfg(not(windows))]
fn stream_fx_get_frames(_req: &FxGetHeader, _tx: &mpsc::Sender<Frame>) -> Result<FxGetSummary, String> {
    Err("yalnız Windows'ta desteklenir".into())
}

#[cfg(windows)]
fn stream_fx_get_frames(req: &FxGetHeader, tx: &mpsc::Sender<Frame>) -> Result<FxGetSummary, String> {
    use std::io::Read as _;

    const DISCONNECTED: &str = "bağlantı kapandı";
    let profile_root = resolve_active_profile_root();
    let root_str = crate::files::resolve_local_profile_path(&profile_root, &req.source_dir)
        .map_err(|e| format!("kaynak klasör reddedildi: {e}"))?;
    let root = crate::win::safe_fs::real_directory(std::path::Path::new(&root_str))?;
    let pattern = normalize_collect_pattern(&req.pattern);

    const MAX_GET_FILES: u32 = 500;
    const MAX_GET_TOTAL_BYTES: u64 = 200 * 1024 * 1024;
    let max_files = req.max_files.min(MAX_GET_FILES);
    let max_bytes = req.max_bytes.min(MAX_GET_TOTAL_BYTES);
    let mut collected: Vec<(FxFileMeta, Vec<u8>)> = Vec::new();
    let mut total_bytes = 0u64;
    let mut skipped = 0usize;
    let mut refused = 0usize;
    let children = |dir: &std::path::Path| -> Vec<std::path::PathBuf> {
        std::fs::read_dir(dir).map(|rd| rd.flatten().map(|e| e.path()).collect()).unwrap_or_default()
    };
    let mut stack = if max_files == 0 {
        Vec::new() // Only the save countdown was asked for.
    } else if req.names.is_empty() {
        children(&root)
    } else {
        for name in &req.names {
            elab_proto::validate::validate_file_name(name).map_err(|e| e.to_string())?;
        }
        req.names.iter().map(|n| root.join(n)).collect()
    };

    while let Some(path) = stack.pop() {
        let Ok(meta) = std::fs::symlink_metadata(&path) else { continue };
        if crate::os_exec::is_reparse_point(&path) {
            continue;
        }
        if meta.is_dir() {
            // A folder swapped after this point is harmless: every file is checked on its
            // own open handle before it is read.
            stack.extend(children(&path));
            continue;
        }
        if pattern_applies(&pattern)
            && !path
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|name| glob_matches(&pattern, name))
        {
            continue;
        }
        if !req.allow_executables
            && let Some(name) = path.file_name().and_then(|n| n.to_str())
            && elab_proto::validate::is_blocked_collect_extension(name)
        {
            refused += usize::from(!is_folder_settings_file(name));
            continue;
        }
        // Cleared at the end once the file is really taken.
        skipped += 1;
        if collected.len() as u32 >= max_files {
            continue;
        }
        let rem = max_bytes.saturating_sub(total_bytes);
        let Ok(file) = crate::win::safe_fs::open_under_root(&path, &root) else { continue };
        if file.metadata().map_or(true, |m| m.len() > rem) {
            continue;
        }
        let mut bytes = Vec::new();
        if file.take(rem.saturating_add(1)).read_to_end(&mut bytes).is_err() {
            continue;
        }
        let sz = bytes.len() as u64;
        if sz > rem || total_bytes.saturating_add(sz) > max_bytes {
            continue;
        }
        let Ok(rel) = path.strip_prefix(&root) else { continue };
        let rel_str = rel.to_string_lossy().replace('/', "\\");
        if elab_proto::validate::validate_relative_path(&rel_str).is_err() {
            continue;
        }
        skipped -= 1;
        total_bytes += sz;
        let sha = hex::encode(Sha256::digest(&bytes));
        collected.push((FxFileMeta { rel_path: rel_str, size: sz, sha256: sha }, bytes));
    }

    let manifest = FxManifestHeader {
        job_id: req.job_id.clone(),
        files: collected.iter().map(|(m, _)| m.clone()).collect(),
        total_bytes,
    };
    let summary = FxGetSummary { sent: collected.len(), skipped, refused };
    let (header_json, payload) = encode_list_header(manifest)?;
    tx.blocking_send(Frame { kind: FrameKind::FxManifest, header_json, payload })
        .map_err(|_| DISCONNECTED)?;
    for (meta, bytes) in collected {
        let hdr = serde_json::json!({
            "job_id": req.job_id,
            "rel_path": meta.rel_path,
        })
        .to_string();
        if bytes.is_empty() {
            tx.blocking_send(Frame { kind: FrameKind::FxData, header_json: hdr, payload: Vec::new() })
                .map_err(|_| DISCONNECTED)?;
        } else {
            for chunk in bytes.chunks(elab_proto::BULK_CHUNK_BYTES) {
                tx.blocking_send(Frame {
                    kind: FrameKind::FxData,
                    header_json: hdr.clone(),
                    payload: chunk.to_vec(),
                })
                .map_err(|_| DISCONNECTED)?;
            }
        }
    }
    Ok(summary)
}

/// Decides when the teacher hears about lost broadcast packets.
struct LossReporter {
    session_id: String,
    asked_at: Option<std::time::Instant>,
    reported_at: std::time::Instant,
    lost: u32,
    expected: u32,
}

impl LossReporter {
    /// Packet loss is reported at most this often, and not at all while nothing is lost.
    const EVERY: Duration = Duration::from_secs(2);
    /// Pause before asking for a keyframe again. The teacher limits how many are really sent.
    const ASK_AGAIN: Duration = Duration::from_secs(1);

    fn new(session_id: String, now: std::time::Instant) -> Self {
        Self { session_id, asked_at: None, reported_at: now, lost: 0, expected: 0 }
    }

    /// `stuck`: nothing can be shown until the next keyframe.
    fn next(&mut self, now: std::time::Instant, stuck: bool, (lost, expected): (u32, u32)) -> Option<ShowReportMsg> {
        self.lost = self.lost.saturating_add(lost);
        self.expected = self.expected.saturating_add(expected);
        if !stuck {
            self.asked_at = None;
        }
        let refresh = stuck && self.asked_at.is_none_or(|at| now.duration_since(at) >= Self::ASK_AGAIN);
        let due = now.duration_since(self.reported_at) >= Self::EVERY;
        if due && self.lost == 0 && !refresh {
            // A long quiet time must not hide a burst that comes later.
            self.reported_at = now;
            self.expected = 0;
        }
        if !refresh && !(due && self.lost > 0) {
            return None;
        }
        self.reported_at = now;
        if refresh {
            self.asked_at = Some(now);
        }
        Some(ShowReportMsg {
            session_id: self.session_id.clone(),
            lost: std::mem::take(&mut self.lost),
            expected: std::mem::take(&mut self.expected),
            refresh,
        })
    }
}

/// Phase 1b UDP `7445` multicast receiver decrypting AES-256-GCM + replay-checked stream packets
/// and forwarding decoded 64x64 BGRA tiles to the user-session broadcast display window.
async fn run_multicast_receiver(
    start: ShowStartMsg,
    teacher_key: [u8; 32],
    local_v4: Ipv4Addr,
    ui_pipe: Arc<crate::win::UiPipeHandle>,
    reports: mpsc::Sender<Frame>,
) {
    let Ok(mcast) = start.multicast_group.parse::<Ipv4Addr>() else { return };
    let Ok(raw_key) = B64.decode(start.session_key_b64.as_bytes()) else { return };
    let digest = Sha256::digest(&raw_key);
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    let tag_digest = Sha256::digest(start.session_id.as_bytes());
    let session_tag: [u8; 4] = [tag_digest[0], tag_digest[1], tag_digest[2], tag_digest[3]];

    let mut sock_opt = None;
    for attempt in 0..4u8 {
        match UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, start.udp_port)).await {
            Ok(s) => {
                sock_opt = Some(s);
                break;
            }
            Err(_) if attempt < 3 => {
                tokio::time::sleep(Duration::from_millis(150)).await;
            }
            Err(_) => return,
        }
    }
    let Some(sock) = sock_opt else { return };
    crate::win::set_udp_rcvbuf(&sock, 4 * 1024 * 1024);
    // Multicast join is best-effort: for 1..=6 students the teacher sends UDP unicast directly
    // to this PC, and right after a Wi-Fi reboot the multicast route may not be ready yet.
    if sock.join_multicast_v4(mcast, local_v4).is_err() && !local_v4.is_unspecified() {
        let _ = sock.join_multicast_v4(mcast, Ipv4Addr::UNSPECIFIED);
    }

    let Ok(mut opener) = elab_stream::StreamOpener::new_signed(&key, session_tag, &teacher_key) else {
        return;
    };
    let mut h264_reasm = elab_stream::H264Reassembler::new();
    let mut last_h264_frame_id: Option<u16> = None;
    let mut h264_awaiting_keyframe = true;
    let mut reporter = LossReporter::new(start.session_id.clone(), std::time::Instant::now());
    let mut buf = vec![0u8; 65_535];
    loop {
        match sock.recv_from(&mut buf).await {
            Ok((n, _)) => {
                let Ok(ev) = opener.open_packet_event(&buf[..n], start.width, start.height) else { continue };
                let (frame_id, full) = match ev {
                    elab_stream::StreamEvent::H264Chunk {
                        frame_id, chunk_idx, chunk_total, is_keyframe, data, ..
                    } => (frame_id, h264_reasm.push_slice(frame_id, chunk_idx, chunk_total, is_keyframe, &data)),
                    elab_stream::StreamEvent::H264Repair {
                        frame_id, index, chunk_total, is_keyframe, last_len, symbol, ..
                    } => (
                        frame_id,
                        h264_reasm.push_repair(frame_id, index, (chunk_total, last_len), is_keyframe, symbol),
                    ),
                    elab_stream::StreamEvent::EndOfFrame { .. } => {
                        ui_pipe.send(&PipeCommand::ShowCommit);
                        continue;
                    }
                    elab_stream::StreamEvent::Tile(tile) => {
                        ui_pipe.send(&PipeCommand::ShowTile {
                            x: tile.x,
                            y: tile.y,
                            w: tile.w,
                            h: tile.h,
                            bgra: tile.bgra,
                        });
                        continue;
                    }
                };
                let Some((kf, data)) = full else { continue };
                let jumped = last_h264_frame_id.is_some_and(|prev| frame_id != prev.wrapping_add(1));
                if kf {
                    h264_awaiting_keyframe = false;
                } else if jumped {
                    h264_awaiting_keyframe = true;
                }
                if !h264_awaiting_keyframe {
                    last_h264_frame_id = Some(frame_id);
                    ui_pipe.send(&PipeCommand::ShowH264 { is_keyframe: kf, data });
                }
                let stuck = h264_awaiting_keyframe || ui_pipe.awaits_h264_keyframe();
                let report = reporter.next(std::time::Instant::now(), stuck, h264_reasm.take_loss());
                if let Some(report) = report {
                    // A full queue means the connection is stuck; the next frame asks again.
                    let _ = reports.try_send(frame_of(FrameKind::ShowReport, &report));
                }
            }
            Err(e)
                if matches!(
                    e.kind(),
                    std::io::ErrorKind::ConnectionReset
                        | std::io::ErrorKind::Interrupted
                        | std::io::ErrorKind::WouldBlock
                ) || e.raw_os_error() == Some(10040) =>
            {
                continue;
            }
            Err(_) => break,
        }
    }
}

#[cfg(test)]
mod collect_pattern_tests {
    use super::*;

    #[test]
    fn teacher_hears_about_loss_but_is_not_flooded() {
        let start = Instant::now();
        let at = |ms: u64| start + Duration::from_millis(ms);
        let mut r = LossReporter::new("s".into(), start);
        let mut next = |ms, stuck, loss| r.next(at(ms), stuck, loss).map(|m| (m.lost, m.expected, m.refresh));
        // A picture that cannot be shown is reported at once, then once a second.
        assert_eq!(next(0, true, (0, 0)), Some((0, 0, true)));
        assert_eq!((next(20, true, (1, 10)), next(900, true, (0, 10))), (None, None));
        assert_eq!(next(1000, true, (0, 10)), Some((1, 30, true)));
        // Shown again: loss alone is summed up for two seconds.
        assert_eq!(next(1100, false, (2, 10)), None);
        assert_eq!(next(3000, false, (0, 10)), Some((2, 20, false)));
        // Nothing lost, nothing sent, and the quiet time does not water down what comes after it.
        assert_eq!((next(6000, false, (0, 9000)), next(6100, false, (5, 10))), (None, None));
        assert_eq!(next(8000, false, (0, 90)), Some((5, 100, false)));
        // The next loss is asked about at once again.
        assert_eq!(next(8100, true, (1, 10)), Some((1, 10, true)));
    }

    #[cfg(windows)]
    #[test]
    fn exec_ends_on_time_whatever_the_command_started() {
        let run = |args: &[&str], timeout_s| {
            let args: Vec<String> = args.iter().map(|a| (*a).to_owned()).collect();
            let started = Instant::now();
            (exec_direct_command("cmd.exe", &args, timeout_s), started.elapsed())
        };
        assert_eq!(run(&["/c", "echo", "merhaba"], 30).0.as_deref(), Ok("[çıkış=0]\nmerhaba"));

        // `ping` is a child of `cmd` and holds the output pipe.
        let (result, took) = run(&["/c", "ping", "-n", "20", "127.0.0.1"], 1);
        assert!(result.is_err_and(|e| e.starts_with("zaman aşımı")));
        assert!(took < Duration::from_secs(10), "{took:?}");

        // `cmd` itself ends at once; what it left behind may go on.
        let (result, took) = run(&["/c", "start", "/b", "ping", "-n", "20", "127.0.0.1"], 30);
        assert!(result.is_ok_and(|m| m.contains("arka planda")));
        assert!(took < Duration::from_secs(10), "{took:?}");
    }

    #[test]
    fn pictures_slow_down_when_unneeded_and_a_screenshot_stays_a_while() {
        let mut p = PicturePace::default();
        assert!((0..3).all(|_| p.next(false, false) == Some(PICTURE_WIDTH)));

        let during: Vec<bool> = (0..10).map(|_| p.next(false, true).is_some()).collect();
        assert_eq!(during.iter().filter(|taken| **taken).count(), 2, "15 s apart: {during:?}");
        assert_eq!(p.next(false, false), Some(PICTURE_WIDTH), "at once when they are needed again");

        assert_eq!(p.next(true, false), Some(SCREENSHOT_WIDTH));
        assert!((0..4).all(|_| p.next(false, false).is_none()));
        assert_eq!(p.next(false, false), Some(PICTURE_WIDTH));
        assert_eq!(p.next(true, true), Some(SCREENSHOT_WIDTH), "also during a broadcast");
    }

    #[test]
    fn restriction_diff_reports_only_changed_flags() {
        let base = RestrictionState {
            usb_blocked: false,
            internet_blocked: false,
            sites_enabled: false,
        };
        assert!(restriction_diff(base, base).is_empty());
        assert_eq!(
            restriction_diff(
                base,
                RestrictionState {
                    usb_blocked: true,
                    internet_blocked: false,
                    sites_enabled: false,
                }
            ),
            vec![RestrictionFlag::Usb]
        );
        assert_eq!(
            restriction_diff(
                RestrictionState {
                    usb_blocked: true,
                    internet_blocked: true,
                    sites_enabled: true,
                },
                base
            ),
            vec![RestrictionFlag::Usb, RestrictionFlag::Internet, RestrictionFlag::Sites]
        );
        assert_eq!(
            restriction_diff(
                base,
                RestrictionState {
                    usb_blocked: false,
                    internet_blocked: true,
                    sites_enabled: true,
                }
            ),
            vec![RestrictionFlag::Internet, RestrictionFlag::Sites]
        );
    }

    #[test]
    fn command_merge_keeps_concurrent_changes() {
        let base = ClientConfig { usb_blocked: true, ..ClientConfig::default() };

        // A command that lifts the USB block, with nothing else going on.
        let mut current = base.clone();
        let new = ClientConfig { usb_blocked: false, ..base.clone() };
        assert!(!merge_command_config(&mut current, &base, new, false));
        assert!(!current.usb_blocked);

        // A long command must not bring back what a newer session changed meanwhile.
        let mut current = ClientConfig { usb_blocked: false, server_hint: Some("srv".into()), ..base.clone() };
        let new = ClientConfig { freeze_intent_next: Some(true), ..base.clone() };
        assert!(merge_command_config(&mut current, &base, new, false));
        assert!(!current.usb_blocked);
        assert_eq!(current.server_hint.as_deref(), Some("srv"));
        assert_eq!(current.freeze_intent_next, Some(true));

        // The emergency panel lifted everything while the command was blocking the internet.
        let mut current = ClientConfig { usb_blocked: false, ..base.clone() };
        let new = ClientConfig { internet_blocked: true, ..base.clone() };
        assert!(merge_command_config(&mut current, &base, new, true));
        assert!(!current.usb_blocked && !current.internet_blocked);
    }

    #[test]
    fn teacher_pattern_filter_is_case_insensitive_and_redos_free() {
        assert!(glob_matches("*.docx", "Sinav.DOCX"));
        assert!(glob_matches("*.docx", "sinav.docx"));
        assert!(!glob_matches("*.docx", "sinav.pdf"));
        assert!(glob_matches("rapor?.txt", "rapor1.txt"));
        assert!(!glob_matches("rapor?.txt", "rapor12.txt"));
        assert!(glob_matches("*", "her sey.exe"));
        assert!(glob_matches("*.*", "a.b"));
        assert!(glob_matches("a*b*c", "aXXbYYc"));
        assert!(!glob_matches("a*b*c", "aXXbYY"));
        assert!(!pattern_applies(""));
        assert!(!pattern_applies("*"));
        assert!(!pattern_applies("*.*"));
        assert!(pattern_applies("*.docx"));

        let text = |sent, skipped, refused| FxGetSummary { sent, skipped, refused }.text();
        assert_eq!(text(3, 0, 0), "fx_get: 3 dosya gönderildi");
        assert_eq!(text(3, 0, 2), "fx_get: 3 dosya gönderildi; 2 program/kısayol atlandı");
        assert!(text(3, 1, 2).starts_with("fx_get: 3 dosya gönderildi, 1 alınamadı ("));
        assert!(is_folder_settings_file("Desktop.ini"));
        assert!(!is_folder_settings_file("ayar.ini"));
        assert_eq!(normalize_collect_pattern(r"..\..\Windows\*.docx"), "....Windows*.docx");
    }

    #[test]
    fn emergency_panel_verifies_argon2_enforces_lockout_and_unlocks_offline() {
        let dir = std::env::temp_dir().join(format!("elab-emg-test-{}", std::process::id()));
        let store = ClientStore::new(dir.clone());
        let pipe = crate::win::UiPipeHandle::new();
        pipe.send(&PipeCommand::Lock { text: Some("Sınav".into()) });
        let _ = pipe.drain_queued();

        // Unconfigured emergency hash must fail closed.
        let mut cfg = ClientConfig::default();
        let (ok0, msg0) = handle_emergency_request(&store, &mut cfg, &pipe, "DenemeParola123!".into(), "unlock", 1000);
        assert!(!ok0);
        assert!(msg0.contains("tanımlı değil"));

        // Configure Argon2id hash and trigger 5 consecutive wrong attempts -> 5-minute lockout.
        cfg.emergency_hash = elab_pki::hash_emergency_password("OgretmenAcil2026!").unwrap();
        for i in 0..4 {
            let (ok, _) = handle_emergency_request(&store, &mut cfg, &pipe, "YanlisParola123".into(), "unlock", 1000 + i);
            assert!(!ok);
            assert!(!cfg.emergency_lockout.is_locked(1000 + i));
        }
        let (ok5, msg5) = handle_emergency_request(&store, &mut cfg, &pipe, "YanlisParola123".into(), "unlock", 1004);
        assert!(!ok5);
        assert!(msg5.contains("kilitlendi"));
        assert!(cfg.emergency_lockout.is_locked(1100));

        // Even the real password must be rejected while locked out.
        let (ok_locked, _) = handle_emergency_request(&store, &mut cfg, &pipe, "OgretmenAcil2026!".into(), "unlock", 1100);
        assert!(!ok_locked);

        // Once lockout expires, the real password unlocks and resets lockout counters.
        let _ = pipe.drain_queued();
        let (ok_after, _) = handle_emergency_request(&store, &mut cfg, &pipe, "OgretmenAcil2026!".into(), "unlock", 1004 + 301);
        assert!(ok_after);
        assert!(!pipe.is_locked());
        assert_eq!(cfg.emergency_lockout.consecutive_failures, 0);
        let queued = pipe.drain_queued();
        assert!(queued.contains(&PipeCommand::Unlock));
        assert!(queued.iter().any(|c| matches!(c, PipeCommand::EmergencyResult { ok: true, .. })));

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn append_update_chunk_enforces_sequence_order_and_total_bytes() {
        let dir = std::env::temp_dir().join(format!("elab-updrx-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let staging = dir.join("stage.bin");
        std::fs::write(&staging, []).unwrap();

        let mut rx = ActiveUpdateRx {
            request_id: "req-1".into(),
            manifest: UpdateManifest {
                component: Component::Client,
                version: "0.2.0".into(),
                sha256_hex: "00".into(),
                sig_hex: "00".into(),
                requires_unfreeze: false,
            },
            total_bytes: 10,
            woken_by_wol: false,
            received: 0,
            staging_path: staging.clone(),
            started_at: Instant::now(),
        };

        // Out-of-order offset must fail and clean up staging file.
        assert!(append_update_chunk(&mut rx, 4, b"abcd").is_err());
        assert!(!staging.exists());

        // Valid sequential delivery completes at exact `total_bytes` and rejects overflow.
        std::fs::write(&staging, []).unwrap();
        assert_eq!(append_update_chunk(&mut rx, 0, b"12345"), Ok(false));
        assert!(append_update_chunk(&mut rx, 5, b"678901").is_err());
        assert!(!staging.exists());

        std::fs::write(&staging, []).unwrap();
        rx.received = 0;
        assert_eq!(append_update_chunk(&mut rx, 0, b"12345"), Ok(false));
        assert_eq!(append_update_chunk(&mut rx, 5, b"67890"), Ok(true));
        assert_eq!(std::fs::read(&staging).unwrap(), b"1234567890");
        rx.cleanup();
        let _ = std::fs::remove_dir_all(&dir);
    }
}