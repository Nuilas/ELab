// SPDX-License-Identifier: GPL-3.0-or-later
//! Aşama 0a okul laboratuvarı ağ, WoL, çok noktaya yayın ve donanım envanteri aracı.
//! Yalnız okul laboratuvarında çalıştırılır; geliştirme PC'sinde yalnız derleme/birim testi.

#![forbid(unsafe_code)]

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpListener, TcpStream, UdpSocket};
use std::process::Command as OsCommand;
use std::time::{Duration, Instant};

use clap::{Parser, Subcommand};
use elab_proto::{PORT_DISCOVER_UDP, PORT_STREAM_UDP, PORT_TLS_TCP};
use serde::{Deserialize, Serialize};

#[derive(Parser, Debug)]
#[command(name = "netcheck", version, about = "ELab Aşama 0 okul ağı ve envanter testi")]
struct Cli {
    #[command(subcommand)]
    cmd: Cmd,
}

#[derive(Subcommand, Debug)]
enum Cmd {
    /// Öğretmen PC'de test dinleyicisi (7443/tcp echo, 7444/udp discover, 7445/udp multicast)
    Server {
        #[arg(long, default_value = "239.255.14.8")]
        multicast: String,
        #[arg(long, default_value_t = 30)]
        duration_secs: u64,
    },
    /// Öğrenci PC'de bağlantı, gecikme, multicast kayıp, WoL ve Windows envanter raporu
    Client {
        #[arg(long)]
        teacher: Option<String>,
        #[arg(long, default_value = "239.255.14.8")]
        multicast: String,
        #[arg(long)]
        wol_mac: Option<String>,
        #[arg(long)]
        json: bool,
    },
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct NetcheckReport {
    pub tcp_7443_ok: bool,
    pub udp_7444_discover_ok: bool,
    pub rtt_p50_ms: f32,
    pub rtt_p95_ms: f32,
    pub multicast_loss_percent: f32,
    pub multicast_max_burst_loss: u32,
    pub edition_id: String,
    pub uwf_supported: bool,
    pub bitlocker_active: bool,
    pub disk_bus_type: String,
    pub proxy_detected: Option<String>,
}

impl NetcheckReport {
    /// Recommends whether Phase 1b screen streaming should default to multicast or TLS unicast.
    pub fn recommend_multicast(&self) -> bool {
        self.multicast_loss_percent <= 5.0
    }
}

pub fn percentile_ms(samples: &[f32], pct: f32) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let mut sorted = samples.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = ((sorted.len() - 1) as f32 * pct).round() as usize;
    sorted[idx.min(sorted.len() - 1)]
}

pub fn calc_multicast_loss(received_seqs: &[u32]) -> (f32, u32) {
    if received_seqs.is_empty() {
        return (100.0, 0);
    }
    let mut sorted: Vec<u32> = received_seqs.to_vec();
    sorted.sort_unstable();
    sorted.dedup();

    let min_s = u64::from(sorted[0]);
    let max_s = u64::from(*sorted.last().unwrap());
    let expected = max_s - min_s + 1;
    let lost = expected.saturating_sub(sorted.len() as u64);
    let loss_pct = (lost as f64 / expected as f64 * 100.0) as f32;

    // O(K) gap scan over sorted unique sequences — never loops `min_s..=max_s` (immune to u32::MAX DoS).
    let mut max_burst = 0u32;
    for pair in sorted.windows(2) {
        let gap = pair[1].saturating_sub(pair[0]).saturating_sub(1);
        if gap > max_burst {
            max_burst = gap;
        }
    }
    (loss_pct, max_burst)
}

fn run_server(multicast_ip: &str, duration_secs: u64) -> std::io::Result<()> {
    let mcast: Ipv4Addr = multicast_ip
        .parse()
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidInput, e))?;

    let tcp = TcpListener::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT_TLS_TCP))?;
    let udp = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT_DISCOVER_UDP))?;
    let mcast_tx = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    mcast_tx.set_multicast_ttl_v4(1)?;

    println!(
        "netcheck sunucu aktif: {PORT_TLS_TCP}/tcp echo, {PORT_DISCOVER_UDP}/udp discover, {mcast}:{PORT_STREAM_UDP} (TTL=1, {duration_secs}s)"
    );

    let deadline = Instant::now() + Duration::from_secs(duration_secs);

    let _t_tcp = std::thread::spawn(move || {
        for mut stream in tcp.incoming().flatten() {
            let _ = stream.set_nodelay(true);
            std::thread::spawn(move || {
                let mut buf = [0u8; 64];
                while let Ok(n) = stream.read(&mut buf) {
                    if n == 0 || stream.write_all(&buf[..n]).is_err() {
                        break;
                    }
                }
            });
        }
    });

    let _t_udp = std::thread::spawn(move || {
        let mut buf = [0u8; 256];
        while let Ok((n, peer)) = udp.recv_from(&mut buf) {
            if &buf[..n] == b"ELAB-NETCHECK-DISCOVER" {
                let _ = udp.send_to(b"ELAB-NETCHECK-OK", peer);
            }
        }
    });

    // ~8 Mbit/s test stream: 1200-byte packets every ~1.2 ms
    let target = SocketAddrV4::new(mcast, PORT_STREAM_UDP);
    let mut seq = 0u32;
    let mut pkt = [0u8; 1200];
    pkt[..4].copy_from_slice(b"LKNC");
    while Instant::now() < deadline {
        pkt[4..8].copy_from_slice(&seq.to_be_bytes());
        let _ = mcast_tx.send_to(&pkt, target);
        seq = seq.wrapping_add(1);
        std::thread::sleep(Duration::from_micros(1200));
    }
    println!("netcheck sunucu tamamlandı ({seq} multicast paketi gönderildi).");
    Ok(())
}

fn read_powershell_line(script: &str) -> Option<String> {
    let out = OsCommand::new("powershell")
        .args(["-NoProfile", "-NonInteractive", "-Command", script])
        .output()
        .ok()?;
    if !out.status.success() {
        return None;
    }
    let s = String::from_utf8_lossy(&out.stdout).trim().to_owned();
    if s.is_empty() { None } else { Some(s) }
}

fn collect_windows_inventory() -> (String, bool, bool, String, Option<String>) {
    let edition = read_powershell_line(
        "(Get-ItemProperty 'HKLM:\\SOFTWARE\\Microsoft\\Windows NT\\CurrentVersion').EditionID",
    )
    .unwrap_or_else(|| "Unknown".into());
    let uwf_supported = matches!(
        edition.as_str(),
        "Education" | "Enterprise" | "IoTEnterprise" | "EnterpriseS"
    );
    let bitlocker = read_powershell_line(
        "(Get-BitLockerVolume -MountPoint C: -ErrorAction SilentlyContinue).ProtectionStatus",
    )
    .is_some_and(|s| s.eq_ignore_ascii_case("On") || s == "1");
    let bus_type = read_powershell_line(
        "(Get-PhysicalDisk | Select-Object -First 1).BusType",
    )
    .unwrap_or_else(|| "Unknown".into());
    let proxy = read_powershell_line(
        "$p=Get-ItemProperty 'HKCU:\\Software\\Microsoft\\Windows\\CurrentVersion\\Internet Settings'; if($p.ProxyEnable -eq 1){$p.ProxyServer}",
    );
    (edition, uwf_supported, bitlocker, bus_type, proxy)
}

fn send_wol_raw(mac_str: &str) -> std::io::Result<()> {
    let parts: Vec<u8> = mac_str
        .trim()
        .split([':', '-'])
        .map(|p| {
            if p.len() != 2 {
                return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "geçersiz MAC"));
            }
            u8::from_str_radix(p, 16)
                .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "geçersiz MAC"))
        })
        .collect::<std::io::Result<Vec<u8>>>()?;
    if parts.len() != 6 {
        return Err(std::io::Error::new(std::io::ErrorKind::InvalidInput, "geçersiz MAC"));
    }
    let mut pkt = [0u8; 102];
    pkt[..6].fill(0xFF);
    for i in 0..16 {
        pkt[6 + i * 6..6 + (i + 1) * 6].copy_from_slice(&parts);
    }
    let sock = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0))?;
    sock.set_broadcast(true)?;
    for port in [9u16, 7u16] {
        let _ = sock.send_to(&pkt, SocketAddrV4::new(Ipv4Addr::BROADCAST, port));
    }
    Ok(())
}

fn run_client(teacher: Option<String>, multicast_ip: &str, wol_mac: Option<String>, json: bool) {
    if let Some(mac) = wol_mac {
        match send_wol_raw(&mac) {
            Ok(()) => println!("WoL paketi gönderildi: {mac}"),
            Err(e) => eprintln!("WoL hatası: {e}"),
        }
    }

    // 1) UDP 7444 discover
    let mut discovered_ip = teacher.clone();
    let mut udp_ok = false;
    if let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)) {
        let _ = sock.set_broadcast(true);
        let _ = sock.set_read_timeout(Some(Duration::from_secs(2)));
        let _ = sock.send_to(
            b"ELAB-NETCHECK-DISCOVER",
            SocketAddrV4::new(Ipv4Addr::BROADCAST, PORT_DISCOVER_UDP),
        );
        let mut buf = [0u8; 128];
        if let Ok((n, peer)) = sock.recv_from(&mut buf)
            && &buf[..n] == b"ELAB-NETCHECK-OK"
        {
            udp_ok = true;
            if discovered_ip.is_none() {
                discovered_ip = Some(peer.ip().to_string());
            }
        }
    }

    // 2) TCP 7443 RTT p50 / p95
    let mut tcp_ok = false;
    let mut rtts = Vec::new();
    if let Some(ip) = &discovered_ip
        && let Ok(addr) = format!("{ip}:{PORT_TLS_TCP}").parse::<SocketAddr>()
        && let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_secs(3))
    {
        let _ = stream.set_nodelay(true);
        let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
        let mut buf = [0u8; 16];
        for i in 0u32..50 {
            let t0 = Instant::now();
            if stream.write_all(&i.to_be_bytes()).is_ok() && stream.read_exact(&mut buf[..4]).is_ok() {
                tcp_ok = true;
                rtts.push(t0.elapsed().as_secs_f32() * 1000.0);
            }
        }
    }

    // 3) Multicast 7445 loss measurement (3 seconds)
    let mut seqs = Vec::new();
    if let Ok(mcast) = multicast_ip.parse::<Ipv4Addr>()
        && let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, PORT_STREAM_UDP))
        && sock.join_multicast_v4(&mcast, &Ipv4Addr::UNSPECIFIED).is_ok()
    {
        let _ = sock.set_read_timeout(Some(Duration::from_millis(250)));
        let end = Instant::now() + Duration::from_secs(3);
        let mut buf = [0u8; 1500];
        while Instant::now() < end {
            if let Ok((n, _)) = sock.recv_from(&mut buf)
                && n >= 8
                && &buf[..4] == b"LKNC"
            {
                let seq = u32::from_be_bytes([buf[4], buf[5], buf[6], buf[7]]);
                seqs.push(seq);
            }
        }
    }
    let (loss_pct, max_burst) = calc_multicast_loss(&seqs);
    let (edition_id, uwf_supported, bitlocker_active, disk_bus_type, proxy_detected) =
        collect_windows_inventory();

    let report = NetcheckReport {
        tcp_7443_ok: tcp_ok,
        udp_7444_discover_ok: udp_ok,
        rtt_p50_ms: percentile_ms(&rtts, 0.50),
        rtt_p95_ms: percentile_ms(&rtts, 0.95),
        multicast_loss_percent: loss_pct,
        multicast_max_burst_loss: max_burst,
        edition_id,
        uwf_supported,
        bitlocker_active,
        disk_bus_type,
        proxy_detected,
    };

    if json {
        println!("{}", serde_json::to_string_pretty(&report).unwrap_or_default());
    } else {
        println!("ELab netcheck raporu:");
        println!("  TCP 7443      : {} (p50={:.2} ms, p95={:.2} ms)", report.tcp_7443_ok, report.rtt_p50_ms, report.rtt_p95_ms);
        println!("  UDP 7444      : {}", report.udp_7444_discover_ok);
        println!("  Multicast     : kayıp %{:.2}, maks seri={}, öneri={}", report.multicast_loss_percent, report.multicast_max_burst_loss, if report.recommend_multicast() { "multicast" } else { "unicast" });
        println!("  Windows       : {} (UWF={}, BitLocker={}, Disk={})", report.edition_id, report.uwf_supported, report.bitlocker_active, report.disk_bus_type);
        if let Some(p) = &report.proxy_detected {
            println!("  Okul Proxy    : {p}");
        }
    }
}

fn main() {
    let cli = Cli::parse();
    match cli.cmd {
        Cmd::Server { multicast, duration_secs } => {
            if let Err(e) = run_server(&multicast, duration_secs) {
                eprintln!("netcheck sunucu hatası: {e}");
                std::process::exit(1);
            }
        }
        Cmd::Client { teacher, multicast, wol_mac, json } => {
            run_client(teacher, &multicast, wol_mac, json);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn multicast_recommendation_and_loss_math_work() {
        let (loss, burst) = calc_multicast_loss(&[10, 11, 12, 15, 16]);
        assert_eq!(burst, 2);
        assert!((loss - (2.0 / 7.0) * 100.0).abs() < 0.1);

        let ok = NetcheckReport {
            tcp_7443_ok: true,
            udp_7444_discover_ok: true,
            rtt_p50_ms: percentile_ms(&[1.0, 2.0, 3.0, 4.0], 0.5),
            rtt_p95_ms: percentile_ms(&[1.0, 2.0, 3.0, 4.0], 0.95),
            multicast_loss_percent: 0.4,
            multicast_max_burst_loss: 1,
            edition_id: "Education".into(),
            uwf_supported: true,
            bitlocker_active: false,
            disk_bus_type: "NVMe".into(),
            proxy_detected: None,
        };
        assert!(ok.recommend_multicast());
        let bad = NetcheckReport { multicast_loss_percent: 12.0, ..ok };
        assert!(!bad.recommend_multicast());
    }

    #[test]
    fn calc_multicast_loss_handles_u32_max_empty_and_duplicates_without_overflow() {
        assert_eq!(calc_multicast_loss(&[]), (100.0, 0));
        assert_eq!(calc_multicast_loss(&[u32::MAX - 1, u32::MAX]), (0.0, 0));
        assert_eq!(calc_multicast_loss(&[5, 5, 6, 6]), (0.0, 0));
        // Previously `(max_s - min_s + 1)` panicked on u32::MAX and looped 4 billion times.
        let (loss, burst) = calc_multicast_loss(&[0, u32::MAX]);
        assert_eq!(burst, u32::MAX - 1);
        assert!(loss > 99.9);
    }
}
