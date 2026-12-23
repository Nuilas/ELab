// SPDX-License-Identifier: GPL-3.0-or-later
//! Win32 side of `elab-updater.exe`: the `ELabGuncelleyici` SYSTEM service (SCM dispatcher,
//! GitHub worker, named pipe) and WinHTTP. `unsafe` is limited to FFI calls.

#![allow(unsafe_code)]

use std::io::{Read, Write};
use std::os::windows::io::{FromRawHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock};
use std::time::{Duration, Instant};

use elab_update::github::{
    Channel, MAX_RELEASES_JSON_BYTES, RELEASES_API_URL, parse_releases, select_release,
};
use elab_update::ipc::{
    MAX_LINE_BYTES, PIPE_CLIENT_ACCESS, PIPE_NAME, SERVICE_NAME, UpdaterRequest, UpdaterResponse, UpdaterState,
    UpdaterStatus,
};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, ERROR_PIPE_CONNECTED, HANDLE, HLOCAL,
    INVALID_HANDLE_VALUE, LocalFree,
};
use windows::Win32::Networking::WinHttp::{
    INTERNET_DEFAULT_HTTPS_PORT, WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_FLAG_SECURE,
    WINHTTP_OPTION_REDIRECT_POLICY, WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP,
    WINHTTP_QUERY_CONTENT_LENGTH, WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows::Win32::Storage::FileSystem::{FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
    PIPE_TYPE_BYTE, PIPE_WAIT, PeekNamedPipe,
};
use windows::Win32::System::Services::{
    RegisterServiceCtrlHandlerExW, SERVICE_ACCEPT_SHUTDOWN, SERVICE_ACCEPT_STOP,
    SERVICE_CONTROL_SHUTDOWN, SERVICE_CONTROL_STOP, SERVICE_RUNNING, SERVICE_START_PENDING,
    SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED,
    SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus, StartServiceCtrlDispatcherW,
};
use windows::Win32::System::Threading::{OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject};
use windows::core::{PCWSTR, PWSTR, w};

use crate::core::{
    CHECK_INTERVAL_SECS, FIRST_CHECK_DELAY_SECS, LastInstall, MIN_MANUAL_CHECK_GAP_SECS, Plan,
    Settings, ensure_staging_dir, max_download_bytes, plan_after_poll, prune_staging,
    runner_path, staged_package_path, staged_setup_path, state_after_failed_check, verified_staged_package,
    verify_server_package, write_atomic,
};

const RUNNING: &str = env!("CARGO_PKG_VERSION");
/// `CREATE_NO_WINDOW | DETACHED_PROCESS`-style flags for helper processes (no console flash).
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
/// SYSTEM and Administrators: full; interactive users (the teacher): read/write only, so they
/// can send the fixed commands but never create pipe instances or change the DACL. `GW` would
/// include `FILE_CREATE_PIPE_INSTANCE`, hence the explicit mask.
fn pipe_sddl() -> String {
    format!("D:(A;;GA;;;SY)(A;;GA;;;BA)(A;;{PIPE_CLIENT_ACCESS:#x};;;IU)")
}
/// A connected client must send its line, and later pick up the answer, within this time;
/// otherwise four idle connections would occupy every pipe instance (OWASP A04).
const PIPE_CLIENT_TIMEOUT: Duration = Duration::from_secs(5);
const PIPE_POLL: Duration = Duration::from_millis(20);

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn now_unix() -> i64 {
    chrono::Utc::now().timestamp()
}

fn install_dir() -> Result<PathBuf, String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    exe.parent().map(Path::to_path_buf).ok_or_else(|| "kurulum klasörü bulunamadı".into())
}

// ---------------------------------------------------------------------------------------
// WinHTTP
// ---------------------------------------------------------------------------------------

struct Hinternet(*mut core::ffi::c_void);

impl Drop for Hinternet {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                let _ = WinHttpCloseHandle(self.0);
            }
        }
    }
}

fn last_os_error(what: &str) -> String {
    format!("{what}: {}", std::io::Error::last_os_error())
}

/// HTTPS GET to GitHub only (`api.github.com` for the release list, `github.com` for assets,
/// whose CDN redirect WinHTTP follows; https→http redirects are refused). The body is never
/// trusted: packages are verified with the release key afterwards.
pub fn https_get(url: &str, accept: &str, max: usize, mut progress: impl FnMut(u64, Option<u64>)) -> Result<Vec<u8>, String> {
    let rest = url.strip_prefix("https://").ok_or("yalnız https adreslerine izin verilir")?;
    let (host, path) = rest.split_once('/').map(|(h, p)| (h, format!("/{p}"))).ok_or("geçersiz adres")?;
    if !matches!(host, "api.github.com" | "github.com") {
        return Err(format!("izin verilmeyen sunucu: {host}"));
    }
    let agent = wide(&format!("ELab-Updater/{RUNNING}"));
    let host_w = wide(host);
    let path_w = wide(&path);
    let headers: Vec<u16> = format!("Accept: {accept}\r\nX-GitHub-Api-Version: 2022-11-28\r\n").encode_utf16().collect();
    unsafe {
        let session = Hinternet(WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        ));
        if session.0.is_null() {
            return Err(last_os_error("WinHttpOpen"));
        }
        let _ = WinHttpSetTimeouts(session.0, 15_000, 15_000, 30_000, 60_000);
        let policy = WINHTTP_OPTION_REDIRECT_POLICY_DISALLOW_HTTPS_TO_HTTP.to_ne_bytes();
        let _ = WinHttpSetOption(Some(session.0), WINHTTP_OPTION_REDIRECT_POLICY, Some(&policy));
        let connect = Hinternet(WinHttpConnect(session.0, PCWSTR(host_w.as_ptr()), INTERNET_DEFAULT_HTTPS_PORT, 0));
        if connect.0.is_null() {
            return Err(last_os_error("WinHttpConnect"));
        }
        let req = Hinternet(WinHttpOpenRequest(
            connect.0,
            w!("GET"),
            PCWSTR(path_w.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        ));
        if req.0.is_null() {
            return Err(last_os_error("WinHttpOpenRequest"));
        }
        WinHttpSendRequest(req.0, Some(&headers), None, 0, 0, 0).map_err(|e| format!("GitHub'a bağlanılamadı: {e}"))?;
        WinHttpReceiveResponse(req.0, std::ptr::null_mut()).map_err(|e| format!("GitHub yanıt vermedi: {e}"))?;
        let mut code: u32 = 0;
        let mut len = 4u32;
        WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut code).cast()),
            &mut len,
            std::ptr::null_mut(),
        )
        .map_err(|e| format!("HTTP durumu okunamadı: {e}"))?;
        if code != 200 {
            return Err(match code {
                403 | 429 => format!("GitHub isteği sınırladı (HTTP {code}); daha sonra yeniden denenecek"),
                _ => format!("GitHub HTTP {code} döndü"),
            });
        }
        let mut total: u32 = 0;
        let mut len = 4u32;
        let content_len = WinHttpQueryHeaders(
            req.0,
            WINHTTP_QUERY_CONTENT_LENGTH | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some((&raw mut total).cast()),
            &mut len,
            std::ptr::null_mut(),
        )
        .ok()
        .map(|()| u64::from(total));
        if content_len.is_some_and(|n| n > max as u64) {
            return Err("indirilecek dosya izin verilen boyuttan büyük".into());
        }
        let mut out = Vec::with_capacity(content_len.map_or(64 * 1024, |n| n as usize));
        let mut buf = vec![0u8; 64 * 1024];
        loop {
            let mut n = 0u32;
            WinHttpReadData(req.0, buf.as_mut_ptr().cast(), buf.len() as u32, &mut n).map_err(|e| format!("indirme kesildi: {e}"))?;
            if n == 0 {
                break;
            }
            if out.len() + n as usize > max {
                return Err("indirilen veri izin verilen boyutu aştı".into());
            }
            out.extend_from_slice(&buf[..n as usize]);
            progress(out.len() as u64, content_len);
        }
        if content_len.is_some_and(|n| n != out.len() as u64) {
            return Err("indirme eksik kaldı".into());
        }
        Ok(out)
    }
}

// ---------------------------------------------------------------------------------------
// Service state + worker
// ---------------------------------------------------------------------------------------

struct Inner {
    status: UpdaterStatus,
    check_requested: bool,
    stop: bool,
}

struct Shared {
    dir: PathBuf,
    inner: Mutex<Inner>,
    wake: Condvar,
}

impl Shared {
    fn lock(&self) -> std::sync::MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn snapshot(&self) -> UpdaterStatus {
        self.lock().status.clone()
    }

    fn set(&self, f: impl FnOnce(&mut UpdaterStatus)) {
        f(&mut self.lock().status);
    }
}

/// A verified package already downloaded before a restart becomes `Ready` without network.
fn find_staged_ready(dir: &Path, channel: Channel) -> Option<String> {
    let rd = std::fs::read_dir(crate::core::staging_dir(dir)).ok()?;
    let mut best: Option<semver_like::V> = None;
    for e in rd.flatten() {
        let name = e.file_name().to_string_lossy().into_owned();
        let Some(ver) = name.strip_prefix("ELab-").and_then(|n| n.strip_suffix(".epkg")) else { continue };
        if channel == Channel::Stable && ver.contains('-') {
            continue;
        }
        if verified_staged_package(dir, RUNNING, ver).is_some() && best.as_ref().is_none_or(|b| b.newer(ver)) {
            best = Some(semver_like::V(ver.to_owned()));
        }
    }
    best.map(|b| b.0)
}

mod semver_like {
    pub struct V(pub String);
    impl V {
        /// `true` when `other` is newer than `self` (both already verified as newer than
        /// the running version, so a plain SemVer comparison through `is_older` suffices).
        pub fn newer(&self, other: &str) -> bool {
            elab_update::is_older(&self.0, other)
        }
    }
}

fn run_check(shared: &Shared) {
    if elab_update::embedded_release_pubkey().is_err() {
        shared.set(|s| {
            s.state = UpdaterState::Error;
            s.last_error = "bu derlemede sürüm anahtarı yok; otomatik güncelleme kapalı".into();
        });
        return;
    }
    // Atomically check we are not `Installing` before transitioning to `Checking` so a periodic
    // poll or manual Check can never clobber an active install or prune `ELab-Setup-*.exe`.
    let channel = {
        let mut g = shared.lock();
        if g.status.state == UpdaterState::Installing {
            return;
        }
        let ch = g.status.channel;
        g.status.state = UpdaterState::Checking;
        g.status.last_error.clear();
        ch
    };
    let result = (|| -> Result<(), String> {
        let json = https_get(RELEASES_API_URL, "application/vnd.github+json", MAX_RELEASES_JSON_BYTES, |_, _| {})?;
        let releases = parse_releases(&json)?;
        let choice = select_release(&releases, channel, RUNNING);
        match plan_after_poll(choice, |v| verified_staged_package(&shared.dir, RUNNING, v).is_some()) {
            Plan::UpToDate => {
                let mut g = shared.lock();
                if g.status.state == UpdaterState::Installing || g.status.channel != channel {
                    return Ok(());
                }
                prune_staging(&shared.dir, None);
                g.status.state = UpdaterState::Idle;
                g.status.available = None;
                g.status.ready_version = None;
            }
            Plan::AlreadyStaged(c) => {
                let mut g = shared.lock();
                if g.status.state == UpdaterState::Installing || g.status.channel != channel {
                    return Ok(());
                }
                prune_staging(&shared.dir, Some(&c.version));
                g.status.state = UpdaterState::Ready;
                g.status.ready_version = Some(c.version.clone());
                g.status.available = Some(c);
            }
            Plan::Download(c) => {
                {
                    let mut g = shared.lock();
                    if g.status.state == UpdaterState::Installing || g.status.channel != channel {
                        return Ok(());
                    }
                    ensure_staging_dir(&shared.dir)?;
                    prune_staging(&shared.dir, None);
                    g.status.state = UpdaterState::Downloading;
                    g.status.download_percent = 0;
                    g.status.ready_version = None;
                    g.status.available = Some(c.clone());
                }
                let expected = c.server_pkg_size;
                let bytes = https_get(&c.server_pkg_url, "application/octet-stream", max_download_bytes(), |got, total| {
                    let total = total.or((expected > 0).then_some(expected)).unwrap_or(0);
                    if let Some(pct) = got.saturating_mul(100).checked_div(total) {
                        let pct = pct.min(100) as u8;
                        shared.set(|s| {
                            if s.state == UpdaterState::Downloading && s.channel == channel {
                                s.download_percent = pct;
                            }
                        });
                    }
                })?;
                let (ver, _) = verify_server_package(RUNNING, &bytes)?;
                if ver != c.version {
                    return Err(format!("paket sürümü ({ver}) sürüm etiketiyle ({}) uyuşmuyor", c.version));
                }
                // Re-verify channel & state before staging so a mid-download SetChannel cannot
                // leave a Beta package marked Ready on Stable (or clobber an active Install).
                {
                    let g = shared.lock();
                    if g.status.state == UpdaterState::Installing || g.status.channel != channel {
                        return Ok(());
                    }
                }
                write_atomic(&staged_package_path(&shared.dir, &ver), &bytes)?;
                let mut g = shared.lock();
                if g.status.state != UpdaterState::Installing && g.status.channel == channel {
                    g.status.state = UpdaterState::Ready;
                    g.status.download_percent = 100;
                    g.status.ready_version = Some(ver);
                }
            }
        }
        Ok(())
    })();
    shared.set(|s| {
        if s.state == UpdaterState::Installing || s.channel != channel {
            return;
        }
        s.last_check_unix = now_unix();
        if let Err(e) = result {
            s.state = state_after_failed_check(s.ready_version.as_deref());
            s.last_error = e;
        }
    });
}

fn worker(shared: Arc<Shared>) {
    let mut next = Instant::now() + Duration::from_secs(FIRST_CHECK_DELAY_SECS);
    loop {
        {
            let mut g = shared.lock();
            loop {
                if g.stop {
                    return;
                }
                if g.check_requested {
                    g.check_requested = false;
                    break;
                }
                let now = Instant::now();
                if now >= next {
                    break;
                }
                g = shared.wake.wait_timeout(g, next - now).map(|r| r.0).unwrap_or_else(|p| p.into_inner().0);
            }
        }
        // Never interrupt an installation in progress with a new download.
        if shared.snapshot().state != UpdaterState::Installing {
            run_check(&shared);
        }
        next = Instant::now() + Duration::from_secs(CHECK_INTERVAL_SECS);
    }
}

/// Extracts the verified Setup.exe and starts the runner (a copy of this exe in the staging
/// directory, so Setup can replace `elab-updater.exe` itself).
fn start_install(shared: &Arc<Shared>) -> Result<String, String> {
    // Atomically claim `Installing` under the lock so concurrent `Install` pipe requests
    // cannot race on staging files or launch two simultaneous Setup.exe installers.
    let ver = {
        let mut g = shared.lock();
        if g.status.state != UpdaterState::Ready {
            return Err("kurulmaya hazır güncelleme yok".into());
        }
        let Some(v) = g.status.ready_version.clone() else {
            return Err("kurulmaya hazır güncelleme yok".into());
        };
        g.status.state = UpdaterState::Installing;
        v
    };

    let launch: Result<std::process::Child, String> = (|| {
        let pkg_path = staged_package_path(&shared.dir, &ver);
        // A package that cannot be used is not "ready" any more: the next check downloads it again.
        let usable = std::fs::read(&pkg_path)
            .map_err(|_| "indirilen paket okunamadı; yeniden indirilecek".to_owned())
            .and_then(|bytes| verify_server_package(RUNNING, &bytes));
        let (_, setup) = usable.inspect_err(|_| shared.set(|s| s.ready_version = None))?;
        let setup_path = staged_setup_path(&shared.dir, &ver);
        write_atomic(&setup_path, &setup)?;
        let runner = runner_path(&shared.dir);
        let me = std::env::current_exe().map_err(|e| e.to_string())?;
        std::fs::copy(&me, &runner).map_err(|e| format!("kurulum yardımcısı kopyalanamadı: {e}"))?;
        std::process::Command::new(&runner)
            .args(["apply", "--version", &ver])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("kurulum başlatılamadı: {e}"))
    })();

    let mut child = match launch {
        Ok(c) => c,
        Err(e) => {
            shared.set(|s| {
                s.state = UpdaterState::Error;
                s.last_error = e.clone();
            });
            return Err(e);
        }
    };

    // Watchdog: if Setup fails before stopping `ELabGuncelleyici`, the runner exits while this
    // service is still running. Reload `son-kurulum.json` and clear `Installing` so the service
    // never gets permanently stuck rejecting requests or blocking `relaunch`.
    let shared_w = shared.clone();
    std::thread::spawn(move || {
        let _ = child.wait();
        let last_inst = LastInstall::load(&shared_w.dir)
            .map(|l| l.describe(RUNNING))
            .unwrap_or_default();
        shared_w.set(|s| {
            if !last_inst.is_empty() {
                s.last_install = last_inst;
            }
            if s.state == UpdaterState::Installing {
                s.state = UpdaterState::Error;
                s.last_error = "kurulum tamamlanamadı".into();
            }
        });
    });

    Ok(ver)
}

fn handle_request(shared: &Arc<Shared>, req: UpdaterRequest) -> UpdaterResponse {
    let (ok, message) = match req {
        UpdaterRequest::Status => (true, String::new()),
        UpdaterRequest::Check => {
            let mut g = shared.lock();
            let busy = matches!(g.status.state, UpdaterState::Checking | UpdaterState::Downloading | UpdaterState::Installing);
            if busy {
                (true, "Kontrol zaten sürüyor.".to_owned())
            } else if g.status.state != UpdaterState::Error && now_unix() - g.status.last_check_unix < MIN_MANUAL_CHECK_GAP_SECS {
                (true, "Az önce kontrol edildi.".to_owned())
            } else {
                g.status.state = UpdaterState::Checking;
                g.status.last_error.clear();
                g.check_requested = true;
                drop(g);
                shared.wake.notify_all();
                (true, "GitHub'da yeni sürüm aranıyor.".to_owned())
            }
        }
        UpdaterRequest::Install => match start_install(shared) {
            Ok(v) => (true, format!("ELab {v} kuruluyor.")),
            Err(e) => (false, e),
        },
        UpdaterRequest::SetChannel { channel } => {
            let settings = Settings { channel };
            match settings.save(&shared.dir) {
                Ok(()) => {
                    let changed = {
                        let mut g = shared.lock();
                        let changed = g.status.channel != channel;
                        g.status.channel = channel;
                        if changed && g.status.state != UpdaterState::Installing {
                            g.status.available = None;
                            g.status.ready_version = None;
                            if !matches!(g.status.state, UpdaterState::Checking | UpdaterState::Downloading) {
                                g.status.state = UpdaterState::Idle;
                            }
                            g.check_requested = true;
                        }
                        changed
                    };
                    if changed {
                        shared.wake.notify_all();
                    }
                    let name = if channel == Channel::Beta { "Test" } else { "Kararlı" };
                    (true, format!("Güncelleme kanalı: {name}."))
                }
                Err(e) => (false, e),
            }
        }
    };
    UpdaterResponse { ok, message, status: shared.snapshot() }
}

// ---------------------------------------------------------------------------------------
// Named pipe
// ---------------------------------------------------------------------------------------

unsafe fn create_pipe(first: bool) -> HANDLE {
    let sddl = wide(&pipe_sddl());
    let name = wide(PIPE_NAME);
    let mut psd = PSECURITY_DESCRIPTOR::default();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(PCWSTR(sddl.as_ptr()), SDDL_REVISION_1, &mut psd, None).is_ok()
    };
    if !ok || psd.0.is_null() {
        return INVALID_HANDLE_VALUE;
    }
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: psd.0,
        bInheritHandle: false.into(),
    };
    let flags = if first { PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE } else { PIPE_ACCESS_DUPLEX };
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(name.as_ptr()),
            flags,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            4,
            MAX_LINE_BYTES as u32,
            MAX_LINE_BYTES as u32,
            0,
            Some(&sa),
        )
    };
    unsafe {
        let _ = LocalFree(Some(HLOCAL(psd.0)));
    }
    h
}

/// Bytes waiting in the pipe; `None` once the client has closed its end.
fn pipe_available(h: HANDLE) -> Option<usize> {
    let mut avail = 0u32;
    // SAFETY: `h` is a connected pipe instance owned by the caller.
    unsafe { PeekNamedPipe(h, None, 0, None, Some(&mut avail), None) }.ok()?;
    Some(avail as usize)
}

/// Reads one request line; `None` on disconnect, timeout or oversize.
fn read_request_line(mut file: &std::fs::File, h: HANDLE) -> Option<String> {
    let deadline = Instant::now() + PIPE_CLIENT_TIMEOUT;
    let mut line: Vec<u8> = Vec::new();
    while Instant::now() < deadline && line.len() < MAX_LINE_BYTES {
        let n = pipe_available(h)?.min(MAX_LINE_BYTES - line.len());
        if n == 0 {
            std::thread::sleep(PIPE_POLL);
            continue;
        }
        let start = line.len();
        line.resize(start + n, 0);
        file.read_exact(&mut line[start..]).ok()?;
        if let Some(end) = line[start..].iter().position(|b| *b == b'\n') {
            line.truncate(start + end);
            return String::from_utf8(line).ok();
        }
    }
    None
}

fn serve_client(shared: &Arc<Shared>, h: HANDLE) {
    // SAFETY: `h` is a connected pipe instance we own; the File closes it on drop.
    let file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
    let Some(line) = read_request_line(&file, h) else { return };
    let resp = match serde_json::from_str::<UpdaterRequest>(line.trim()) {
        Ok(req) => handle_request(shared, req),
        Err(_) => UpdaterResponse { ok: false, message: "bilinmeyen komut".into(), status: shared.snapshot() },
    };
    let Ok(mut out) = serde_json::to_vec(&resp) else { return };
    out.push(b'\n');
    let mut w = &file;
    if w.write_all(&out).is_ok() {
        // The answer fits the pipe buffer. Wait (bounded, unlike FlushFileBuffers) until the
        // client has read it and hung up.
        let deadline = Instant::now() + PIPE_CLIENT_TIMEOUT;
        while Instant::now() < deadline && pipe_available(h).is_some() {
            std::thread::sleep(PIPE_POLL);
        }
    }
}

fn pipe_server(shared: Arc<Shared>) {
    let mut first = true;
    loop {
        if shared.lock().stop {
            return;
        }
        let h = unsafe { create_pipe(first) };
        if h == INVALID_HANDLE_VALUE {
            std::thread::sleep(Duration::from_secs(1));
            continue;
        }
        first = false;
        let connected = match unsafe { ConnectNamedPipe(h, None) } {
            Ok(()) => true,
            Err(e) => e.code() == ERROR_PIPE_CONNECTED.to_hresult(),
        };
        if !connected {
            unsafe {
                let _ = CloseHandle(h);
            }
            continue;
        }
        // One thread per connection (max 4 instances), each bounded by PIPE_CLIENT_TIMEOUT.
        let s = shared.clone();
        let raw = h.0 as isize;
        std::thread::spawn(move || serve_client(&s, HANDLE(raw as *mut _)));
    }
}

// ---------------------------------------------------------------------------------------
// SCM
// ---------------------------------------------------------------------------------------

static STATUS_HANDLE: AtomicIsize = AtomicIsize::new(0);
static STOPPING: AtomicBool = AtomicBool::new(false);
static SHARED: OnceLock<Arc<Shared>> = OnceLock::new();

fn report(state: windows::Win32::System::Services::SERVICE_STATUS_CURRENT_STATE, accept: u32) {
    let handle = SERVICE_STATUS_HANDLE(STATUS_HANDLE.load(Ordering::SeqCst) as *mut _);
    let st = SERVICE_STATUS {
        dwServiceType: SERVICE_WIN32_OWN_PROCESS,
        dwCurrentState: state,
        dwControlsAccepted: accept,
        dwWin32ExitCode: 0,
        dwServiceSpecificExitCode: 0,
        dwCheckPoint: 0,
        dwWaitHint: 3000,
    };
    unsafe {
        let _ = SetServiceStatus(handle, &st);
    }
}

unsafe extern "system" fn ctrl_handler(
    ctrl: u32,
    _event_type: u32,
    _event_data: *mut core::ffi::c_void,
    _context: *mut core::ffi::c_void,
) -> u32 {
    if matches!(ctrl, SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN) {
        STOPPING.store(true, Ordering::SeqCst);
        report(SERVICE_STOP_PENDING, 0);
        if let Some(s) = SHARED.get() {
            s.lock().stop = true;
            s.wake.notify_all();
        }
        // The pipe thread sits in ConnectNamedPipe; the process simply exits after STOPPED.
        report(SERVICE_STOPPED, 0);
        std::process::exit(0);
    }
    0
}

unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
    let name = wide(SERVICE_NAME);
    let Ok(handle) = (unsafe { RegisterServiceCtrlHandlerExW(PCWSTR(name.as_ptr()), Some(ctrl_handler), None) }) else {
        return;
    };
    STATUS_HANDLE.store(handle.0 as isize, Ordering::SeqCst);
    report(SERVICE_START_PENDING, 0);

    let Ok(dir) = install_dir() else {
        report(SERVICE_STOPPED, 0);
        return;
    };
    let _ = ensure_staging_dir(&dir);
    let settings = Settings::load(&dir);
    let updates_enabled = elab_update::embedded_release_pubkey().is_ok();
    let ready = if updates_enabled { find_staged_ready(&dir, settings.channel) } else { None };
    if ready.is_none() {
        prune_staging(&dir, None);
    }
    let _ = std::fs::remove_file(runner_path(&dir));
    let status = UpdaterStatus {
        installed_version: RUNNING.to_owned(),
        channel: settings.channel,
        state: if ready.is_some() { UpdaterState::Ready } else { UpdaterState::Idle },
        ready_version: ready,
        updates_enabled,
        last_install: LastInstall::load(&dir).map(|l| l.describe(RUNNING)).unwrap_or_default(),
        ..UpdaterStatus::default()
    };
    let shared = Arc::new(Shared {
        dir,
        inner: Mutex::new(Inner { status, check_requested: false, stop: false }),
        wake: Condvar::new(),
    });
    let _ = SHARED.set(shared.clone());
    let pipe_shared = shared.clone();
    std::thread::spawn(move || pipe_server(pipe_shared));
    report(SERVICE_RUNNING, SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN);
    worker(shared);
    if !STOPPING.load(Ordering::SeqCst) {
        report(SERVICE_STOPPED, 0);
    }
}

pub fn run_service() -> Result<(), String> {
    let mut name = wide(SERVICE_NAME);
    let table = [
        SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR(name.as_mut_ptr()), lpServiceProc: Some(service_main) },
        SERVICE_TABLE_ENTRYW { lpServiceName: PWSTR::null(), lpServiceProc: None },
    ];
    match unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
        Ok(()) => Ok(()),
        Err(e) if e.code() == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT.to_hresult() => {
            Err("bu komut yalnız Windows servisi olarak çalışır (ELabGuncelleyici)".into())
        }
        Err(e) => Err(format!("StartServiceCtrlDispatcherW: {e}")),
    }
}

/// Waits (bounded) for a process to exit; used by the relaunch helper.
pub fn wait_for_pid(pid: u32, timeout: Duration) {
    unsafe {
        let Ok(h) = OpenProcess(PROCESS_SYNCHRONIZE, false, pid) else { return };
        let _ = WaitForSingleObject(h, timeout.as_millis().min(u128::from(u32::MAX - 1)) as u32);
        let _ = CloseHandle(h);
    }
}

pub fn spawn_detached(path: &Path, args: &[&str]) -> Result<(), String> {
    std::process::Command::new(path)
        .args(args)
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .map(|_| ())
        .map_err(|e| format!("{} başlatılamadı: {e}", path.display()))
}
