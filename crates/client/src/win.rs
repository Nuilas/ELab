// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated Win32 boundary module. All `unsafe` Win32/SCM/WTS/Pipe/KeyboardHook/GDI/WFP
//! calls live ONLY here. None of the mutating OS or GUI routines are called during `cargo test`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool as StdAtomicBool, Ordering as StdOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use elab_proto::messages::PowerKind;
use elab_proto::remote::{RemoteCursor, RemoteTile};

/// Marker written into `MOUSEINPUT.dwExtraInfo` / `KEYBDINPUT.dwExtraInfo` by ELab's own
/// `SendInput` calls so `low_level_kb_proc` can distinguish authorized teacher control from
/// third-party student `SendInput` injection while the PC is locked (OWASP A01).
pub const ELAB_INPUT_TAG: usize = 0x4C4B_5243;

/// Returns `true` iff a `WH_KEYBOARD_LL` injected key event may bypass lock-screen shortcut
/// blocking: requires an active remote **control** session, `LLKHF_INJECTED` (0x10), and our
/// exact `ELAB_INPUT_TAG` extra-info marker.
pub fn injected_key_allowed(
    flags: u32,
    extra_info: usize,
    remote_active: bool,
    control_allowed: bool,
) -> bool {
    const LLKHF_INJECTED: u32 = 0x10;
    remote_active
        && control_allowed
        && (flags & LLKHF_INJECTED) != 0
        && extra_info == ELAB_INPUT_TAG
}

use crate::state::PipeCommand;

pub const SID_ADMINISTRATORS: &str = "S-1-5-32-544";
pub const SID_USERS: &str = "S-1-5-32-545";
pub const SID_SYSTEM: &str = "S-1-5-18";

/// Reparse point tags explicitly rejected in Phase 4 path traversal guards (plan.md §13).
pub const IO_REPARSE_TAG_MOUNT_POINT: u32 = 0xA000_0003;
pub const IO_REPARSE_TAG_SYMLINK: u32 = 0xA000_000C;

/// Unidirectional named pipe paths shared between Session 0 service and user-token helper.
/// Splitting into two unidirectional pipes avoids Windows synchronous `FILE_OBJECT->Lock` deadlocks.
pub const UI_CMD_PIPE: &str = r"\\.\pipe\elab-ui-cmd";
pub const UI_REP_PIPE: &str = r"\\.\pipe\elab-ui-rep";
/// LocalSystem-only (`D:(A;;GA;;;SY)`) named pipes for the on-demand UAC / Winlogon secure
/// desktop worker spawned exclusively while a remote view/control session is active (OWASP A01).
pub const SECURE_CMD_PIPE: &str = r"\\.\pipe\elab-secure-cmd";
pub const SECURE_REP_PIPE: &str = r"\\.\pipe\elab-secure-rep";

/// Returns `true` if a Windows reparse tag represents a directory junction or symlink.
pub fn is_forbidden_reparse_tag(tag: u32) -> bool {
    tag == IO_REPARSE_TAG_SYMLINK || tag == IO_REPARSE_TAG_MOUNT_POINT
}

/// Verifies that a named pipe client PID strictly matches the helper spawned by the service.
pub fn verify_pipe_client_pid(connected_pid: u32, expected_helper_pid: Option<u32>) -> bool {
    expected_helper_pid.is_some_and(|exp| exp != 0 && exp == connected_pid)
}

/// Parses an IPv4 CIDR string (`"192.168.0.0/16"` or `"10.0.0.5"`) into `(network_u32, mask_u32)`.
pub fn parse_ipv4_cidr(raw: &str) -> Option<(u32, u32)> {
    let trimmed = raw.trim();
    let (ip_part, prefix) = if let Some((a, b)) = trimmed.split_once('/') {
        let p: u32 = b.parse().ok()?;
        if p > 32 {
            return None;
        }
        (a, p)
    } else {
        (trimmed.split(':').next()?, 32)
    };
    let ip: std::net::Ipv4Addr = ip_part.parse().ok()?;
    let mask = if prefix == 0 { 0 } else { !0u32 << (32 - prefix) };
    Some((u32::from(ip) & mask, mask))
}

/// Maximum accepted broadcast framebuffer dimensions (4K cap prevents OOM from corrupt headers).
pub const MAX_SHOW_WIDTH: u16 = 3840;
pub const MAX_SHOW_HEIGHT: u16 = 2160;

/// Safe top-down 32-bit BGRA framebuffer for Phase 1b screen broadcast reception.
#[derive(Clone, Debug, Default)]
pub struct ShowFrameBuffer {
    pub width: u16,
    pub height: u16,
    pub bgra: Vec<u8>,
}

impl ShowFrameBuffer {
    pub fn reset(&mut self, width: u16, height: u16) -> bool {
        if width == 0 || height == 0 || width > MAX_SHOW_WIDTH || height > MAX_SHOW_HEIGHT {
            return false;
        }
        let Some(len) = (width as usize)
            .checked_mul(height as usize)
            .and_then(|px| px.checked_mul(4))
        else {
            return false;
        };
        self.width = width;
        self.height = height;
        self.bgra.clear();
        self.bgra.resize(len, 0);
        true
    }

    pub fn clear(&mut self) {
        self.width = 0;
        self.height = 0;
        self.bgra.clear();
        self.bgra.shrink_to_fit();
    }

    /// Blits a decoded BGRA tile into `(x, y)` with strict bounds checking (never panics).
    pub fn blit_tile(&mut self, x: u16, y: u16, w: u16, h: u16, tile_bgra: &[u8]) -> bool {
        let Some(x_end) = x.checked_add(w) else { return false };
        let Some(y_end) = y.checked_add(h) else { return false };
        if w == 0 || h == 0 || x_end > self.width || y_end > self.height {
            return false;
        }
        let expected = (w as usize) * (h as usize) * 4;
        if tile_bgra.len() != expected {
            return false;
        }
        let dst_stride = (self.width as usize) * 4;
        let src_stride = (w as usize) * 4;
        for row in 0..(h as usize) {
            let dst_off = ((y as usize) + row) * dst_stride + (x as usize) * 4;
            let src_off = row * src_stride;
            self.bgra[dst_off..dst_off + src_stride]
                .copy_from_slice(&tile_bgra[src_off..src_off + src_stride]);
        }
        true
    }
}

/// Computes aspect-ratio-preserving letterbox destination rectangle `(x, y, w, h)`.
pub fn letterbox_rect(src_w: i32, src_h: i32, dst_w: i32, dst_h: i32) -> (i32, i32, i32, i32) {
    if src_w <= 0 || src_h <= 0 || dst_w <= 0 || dst_h <= 0 {
        return (0, 0, dst_w.max(0), dst_h.max(0));
    }
    let lhs = i64::from(src_w) * i64::from(dst_h);
    let rhs = i64::from(dst_w) * i64::from(src_h);
    if lhs >= rhs {
        // Fit width, letterbox top/bottom
        let out_h = ((i64::from(dst_w) * i64::from(src_h)) / i64::from(src_w)).max(1) as i32;
        let y = (dst_h - out_h) / 2;
        (0, y, dst_w, out_h)
    } else {
        // Fit height, pillarbox left/right
        let out_w = ((i64::from(dst_h) * i64::from(src_w)) / i64::from(src_h)).max(1) as i32;
        let x = (dst_w - out_w) / 2;
        (x, 0, out_w, dst_h)
    }
}

/// Decoded tile batch reported by the user-session helper during Phase 1b remote view/control.
#[derive(Clone, Debug)]
pub struct RemoteTilesReply {
    pub seq: u64,
    pub screen_w: u16,
    pub screen_h: u16,
    pub cursor: Option<RemoteCursor>,
    pub tiles: Vec<RemoteTile>,
    pub payload: Vec<u8>,
    pub frame_end: bool,
    pub h264: bool,
    pub keyframe: bool,
}

/// Session status reported by the user-session helper (e.g. UAC secure desktop / capture failed).
#[derive(Clone, Debug)]
pub struct RemoteStatusReply {
    pub ok: bool,
    pub message: String,
}

/// Maximum buffered remote tile chunks waiting for the service to forward over mTLS.
/// Sized to hold several full 1080p/4K video frames so moving video never evicts mid-stream diffs.
const MAX_PENDING_REMOTE_TILES: usize = 64;

/// Handle used by Session 0 service to push JSON-line commands to the active user-session UI helper
/// and receive the latest JPEG thumbnail + foreground app name back from the verified helper PID.
#[derive(Default)]
pub struct UiPipeHandle {
    pending: Mutex<Vec<PipeCommand>>,
    pending_cv: Condvar,
    latest_thumb_jpeg: Mutex<Option<Vec<u8>>>,
    latest_fg_app: Mutex<String>,
    expected_helper_pid: Mutex<Option<u32>>,
    /// Last lock state (`Some(text)` = locked) and overlay text, replayed whenever a new helper
    /// connects — otherwise killing the helper (or a logon) would silently unlock the PC.
    sticky_lock: Mutex<Option<Option<String>>>,
    sticky_overlay: Mutex<Option<String>>,
    /// Active broadcast window geometry `(width, height, windowed)`, replayed on helper restart.
    sticky_show: Mutex<Option<(u16, u16, bool)>>,
    /// Active remote view/control session `(control, max_fps)`, replayed if helper restarts.
    sticky_remote: Mutex<Option<(bool, u8)>>,
    /// Emergency panel requests `(password, action)` submitted from the verified user helper.
    pending_emergency: Mutex<Vec<(String, String)>>,
    /// Bounded queue of remote tile chunks emitted by the verified user helper.
    pending_remote_tiles: Mutex<VecDeque<RemoteTilesReply>>,
    /// Set whenever `push_remote_tiles` evicts a chunk due to queue overflow so the service can
    /// request a fresh full keyframe from the helper instead of leaving stale tiles on screen.
    remote_tiles_dropped: StdAtomicBool,
    /// Bounded queue of remote status notifications emitted by the verified user helper.
    pending_remote_statuses: Mutex<Vec<RemoteStatusReply>>,
    /// Dedicated queue & PID guard for the on-demand `LocalSystem` UAC / Winlogon worker.
    secure_pending: Mutex<Vec<PipeCommand>>,
    secure_cv: Condvar,
    expected_secure_pid: Mutex<Option<u32>>,
    /// True once the Session 0 service supervisor is running (allows remote sessions on the
    /// Windows Login / Lock screen even when no interactive user helper is logged in).
    service_mode: StdAtomicBool,
}

/// Bound for queued helper commands while no helper is connected (prevents unbounded growth
/// while holding a full 1920×1080 broadcast frame of 510 tiles without dropping mid-frame tiles).
const MAX_PENDING_PIPE_COMMANDS: usize = 1024;

impl UiPipeHandle {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn send(&self, cmd: &PipeCommand) {
        match cmd {
            PipeCommand::Lock { text } => {
                if let Ok(mut g) = self.sticky_lock.lock() {
                    *g = Some(text.clone());
                }
            }
            PipeCommand::Unlock => {
                if let Ok(mut g) = self.sticky_lock.lock() {
                    *g = None;
                }
            }
            PipeCommand::SetKvkkOverlay { text } => {
                if let Ok(mut g) = self.sticky_overlay.lock() {
                    *g = text.clone();
                }
            }
            PipeCommand::ShowStart { width, height, windowed } => {
                if let Ok(mut g) = self.sticky_show.lock() {
                    *g = Some((*width, *height, *windowed));
                }
            }
            PipeCommand::ShowStop => {
                if let Ok(mut g) = self.sticky_show.lock() {
                    *g = None;
                }
            }
            PipeCommand::RemoteStart { control, max_fps } => {
                if let Ok(mut g) = self.sticky_remote.lock() {
                    *g = Some((*control, *max_fps));
                }
                if let Ok(mut sq) = self.secure_pending.lock() {
                    sq.clear();
                    sq.push(cmd.clone());
                    self.secure_cv.notify_one();
                }
            }
            PipeCommand::RemoteStop => {
                if let Ok(mut g) = self.sticky_remote.lock() {
                    *g = None;
                }
                if let Ok(mut sq) = self.secure_pending.lock() {
                    sq.clear();
                    sq.push(PipeCommand::RemoteStop);
                    self.secure_cv.notify_one();
                }
            }
            PipeCommand::RemoteInput { .. } => {
                if let Ok(mut sq) = self.secure_pending.lock() {
                    if sq.len() >= 128 {
                        sq.remove(0);
                    }
                    sq.push(cmd.clone());
                    self.secure_cv.notify_one();
                }
            }
            _ => {}
        }
        if let Ok(mut q) = self.pending.lock() {
            if matches!(cmd, PipeCommand::RemoteStop) {
                q.retain(|c| !matches!(c, PipeCommand::RemoteStart { .. } | PipeCommand::RemoteInput { .. }));
            }
            // Polling requests are idempotent: keep at most one of each in the queue.
            if matches!(cmd, PipeCommand::CaptureThumb { .. } | PipeCommand::GetForegroundApp | PipeCommand::Ping)
                && q.iter().any(|c| std::mem::discriminant(c) == std::mem::discriminant(cmd))
            {
                return;
            }
            // Keep H.264 pipe queue strictly real-time: an IDR keyframe supersedes all older
            // queued video frames, and never let >6 stale H.264 frames accumulate into multi-second lag.
            if let PipeCommand::ShowH264 { is_keyframe, .. } = cmd {
                if *is_keyframe {
                    q.retain(|c| !matches!(c, PipeCommand::ShowH264 { .. }));
                } else {
                    let queued_h264 = q.iter().filter(|c| matches!(c, PipeCommand::ShowH264 { .. })).count();
                    if queued_h264 >= 6 {
                        return;
                    }
                }
            }
            if q.len() >= MAX_PENDING_PIPE_COMMANDS {
                // Evict any transient video tile/H.264 frame or remote input first so critical commands
                // (`Lock`, `Unlock`, `RemoteStop`, `EmergencyResult`) are never dropped.
                if let Some(pos) = q.iter().position(|c| {
                    matches!(
                        c,
                        PipeCommand::ShowTile { .. }
                            | PipeCommand::ShowH264 { .. }
                            | PipeCommand::RemoteInput { .. }
                    )
                }) {
                    q.remove(pos);
                } else if matches!(
                    cmd,
                    PipeCommand::ShowTile { .. }
                        | PipeCommand::ShowH264 { .. }
                        | PipeCommand::RemoteInput { .. }
                ) {
                    // Queue is full of critical commands: drop the incoming transient frame/input.
                    return;
                } else {
                    q.remove(0);
                }
            }
            q.push(cmd.clone());
            self.pending_cv.notify_one();
        }
    }

    pub fn is_locked(&self) -> bool {
        self.sticky_lock.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    /// Called when a verified helper connects: re-applies show + overlay + lock + remote (lock stays on top).
    pub fn replay_sticky_state(&self) {
        let lock = self.sticky_lock.lock().ok().and_then(|g| g.clone());
        let overlay = self.sticky_overlay.lock().ok().and_then(|g| g.clone());
        let show = self.sticky_show.lock().ok().and_then(|g| *g);
        let remote = self.sticky_remote.lock().ok().and_then(|g| *g);
        if let Ok(mut q) = self.pending.lock() {
            q.retain(|c| {
                !matches!(
                    c,
                    PipeCommand::Lock { .. }
                        | PipeCommand::Unlock
                        | PipeCommand::SetKvkkOverlay { .. }
                        | PipeCommand::ShowStart { .. }
                        | PipeCommand::ShowStop
                        | PipeCommand::RemoteStart { .. }
                        | PipeCommand::RemoteStop
                )
            });
            let mut front = Vec::new();
            if let Some((width, height, windowed)) = show {
                front.push(PipeCommand::ShowStart { width, height, windowed });
            }
            if overlay.is_some() {
                front.push(PipeCommand::SetKvkkOverlay { text: overlay });
            }
            if let Some(text) = lock {
                front.push(PipeCommand::Lock { text });
            }
            if let Some((control, max_fps)) = remote {
                front.push(PipeCommand::RemoteStart { control, max_fps });
            }
            front.append(&mut q);
            *q = front;
            if !q.is_empty() {
                self.pending_cv.notify_one();
            }
        }
    }

    pub fn drain_queued(&self) -> Vec<PipeCommand> {
        self.pending
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    /// Wakes `wait_drain_queued` immediately (e.g. when helper disconnects or service stops).
    pub fn notify_pending(&self) {
        self.pending_cv.notify_all();
    }

    /// Blocks until at least one command is queued or `timeout` elapses, then drains all queued
    /// commands in one batch (eliminates fixed-sleep pipe latency while keeping idle CPU at 0%).
    pub fn wait_drain_queued(&self, timeout: Duration) -> Vec<PipeCommand> {
        let Ok(guard) = self.pending.lock() else {
            return Vec::new();
        };
        let Ok((mut guard, _)) = self
            .pending_cv
            .wait_timeout_while(guard, timeout, |q| q.is_empty())
        else {
            return Vec::new();
        };
        std::mem::take(&mut *guard)
    }

    pub fn set_expected_helper_pid(&self, pid: Option<u32>) {
        if let Ok(mut guard) = self.expected_helper_pid.lock() {
            *guard = pid;
        }
    }

    pub fn expected_helper_pid(&self) -> Option<u32> {
        self.expected_helper_pid.lock().ok().and_then(|g| *g)
    }

    pub fn is_remote_active(&self) -> bool {
        self.sticky_remote.lock().ok().is_some_and(|g| g.is_some())
    }

    pub fn set_expected_secure_pid(&self, pid: Option<u32>) {
        if let Ok(mut guard) = self.expected_secure_pid.lock() {
            *guard = pid;
        }
    }

    pub fn expected_secure_pid(&self) -> Option<u32> {
        self.expected_secure_pid.lock().ok().and_then(|g| *g)
    }

    pub fn set_service_mode(&self, enabled: bool) {
        self.service_mode.store(enabled, StdOrdering::Release);
    }

    /// Returns `true` when either the user-session UI helper, the `LocalSystem` secure-desktop
    /// worker, or an active Windows console session (e.g. Login / LogonUI screen with 0 logged-in
    /// users) can service a remote view/control session.
    pub fn has_remote_target(&self) -> bool {
        if self.expected_helper_pid().is_some() || self.expected_secure_pid().is_some() {
            return true;
        }
        #[cfg(windows)]
        {
            if self.service_mode.load(StdOrdering::Acquire) {
                return win_impl::has_active_console_session();
            }
        }
        false
    }

    pub fn notify_secure(&self) {
        self.secure_cv.notify_all();
    }

    pub fn replay_secure_remote(&self) {
        let remote = self.sticky_remote.lock().ok().and_then(|g| *g);
        if let Ok(mut sq) = self.secure_pending.lock() {
            sq.retain(|c| !matches!(c, PipeCommand::RemoteStart { .. } | PipeCommand::RemoteStop));
            if let Some((control, max_fps)) = remote {
                sq.insert(0, PipeCommand::RemoteStart { control, max_fps });
            }
            self.secure_cv.notify_one();
        }
    }

    pub fn wait_drain_secure_queued(&self, timeout: std::time::Duration) -> Vec<PipeCommand> {
        let Ok(guard) = self.secure_pending.lock() else {
            return Vec::new();
        };
        if !guard.is_empty() {
            let mut g = guard;
            return std::mem::take(&mut *g);
        }
        let Ok((mut g, _)) = self.secure_cv.wait_timeout(guard, timeout) else {
            return Vec::new();
        };
        std::mem::take(&mut *g)
    }

    pub fn store_thumb_jpeg(&self, jpeg: Vec<u8>) {
        if let Ok(mut g) = self.latest_thumb_jpeg.lock() {
            *g = Some(jpeg);
        }
    }

    pub fn take_thumb_jpeg(&self) -> Option<Vec<u8>> {
        self.latest_thumb_jpeg.lock().ok().and_then(|mut g| g.take())
    }

    pub fn store_fg_app(&self, name: String) {
        if let Ok(mut g) = self.latest_fg_app.lock() {
            *g = name;
        }
    }

    pub fn latest_fg_app(&self) -> Option<String> {
        self.latest_fg_app
            .lock()
            .ok()
            .and_then(|g| if g.is_empty() { None } else { Some(g.clone()) })
    }

    pub fn push_emergency_request(&self, password: String, action: String) {
        if let Ok(mut q) = self.pending_emergency.lock() {
            if q.len() >= 8 {
                q.remove(0);
            }
            q.push((password, action));
        }
    }

    pub fn drain_emergency_requests(&self) -> Vec<(String, String)> {
        self.pending_emergency
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }

    pub fn push_remote_tiles(&self, reply: RemoteTilesReply) {
        if let Ok(mut q) = self.pending_remote_tiles.lock() {
            while q.len() >= MAX_PENDING_REMOTE_TILES {
                // Evict one whole frame (up to its `frame_end == true` chunk) instead of a single
                // mid-frame chunk so the server never receives half-old / half-new frames.
                while let Some(evicted) = q.pop_front() {
                    self.remote_tiles_dropped.store(true, StdOrdering::SeqCst);
                    if evicted.frame_end {
                        break;
                    }
                }
            }
            q.push_back(reply);
        }
    }

    pub fn take_remote_tiles_dropped(&self) -> bool {
        self.remote_tiles_dropped.swap(false, StdOrdering::SeqCst)
    }

    pub fn drain_remote_tiles(&self) -> Vec<RemoteTilesReply> {
        self.pending_remote_tiles
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default()
    }

    pub fn push_remote_status(&self, ok: bool, message: String) {
        if let Ok(mut q) = self.pending_remote_statuses.lock() {
            if q.len() >= 8 {
                q.remove(0);
            }
            q.push(RemoteStatusReply { ok, message });
        }
    }

    pub fn drain_remote_statuses(&self) -> Vec<RemoteStatusReply> {
        self.pending_remote_statuses
            .lock()
            .map(|mut q| std::mem::take(&mut *q))
            .unwrap_or_default()
    }
}

/// Samples real working-set RAM (MB) for the service and helper processes plus service CPU %.
/// Returns `(service_ram_mb, helper_ram_mb, cpu_percent)`; `0.0` where unavailable.
pub fn sample_process_metrics(helper_pid: Option<u32>) -> (f32, f32, f32) {
    #[cfg(windows)]
    {
        win_impl::sample_process_metrics_win(helper_pid)
    }
    #[cfg(not(windows))]
    {
        let _ = helper_pid;
        (0.0, 0.0, 0.0)
    }
}

/// Starts the Session 0 named-pipe server (enforcing `GetNamedPipeClientProcessId`)
/// and the 2-second user-session helper supervisor (`WTSQueryUserToken` + `CreateProcessAsUserW`).
/// Returns the supervisor `JoinHandle` so `service_main` can wait for clean helper termination
/// before reporting `SERVICE_STOPPED`. Only called inside `elab-client.exe service` at school.
pub fn start_pipe_server_and_supervisor(
    exe_path: std::path::PathBuf,
    pipe: Arc<UiPipeHandle>,
) -> Option<std::thread::JoinHandle<()>> {
    #[cfg(windows)]
    {
        Some(win_impl::start_pipe_and_supervisor_win(exe_path, pipe))
    }
    #[cfg(not(windows))]
    {
        let _ = (exe_path, pipe);
        None
    }
}

/// Signals the Windows service stop flag and wakes the helper supervisor event immediately.
pub fn signal_service_stop() {
    #[cfg(windows)]
    {
        win_impl::signal_service_stop_win();
    }
}

/// Returns `true` when `HKLM\SYSTEM\CurrentControlSet\Services\USBSTOR\Start == 4` (zero subprocess spawns).
pub fn is_usbstor_disabled() -> bool {
    #[cfg(windows)]
    {
        win_impl::is_usbstor_disabled_win()
    }
    #[cfg(not(windows))]
    {
        true
    }
}

/// Drops every ESTABLISHED IPv4 TCP connection to `ips` (`SetTcpEntry` + `DELETE_TCB`, needs
/// SYSTEM/admin). Used right after a site is blocked: an open tab otherwise keeps using its
/// keep-alive connection and never re-reads `hosts`. Returns how many connections were dropped.
/// IPv6 has no equivalent API; those tabs pick up the block on their next new connection.
pub fn close_tcp_connections_to(ips: &std::collections::HashSet<std::net::Ipv4Addr>) -> usize {
    #[cfg(windows)]
    {
        win_impl::close_tcp_connections_to_win(ips)
    }
    #[cfg(not(windows))]
    {
        let _ = ips;
        0
    }
}

/// Chrome/Edge `QuicAllowed=0` + `DnsOverHttpsMode=off`, Firefox `DNSOverHTTPS\Enabled=0`
/// while site blocking is on. QUIC (UDP) sessions cannot be dropped like TCP, and DoH bypasses
/// `hosts` entirely. `on = false` deletes only values that still hold exactly what we wrote, so a
/// school's own browser policy is never removed.
pub fn set_browser_site_block_policies(on: bool) {
    #[cfg(windows)]
    {
        win_impl::set_browser_site_block_policies_win(on);
    }
    #[cfg(not(windows))]
    {
        let _ = on;
    }
}

/// Raises `SO_RCVBUF` on a multicast UDP socket so 1080p keyframe bursts do not overflow Windows'
/// 64 KiB default socket buffer.
pub fn set_udp_rcvbuf(sock: &tokio::net::UdpSocket, bytes: i32) {
    #[cfg(windows)]
    {
        win_impl::set_udp_rcvbuf_win(sock, bytes);
    }
    #[cfg(not(windows))]
    {
        let _ = (sock, bytes);
    }
}

/// Executes an immediate forced shutdown or reboot (plan.md §6, §13).
pub fn initiate_forced_power(kind: PowerKind) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_impl::initiate_forced_power_win(kind)
    }
    #[cfg(not(windows))]
    {
        let _ = kind;
        Err("yalnız Windows'ta desteklenir".into())
    }
}

/// Current state code of a Windows service straight from the Service Control Manager
/// (`SERVICE_STOPPED = 1`, `SERVICE_START_PENDING = 2`, `SERVICE_STOP_PENDING = 3`,
/// `SERVICE_RUNNING = 4`). `None` when the service does not exist or access is denied.
///
/// `sc.exe query` output is localized: Turkish Windows prints `DURUM : 4  ÇALIŞIYOR` instead of
/// `STATE : 4  RUNNING`, so text parsing made `update-apply` wait out its whole timeout and
/// "roll back" a successful update.
pub fn query_service_state_code(name: &str) -> Option<u32> {
    #[cfg(windows)]
    {
        win_impl::query_service_state_code_win(name)
    }
    #[cfg(not(windows))]
    {
        let _ = name;
        None
    }
}

/// Reads the foreground window's executable display name (`Word`, `Chrome`, `Masaüstü`).
pub fn query_foreground_app_name() -> String {
    #[cfg(windows)]
    {
        win_impl::foreground_app_name_win().unwrap_or_else(|| "Masaüstü".into())
    }
    #[cfg(not(windows))]
    {
        "Masaüstü".into()
    }
}

/// Applies the real 4-tier weighted WFP WAN-only internet block using fixed provider/sublayer GUIDs.
/// Weight 15: PERMIT loopback + teacher PC; Weight 12: BLOCK school proxy;
/// Weight 8: PERMIT RFC1918/LAN/multicast; Weight 1: BLOCK remaining IPv4/IPv6 WAN.
pub fn apply_wfp_wan_block(teacher_ip: &str, proxy_addr: Option<&str>) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_impl::apply_wfp_wan_block_win(teacher_ip, proxy_addr)
    }
    #[cfg(not(windows))]
    {
        let _ = (teacher_ip, proxy_addr);
        Err("yalnız Windows'ta desteklenir".into())
    }
}

/// Deterministically removes all ELab WFP filters, sublayer, and provider by fixed GUID.
pub fn remove_wfp_wan_block() -> Result<(), String> {
    #[cfg(windows)]
    {
        win_impl::remove_wfp_wan_block_win()
    }
    #[cfg(not(windows))]
    {
        Ok(())
    }
}

/// Checks whether the fixed ELab WFP sublayer is currently installed (15s tamper watchdog).
pub fn is_wfp_wan_block_active() -> bool {
    #[cfg(windows)]
    {
        win_impl::is_wfp_sublayer_present_win()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Returns `true` once the Windows Service Control Manager has requested service stop/shutdown.
pub fn is_service_stopping() -> bool {
    #[cfg(windows)]
    {
        win_impl::is_service_stopping_win()
    }
    #[cfg(not(windows))]
    {
        false
    }
}

/// Resolves the active interactive console user's real profile directory (e.g. `C:\Users\OGRENCI01`)
/// from Session 0 via `WTSGetActiveConsoleSessionId` → `WTSQueryUserToken` → `GetUserProfileDirectoryW`.
pub fn active_user_profile_dir() -> Result<std::path::PathBuf, String> {
    #[cfg(windows)]
    {
        win_impl::active_user_profile_dir_win()
    }
    #[cfg(not(windows))]
    {
        Err("oturum açmış kullanıcı yok".into())
    }
}

/// Runs the user-session Win32 UI helper (topmost lock screen + `WH_KEYBOARD_LL`,
/// message dialog with validated `http(s)://` links, KVKK corner overlay, GDI 480 px capture,
/// or `--updating` screen). NEVER called in tests; only launched by the service on student PCs.
pub fn run_ui_helper(updating: bool) -> Result<(), String> {
    #[cfg(windows)]
    {
        win_impl::run_ui_helper_win(updating)
    }
    #[cfg(not(windows))]
    {
        let _ = updating;
        Err("yalnız Windows'ta desteklenir".into())
    }
}

/// Runs the on-demand `LocalSystem` Winlogon / UAC secure-desktop capture & input worker.
/// Spawned by the service strictly while a remote view/control session is active.
pub fn run_secure_desktop_worker() -> Result<(), String> {
    #[cfg(windows)]
    {
        win_impl::run_secure_desktop_worker_win()
    }
    #[cfg(not(windows))]
    {
        Err("yalnız Windows'ta desteklenir".into())
    }
}

/// Runs the real Windows Service Control Manager dispatcher (`StartServiceCtrlDispatcherW`
/// for `ELabIstemci`) and falls back to interactive mode if started from a console.
pub fn run_windows_service<F>(entry: F) -> Result<(), String>
where
    F: FnOnce() + Send + 'static,
{
    #[cfg(windows)]
    {
        win_impl::run_service_dispatcher(entry)
    }
    #[cfg(not(windows))]
    {
        entry();
        Ok(())
    }
}

#[cfg(windows)]
mod win_impl {
    use std::ffi::OsStr;
    use std::io::{BufRead, BufReader, BufWriter, Read, Write};
    use std::os::windows::ffi::OsStrExt;
    use std::os::windows::io::{AsRawSocket, FromRawHandle, RawHandle};
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU8, AtomicU64, Ordering};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use base64::Engine;
    use base64::engine::general_purpose::STANDARD as B64;
    use elab_proto::messages::{PowerKind, RemoteInputMsg};
    use elab_proto::remote::{RemoteCursor, validate_input};
    use elab_proto::validate::is_safe_message_url;
    use windows::Win32::Foundation::{
        COLORREF, CloseHandle, ERROR_FAILED_SERVICE_CONTROLLER_CONNECT, ERROR_NO_TOKEN,
        ERROR_NOT_FOUND, ERROR_PIPE_CONNECTED, FILETIME, HANDLE, HLOCAL, HWND, INVALID_HANDLE_VALUE,
        LPARAM, LRESULT, LUID, LocalFree, POINT, RECT, WAIT_OBJECT_0, WPARAM,
    };
    use windows::Win32::Graphics::Gdi::{
        BI_RGB, BITMAPINFO, BITMAPINFOHEADER, BeginPaint, BitBlt, COLOR_BTNFACE,
        CreateCompatibleBitmap, CreateCompatibleDC, CreateDIBSection, CreateSolidBrush,
        DIB_RGB_COLORS, DT_CENTER, DT_SINGLELINE, DT_VCENTER, DeleteDC, DeleteObject, DrawTextW,
        EndPaint, FillRect, GetDC, HALFTONE, HBITMAP, HBRUSH, HDC, HGDIOBJ, InvalidateRect,
        PAINTSTRUCT, ReleaseDC, SRCCOPY, SelectObject, SetBkMode, SetBrushOrgEx, SetStretchBltMode,
        SetTextColor, StretchBlt, StretchDIBits, TRANSPARENT,
    };
    use windows::Win32::Networking::WinSock::{SOCKET, SOL_SOCKET, SO_RCVBUF, setsockopt};
    use windows::Win32::NetworkManagement::WindowsFilteringPlatform::{
        FWP_ACTION_BLOCK, FWP_ACTION_PERMIT, FWP_MATCH_EQUAL, FWP_UINT8, FWP_UINT16,
        FWP_V4_ADDR_AND_MASK, FWP_V4_ADDR_MASK, FWP_V6_ADDR_AND_MASK, FWP_V6_ADDR_MASK,
        FWP_VALUE0, FWP_VALUE0_0, FWPM_CONDITION_IP_REMOTE_ADDRESS, FWPM_CONDITION_IP_REMOTE_PORT,
        FWPM_DISPLAY_DATA0, FWPM_FILTER_CONDITION0, FWPM_FILTER_ENUM_TEMPLATE0, FWPM_FILTER0,
        FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6, FWPM_PROVIDER0,
        FWPM_SUBLAYER0, FwpmEngineClose0, FwpmEngineOpen0, FwpmFilterAdd0,
        FwpmFilterCreateEnumHandle0, FwpmFilterDeleteById0, FwpmFilterDestroyEnumHandle0,
        FwpmFilterEnum0, FwpmFreeMemory0, FwpmProviderAdd0, FwpmProviderDeleteByKey0,
        FwpmSubLayerAdd0, FwpmSubLayerDeleteByKey0, FwpmSubLayerGetByKey0, FwpmTransactionAbort0,
        FwpmTransactionBegin0, FwpmTransactionCommit0,
    };
    use windows::Win32::Security::Authorization::{
        ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1, SE_KERNEL_OBJECT,
        SetSecurityInfo,
    };
    use windows::Win32::Security::{
        ACL, AdjustTokenPrivileges, DACL_SECURITY_INFORMATION, DuplicateTokenEx,
        GetSecurityDescriptorDacl, GetTokenInformation, IsWellKnownSid, LookupPrivilegeValueW,
        PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES,
        SE_PRIVILEGE_ENABLED, SE_SHUTDOWN_NAME, SecurityImpersonation, SetTokenInformation,
        TOKEN_ADJUST_PRIVILEGES, TOKEN_ALL_ACCESS, TOKEN_PRIVILEGES, TOKEN_QUERY, TOKEN_USER,
        TokenPrimary, TokenSessionId, TokenUser, WinLocalSystemSid,
    };
    use windows::Win32::Storage::FileSystem::{
        FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_INBOUND, PIPE_ACCESS_OUTBOUND,
    };
    use windows::Win32::System::Environment::{CreateEnvironmentBlock, DestroyEnvironmentBlock};
    use windows::Win32::System::JobObjects::{
        AssignProcessToJobObject, CreateJobObjectW, JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
        JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JobObjectExtendedLimitInformation,
        SetInformationJobObject,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE, KEY_SET_VALUE, REG_DWORD,
        REG_OPTION_NON_VOLATILE, RRF_RT_REG_DWORD, RegCloseKey, RegCreateKeyExW, RegDeleteValueW,
        RegGetValueW, RegSetValueExW,
    };
    use windows::Win32::System::Pipes::{
        ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, GetNamedPipeClientProcessId,
        GetNamedPipeServerProcessId, GetNamedPipeServerSessionId, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
    };
    use windows::Win32::System::ProcessStatus::{GetProcessMemoryInfo, PROCESS_MEMORY_COUNTERS};
    use windows::Win32::System::RemoteDesktop::{
        WTSGetActiveConsoleSessionId,
        WTSQueryUserToken,
    };
    use windows::Win32::System::StationsAndDesktops::{
        CloseDesktop, DESKTOP_ACCESS_FLAGS, GetUserObjectInformationW, OpenInputDesktop,
        SetThreadDesktop, UOI_NAME,
    };
    use windows::Win32::System::Services::{
        CloseServiceHandle, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
        RegisterServiceCtrlHandlerExW, SC_MANAGER_CONNECT, SERVICE_ACCEPT_SHUTDOWN,
        SERVICE_ACCEPT_STOP, SERVICE_CONTROL_INTERROGATE, SERVICE_CONTROL_SHUTDOWN,
        SERVICE_CONTROL_STOP, SERVICE_QUERY_STATUS, SERVICE_RUNNING, SERVICE_START_PENDING,
        SERVICE_STATUS, SERVICE_STATUS_HANDLE, SERVICE_STOP_PENDING, SERVICE_STOPPED,
        SERVICE_TABLE_ENTRYW, SERVICE_WIN32_OWN_PROCESS, SetServiceStatus,
        StartServiceCtrlDispatcherW,
    };
    use windows::Win32::System::Shutdown::{
        InitiateShutdownW, SHUTDOWN_FORCE_OTHERS, SHUTDOWN_FORCE_SELF, SHUTDOWN_POWEROFF,
        SHUTDOWN_REASON, SHUTDOWN_RESTART,
    };
    use windows::Win32::System::Threading::{
        CREATE_NO_WINDOW, CREATE_SUSPENDED, CREATE_UNICODE_ENVIRONMENT, CreateEventW, CreateMutexW,
        CreateProcessAsUserW, GetCurrentProcess, GetProcessTimes, OpenProcess, OpenProcessToken,
        PROCESS_INFORMATION, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW, ResumeThread, STARTF_USESHOWWINDOW, STARTUPINFOW, SetEvent,
        TerminateProcess, WaitForMultipleObjects, WaitForSingleObject,
    };
    use windows::Win32::UI::HiDpi::{
        DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext,
    };
    use windows::Win32::UI::Input::KeyboardAndMouse::{
        GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBD_EVENT_FLAGS,
        KEYBDINPUT, KEYEVENTF_EXTENDEDKEY, KEYEVENTF_KEYUP, MOUSE_EVENT_FLAGS,
        MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MIDDLEDOWN,
        MOUSEEVENTF_MIDDLEUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
        MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, MOUSEINPUT,
        SendInput, SetFocus, VIRTUAL_KEY, VK_ESCAPE, VK_F4, VK_F7, VK_LWIN, VK_RWIN, VK_TAB,
    };
    use windows::Win32::UI::Shell::{GetUserProfileDirectoryW, ShellExecuteW};
    use windows::Win32::UI::WindowsAndMessaging::{
        BS_DEFPUSHBUTTON, BS_PUSHBUTTON, CS_HREDRAW, CS_VREDRAW, CallNextHookEx, CreateWindowExW,
        DefWindowProcW, DispatchMessageW, ES_AUTOHSCROLL, ES_PASSWORD, GetClientRect, GetCursorPos,
        GetForegroundWindow, GetMessageW, GetSystemMetrics, GetWindowTextW,
        GetWindowThreadProcessId, HICON, HMENU, HWND_TOPMOST, ICON_BIG, ICON_SMALL, IDC_ARROW,
        IDYES, IMAGE_ICON, IsDialogMessageW, IsWindowVisible, KBDLLHOOKSTRUCT, KillTimer,
        LLMHF_INJECTED, LR_DEFAULTCOLOR, LoadCursorW, LoadImageW, LWA_ALPHA, MB_ICONINFORMATION,
        MB_OK, MB_TOPMOST, MB_YESNO, MSG, MSLLHOOKSTRUCT, MessageBoxW, PostMessageW,
        RegisterClassW, SendMessageW, SM_CXICON, SM_CXSMICON, SM_CXVIRTUALSCREEN, SM_CYICON,
        SM_CYSMICON, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN, SM_YVIRTUALSCREEN, SW_HIDE, SW_SHOW,
        SW_SHOWNORMAL, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_SHOWWINDOW, SetCursor,
        SetForegroundWindow, SetLayeredWindowAttributes, SetTimer, SetWindowPos, SetWindowTextW,
        SetWindowsHookExW, ShowWindow, TranslateMessage, UnhookWindowsHookEx, WH_KEYBOARD_LL,
        WH_MOUSE_LL, WM_APP, WM_CLOSE, WM_COMMAND, WM_ERASEBKGND, WM_KEYDOWN, WM_KEYUP, WM_PAINT,
        WM_SETCURSOR, WM_SETICON, WM_SYSKEYDOWN, WM_SYSKEYUP, WM_TIMER, WNDCLASSW, WS_BORDER,
        WS_CAPTION, WS_CHILD, WS_EX_LAYERED, WS_EX_NOACTIVATE, WS_EX_TOOLWINDOW, WS_EX_TOPMOST,
        WS_EX_TRANSPARENT, WS_POPUP, WS_SYSMENU, WS_TABSTOP, WS_VISIBLE,
    };
    use windows::core::{GUID, PCWSTR, PWSTR};

    use crate::h264_dec::{
        D3D11Presenter, DxgiCaptureOutcome, DxgiRemoteCapturer, MfH264Decoder, MfH264Encoder,
    };
    use crate::remote::{RemoteTileEncoder, clamp_remote_dimensions, scale_cursor_to_remote};
    use crate::state::{PipeCommand, PipeReply};
    use crate::win::{
        ELAB_INPUT_TAG, RemoteTilesReply, SECURE_CMD_PIPE, SECURE_REP_PIPE, ShowFrameBuffer,
        UI_CMD_PIPE, UI_REP_PIPE, UiPipeHandle, injected_key_allowed, letterbox_rect,
        parse_ipv4_cidr, verify_pipe_client_pid,
    };

    const PROVIDER_GUID: GUID = GUID::from_u128(0x7f8b3c10_4b2a_4e9d_9f41_8a1c6e0d2026);
    const SUBLAYER_GUID: GUID = GUID::from_u128(0x9a2d5e31_6c4b_4a8e_b722_3d5f1c9a2026);
    const RPC_C_AUTHN_WINNT: u32 = 10;

    const WM_APP_LOCK_SHOW: u32 = WM_APP + 1;
    const WM_APP_LOCK_HIDE: u32 = WM_APP + 2;
    const WM_APP_KVKK_UPDATE: u32 = WM_APP + 3;
    const WM_APP_EMERGENCY_OPEN: u32 = WM_APP + 4;
    const WM_APP_EMERGENCY_RESULT: u32 = WM_APP + 5;
    const WM_APP_SHOW_START: u32 = WM_APP + 6;
    const WM_APP_SHOW_REPAINT: u32 = WM_APP + 7;
    const WM_APP_SHOW_STOP: u32 = WM_APP + 8;
    const WM_APP_SHOW_COMMIT: u32 = WM_APP + 9;

    const ID_EDIT_PASS: isize = 201;
    const ID_BTN_UNLOCK: isize = 202;
    const ID_BTN_UNBLOCK: isize = 203;
    const ID_BTN_CANCEL: isize = 204;
    const ID_LBL_STATUS: isize = 205;

    static LOCK_ACTIVE: AtomicBool = AtomicBool::new(false);
    static LOCK_HWND: AtomicIsize = AtomicIsize::new(0);
    static KVKK_HWND: AtomicIsize = AtomicIsize::new(0);
    static SHOW_HWND: AtomicIsize = AtomicIsize::new(0);
    static SHOW_ACTIVE: AtomicBool = AtomicBool::new(false);
    static SHOW_WINDOWED: AtomicBool = AtomicBool::new(false);
    static SHOW_REPAINT_PENDING: AtomicBool = AtomicBool::new(false);
    /// Off-screen staging framebuffer where incoming `ShowTile`s accumulate silently.
    static SHOW_STAGING: Mutex<ShowFrameBuffer> = Mutex::new(ShowFrameBuffer {
        width: 0,
        height: 0,
        bgra: Vec::new(),
    });
    /// Visible front framebuffer swapped atomically from `SHOW_STAGING` on `EndOfFrame` (`ShowCommit`).
    static SHOW_FB: Mutex<ShowFrameBuffer> = Mutex::new(ShowFrameBuffer {
        width: 0,
        height: 0,
        bgra: Vec::new(),
    });
    /// Windows Media Foundation H.264 Low-Latency decoder for teacher screen broadcast.
    static SHOW_H264_DEC: Mutex<Option<MfH264Decoder>> = Mutex::new(None);
    /// Direct3D 11 VideoProcessor + VSync SwapChain presenter (UI thread only).
    static SHOW_D3D11: Mutex<Option<D3D11Presenter>> = Mutex::new(None);
    static SHOW_D3D11_DISABLED: AtomicBool = AtomicBool::new(false);
    static EMERGENCY_HWND: AtomicIsize = AtomicIsize::new(0);
    static EMERGENCY_EDIT_HWND: AtomicIsize = AtomicIsize::new(0);
    static EMERGENCY_STATUS_HWND: AtomicIsize = AtomicIsize::new(0);
    static LOCK_TEXT: Mutex<String> = Mutex::new(String::new());
    static KVKK_TEXT: Mutex<String> = Mutex::new(String::new());
    static REMOTE_BANNER_TEXT: Mutex<String> = Mutex::new(String::new());
    static REMOTE_ACTIVE: AtomicBool = AtomicBool::new(false);
    static REMOTE_CONTROL_ALLOWED: AtomicBool = AtomicBool::new(false);
    static REMOTE_MAX_FPS: AtomicU8 = AtomicU8::new(15);
    static REMOTE_GEN: AtomicU64 = AtomicU64::new(0);
    static REMOTE_FORCE_KEYFRAME: AtomicBool = AtomicBool::new(false);
    static REMOTE_THREAD_STARTED: AtomicBool = AtomicBool::new(false);
    static EMERGENCY_RESULT_STATE: Mutex<(bool, String)> = Mutex::new((false, String::new()));
    static HELPER_OUTBOX: Mutex<Vec<PipeReply>> = Mutex::new(Vec::new());
    static HELPER_OUTBOX_CV: std::sync::Condvar = std::sync::Condvar::new();
    static PREV_CPU_SAMPLE: Mutex<Option<(Instant, u64)>> = Mutex::new(None);

    static SERVICE_ENTRY: Mutex<Option<Box<dyn FnOnce() + Send>>> = Mutex::new(None);
    static SERVICE_STOP: AtomicBool = AtomicBool::new(false);
    static SERVICE_STOP_EVENT: AtomicIsize = AtomicIsize::new(0);
    static SERVICE_STATUS_HANDLE_RAW: AtomicIsize = AtomicIsize::new(0);

    fn get_or_create_stop_event() -> HANDLE {
        let cur = SERVICE_STOP_EVENT.load(Ordering::Acquire);
        if cur != 0 {
            return HANDLE(cur as *mut _);
        }
        let Ok(ev) = (unsafe { CreateEventW(None, true, SERVICE_STOP.load(Ordering::Acquire), None) }) else {
            return HANDLE::default();
        };
        let raw = ev.0 as isize;
        match SERVICE_STOP_EVENT.compare_exchange(0, raw, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => ev,
            Err(existing) => {
                unsafe { let _ = CloseHandle(ev); }
                HANDLE(existing as *mut _)
            }
        }
    }

    pub fn signal_service_stop_win() {
        SERVICE_STOP.store(true, Ordering::SeqCst);
        let ev = get_or_create_stop_event();
        if !ev.0.is_null() {
            unsafe { let _ = SetEvent(ev); }
        }
    }

    pub fn is_usbstor_disabled_win() -> bool {
        let subkey = wide(r"SYSTEM\CurrentControlSet\Services\USBSTOR");
        let val_name = wide("Start");
        let mut data: u32 = 0;
        let mut cb: u32 = std::mem::size_of::<u32>() as u32;
        let status = unsafe {
            RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(subkey.as_ptr()),
                PCWSTR(val_name.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut data as *mut u32).cast()),
                Some(&mut cb),
            )
        };
        status.is_ok() && data == 4
    }

    pub fn close_tcp_connections_to_win(ips: &std::collections::HashSet<std::net::Ipv4Addr>) -> usize {
        use windows::Win32::Foundation::ERROR_INSUFFICIENT_BUFFER;
        use windows::Win32::NetworkManagement::IpHelper::{
            GetTcpTable, MIB_TCP_STATE_DELETE_TCB, MIB_TCP_STATE_ESTAB, MIB_TCPROW_LH, MIB_TCPTABLE,
            SetTcpEntry,
        };
        if ips.is_empty() {
            return 0;
        }
        // u64 backing keeps the table 8-byte aligned; the size is re-queried if it grew meanwhile.
        let mut size: u32 = 0;
        let mut buf: Vec<u64> = Vec::new();
        let mut ok = false;
        for _ in 0..4 {
            let ptr = (!buf.is_empty()).then(|| buf.as_mut_ptr().cast::<MIB_TCPTABLE>());
            let rc = unsafe { GetTcpTable(ptr, &mut size, false) };
            if rc == 0 && !buf.is_empty() {
                ok = true;
                break;
            }
            if rc != ERROR_INSUFFICIENT_BUFFER.0 {
                return 0;
            }
            buf = vec![0u64; (size as usize).div_ceil(8) + 1];
        }
        if !ok {
            return 0;
        }
        let base = buf.as_ptr().cast::<u8>();
        let rows_off = std::mem::offset_of!(MIB_TCPTABLE, table);
        let row_sz = std::mem::size_of::<MIB_TCPROW_LH>();
        let cap = (buf.len() * 8).saturating_sub(rows_off) / row_sz;
        // SAFETY: `dwNumEntries` is the first u32 of the table GetTcpTable just filled; the row
        // count is clamped to what fits in `buf`, and rows are plain-old-data.
        let n = (unsafe { base.cast::<u32>().read() } as usize).min(cap);
        let rows = unsafe { std::slice::from_raw_parts(base.add(rows_off).cast::<MIB_TCPROW_LH>(), n) };
        let mut dropped = 0;
        for row in rows {
            // SAFETY: both union members are the same 4-byte state value.
            let state = unsafe { row.Anonymous.dwState };
            if state != MIB_TCP_STATE_ESTAB.0 as u32 {
                continue;
            }
            // dwRemoteAddr holds the in_addr bytes in network order.
            if !ips.contains(&std::net::Ipv4Addr::from(row.dwRemoteAddr.to_ne_bytes())) {
                continue;
            }
            let mut kill = *row;
            kill.Anonymous.State = MIB_TCP_STATE_DELETE_TCB;
            if unsafe { SetTcpEntry(&kill) } == 0 {
                dropped += 1;
            }
        }
        dropped
    }

    const CHROMIUM_POLICY_KEYS: [&str; 2] = [
        r"SOFTWARE\Policies\Google\Chrome",
        r"SOFTWARE\Policies\Microsoft\Edge",
    ];
    const FIREFOX_DOH_KEY: &str = r"SOFTWARE\Policies\Mozilla\Firefox\DNSOverHTTPS";

    fn policy_dword(subkey: &str, name: &str, value: u32, on: bool) {
        use windows::Win32::System::Registry::{RegDeleteKeyValueW, RegSetKeyValueW};
        let (wsub, wname) = (wide(subkey), wide(name));
        unsafe {
            if on {
                let data = value.to_le_bytes();
                let _ = RegSetKeyValueW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(wsub.as_ptr()),
                    PCWSTR(wname.as_ptr()),
                    REG_DWORD.0,
                    Some(data.as_ptr().cast()),
                    4,
                );
                return;
            }
            let mut cur: u32 = 0;
            let mut cb: u32 = 4;
            let st = RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wsub.as_ptr()),
                PCWSTR(wname.as_ptr()),
                RRF_RT_REG_DWORD,
                None,
                Some((&mut cur as *mut u32).cast()),
                Some(&mut cb),
            );
            if st.is_ok() && cur == value {
                let _ = RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, PCWSTR(wsub.as_ptr()), PCWSTR(wname.as_ptr()));
            }
        }
    }

    fn policy_sz(subkey: &str, name: &str, value: &str, on: bool) {
        use windows::Win32::System::Registry::{REG_SZ, RRF_RT_REG_SZ, RegDeleteKeyValueW, RegSetKeyValueW};
        let (wsub, wname, wval) = (wide(subkey), wide(name), wide(value));
        unsafe {
            if on {
                let _ = RegSetKeyValueW(
                    HKEY_LOCAL_MACHINE,
                    PCWSTR(wsub.as_ptr()),
                    PCWSTR(wname.as_ptr()),
                    REG_SZ.0,
                    Some(wval.as_ptr().cast()),
                    (wval.len() * 2) as u32,
                );
                return;
            }
            let mut cur = [0u16; 16];
            let mut cb: u32 = (cur.len() * 2) as u32;
            let st = RegGetValueW(
                HKEY_LOCAL_MACHINE,
                PCWSTR(wsub.as_ptr()),
                PCWSTR(wname.as_ptr()),
                RRF_RT_REG_SZ,
                None,
                Some(cur.as_mut_ptr().cast()),
                Some(&mut cb),
            );
            let len = (cb as usize / 2).saturating_sub(1).min(cur.len());
            if st.is_ok() && String::from_utf16_lossy(&cur[..len]) == value {
                let _ = RegDeleteKeyValueW(HKEY_LOCAL_MACHINE, PCWSTR(wsub.as_ptr()), PCWSTR(wname.as_ptr()));
            }
        }
    }

    pub fn set_browser_site_block_policies_win(on: bool) {
        for key in CHROMIUM_POLICY_KEYS {
            policy_dword(key, "QuicAllowed", 0, on);
            policy_sz(key, "DnsOverHttpsMode", "off", on);
        }
        policy_dword(FIREFOX_DOH_KEY, "Enabled", 0, on);
    }

    pub fn set_udp_rcvbuf_win(sock: &tokio::net::UdpSocket, bytes: i32) {
        let raw = sock.as_raw_socket() as usize;
        let val = bytes.to_ne_bytes();
        unsafe {
            let _ = setsockopt(SOCKET(raw), SOL_SOCKET, SO_RCVBUF, Some(&val));
        }
    }

    fn default_meta_frame_end() -> bool {
        true
    }

    #[derive(serde::Serialize)]
    struct RemoteTilesPipeMetaRef<'a> {
        seq: u64,
        screen_w: u16,
        screen_h: u16,
        cursor: Option<RemoteCursor>,
        tiles: &'a [elab_proto::remote::RemoteTile],
        frame_end: bool,
        h264: bool,
        keyframe: bool,
    }

    /// Hard cap on a single IPC message over the local named pipe (OWASP A04).
    const MAX_PIPE_LINE_BYTES: u64 = 4 * 1024 * 1024;
    const PIPE_BIN_SHOW_TILE: u8 = 0x01;
    const PIPE_BIN_REMOTE_TILES: u8 = 0x02;
    const PIPE_BIN_SHOW_COMMIT: u8 = 0x03;
    const PIPE_BIN_SHOW_H264: u8 = 0x04;
    const MAX_PIPE_META_BYTES: usize = 64 * 1024;
    const MAX_PIPE_H264_BYTES: usize = 1024 * 1024;

    #[derive(serde::Serialize, serde::Deserialize)]
    struct RemoteTilesPipeMeta {
        seq: u64,
        screen_w: u16,
        screen_h: u16,
        #[serde(default)]
        cursor: Option<RemoteCursor>,
        tiles: Vec<elab_proto::remote::RemoteTile>,
        #[serde(default = "default_meta_frame_end")]
        frame_end: bool,
        #[serde(default)]
        h264: bool,
        #[serde(default)]
        keyframe: bool,
    }

    /// Reads one newline-delimited UTF-8 line from a buffered pipe reader, rejecting lines over
    /// `MAX_PIPE_LINE_BYTES` so corrupted or hostile IPC traffic cannot trigger unbounded OOM.
    fn read_pipe_line_bounded<R: BufRead>(rd: &mut R, out: &mut String) -> std::io::Result<usize> {
        out.clear();
        let n = rd.take(MAX_PIPE_LINE_BYTES + 1).read_line(out)?;
        if n as u64 > MAX_PIPE_LINE_BYTES {
            out.clear();
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "IPC satırı 4 MB sınırını aştı",
            ));
        }
        Ok(n)
    }

    /// Writes a `PipeCommand` to the named pipe using a zero-Base64 binary fast-path for
    /// `ShowTile` and newline-delimited JSON for control commands.
    pub(super) fn write_pipe_command<W: Write>(wr: &mut W, cmd: &PipeCommand) -> std::io::Result<()> {
        if let PipeCommand::ShowTile { x, y, w, h, bgra } = cmd {
            if bgra.len() > elab_stream::MAX_TILE_BGRA_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "ShowTile boyutu sınırı aştı",
                ));
            }
            let mut hdr = [0u8; 13];
            hdr[0] = PIPE_BIN_SHOW_TILE;
            hdr[1..3].copy_from_slice(&x.to_be_bytes());
            hdr[3..5].copy_from_slice(&y.to_be_bytes());
            hdr[5..7].copy_from_slice(&w.to_be_bytes());
            hdr[7..9].copy_from_slice(&h.to_be_bytes());
            hdr[9..13].copy_from_slice(&(bgra.len() as u32).to_be_bytes());
            wr.write_all(&hdr)?;
            wr.write_all(bgra)
        } else if matches!(cmd, PipeCommand::ShowCommit) {
            wr.write_all(&[PIPE_BIN_SHOW_COMMIT])
        } else if let PipeCommand::ShowH264 { is_keyframe, data } = cmd {
            if data.len() > MAX_PIPE_H264_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "ShowH264 boyutu sınırı aştı",
                ));
            }
            let mut hdr = [0u8; 6];
            hdr[0] = PIPE_BIN_SHOW_H264;
            hdr[1] = u8::from(*is_keyframe);
            hdr[2..6].copy_from_slice(&(data.len() as u32).to_be_bytes());
            wr.write_all(&hdr)?;
            wr.write_all(data)
        } else if let Ok(line) = serde_json::to_string(cmd) {
            writeln!(wr, "{line}")
        } else {
            Ok(())
        }
    }

    /// Reads one `PipeCommand` from the named pipe (binary fast-path or bounded JSON line).
    pub(super) fn read_pipe_command_bounded<R: BufRead>(
        rd: &mut R,
        line_buf: &mut String,
    ) -> std::io::Result<Option<PipeCommand>> {
        let peek = rd.fill_buf()?;
        if peek.is_empty() {
            return Ok(None);
        }
        if peek[0] == PIPE_BIN_SHOW_COMMIT {
            rd.consume(1);
            return Ok(Some(PipeCommand::ShowCommit));
        }
        if peek[0] == PIPE_BIN_SHOW_H264 {
            rd.consume(1);
            let mut hdr = [0u8; 5];
            rd.read_exact(&mut hdr)?;
            let is_keyframe = hdr[0] != 0;
            let len = u32::from_be_bytes([hdr[1], hdr[2], hdr[3], hdr[4]]) as usize;
            if len > MAX_PIPE_H264_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "ShowH264 çerçevesi sınırı aştı",
                ));
            }
            let mut data = vec![0u8; len];
            rd.read_exact(&mut data)?;
            return Ok(Some(PipeCommand::ShowH264 { is_keyframe, data }));
        }
        if peek[0] == PIPE_BIN_SHOW_TILE {
            rd.consume(1);
            let mut hdr = [0u8; 12];
            rd.read_exact(&mut hdr)?;
            let x = u16::from_be_bytes([hdr[0], hdr[1]]);
            let y = u16::from_be_bytes([hdr[2], hdr[3]]);
            let w = u16::from_be_bytes([hdr[4], hdr[5]]);
            let h = u16::from_be_bytes([hdr[6], hdr[7]]);
            let len = u32::from_be_bytes([hdr[8], hdr[9], hdr[10], hdr[11]]) as usize;
            if len > elab_stream::MAX_TILE_BGRA_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "ShowTile çerçevesi sınırı aştı",
                ));
            }
            let mut bgra = vec![0u8; len];
            rd.read_exact(&mut bgra)?;
            Ok(Some(PipeCommand::ShowTile { x, y, w, h, bgra }))
        } else {
            let n = read_pipe_line_bounded(rd, line_buf)?;
            if n == 0 {
                return Ok(None);
            }
            match serde_json::from_str::<PipeCommand>(line_buf.trim()) {
                Ok(cmd) => Ok(Some(cmd)),
                Err(_) => Ok(Some(PipeCommand::Ping)),
            }
        }
    }

    /// Writes a `PipeReply` to the named pipe using a zero-Base64 binary fast-path for
    /// `RemoteTiles` and newline-delimited JSON for control replies.
    pub(super) fn write_pipe_reply<W: Write>(wr: &mut W, reply: &PipeReply) -> std::io::Result<()> {
        if let PipeReply::RemoteTiles {
            seq,
            screen_w,
            screen_h,
            cursor,
            tiles,
            payload,
            frame_end,
            h264,
            keyframe,
        } = reply
        {
            if payload.len() as u64 > MAX_PIPE_LINE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "RemoteTiles payload sınırı aştı",
                ));
            }
            let meta = serde_json::to_vec(&RemoteTilesPipeMetaRef {
                seq: *seq,
                screen_w: *screen_w,
                screen_h: *screen_h,
                cursor: *cursor,
                tiles: tiles.as_slice(),
                frame_end: *frame_end,
                h264: *h264,
                keyframe: *keyframe,
            })
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            if meta.len() > MAX_PIPE_META_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidInput,
                    "RemoteTiles başlığı sınırı aştı",
                ));
            }
            let mut hdr = [0u8; 9];
            hdr[0] = PIPE_BIN_REMOTE_TILES;
            hdr[1..5].copy_from_slice(&(meta.len() as u32).to_be_bytes());
            hdr[5..9].copy_from_slice(&(payload.len() as u32).to_be_bytes());
            wr.write_all(&hdr)?;
            wr.write_all(&meta)?;
            wr.write_all(payload)
        } else if let Ok(line) = serde_json::to_string(reply) {
            writeln!(wr, "{line}")
        } else {
            Ok(())
        }
    }

    /// Reads one `PipeReply` from the named pipe (binary fast-path or bounded JSON line).
    pub(super) fn read_pipe_reply_bounded<R: BufRead>(
        rd: &mut R,
        line_buf: &mut String,
    ) -> std::io::Result<Option<PipeReply>> {
        let peek = rd.fill_buf()?;
        if peek.is_empty() {
            return Ok(None);
        }
        if peek[0] == PIPE_BIN_REMOTE_TILES {
            rd.consume(1);
            let mut hdr = [0u8; 8];
            rd.read_exact(&mut hdr)?;
            let meta_len = u32::from_be_bytes([hdr[0], hdr[1], hdr[2], hdr[3]]) as usize;
            let payload_len = u32::from_be_bytes([hdr[4], hdr[5], hdr[6], hdr[7]]) as usize;
            if meta_len > MAX_PIPE_META_BYTES || (payload_len as u64) > MAX_PIPE_LINE_BYTES {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "RemoteTiles çerçevesi sınırı aştı",
                ));
            }
            let mut meta_bytes = vec![0u8; meta_len];
            rd.read_exact(&mut meta_bytes)?;
            let mut payload = vec![0u8; payload_len];
            rd.read_exact(&mut payload)?;
            let meta: RemoteTilesPipeMeta = serde_json::from_slice(&meta_bytes)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            Ok(Some(PipeReply::RemoteTiles {
                seq: meta.seq,
                screen_w: meta.screen_w,
                screen_h: meta.screen_h,
                cursor: meta.cursor,
                tiles: meta.tiles,
                payload,
                frame_end: meta.frame_end,
                h264: meta.h264,
                keyframe: meta.keyframe,
            }))
        } else {
            let n = read_pipe_line_bounded(rd, line_buf)?;
            if n == 0 {
                return Ok(None);
            }
            match serde_json::from_str::<PipeReply>(line_buf.trim()) {
                Ok(reply) => Ok(Some(reply)),
                Err(_) => Ok(Some(PipeReply::Ok)),
            }
        }
    }

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(std::iter::once(0)).collect()
    }

    // -------------------------------------------------------------------------
    // 1) Real Windows Service Control Manager (SCM) lifecycle
    // -------------------------------------------------------------------------

    pub fn is_service_stopping_win() -> bool {
        SERVICE_STOP.load(Ordering::Acquire)
    }

    pub fn active_user_profile_dir_win() -> Result<PathBuf, String> {
        const MAX_PROFILE_DIR_CHARS: u32 = 32_768;
        unsafe {
            let session_id = WTSGetActiveConsoleSessionId();
            if session_id == u32::MAX {
                return Err("oturum açmış kullanıcı yok".into());
            }
            let mut raw_token = HANDLE::default();
            if let Err(e) = WTSQueryUserToken(session_id, &mut raw_token) {
                if e.code() == ERROR_NO_TOKEN.to_hresult()
                    || e.code() == ERROR_NOT_FOUND.to_hresult()
                {
                    return Err("oturum açmış kullanıcı yok".into());
                }
                return Err(format!("WTSQueryUserToken başarısız: {e}"));
            }
            if raw_token.is_invalid() {
                return Err("oturum açmış kullanıcı yok".into());
            }
            let mut len: u32 = 0;
            let _ = GetUserProfileDirectoryW(raw_token, Some(PWSTR::null()), &mut len);
            if len == 0 || len > MAX_PROFILE_DIR_CHARS {
                let _ = CloseHandle(raw_token);
                return Err("kullanıcı profili dizini boyutu alınamadı".into());
            }
            let mut buf = vec![0u16; len as usize];
            let res = GetUserProfileDirectoryW(raw_token, Some(PWSTR(buf.as_mut_ptr())), &mut len);
            let _ = CloseHandle(raw_token);
            res.map_err(|e| format!("GetUserProfileDirectoryW başarısız: {e}"))?;
            let nul_pos = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
            if nul_pos == 0 {
                return Err("kullanıcı profili dizini boş".into());
            }
            use std::os::windows::ffi::OsStringExt;
            Ok(PathBuf::from(std::ffi::OsString::from_wide(&buf[..nul_pos])))
        }
    }

    unsafe extern "system" fn service_ctrl_handler(
        ctrl: u32,
        _event_type: u32,
        _event_data: *mut std::ffi::c_void,
        _context: *mut std::ffi::c_void,
    ) -> u32 {
        let handle = SERVICE_STATUS_HANDLE(SERVICE_STATUS_HANDLE_RAW.load(Ordering::SeqCst) as *mut _);
        match ctrl {
            SERVICE_CONTROL_STOP | SERVICE_CONTROL_SHUTDOWN => {
                signal_service_stop_win();
                let st = SERVICE_STATUS {
                    dwServiceType: SERVICE_WIN32_OWN_PROCESS,
                    dwCurrentState: SERVICE_STOP_PENDING,
                    dwControlsAccepted: 0,
                    dwWin32ExitCode: 0,
                    dwServiceSpecificExitCode: 0,
                    dwCheckPoint: 1,
                    dwWaitHint: 3000,
                };
                let _ = unsafe { SetServiceStatus(handle, &st) };
                0
            }
            SERVICE_CONTROL_INTERROGATE => 0,
            _ => 0,
        }
    }

    /// Restricts a process handle's DACL so only `LocalSystem` (`SY`) holds `PROCESS_TERMINATE`,
    /// `PROCESS_SUSPEND_RESUME`, `PROCESS_VM_WRITE`, and `WRITE_DAC`; `Administrators` (`BA`) and
    /// `Interactive Users` (`IU`) receive read-only query/sync rights (`0x00101000`), blocking
    /// Task Manager "End Task" and `taskkill /F` while keeping service-controlled updates/shutdown working.
    /// The `OWNER RIGHTS` (`OW`) ACE removes the owner's implicit `WRITE_DAC`: the helper runs with
    /// the student's token, so without it the student could rewrite this DACL and kill the helper.
    unsafe fn harden_process_dacl(proc_handle: HANDLE) {
        let sddl = wide("D:P(A;;GA;;;SY)(A;;0x00101000;;;BA)(A;;0x00101000;;;IU)(A;;0x00101000;;;OW)");
        let mut psd = PSECURITY_DESCRIPTOR::default();
        let ok = unsafe {
            ConvertStringSecurityDescriptorToSecurityDescriptorW(
                PCWSTR(sddl.as_ptr()),
                SDDL_REVISION_1,
                &mut psd,
                None,
            )
            .is_ok()
        };
        if !ok || psd.0.is_null() {
            return;
        }
        let mut dacl_present = windows::Win32::Foundation::BOOL(0);
        let mut p_dacl: *mut ACL = std::ptr::null_mut();
        let mut dacl_defaulted = windows::Win32::Foundation::BOOL(0);
        if unsafe {
            GetSecurityDescriptorDacl(psd, &mut dacl_present, &mut p_dacl, &mut dacl_defaulted)
        }
        .is_ok()
            && dacl_present.as_bool()
            && !p_dacl.is_null()
        {
            let _ = unsafe {
                SetSecurityInfo(
                    proc_handle,
                    SE_KERNEL_OBJECT,
                    DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
                    None,
                    None,
                    Some(p_dacl),
                    None,
                )
            };
        }
        unsafe {
            let _ = LocalFree(Some(HLOCAL(psd.0)));
        }
    }

    unsafe extern "system" fn service_main(_argc: u32, _argv: *mut PWSTR) {
        unsafe {
            harden_process_dacl(GetCurrentProcess());
        }
        // Configure 1s automatic SCM recovery so the service restarts immediately if killed.
        let _ = std::process::Command::new("sc.exe")
            .args([
                "failure",
                "ELabIstemci",
                "reset=",
                "0",
                "actions=",
                "restart/1000/restart/1000/restart/1000",
            ])
            .output();
        let svc_name = wide("ELabIstemci");
        let Ok(handle) = (unsafe {
            RegisterServiceCtrlHandlerExW(
                PCWSTR(svc_name.as_ptr()),
                Some(service_ctrl_handler),
                None,
            )
        }) else {
            return;
        };
        SERVICE_STATUS_HANDLE_RAW.store(handle.0 as isize, Ordering::SeqCst);

        let mut st = SERVICE_STATUS {
            dwServiceType: SERVICE_WIN32_OWN_PROCESS,
            dwCurrentState: SERVICE_START_PENDING,
            dwControlsAccepted: 0,
            dwWin32ExitCode: 0,
            dwServiceSpecificExitCode: 0,
            dwCheckPoint: 1,
            dwWaitHint: 5000,
        };
        let _ = unsafe { SetServiceStatus(handle, &st) };

        st.dwCurrentState = SERVICE_RUNNING;
        st.dwControlsAccepted = SERVICE_ACCEPT_STOP | SERVICE_ACCEPT_SHUTDOWN;
        st.dwCheckPoint = 0;
        st.dwWaitHint = 0;
        let _ = unsafe { SetServiceStatus(handle, &st) };

        let entry = SERVICE_ENTRY.lock().ok().and_then(|mut g| g.take());
        if let Some(f) = entry {
            f();
        }

        st.dwCurrentState = SERVICE_STOPPED;
        st.dwControlsAccepted = 0;
        let _ = unsafe { SetServiceStatus(handle, &st) };
    }

    pub fn run_service_dispatcher<F>(entry: F) -> Result<(), String>
    where
        F: FnOnce() + Send + 'static,
    {
        if let Ok(mut g) = SERVICE_ENTRY.lock() {
            *g = Some(Box::new(entry));
        }
        let mut svc_name = wide("ELabIstemci");
        let table = [
            SERVICE_TABLE_ENTRYW {
                lpServiceName: PWSTR(svc_name.as_mut_ptr()),
                lpServiceProc: Some(service_main),
            },
            SERVICE_TABLE_ENTRYW {
                lpServiceName: PWSTR::null(),
                lpServiceProc: None,
            },
        ];

        match unsafe { StartServiceCtrlDispatcherW(table.as_ptr()) } {
            Ok(()) => Ok(()),
            Err(e) if e.code() == ERROR_FAILED_SERVICE_CONTROLLER_CONNECT.to_hresult() => {
                // Started directly from an interactive console — run entry directly
                if let Some(f) = SERVICE_ENTRY.lock().ok().and_then(|mut g| g.take()) {
                    f();
                }
                Ok(())
            }
            Err(e) => Err(format!("StartServiceCtrlDispatcherW başarısız: {e}")),
        }
    }

    // -------------------------------------------------------------------------
    // 2) Session 0 Helper Supervisor + PID-Verified Named Pipe Server
    // -------------------------------------------------------------------------

    pub fn has_active_console_session() -> bool {
        unsafe { WTSGetActiveConsoleSessionId() != u32::MAX }
    }

    pub fn start_pipe_and_supervisor_win(
        exe_path: PathBuf,
        pipe: Arc<UiPipeHandle>,
    ) -> std::thread::JoinHandle<()> {
        pipe.set_service_mode(true);
        // Thread A: Keep user-session UI helper alive inside the active console session (2s respawn).
        // Waits on `[proc_handle, stop_event]` via `WaitForMultipleObjects` so `SERVICE_CONTROL_STOP`
        // terminates the helper immediately and never orphans a topmost lock window or locks
        // `elab-client.old.exe` during upgrades.
        let sup_pipe = pipe.clone();
        let sup_exe = exe_path.clone();
        let _ = get_or_create_stop_event();
        let sup_handle = std::thread::spawn(move || {
            let stop_ev = get_or_create_stop_event();
            // Bind every spawned helper to a kill-on-close Job Object so if the service is ever
            // force-killed (Task Manager / crash), the Windows kernel immediately terminates the
            // helper too — preventing orphan helper accumulation across restarts.
            let helper_job: HANDLE = unsafe {
                match CreateJobObjectW(None, PCWSTR::null()) {
                    Ok(job) => {
                        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                        let _ = SetInformationJobObject(
                            job,
                            JobObjectExtendedLimitInformation,
                            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                        );
                        job
                    }
                    Err(_) => HANDLE::default(),
                }
            };
            loop {
                if SERVICE_STOP.load(Ordering::Relaxed) {
                    break;
                }
                if let Ok((pid, proc_handle, spawned_session)) = spawn_helper_with_handle(&sup_exe, false) {
                    if !helper_job.0.is_null() {
                        unsafe {
                            let _ = AssignProcessToJobObject(helper_job, proc_handle);
                        }
                    }
                    sup_pipe.set_expected_helper_pid(Some(pid));
                    unsafe {
                        loop {
                            let w = if !stop_ev.0.is_null() {
                                let handles = [proc_handle, stop_ev];
                                WaitForMultipleObjects(&handles, false, 1000)
                            } else {
                                WaitForSingleObject(proc_handle, 1000)
                            };
                            if w == WAIT_OBJECT_0 {
                                break;
                            }
                            let cur_session = WTSGetActiveConsoleSessionId();
                            if SERVICE_STOP.load(Ordering::Relaxed) || cur_session != spawned_session {
                                let _ = TerminateProcess(proc_handle, 0);
                                let _ = WaitForSingleObject(proc_handle, 2000);
                                break;
                            }
                        }
                        let _ = CloseHandle(proc_handle);
                    }
                    sup_pipe.set_expected_helper_pid(None);
                }
                if SERVICE_STOP.load(Ordering::Relaxed) {
                    break;
                }
                if !stop_ev.0.is_null() {
                    let _ = unsafe { WaitForSingleObject(stop_ev, 2000) };
                } else {
                    std::thread::sleep(Duration::from_secs(2));
                }
            }
            if !helper_job.0.is_null() {
                unsafe {
                    let _ = CloseHandle(helper_job);
                }
            }
        });

        let active_helper_pid = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let rep_active_pid = active_helper_pid.clone();
        let sup_pipe_wake = pipe.clone();

        /// Creates a single-instance named pipe with an explicit SDDL DACL:
        /// `SY` (LocalSystem) gets Full Control; `IU` (Interactive User) gets only Read/Write
        /// (`GRGW`, never `FILE_CREATE_PIPE_INSTANCE` or `WRITE_DAC`), paired with
        /// `FILE_FLAG_FIRST_PIPE_INSTANCE`, `PIPE_REJECT_REMOTE_CLIENTS`, and
        /// `GetNamedPipeClientProcessId == expected_helper_pid` (OWASP A01).
        unsafe fn create_ui_pipe(
            pipe_name: &[u16],
            access: windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
        ) -> HANDLE {
            let sddl = wide("D:(A;;GA;;;SY)(A;;GRGW;;;IU)");
            let mut psd = PSECURITY_DESCRIPTOR::default();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR(sddl.as_ptr()),
                    SDDL_REVISION_1,
                    &mut psd,
                    None,
                )
                .is_ok()
            };
            if !ok || psd.0.is_null() {
                return INVALID_HANDLE_VALUE;
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd.0,
                bInheritHandle: false.into(),
            };
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(pipe_name.as_ptr()),
                    access | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE
                        | PIPE_READMODE_BYTE
                        | PIPE_WAIT
                        | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    65536,
                    65536,
                    0,
                    Some(&sa),
                )
            };
            unsafe {
                let _ = LocalFree(Some(HLOCAL(psd.0)));
            }
            handle
        }

        // Thread B1: Unidirectional outbound command pipe (Service -> Helper), PID-verified
        let cmd_pipe = pipe.clone();
        let cmd_active_pid = active_helper_pid.clone();
        std::thread::spawn(move || {
            let pipe_name = wide(UI_CMD_PIPE);
            loop {
                if SERVICE_STOP.load(Ordering::Relaxed) {
                    break;
                }
                let h = unsafe { create_ui_pipe(&pipe_name, PIPE_ACCESS_OUTBOUND) };
                if h == INVALID_HANDLE_VALUE {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let connected = match unsafe { ConnectNamedPipe(h, None) } {
                    Ok(()) => true,
                    Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                    Err(_) => false,
                };
                if !connected {
                    unsafe { let _ = CloseHandle(h); }
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                let mut client_pid = 0u32;
                let pid_ok = unsafe { GetNamedPipeClientProcessId(h, &mut client_pid) }.is_ok()
                    && verify_pipe_client_pid(client_pid, cmd_pipe.expected_helper_pid());
                if !pid_ok {
                    unsafe {
                        let _ = DisconnectNamedPipe(h);
                        let _ = CloseHandle(h);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }

                cmd_active_pid.store(client_pid, Ordering::Release);
                let raw_file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
                let mut file = BufWriter::with_capacity(64 * 1024, raw_file);
                cmd_pipe.replay_sticky_state();
                while !SERVICE_STOP.load(Ordering::Relaxed)
                    && cmd_active_pid.load(Ordering::Acquire) == client_pid
                {
                    let cmds = cmd_pipe.wait_drain_queued(Duration::from_millis(250));
                    if cmds.is_empty() {
                        continue;
                    }
                    let mut broken = false;
                    let mut wrote_any = false;
                    for cmd in cmds {
                        match write_pipe_command(&mut file, &cmd) {
                            Ok(()) => wrote_any = true,
                            // Pre-write validation failure (0 bytes sent): drop bad frame, keep pipe alive.
                            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
                            Err(_) => {
                                broken = true;
                                break;
                            }
                        }
                    }
                    if broken || (wrote_any && file.flush().is_err()) {
                        break;
                    }
                }
            }
        });

        // Thread B2: Unidirectional inbound reply pipe (Helper -> Service), PID-verified
        std::thread::spawn(move || {
            let pipe_name = wide(UI_REP_PIPE);
            loop {
                if SERVICE_STOP.load(Ordering::Relaxed) {
                    break;
                }
                let h = unsafe { create_ui_pipe(&pipe_name, PIPE_ACCESS_INBOUND) };
                if h == INVALID_HANDLE_VALUE {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let connected = match unsafe { ConnectNamedPipe(h, None) } {
                    Ok(()) => true,
                    Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                    Err(_) => false,
                };
                if !connected {
                    unsafe { let _ = CloseHandle(h); }
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                let mut client_pid = 0u32;
                let pid_ok = unsafe { GetNamedPipeClientProcessId(h, &mut client_pid) }.is_ok()
                    && verify_pipe_client_pid(client_pid, sup_pipe_wake.expected_helper_pid());
                if !pid_ok {
                    unsafe {
                        let _ = DisconnectNamedPipe(h);
                        let _ = CloseHandle(h);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }

                let read_file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
                let mut rd = BufReader::new(read_file);
                let mut resp_line = String::new();
                while let Ok(Some(reply)) = read_pipe_reply_bounded(&mut rd, &mut resp_line) {
                    match reply {
                        PipeReply::ThumbB64 { jpeg_b64 } => {
                            if let Ok(bytes) = B64.decode(jpeg_b64.as_bytes()) {
                                sup_pipe_wake.store_thumb_jpeg(bytes);
                            }
                        }
                        PipeReply::ForegroundApp { display_name } => {
                            sup_pipe_wake.store_fg_app(display_name);
                        }
                        PipeReply::EmergencyUnlockRequest { password, action } => {
                            sup_pipe_wake.push_emergency_request(password, action);
                        }
                        PipeReply::RemoteTiles {
                            seq,
                            screen_w,
                            screen_h,
                            cursor,
                            tiles,
                            payload,
                            frame_end,
                            h264,
                            keyframe,
                        } => {
                            sup_pipe_wake.push_remote_tiles(RemoteTilesReply {
                                seq,
                                screen_w,
                                screen_h,
                                cursor,
                                tiles,
                                payload,
                                frame_end,
                                h264,
                                keyframe,
                            });
                        }
                        PipeReply::RemoteStatus { ok, message } => {
                            sup_pipe_wake.push_remote_status(ok, message);
                        }
                        _ => {}
                    }
                }
                // Helper disconnected/died: wake the outbound command pipe only if this PID is
                // still the active helper (never tear down a freshly spawned replacement helper).
                if rep_active_pid
                    .compare_exchange(client_pid, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    sup_pipe_wake.notify_pending();
                }
            }
        });

        // Thread C1..C3: On-demand LocalSystem UAC / Winlogon secure-desktop worker + pipes.
        // Only spawns while a remote session is active; terminates immediately on RemoteStop.
        let sec_exe = exe_path;
        let sec_sup_pipe = pipe.clone();
        std::thread::spawn(move || {
            let stop_ev = get_or_create_stop_event();
            let sec_job: HANDLE = unsafe {
                match CreateJobObjectW(None, PCWSTR::null()) {
                    Ok(job) => {
                        let mut info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION::default();
                        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                        let _ = SetInformationJobObject(
                            job,
                            JobObjectExtendedLimitInformation,
                            (&info as *const JOBOBJECT_EXTENDED_LIMIT_INFORMATION).cast(),
                            std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                        );
                        job
                    }
                    Err(_) => HANDLE::default(),
                }
            };
            loop {
                if SERVICE_STOP.load(Ordering::Relaxed) {
                    break;
                }
                if !sec_sup_pipe.is_remote_active() {
                    if !stop_ev.0.is_null() {
                        let _ = unsafe { WaitForSingleObject(stop_ev, 60) };
                    } else {
                        std::thread::sleep(Duration::from_millis(60));
                    }
                    continue;
                }
                if let Ok((pid, proc_handle, thread_handle, spawned_session)) =
                    spawn_secure_desktop_worker(&sec_exe)
                {
                    if !sec_job.0.is_null() {
                        unsafe {
                            let _ = AssignProcessToJobObject(sec_job, proc_handle);
                        }
                    }
                    // Register expected PID BEFORE resuming the worker thread so its first
                    // SECURE_CMD_PIPE / SECURE_REP_PIPE connect never races against `None`.
                    sec_sup_pipe.set_expected_secure_pid(Some(pid));
                    unsafe {
                        let _ = ResumeThread(thread_handle);
                        let _ = CloseHandle(thread_handle);
                        loop {
                            let w = if !stop_ev.0.is_null() {
                                let handles = [proc_handle, stop_ev];
                                WaitForMultipleObjects(&handles, false, 200)
                            } else {
                                WaitForSingleObject(proc_handle, 200)
                            };
                            if w == WAIT_OBJECT_0 {
                                break;
                            }
                            let cur_session = WTSGetActiveConsoleSessionId();
                            if SERVICE_STOP.load(Ordering::Relaxed)
                                || !sec_sup_pipe.is_remote_active()
                                || cur_session != spawned_session
                            {
                                let _ = TerminateProcess(proc_handle, 0);
                                let _ = WaitForSingleObject(proc_handle, 1500);
                                break;
                            }
                        }
                        let _ = CloseHandle(proc_handle);
                    }
                    sec_sup_pipe.set_expected_secure_pid(None);
                } else {
                    std::thread::sleep(Duration::from_millis(400));
                }
            }
            if !sec_job.0.is_null() {
                unsafe {
                    let _ = CloseHandle(sec_job);
                }
            }
        });

        /// LocalSystem-only (`D:(A;;GA;;;SY)`) pipe: neither standard nor admin students can connect.
        unsafe fn create_system_only_pipe(
            pipe_name: &[u16],
            access: windows::Win32::Storage::FileSystem::FILE_FLAGS_AND_ATTRIBUTES,
        ) -> HANDLE {
            let sddl = wide("D:(A;;GA;;;SY)");
            let mut psd = PSECURITY_DESCRIPTOR::default();
            let ok = unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR(sddl.as_ptr()),
                    SDDL_REVISION_1,
                    &mut psd,
                    None,
                )
                .is_ok()
            };
            if !ok || psd.0.is_null() {
                return INVALID_HANDLE_VALUE;
            }
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: psd.0,
                bInheritHandle: false.into(),
            };
            let handle = unsafe {
                CreateNamedPipeW(
                    PCWSTR(pipe_name.as_ptr()),
                    access | FILE_FLAG_FIRST_PIPE_INSTANCE,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    1,
                    65536,
                    65536,
                    0,
                    Some(&sa),
                )
            };
            unsafe {
                let _ = LocalFree(Some(HLOCAL(psd.0)));
            }
            handle
        }

        let sec_active_pid = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let sec_cmd_pipe = pipe.clone();
        let sec_cmd_pid = sec_active_pid.clone();
        std::thread::spawn(move || {
            let pipe_name = wide(SECURE_CMD_PIPE);
            loop {
                if SERVICE_STOP.load(Ordering::Relaxed) {
                    break;
                }
                let h = unsafe { create_system_only_pipe(&pipe_name, PIPE_ACCESS_OUTBOUND) };
                if h == INVALID_HANDLE_VALUE {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let connected = match unsafe { ConnectNamedPipe(h, None) } {
                    Ok(()) => true,
                    Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                    Err(_) => false,
                };
                if !connected {
                    unsafe { let _ = CloseHandle(h); }
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                let mut client_pid = 0u32;
                let pid_ok = unsafe { GetNamedPipeClientProcessId(h, &mut client_pid) }.is_ok()
                    && verify_pipe_client_pid(client_pid, sec_cmd_pipe.expected_secure_pid());
                if !pid_ok {
                    unsafe {
                        let _ = DisconnectNamedPipe(h);
                        let _ = CloseHandle(h);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                sec_cmd_pid.store(client_pid, Ordering::Release);
                let raw_file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
                let mut file = BufWriter::with_capacity(64 * 1024, raw_file);
                sec_cmd_pipe.replay_secure_remote();
                while !SERVICE_STOP.load(Ordering::Relaxed)
                    && sec_cmd_pid.load(Ordering::Acquire) == client_pid
                {
                    let cmds = sec_cmd_pipe.wait_drain_secure_queued(Duration::from_millis(250));
                    if cmds.is_empty() {
                        continue;
                    }
                    let mut broken = false;
                    let mut wrote_any = false;
                    for cmd in cmds {
                        match write_pipe_command(&mut file, &cmd) {
                            Ok(()) => wrote_any = true,
                            Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {}
                            Err(_) => {
                                broken = true;
                                break;
                            }
                        }
                    }
                    if broken || (wrote_any && file.flush().is_err()) {
                        break;
                    }
                }
            }
        });

        let sec_rep_pipe = pipe;
        let sec_rep_pid = sec_active_pid;
        std::thread::spawn(move || {
            let pipe_name = wide(SECURE_REP_PIPE);
            loop {
                if SERVICE_STOP.load(Ordering::Relaxed) {
                    break;
                }
                let h = unsafe { create_system_only_pipe(&pipe_name, PIPE_ACCESS_INBOUND) };
                if h == INVALID_HANDLE_VALUE {
                    std::thread::sleep(Duration::from_secs(1));
                    continue;
                }
                let connected = match unsafe { ConnectNamedPipe(h, None) } {
                    Ok(()) => true,
                    Err(e) if e.code() == ERROR_PIPE_CONNECTED.to_hresult() => true,
                    Err(_) => false,
                };
                if !connected {
                    unsafe { let _ = CloseHandle(h); }
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                }
                let mut client_pid = 0u32;
                let pid_ok = unsafe { GetNamedPipeClientProcessId(h, &mut client_pid) }.is_ok()
                    && verify_pipe_client_pid(client_pid, sec_rep_pipe.expected_secure_pid());
                if !pid_ok {
                    unsafe {
                        let _ = DisconnectNamedPipe(h);
                        let _ = CloseHandle(h);
                    }
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let read_file = unsafe { std::fs::File::from_raw_handle(h.0 as RawHandle) };
                let mut rd = BufReader::new(read_file);
                let mut resp_line = String::new();
                while let Ok(Some(reply)) = read_pipe_reply_bounded(&mut rd, &mut resp_line) {
                    if let PipeReply::RemoteTiles {
                        seq,
                        screen_w,
                        screen_h,
                        cursor,
                        tiles,
                        payload,
                        frame_end,
                        h264,
                        keyframe,
                    } = reply
                    {
                        sec_rep_pipe.push_remote_tiles(RemoteTilesReply {
                            seq,
                            screen_w,
                            screen_h,
                            cursor,
                            tiles,
                            payload,
                            frame_end,
                            h264,
                            keyframe,
                        });
                    }
                }
                if sec_rep_pid
                    .compare_exchange(client_pid, 0, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok()
                {
                    sec_rep_pipe.notify_secure();
                }
            }
        });

        sup_handle
    }

    /// Spawns `elab-client.exe secure-desktop` suspended inside the active console session using a
    /// duplicated `LocalSystem` primary token bound to `winsta0\winlogon` so UAC prompts and the
    /// Windows Login / Lock (`LogonUI`) screen can be captured and controlled while a remote
    /// session is active. Caller must register `expected_secure_pid` and call `ResumeThread`.
    fn spawn_secure_desktop_worker(exe_path: &Path) -> Result<(u32, HANDLE, HANDLE, u32), String> {
        unsafe {
            let session_id = WTSGetActiveConsoleSessionId();
            if session_id == u32::MAX {
                return Err("aktif konsol oturumu yok".into());
            }
            let mut cur_token = HANDLE::default();
            OpenProcessToken(GetCurrentProcess(), TOKEN_ALL_ACCESS, &mut cur_token)
                .map_err(|e| format!("OpenProcessToken başarısız: {e}"))?;
            let mut dup_token = HANDLE::default();
            let dup_res = DuplicateTokenEx(
                cur_token,
                TOKEN_ALL_ACCESS,
                None,
                SecurityImpersonation,
                TokenPrimary,
                &mut dup_token,
            );
            let _ = CloseHandle(cur_token);
            dup_res.map_err(|e| format!("DuplicateTokenEx başarısız: {e}"))?;

            let set_res = SetTokenInformation(
                dup_token,
                TokenSessionId,
                (&session_id as *const u32).cast(),
                std::mem::size_of::<u32>() as u32,
            );
            if let Err(e) = set_res {
                let _ = CloseHandle(dup_token);
                return Err(format!("SetTokenInformation(TokenSessionId) başarısız: {e}"));
            }

            let mut cmdline = wide(&format!("\"{}\" secure-desktop", exe_path.display()));
            let mut desktop = wide(r"winsta0\winlogon");
            let si = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR(desktop.as_mut_ptr()),
                dwFlags: STARTF_USESHOWWINDOW,
                wShowWindow: SW_HIDE.0 as u16,
                ..Default::default()
            };
            let mut pi = PROCESS_INFORMATION::default();
            let res = CreateProcessAsUserW(
                Some(dup_token),
                PCWSTR::null(),
                Some(PWSTR(cmdline.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_NO_WINDOW | CREATE_SUSPENDED,
                None,
                PCWSTR::null(),
                &si,
                &mut pi,
            );
            let _ = CloseHandle(dup_token);
            res.map_err(|e| format!("CreateProcessAsUserW(secure-desktop) başarısız: {e}"))?;
            harden_process_dacl(pi.hProcess);
            let pid = pi.dwProcessId;
            Ok((pid, pi.hProcess, pi.hThread, session_id))
        }
    }

    /// Returns `true` iff the active input desktop is the normal interactive `Default` desktop.
    /// Used by the user-session `ui` helper so it pauses capture immediately during UAC / Lock /
    /// Winlogon instead of sending stale or black GDI frames over the `secure-desktop` worker.
    fn is_default_desktop_active() -> bool {
        unsafe {
            let Ok(hdesk) = OpenInputDesktop(
                Default::default(),
                false,
                DESKTOP_ACCESS_FLAGS(0x0001), // DESKTOP_READOBJECTS
            ) else {
                return false;
            };
            let mut name_buf = [0u16; 128];
            let mut needed = 0u32;
            let got_name = GetUserObjectInformationW(
                HANDLE(hdesk.0),
                UOI_NAME,
                Some(name_buf.as_mut_ptr().cast()),
                (name_buf.len() * 2) as u32,
                Some(&mut needed),
            )
            .is_ok();
            let _ = CloseDesktop(hdesk);
            if !got_name {
                return false;
            }
            let end = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
            let name = String::from_utf16_lossy(&name_buf[..end]);
            name.eq_ignore_ascii_case("Default")
        }
    }

    /// Returns `true` iff the active console input desktop is a non-Default secure desktop
    /// (e.g. `Winlogon` during UAC prompts or `Ctrl+Alt+Del`). Uses read-only `DESKTOP_READOBJECTS`
    /// without calling `SetThreadDesktop` (the worker process is already spawned on `winsta0\winlogon`,
    /// avoiding `ERROR_BUSY` when GDI DCs are active on the capture thread).
    fn is_input_desktop_secure() -> bool {
        unsafe {
            let Ok(hdesk) = OpenInputDesktop(
                Default::default(),
                false,
                DESKTOP_ACCESS_FLAGS(0x0001), // DESKTOP_READOBJECTS
            ) else {
                return false;
            };
            let mut name_buf = [0u16; 128];
            let mut needed = 0u32;
            let got_name = GetUserObjectInformationW(
                HANDLE(hdesk.0),
                UOI_NAME,
                Some(name_buf.as_mut_ptr().cast()),
                (name_buf.len() * 2) as u32,
                Some(&mut needed),
            )
            .is_ok();
            let _ = CloseDesktop(hdesk);
            if !got_name {
                return false;
            }
            let end = name_buf.iter().position(|&c| c == 0).unwrap_or(name_buf.len());
            let name = String::from_utf16_lossy(&name_buf[..end]);
            !name.is_empty() && !name.eq_ignore_ascii_case("Default")
        }
    }

    /// Best-effort attach of the calling thread to the current input desktop (used on fresh threads
    /// that own no GDI/USER objects, e.g. right before injecting input on Winlogon).
    fn try_attach_input_desktop() {
        unsafe {
            if let Ok(hdesk) = OpenInputDesktop(
                Default::default(),
                false,
                DESKTOP_ACCESS_FLAGS(0x01FF),
            ) {
                let _ = SetThreadDesktop(hdesk);
                let _ = CloseDesktop(hdesk);
            }
        }
    }

    /// `true` iff process `pid` runs as `NT AUTHORITY\SYSTEM` (S-1-5-18).
    fn process_is_local_system(pid: u32) -> bool {
        unsafe {
            let Ok(proc_h) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
                return false;
            };
            let mut tok = HANDLE::default();
            let tok_ok = OpenProcessToken(proc_h, TOKEN_QUERY, &mut tok).is_ok();
            let _ = CloseHandle(proc_h);
            if !tok_ok {
                return false;
            }
            // u64 storage keeps the TOKEN_USER header pointer-aligned.
            let mut buf = [0u64; 64];
            let mut ret_len = 0u32;
            let got = GetTokenInformation(
                tok,
                TokenUser,
                Some(buf.as_mut_ptr().cast()),
                std::mem::size_of_val(&buf) as u32,
                &mut ret_len,
            )
            .is_ok();
            let _ = CloseHandle(tok);
            if !got {
                return false;
            }
            let tu = &*(buf.as_ptr().cast::<TOKEN_USER>());
            IsWellKnownSid(tu.User.Sid, WinLocalSystemSid).as_bool()
        }
    }

    /// Opens a service-owned `SECURE_*_PIPE` from the LocalSystem worker. Pipe squatting defence
    /// (OWASP A01): the server end must be a LocalSystem process (a student process that grabbed
    /// the name between service pipe instances fails this), and `SECURITY_IDENTIFICATION` QoS stops
    /// any pipe server from impersonating this SYSTEM token.
    fn open_trusted_system_pipe(name: &str, write: bool) -> Option<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        const SECURITY_IDENTIFICATION: u32 = 1 << 16;
        let f = std::fs::OpenOptions::new()
            .read(!write)
            .write(write)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name)
            .ok()?;
        let mut server_pid = 0u32;
        unsafe { GetNamedPipeServerProcessId(HANDLE(f.as_raw_handle()), &mut server_pid) }.ok()?;
        process_is_local_system(server_pid).then_some(f)
    }

    /// Opens a service-owned `UI_*_PIPE` from the per-user helper. The helper runs with the
    /// student's token and cannot query a SYSTEM process token, so it checks the pipe server's
    /// session instead: the service lives in session 0, where a student process cannot run. This
    /// stops a student process that grabbed the name between service instances from feeding the
    /// helper (no `Lock`) or reading its replies (OWASP A01, pipe squatting).
    fn open_service_ui_pipe(name: &str, write: bool) -> Option<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        const SECURITY_IDENTIFICATION: u32 = 1 << 16;
        let f = std::fs::OpenOptions::new()
            .read(!write)
            .write(write)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name)
            .ok()?;
        let mut session = u32::MAX;
        unsafe { GetNamedPipeServerSessionId(HANDLE(f.as_raw_handle()), &mut session) }.ok()?;
        (session == 0).then_some(f)
    }

    /// On-demand `LocalSystem` worker for UAC / Winlogon secure-desktop capture and input injection.
    /// Spawned directly on `winsta0\winlogon`; idles at 0% CPU whenever the interactive user is on
    /// the normal `Default` desktop and takes over seamlessly the instant a UAC prompt appears.
    pub fn run_secure_desktop_worker_win() -> Result<(), String> {
        unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        }
        // Command reader thread (`SECURE_CMD_PIPE`)
        std::thread::spawn(|| {
            try_attach_input_desktop();
            loop {
                let Some(pipe_f) = open_trusted_system_pipe(SECURE_CMD_PIPE, false) else {
                    std::thread::sleep(Duration::from_millis(200));
                    continue;
                };
                let mut reader = BufReader::new(pipe_f);
                let mut line = String::new();
                while let Ok(Some(cmd)) = read_pipe_command_bounded(&mut reader, &mut line) {
                    match cmd {
                        PipeCommand::RemoteStart { control, max_fps } => {
                            REMOTE_CONTROL_ALLOWED.store(control, Ordering::SeqCst);
                            REMOTE_MAX_FPS.store(max_fps.clamp(1, 30), Ordering::SeqCst);
                            REMOTE_ACTIVE.store(true, Ordering::SeqCst);
                        }
                        PipeCommand::RemoteStop => {
                            REMOTE_ACTIVE.store(false, Ordering::SeqCst);
                            REMOTE_CONTROL_ALLOWED.store(false, Ordering::SeqCst);
                            std::process::exit(0);
                        }
                        PipeCommand::RemoteInput { event } if is_input_desktop_secure() => {
                            // Only inject input while the active input desktop is Winlogon/UAC;
                            // on Default desktop the normal user helper handles input.
                            try_attach_input_desktop();
                            inject_remote_input_win(&event);
                        }
                        _ => {}
                    }
                }
                std::thread::sleep(Duration::from_millis(200));
            }
        });

        // Capture + reply writer loop (`SECURE_REP_PIPE`).
        // Uses pure GDI + lossless zstd tiles on Winlogon (zero COM/Media Foundation dependency,
        // guaranteed first-frame delivery on UAC prompts).
        let mut surface: Option<RemoteGdiSurface> = None;
        let mut encoder = RemoteTileEncoder::new();
        let mut rep_writer: Option<BufWriter<std::fs::File>> = None;
        let mut was_secure = false;

        loop {
            if rep_writer.is_none()
                && let Some(f) = open_trusted_system_pipe(SECURE_REP_PIPE, true)
            {
                rep_writer = Some(BufWriter::with_capacity(64 * 1024, f));
            }
            if !REMOTE_ACTIVE.load(Ordering::Relaxed) {
                surface = None;
                encoder.reset();
                was_secure = false;
                std::thread::sleep(Duration::from_millis(60));
                continue;
            }
            if !is_input_desktop_secure() {
                if was_secure {
                    surface = None;
                    encoder.reset();
                    was_secure = false;
                }
                std::thread::sleep(Duration::from_millis(60));
                continue;
            }
            if !was_secure {
                // Entering Winlogon / LogonUI: release any stale GDI DC, attach to the active
                // Winlogon desktop handle, and force a full keyframe so the screen appears at once.
                surface = None;
                try_attach_input_desktop();
                encoder.reset();
                was_secure = true;
            }

            let mut pipe_broken = false;
            if let Some(wr) = rep_writer.as_mut() {
                match capture_virtual_screen_into(&mut surface) {
                    Ok(frame) => {
                        if let Ok(chunks) =
                            encoder.encode_frame(frame.width, frame.height, frame.bgra, frame.cursor)
                        {
                            for ch in chunks {
                                let reply = PipeReply::RemoteTiles {
                                    seq: ch.seq,
                                    screen_w: ch.screen_w,
                                    screen_h: ch.screen_h,
                                    cursor: ch.cursor,
                                    tiles: ch.tiles,
                                    payload: ch.payload,
                                    frame_end: ch.frame_end,
                                    h264: false,
                                    keyframe: false,
                                };
                                if write_pipe_reply(wr, &reply).is_err() {
                                    pipe_broken = true;
                                    break;
                                }
                            }
                            if !pipe_broken && wr.flush().is_err() {
                                pipe_broken = true;
                            }
                        }
                    }
                    Err(_) => {
                        surface = None;
                        try_attach_input_desktop();
                    }
                }
            } else {
                std::thread::sleep(Duration::from_millis(60));
                continue;
            }
            if pipe_broken {
                rep_writer = None;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    fn spawn_helper_with_handle(exe_path: &Path, updating: bool) -> Result<(u32, HANDLE, u32), String> {
        unsafe {
            let session_id = WTSGetActiveConsoleSessionId();
            if session_id == u32::MAX {
                return Err("aktif konsol oturumu yok".into());
            }
            let mut user_token = HANDLE::default();
            WTSQueryUserToken(session_id, &mut user_token)
                .map_err(|e| format!("WTSQueryUserToken başarısız: {e}"))?;

            let mut env_block: *mut std::ffi::c_void = std::ptr::null_mut();
            let env_ok = CreateEnvironmentBlock(&mut env_block, Some(user_token), false).is_ok()
                && !env_block.is_null();

            let mut cmdline = wide(&if updating {
                format!("\"{}\" ui --updating", exe_path.display())
            } else {
                format!("\"{}\" ui", exe_path.display())
            });
            let mut desktop = wide(r"winsta0\default");
            let si = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                lpDesktop: PWSTR(desktop.as_mut_ptr()),
                dwFlags: STARTF_USESHOWWINDOW,
                wShowWindow: SW_HIDE.0 as u16,
                ..Default::default()
            };
            let mut pi = PROCESS_INFORMATION::default();
            let res = CreateProcessAsUserW(
                Some(user_token),
                PCWSTR::null(),
                Some(PWSTR(cmdline.as_mut_ptr())),
                None,
                None,
                false,
                CREATE_UNICODE_ENVIRONMENT | CREATE_NO_WINDOW,
                if env_ok { Some(env_block) } else { None },
                PCWSTR::null(),
                &si,
                &mut pi,
            );
            if env_ok {
                let _ = DestroyEnvironmentBlock(env_block);
            }
            let _ = CloseHandle(user_token);
            res.map_err(|e| format!("CreateProcessAsUserW başarısız: {e}"))?;
            // Lock helper process DACL immediately so Task Manager / taskkill cannot terminate it.
            harden_process_dacl(pi.hProcess);
            let pid = pi.dwProcessId;
            let _ = CloseHandle(pi.hThread);
            Ok((pid, pi.hProcess, session_id))
        }
    }

    // -------------------------------------------------------------------------
    // 3) Forced Power & Foreground App Name
    // -------------------------------------------------------------------------

    unsafe fn enable_shutdown_privilege() {
        let mut token = HANDLE::default();
        if unsafe {
            OpenProcessToken(
                GetCurrentProcess(),
                TOKEN_ADJUST_PRIVILEGES | TOKEN_QUERY,
                &mut token,
            )
        }
        .is_err()
        {
            return;
        }
        let mut luid = LUID::default();
        if unsafe { LookupPrivilegeValueW(PCWSTR::null(), SE_SHUTDOWN_NAME, &mut luid) }.is_ok() {
            let mut tp = TOKEN_PRIVILEGES {
                PrivilegeCount: 1,
                ..Default::default()
            };
            tp.Privileges[0].Luid = luid;
            tp.Privileges[0].Attributes = SE_PRIVILEGE_ENABLED;
            let _ = unsafe { AdjustTokenPrivileges(token, false, Some(&tp), 0, None, None) };
        }
        let _ = unsafe { CloseHandle(token) };
    }

    pub fn initiate_forced_power_win(kind: PowerKind) -> Result<(), String> {
        unsafe {
            match kind {
                PowerKind::Shutdown | PowerKind::Reboot => {
                    enable_shutdown_privilege();
                    let flags = SHUTDOWN_FORCE_OTHERS
                        | SHUTDOWN_FORCE_SELF
                        | if kind == PowerKind::Reboot {
                            SHUTDOWN_RESTART
                        } else {
                            SHUTDOWN_POWEROFF
                        };
                    let err = InitiateShutdownW(PCWSTR::null(), PCWSTR::null(), 0, flags, SHUTDOWN_REASON(0));
                    if err == 0 {
                        Ok(())
                    } else {
                        Err(format!("InitiateShutdownW hata kodu: {err}"))
                    }
                }
            }
        }
    }

    fn filetime_to_u64(ft: FILETIME) -> u64 {
        ((ft.dwHighDateTime as u64) << 32) | (ft.dwLowDateTime as u64)
    }

    unsafe fn process_working_set_mb(h: HANDLE) -> f32 {
        let mut pmc = PROCESS_MEMORY_COUNTERS {
            cb: std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32,
            ..Default::default()
        };
        if unsafe { GetProcessMemoryInfo(h, &mut pmc, pmc.cb) }.is_ok() {
            pmc.WorkingSetSize as f32 / (1024.0 * 1024.0)
        } else {
            0.0
        }
    }

    pub fn query_service_state_code_win(name: &str) -> Option<u32> {
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let scm = OpenSCManagerW(PCWSTR::null(), PCWSTR::null(), SC_MANAGER_CONNECT).ok()?;
            let svc = match OpenServiceW(scm, PCWSTR(wide.as_ptr()), SERVICE_QUERY_STATUS) {
                Ok(s) => s,
                Err(_) => {
                    let _ = CloseServiceHandle(scm);
                    return None;
                }
            };
            let mut status = SERVICE_STATUS::default();
            let res = QueryServiceStatus(svc, &mut status);
            let _ = CloseServiceHandle(svc);
            let _ = CloseServiceHandle(scm);
            match res {
                Ok(()) => Some(status.dwCurrentState.0),
                Err(_) => None,
            }
        }
    }

    pub fn sample_process_metrics_win(helper_pid: Option<u32>) -> (f32, f32, f32) {
        unsafe {
            let cur = GetCurrentProcess();
            let svc_mb = process_working_set_mb(cur);

            let helper_mb = helper_pid
                .filter(|&pid| pid != 0)
                .and_then(|pid| OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok())
                .map(|h| {
                    let mb = process_working_set_mb(h);
                    let _ = CloseHandle(h);
                    mb
                })
                .unwrap_or(0.0);

            let mut create_t = FILETIME::default();
            let mut exit_t = FILETIME::default();
            let mut kernel_t = FILETIME::default();
            let mut user_t = FILETIME::default();
            let mut cpu_pct = 0.0f32;
            if GetProcessTimes(cur, &mut create_t, &mut exit_t, &mut kernel_t, &mut user_t).is_ok() {
                let total_100ns = filetime_to_u64(kernel_t).saturating_add(filetime_to_u64(user_t));
                let now = Instant::now();
                if let Ok(mut prev) = PREV_CPU_SAMPLE.lock() {
                    if let Some((prev_t, prev_100ns)) = *prev {
                        let wall_s = now.saturating_duration_since(prev_t).as_secs_f64();
                        if wall_s > 0.05 {
                            let cpu_s = total_100ns.saturating_sub(prev_100ns) as f64 / 10_000_000.0;
                            let cpus = std::thread::available_parallelism()
                                .map(|n| n.get() as f64)
                                .unwrap_or(1.0);
                            cpu_pct = ((cpu_s / (wall_s * cpus)) * 100.0).clamp(0.0, 100.0) as f32;
                        }
                    }
                    *prev = Some((now, total_100ns));
                }
            }
            (svc_mb, helper_mb, cpu_pct)
        }
    }

    pub fn foreground_app_name_win() -> Option<String> {
        unsafe {
            let hwnd: HWND = GetForegroundWindow();
            if hwnd.0.is_null() {
                return None;
            }
            let mut pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 {
                return None;
            }
            let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
            let mut buf = [0u16; 260];
            let mut len = buf.len() as u32;
            let ok = QueryFullProcessImageNameW(
                proc_h,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
            .is_ok();
            let _ = CloseHandle(proc_h);
            if !ok || len == 0 {
                return None;
            }
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            Path::new(&full)
                .file_stem()
                .map(|s| s.to_string_lossy().into_owned())
        }
    }

    // -------------------------------------------------------------------------
    // 4) GDI StretchBlt 480 px Screen Capture -> Baseline RGB JPEG (q55)
    // -------------------------------------------------------------------------

    pub fn capture_screen_jpeg_win(max_width: u16) -> Result<Vec<u8>, String> {
        unsafe {
            let src_w = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
            let src_h = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
            let src_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let src_y = GetSystemMetrics(SM_YVIRTUALSCREEN);

            let dst_w = (max_width as i32).min(src_w).max(64);
            let dst_h = ((src_h as i64 * dst_w as i64) / src_w as i64).max(36) as i32;

            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err("GetDC(NULL) başarısız".into());
            }
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            if mem_dc.is_invalid() {
                let _ = ReleaseDC(None, screen_dc);
                return Err("CreateCompatibleDC başarısız".into());
            }

            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: dst_w,
                    biHeight: -dst_h, // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
            let bmp = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                Ok(b) => b,
                Err(e) => {
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err(format!("CreateDIBSection başarısız: {e}"));
                }
            };
            let old = SelectObject(mem_dc, bmp.into());
            let _ = SetStretchBltMode(mem_dc, HALFTONE);
            let ok = StretchBlt(
                mem_dc, 0, 0, dst_w, dst_h, Some(screen_dc), src_x, src_y, src_w, src_h, SRCCOPY,
            )
            .as_bool();

            let mut rgb = Vec::with_capacity((dst_w * dst_h * 3) as usize);
            if ok && !bits.is_null() {
                let bgra = std::slice::from_raw_parts(bits as *const u8, (dst_w * dst_h * 4) as usize);
                for px in bgra.as_chunks::<4>().0 {
                    rgb.push(px[2]);
                    rgb.push(px[1]);
                    rgb.push(px[0]);
                }
            }

            let _ = SelectObject(mem_dc, old);
            let _ = DeleteObject(bmp.into());
            let _ = DeleteDC(mem_dc);
            let _ = ReleaseDC(None, screen_dc);

            if !ok || rgb.is_empty() {
                return Err("StretchBlt başarısız".into());
            }

            let mut out = Vec::new();
            let encoder = jpeg_encoder::Encoder::new(&mut out, 55);
            encoder
                .encode(&rgb, dst_w as u16, dst_h as u16, jpeg_encoder::ColorType::Rgb)
                .map_err(|e| format!("JPEG kodlama hatası: {e}"))?;
            Ok(out)
        }
    }

    // -------------------------------------------------------------------------
    // 4b) Phase 1b Remote Control: GDI BGRA Capture, 64x64 Tile Loop & SendInput
    // -------------------------------------------------------------------------

    /// Persistent GDI memory DC + `CreateDIBSection` reused across remote capture frames.
    /// Avoids per-frame GDI object churn and 8-33 MB `.to_vec()` copies at up to 30 FPS.
    struct RemoteGdiSurface {
        dst_w: u16,
        dst_h: u16,
        mem_dc: windows::Win32::Graphics::Gdi::HDC,
        bmp: windows::Win32::Graphics::Gdi::HBITMAP,
        old: windows::Win32::Graphics::Gdi::HGDIOBJ,
        bits: *const u8,
        byte_len: usize,
    }

    impl Drop for RemoteGdiSurface {
        fn drop(&mut self) {
            unsafe {
                let _ = SelectObject(self.mem_dc, self.old);
                let _ = DeleteObject(self.bmp.into());
                let _ = DeleteDC(self.mem_dc);
            }
        }
    }

    struct CapturedRemoteFrame<'a> {
        width: u16,
        height: u16,
        bgra: &'a [u8],
        cursor: Option<RemoteCursor>,
    }

    fn capture_virtual_screen_into(
        surface_slot: &mut Option<RemoteGdiSurface>,
    ) -> Result<CapturedRemoteFrame<'_>, String> {
        unsafe {
            let src_x = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let src_y = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let src_w = GetSystemMetrics(SM_CXVIRTUALSCREEN);
            let src_h = GetSystemMetrics(SM_CYVIRTUALSCREEN);
            if src_w <= 0 || src_h <= 0 {
                return Err("sanal ekran boyutu okunamadı".into());
            }
            let (dst_w, dst_h) = clamp_remote_dimensions(src_w as u32, src_h as u32);
            let dst_wi = i32::from(dst_w);
            let dst_hi = i32::from(dst_h);
            let byte_len = usize::from(dst_w) * usize::from(dst_h) * 4;

            let screen_dc = GetDC(None);
            if screen_dc.is_invalid() {
                return Err("GetDC(NULL) başarısız".into());
            }

            let needs_rebuild = surface_slot
                .as_ref()
                .is_none_or(|s| s.dst_w != dst_w || s.dst_h != dst_h);
            if needs_rebuild {
                *surface_slot = None;
                let mem_dc = CreateCompatibleDC(Some(screen_dc));
                if mem_dc.is_invalid() {
                    let _ = ReleaseDC(None, screen_dc);
                    return Err("CreateCompatibleDC başarısız".into());
                }
                let bmi = BITMAPINFO {
                    bmiHeader: BITMAPINFOHEADER {
                        biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                        biWidth: dst_wi,
                        biHeight: -dst_hi, // top-down BGRA
                        biPlanes: 1,
                        biBitCount: 32,
                        biCompression: BI_RGB.0,
                        ..Default::default()
                    },
                    ..Default::default()
                };
                let mut bits: *mut std::ffi::c_void = std::ptr::null_mut();
                let bmp = match CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) {
                    Ok(b) if !b.is_invalid() && !bits.is_null() => b,
                    Ok(b) => {
                        if !b.is_invalid() {
                            let _ = DeleteObject(b.into());
                        }
                        let _ = DeleteDC(mem_dc);
                        let _ = ReleaseDC(None, screen_dc);
                        return Err("CreateDIBSection boş işaretçi döndü".into());
                    }
                    Err(e) => {
                        let _ = DeleteDC(mem_dc);
                        let _ = ReleaseDC(None, screen_dc);
                        return Err(format!("CreateDIBSection başarısız: {e}"));
                    }
                };
                let old = SelectObject(mem_dc, bmp.into());
                if old.is_invalid() {
                    let _ = DeleteObject(bmp.into());
                    let _ = DeleteDC(mem_dc);
                    let _ = ReleaseDC(None, screen_dc);
                    return Err("SelectObject başarısız".into());
                }
                *surface_slot = Some(RemoteGdiSurface {
                    dst_w,
                    dst_h,
                    mem_dc,
                    bmp,
                    old,
                    bits: bits.cast::<u8>(),
                    byte_len,
                });
            }

            let surface = surface_slot
                .as_ref()
                .ok_or_else(|| "yakalama yüzeyi hazır değil".to_owned())?;
            let ok = if dst_wi == src_w && dst_hi == src_h {
                windows::Win32::Graphics::Gdi::BitBlt(
                    surface.mem_dc,
                    0,
                    0,
                    dst_wi,
                    dst_hi,
                    Some(screen_dc),
                    src_x,
                    src_y,
                    SRCCOPY,
                )
                .is_ok()
            } else {
                let _ = SetStretchBltMode(surface.mem_dc, HALFTONE);
                StretchBlt(
                    surface.mem_dc,
                    0,
                    0,
                    dst_wi,
                    dst_hi,
                    Some(screen_dc),
                    src_x,
                    src_y,
                    src_w,
                    src_h,
                    SRCCOPY,
                )
                .as_bool()
            };
            let _ = ReleaseDC(None, screen_dc);

            if !ok {
                // Invalidate cached surface so display/secure-desktop transitions recover cleanly.
                *surface_slot = None;
                return Err("güvenli masaüstü veya GDI yakalama başarısız".into());
            }
            let _ = windows::Win32::Graphics::Gdi::GdiFlush();

            let mut pt = POINT::default();
            let cursor = if GetCursorPos(&mut pt).is_ok() {
                scale_cursor_to_remote((pt.x, pt.y), (src_x, src_y, src_w, src_h), (dst_w, dst_h))
            } else {
                None
            };
            let bgra = std::slice::from_raw_parts(surface.bits, surface.byte_len);
            Ok(CapturedRemoteFrame {
                width: dst_w,
                height: dst_h,
                bgra,
                cursor,
            })
        }
    }

    fn inject_remote_input_win(ev: &RemoteInputMsg) {
        if !REMOTE_ACTIVE.load(Ordering::Relaxed) || !REMOTE_CONTROL_ALLOWED.load(Ordering::Relaxed) {
            return;
        }
        if validate_input(ev).is_err() {
            return;
        }
        let abs = MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK;
        let input = match *ev {
            RemoteInputMsg::MouseMove { x, y } => INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: i32::from(x),
                        dy: i32::from(y),
                        mouseData: 0,
                        dwFlags: abs,
                        time: 0,
                        dwExtraInfo: ELAB_INPUT_TAG,
                    },
                },
            },
            RemoteInputMsg::MouseButton { button, down, x, y } => {
                let (btn_flag, data): (MOUSE_EVENT_FLAGS, u32) = match (button, down) {
                    (0, true) => (MOUSEEVENTF_LEFTDOWN, 0),
                    (0, false) => (MOUSEEVENTF_LEFTUP, 0),
                    (1, true) => (MOUSEEVENTF_RIGHTDOWN, 0),
                    (1, false) => (MOUSEEVENTF_RIGHTUP, 0),
                    (2, true) => (MOUSEEVENTF_MIDDLEDOWN, 0),
                    (2, false) => (MOUSEEVENTF_MIDDLEUP, 0),
                    (3, true) => (MOUSEEVENTF_XDOWN, 1),
                    (3, false) => (MOUSEEVENTF_XUP, 1),
                    (4, true) => (MOUSEEVENTF_XDOWN, 2),
                    (4, false) => (MOUSEEVENTF_XUP, 2),
                    _ => return,
                };
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: i32::from(x),
                            dy: i32::from(y),
                            mouseData: data,
                            dwFlags: abs | btn_flag,
                            time: 0,
                            dwExtraInfo: ELAB_INPUT_TAG,
                        },
                    },
                }
            }
            RemoteInputMsg::Wheel { delta, x, y } => INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: i32::from(x),
                        dy: i32::from(y),
                        mouseData: i32::from(delta) as u32,
                        dwFlags: abs | MOUSEEVENTF_WHEEL,
                        time: 0,
                        dwExtraInfo: ELAB_INPUT_TAG,
                    },
                },
            },
            RemoteInputMsg::Key { vk, scan, down } => {
                let is_extended = (scan & 0x0100) != 0
                    || matches!(
                        vk,
                        0x21..=0x28
                            | 0x2D
                            | 0x2E
                            | 0x5B
                            | 0x5C
                            | 0x5D
                            | 0x6F
                            | 0x90
                            | 0xA3
                            | 0xA5
                    );
                let mut flags = KEYBD_EVENT_FLAGS(0);
                if !down {
                    flags |= KEYEVENTF_KEYUP;
                }
                if is_extended {
                    flags |= KEYEVENTF_EXTENDEDKEY;
                }
                INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(vk),
                            wScan: scan & 0xFF,
                            dwFlags: flags,
                            time: 0,
                            dwExtraInfo: ELAB_INPUT_TAG,
                        },
                    },
                }
            }
        };
        unsafe {
            let _ = SendInput(&[input], std::mem::size_of::<INPUT>() as i32);
        }
    }

    fn ensure_remote_capture_thread() {
        if REMOTE_THREAD_STARTED.swap(true, Ordering::SeqCst) {
            return;
        }
        std::thread::spawn(|| {
            let mut encoder = RemoteTileEncoder::new();
            let mut h264_enc: Option<(u16, u16, MfH264Encoder)> = None;
            let mut h264_disabled = false;
            let mut h264_prev_bgra: Vec<u8> = Vec::new();
            let mut h264_prev_cursor: Option<RemoteCursor> = None;
            let mut h264_ticks_since_kf: u32 = 30;
            let mut h264_seq: u64 = 0;
            let mut h264_out: Vec<u8> = Vec::new();
            let mut surface: Option<RemoteGdiSurface> = None;
            let mut dxgi: Option<DxgiRemoteCapturer> = None;
            let mut dxgi_retry_at: Option<Instant> = None;
            let mut seen_gen = 0u64;

            let emit_frame = |w: u16,
                                  h: u16,
                                  bgra: &[u8],
                                  cursor: Option<RemoteCursor>,
                                  force_kf: bool,
                                  encoder: &mut RemoteTileEncoder,
                                  h264_enc: &mut Option<(u16, u16, MfH264Encoder)>,
                                  h264_disabled: &mut bool,
                                  h264_prev_bgra: &mut Vec<u8>,
                                  h264_prev_cursor: &mut Option<RemoteCursor>,
                                  h264_ticks_since_kf: &mut u32,
                                  h264_seq: &mut u64,
                                  h264_out: &mut Vec<u8>| {
                let ew = w & !1;
                let eh = h & !1;
                if !*h264_disabled && ew >= 64 && eh >= 64 {
                    if h264_enc.as_ref().is_none_or(|(cw, ch, _)| *cw != ew || *ch != eh) {
                        let enc_fps = u32::from(REMOTE_MAX_FPS.load(Ordering::Relaxed).clamp(1, 30));
                        match MfH264Encoder::new(ew, eh, enc_fps) {
                            Some(enc) => {
                                *h264_enc = Some((ew, eh, enc));
                                h264_prev_bgra.clear();
                                *h264_ticks_since_kf = 150;
                            }
                            None => {
                                *h264_disabled = true;
                                *h264_enc = None;
                            }
                        }
                    }
                    if let Some((_, _, enc)) = h264_enc.as_mut() {
                        // Header advertises the even-cropped size; the server rejects a cursor
                        // outside it (odd 1365/767 screens), so clamp into `ew x eh`.
                        let cursor = cursor.map(|c| RemoteCursor { x: c.x.min(ew - 1), y: c.y.min(eh - 1) });
                        let need_kf = force_kf
                            || h264_prev_bgra.len() != bgra.len()
                            || *h264_ticks_since_kf >= 150;
                        let unchanged = !need_kf
                            && h264_prev_bgra.as_slice() == bgra
                            && *h264_prev_cursor == cursor;
                        if unchanged {
                            *h264_ticks_since_kf = h264_ticks_since_kf.saturating_add(1);
                            return;
                        }
                        if let Some(is_kf) = enc.encode(bgra, usize::from(w), need_kf, h264_out)
                            && h264_out.len() <= elab_proto::remote::REMOTE_H264_MAX_BYTES
                        {
                            *h264_seq = h264_seq.saturating_add(1);
                            queue_helper_reply(PipeReply::RemoteTiles {
                                seq: *h264_seq,
                                screen_w: ew,
                                screen_h: eh,
                                cursor,
                                tiles: Vec::new(),
                                payload: h264_out.clone(),
                                frame_end: true,
                                h264: true,
                                keyframe: is_kf,
                            });
                            if h264_prev_bgra.len() != bgra.len() {
                                h264_prev_bgra.clear();
                                h264_prev_bgra.extend_from_slice(bgra);
                            } else {
                                h264_prev_bgra.copy_from_slice(bgra);
                            }
                            *h264_prev_cursor = cursor;
                            *h264_ticks_since_kf = if is_kf { 0 } else { h264_ticks_since_kf.saturating_add(1) };
                            return;
                        }
                        // Fall back to tile encoder if H.264 encode failed or exceeded frame limit.
                    }
                }
                if let Ok(chunks) = encoder.encode_frame(w, h, bgra, cursor) {
                    for ch in chunks {
                        queue_helper_reply(PipeReply::RemoteTiles {
                            seq: ch.seq,
                            screen_w: ch.screen_w,
                            screen_h: ch.screen_h,
                            cursor: ch.cursor,
                            tiles: ch.tiles,
                            payload: ch.payload,
                            frame_end: ch.frame_end,
                            h264: false,
                            keyframe: false,
                        });
                    }
                }
            };

            loop {
                if !REMOTE_ACTIVE.load(Ordering::Relaxed) {
                    encoder.reset();
                    h264_enc = None;
                    h264_disabled = false;
                    h264_prev_bgra.clear();
                    h264_prev_cursor = None;
                    h264_ticks_since_kf = 150;
                    surface = None;
                    dxgi = None;
                    dxgi_retry_at = None;
                    std::thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let mut force_kf = false;
                let g = REMOTE_GEN.load(Ordering::SeqCst);
                if g != seen_gen {
                    seen_gen = g;
                    REMOTE_FORCE_KEYFRAME.store(false, Ordering::SeqCst);
                    encoder.reset();
                    h264_prev_bgra.clear();
                    h264_ticks_since_kf = 150;
                    force_kf = true;
                } else if REMOTE_FORCE_KEYFRAME.swap(false, Ordering::AcqRel) {
                    encoder.force_keyframe();
                    force_kf = true;
                }
                let fps = u64::from(REMOTE_MAX_FPS.load(Ordering::Relaxed).clamp(1, 30));
                let frame_budget = Duration::from_millis((1000 / fps).max(33));
                let started = Instant::now();

                // If UAC / Lock / Winlogon secure desktop is active, pause user-desktop capture
                // immediately so stale/black Default-desktop frames never overwrite the
                // LocalSystem `secure-desktop` worker's live Winlogon frames.
                if !is_default_desktop_active() {
                    surface = None;
                    dxgi = None;
                    dxgi_retry_at = None;
                    h264_prev_bgra.clear();
                    h264_ticks_since_kf = 30;
                    encoder.reset();
                    std::thread::sleep(Duration::from_millis(60));
                    continue;
                }

                // Prefer DXGI Desktop Duplication (tear-free, low CPU) with automatic GDI fallback
                // (e.g. UAC secure desktop, multi-monitor virtual desktop, or VM without DXGI dupl).
                let mut captured_via_dxgi = false;
                if dxgi.is_none()
                    && dxgi_retry_at.is_none_or(|t| Instant::now() >= t)
                {
                    match DxgiRemoteCapturer::init() {
                        Some(cap) => {
                            dxgi = Some(cap);
                            dxgi_retry_at = None;
                        }
                        None => {
                            dxgi_retry_at = Some(Instant::now() + Duration::from_secs(5));
                        }
                    }
                }
                if let Some(cap) = dxgi.as_mut() {
                    match cap.capture(1920, 1080) {
                        DxgiCaptureOutcome::Frame(w, h, bgra) => {
                            captured_via_dxgi = true;
                            let cursor = unsafe {
                                let mut pt = POINT::default();
                                if GetCursorPos(&mut pt).is_ok() {
                                    let sx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                                    let sy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                                    let sw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
                                    let sh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
                                    scale_cursor_to_remote((pt.x, pt.y), (sx, sy, sw, sh), (w, h))
                                } else {
                                    None
                                }
                            };
                            emit_frame(
                                w,
                                h,
                                bgra,
                                cursor,
                                force_kf,
                                &mut encoder,
                                &mut h264_enc,
                                &mut h264_disabled,
                                &mut h264_prev_bgra,
                                &mut h264_prev_cursor,
                                &mut h264_ticks_since_kf,
                                &mut h264_seq,
                                &mut h264_out,
                            );
                        }
                        DxgiCaptureOutcome::Pending => {
                            // First DXGI frame not ready yet; fall through to GDI for this tick.
                        }
                        DxgiCaptureOutcome::Lost => {
                            dxgi = None;
                            dxgi_retry_at = Some(Instant::now() + Duration::from_secs(2));
                        }
                    }
                }

                if !captured_via_dxgi {
                    match capture_virtual_screen_into(&mut surface) {
                        Ok(frame) => {
                            emit_frame(
                                frame.width,
                                frame.height,
                                frame.bgra,
                                frame.cursor,
                                force_kf,
                                &mut encoder,
                                &mut h264_enc,
                                &mut h264_disabled,
                                &mut h264_prev_bgra,
                                &mut h264_prev_cursor,
                                &mut h264_ticks_since_kf,
                                &mut h264_seq,
                                &mut h264_out,
                            );
                        }
                        Err(_) => {
                            // Likely UAC / Winlogon secure desktop: pause user-desktop capture
                            // silently while the LocalSystem `--secure-desktop` worker takes over,
                            // and resume automatically once the user returns to the default desktop.
                            surface = None;
                            h264_prev_bgra.clear();
                            h264_ticks_since_kf = 30;
                            std::thread::sleep(Duration::from_millis(60));
                        }
                    }
                }

                if let Some(rest) = frame_budget.checked_sub(started.elapsed()) {
                    std::thread::sleep(rest);
                }
            }
        });
    }

    // -------------------------------------------------------------------------
    // 5) Real Windows Filtering Platform (WFP) 4-Tier Weighted WAN-Only Block
    // -------------------------------------------------------------------------

    fn add_wfp_v4_filter(
        engine: HANDLE,
        name: &str,
        weight: u8,
        permit: bool,
        cidr: Option<(u32, u32)>,
        remote_port: Option<u16>,
    ) -> Result<(), String> {
        unsafe {
            let mut wname = wide(name);
            let mut addr_mask = cidr.map(|(addr, mask)| FWP_V4_ADDR_AND_MASK { addr, mask });
            let mut conds: Vec<FWPM_FILTER_CONDITION0> = Vec::new();

            if let Some(ref mut am) = addr_mask {
                conds.push(FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0 {
                        r#type: FWP_V4_ADDR_MASK,
                        Anonymous: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0_0 {
                            v4AddrMask: am as *mut FWP_V4_ADDR_AND_MASK,
                        },
                    },
                });
            }
            if let Some(port) = remote_port {
                conds.push(FWPM_FILTER_CONDITION0 {
                    fieldKey: FWPM_CONDITION_IP_REMOTE_PORT,
                    matchType: FWP_MATCH_EQUAL,
                    conditionValue: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0 {
                        r#type: FWP_UINT16,
                        Anonymous: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0_0 {
                            uint16: port,
                        },
                    },
                });
            }

            let filter = FWPM_FILTER0 {
                displayData: FWPM_DISPLAY_DATA0 {
                    name: PWSTR(wname.as_mut_ptr()),
                    description: PWSTR::null(),
                },
                providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
                layerKey: FWPM_LAYER_ALE_AUTH_CONNECT_V4,
                subLayerKey: SUBLAYER_GUID,
                weight: FWP_VALUE0 {
                    r#type: FWP_UINT8,
                    Anonymous: FWP_VALUE0_0 { uint8: weight },
                },
                numFilterConditions: conds.len() as u32,
                filterCondition: if conds.is_empty() { std::ptr::null_mut() } else { conds.as_mut_ptr() },
                action: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_ACTION0 {
                    r#type: if permit { FWP_ACTION_PERMIT } else { FWP_ACTION_BLOCK },
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut id = 0u64;
            let rc = FwpmFilterAdd0(engine, &filter, None, Some(&mut id));
            if rc == 0 {
                Ok(())
            } else {
                Err(format!("FwpmFilterAdd0 ({name}) hata: 0x{rc:08x}"))
            }
        }
    }

    fn add_wfp_v6_loopback_permit(engine: HANDLE) -> Result<(), String> {
        unsafe {
            let mut wname = wide("ELab-W15-loopback-v6");
            let mut addr_mask = FWP_V6_ADDR_AND_MASK {
                addr: [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
                prefixLength: 128,
            };
            let cond = FWPM_FILTER_CONDITION0 {
                fieldKey: FWPM_CONDITION_IP_REMOTE_ADDRESS,
                matchType: FWP_MATCH_EQUAL,
                conditionValue: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0 {
                    r#type: FWP_V6_ADDR_MASK,
                    Anonymous: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWP_CONDITION_VALUE0_0 {
                        v6AddrMask: &mut addr_mask,
                    },
                },
            };
            let filter = FWPM_FILTER0 {
                displayData: FWPM_DISPLAY_DATA0 {
                    name: PWSTR(wname.as_mut_ptr()),
                    description: PWSTR::null(),
                },
                providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
                layerKey: FWPM_LAYER_ALE_AUTH_CONNECT_V6,
                subLayerKey: SUBLAYER_GUID,
                weight: FWP_VALUE0 {
                    r#type: FWP_UINT8,
                    Anonymous: FWP_VALUE0_0 { uint8: 15 },
                },
                numFilterConditions: 1,
                filterCondition: &cond as *const _ as *mut _,
                action: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_ACTION0 {
                    r#type: FWP_ACTION_PERMIT,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut id = 0u64;
            let rc = FwpmFilterAdd0(engine, &filter, None, Some(&mut id));
            if rc == 0 { Ok(()) } else { Err(format!("FwpmFilterAdd0 v6 loopback hata: 0x{rc:08x}")) }
        }
    }

    fn add_wfp_v6_block_all(engine: HANDLE) -> Result<(), String> {
        unsafe {
            let mut wname = wide("ELab-W1-wan-v6-block");
            let filter = FWPM_FILTER0 {
                displayData: FWPM_DISPLAY_DATA0 {
                    name: PWSTR(wname.as_mut_ptr()),
                    description: PWSTR::null(),
                },
                providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
                layerKey: FWPM_LAYER_ALE_AUTH_CONNECT_V6,
                subLayerKey: SUBLAYER_GUID,
                weight: FWP_VALUE0 {
                    r#type: FWP_UINT8,
                    Anonymous: FWP_VALUE0_0 { uint8: 1 },
                },
                action: windows::Win32::NetworkManagement::WindowsFilteringPlatform::FWPM_ACTION0 {
                    r#type: FWP_ACTION_BLOCK,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut id = 0u64;
            let rc = FwpmFilterAdd0(engine, &filter, None, Some(&mut id));
            if rc == 0 { Ok(()) } else { Err(format!("FwpmFilterAdd0 v6 hata: 0x{rc:08x}")) }
        }
    }

    pub fn apply_wfp_wan_block_win(teacher_ip: &str, proxy_addr: Option<&str>) -> Result<(), String> {
        let _ = remove_wfp_wan_block_win();
        unsafe {
            let mut engine = HANDLE::default();
            let rc = FwpmEngineOpen0(PCWSTR::null(), RPC_C_AUTHN_WINNT, None, None, &mut engine);
            if rc != 0 {
                return Err(format!("FwpmEngineOpen0 hata: 0x{rc:08x}"));
            }
            if FwpmTransactionBegin0(engine, 0) != 0 {
                let _ = FwpmEngineClose0(engine);
                return Err("FwpmTransactionBegin0 başarısız".into());
            }

            let mut p_name = wide("ELab WFP Provider");
            let provider = FWPM_PROVIDER0 {
                providerKey: PROVIDER_GUID,
                displayData: FWPM_DISPLAY_DATA0 {
                    name: PWSTR(p_name.as_mut_ptr()),
                    description: PWSTR::null(),
                },
                ..Default::default()
            };
            let _ = FwpmProviderAdd0(engine, &provider, None);

            let mut s_name = wide("ELab WAN Block Sublayer");
            let sublayer = FWPM_SUBLAYER0 {
                subLayerKey: SUBLAYER_GUID,
                displayData: FWPM_DISPLAY_DATA0 {
                    name: PWSTR(s_name.as_mut_ptr()),
                    description: PWSTR::null(),
                },
                providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
                weight: 0x8000,
                ..Default::default()
            };
            let _ = FwpmSubLayerAdd0(engine, &sublayer, None);

            let res: Result<(), String> = (|| {
                // Tier 1 (Weight 15): PERMIT loopback (IPv4 + IPv6 ::1) + Teacher PC
                add_wfp_v4_filter(engine, "ELab-W15-loopback", 15, true, parse_ipv4_cidr("127.0.0.0/8"), None)?;
                add_wfp_v6_loopback_permit(engine)?;
                if let Some(t_cidr) = parse_ipv4_cidr(teacher_ip) {
                    add_wfp_v4_filter(engine, "ELab-W15-teacher", 15, true, Some(t_cidr), None)?;
                }

                // Tier 2 (Weight 12): BLOCK school proxy (overrides RFC1918 LAN permit!)
                // A proxy we cannot turn into an IPv4 rule must fail loudly: otherwise a LAN
                // proxy falls under the RFC1918 permit below and the block is silently bypassed.
                if let Some(proxy) = proxy_addr.filter(|p| !p.trim().is_empty()) {
                    let p_cidr = parse_ipv4_cidr(proxy).ok_or_else(|| {
                        format!("proxy adresi IPv4 olmalı (ör. 10.0.0.5:8080), alınan: {proxy}")
                    })?;
                    let port = proxy
                        .rsplit_once(':')
                        .and_then(|(_, p)| p.trim().parse::<u16>().ok());
                    add_wfp_v4_filter(engine, "ELab-W12-proxy-block", 12, false, Some(p_cidr), port)?;
                }

                // Tier 3 (Weight 8): PERMIT RFC1918 private LAN + link-local + multicast + broadcast
                for net in [
                    "10.0.0.0/8",
                    "172.16.0.0/12",
                    "192.168.0.0/16",
                    "169.254.0.0/16",
                    "224.0.0.0/4",
                    "255.255.255.255/32",
                ] {
                    add_wfp_v4_filter(engine, &format!("ELab-W8-{net}"), 8, true, parse_ipv4_cidr(net), None)?;
                }

                // Tier 4 (Weight 1): BLOCK all remaining IPv4 + IPv6 WAN
                add_wfp_v4_filter(engine, "ELab-W1-wan-v4-block", 1, false, None, None)?;
                add_wfp_v6_block_all(engine)?;
                Ok(())
            })();

            if res.is_ok() {
                let commit_rc = FwpmTransactionCommit0(engine);
                let _ = FwpmEngineClose0(engine);
                if commit_rc == 0 {
                    Ok(())
                } else {
                    Err(format!("FwpmTransactionCommit0 hata: 0x{commit_rc:08x}"))
                }
            } else {
                let _ = FwpmTransactionAbort0(engine);
                let _ = FwpmEngineClose0(engine);
                res
            }
        }
    }

    pub fn remove_wfp_wan_block_win() -> Result<(), String> {
        const FWP_E_FILTER_NOT_FOUND: u32 = 0x8032_0003;
        const FWP_E_PROVIDER_NOT_FOUND: u32 = 0x8032_0005;
        const FWP_E_SUBLAYER_NOT_FOUND: u32 = 0x8032_0007;

        unsafe {
            let mut engine = HANDLE::default();
            let open_rc = FwpmEngineOpen0(PCWSTR::null(), RPC_C_AUTHN_WINNT, None, None, &mut engine);
            if open_rc != 0 {
                return Err(format!("FwpmEngineOpen0 hata: 0x{open_rc:08x}"));
            }
            let begin_rc = FwpmTransactionBegin0(engine, 0);
            if begin_rc != 0 {
                let _ = FwpmEngineClose0(engine);
                return Err(format!("FwpmTransactionBegin0 hata: 0x{begin_rc:08x}"));
            }

            let res: Result<(), String> = (|| {
                for layer in [FWPM_LAYER_ALE_AUTH_CONNECT_V4, FWPM_LAYER_ALE_AUTH_CONNECT_V6] {
                    // `actionMask: u32::MAX` is mandatory: Default::default() leaves it 0,
                    // which matches zero PERMIT/BLOCK filters and leaves WAN permanently blocked.
                    let tmpl = FWPM_FILTER_ENUM_TEMPLATE0 {
                        providerKey: &PROVIDER_GUID as *const GUID as *mut GUID,
                        layerKey: layer,
                        actionMask: u32::MAX,
                        ..Default::default()
                    };
                    let mut enum_h = HANDLE::default();
                    let eh_rc = FwpmFilterCreateEnumHandle0(engine, Some(&tmpl), &mut enum_h);
                    if eh_rc != 0 {
                        return Err(format!("FwpmFilterCreateEnumHandle0 hata: 0x{eh_rc:08x}"));
                    }
                    let mut enum_err: Option<String> = None;
                    for _ in 0..64 {
                        let mut entries: *mut *mut FWPM_FILTER0 = std::ptr::null_mut();
                        let mut count = 0u32;
                        let er = FwpmFilterEnum0(engine, enum_h, 256, &mut entries, &mut count);
                        if er != 0 {
                            enum_err = Some(format!("FwpmFilterEnum0 hata: 0x{er:08x}"));
                            break;
                        }
                        if count == 0 || entries.is_null() {
                            break;
                        }
                        for i in 0..count as usize {
                            let f = *entries.add(i);
                            if !f.is_null() {
                                let del_rc = FwpmFilterDeleteById0(engine, (*f).filterId);
                                if del_rc != 0 && del_rc != FWP_E_FILTER_NOT_FOUND {
                                    enum_err = Some(format!("FwpmFilterDeleteById0 hata: 0x{del_rc:08x}"));
                                    break;
                                }
                            }
                        }
                        FwpmFreeMemory0(&mut (entries as *mut std::ffi::c_void));
                        if enum_err.is_some() {
                            break;
                        }
                    }
                    let _ = FwpmFilterDestroyEnumHandle0(engine, enum_h);
                    if let Some(e) = enum_err {
                        return Err(e);
                    }
                }

                let sub_rc = FwpmSubLayerDeleteByKey0(engine, &SUBLAYER_GUID);
                if sub_rc != 0 && sub_rc != FWP_E_SUBLAYER_NOT_FOUND {
                    return Err(format!("FwpmSubLayerDeleteByKey0 hata: 0x{sub_rc:08x}"));
                }
                let prov_rc = FwpmProviderDeleteByKey0(engine, &PROVIDER_GUID);
                if prov_rc != 0 && prov_rc != FWP_E_PROVIDER_NOT_FOUND {
                    return Err(format!("FwpmProviderDeleteByKey0 hata: 0x{prov_rc:08x}"));
                }
                Ok(())
            })();

            if res.is_ok() {
                let commit_rc = FwpmTransactionCommit0(engine);
                let _ = FwpmEngineClose0(engine);
                if commit_rc == 0 {
                    Ok(())
                } else {
                    Err(format!("FwpmTransactionCommit0 hata: 0x{commit_rc:08x}"))
                }
            } else {
                let _ = FwpmTransactionAbort0(engine);
                let _ = FwpmEngineClose0(engine);
                res
            }
        }
    }

    pub fn is_wfp_sublayer_present_win() -> bool {
        unsafe {
            let mut engine = HANDLE::default();
            if FwpmEngineOpen0(PCWSTR::null(), RPC_C_AUTHN_WINNT, None, None, &mut engine) != 0 {
                return false;
            }
            let mut sub: *mut FWPM_SUBLAYER0 = std::ptr::null_mut();
            let found = FwpmSubLayerGetByKey0(engine, &SUBLAYER_GUID, &mut sub) == 0 && !sub.is_null();
            if !sub.is_null() {
                FwpmFreeMemory0(&mut (sub as *mut std::ffi::c_void));
            }
            let _ = FwpmEngineClose0(engine);
            found
        }
    }

    // -------------------------------------------------------------------------
    // 6) User-Session Win32 Helper UI (Topmost Lock, KVKK Overlay, Message, Hook)
    // -------------------------------------------------------------------------

    /// Toggles `HKCU\...\Policies\{System,Explorer}` values (`DisableTaskMgr`,
    /// `DisableLockWorkstation`, `DisableChangePassword`, `NoLogoff`) so pressing `Ctrl+Alt+Del`
    /// during active lock or fullscreen teacher broadcast shows no Task Manager / Lock / Logoff
    /// escape actions. Always cleared on stop/unlock/helper startup/helper exit to prevent lockout.
    fn sync_sas_policies() {
        let restricted = LOCK_ACTIVE.load(Ordering::Acquire)
            || (SHOW_ACTIVE.load(Ordering::Acquire) && !SHOW_WINDOWED.load(Ordering::Acquire));
        set_sas_policies(restricted);
    }

    fn set_sas_policies(restricted: bool) {
        let keys: [(&str, &[&str]); 2] = [
            (
                r"Software\Microsoft\Windows\CurrentVersion\Policies\System",
                &["DisableTaskMgr", "DisableLockWorkstation", "DisableChangePassword"],
            ),
            (
                r"Software\Microsoft\Windows\CurrentVersion\Policies\Explorer",
                &["NoLogoff"],
            ),
        ];
        let one: [u8; 4] = 1u32.to_le_bytes();
        unsafe {
            for (subkey, names) in keys {
                let wsub = wide(subkey);
                let mut hkey = HKEY::default();
                let rc = RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(wsub.as_ptr()),
                    None,
                    PCWSTR::null(),
                    REG_OPTION_NON_VOLATILE,
                    KEY_SET_VALUE,
                    None,
                    &mut hkey,
                    None,
                );
                if rc.is_err() || hkey.is_invalid() {
                    continue;
                }
                for &name in names {
                    let wname = wide(name);
                    if restricted {
                        let _ = RegSetValueExW(
                            hkey,
                            PCWSTR(wname.as_ptr()),
                            None,
                            REG_DWORD,
                            Some(&one),
                        );
                    } else {
                        let _ = RegDeleteValueW(hkey, PCWSTR(wname.as_ptr()));
                    }
                }
                let _ = RegCloseKey(hkey);
            }
        }
    }

    unsafe extern "system" fn lock_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_APP_LOCK_SHOW => unsafe {
                sync_sas_policies();
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1024);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(768);
                let _ = SetWindowPos(hwnd, Some(HWND_TOPMOST), vx, vy, vw, vh, SWP_SHOWWINDOW);
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = InvalidateRect(Some(hwnd), None, true);
                LRESULT(0)
            },
            WM_APP_LOCK_HIDE => unsafe {
                sync_sas_policies();
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            },
            WM_PAINT => unsafe {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let brush = CreateSolidBrush(COLORREF(0x00241A12));
                FillRect(hdc, &rc, brush);
                let _ = DeleteObject(brush.into());
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(0x00FF_F5F0));
                let custom = LOCK_TEXT.lock().ok().map(|s| s.clone()).unwrap_or_default();
                let label = if custom.is_empty() {
                    "Bilgisayar öğretmen tarafından kilitlendi.".to_owned()
                } else {
                    format!("Bilgisayar öğretmen tarafından kilitlendi — {custom}")
                };
                let mut wtext = wide(&label);
                let n = wtext.len().saturating_sub(1);
                let _ = DrawTextW(hdc, &mut wtext[..n], &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            },
            WM_CLOSE => LRESULT(0),
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    struct ShowGdiCache {
        back_dc: HDC,
        back_bmp: HBITMAP,
        back_old: HGDIOBJ,
        back_w: i32,
        back_h: i32,
        bg_brush: HBRUSH,
    }

    // SAFETY: Accessed exclusively on the helper's single UI thread inside `show_wnd_proc`.
    unsafe impl Send for ShowGdiCache {}

    impl ShowGdiCache {
        const fn empty() -> Self {
            Self {
                back_dc: HDC(std::ptr::null_mut()),
                back_bmp: HBITMAP(std::ptr::null_mut()),
                back_old: HGDIOBJ(std::ptr::null_mut()),
                back_w: 0,
                back_h: 0,
                bg_brush: HBRUSH(std::ptr::null_mut()),
            }
        }

        unsafe fn release_all(&mut self) {
            unsafe {
                if !self.back_dc.0.is_null() && !self.back_old.0.is_null() {
                    let _ = SelectObject(self.back_dc, self.back_old);
                    self.back_old = HGDIOBJ::default();
                }
                if !self.back_bmp.0.is_null() {
                    let _ = DeleteObject(self.back_bmp.into());
                    self.back_bmp = HBITMAP::default();
                }
                if !self.back_dc.0.is_null() {
                    let _ = DeleteDC(self.back_dc);
                    self.back_dc = HDC::default();
                }
                if !self.bg_brush.0.is_null() {
                    let _ = DeleteObject(self.bg_brush.into());
                    self.bg_brush = HBRUSH::default();
                }
                self.back_w = 0;
                self.back_h = 0;
            }
        }
    }

    static SHOW_GDI: Mutex<ShowGdiCache> = Mutex::new(ShowGdiCache::empty());

    /// Atomically copies the staging framebuffer into the visible front framebuffer.
    /// Lock order is strictly `SHOW_STAGING` -> `SHOW_FB` everywhere to avoid deadlocks.
    fn commit_staging_to_front() -> bool {
        let Ok(staging) = SHOW_STAGING.lock() else { return false };
        if staging.width == 0 || staging.height == 0 || staging.bgra.is_empty() {
            return false;
        }
        let Ok(mut front) = SHOW_FB.lock() else { return false };
        if front.width != staging.width
            || front.height != staging.height
            || front.bgra.len() != staging.bgra.len()
        {
            front.width = staging.width;
            front.height = staging.height;
            front.bgra.clear();
            front.bgra.extend_from_slice(&staging.bgra);
        } else {
            front.bgra.copy_from_slice(&staging.bgra);
        }
        true
    }

    unsafe extern "system" fn show_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_APP_SHOW_START => unsafe {
                SHOW_ACTIVE.store(true, Ordering::Release);
                sync_sas_policies();
                SHOW_REPAINT_PENDING.store(false, Ordering::Release);
                let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
                let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
                let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1024);
                let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(768);
                if SHOW_WINDOWED.load(Ordering::Relaxed) {
                    let w = (vw * 3) / 4;
                    let h = (vh * 3) / 4;
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        vx + (vw - w) / 2,
                        vy + (vh - h) / 2,
                        w,
                        h,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                } else {
                    let _ = SetWindowPos(
                        hwnd,
                        Some(HWND_TOPMOST),
                        vx,
                        vy,
                        vw,
                        vh,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    );
                }
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetCursor(None);
                let _ = InvalidateRect(Some(hwnd), None, true);
                // Lock window MUST always remain above broadcast window (plan.md §1b)
                if LOCK_ACTIVE.load(Ordering::Relaxed) {
                    let lock_h = HWND(LOCK_HWND.load(Ordering::SeqCst) as *mut _);
                    if !lock_h.0.is_null() {
                        let _ = SetWindowPos(lock_h, Some(HWND_TOPMOST), 0, 0, 0, 0, SWP_NOMOVE | SWP_NOSIZE);
                    }
                }
                LRESULT(0)
            },
            WM_APP_SHOW_REPAINT => unsafe {
                // Fallback safety timer (50 ms): only fires if an `EndOfFrame` UDP marker was lost.
                let _ = SetTimer(Some(hwnd), 1, 50, None);
                LRESULT(0)
            },
            WM_APP_SHOW_COMMIT => unsafe {
                let _ = KillTimer(Some(hwnd), 1);
                SHOW_REPAINT_PENDING.store(false, Ordering::Release);
                if SHOW_ACTIVE.load(Ordering::Acquire) && !IsWindowVisible(hwnd).as_bool() {
                    let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_START, WPARAM(0), LPARAM(0));
                }
                let _ = InvalidateRect(Some(hwnd), None, false);
                LRESULT(0)
            },
            WM_TIMER if wparam.0 == 1 => unsafe {
                let _ = KillTimer(Some(hwnd), 1);
                SHOW_REPAINT_PENDING.store(false, Ordering::Release);
                if commit_staging_to_front() {
                    let _ = InvalidateRect(Some(hwnd), None, false);
                }
                LRESULT(0)
            },
            WM_APP_SHOW_STOP => unsafe {
                SHOW_ACTIVE.store(false, Ordering::Release);
                sync_sas_policies();
                let _ = KillTimer(Some(hwnd), 1);
                SHOW_REPAINT_PENDING.store(false, Ordering::Release);
                let _ = ShowWindow(hwnd, SW_HIDE);
                if let Ok(cur) = LoadCursorW(None, IDC_ARROW) {
                    let _ = SetCursor(Some(cur));
                }
                if let Ok(mut st) = SHOW_STAGING.lock() {
                    st.clear();
                }
                if let Ok(mut fb) = SHOW_FB.lock() {
                    fb.clear();
                }
                if let Ok(mut dec) = SHOW_H264_DEC.lock() {
                    *dec = None;
                }
                if let Ok(mut d3d) = SHOW_D3D11.lock() {
                    *d3d = None;
                }
                SHOW_D3D11_DISABLED.store(false, Ordering::Relaxed);
                if let Ok(mut gdi) = SHOW_GDI.lock() {
                    gdi.release_all();
                }
                LRESULT(0)
            },
            WM_SETCURSOR => unsafe {
                // Hide cursor completely while broadcast is active (never show loading/arrow cursor).
                if SHOW_ACTIVE.load(Ordering::Acquire) {
                    let _ = SetCursor(None);
                    return LRESULT(1);
                }
                DefWindowProcW(hwnd, msg, wparam, lparam)
            },
            WM_ERASEBKGND => LRESULT(1),
            WM_PAINT => unsafe {
                let mut ps = PAINTSTRUCT::default();
                let screen_dc = BeginPaint(hwnd, &mut ps);
                let mut client = RECT::default();
                let _ = GetClientRect(hwnd, &mut client);
                let dst_w = (client.right - client.left).max(1);
                let dst_h = (client.bottom - client.top).max(1);

                // Hardware VSync path: upload under brief SHOW_FB lock, then release SHOW_FB
                // BEFORE VideoProcessorBlt + Present(1, 0) so the H.264 decode thread never stalls on VSync.
                if !SHOW_D3D11_DISABLED.load(Ordering::Relaxed) {
                    let mut uploaded_lb: Option<(i32, i32, i32, i32)> = None;
                    if let Ok(fb) = SHOW_FB.lock()
                        && fb.width > 0
                        && fb.height > 0
                        && fb.bgra.len() == (fb.width as usize) * (fb.height as usize) * 4
                        && let Ok(mut d3d_slot) = SHOW_D3D11.lock()
                    {
                        if d3d_slot.is_none() {
                            match D3D11Presenter::new(hwnd, dst_w as u32, dst_h as u32) {
                                Some(p) => *d3d_slot = Some(p),
                                None => SHOW_D3D11_DISABLED.store(true, Ordering::Relaxed),
                            }
                        }
                        if let Some(p) = d3d_slot.as_mut() {
                            if p.upload_bgra(fb.width, fb.height, &fb.bgra, dst_w, dst_h) {
                                uploaded_lb = Some(letterbox_rect(
                                    i32::from(fb.width),
                                    i32::from(fb.height),
                                    dst_w,
                                    dst_h,
                                ));
                            } else {
                                *d3d_slot = None;
                                SHOW_D3D11_DISABLED.store(true, Ordering::Relaxed);
                            }
                        }
                    }
                    if let Some(lb) = uploaded_lb {
                        let presented = SHOW_D3D11
                            .lock()
                            .ok()
                            .map(|mut d3d_slot| {
                                let ok = d3d_slot.as_mut().is_some_and(|p| p.present_uploaded(lb));
                                if !ok {
                                    *d3d_slot = None;
                                    SHOW_D3D11_DISABLED.store(true, Ordering::Relaxed);
                                }
                                ok
                            })
                            .unwrap_or(false);
                        if presented {
                            let _ = EndPaint(hwnd, &ps);
                            return LRESULT(0);
                        }
                    }
                }

                let mut gdi_guard = SHOW_GDI.lock().ok();
                let (hdc, use_backbuf, bg_brush) = if let Some(ref mut gdi) = gdi_guard {
                    if gdi.bg_brush.0.is_null() {
                        gdi.bg_brush = CreateSolidBrush(COLORREF(0x0010_0E0C));
                    }
                    if gdi.back_dc.0.is_null()
                        || gdi.back_bmp.0.is_null()
                        || gdi.back_w != dst_w
                        || gdi.back_h != dst_h
                    {
                        if !gdi.back_dc.0.is_null() && !gdi.back_old.0.is_null() {
                            let _ = SelectObject(gdi.back_dc, gdi.back_old);
                            gdi.back_old = HGDIOBJ::default();
                        }
                        if !gdi.back_bmp.0.is_null() {
                            let _ = DeleteObject(gdi.back_bmp.into());
                            gdi.back_bmp = HBITMAP::default();
                        }
                        if gdi.back_dc.0.is_null() {
                            gdi.back_dc = CreateCompatibleDC(Some(screen_dc));
                        }
                        if !gdi.back_dc.0.is_null() {
                            let bmp = CreateCompatibleBitmap(screen_dc, dst_w, dst_h);
                            if !bmp.0.is_null() {
                                gdi.back_old = SelectObject(gdi.back_dc, bmp.into());
                                gdi.back_bmp = bmp;
                                gdi.back_w = dst_w;
                                gdi.back_h = dst_h;
                            }
                        }
                    }
                    let ok = !gdi.back_dc.0.is_null() && !gdi.back_bmp.0.is_null();
                    (if ok { gdi.back_dc } else { screen_dc }, ok, gdi.bg_brush)
                } else {
                    (screen_dc, false, HBRUSH::default())
                };

                if !bg_brush.0.is_null() {
                    FillRect(hdc, &client, bg_brush);
                }

                if let Ok(fb) = SHOW_FB.lock()
                    && fb.width > 0
                    && fb.height > 0
                    && !fb.bgra.is_empty()
                {
                    let (dx, dy, dw, dh) = letterbox_rect(i32::from(fb.width), i32::from(fb.height), dst_w, dst_h);
                    let bmi = BITMAPINFO {
                        bmiHeader: BITMAPINFOHEADER {
                            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                            biWidth: i32::from(fb.width),
                            biHeight: -i32::from(fb.height), // top-down BGRA
                            biPlanes: 1,
                            biBitCount: 32,
                            biCompression: BI_RGB.0,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let _ = SetStretchBltMode(hdc, HALFTONE);
                    let _ = SetBrushOrgEx(hdc, 0, 0, None);
                    let _ = StretchDIBits(
                        hdc,
                        dx,
                        dy,
                        dw,
                        dh,
                        0,
                        0,
                        i32::from(fb.width),
                        i32::from(fb.height),
                        Some(fb.bgra.as_ptr() as *const std::ffi::c_void),
                        &bmi,
                        DIB_RGB_COLORS,
                        SRCCOPY,
                    );
                } else {
                    SetBkMode(hdc, TRANSPARENT);
                    SetTextColor(hdc, COLORREF(0x00E0_E8F0));
                    let mut wtext = wide("Öğretmen ekran yayını bekleniyor...");
                    let n = wtext.len().saturating_sub(1);
                    let _ = DrawTextW(hdc, &mut wtext[..n], &mut client, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                }
                if use_backbuf {
                    let _ = BitBlt(screen_dc, 0, 0, dst_w, dst_h, Some(hdc), 0, 0, SRCCOPY);
                }
                drop(gdi_guard);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            },
            WM_CLOSE => unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            },
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn active_kvkk_banner() -> (String, bool) {
        let remote = REMOTE_BANNER_TEXT.lock().ok().map(|s| s.clone()).unwrap_or_default();
        if !remote.is_empty() {
            return (remote, true);
        }
        let normal = KVKK_TEXT.lock().ok().map(|s| s.clone()).unwrap_or_default();
        (normal, false)
    }

    unsafe extern "system" fn kvkk_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_APP_KVKK_UPDATE => unsafe {
                let (txt, urgent) = active_kvkk_banner();
                if txt.is_empty() {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                } else {
                    if urgent {
                        let _ = SetWindowPos(
                            hwnd,
                            Some(HWND_TOPMOST),
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE,
                        );
                    }
                    let _ = ShowWindow(hwnd, SW_SHOW);
                    let _ = InvalidateRect(Some(hwnd), None, true);
                }
                LRESULT(0)
            },
            WM_PAINT => unsafe {
                let mut ps = PAINTSTRUCT::default();
                let hdc = BeginPaint(hwnd, &mut ps);
                let mut rc = RECT::default();
                let _ = GetClientRect(hwnd, &mut rc);
                let (txt, urgent) = active_kvkk_banner();
                // Red indicator during remote view/control (plan.md §6 KVKK & §13); blue for broadcast.
                let color = if urgent { COLORREF(0x0024_1EC4) } else { COLORREF(0x0099_441A) };
                let brush = CreateSolidBrush(color);
                FillRect(hdc, &rc, brush);
                let _ = DeleteObject(brush.into());
                SetBkMode(hdc, TRANSPARENT);
                SetTextColor(hdc, COLORREF(0x00FF_FFFF));
                let mut wtext = wide(&txt);
                let n = wtext.len().saturating_sub(1);
                let _ = DrawTextW(hdc, &mut wtext[..n], &mut rc, DT_CENTER | DT_VCENTER | DT_SINGLELINE);
                let _ = EndPaint(hwnd, &ps);
                LRESULT(0)
            },
            WM_CLOSE => LRESULT(0),
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    fn queue_helper_reply(reply: PipeReply) {
        if let Ok(mut q) = HELPER_OUTBOX.lock() {
            if matches!(reply, PipeReply::RemoteTiles { .. }) {
                let tile_count = q.iter().filter(|r| matches!(r, PipeReply::RemoteTiles { .. })).count();
                if tile_count >= 24
                    && let Some(pos) = q.iter().position(|r| matches!(r, PipeReply::RemoteTiles { .. }))
                {
                    q.remove(pos);
                    // Dropped a diff tile: bump generation so capture thread forces a full keyframe.
                    REMOTE_GEN.fetch_add(1, Ordering::SeqCst);
                }
            }
            if q.len() >= 48 {
                if let Some(pos) = q.iter().position(|r| matches!(r, PipeReply::RemoteTiles { .. })) {
                    q.remove(pos);
                    REMOTE_GEN.fetch_add(1, Ordering::SeqCst);
                } else {
                    q.remove(0);
                }
            }
            q.push(reply);
            HELPER_OUTBOX_CV.notify_one();
        }
    }

    fn read_and_clear_emergency_password() -> String {
        let edit = HWND(EMERGENCY_EDIT_HWND.load(Ordering::SeqCst) as *mut _);
        if edit.0.is_null() {
            return String::new();
        }
        let mut buf = [0u16; 256];
        let len = unsafe { GetWindowTextW(edit, &mut buf) } as usize;
        let pass = String::from_utf16_lossy(&buf[..len.min(buf.len())]);
        // Clear edit field and stack buffer immediately (plan.md §5.10a)
        buf.fill(0);
        let empty = wide("");
        unsafe { let _ = SetWindowTextW(edit, PCWSTR(empty.as_ptr())); }
        pass
    }

    unsafe extern "system" fn emergency_wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        match msg {
            WM_APP_EMERGENCY_OPEN => unsafe {
                let edit = HWND(EMERGENCY_EDIT_HWND.load(Ordering::SeqCst) as *mut _);
                let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
                let empty = wide("");
                let prompt = wide("Parola doğrulaması Session 0 servisinde yapılır (5 yanlışta kilitlenir).");
                let _ = SetWindowTextW(edit, PCWSTR(empty.as_ptr()));
                let _ = SetWindowTextW(status, PCWSTR(prompt.as_ptr()));
                // Raise explicitly above the fullscreen topmost lock window so Ctrl+Shift+F7 is
                // always visible when the student PC is locked (plan.md §5.10a).
                let _ = SetWindowPos(
                    hwnd,
                    Some(HWND_TOPMOST),
                    0,
                    0,
                    0,
                    0,
                    SWP_NOMOVE | SWP_NOSIZE | SWP_SHOWWINDOW,
                );
                let _ = ShowWindow(hwnd, SW_SHOW);
                let _ = SetForegroundWindow(hwnd);
                let _ = SetFocus(Some(edit));
                LRESULT(0)
            },
            WM_APP_EMERGENCY_RESULT => unsafe {
                let (ok, message) = EMERGENCY_RESULT_STATE
                    .lock()
                    .ok()
                    .map(|g| g.clone())
                    .unwrap_or((false, String::new()));
                let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
                let wmsg = wide(&message);
                let _ = SetWindowTextW(status, PCWSTR(wmsg.as_ptr()));
                if ok {
                    let _ = ShowWindow(hwnd, SW_HIDE);
                } else {
                    let edit = HWND(EMERGENCY_EDIT_HWND.load(Ordering::SeqCst) as *mut _);
                    let _ = SetFocus(Some(edit));
                }
                LRESULT(0)
            },
            WM_COMMAND => {
                let ctrl_id = (wparam.0 & 0xFFFF) as isize;
                match ctrl_id {
                    1 | ID_BTN_UNLOCK | ID_BTN_UNBLOCK => {
                        let password = read_and_clear_emergency_password();
                        if password.is_empty() {
                            let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
                            let wmsg = wide("Lütfen acil durum parolasını girin.");
                            unsafe { let _ = SetWindowTextW(status, PCWSTR(wmsg.as_ptr())); }
                        } else {
                            let action = if ctrl_id == ID_BTN_UNBLOCK {
                                "unlock_and_unblock"
                            } else {
                                "unlock"
                            };
                            let status = HWND(EMERGENCY_STATUS_HWND.load(Ordering::SeqCst) as *mut _);
                            let wmsg = wide("Doğrulanıyor...");
                            unsafe { let _ = SetWindowTextW(status, PCWSTR(wmsg.as_ptr())); }
                            queue_helper_reply(PipeReply::EmergencyUnlockRequest {
                                password,
                                action: action.to_owned(),
                            });
                        }
                        LRESULT(0)
                    }
                    2 | ID_BTN_CANCEL => unsafe {
                        let _ = read_and_clear_emergency_password();
                        let _ = ShowWindow(hwnd, SW_HIDE);
                        LRESULT(0)
                    },
                    _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
                }
            }
            WM_CLOSE => unsafe {
                let _ = read_and_clear_emergency_password();
                let _ = ShowWindow(hwnd, SW_HIDE);
                LRESULT(0)
            },
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    unsafe extern "system" fn low_level_kb_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0 {
            let msg = wparam.0 as u32;
            if msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN || msg == WM_KEYUP || msg == WM_SYSKEYUP {
                let kb = unsafe { &*(lparam.0 as *const KBDLLHOOKSTRUCT) };
                let vk = kb.vkCode as u16;
                let is_down = msg == WM_KEYDOWN || msg == WM_SYSKEYDOWN;
                let ctrl = unsafe { GetAsyncKeyState(0x11) } < 0;
                let shift = unsafe { GetAsyncKeyState(0x10) } < 0;
                let alt = (kb.flags.0 & 0x20) != 0;

                // Emergency panel hotkey (Ctrl+Shift+F7) works both while locked and unlocked
                if is_down && ctrl && shift && vk == VK_F7.0 {
                    let h = HWND(EMERGENCY_HWND.load(Ordering::SeqCst) as *mut _);
                    if !h.0.is_null() {
                        let _ = unsafe { PostMessageW(Some(h), WM_APP_EMERGENCY_OPEN, WPARAM(0), LPARAM(0)) };
                    }
                    return LRESULT(1);
                }

                // Only allow teacher-injected SendInput keys when remote CONTROL is active AND
                // tagged with `ELAB_INPUT_TAG`; block all third-party SendInput lock bypasses.
                let allow_injected = injected_key_allowed(
                    kb.flags.0,
                    kb.dwExtraInfo,
                    REMOTE_ACTIVE.load(Ordering::Relaxed),
                    REMOTE_CONTROL_ALLOWED.load(Ordering::Relaxed),
                );
                let emg_h = HWND(EMERGENCY_HWND.load(Ordering::SeqCst) as *mut _);
                let emg_open = !emg_h.0.is_null() && unsafe { IsWindowVisible(emg_h).as_bool() };
                if !allow_injected {
                    // During fullscreen teacher broadcast, block all student keyboard input
                    // (the emergency panel needs typing, so it is exempt from this one).
                    if !emg_open && SHOW_ACTIVE.load(Ordering::Relaxed) && !SHOW_WINDOWED.load(Ordering::Relaxed) {
                        return LRESULT(1);
                    }
                    // Lock escape shortcuts stay blocked even while the emergency panel is open:
                    // it opens without a password, so it must not become a way to switch
                    // desktops/windows away from the lock screen.
                    if LOCK_ACTIVE.load(Ordering::Relaxed) {
                        let blocked = vk == VK_LWIN.0
                            || vk == VK_RWIN.0
                            || (alt && (vk == VK_TAB.0 || vk == VK_F4.0 || vk == VK_ESCAPE.0))
                            || (ctrl && vk == VK_ESCAPE.0);
                        if blocked {
                            return LRESULT(1);
                        }
                    }
                }
            }
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    unsafe extern "system" fn low_level_mouse_proc(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
        if code >= 0
            && SHOW_ACTIVE.load(Ordering::Relaxed)
            && !SHOW_WINDOWED.load(Ordering::Relaxed)
        {
            let emg_h = HWND(EMERGENCY_HWND.load(Ordering::SeqCst) as *mut _);
            let emg_open = !emg_h.0.is_null() && unsafe { IsWindowVisible(emg_h).as_bool() };
            if !emg_open {
                let ms = unsafe { &*(lparam.0 as *const MSLLHOOKSTRUCT) };
                let teacher_injected = REMOTE_ACTIVE.load(Ordering::Relaxed)
                    && REMOTE_CONTROL_ALLOWED.load(Ordering::Relaxed)
                    && (ms.flags & LLMHF_INJECTED) != 0
                    && ms.dwExtraInfo == ELAB_INPUT_TAG;
                if !teacher_injected {
                    return LRESULT(1);
                }
            }
        }
        unsafe { CallNextHookEx(None, code, wparam, lparam) }
    }

    fn show_student_message_async(text: String) {
        std::thread::spawn(move || {
            let link = text
                .split_whitespace()
                .find(|tok| is_safe_message_url(tok))
                .map(str::to_owned);
            let title = wide("Öğretmen Mesajı — ELab");
            let body = wide(&text);
            unsafe {
                if let Some(url) = link {
                    let ans = MessageBoxW(
                        None,
                        PCWSTR(body.as_ptr()),
                        PCWSTR(title.as_ptr()),
                        MB_YESNO | MB_ICONINFORMATION | MB_TOPMOST,
                    );
                    if ans == IDYES {
                        let open = wide("open");
                        let wurl = wide(&url);
                        ShellExecuteW(None, PCWSTR(open.as_ptr()), PCWSTR(wurl.as_ptr()), PCWSTR::null(), PCWSTR::null(), SW_SHOWNORMAL);
                    }
                } else {
                    let _ = MessageBoxW(
                        None,
                        PCWSTR(body.as_ptr()),
                        PCWSTR(title.as_ptr()),
                        MB_OK | MB_ICONINFORMATION | MB_TOPMOST,
                    );
                }
            }
        });
    }

    /// Places the `Öğrenci Klasörü (O)` desktop shortcut at the bottom-right corner of the
    /// primary monitor work area via the official Windows Shell COM API (`IFolderView`).
    /// Best-effort: silently no-ops if `O:\` is absent, Explorer is not ready, or Auto Arrange is on.
    fn position_student_folder_shortcut_bottom_right() {
        use windows::Win32::Foundation::{POINT, RECT};
        use windows::Win32::System::Com::{
            CLSCTX_LOCAL_SERVER, COINIT_APARTMENTTHREADED, CoCreateInstance, CoInitializeEx,
            CoTaskMemFree, CoUninitialize, IServiceProvider,
        };
        use windows::Win32::System::Variant::VARIANT;
        use windows::Win32::UI::Shell::Common::STRRET;
        use windows::Win32::UI::Shell::{
            CSIDL_DESKTOP, IFolderView, IShellBrowser, IShellFolder, IShellWindows,
            SHGDN_INFOLDER, SID_STopLevelBrowser, SVGIO_ALLVIEW, SVSI_POSITIONITEM, SWC_DESKTOP,
            SWFO_NEEDDISPATCH, ShellWindows, StrRetToBufW,
        };
        use windows::Win32::UI::WindowsAndMessaging::{
            SPI_GETWORKAREA, SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS, SystemParametersInfoW,
        };
        use windows::core::Interface;

        if !std::path::Path::new(r"C:\Users\Public\Desktop\Öğrenci Klasörü (O).lnk").exists() {
            return;
        }
        unsafe {
            let com_ok = CoInitializeEx(None, COINIT_APARTMENTTHREADED).is_ok();
            let result: windows::core::Result<()> = (|| {
                let mut work = RECT::default();
                SystemParametersInfoW(
                    SPI_GETWORKAREA,
                    0,
                    Some(&mut work as *mut RECT as *mut core::ffi::c_void),
                    SYSTEM_PARAMETERS_INFO_UPDATE_FLAGS(0),
                )?;
                let target_pt = POINT {
                    x: (work.right - 96).max(work.left),
                    y: (work.bottom - 110).max(work.top),
                };

                let shell_windows: IShellWindows =
                    CoCreateInstance(&ShellWindows, None, CLSCTX_LOCAL_SERVER)?;
                let loc = VARIANT::from(CSIDL_DESKTOP as i32);
                let empty = VARIANT::default();
                let mut hwnd = 0i32;
                let disp = shell_windows.FindWindowSW(
                    &loc,
                    &empty,
                    SWC_DESKTOP,
                    &mut hwnd,
                    SWFO_NEEDDISPATCH,
                )?;
                let sp: IServiceProvider = disp.cast()?;
                let browser: IShellBrowser = sp.QueryService(&SID_STopLevelBrowser)?;
                let shell_view = browser.QueryActiveShellView()?;
                let folder_view: IFolderView = shell_view.cast()?;
                let folder: IShellFolder = folder_view.GetFolder()?;
                let count = folder_view.ItemCount(SVGIO_ALLVIEW)?;
                for i in 0..count {
                    let pidl = match folder_view.Item(i) {
                        Ok(p) => p,
                        Err(_) => continue,
                    };
                    let mut strret = STRRET::default();
                    let matched = if folder.GetDisplayNameOf(pidl, SHGDN_INFOLDER, &mut strret).is_ok() {
                        let mut buf = [0u16; 260];
                        if StrRetToBufW(&mut strret, Some(pidl), &mut buf).is_ok() {
                            let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
                            let name = String::from_utf16_lossy(&buf[..len]);
                            name.contains("Öğrenci Klasörü (O)")
                        } else {
                            false
                        }
                    } else {
                        false
                    };
                    if matched {
                        let pidls = [pidl as *const _];
                        let _ = folder_view.SelectAndPositionItems(
                            1,
                            pidls.as_ptr(),
                            Some(&target_pt),
                            SVSI_POSITIONITEM.0 as u32,
                        );
                        CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
                        break;
                    }
                    CoTaskMemFree(Some(pidl as *const core::ffi::c_void));
                }
                Ok(())
            })();
            let _ = result;
            if com_ok {
                CoUninitialize();
            }
        }
    }

    pub fn run_ui_helper_win(updating: bool) -> Result<(), String> {
        unsafe {
            // Single-instance session mutex: never allow duplicate helper processes in the same session.
            let mtx_name = wide("Local\\ELabUiHelperSingleInstance");
            let _single_instance_mtx = match CreateMutexW(None, false, PCWSTR(mtx_name.as_ptr())) {
                Ok(h) => {
                    if windows::Win32::Foundation::GetLastError()
                        == windows::Win32::Foundation::ERROR_ALREADY_EXISTS
                    {
                        let _ = CloseHandle(h);
                        return Ok(());
                    }
                    Some(h)
                }
                Err(_) => None,
            };
            // Position the `O:\` desktop shortcut at the bottom-right once Explorer is ready.
            std::thread::spawn(|| {
                std::thread::sleep(std::time::Duration::from_secs(2));
                position_student_folder_shortcut_bottom_right();
            });
            // Clear any leftover SAS policy from an abruptly killed previous helper session.
            set_sas_policies(false);
            // Opt into Per-Monitor V2 DPI awareness before any GetSystemMetrics / GetDC /
            // CreateWindowExW call so 125–200% scaled Windows 10/11 displays never crop screen
            // captures or misalign SendInput remote clicks.
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let hinst = GetModuleHandleW(None).map_err(|e| e.to_string())?;
            let lock_cls = wide("ELabLockWindow");
            let kvkk_cls = wide("ELabKvkkOverlay");
            let emg_cls = wide("ELabEmergencyWindow");
            let show_cls = wide("ELabShowWindow");

            let wc_show = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(show_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(show_cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc_show);

            let wc_lock = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(lock_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(lock_cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc_lock);

            let wc_kvkk = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(kvkk_wnd_proc),
                hInstance: hinst.into(),
                lpszClassName: PCWSTR(kvkk_cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc_kvkk);

            let icon_res_id = PCWSTR(std::ptr::without_provenance(1));
            let big_icon = LoadImageW(
                Some(hinst.into()),
                icon_res_id,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXICON),
                GetSystemMetrics(SM_CYICON),
                LR_DEFAULTCOLOR,
            )
            .ok()
            .map(|h| HICON(h.0))
            .unwrap_or_default();
            let small_icon = LoadImageW(
                Some(hinst.into()),
                icon_res_id,
                IMAGE_ICON,
                GetSystemMetrics(SM_CXSMICON),
                GetSystemMetrics(SM_CYSMICON),
                LR_DEFAULTCOLOR,
            )
            .ok()
            .map(|h| HICON(h.0))
            .unwrap_or_default();

            let wc_emg = WNDCLASSW {
                style: CS_HREDRAW | CS_VREDRAW,
                lpfnWndProc: Some(emergency_wnd_proc),
                hInstance: hinst.into(),
                hIcon: big_icon,
                hbrBackground: HBRUSH((COLOR_BTNFACE.0 + 1) as *mut _),
                lpszClassName: PCWSTR(emg_cls.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc_emg);

            let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
            let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
            let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1024);
            let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(768);

            let lock_hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(lock_cls.as_ptr()),
                PCWSTR(wide("ELab Kilit").as_ptr()),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("Kilit penceresi oluşturulamadı: {e}"))?;
            LOCK_HWND.store(lock_hwnd.0 as isize, Ordering::SeqCst);

            let show_hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW,
                PCWSTR(show_cls.as_ptr()),
                PCWSTR(wide("ELab — Öğretmen Ekranı").as_ptr()),
                WS_POPUP,
                vx,
                vy,
                vw,
                vh,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("Yayın penceresi oluşturulamadı: {e}"))?;
            SHOW_HWND.store(show_hwnd.0 as isize, Ordering::SeqCst);

            let kvkk_hwnd = CreateWindowExW(
                WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_LAYERED | WS_EX_TRANSPARENT,
                PCWSTR(kvkk_cls.as_ptr()),
                PCWSTR(wide("ELab Bildirim").as_ptr()),
                WS_POPUP,
                (vx + vw - 340).max(0),
                vy + 12,
                324,
                36,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("KVKK şeridi oluşturulamadı: {e}"))?;
            let _ = SetLayeredWindowAttributes(kvkk_hwnd, COLORREF(0), 235, LWA_ALPHA);
            KVKK_HWND.store(kvkk_hwnd.0 as isize, Ordering::SeqCst);

            // Hidden topmost Emergency Panel dialog (shown on Ctrl+Shift+F7)
            let emg_w = 460;
            let emg_h = 220;
            let emg_hwnd = CreateWindowExW(
                WS_EX_TOPMOST,
                PCWSTR(emg_cls.as_ptr()),
                PCWSTR(wide("ELab — Acil Durum Paneli").as_ptr()),
                WS_CAPTION | WS_SYSMENU,
                vx + (vw - emg_w) / 2,
                vy + (vh - emg_h) / 2,
                emg_w,
                emg_h,
                None,
                None,
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("Acil durum penceresi oluşturulamadı: {e}"))?;
            if !big_icon.is_invalid() {
                SendMessageW(emg_hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(big_icon.0 as isize)));
            }
            if !small_icon.is_invalid() {
                SendMessageW(emg_hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(small_icon.0 as isize)));
            }
            EMERGENCY_HWND.store(emg_hwnd.0 as isize, Ordering::SeqCst);

            let _ = CreateWindowExW(
                Default::default(),
                PCWSTR(wide("STATIC").as_ptr()),
                PCWSTR(wide("Öğretmen acil durum parolası:").as_ptr()),
                WS_CHILD | WS_VISIBLE,
                16,
                14,
                410,
                22,
                Some(emg_hwnd),
                None,
                Some(hinst.into()),
                None,
            );
            let edit_hwnd = CreateWindowExW(
                Default::default(),
                PCWSTR(wide("EDIT").as_ptr()),
                PCWSTR(wide("").as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_BORDER | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE((ES_PASSWORD | ES_AUTOHSCROLL) as u32),
                16,
                40,
                412,
                26,
                Some(emg_hwnd),
                Some(HMENU(ID_EDIT_PASS as *mut _)),
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("Parola alanı oluşturulamadı: {e}"))?;
            EMERGENCY_EDIT_HWND.store(edit_hwnd.0 as isize, Ordering::SeqCst);

            let _ = CreateWindowExW(
                Default::default(),
                PCWSTR(wide("BUTTON").as_ptr()),
                PCWSTR(wide("Kilidi Aç").as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_DEFPUSHBUTTON as u32),
                16,
                80,
                110,
                30,
                Some(emg_hwnd),
                Some(HMENU(ID_BTN_UNLOCK as *mut _)),
                Some(hinst.into()),
                None,
            );
            let _ = CreateWindowExW(
                Default::default(),
                PCWSTR(wide("BUTTON").as_ptr()),
                PCWSTR(wide("Kilit + USB/İnternet Aç").as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                136,
                80,
                190,
                30,
                Some(emg_hwnd),
                Some(HMENU(ID_BTN_UNBLOCK as *mut _)),
                Some(hinst.into()),
                None,
            );
            let _ = CreateWindowExW(
                Default::default(),
                PCWSTR(wide("BUTTON").as_ptr()),
                PCWSTR(wide("İptal").as_ptr()),
                WS_CHILD | WS_VISIBLE | WS_TABSTOP | windows::Win32::UI::WindowsAndMessaging::WINDOW_STYLE(BS_PUSHBUTTON as u32),
                336,
                80,
                92,
                30,
                Some(emg_hwnd),
                Some(HMENU(ID_BTN_CANCEL as *mut _)),
                Some(hinst.into()),
                None,
            );
            let status_hwnd = CreateWindowExW(
                Default::default(),
                PCWSTR(wide("STATIC").as_ptr()),
                PCWSTR(wide("").as_ptr()),
                WS_CHILD | WS_VISIBLE,
                16,
                124,
                412,
                44,
                Some(emg_hwnd),
                Some(HMENU(ID_LBL_STATUS as *mut _)),
                Some(hinst.into()),
                None,
            )
            .map_err(|e| format!("Durum etiketi oluşturulamadı: {e}"))?;
            EMERGENCY_STATUS_HWND.store(status_hwnd.0 as isize, Ordering::SeqCst);

            if updating {
                if let Ok(mut t) = LOCK_TEXT.lock() {
                    *t = "ELab güncelleniyor — lütfen bilgisayarı kapatmayın.".into();
                }
                LOCK_ACTIVE.store(true, Ordering::SeqCst);
                let _ = ShowWindow(lock_hwnd, SW_SHOW);
            }

            // Unidirectional reply writer thread (Helper -> Service)
            std::thread::spawn(|| {
                loop {
                    let Some(raw_write_f) = open_service_ui_pipe(UI_REP_PIPE, true) else {
                        std::thread::sleep(Duration::from_secs(1));
                        continue;
                    };
                    let mut write_f = BufWriter::with_capacity(64 * 1024, raw_write_f);
                    loop {
                        let replies: Vec<PipeReply> = match HELPER_OUTBOX.lock() {
                            Ok(guard) => match HELPER_OUTBOX_CV.wait_timeout_while(
                                guard,
                                Duration::from_millis(250),
                                |q| q.is_empty(),
                            ) {
                                Ok((mut g, _)) => std::mem::take(&mut *g),
                                Err(_) => Vec::new(),
                            },
                            Err(_) => Vec::new(),
                        };
                        if replies.is_empty() {
                            continue;
                        }
                        let mut broken = false;
                        let mut wrote_any = false;
                        for r in replies {
                            match write_pipe_reply(&mut write_f, &r) {
                                Ok(()) => wrote_any = true,
                                // Pre-write validation failure (0 bytes sent): drop bad chunk & force keyframe
                                // instead of killing the writer thread on a live pipe.
                                Err(e) if e.kind() == std::io::ErrorKind::InvalidInput => {
                                    if matches!(r, PipeReply::RemoteTiles { .. }) {
                                        REMOTE_FORCE_KEYFRAME.store(true, Ordering::Release);
                                    }
                                }
                                Err(_) => {
                                    broken = true;
                                    break;
                                }
                            }
                        }
                        if broken || (wrote_any && write_f.flush().is_err()) {
                            break;
                        }
                    }
                    std::thread::sleep(Duration::from_secs(1));
                }
            });

            // Unidirectional command reader thread (Service -> Helper)
            std::thread::spawn(|| {
                loop {
                    let Some(pipe_f) = open_service_ui_pipe(UI_CMD_PIPE, false) else {
                        std::thread::sleep(Duration::from_secs(1));
                        continue;
                    };

                    let mut reader = BufReader::new(pipe_f);
                    let mut line = String::new();
                    let mut h264_decode_buf: Vec<u8> = Vec::new();
                    while let Ok(Some(cmd)) = read_pipe_command_bounded(&mut reader, &mut line) {
                        match cmd {
                                PipeCommand::Lock { text } => {
                                    if let Ok(mut g) = LOCK_TEXT.lock() {
                                        *g = text.unwrap_or_default();
                                    }
                                    LOCK_ACTIVE.store(true, Ordering::SeqCst);
                                    let h = HWND(LOCK_HWND.load(Ordering::SeqCst) as *mut _);
                                    let _ = PostMessageW(Some(h), WM_APP_LOCK_SHOW, WPARAM(0), LPARAM(0));
                                }
                                PipeCommand::Unlock => {
                                    LOCK_ACTIVE.store(false, Ordering::SeqCst);
                                    let h = HWND(LOCK_HWND.load(Ordering::SeqCst) as *mut _);
                                    let _ = PostMessageW(Some(h), WM_APP_LOCK_HIDE, WPARAM(0), LPARAM(0));
                                }
                                PipeCommand::ShowMessage { text, .. } => show_student_message_async(text),
                                PipeCommand::ShowSaveCountdown { seconds } => {
                                    show_student_message_async(format!(
                                        "Öğretmen {seconds} saniye içinde dosyaları toplayacak. Lütfen açık belgelerinizi kaydedin!"
                                    ));
                                }
                                PipeCommand::SetKvkkOverlay { text } => {
                                    if let Ok(mut g) = KVKK_TEXT.lock() {
                                        *g = text.unwrap_or_default();
                                    }
                                    let h = HWND(KVKK_HWND.load(Ordering::SeqCst) as *mut _);
                                    let _ = PostMessageW(Some(h), WM_APP_KVKK_UPDATE, WPARAM(0), LPARAM(0));
                                }
                                PipeCommand::CaptureThumb { max_width } => {
                                    let reply = match capture_screen_jpeg_win(max_width) {
                                        Ok(jpg) => PipeReply::ThumbB64 { jpeg_b64: B64.encode(jpg) },
                                        Err(message) => PipeReply::Error { message },
                                    };
                                    queue_helper_reply(reply);
                                }
                                PipeCommand::GetForegroundApp => {
                                    let name = foreground_app_name_win().unwrap_or_else(|| "Masaüstü".into());
                                    queue_helper_reply(PipeReply::ForegroundApp { display_name: name });
                                }
                                PipeCommand::EmergencyResult { ok, message } => {
                                    if let Ok(mut g) = EMERGENCY_RESULT_STATE.lock() {
                                        *g = (ok, message);
                                    }
                                    let h = HWND(EMERGENCY_HWND.load(Ordering::SeqCst) as *mut _);
                                    let _ = PostMessageW(Some(h), WM_APP_EMERGENCY_RESULT, WPARAM(0), LPARAM(0));
                                }
                                PipeCommand::ShowStart { width, height, windowed } => {
                                    SHOW_WINDOWED.store(windowed, Ordering::Relaxed);
                                    SHOW_D3D11_DISABLED.store(false, Ordering::Relaxed);
                                    if let Ok(mut dec) = SHOW_H264_DEC.lock() {
                                        *dec = MfH264Decoder::new(width, height);
                                    }
                                    let ok_s = SHOW_STAGING.lock().map(|mut fb| fb.reset(width, height)).unwrap_or(false);
                                    let ok_f = SHOW_FB.lock().map(|mut fb| fb.reset(width, height)).unwrap_or(false);
                                    if ok_s && ok_f {
                                        let h = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                        let _ = PostMessageW(Some(h), WM_APP_SHOW_START, WPARAM(0), LPARAM(0));
                                    }
                                }
                                PipeCommand::ShowH264 { is_keyframe, data } => {
                                    // Decode into our thread-local buffer WITHOUT holding SHOW_FB so
                                    // the UI thread never blocks on H.264 decode or NV12->BGRA.
                                    let mut decoded: Option<(u16, u16)> = None;
                                    if let Ok(mut dec_slot) = SHOW_H264_DEC.lock() {
                                        if dec_slot.is_none() {
                                            let dims = SHOW_FB.lock().ok().map(|fb| (fb.width, fb.height));
                                            if let Some((w, h)) = dims
                                                && w > 0
                                                && h > 0
                                            {
                                                *dec_slot = MfH264Decoder::new(w, h);
                                            }
                                        }
                                        if let Some(dec) = dec_slot.as_mut() {
                                            decoded = dec.decode(&data, is_keyframe, &mut h264_decode_buf);
                                        }
                                    }
                                    if let Some((w, h)) = decoded {
                                        if let Ok(mut fb) = SHOW_FB.lock() {
                                            fb.width = w;
                                            fb.height = h;
                                            std::mem::swap(&mut fb.bgra, &mut h264_decode_buf);
                                        }
                                        let hwnd = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                        if !hwnd.0.is_null() {
                                            let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_COMMIT, WPARAM(0), LPARAM(0));
                                        }
                                    }
                                }
                                PipeCommand::ShowTile { x, y, w, h, bgra } => {
                                    if SHOW_STAGING.lock().map(|mut fb| fb.blit_tile(x, y, w, h, &bgra)).unwrap_or(false) {
                                        let hwnd = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                        if !hwnd.0.is_null() && !SHOW_REPAINT_PENDING.swap(true, Ordering::AcqRel)
                                            && PostMessageW(Some(hwnd), WM_APP_SHOW_REPAINT, WPARAM(0), LPARAM(0)).is_err()
                                        {
                                            SHOW_REPAINT_PENDING.store(false, Ordering::Release);
                                        }
                                    }
                                }
                                PipeCommand::ShowCommit => {
                                    if commit_staging_to_front() {
                                        let hwnd = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                        if !hwnd.0.is_null() {
                                            let _ = PostMessageW(Some(hwnd), WM_APP_SHOW_COMMIT, WPARAM(0), LPARAM(0));
                                        }
                                    }
                                }
                                PipeCommand::ShowStop => {
                                    let h = HWND(SHOW_HWND.load(Ordering::SeqCst) as *mut _);
                                    let _ = PostMessageW(Some(h), WM_APP_SHOW_STOP, WPARAM(0), LPARAM(0));
                                }
                                PipeCommand::RemoteStart { control, max_fps } => {
                                    if let Ok(mut b) = REMOTE_BANNER_TEXT.lock() {
                                        b.clear();
                                    }
                                    REMOTE_CONTROL_ALLOWED.store(control, Ordering::SeqCst);
                                    REMOTE_MAX_FPS.store(max_fps.clamp(1, 30), Ordering::SeqCst);
                                    REMOTE_GEN.fetch_add(1, Ordering::SeqCst);
                                    REMOTE_ACTIVE.store(true, Ordering::SeqCst);
                                    let h = HWND(KVKK_HWND.load(Ordering::SeqCst) as *mut _);
                                    let _ = PostMessageW(Some(h), WM_APP_KVKK_UPDATE, WPARAM(0), LPARAM(0));
                                    ensure_remote_capture_thread();
                                }
                                PipeCommand::RemoteStop => {
                                    REMOTE_ACTIVE.store(false, Ordering::SeqCst);
                                    REMOTE_CONTROL_ALLOWED.store(false, Ordering::SeqCst);
                                    if let Ok(mut b) = REMOTE_BANNER_TEXT.lock() {
                                        b.clear();
                                    }
                                    let h = HWND(KVKK_HWND.load(Ordering::SeqCst) as *mut _);
                                    let _ = PostMessageW(Some(h), WM_APP_KVKK_UPDATE, WPARAM(0), LPARAM(0));
                                }
                                PipeCommand::RemoteInput { event } => {
                                    inject_remote_input_win(&event);
                                }
                                PipeCommand::Ping => {}
                            }
                    }
                    REMOTE_ACTIVE.store(false, Ordering::SeqCst);
                    REMOTE_CONTROL_ALLOWED.store(false, Ordering::SeqCst);
                    if let Ok(mut b) = REMOTE_BANNER_TEXT.lock() {
                        b.clear();
                    }
                    let h = HWND(KVKK_HWND.load(Ordering::SeqCst) as *mut _);
                    let _ = PostMessageW(Some(h), WM_APP_KVKK_UPDATE, WPARAM(0), LPARAM(0));
                    std::thread::sleep(Duration::from_secs(1));
                }
            });

            let hook = SetWindowsHookExW(WH_KEYBOARD_LL, Some(low_level_kb_proc), None, 0)
                .map_err(|e| format!("WH_KEYBOARD_LL kurulamadı: {e}"))?;
            let mouse_hook = SetWindowsHookExW(WH_MOUSE_LL, Some(low_level_mouse_proc), None, 0).ok();
            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).0 > 0 {
                // Enable Tab/Enter keyboard navigation inside the Emergency Panel dialog.
                if !IsDialogMessageW(emg_hwnd, &msg).as_bool() {
                    let _ = TranslateMessage(&msg);
                    DispatchMessageW(&msg);
                }
            }
            if let Some(mh) = mouse_hook {
                let _ = UnhookWindowsHookEx(mh);
            }
            let _ = UnhookWindowsHookEx(hook);
            set_sas_policies(false);
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lock_state_is_replayed_to_a_restarted_helper() {
        let p = UiPipeHandle::new();
        p.send(&PipeCommand::Lock { text: Some("Sınav".into()) });
        let _ = p.drain_queued(); // first helper consumed it, then got killed
        p.send(&PipeCommand::CaptureThumb { max_width: 480 });
        p.send(&PipeCommand::CaptureThumb { max_width: 480 });
        p.replay_sticky_state();
        let q = p.drain_queued();
        assert_eq!(q[0], PipeCommand::Lock { text: Some("Sınav".into()) });
        assert_eq!(q.len(), 2, "duplicate thumb requests are collapsed");
        assert!(p.is_locked());
        p.send(&PipeCommand::Unlock);
        assert!(!p.is_locked());
    }

    #[test]
    fn ipv4_cidr_parser_handles_subnets_host_and_proxy_port() {
        assert_eq!(parse_ipv4_cidr("192.168.0.0/16"), Some((0xC0A8_0000, 0xFFFF_0000)));
        assert_eq!(parse_ipv4_cidr("10.10.0.1:8080"), Some((0x0A0A_0001, 0xFFFF_FFFF)));
        assert_eq!(parse_ipv4_cidr("0.0.0.0/0"), Some((0, 0)));
        assert_eq!(parse_ipv4_cidr("invalid"), None);
    }

    #[test]
    fn show_framebuffer_enforces_bounds_and_blits_pixels_safely() {
        let mut fb = ShowFrameBuffer::default();
        assert!(!fb.reset(0, 100));
        assert!(!fb.reset(MAX_SHOW_WIDTH + 1, 100));
        assert!(fb.reset(4, 4));
        assert_eq!(fb.bgra.len(), 4 * 4 * 4);

        // Out-of-bounds, u16 overflow, and wrong payload size must be rejected without panicking.
        assert!(!fb.blit_tile(3, 0, 2, 2, &[0u8; 16]));
        assert!(!fb.blit_tile(u16::MAX, 0, 1, 1, &[0u8; 4]));
        assert!(!fb.blit_tile(0, 0, 2, 2, &[0u8; 12]));

        // Valid 2x2 blit at (1, 1) writes exact BGRA bytes.
        let tile = [0x11u8, 0x22, 0x33, 0xFF].repeat(4);
        assert!(fb.blit_tile(1, 1, 2, 2, &tile));
        let off = (4 + 1) * 4;
        assert_eq!(&fb.bgra[off..off + 4], &[0x11, 0x22, 0x33, 0xFF]);
    }

    #[test]
    fn letterbox_rect_and_pipe_pid_check_work_accurately() {
        // 16:9 source inside 4:3 destination -> pillar/letterbox top+bottom
        assert_eq!(letterbox_rect(1920, 1080, 800, 600), (0, 75, 800, 450));
        // 4:3 source inside 16:9 destination -> pillarbox left+right
        assert_eq!(letterbox_rect(800, 600, 1600, 900), (200, 0, 1200, 900));
        assert_eq!(letterbox_rect(0, 0, 800, 600), (0, 0, 800, 600));

        assert!(!verify_pipe_client_pid(0, Some(0)));
        assert!(!verify_pipe_client_pid(1234, None));
        assert!(!verify_pipe_client_pid(1234, Some(5678)));
        assert!(verify_pipe_client_pid(4242, Some(4242)));
    }

    #[test]
    fn injected_key_allowed_requires_active_control_and_tag() {
        const LLKHF_INJECTED: u32 = 0x10;
        // Student third-party SendInput (wrong tag or remote inactive or view-only) must be blocked.
        assert!(!injected_key_allowed(LLKHF_INJECTED, 0, false, false));
        assert!(!injected_key_allowed(LLKHF_INJECTED, ELAB_INPUT_TAG, false, true));
        assert!(!injected_key_allowed(LLKHF_INJECTED, ELAB_INPUT_TAG, true, false));
        assert!(!injected_key_allowed(LLKHF_INJECTED, 0xDEAD_BEEF, true, true));
        assert!(!injected_key_allowed(0, ELAB_INPUT_TAG, true, true));
        // Only active control + LLKHF_INJECTED + ELAB_INPUT_TAG passes.
        assert!(injected_key_allowed(LLKHF_INJECTED, ELAB_INPUT_TAG, true, true));
    }

    #[test]
    fn pipe_overflow_evicts_remote_input_and_preserves_lock() {
        let p = UiPipeHandle::new();
        p.send(&PipeCommand::Lock { text: Some("Sınav".into()) });
        for i in 0..(MAX_PENDING_PIPE_COMMANDS * 2) {
            p.send(&PipeCommand::RemoteInput {
                event: elab_proto::messages::RemoteInputMsg::Key {
                    vk: 0x41,
                    scan: (i % 128) as u16,
                    down: true,
                },
            });
        }
        let q = p.drain_queued();
        assert_eq!(q.len(), MAX_PENDING_PIPE_COMMANDS);
        assert!(
            q.contains(&PipeCommand::Lock { text: Some("Sınav".into()) }),
            "Lock command must never be evicted by RemoteInput bursts"
        );
    }

    #[cfg(windows)]
    #[test]
    fn binary_and_json_pipe_frames_interleave_and_enforce_bounds() {
        use std::io::BufReader;

        let tile = PipeCommand::ShowTile { x: 64, y: 128, w: 4, h: 4, bgra: vec![0xAB; 64] };
        let lock = PipeCommand::Lock { text: Some("Sınav".into()) };
        let mut wire = Vec::new();
        win_impl::write_pipe_command(&mut wire, &lock).unwrap();
        win_impl::write_pipe_command(&mut wire, &tile).unwrap();
        win_impl::write_pipe_command(&mut wire, &PipeCommand::Unlock).unwrap();

        let mut rd = BufReader::new(wire.as_slice());
        let mut line = String::new();
        assert_eq!(win_impl::read_pipe_command_bounded(&mut rd, &mut line).unwrap(), Some(lock));
        assert_eq!(win_impl::read_pipe_command_bounded(&mut rd, &mut line).unwrap(), Some(tile));
        assert_eq!(
            win_impl::read_pipe_command_bounded(&mut rd, &mut line).unwrap(),
            Some(PipeCommand::Unlock)
        );
        assert_eq!(win_impl::read_pipe_command_bounded(&mut rd, &mut line).unwrap(), None);

        // Oversized ShowTile must fail pre-write with InvalidInput without writing partial bytes.
        let huge_tile = PipeCommand::ShowTile {
            x: 0,
            y: 0,
            w: 64,
            h: 64,
            bgra: vec![0u8; elab_stream::MAX_TILE_BGRA_BYTES + 1],
        };
        let mut empty = Vec::new();
        let err = win_impl::write_pipe_command(&mut empty, &huge_tile).unwrap_err();
        assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
        assert!(empty.is_empty());

        // Interleaved binary RemoteTiles + JSON PipeReply
        let rt = crate::state::PipeReply::RemoteTiles {
            seq: 9,
            screen_w: 1920,
            screen_h: 1080,
            cursor: Some(RemoteCursor { x: 10, y: 20 }),
            tiles: vec![RemoteTile { x: 0, y: 0, w: 64, h: 64, len: 5 }],
            payload: vec![1, 2, 3, 4, 5],
            frame_end: true,
            h264: false,
            keyframe: false,
        };
        let fg = crate::state::PipeReply::ForegroundApp { display_name: "Word".into() };
        let mut rwire = Vec::new();
        win_impl::write_pipe_reply(&mut rwire, &fg).unwrap();
        win_impl::write_pipe_reply(&mut rwire, &rt).unwrap();
        let mut rrd = BufReader::new(rwire.as_slice());
        let mut rline = String::new();
        assert_eq!(win_impl::read_pipe_reply_bounded(&mut rrd, &mut rline).unwrap(), Some(fg));
        assert_eq!(win_impl::read_pipe_reply_bounded(&mut rrd, &mut rline).unwrap(), Some(rt));
        assert_eq!(win_impl::read_pipe_reply_bounded(&mut rrd, &mut rline).unwrap(), None);
    }
}
