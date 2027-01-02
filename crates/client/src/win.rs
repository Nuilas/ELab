// SPDX-License-Identifier: GPL-3.0-or-later
//! Isolated Win32 boundary module. All `unsafe` Win32/SCM/WTS/Pipe/KeyboardHook/GDI/WFP
//! calls live ONLY here. None of the mutating OS or GUI routines are called during `cargo test`.

use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool as StdAtomicBool, Ordering as StdOrdering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

use elab_proto::messages::{NO_USER_ON_SCREEN, PowerKind};
use elab_proto::remote::{RemoteCursor, RemoteTile};

/// Marker written into `MOUSEINPUT.dwExtraInfo` / `KEYBDINPUT.dwExtraInfo` by ELab's own
/// `SendInput` calls so `low_level_kb_proc` can distinguish authorized teacher control from
/// third-party student `SendInput` injection while the PC is locked (OWASP A01).
pub const ELAB_INPUT_TAG: usize = 0x4C4B_5243;

pub const HELD_CTRL: u8 = 0b0011;
pub const HELD_SHIFT: u8 = 0b1100;

/// Follows Ctrl and Shift inside the keyboard hook. A key that the hook swallows never shows up in
/// `GetAsyncKeyState`, but the emergency hotkey must work while the keyboard is closed.
pub fn track_modifiers(held: u8, vk: u16, is_down: bool) -> u8 {
    let bit = match vk {
        0x11 | 0xA2 => 0b0001,
        0xA3 => 0b0010,
        0x10 | 0xA0 => 0b0100,
        0xA1 => 0b1000,
        _ => return held,
    };
    if is_down { held | bit } else { held & !bit }
}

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

use crate::state::{LessonTool, PipeCommand};

#[cfg(windows)]
pub mod safe_fs;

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

/// Random part of the pipe names, new at every service start and handed to the helper and the
/// secure-desktop worker as `--pipe`. With fixed names a student process could take them during a
/// service restart and keep the lock screen from ever connecting (OWASP A01).
static PIPE_SUFFIX: std::sync::OnceLock<String> = std::sync::OnceLock::new();

/// Accepts only the form the service generates (32 hex digits).
pub fn set_pipe_suffix(suffix: &str) -> Result<(), String> {
    if suffix.len() != 32 || !suffix.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err("geçersiz kanal adı".into());
    }
    PIPE_SUFFIX.set(suffix.to_owned()).map_err(|_| "kanal adı zaten belirlendi".to_owned())
}

#[cfg(windows)]
fn pipe_path(base: &str) -> String {
    PIPE_SUFFIX.get().map_or_else(|| base.to_owned(), |s| format!("{base}-{s}"))
}

/// ` --pipe <suffix>` for the command line of a child process.
#[cfg(windows)]
fn pipe_arg() -> String {
    PIPE_SUFFIX.get().map(|s| format!(" --pipe {s}")).unwrap_or_default()
}

/// How far a command for the student's screen got (see [`UiPipeHandle::confirm_shown`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ScreenDelivery {
    Delivered,
    /// Nobody is logged on: it is applied at the next logon.
    NoUser,
    /// A user is logged on but the screen helper does not take commands.
    NoHelper,
}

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
    thumb_cv: Condvar,
    screenshot_wanted: StdAtomicBool,
    screenshot_asked: tokio::sync::Notify,
    /// The teacher's window with the PC cards is hidden.
    pictures_unwatched: StdAtomicBool,
    latest_fg_app: Mutex<String>,
    /// What the logged-on student typed as their name, `""` = nothing yet.
    student_name: Mutex<String>,
    expected_helper_pid: Mutex<Option<u32>>,
    /// Last lock state (`Some(text)` = locked) and overlay text, replayed whenever a new helper
    /// connects — otherwise killing the helper (or a logon) would silently unlock the PC.
    sticky_lock: Mutex<Option<Option<String>>>,
    sticky_overlay: Mutex<Option<String>>,
    /// Active broadcast window geometry `(width, height, windowed)`, replayed on helper restart.
    sticky_show: Mutex<Option<(u16, u16, bool)>>,
    /// Active remote view/control session `(control, max_fps)`, replayed if helper restarts.
    sticky_remote: Mutex<Option<(bool, u8)>>,
    /// The teacher switched the sound off: every new helper holds it off again.
    sticky_mute: StdAtomicBool,
    remote_cv: Condvar,
    /// Emergency panel requests `(password, action)` submitted from the verified user helper.
    pending_emergency: Mutex<Vec<(String, String)>>,
    /// Bounded queue of remote tile chunks emitted by the verified user helper.
    pending_remote_tiles: Mutex<VecDeque<RemoteTilesReply>>,
    /// Set when an H.264 P-frame is dropped from the pipe queue so subsequent P-frames are
    /// skipped until the next IDR keyframe instead of smearing against a stale reference.
    h264_awaiting_keyframe: StdAtomicBool,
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
    /// The verified helper is connected to the command pipe.
    helper_connected: StdAtomicBool,
    tool_seq: std::sync::atomic::AtomicU64,
    /// Answers `(id, ok, message)` nobody has picked up yet.
    tool_results: Mutex<VecDeque<(u64, bool, String)>>,
    tool_cv: Condvar,
}

/// Bound for queued helper commands while no helper is connected (prevents unbounded growth
/// while holding a full 1920×1080 broadcast frame of 510 tiles without dropping mid-frame tiles).
const MAX_PENDING_PIPE_COMMANDS: usize = 1024;

/// Id of a lesson tool whose answer nobody waits for; those of `run_tool` start at 1.
const UNASKED: u64 = 0;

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
                self.h264_awaiting_keyframe.store(false, StdOrdering::Release);
                if let Ok(mut g) = self.sticky_show.lock() {
                    *g = Some((*width, *height, *windowed));
                }
            }
            PipeCommand::ShowStop => {
                self.h264_awaiting_keyframe.store(false, StdOrdering::Release);
                if let Ok(mut g) = self.sticky_show.lock() {
                    *g = None;
                }
            }
            PipeCommand::RemoteStart { control, max_fps } => {
                if let Ok(mut g) = self.sticky_remote.lock() {
                    *g = Some((*control, *max_fps));
                }
                self.remote_cv.notify_all();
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
                    self.h264_awaiting_keyframe.store(false, StdOrdering::Release);
                    q.retain(|c| !matches!(c, PipeCommand::ShowH264 { .. }));
                } else {
                    if self.h264_awaiting_keyframe.load(StdOrdering::Acquire) {
                        return;
                    }
                    let queued_h264 = q.iter().filter(|c| matches!(c, PipeCommand::ShowH264 { .. })).count();
                    if queued_h264 >= 18 {
                        self.h264_awaiting_keyframe.store(true, StdOrdering::Release);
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
                    let evicted = q.remove(pos);
                    if matches!(evicted, PipeCommand::ShowH264 { .. }) {
                        self.h264_awaiting_keyframe.store(true, StdOrdering::Release);
                    }
                } else if matches!(
                    cmd,
                    PipeCommand::ShowTile { .. }
                        | PipeCommand::ShowH264 { .. }
                        | PipeCommand::RemoteInput { .. }
                ) {
                    if matches!(cmd, PipeCommand::ShowH264 { .. }) {
                        self.h264_awaiting_keyframe.store(true, StdOrdering::Release);
                    }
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

    /// The student's window shows nothing new until the next keyframe.
    pub fn awaits_h264_keyframe(&self) -> bool {
        // Without a logged-on user nobody takes the frames, and no keyframe would change that.
        self.is_helper_connected() && self.h264_awaiting_keyframe.load(StdOrdering::Acquire)
    }

    pub fn set_helper_connected(&self, connected: bool) {
        self.helper_connected.store(connected, StdOrdering::Release);
    }

    pub fn is_helper_connected(&self) -> bool {
        self.helper_connected.load(StdOrdering::Acquire)
    }

    /// Whether this PC currently shows the teacher's broadcast.
    pub fn is_showing(&self) -> bool {
        self.sticky_show.lock().is_ok_and(|g| g.is_some())
    }

    /// Waits until the helper has taken every queued lock and message, so the teacher is not told
    /// "locked" while nothing reaches the screen (AGENTS.md §4.6).
    pub fn confirm_shown(&self, timeout: Duration, user_logged_on: impl Fn() -> bool) -> ScreenDelivery {
        let deadline = std::time::Instant::now() + timeout;
        loop {
            let waiting = self.pending.lock().is_ok_and(|q| {
                q.iter().any(|c| matches!(c, PipeCommand::Lock { .. } | PipeCommand::ShowMessage { .. }))
            });
            if self.helper_connected.load(StdOrdering::Acquire) && !waiting {
                return ScreenDelivery::Delivered;
            }
            if !user_logged_on() {
                return ScreenDelivery::NoUser;
            }
            if std::time::Instant::now() >= deadline {
                return ScreenDelivery::NoHelper;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
    }

    /// Runs a lesson tool in the student's session and waits for what became of it. Unlike a lock
    /// it never waits for a logon: a page that opens after the lesson would only confuse.
    pub fn run_tool(
        &self,
        tool: LessonTool,
        timeout: Duration,
        user_logged_on: impl Fn() -> bool,
    ) -> Result<String, String> {
        if !user_logged_on() {
            return Err(NO_USER_ON_SCREEN.into());
        }
        if !self.is_helper_connected() {
            return Err("ekran yardımcısı bağlı değil".into());
        }
        let id = self.tool_seq.fetch_add(1, StdOrdering::Relaxed) + 1;
        self.send(&PipeCommand::Tool { id, tool });
        let deadline = std::time::Instant::now() + timeout;
        let mut results = self.tool_results.lock().map_err(|_| "iç hata")?;
        loop {
            if let Some(pos) = results.iter().position(|(got, ..)| *got == id) {
                return match results.remove(pos) {
                    Some((_, true, message)) => Ok(message),
                    Some((_, false, message)) => Err(message),
                    None => Err("iç hata".into()),
                };
            }
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                break;
            }
            results = self.tool_cv.wait_timeout(results, left).map_err(|_| "iç hata")?.0;
        }
        drop(results);
        if let Ok(mut q) = self.pending.lock() {
            q.retain(|c| !matches!(c, PipeCommand::Tool { id: queued, .. } if *queued == id));
        }
        Err("öğrenci ekranı yanıt vermedi".into())
    }

    /// Switches the sound off for as long as the teacher wants, or on again. The helper holds it
    /// off; without a logged-on user the next one starts with it. What failed is taken back, so
    /// that the PC never stays silent while the teacher is told that the command failed.
    pub fn set_muted(
        &self,
        on: bool,
        timeout: Duration,
        user_logged_on: impl Fn() -> bool,
    ) -> Result<String, String> {
        let before = self.sticky_mute.swap(on, StdOrdering::AcqRel);
        if !user_logged_on() {
            let then = if on { "kullanıcı oturum açınca ses kapatılacak" } else { "ses serbest" };
            return Ok(format!("{NO_USER_ON_SCREEN}; {then}"));
        }
        let result = self.run_tool(LessonTool::Mute { on }, timeout, user_logged_on);
        if result.is_err() {
            self.sticky_mute.store(before, StdOrdering::Release);
            if before != on && self.is_helper_connected() {
                self.send(&PipeCommand::Tool { id: UNASKED, tool: LessonTool::Mute { on: before } });
            }
        }
        result
    }

    /// Nobody holds the sound off any more: the teacher is gone, or the emergency password was given.
    pub fn release_mute(&self) {
        if self.sticky_mute.swap(false, StdOrdering::AcqRel) {
            self.send(&PipeCommand::Tool { id: UNASKED, tool: LessonTool::Mute { on: false } });
        }
    }

    pub fn is_muted(&self) -> bool {
        self.sticky_mute.load(StdOrdering::Acquire)
    }

    pub fn store_tool_result(&self, id: u64, ok: bool, message: String) {
        const MAX_UNREAD: usize = 16;
        if id == UNASKED {
            return;
        }
        if let Ok(mut results) = self.tool_results.lock() {
            if results.len() >= MAX_UNREAD {
                results.pop_front();
            }
            results.push_back((id, ok, message.chars().take(200).collect()));
            self.tool_cv.notify_all();
        }
    }

    pub fn is_locked(&self) -> bool {
        self.sticky_lock.lock().map(|g| g.is_some()).unwrap_or(false)
    }

    /// Called when a verified helper connects: re-applies show + overlay + lock + remote (lock stays
    /// on top) and the sound that is held off.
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
                        | PipeCommand::Tool { id: UNASKED, .. }
                )
            });
            let mut front: Vec<PipeCommand> = Vec::new();
            if self.is_muted() {
                front.push(PipeCommand::Tool { id: UNASKED, tool: LessonTool::Mute { on: true } });
            }
            if let Some((width, height, windowed)) = show {
                // The new helper's decoder can start with a keyframe only.
                self.h264_awaiting_keyframe.store(true, StdOrdering::Release);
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

    #[cfg(test)]
    pub(crate) fn drain_queued(&self) -> Vec<PipeCommand> {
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

    /// Sleeps until a remote session is active or `timeout` is over; `true` when one is active.
    pub fn wait_remote_active(&self, timeout: Duration) -> bool {
        let Ok(guard) = self.sticky_remote.lock() else {
            std::thread::sleep(timeout);
            return false;
        };
        self.remote_cv
            .wait_timeout_while(guard, timeout, |r| r.is_none())
            .is_ok_and(|(r, _)| r.is_some())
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
        self.thumb_cv.notify_all();
    }

    /// Asks the helper for the screen and the app in front and waits for the picture, so the
    /// teacher sees the screen as it is now and not as it was one round ago.
    pub fn fresh_picture(&self, max_width: u16, wait: Duration) -> Option<Vec<u8>> {
        *self.latest_thumb_jpeg.lock().ok()? = None;
        self.send(&PipeCommand::GetForegroundApp);
        self.send(&PipeCommand::CaptureThumb { max_width });
        let picture = self.latest_thumb_jpeg.lock().ok()?;
        let (mut picture, _) = self.thumb_cv.wait_timeout_while(picture, wait, |p| p.is_none()).ok()?;
        picture.take()
    }

    pub fn set_pictures_watched(&self, watched: bool) {
        self.pictures_unwatched.store(!watched, StdOrdering::Release);
    }

    pub fn are_pictures_watched(&self) -> bool {
        !self.pictures_unwatched.load(StdOrdering::Acquire)
    }

    /// The next picture is a full-size one.
    pub fn request_screenshot(&self) {
        self.screenshot_wanted.store(true, StdOrdering::Release);
        self.screenshot_asked.notify_one();
    }

    /// Resolves once a screenshot is requested, so that it need not wait for the next round.
    pub async fn screenshot_asked(&self) {
        self.screenshot_asked.notified().await;
    }

    pub fn take_screenshot_request(&self) -> bool {
        self.screenshot_wanted.swap(false, StdOrdering::AcqRel)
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

    /// An empty name takes the last one away: the helper is gone, and a new one says it again.
    pub fn store_student_name(&self, name: String) {
        if let Ok(mut g) = self.student_name.lock() {
            *g = name;
        }
    }

    pub fn student_name(&self) -> String {
        self.student_name.lock().map(|g| g.clone()).unwrap_or_default()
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
        let _ = set_pipe_suffix(&uuid::Uuid::new_v4().simple().to_string());
        Some(win_impl::start_pipe_and_supervisor_win(exe_path, pipe))
    }
    #[cfg(not(windows))]
    {
        let _ = (exe_path, pipe);
        None
    }
}

/// `true` while a user is logged on at the console.
pub fn has_logged_on_user() -> bool {
    #[cfg(windows)]
    {
        win_impl::has_logged_on_user()
    }
    #[cfg(not(windows))]
    {
        false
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

/// A started process together with everything it starts afterwards, to end them all at once.
/// Something the process starts before [`ProcessTree::adopt`] returns is not covered.
pub struct ProcessTree {
    #[cfg(windows)]
    job: Option<win_impl::ProcessTreeWin>,
}

impl ProcessTree {
    pub fn adopt(child: &std::process::Child) -> Self {
        #[cfg(not(windows))]
        let _ = child;
        Self {
            #[cfg(windows)]
            job: win_impl::ProcessTreeWin::adopt(child),
        }
    }

    pub fn kill(&self, child: &mut std::process::Child) {
        #[cfg(windows)]
        if let Some(job) = &self.job {
            job.terminate();
        }
        let _ = child.kill();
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
mod win_impl;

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
    fn a_lesson_tool_reports_its_own_result() {
        let mute = || LessonTool::Mute { on: true };
        let p = std::sync::Arc::new(UiPipeHandle::new());
        assert_eq!(p.run_tool(mute(), Duration::ZERO, || false), Err(NO_USER_ON_SCREEN.into()));
        assert!(p.run_tool(mute(), Duration::ZERO, || true).is_err(), "no helper");
        p.set_helper_connected(true);
        assert!(p.run_tool(mute(), Duration::ZERO, || true).is_err(), "no answer");
        assert!(p.drain_queued().is_empty(), "a tool nobody waits for is not run later");

        let helper = {
            let p = p.clone();
            std::thread::spawn(move || {
                loop {
                    if let Some(PipeCommand::Tool { id, .. }) = p.drain_queued().first() {
                        p.store_tool_result(id - 1, false, "eski".into());
                        p.store_tool_result(*id, true, "ses kapatıldı".into());
                        return;
                    }
                    std::thread::yield_now();
                }
            })
        };
        assert_eq!(p.run_tool(mute(), Duration::from_secs(30), || true), Ok("ses kapatıldı".into()));
        helper.join().unwrap();
    }

    #[test]
    fn the_sound_stays_off_until_the_teacher_or_the_emergency_password_frees_it() {
        let again = |on| PipeCommand::Tool { id: UNASKED, tool: LessonTool::Mute { on } };
        let p = UiPipeHandle::new();
        assert!(p.set_muted(true, Duration::ZERO, || false).is_ok(), "waits for the logon");
        p.replay_sticky_state();
        assert_eq!(p.drain_queued(), [again(true)]);
        p.replay_sticky_state();
        assert_eq!(p.drain_queued(), [again(true)], "also in a helper that was ended and restarted");

        p.release_mute();
        assert!(!p.is_muted());
        assert_eq!(p.drain_queued(), [again(false)]);
        p.release_mute();
        assert!(p.drain_queued().is_empty(), "a sound nobody holds is left alone");

        p.set_helper_connected(true);
        assert!(p.set_muted(true, Duration::ZERO, || true).is_err(), "no answer");
        assert!(!p.is_muted(), "the teacher is told that it failed, so it must not happen later");
        assert_eq!(p.drain_queued(), [again(false)]);
    }

    #[test]
    fn the_teacher_is_told_who_sits_at_the_pc_until_the_helper_is_gone() {
        let p = UiPipeHandle::new();
        assert_eq!(p.student_name(), "");
        p.store_student_name("Ali Veli".into());
        assert_eq!(p.student_name(), "Ali Veli");
        p.store_student_name(String::new());
        assert_eq!(p.student_name(), "");
    }

    #[test]
    fn a_picture_is_the_one_asked_for_and_not_a_leftover() {
        let p = std::sync::Arc::new(UiPipeHandle::new());
        p.store_thumb_jpeg(vec![1]);
        assert_eq!(p.fresh_picture(960, Duration::ZERO), None, "an old picture is dropped");
        let _ = p.drain_queued();
        let helper = {
            let p = p.clone();
            std::thread::spawn(move || {
                let asked = loop {
                    let q = p.drain_queued();
                    if !q.is_empty() {
                        break q;
                    }
                    std::thread::yield_now();
                };
                p.store_thumb_jpeg(vec![2]);
                asked
            })
        };
        assert_eq!(p.fresh_picture(960, Duration::from_secs(30)), Some(vec![2]));
        assert!(!helper.join().unwrap().is_empty());

        assert!(!p.take_screenshot_request());
        p.request_screenshot();
        assert!(p.take_screenshot_request());
        assert!(!p.take_screenshot_request(), "answered once");
    }

    #[test]
    fn a_remote_session_wakes_the_waiting_supervisor() {
        let p = std::sync::Arc::new(UiPipeHandle::new());
        assert!(!p.wait_remote_active(Duration::ZERO));
        let waiter = {
            let p = p.clone();
            std::thread::spawn(move || p.wait_remote_active(Duration::from_secs(30)))
        };
        p.send(&PipeCommand::RemoteStart { control: false, max_fps: 30 });
        assert!(waiter.join().unwrap());
        p.send(&PipeCommand::RemoteStop);
        assert!(!p.wait_remote_active(Duration::ZERO));
    }

    #[test]
    fn lock_counts_as_shown_only_once_the_helper_took_it() {
        let p = UiPipeHandle::new();
        p.send(&PipeCommand::Lock { text: None });
        assert_eq!(p.confirm_shown(Duration::ZERO, || true), ScreenDelivery::NoHelper);
        assert_eq!(p.confirm_shown(Duration::ZERO, || false), ScreenDelivery::NoUser);
        p.set_helper_connected(true);
        assert_eq!(p.confirm_shown(Duration::ZERO, || true), ScreenDelivery::NoHelper, "still queued");
        let _ = p.drain_queued();
        assert_eq!(p.confirm_shown(Duration::ZERO, || true), ScreenDelivery::Delivered);
        p.set_helper_connected(false);
        assert_eq!(p.confirm_shown(Duration::ZERO, || true), ScreenDelivery::NoHelper);
    }

    #[test]
    fn pipe_suffix_accepts_only_generated_values() {
        for bad in ["", "abc", r"..\elab-ui-cmd", "g0000000000000000000000000000000"] {
            assert!(set_pipe_suffix(bad).is_err(), "{bad}");
        }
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
    fn emergency_hotkey_modifiers_are_followed_without_windows() {
        let ctrl = track_modifiers(0, 0xA2, true);
        let both = track_modifiers(ctrl, 0xA1, true);
        assert!(both & HELD_CTRL != 0 && both & HELD_SHIFT != 0);
        assert_eq!(track_modifiers(both, 0x76, true), both, "F7 is no modifier");
        let right_too = track_modifiers(both, 0xA3, true);
        let left_up = track_modifiers(right_too, 0xA2, false);
        assert!(left_up & HELD_CTRL != 0, "the other Ctrl is still down");
        assert_eq!(track_modifiers(track_modifiers(left_up, 0xA3, false), 0xA1, false), 0);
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
