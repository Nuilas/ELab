// SPDX-License-Identifier: GPL-3.0-or-later
//! `elabctl` — Komut satırı istemcisi ve MCP (stdio JSON-RPC 2.0) sunucusu (plan.md §9).
//! Sabit çıkış kodları: 0 başarılı, 1 hata, 2 kullanım hatası, 3 kısmi hata, 4 onay reddi/zaman aşımı.

#![forbid(unsafe_code)]

mod http;
mod mcp;
mod report;

use std::io::{BufRead, Read};
use std::time::{Duration, Instant};

use clap::{Args, Parser, Subcommand, ValueEnum};
use elab_proto::{MAX_SITE_LIST_LEN, PORT_REST_LOCAL};
use serde_json::{Value, json};

const MAX_SITES_FILE_BYTES: u64 = 1024 * 1024;
const MAX_STDIN_PASSWORD_BYTES: u64 = 1024;
/// How long `wake --wait` waits for the PCs to connect.
const WAKE_WAIT: Duration = Duration::from_secs(5 * 60);

pub const EXIT_OK: i32 = 0;
pub const EXIT_ERR: i32 = 1;
pub const EXIT_USAGE: i32 = 2;
pub const EXIT_PARTIAL: i32 = 3;
pub const EXIT_DENIED: i32 = 4;

#[derive(Parser, Debug)]
#[command(
    name = "elabctl",
    version,
    about = "ELab sunucu yönetim aracı ve MCP sunucusu",
    after_help = "Örnekler:\n  elabctl hosts --json\n  elabctl lock --all --dry-run\n  elabctl message --text \"Sınav başladı\" --timeout 20 --all\n  elabctl freeze setup --all --dondur D: --folder-size 1GB --dry-run\n  elabctl mcp"
)]
pub struct Cli {
    /// Sunucu REST adresi (varsayılan 127.0.0.1:7080)
    #[arg(long, global = true, default_value_t = format!("http://127.0.0.1:{PORT_REST_LOCAL}"))]
    pub api: String,

    /// Yönetim token'ı (yoksa LAB_TOKEN veya %ProgramData%\\ELab\\admin.token)
    #[arg(long, global = true)]
    pub token: Option<String>,

    /// Makine tarafından okunabilir sabit JSON çıktısı
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub cmd: Command,
}

#[derive(Args, Debug, Clone, Default)]
pub struct TargetArgs {
    /// Tüm kayıtlı PC'lere uygula (açıkça verilmeden tümü seçilmez)
    #[arg(long)]
    pub all: bool,
    /// Belirli oda adı
    #[arg(long)]
    pub room: Option<String>,
    /// Virgülle ayrılmış PC kimlikleri (ör. PC-01,PC-02)
    #[arg(long, value_delimiter = ',')]
    pub host: Vec<String>,
    /// Değişiklik yapmadan etkilenecek PC'leri listele
    #[arg(long)]
    pub dry_run: bool,
}

impl TargetArgs {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !self.all && self.room.is_none() && self.host.is_empty() {
            Err("Hedef belirtilmedi: --all, --room veya --host verin.")
        } else {
            Ok(())
        }
    }

    pub fn to_selector_json(&self) -> Value {
        json!({
            "all": self.all,
            "room": self.room,
            "ids": self.host,
        })
    }
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum PowerOp {
    Shutdown,
    Reboot,
}

#[derive(Clone, Copy, Debug, ValueEnum)]
pub enum BenchOp {
    Lock,
    Thumb,
    Screenshot,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    /// Kayıtlı ve çevrimiçi PC'leri listele
    Hosts {
        #[arg(long)]
        room: Option<String>,
    },
    /// Seçili PC'lerin ekranını kilitle
    Lock {
        #[arg(long)]
        text: Option<String>,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Kilidi aç
    Unlock {
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Süreli/bağlantılı mesaj gönder
    Message {
        #[arg(long)]
        text: String,
        #[arg(long)]
        timeout: Option<u32>,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Güç işlemleri (anında, geri sayım yok)
    Power {
        op: PowerOp,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Wake-on-LAN ile uyandır
    Wake {
        /// PC'ler bağlanana kadar bekle (en çok 5 dakika)
        #[arg(long)]
        wait: bool,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Gecikme ölçümü (p50/p95)
    Bench {
        op: BenchOp,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Sunucu sürüm, lab adı ve CA özeti
    Info,
    /// Kayıt modu (on / off / status)
    Enroll {
        state: String,
    },
    /// Açık kalıcı uyarılar
    Alerts,
    /// Dondurma (UWF) işlemleri — Aşama 2
    Freeze {
        #[command(subcommand)]
        op: FreezeCmd,
    },
    /// Öğrenci klasörü (O:) — boyutu yalnız kurulumda belirlenir
    Folder {
        #[command(subcommand)]
        op: FolderCmd,
    },
    /// Ekran aktarımı — Aşama 1b
    Show {
        #[command(subcommand)]
        op: ShowCmd,
    },
    /// USB depolama engeli — Aşama 3
    Usb {
        #[command(subcommand)]
        op: UsbCmd,
    },
    /// İnternet erişimi (yalnız WAN) — Aşama 3
    Internet {
        #[command(subcommand)]
        op: InternetCmd,
    },
    /// Site engelleme (hosts) — Aşama 3
    Sites {
        #[command(subcommand)]
        op: SitesCmd,
    },
    /// Acil durum parolasını ayarla (parola yalnız ortam değişkeninden veya stdin'den okunur)
    EmergencyPassword {
        /// Acil panel kısayolu (varsayılan sunucudaki değer — `Ctrl+Shift+F7`)
        #[arg(long)]
        hotkey: Option<String>,
        /// Parolanın okunacağı ortam değişkeni
        #[arg(long, default_value = "LAB_EMERGENCY_PASSWORD")]
        password_env: String,
        /// Parolayı ortam değişkeni yerine stdin'den oku (A02: parola süreç listesinde görünmez)
        #[arg(long)]
        password_stdin: bool,
    },
    /// Dosya gönderme ve toplama — Aşama 4
    Files {
        #[command(subcommand)]
        op: FilesCmd,
    },
    /// GitHub'dan otomatik güncelleme — sunucu ve öğrenci PC'leri (MCP'ye kapalı)
    Update {
        #[command(subcommand)]
        op: UpdateCmd,
    },
    /// MCP sunucusunu stdio üzerinde başlat
    Mcp,
}

#[derive(Subcommand, Debug)]
pub enum UpdateCmd {
    /// Kurulu ve GitHub'daki sürüm, kanal, hazır paket, PC sürümleri
    Status,
    /// GitHub'ı şimdi yokla (güncelleyici servisi indirir ve doğrular)
    Check,
    /// Hazır sürümü kur ve ELab'ı yeniden aç (üst bardaki düğmeyle aynı)
    Restart,
    /// Güncelleme kanalı: stable (Kararlı) | beta (Test)
    Channel {
        #[arg(value_parser = ["stable", "beta"])]
        channel: String,
    },
    /// Eski sürümdeki PC'leri şimdi güncelle (normalde bağlanınca kendiliğinden olur)
    Clients {
        /// Kapalı PC'leri Wake-on-LAN ile açma
        #[arg(long)]
        no_wake: bool,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Açık istemci güncelleme işini iptal et
    Cancel,
}

/// Prints the API's `error` field (update endpoints explain refusals) or the HTTP status.
fn http_err(j: bool, r: &http::HttpResponse) -> i32 {
    emit_err(j, EXIT_ERR, &r.error_text())
}

/// Fetches `path`; an error is already printed and comes back as the exit code.
fn fetch(api: &str, token: &str, j: bool, path: &str) -> Result<Value, i32> {
    match http::request_json(api, "GET", path, token, "elabctl", None) {
        Ok(r) if r.status == 200 => r.json().map_err(|e| emit_err(j, EXIT_ERR, &e)),
        Ok(r) => Err(http_err(j, &r)),
        Err(e) => Err(emit_err(j, EXIT_ERR, &e)),
    }
}

/// Fetches `path` and prints it.
fn show(api: &str, token: &str, j: bool, path: &str, human: fn(&Value) -> String) -> i32 {
    match fetch(api, token, j, path) {
        Ok(v) => emit_ok(j, &v, &human(&v)),
        Err(code) => code,
    }
}

/// Absolute path for the server (it resolves paths relative to its own working directory).
fn abs_package_path(p: &str) -> String {
    std::path::absolute(p).map_or_else(|_| p.to_owned(), |a| a.to_string_lossy().into_owned())
}

#[derive(Subcommand, Debug)]
pub enum FreezeCmd {
    /// İlk kurulum (C: her zaman; ek birimler --dondur / --acik ile açıkça yazılır; O: boyutu burada seçilir)
    Setup {
        #[arg(long, value_delimiter = ',')]
        dondur: Vec<String>,
        #[arg(long, value_delimiter = ',')]
        acik: Vec<String>,
        #[arg(long, default_value = "1GB")]
        folder_size: String,
        #[command(flatten)]
        target: TargetArgs,
    },
    On {
        #[arg(long)]
        reboot: bool,
        #[command(flatten)]
        target: TargetArgs,
    },
    Off {
        #[arg(long)]
        reboot: bool,
        #[command(flatten)]
        target: TargetArgs,
    },
    Status {
        #[command(flatten)]
        target: TargetArgs,
    },
    Teardown {
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Ek birimlerin korumasını değiştir (C: bu komutla açılamaz — `freeze off` kullanın)
    Volumes {
        /// Donduracak birimler (ör. `--dondur D:,E:`)
        #[arg(long, value_delimiter = ',')]
        dondur: Vec<String>,
        /// Donuk olmayacak birimler (ör. `--acik D:`)
        #[arg(long, value_delimiter = ',')]
        acik: Vec<String>,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Bekleyen UWF yazımlarını kalıcı hale getir (dosya yolu ve/veya kayıt defteri anahtarı)
    Commit {
        /// Dosya/klasör yolu (ör. `C:\Veri`)
        #[arg(long)]
        path: Option<String>,
        /// Kayıt defteri anahtarı (ör. `HKLM\SOFTWARE\Okul`)
        #[arg(long)]
        reg: Option<String>,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// UWF dosya istisnası ekle veya kaldır
    Exclude {
        /// İstisnayı ekle
        #[arg(long)]
        add: bool,
        /// İstisnayı kaldır (`--add` ile birlikte kullanılamaz)
        #[arg(long, conflicts_with = "add")]
        remove: bool,
        /// Tam sürücü yolu (ör. `C:\Veri`)
        #[arg(long)]
        path: String,
        #[command(flatten)]
        target: TargetArgs,
    },
}

#[derive(Subcommand, Debug)]
pub enum FolderCmd {
    Status {
        #[command(flatten)]
        target: TargetArgs,
    },
    Clear {
        #[command(flatten)]
        target: TargetArgs,
    },
}

#[derive(Subcommand, Debug)]
pub enum ShowCmd {
    Start {
        #[command(flatten)]
        target: TargetArgs,
    },
    Stop,
    Status,
}

#[derive(Subcommand, Debug)]
pub enum UsbCmd {
    Block {
        #[command(flatten)]
        target: TargetArgs,
    },
    Unblock {
        #[command(flatten)]
        target: TargetArgs,
    },
    Status {
        #[command(flatten)]
        target: TargetArgs,
    },
}

#[derive(Subcommand, Debug)]
pub enum InternetCmd {
    Off {
        #[command(flatten)]
        target: TargetArgs,
    },
    On {
        #[command(flatten)]
        target: TargetArgs,
    },
    Status {
        #[command(flatten)]
        target: TargetArgs,
    },
}

#[derive(Subcommand, Debug)]
pub enum SitesCmd {
    List,
    Add { domains: Vec<String> },
    Remove { domains: Vec<String> },
    On {
        #[command(flatten)]
        target: TargetArgs,
    },
    Off {
        #[command(flatten)]
        target: TargetArgs,
    },
    Status {
        #[command(flatten)]
        target: TargetArgs,
    },
    Check {
        #[command(flatten)]
        target: TargetArgs,
    },
    /// JSON dosyasından site listesini yükle (sunucudaki listeyi **tamamen değiştirir**)
    Import {
        /// Okunacak JSON dosyası (`["ornek.com"]` veya `{"domains": [...]}`)
        file: String,
    },
    /// Site listesini JSON dosyasına yaz (yedek)
    Export {
        /// Yazılacak JSON dosyası (varsa üzerine yazılır)
        file: String,
    },
}

#[derive(Subcommand, Debug)]
pub enum FilesCmd {
    Send {
        #[arg(long)]
        to: String,
        paths: Vec<String>,
        #[command(flatten)]
        target: TargetArgs,
    },
    Collect {
        #[arg(long)]
        from: String,
        #[arg(long, default_value = "*.*")]
        pattern: String,
        #[arg(long, default_value = "klasor")]
        name_by: String,
        /// Toplanan dosyaların öğretmen PC'sinde kaydedileceği dizin (varsayılan: Belgeler\ELab-Toplananlar)
        #[arg(long = "out")]
        out_dir: Option<String>,
        #[arg(long)]
        save_warning: bool,
        #[arg(long)]
        lock_after: bool,
        #[command(flatten)]
        target: TargetArgs,
    },
    /// Belirli bir toplama işinin sonuçlarını ve kaydedilen disk yollarını sorgula
    CollectStatus {
        job_id: String,
    },
    Jobs,
}

/// Resolves token in documented priority order: `--token` -> `LAB_TOKEN` -> ProgramData file.
pub fn resolve_token(flag: Option<&str>, env_val: Option<&str>) -> Option<String> {
    if let Some(t) = flag.filter(|s| !s.trim().is_empty()) {
        return Some(t.trim().to_owned());
    }
    if let Some(t) = env_val.filter(|s| !s.trim().is_empty()) {
        return Some(t.trim().to_owned());
    }
    None
}

pub fn parse_folder_size_mb(raw: &str) -> Result<u32, &'static str> {
    let up = raw.trim().to_ascii_uppercase();
    if let Some(gb) = up.strip_suffix("GB") {
        let n: u32 = gb.trim().parse().map_err(|_| "geçersiz boyut (ör. 1GB, 2GB)")?;
        let mb = n.saturating_mul(1024);
        if (500..=10 * 1024).contains(&mb) { Ok(mb) } else { Err("O: boyutu 500 MB .. 10 GB olmalı") }
    } else if let Some(mb) = up.strip_suffix("MB") {
        let n: u32 = mb.trim().parse().map_err(|_| "geçersiz boyut (ör. 500MB, 2048MB)")?;
        if (500..=10 * 1024).contains(&n) { Ok(n) } else { Err("O: boyutu 500 MB .. 10 GB olmalı") }
    } else {
        Err("boyut birimi MB veya GB olmalı (ör. 1GB)")
    }
}

pub fn parse_name_by(raw: &str) -> Result<&'static str, &'static str> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "klasor" => Ok("klasor"),
        "pc" => Ok("pc"),
        _ => Err("--name-by yalnız 'klasor' veya 'pc' olabilir"),
    }
}

pub fn filter_hosts_json(mut value: Value, target: &TargetArgs) -> Value {
    if target.all {
        return value;
    }
    if let Some(arr) = value.as_array_mut() {
        arr.retain(|h| {
            let room_match = target.room.as_deref().is_some_and(|rm| {
                h["room"].as_str().is_some_and(|r| r.eq_ignore_ascii_case(rm))
            });
            let host_match = target.host.iter().any(|want| {
                h["id"].as_str().is_some_and(|id| id.eq_ignore_ascii_case(want))
                    || h["hostname"].as_str().is_some_and(|hn| hn.eq_ignore_ascii_case(want))
                    || h["alias"]
                        .as_str()
                        .is_some_and(|al| !al.is_empty() && al.eq_ignore_ascii_case(want))
            });
            room_match || host_match
        });
    }
    value
}

fn show_hosts(api: &str, token: &str, j: bool, target: &TargetArgs, detail: fn(&Value) -> String) -> i32 {
    match fetch(api, token, j, "/api/hosts") {
        Ok(v) => {
            let v = filter_hosts_json(v, target);
            emit_ok(j, &v, &report::hosts(&v, detail))
        }
        Err(code) => code,
    }
}

fn emit_err(json_mode: bool, code: i32, msg: &str) -> i32 {
    if json_mode {
        println!("{}", json!({ "ok": false, "error": msg, "exit_code": code }));
    } else {
        eprintln!("Hata: {msg}");
    }
    code
}

fn emit_ok(json_mode: bool, value: &Value, human: &str) -> i32 {
    if json_mode {
        println!("{value}");
    } else {
        println!("{human}");
    }
    EXIT_OK
}

fn count(v: &Value, key: &str) -> u64 {
    v[key].as_u64().unwrap_or(0)
}

fn send_action(
    api: &str,
    token: &str,
    json_mode: bool,
    action: &str,
    target: &TargetArgs,
    params: Value,
) -> i32 {
    let v = match post_action(api, token, json_mode, action, target, params) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let (dispatched, offline) = (count(&v, "dispatched"), count(&v, "offline"));
    let total = v["targets"].as_array().map_or(0, Vec::len);
    let msg = if action == "wake" {
        let missed = if offline > 0 {
            format!("; {offline} PC'ye gönderilemedi (MAC adresi bilinmiyor ya da ağ hatası)")
        } else {
            String::new()
        };
        format!("wake: {dispatched} PC'ye uyandırma paketi gönderildi{missed}.")
    } else {
        // Neither offline nor delivered: the PC did not take the command in time.
        let stuck = match (total as u64).saturating_sub(dispatched + offline) {
            0 => String::new(),
            n => format!(", {n} yanıt vermiyor"),
        };
        format!("{action}: {dispatched} PC'ye iletildi ({offline} çevrimdışı{stuck}).")
    };
    let _ = emit_ok(json_mode, &v, &msg);
    exit_code_for_share(dispatched as usize, total)
}

/// Exit code when `done` of `total` PCs or files worked out.
fn exit_code_for_share(done: usize, total: usize) -> i32 {
    match done {
        _ if done >= total => EXIT_OK,
        0 => EXIT_ERR,
        _ => EXIT_PARTIAL,
    }
}

fn bench(api: &str, token: &str, j: bool, op: &str, target: &TargetArgs) -> i32 {
    match post_action(api, token, j, "bench", target, json!({ "op": op })) {
        Ok(v) => {
            let _ = emit_ok(j, &v, &report::bench(&v));
            exit_code_for_share(count(&v, "measured") as usize, v["targets"].as_array().map_or(0, Vec::len))
        }
        Err(code) => code,
    }
}

/// Splits `ids` into connected and missing PCs.
fn split_online(ids: &[Value], hosts: &Value) -> (Vec<Value>, Vec<Value>) {
    let online = |id: &Value| {
        hosts.as_array().is_some_and(|l| l.iter().any(|h| h["id"] == *id && h["online"] == true))
    };
    ids.iter().cloned().partition(online)
}

fn wake_and_wait(api: &str, token: &str, j: bool, target: &TargetArgs) -> i32 {
    let v = match post_action(api, token, j, "wake", target, json!({})) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let ids = v["targets"].as_array().cloned().unwrap_or_default();
    let sent = count(&v, "dispatched");
    // Nothing went out: only look who is on already.
    let deadline = Instant::now() + if sent == 0 { Duration::ZERO } else { WAKE_WAIT };
    if !j && sent > 0 {
        println!("{sent} PC'ye uyandırma paketi gönderildi, bağlanmaları bekleniyor…");
    }
    let (online, missing) = loop {
        let hosts = match fetch(api, token, j, "/api/hosts") {
            Ok(hosts) => hosts,
            Err(code) => return code,
        };
        let (online, missing) = split_online(&ids, &hosts);
        if missing.is_empty() || Instant::now() >= deadline {
            break (online, missing);
        }
        std::thread::sleep(Duration::from_secs(2));
    };
    let names: Vec<&str> = missing.iter().filter_map(Value::as_str).collect();
    let mut msg = format!("{}/{} bilgisayar bağlı.", online.len(), ids.len());
    if !names.is_empty() {
        msg.push_str(&format!(" Bağlanmayanlar: {}", names.join(", ")));
    }
    let code = exit_code_for_share(online.len(), ids.len());
    let out = json!({ "ok": missing.is_empty(), "targets": ids, "dispatched": sent, "online": online, "missing": missing });
    let _ = emit_ok(j, &out, &msg);
    code
}

/// Runs an action. `Err`: everything is printed already (a refusal, the outcome of an approval, a
/// preview) and this is the exit code.
fn post_action(
    api: &str,
    token: &str,
    json_mode: bool,
    action: &str,
    target: &TargetArgs,
    params: Value,
) -> Result<Value, i32> {
    if let Err(msg) = target.validate() {
        return Err(emit_err(json_mode, EXIT_USAGE, msg));
    }
    let body = json!({
        "action": action,
        "targets": target.to_selector_json(),
        "dry_run": target.dry_run,
        "params": params,
    });
    match http::request_json(api, "POST", "/api/actions", token, "elabctl", Some(&body)) {
        Ok(resp) if resp.status == 202 => {
            let v = resp.json().unwrap_or(Value::Null);
            let Some(id) = v.get("approval_id").and_then(Value::as_str) else {
                return Err(emit_err(json_mode, EXIT_ERR, "eksik onay kimliği"));
            };
            Err(match http::poll_approval(api, token, "elabctl", id) {
                Ok(true) => emit_ok(json_mode, &json!({"ok": true, "approved": true, "approval_id": id}), "Öğretmen onayı verildi."),
                Ok(false) => emit_err(json_mode, EXIT_DENIED, "Öğretmen onayı reddedildi veya 60 sn zaman aşımına uğradı."),
                Err(e) => emit_err(json_mode, EXIT_ERR, &e),
            })
        }
        Ok(resp) if (200..300).contains(&resp.status) => {
            let v = resp.json().map_err(|e| emit_err(json_mode, EXIT_ERR, &e))?;
            if target.dry_run {
                let ids: Vec<&str> = v["targets"].as_array().into_iter().flatten().filter_map(Value::as_str).collect();
                let msg = format!("[dry-run] {action}: {} PC — {}", ids.len(), ids.join(", "));
                return Err(emit_ok(json_mode, &v, &msg));
            }
            Ok(v)
        }
        Ok(resp) => Err(http_err(json_mode, &resp)),
        Err(e) => Err(emit_err(json_mode, EXIT_ERR, &e)),
    }
}

fn put_sites(api: &str, token: &str, j: bool, domains: Vec<String>, done: &str) -> i32 {
    match http::request_json(api, "PUT", "/api/sites", token, "elabctl", Some(&json!({ "domains": domains }))) {
        Ok(r) if r.status == 200 => {
            let v = r.json().unwrap_or(Value::Null);
            let mut msg = format!("{done} Site engeli açık PC'ler: {} gönderildi", count(&v, "dispatched"));
            if count(&v, "offline") > 0 {
                msg.push_str(&format!(", {} çevrimdışı (bağlanınca alacak)", count(&v, "offline")));
            }
            if count(&v, "failed") > 0 {
                msg.push_str(&format!(", {} PC'ye GÖNDERİLEMEDİ", count(&v, "failed")));
            }
            emit_ok(j, &v, &format!("{msg}."))
        }
        Ok(r) => http_err(j, &r),
        Err(e) => emit_err(j, EXIT_ERR, &e),
    }
}

/// Reads `["a.com"]` or `{"domains": ["a.com"]}`; both shapes are accepted so an exported
/// backup can be re-imported unchanged. Bounded to `MAX_SITES_FILE_BYTES` / `MAX_SITE_LIST_LEN`.
fn read_sites_file(path: &str) -> Result<Vec<String>, String> {
    use std::io::Read as _;
    let file = std::fs::File::open(path).map_err(|e| format!("{path} okunamadı: {e}"))?;
    let mut raw = String::new();
    file.take(MAX_SITES_FILE_BYTES + 1)
        .read_to_string(&mut raw)
        .map_err(|e| format!("{path} okunamadı: {e}"))?;
    if raw.len() as u64 > MAX_SITES_FILE_BYTES {
        return Err(format!("{path} 1 MB sınırını aşıyor"));
    }
    let v: Value = serde_json::from_str(&raw).map_err(|e| format!("geçersiz JSON: {e}"))?;
    let list = if v.is_array() {
        v
    } else {
        v.get("domains").cloned().ok_or_else(|| "JSON içinde 'domains' dizisi yok".to_owned())?
    };
    let domains = serde_json::from_value::<Vec<String>>(list)
        .map_err(|e| format!("site listesi geçersiz: {e}"))?;
    if domains.len() > MAX_SITE_LIST_LEN {
        return Err(format!("site listesi en fazla {MAX_SITE_LIST_LEN} kayıt olabilir"));
    }
    Ok(domains)
}

fn import_sites(api: &str, token: &str, j: bool, file: &str) -> i32 {
    match read_sites_file(file) {
        Ok(domains) => put_sites(api, token, j, domains, "Site listesi dosyadan yüklendi."),
        Err(e) => emit_err(j, EXIT_USAGE, &e),
    }
}

fn export_sites(api: &str, token: &str, j: bool, file: &str) -> i32 {
    let v = match fetch(api, token, j, "/api/sites") {
        Ok(v) => v,
        Err(code) => return code,
    };
    // An unusable reply must not replace an earlier backup.
    if !v["domains"].is_array() {
        return emit_err(j, EXIT_ERR, &format!("sunucudaki site listesi okunamadı; {file} değiştirilmedi"));
    }
    match std::fs::write(file, format!("{v:#}\n")) {
        Ok(()) => emit_ok(j, &v, &format!("Site listesi {file} dosyasına yazıldı.")),
        Err(e) => emit_err(j, EXIT_ERR, &format!("{file} yazılamadı: {e}")),
    }
}

fn update_sites(api: &str, token: &str, j: bool, domains: Vec<String>, is_add: bool) -> i32 {
    let mut current: Vec<String> = match http::request_json(api, "GET", "/api/sites", token, "elabctl", None) {
        // An unreadable reply must fail: an empty default would make the PUT below wipe the list.
        Ok(r) if r.status == 200 => match r
            .json()
            .ok()
            .and_then(|v| serde_json::from_value(v["domains"].clone()).ok())
        {
            Some(list) => list,
            None => return emit_err(j, EXIT_ERR, "sunucudaki site listesi okunamadı; değişiklik yapılmadı"),
        },
        Ok(r) => return http_err(j, &r),
        Err(e) => return emit_err(j, EXIT_ERR, &e),
    };
    if is_add {
        current.extend(domains);
    } else {
        let normalized: Vec<String> = domains
            .iter()
            .map(|x| {
                elab_proto::validate::validate_domain(x)
                    .unwrap_or_else(|_| x.trim().trim_end_matches('.').to_ascii_lowercase())
            })
            .collect();
        current.retain(|d| !normalized.iter().any(|x| x.eq_ignore_ascii_case(d)));
    }
    put_sites(api, token, j, current, "Site listesi güncellendi.")
}

/// Validates a Windows drive token (`D:`) before it reaches the server.
fn normalize_volume_arg(raw: &str) -> Result<String, &'static str> {
    let t = raw.trim().to_ascii_uppercase();
    let b = t.as_bytes();
    if b.len() == 2 && b[0].is_ascii_uppercase() && b[1] == b':' {
        Ok(t)
    } else {
        Err("birim adı X: biçiminde olmalı (ör. D:)")
    }
}

/// Absolute Windows path with no traversal (OWASP A03: the server repeats these checks).
fn validate_abs_path(raw: &str) -> Result<(), &'static str> {
    let p = raw.trim();
    let b = p.as_bytes();
    if p.is_empty() || p.len() > 260 || p.chars().any(|c| c.is_control() || c == '"') {
        return Err("geçersiz yol");
    }
    if p.contains("..") {
        return Err("yolda '..' kullanılamaz");
    }
    if b.len() < 3 || !b[0].is_ascii_alphabetic() || b[1] != b':' || (b[2] != b'\\' && b[2] != b'/') {
        return Err("yol tam sürücü yolu olmalı (ör. C:\\Veri)");
    }
    Ok(())
}

fn validate_reg_key(raw: &str) -> Result<(), &'static str> {
    let k = raw.trim().to_ascii_uppercase();
    let ok = ["HKLM", "HKCU", "HKCR", "HKU", "HKCC"]
        .iter()
        .any(|h| k.starts_with(h) && k.as_bytes().get(h.len()) == Some(&b'\\'));
    if ok { Ok(()) } else { Err("kayıt anahtarı HKLM\\… veya HKCU\\… biçiminde olmalı") }
}

fn validate_command_only(cli: &Cli) -> Result<(), &'static str> {
    match &cli.cmd {
        Command::Lock { target, .. }
        | Command::Unlock { target }
        | Command::Message { target, .. }
        | Command::Power { target, .. }
        | Command::Wake { target, .. }
        | Command::Bench { target, .. }
        | Command::Folder { op: FolderCmd::Status { target } | FolderCmd::Clear { target } }
        | Command::Show { op: ShowCmd::Start { target, .. } }
        | Command::Usb { op: UsbCmd::Block { target } | UsbCmd::Unblock { target } | UsbCmd::Status { target } }
        | Command::Internet { op: InternetCmd::Off { target } | InternetCmd::On { target } | InternetCmd::Status { target } }
        | Command::Sites { op: SitesCmd::On { target } | SitesCmd::Off { target } | SitesCmd::Status { target } | SitesCmd::Check { target } }
        | Command::Files { op: FilesCmd::Send { target, .. } }
        | Command::Update { op: UpdateCmd::Clients { target, .. } } => target.validate(),
        Command::Files { op: FilesCmd::Collect { name_by, target, .. } } => {
            parse_name_by(name_by)?;
            target.validate()
        }
        Command::Files { op: FilesCmd::CollectStatus { job_id } } => {
            if job_id.is_empty()
                || job_id.len() > 64
                || !job_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
            {
                Err("geçersiz iş kimliği")
            } else {
                Ok(())
            }
        }
        Command::Freeze { op } => match op {
            FreezeCmd::Setup { dondur, acik, folder_size, target } => {
                parse_folder_size_mb(folder_size)?;
                let mut frozen: Vec<String> = Vec::with_capacity(dondur.len());
                for v in dondur {
                    frozen.push(normalize_volume_arg(v)?);
                }
                for v in acik {
                    let vol = normalize_volume_arg(v)?;
                    if vol == "C:" {
                        return Err("C: koruması --acik ile kaldırılamaz; 'freeze off' kullanın");
                    }
                    if frozen.contains(&vol) {
                        return Err("aynı birim hem --dondur hem --acik olamaz");
                    }
                }
                target.validate()
            }
            FreezeCmd::On { target, .. }
            | FreezeCmd::Off { target, .. }
            | FreezeCmd::Status { target }
            | FreezeCmd::Teardown { target } => target.validate(),
            FreezeCmd::Volumes { dondur, acik, target } => {
                if dondur.is_empty() && acik.is_empty() {
                    return Err("en az bir birim verin: --dondur ve/veya --acik");
                }
                let mut frozen: Vec<String> = Vec::with_capacity(dondur.len());
                for v in dondur {
                    frozen.push(normalize_volume_arg(v)?);
                }
                for v in acik {
                    let vol = normalize_volume_arg(v)?;
                    if vol == "C:" {
                        return Err("C: koruması --acik ile kaldırılamaz; 'freeze off' kullanın");
                    }
                    if frozen.contains(&vol) {
                        return Err("aynı birim hem --dondur hem --acik olamaz");
                    }
                }
                target.validate()
            }
            FreezeCmd::Commit { path, reg, target } => {
                if path.is_none() && reg.is_none() {
                    return Err("--path veya --reg verin");
                }
                if let Some(p) = path {
                    validate_abs_path(p)?;
                }
                if let Some(r) = reg {
                    validate_reg_key(r)?;
                }
                target.validate()
            }
            FreezeCmd::Exclude { add, remove, path, target } => {
                if !*add && !*remove {
                    return Err("--add veya --remove verin");
                }
                validate_abs_path(path)?;
                target.validate()
            }
        },
        _ => Ok(()),
    }
}

fn main() {
    let cli = Cli::parse();
    let code = run(cli);
    std::process::exit(code);
}

fn run(cli: Cli) -> i32 {
    if let Command::Mcp = cli.cmd {
        return mcp::run_stdio_loop(&cli.api, cli.token.as_deref());
    }

    if let Err(msg) = validate_command_only(&cli) {
        return emit_err(cli.json, EXIT_USAGE, msg);
    }

    let env_tok = std::env::var("LAB_TOKEN").ok();
    let token = resolve_token(cli.token.as_deref(), env_tok.as_deref())
        .or_else(|| http::read_programdata_token("admin.token"))
        .unwrap_or_default();

    let api = &cli.api;
    let j = cli.json;

    match cli.cmd {
        Command::Mcp => unreachable!(),
        Command::Info => show(api, &token, j, "/api/info", report::info),
        Command::Hosts { room } => {
            let target = TargetArgs { all: room.is_none(), room, ..Default::default() };
            show_hosts(api, &token, j, &target, report::general)
        }
        Command::Alerts => show(api, &token, j, "/api/alerts", report::alerts),
        Command::Enroll { state } => {
            let method = match state.to_ascii_lowercase().as_str() {
                "on" | "open" => "POST",
                "off" | "close" => "DELETE",
                "status" => "GET",
                _ => return emit_err(j, EXIT_USAGE, "enroll için on | off | status verin."),
            };
            match http::request_json(api, method, "/api/enroll", &token, "elabctl", None) {
                // Closing answers without a body.
                Ok(r) if r.status == 204 => {
                    let v = json!({ "open": false });
                    emit_ok(j, &v, &report::enroll(&v))
                }
                Ok(r) if r.status == 200 => match r.json() {
                    Ok(v) => emit_ok(j, &v, &report::enroll(&v)),
                    Err(e) => emit_err(j, EXIT_ERR, &e),
                },
                Ok(r) => http_err(j, &r),
                Err(e) => emit_err(j, EXIT_ERR, &e),
            }
        }
        Command::Lock { text, target } => send_action(api, &token, j, "lock", &target, json!({ "text": text })),
        Command::Unlock { target } => send_action(api, &token, j, "unlock", &target, json!({})),
        Command::Message { text, timeout, target } => {
            send_action(api, &token, j, "message", &target, json!({ "text": text, "timeout": timeout }))
        }
        Command::Power { op, target } => {
            let act = match op {
                PowerOp::Shutdown => "shutdown",
                PowerOp::Reboot => "reboot",
            };
            send_action(api, &token, j, act, &target, json!({}))
        }
        Command::Wake { wait: true, target } => wake_and_wait(api, &token, j, &target),
        Command::Wake { wait: false, target } => send_action(api, &token, j, "wake", &target, json!({})),
        Command::Bench { op, target } => {
            let name = match op {
                BenchOp::Lock => "lock",
                BenchOp::Thumb => "thumb",
                BenchOp::Screenshot => "screenshot",
            };
            bench(api, &token, j, name, &target)
        }
        Command::Freeze { op } => match op {
            FreezeCmd::Setup { dondur, acik, folder_size, target } => {
                let mb = parse_folder_size_mb(&folder_size).unwrap_or(1024);
                send_action(
                    api,
                    &token,
                    j,
                    "freeze_setup",
                    &target,
                    json!({ "dondur": dondur, "acik": acik, "folder_size_mb": mb }),
                )
            }
            FreezeCmd::On { reboot, target } => send_action(api, &token, j, "freeze_on", &target, json!({ "reboot": reboot })),
            FreezeCmd::Off { reboot, target } => send_action(api, &token, j, "freeze_off", &target, json!({ "reboot": reboot })),
            FreezeCmd::Volumes { dondur, acik, target } => send_action(
                api,
                &token,
                j,
                "freeze_volumes",
                &target,
                json!({ "dondur": dondur, "acik": acik }),
            ),
            FreezeCmd::Commit { path, reg, target } => send_action(
                api,
                &token,
                j,
                "freeze_commit",
                &target,
                json!({ "path": path, "reg_key": reg }),
            ),
            FreezeCmd::Exclude { add, remove, path, target } => send_action(
                api,
                &token,
                j,
                "freeze_exclude",
                &target,
                json!({ "add": add && !remove, "path": path }),
            ),
            FreezeCmd::Teardown { target } => send_action(api, &token, j, "freeze_teardown", &target, json!({})),
            FreezeCmd::Status { target } => show_hosts(api, &token, j, &target, report::freeze),
        },
        Command::Folder { op } => match op {
            FolderCmd::Clear { target } => send_action(api, &token, j, "folder_clear", &target, json!({})),
            FolderCmd::Status { target } => show_hosts(api, &token, j, &target, report::folder),
        },
        Command::Show { op } => match op {
            ShowCmd::Start { target } => send_action(api, &token, j, "show_start", &target, json!({})),
            ShowCmd::Stop => send_action(
                api,
                &token,
                j,
                "show_stop",
                &TargetArgs { all: true, ..Default::default() },
                json!({}),
            ),
            ShowCmd::Status => show(api, &token, j, "/api/info", |v| {
                if v["broadcast_active"] == true { "Ekran yayını açık." } else { "Ekran yayını yok." }.into()
            }),
        },
        Command::Usb { op } => match op {
            UsbCmd::Block { target } => send_action(api, &token, j, "usb_block", &target, json!({})),
            UsbCmd::Unblock { target } => send_action(api, &token, j, "usb_unblock", &target, json!({})),
            UsbCmd::Status { target } => show_hosts(api, &token, j, &target, report::usb),
        },
        Command::Internet { op } => match op {
            InternetCmd::Off { target } => send_action(api, &token, j, "internet_off", &target, json!({})),
            InternetCmd::On { target } => send_action(api, &token, j, "internet_on", &target, json!({})),
            InternetCmd::Status { target } => show_hosts(api, &token, j, &target, report::internet),
        },
        Command::Sites { op } => match op {
            SitesCmd::List => show(api, &token, j, "/api/sites", report::site_list),
            SitesCmd::Add { domains } => update_sites(api, &token, j, domains, true),
            SitesCmd::Remove { domains } => update_sites(api, &token, j, domains, false),
            SitesCmd::On { target } => send_action(api, &token, j, "sites_on", &target, json!({})),
            SitesCmd::Off { target } => send_action(api, &token, j, "sites_off", &target, json!({})),
            SitesCmd::Check { target } => send_action(api, &token, j, "sites_check", &target, json!({})),
            SitesCmd::Import { file } => import_sites(api, &token, j, &file),
            SitesCmd::Export { file } => export_sites(api, &token, j, &file),
            SitesCmd::Status { target } => show_hosts(api, &token, j, &target, report::sites),
        },
        Command::EmergencyPassword { hotkey, password_env, password_stdin } => {
            let password = if password_stdin {
                let mut buf = String::new();
                let mut limited = std::io::BufReader::new(std::io::stdin().take(MAX_STDIN_PASSWORD_BYTES));
                match limited.read_line(&mut buf) {
                    Ok(0) => return emit_err(j, EXIT_USAGE, "parola stdin'den okunamadı"),
                    Ok(_) => buf.trim_end_matches(['\r', '\n']).to_owned(),
                    Err(e) => return emit_err(j, EXIT_ERR, &format!("stdin okunamadı: {e}")),
                }
            } else {
                match std::env::var(&password_env) {
                    Ok(v) => v,
                    Err(_) => {
                        return emit_err(
                            j,
                            EXIT_USAGE,
                            &format!("{password_env} ortam değişkeni tanımlı değil (--password-stdin kullanın)"),
                        );
                    }
                }
            };
            if password.is_empty() {
                return emit_err(j, EXIT_USAGE, "acil durum parolası boş olamaz");
            }
            let body = json!({ "password": password, "hotkey": hotkey });
            match http::request_json(api, "POST", "/api/settings/emergency", &token, "elabctl", Some(&body)) {
                Ok(r) if (200..300).contains(&r.status) => {
                    emit_ok(j, &r.json().unwrap_or(Value::Null), "Acil durum parolası ayarlandı.")
                }
                Ok(r) => http_err(j, &r),
                Err(e) => emit_err(j, EXIT_ERR, &e),
            }
        }
        Command::Files { op } => match op {
            FilesCmd::Send { to, paths, target } => {
                let abs_paths: Vec<String> = paths.iter().map(|p| abs_package_path(p)).collect();
                let body = json!({ "to": to, "paths": abs_paths, "targets": target.to_selector_json() });
                if target.dry_run {
                    return emit_ok(
                        j,
                        &json!({ "dry_run": true, "action": "files_send", "body": body }),
                        "Önizleme (dry-run): dosya gönderimi yapılmadı.",
                    );
                }
                match http::request_json(api, "POST", "/api/files/send", &token, "elabctl", Some(&body)) {
                    Ok(r) if r.status == 200 => {
                        let v = r.json().unwrap_or(Value::Null);
                        let (dispatched, total) =
                            (count(&v, "dispatched") as usize, v["targets"].as_array().map_or(0, Vec::len));
                        let errors = report::send_errors(&v);
                        let msg = format!(
                            "{}/{} dosya {dispatched}/{total} PC'ye gönderiliyor.{errors}",
                            count(&v, "sent_count"),
                            count(&v, "requested_count"),
                        );
                        let _ = emit_ok(j, &v, &msg);
                        match exit_code_for_share(dispatched, total) {
                            EXIT_OK if !errors.is_empty() => EXIT_PARTIAL,
                            code => code,
                        }
                    }
                    Ok(r) => http_err(j, &r),
                    Err(e) => emit_err(j, EXIT_ERR, &e),
                }
            }
            FilesCmd::Collect { from, pattern, name_by, out_dir, save_warning, lock_after, target } => {
                let norm_name_by = match parse_name_by(&name_by) {
                    Ok(v) => v,
                    Err(e) => return emit_err(j, EXIT_USAGE, e),
                };
                let out_abs = out_dir.as_deref().map(abs_package_path);
                let body = json!({
                    "from": from,
                    "pattern": pattern,
                    "name_by": norm_name_by,
                    "out_dir": out_abs,
                    "save_warning": save_warning,
                    "lock_after": lock_after,
                    "targets": target.to_selector_json()
                });
                if target.dry_run {
                    return emit_ok(
                        j,
                        &json!({ "dry_run": true, "action": "files_collect", "body": body }),
                        "Önizleme (dry-run): dosya toplama yapılmadı.",
                    );
                }
                match http::request_json(api, "POST", "/api/files/collect", &token, "elabctl", Some(&body)) {
                    Ok(r) if r.status == 200 => {
                        let v = r.json().unwrap_or(Value::Null);
                        let (dispatched, total) =
                            (count(&v, "dispatched") as usize, v["targets"].as_array().map_or(0, Vec::len));
                        let msg = format!(
                            "{dispatched}/{total} PC'den dosya toplanıyor (iş: {}, hedef dizin: {}).",
                            v["job_id"].as_str().unwrap_or("?"),
                            v["out_dir"].as_str().unwrap_or("?")
                        );
                        let _ = emit_ok(j, &v, &msg);
                        exit_code_for_share(dispatched, total)
                    }
                    Ok(r) => http_err(j, &r),
                    Err(e) => emit_err(j, EXIT_ERR, &e),
                }
            }
            FilesCmd::CollectStatus { job_id } => {
                if job_id.is_empty()
                    || job_id.len() > 64
                    || !job_id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
                {
                    return emit_err(j, EXIT_USAGE, "geçersiz iş kimliği");
                }
                let path = format!("/api/files/collect/{job_id}");
                match http::request_json(api, "GET", &path, &token, "elabctl", None) {
                    Ok(r) if r.status == 200 => {
                        let v = r.json().unwrap_or(Value::Null);
                        let (saved, failed) = (count(&v, "saved_count"), count(&v, "failed_count"));
                        let failures = report::failed_files(&v);
                        let _ =
                            emit_ok(j, &v, &format!("Toplama durumu: {saved} kaydedildi, {failed} hata.{failures}"));
                        exit_code_for_share(saved as usize, (saved + failed) as usize)
                    }
                    Ok(r) => http_err(j, &r),
                    Err(e) => emit_err(j, EXIT_ERR, &e),
                }
            }
            FilesCmd::Jobs => match fetch(api, &token, j, "/api/audit") {
                Ok(log) => {
                    let jobs = report::file_jobs(log);
                    emit_ok(j, &jobs, &report::audit(&jobs))
                }
                Err(code) => code,
            },
        },
        Command::Update { op } => {
            let (method, path, body, done) = match op {
                UpdateCmd::Status => return show(api, &token, j, "/api/update", report::update_status),
                UpdateCmd::Check => ("POST", "/api/update/check", None, "GitHub yoklandı."),
                UpdateCmd::Restart => ("POST", "/api/update/restart", None, "ELab yeni sürümle yeniden başlatılıyor."),
                UpdateCmd::Channel { channel } => (
                    "PUT",
                    "/api/update/channel",
                    Some(json!({ "channel": channel })),
                    "Güncelleme kanalı değiştirildi.",
                ),
                UpdateCmd::Clients { no_wake, target } => (
                    "POST",
                    "/api/update/clients",
                    Some(json!({
                        "targets": target.to_selector_json(),
                        "wake": !no_wake,
                        "dry_run": target.dry_run,
                    })),
                    if target.dry_run {
                        "Önizleme (dry-run): güncelleme başlatılmadı."
                    } else {
                        "İstemci güncellemesi başlatıldı."
                    },
                ),
                UpdateCmd::Cancel => ("DELETE", "/api/update/clients", None, "Güncelleme işi iptal edildi."),
            };
            match http::request_json(api, method, path, &token, "elabctl", body.as_ref()) {
                Ok(r) if (200..300).contains(&r.status) => {
                    let v = r.json().unwrap_or(Value::Null);
                    // The updater can refuse inside a successful reply.
                    if v["ok"] == false {
                        return emit_err(j, EXIT_ERR, v["message"].as_str().unwrap_or("güncelleyici isteği reddetti"));
                    }
                    emit_ok(j, &v, done)
                }
                Ok(r) => http_err(j, &r),
                Err(e) => emit_err(j, EXIT_ERR, &e),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_rejects_empty_target_with_exit_code_2() {
        let cli = Cli::try_parse_from(["elabctl", "lock"]).unwrap();
        assert_eq!(run(cli), EXIT_USAGE);

        let cli_ok = Cli::try_parse_from(["elabctl", "lock", "--all", "--dry-run", "--json"]).unwrap();
        assert!(validate_command_only(&cli_ok).is_ok());
    }

    #[test]
    fn folder_size_subcommand_is_not_exposed_and_setup_accepts_folder_size() {
        assert!(Cli::try_parse_from(["elabctl", "folder", "size", "2GB"]).is_err());
        let parsed = Cli::try_parse_from([
            "elabctl", "freeze", "setup", "--all", "--dondur", "D:", "--folder-size", "2GB", "--dry-run",
        ])
        .unwrap();
        assert!(validate_command_only(&parsed).is_ok());
        assert_eq!(parse_folder_size_mb("2GB"), Ok(2048));
        assert!(parse_folder_size_mb("100MB").is_err());
    }

    #[test]
    fn freeze_volumes_rejects_c_drive_and_duplicate_targets() {
        let cli = Cli::try_parse_from(["elabctl", "freeze", "volumes", "--all", "--acik", "C:"]).unwrap();
        assert_eq!(validate_command_only(&cli), Err("C: koruması --acik ile kaldırılamaz; 'freeze off' kullanın"));
        let dup = Cli::try_parse_from(["elabctl", "freeze", "volumes", "--all", "--dondur", "D:", "--acik", "D:"]).unwrap();
        assert!(validate_command_only(&dup).is_err());
        let ok = Cli::try_parse_from(["elabctl", "freeze", "volumes", "--all", "--dondur", "d:,E:"]).unwrap();
        assert!(validate_command_only(&ok).is_ok());
        let empty = Cli::try_parse_from(["elabctl", "freeze", "volumes", "--all"]).unwrap();
        assert!(validate_command_only(&empty).is_err());
    }

    #[test]
    fn freeze_exclude_and_commit_require_targets_and_validate_paths() {
        let noop = Cli::try_parse_from(["elabctl", "freeze", "exclude", "--all", "--path", "C:\\Veri"]).unwrap();
        assert!(validate_command_only(&noop).is_err());
        let bad = Cli::try_parse_from(["elabctl", "freeze", "exclude", "--all", "--add", "--path", "C:\\..\\Windows"]).unwrap();
        assert!(validate_command_only(&bad).is_err());
        let ok = Cli::try_parse_from(["elabctl", "freeze", "exclude", "--all", "--remove", "--path", "C:\\Veri"]).unwrap();
        assert!(validate_command_only(&ok).is_ok());
        let none = Cli::try_parse_from(["elabctl", "freeze", "commit", "--all"]).unwrap();
        assert!(validate_command_only(&none).is_err());
        let reg_ok = Cli::try_parse_from(["elabctl", "freeze", "commit", "--all", "--reg", "HKLM\\SOFTWARE\\Okul"]).unwrap();
        assert!(validate_command_only(&reg_ok).is_ok());
        let reg_bad = Cli::try_parse_from(["elabctl", "freeze", "commit", "--all", "--reg", "SOFTWARE\\Okul"]).unwrap();
        assert!(validate_command_only(&reg_bad).is_err());
    }

    #[test]
    fn emergency_password_takes_no_password_flag() {
        // A02: the password must never be a command-line argument.
        assert!(Cli::try_parse_from(["elabctl", "emergency-password", "--password", "x"]).is_err());
        let ok = Cli::try_parse_from(["elabctl", "emergency-password", "--password-stdin"]).unwrap();
        assert!(validate_command_only(&ok).is_ok());
    }

    #[test]
    fn sites_import_export_parse_and_site_shapes_are_accepted() {
        assert!(Cli::try_parse_from(["elabctl", "sites", "import", "siteler.json"]).is_ok());
        assert!(Cli::try_parse_from(["elabctl", "sites", "export", "siteler.json"]).is_ok());
        let tmp = std::env::temp_dir().join("elabctl-sites-test.json");
        std::fs::write(&tmp, "{\"domains\": [\"ornek.com\"]}").unwrap();
        assert_eq!(read_sites_file(&tmp.to_string_lossy()), Ok(vec!["ornek.com".to_owned()]));
        std::fs::write(&tmp, "[\"a.com\",\"b.com\"]").unwrap();
        assert_eq!(read_sites_file(&tmp.to_string_lossy()).map(|v| v.len()), Ok(2));
        std::fs::write(&tmp, "{\"x\": 1}").unwrap();
        assert!(read_sites_file(&tmp.to_string_lossy()).is_err());
        let _ = std::fs::remove_file(&tmp);
    }

    #[test]
    fn token_resolution_respects_flag_over_env() {
        assert_eq!(resolve_token(Some("cli-tok"), Some("env-tok")).as_deref(), Some("cli-tok"));
        assert_eq!(resolve_token(None, Some("env-tok")).as_deref(), Some("env-tok"));
        assert_eq!(resolve_token(None, None), None);
    }

    #[test]
    fn partial_results_are_not_reported_as_success() {
        assert_eq!(exit_code_for_share(3, 3), EXIT_OK);
        assert_eq!(exit_code_for_share(1, 3), EXIT_PARTIAL);
        assert_eq!(exit_code_for_share(0, 3), EXIT_ERR);
        assert_eq!(exit_code_for_share(0, 0), EXIT_OK, "nothing failed");

        let hosts = json!([{ "id": "PC-01", "online": true }, { "id": "PC-02", "online": false }]);
        let (online, missing) = split_online(&[json!("PC-01"), json!("PC-02"), json!("PC-03")], &hosts);
        assert_eq!((online, missing), (vec![json!("PC-01")], vec![json!("PC-02"), json!("PC-03")]));
        assert!(Cli::try_parse_from(["elabctl", "show", "start", "--all", "--low-bandwidth"]).is_err());
    }

    #[test]
    fn filter_hosts_json_honors_room_host_alias_and_all() {
        let hosts = json!([
            { "id": "PC-01", "hostname": "LAB1-01", "alias": "OnSira", "room": "BT Lab 1" },
            { "id": "PC-02", "hostname": "LAB1-02", "alias": "", "room": "BT Lab 1" },
            { "id": "PC-03", "hostname": "LAB2-01", "alias": "", "room": "BT Lab 2" }
        ]);
        let all = filter_hosts_json(hosts.clone(), &TargetArgs { all: true, ..Default::default() });
        assert_eq!(all.as_array().unwrap().len(), 3);

        let by_room = filter_hosts_json(
            hosts.clone(),
            &TargetArgs { room: Some("bt lab 2".into()), ..Default::default() },
        );
        assert_eq!(by_room.as_array().unwrap().len(), 1);
        assert_eq!(by_room[0]["id"], "PC-03");

        let by_alias = filter_hosts_json(
            hosts,
            &TargetArgs { host: vec!["onsira".into(), "LAB1-02".into()], ..Default::default() },
        );
        assert_eq!(by_alias.as_array().unwrap().len(), 2);
    }

    #[test]
    fn collect_name_by_and_job_id_are_validated() {
        assert_eq!(parse_name_by("klasor"), Ok("klasor"));
        assert_eq!(parse_name_by("PC"), Ok("pc"));
        assert!(parse_name_by("gecersiz").is_err());

        let bad_collect = Cli::try_parse_from([
            "elabctl", "files", "collect", "--from", "Masaüstü", "--name-by", "yanlis", "--all",
        ])
        .unwrap();
        assert!(validate_command_only(&bad_collect).is_err());

        let empty_job = Cli::try_parse_from(["elabctl", "files", "collect-status", ""]).unwrap();
        assert!(validate_command_only(&empty_job).is_err());
    }
}
