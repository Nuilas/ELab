// SPDX-License-Identifier: GPL-3.0-or-later
//! Client side of Phase 1b remote view / remote control (plan.md §0 2026-12-16, §13).
//!
//! Pure, `#![forbid(unsafe_code)]` module providing:
//! 1. [`RemoteTileEncoder`] — 64×64 lossless BGRA tile differ + zstd compressor used by the
//!    user-session UI helper. Automatically chunks large frames (e.g. initial 1080p/4K full frame)
//!    so every serialized `RemoteFrameHeader` stays comfortably under `MAX_HEADER_BYTES` (16 KiB)
//!    and every pipe JSON line stays under `MAX_PIPE_LINE_BYTES` (4 MiB).
//! 2. [`RemoteClientState`] — Session 0 service-side session gate. Enforces:
//!    - strict `session_id` matching,
//!    - `control == true` check before forwarding any `Input` event to the helper,
//!    - `validate_input` + per-second rate cap (`REMOTE_MAX_INPUT_PER_SEC`),
//!    - immediate stop + overlay cleanup on mTLS disconnect or helper failure,
//!    - outbound `RemoteFrame` validation (`validate_frame_header`) before queuing to the server.

#![forbid(unsafe_code)]

use elab_proto::remote::{
    REMOTE_MAX_FPS, REMOTE_MAX_H, REMOTE_MAX_INPUT_PER_SEC, REMOTE_MAX_W, REMOTE_TILE,
    REMOTE_TILE_MAX_COMPRESSED, RemoteCtlMsg, RemoteCursor, RemoteFrameHeader, RemoteInputFrame,
    RemoteTile, validate_ctl, validate_frame_header, validate_input,
};
use elab_proto::{Frame, FrameKind};

use crate::state::PipeCommand;
use crate::win::UiPipeHandle;

/// Maximum tiles per `RemoteFrame` chunk so the JSON header stays well below `MAX_HEADER_BYTES`
/// (220 tiles × ~46 B ≈ 10.1 KiB < 16 KiB) and `REMOTE_MAX_TILES_PER_FRAME` (256).
pub const MAX_REMOTE_TILES_PER_CHUNK: usize = 220;
const _: () = assert!(MAX_REMOTE_TILES_PER_CHUNK <= elab_proto::remote::REMOTE_MAX_TILES_PER_FRAME);
/// Maximum compressed payload bytes per chunk so base64-encoded pipe JSON stays below 4 MiB.
pub const MAX_REMOTE_CHUNK_PAYLOAD_BYTES: usize = 2 * 1024 * 1024;

/// Clamps capture dimensions to `<= 3840×2160` while preserving aspect ratio.
pub fn clamp_remote_dimensions(src_w: u32, src_h: u32) -> (u16, u16) {
    let w = src_w.max(1);
    let h = src_h.max(1);
    let max_w = u32::from(REMOTE_MAX_W);
    let max_h = u32::from(REMOTE_MAX_H);
    if w <= max_w && h <= max_h {
        return (w as u16, h as u16);
    }
    let scale_w = f64::from(max_w) / f64::from(w);
    let scale_h = f64::from(max_h) / f64::from(h);
    let scale = scale_w.min(scale_h);
    let dst_w = ((f64::from(w) * scale).round() as u32).clamp(1, max_w) as u16;
    let dst_h = ((f64::from(h) * scale).round() as u32).clamp(1, max_h) as u16;
    (dst_w, dst_h)
}

/// Maps a Win32 virtual-screen cursor coordinate `(cur_x, cur_y)` inside `virtual_rect`
/// `(vx, vy, vw, vh)` into `[0..dst_w-1, 0..dst_h-1]`.
pub fn scale_cursor_to_remote(
    cursor: (i32, i32),
    virtual_rect: (i32, i32, i32, i32),
    dst: (u16, u16),
) -> Option<RemoteCursor> {
    let (cur_x, cur_y) = cursor;
    let (vx, vy, vw, vh) = virtual_rect;
    let (dst_w, dst_h) = dst;
    if vw <= 0 || vh <= 0 || dst_w == 0 || dst_h == 0 {
        return None;
    }
    let rx = cur_x.checked_sub(vx)?;
    let ry = cur_y.checked_sub(vy)?;
    if rx < 0 || ry < 0 || rx >= vw || ry >= vh {
        return None;
    }
    let sx = ((i64::from(rx) * i64::from(dst_w)) / i64::from(vw)).clamp(0, i64::from(dst_w - 1)) as u16;
    let sy = ((i64::from(ry) * i64::from(dst_h)) / i64::from(vh)).clamp(0, i64::from(dst_h - 1)) as u16;
    Some(RemoteCursor { x: sx, y: sy })
}

/// Changed tiles per tick that still count as "calm" (typing, a blinking caret, a clock) and are
/// cheap enough to send lossless; anything bigger is motion and goes through H.264.
pub const REMOTE_CALM_TILES: usize = 8;
/// Calm ticks (~0.5 s) after which the picture is repeated lossless (plan.md §13 "Netleştirme").
const REMOTE_CALM_TICKS: u32 = 15;
/// Idle ticks (~5 s) after which an empty frame keeps the teacher's 10 s stall warning away.
const REMOTE_HEARTBEAT_TICKS: u32 = 150;

/// How to send the current capture of a remote view/control session.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RemoteStep {
    /// Moving picture, or an H.264 frame that sharpens the previous one.
    Video,
    /// Lossless tiles: all of them (`full`, right after video) or those changed since the last step.
    Tiles { full: bool },
    /// Calm picture that cannot be sent as tiles.
    Idle,
}

/// Switches a remote session from H.264 to lossless tiles once the picture is calm. H.264 halves
/// the colour resolution and a lone keyframe is blurred, so text would otherwise stay unreadable.
#[derive(Debug, Default)]
pub struct StillTracker {
    calm_ticks: u32,
    idle_ticks: u32,
    sharp: bool,
}

impl StillTracker {
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// `changed_tiles` counts tiles that differ from the previous capture (`usize::MAX` = new
    /// picture); `tiles_possible` is false for odd screen sizes, which H.264 has to crop.
    pub fn next(&mut self, changed_tiles: usize, tiles_possible: bool) -> RemoteStep {
        if changed_tiles > REMOTE_CALM_TILES {
            self.reset();
            return RemoteStep::Video;
        }
        self.calm_ticks = self.calm_ticks.saturating_add(1);
        if self.calm_ticks < REMOTE_CALM_TICKS && !self.sharp {
            RemoteStep::Video
        } else if tiles_possible {
            // The teacher side may have dropped its tile picture while H.264 was running.
            let full = !std::mem::replace(&mut self.sharp, true);
            RemoteStep::Tiles { full }
        } else {
            RemoteStep::Idle
        }
    }

    /// Call once per tile step; returns `true` when an empty heartbeat frame is due.
    pub fn heartbeat_due(&mut self, sent_something: bool) -> bool {
        self.idle_ticks = if sent_something { 0 } else { self.idle_ticks + 1 };
        let due = self.idle_ticks >= REMOTE_HEARTBEAT_TICKS;
        if due {
            self.idle_ticks = 0;
        }
        due
    }
}

/// Counts 64×64 tiles that differ between two equally sized BGRA pictures, stopping at `limit`.
pub fn count_changed_tiles(prev: &[u8], cur: &[u8], w: u16, h: u16, limit: usize) -> usize {
    let (w, h) = (usize::from(w), usize::from(h));
    if prev.len() != cur.len() || cur.len() != w * h * 4 {
        return usize::MAX;
    }
    if prev == cur {
        return 0;
    }
    let edge = usize::from(REMOTE_TILE);
    let mut changed = 0;
    for y in (0..h).step_by(edge) {
        for x in (0..w).step_by(edge) {
            let row = edge.min(w - x) * 4;
            let differs = (y..h.min(y + edge)).any(|r| {
                let off = (r * w + x) * 4;
                prev[off..off + row] != cur[off..off + row]
            });
            if differs {
                changed += 1;
                if changed >= limit {
                    return changed;
                }
            }
        }
    }
    changed
}

/// A picture stamp that no other picture of this process has.
pub fn next_picture_stamp() -> u64 {
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// The picture last sent to the teacher. Equal non-zero stamps mean equal pictures, which saves
/// comparing and copying 8 MB per tick on a still screen; `0`: the source cannot tell.
#[derive(Default)]
pub struct PreviousPicture {
    bgra: Vec<u8>,
    stamp: u64,
}

impl PreviousPicture {
    pub fn clear(&mut self) {
        self.bgra.clear();
        self.stamp = 0;
    }

    /// `false` also when there is no previous picture.
    pub fn same_size(&self, bgra: &[u8]) -> bool {
        self.bgra.len() == bgra.len()
    }

    fn is(&self, bgra: &[u8], stamp: u64) -> bool {
        stamp != 0 && stamp == self.stamp && self.same_size(bgra)
    }

    /// [`count_changed_tiles`] from the previous picture to `bgra`.
    pub fn changed_tiles(&mut self, bgra: &[u8], stamp: u64, w: u16, h: u16, limit: usize) -> usize {
        if self.is(bgra, stamp) {
            return 0;
        }
        let changed = count_changed_tiles(&self.bgra, bgra, w, h, limit);
        if changed == 0 {
            self.stamp = stamp;
        }
        changed
    }

    pub fn remember(&mut self, bgra: &[u8], stamp: u64) {
        if !self.is(bgra, stamp) {
            self.bgra.clear();
            self.bgra.extend_from_slice(bgra);
            self.stamp = stamp;
        }
    }
}

/// Source pixels and weights (sum 256) covering each destination pixel of one axis.
fn area_weights(src: usize, dst: usize) -> Vec<(usize, Vec<u32>)> {
    (0..dst)
        .map(|d| {
            // In units of 1/dst source pixels every destination pixel covers exactly `src` units.
            let (start, end) = (d * src, (d + 1) * src);
            let first = start / dst;
            let last = (end - 1) / dst;
            let mut acc = 0usize;
            let mut used = 0u32;
            let weights = (first..=last)
                .map(|s| {
                    acc += end.min((s + 1) * dst) - start.max(s * dst);
                    let upto = (acc * 256 / src) as u32;
                    let weight = upto - used;
                    used = upto;
                    weight
                })
                .collect();
            (first, weights)
        })
        .collect()
}

/// Shrinks top-down BGRA by averaging the covered area. Skipping pixels instead (nearest
/// neighbour) drops strokes of small letters.
pub fn downscale_bgra_area(
    src: &[u8],
    pitch: usize,
    (sw, sh): (usize, usize),
    (dw, dh): (usize, usize),
    out: &mut Vec<u8>,
) -> bool {
    if dw == 0 || dh == 0 || dw > sw || dh > sh || pitch < sw * 4 || src.len() < pitch * sh {
        return false;
    }
    out.resize(dw * dh * 4, 0);
    let columns = area_weights(sw, dw);
    let mut sum = vec![0u32; dw * 3];
    for ((first_row, row_weights), dst_row) in
        area_weights(sh, dh).iter().zip(out.chunks_exact_mut(dw * 4))
    {
        sum.fill(0);
        for (i, &wy) in row_weights.iter().enumerate() {
            let row = &src[(first_row + i) * pitch..][..sw * 4];
            for ((first_col, col_weights), acc) in columns.iter().zip(sum.as_chunks_mut::<3>().0) {
                let mut px = [0u32; 3];
                for (p, &wx) in row[first_col * 4..].as_chunks::<4>().0.iter().zip(col_weights) {
                    for c in 0..3 {
                        px[c] += u32::from(p[c]) * wx;
                    }
                }
                for c in 0..3 {
                    acc[c] += px[c] * wy;
                }
            }
        }
        for (d, acc) in dst_row.as_chunks_mut::<4>().0.iter_mut().zip(sum.as_chunks::<3>().0) {
            for c in 0..3 {
                d[c] = ((acc[c] + 32_768) >> 16).min(255) as u8;
            }
            d[3] = 255;
        }
    }
    true
}

/// One wire-ready chunk of changed 64×64 zstd tiles produced by [`RemoteTileEncoder`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EncodedRemoteChunk {
    pub seq: u64,
    pub screen_w: u16,
    pub screen_h: u16,
    pub cursor: Option<RemoteCursor>,
    pub tiles: Vec<RemoteTile>,
    pub payload: Vec<u8>,
    pub frame_end: bool,
}

/// Stateful 64×64 lossless BGRA tile differ + zstd encoder (lives in the user-session helper).
#[derive(Default)]
pub struct RemoteTileEncoder {
    prev_w: u16,
    prev_h: u16,
    prev_bgra: Vec<u8>,
    /// Stamp of `prev_bgra`; see [`PreviousPicture`].
    prev_stamp: u64,
    prev_cursor: Option<RemoteCursor>,
    seq: u64,
    compressor: Option<zstd::bulk::Compressor<'static>>,
    tile_raw: Vec<u8>,
    tile_compressed: Vec<u8>,
}

impl RemoteTileEncoder {
    pub fn new() -> Self {
        Self::default()
    }

    /// Resets previous frame state so the next capture emits a full keyframe and restarts `seq`.
    pub fn reset(&mut self) {
        self.force_keyframe();
        self.seq = 0;
    }

    /// Forces the next capture to emit a full keyframe while preserving monotonic `seq`.
    pub fn force_keyframe(&mut self) {
        self.prev_w = 0;
        self.prev_h = 0;
        self.prev_bgra.clear();
        self.prev_stamp = 0;
        self.prev_cursor = None;
    }

    /// Diffs `bgra` (`screen_w * screen_h * 4`) against the previous frame and encodes only
    /// changed 64×64 tiles using zstd. Returns zero chunks if neither pixels nor cursor changed.
    /// `stamp` identifies the picture ([`PreviousPicture`]).
    pub fn encode_frame(
        &mut self,
        screen_w: u16,
        screen_h: u16,
        bgra: &[u8],
        stamp: u64,
        cursor: Option<RemoteCursor>,
    ) -> Result<Vec<EncodedRemoteChunk>, String> {
        if screen_w == 0 || screen_h == 0 || screen_w > REMOTE_MAX_W || screen_h > REMOTE_MAX_H {
            return Err(format!("geçersiz uzak ekran boyutu {screen_w}x{screen_h}"));
        }
        let w = usize::from(screen_w);
        let h = usize::from(screen_h);
        let expected = w
            .checked_mul(h)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| "ekran boyutu taşması".to_owned())?;
        if bgra.len() != expected {
            return Err("BGRA tampon boyutu çözünürlükle uyuşmuyor".into());
        }
        let cursor = cursor.filter(|c| c.x < screen_w && c.y < screen_h);

        let full = self.prev_w != screen_w || self.prev_h != screen_h || self.prev_bgra.len() != expected;
        if self.compressor.is_none() {
            self.compressor = Some(
                zstd::bulk::Compressor::new(1)
                    .map_err(|e| format!("zstd sıkıştırıcı başlatılamadı: {e}"))?,
            );
        }
        let tile_edge = usize::from(REMOTE_TILE);
        let max_tile_raw = tile_edge * tile_edge * 4;
        if self.tile_raw.capacity() < max_tile_raw {
            self.tile_raw.reserve(max_tile_raw - self.tile_raw.capacity());
        }
        let max_comp = REMOTE_TILE_MAX_COMPRESSED as usize;
        if self.tile_compressed.len() < max_comp {
            self.tile_compressed.resize(max_comp, 0);
        }
        let mut chunks: Vec<EncodedRemoteChunk> = Vec::new();
        let mut cur_tiles: Vec<RemoteTile> = Vec::new();
        let mut cur_payload: Vec<u8> = Vec::new();

        let unchanged = !full && stamp != 0 && stamp == self.prev_stamp;
        let mut y = if unchanged { h } else { 0 };
        while y < h {
            let th = tile_edge.min(h - y);
            let mut x = 0usize;
            while x < w {
                let tw = tile_edge.min(w - x);
                let row_bytes = tw * 4;
                let changed = if full {
                    true
                } else {
                    let mut diff = false;
                    for r in 0..th {
                        let off = ((y + r) * w + x) * 4;
                        if bgra[off..off + row_bytes] != self.prev_bgra[off..off + row_bytes] {
                            diff = true;
                            break;
                        }
                    }
                    diff
                };

                if changed {
                    self.tile_raw.clear();
                    for r in 0..th {
                        let off = ((y + r) * w + x) * 4;
                        let row_slice = &bgra[off..off + row_bytes];
                        self.tile_raw.extend_from_slice(row_slice);
                        if !full {
                            self.prev_bgra[off..off + row_bytes].copy_from_slice(row_slice);
                        }
                    }
                    let comp_res = self
                        .compressor
                        .as_mut()
                        .ok_or_else(|| "zstd sıkıştırıcı hazır değil".to_owned())
                        .and_then(|c| {
                            c.compress_to_buffer(&self.tile_raw, &mut self.tile_compressed)
                                .map_err(|e| format!("zstd karo sıkıştırma hatası: {e}"))
                        });
                    let comp_len = match comp_res {
                        Ok(n) if n > 0 && n <= max_comp => n,
                        Ok(_) => {
                            self.force_keyframe();
                            return Err("sıkıştırılmış karo boyutu sınırı aşıldı".into());
                        }
                        Err(e) => {
                            self.force_keyframe();
                            return Err(e);
                        }
                    };

                    let would_overflow_tiles = cur_tiles.len() >= MAX_REMOTE_TILES_PER_CHUNK;
                    let would_overflow_bytes = !cur_tiles.is_empty()
                        && cur_payload.len().saturating_add(comp_len) > MAX_REMOTE_CHUNK_PAYLOAD_BYTES;
                    if would_overflow_tiles || would_overflow_bytes {
                        self.seq = self.seq.saturating_add(1);
                        chunks.push(EncodedRemoteChunk {
                            seq: self.seq,
                            screen_w,
                            screen_h,
                            cursor,
                            tiles: std::mem::take(&mut cur_tiles),
                            payload: std::mem::take(&mut cur_payload),
                            frame_end: false,
                        });
                    }

                    cur_tiles.push(RemoteTile {
                        x: x as u16,
                        y: y as u16,
                        w: tw as u16,
                        h: th as u16,
                        len: comp_len as u32,
                    });
                    cur_payload.extend_from_slice(&self.tile_compressed[..comp_len]);
                }
                x += tile_edge;
            }
            y += tile_edge;
        }

        if !cur_tiles.is_empty() || (chunks.is_empty() && (full || cursor != self.prev_cursor)) {
            self.seq = self.seq.saturating_add(1);
            chunks.push(EncodedRemoteChunk {
                seq: self.seq,
                screen_w,
                screen_h,
                cursor,
                tiles: cur_tiles,
                payload: cur_payload,
                frame_end: true,
            });
        } else if let Some(last) = chunks.last_mut() {
            last.frame_end = true;
        }

        if full {
            self.prev_w = screen_w;
            self.prev_h = screen_h;
            self.prev_bgra.clear();
            self.prev_bgra.extend_from_slice(bgra);
        }
        self.prev_stamp = stamp;
        self.prev_cursor = cursor;
        Ok(chunks)
    }
}

#[derive(Clone, Debug)]
struct ActiveRemoteSession {
    session_id: String,
    control: bool,
    max_fps: u8,
    /// Monotonic per-session sequence assigned by the service so stale helper tiles from an
    /// earlier session can never poison `last_seq` on the server.
    next_seq: u64,
    input_window_start_ms: i64,
    input_count: u32,
}

/// Session 0 service-side coordinator for remote view / remote control.
/// `net.rs` wires incoming `FrameKind::RemoteCtl` / `FrameKind::Input` and periodic draining here.
#[derive(Default)]
pub struct RemoteClientState {
    active: Option<ActiveRemoteSession>,
}

impl RemoteClientState {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn is_active(&self) -> bool {
        self.active.is_some()
    }

    fn status_frame(session_id: String, ok: bool, message: String) -> Frame {
        let header_json = serde_json::to_string(&RemoteCtlMsg::Status { session_id, ok, message })
            .unwrap_or_default();
        Frame { kind: FrameKind::RemoteCtl, header_json, payload: Vec::new() }
    }

    /// Processes a `FrameKind::RemoteCtl` message from the teacher server.
    /// Optionally returns a `RemoteCtlMsg::Status` frame to send back immediately.
    pub fn handle_ctl(&mut self, msg: RemoteCtlMsg, ui_pipe: &UiPipeHandle) -> Option<Frame> {
        if let Err(e) = validate_ctl(&msg) {
            return match msg {
                RemoteCtlMsg::Start { session_id, .. }
                    if elab_proto::remote::validate_session_id(&session_id).is_ok() =>
                {
                    Some(Self::status_frame(session_id, false, e.to_string()))
                }
                _ => None,
            };
        }

        match msg {
            RemoteCtlMsg::Start { session_id, control, max_fps } => {
                if !ui_pipe.has_remote_target() {
                    // Stop any stale session state; neither user helper nor console session is available.
                    if self.active.take().is_some() {
                        ui_pipe.send(&PipeCommand::RemoteStop);
                    }
                    return Some(Self::status_frame(
                        session_id,
                        false,
                        "aktif konsol oturumu veya yardımcı yok".into(),
                    ));
                }
                let fps = max_fps.clamp(1, REMOTE_MAX_FPS);
                // Discard any queued tiles/statuses from a previous session before starting anew.
                let _ = ui_pipe.drain_remote_tiles();
                let _ = ui_pipe.drain_remote_statuses();
                let _ = ui_pipe.take_remote_tiles_dropped();
                self.active = Some(ActiveRemoteSession {
                    session_id: session_id.clone(),
                    control,
                    max_fps: fps,
                    next_seq: 0,
                    input_window_start_ms: 0,
                    input_count: 0,
                });
                ui_pipe.send(&PipeCommand::RemoteStart { control, max_fps: fps });
                Some(Self::status_frame(session_id, true, "uzaktan oturum başlatıldı".into()))
            }
            RemoteCtlMsg::Stop { session_id } => {
                if self.active.as_ref().is_some_and(|s| s.session_id == session_id) {
                    self.active = None;
                    ui_pipe.send(&PipeCommand::RemoteStop);
                    let _ = ui_pipe.drain_remote_tiles();
                    let _ = ui_pipe.take_remote_tiles_dropped();
                }
                None
            }
            RemoteCtlMsg::Status { .. } => None,
        }
    }

    /// Validates and forwards a teacher `FrameKind::Input` event to the user-session helper.
    /// Drops silently (returns `false`) unless: active session exists, `session_id` matches,
    /// `control == true`, `validate_input` passes, and rate is within `REMOTE_MAX_INPUT_PER_SEC`.
    pub fn handle_input(&mut self, frame: RemoteInputFrame, now_ms: i64, ui_pipe: &UiPipeHandle) -> bool {
        if !ui_pipe.has_remote_target() {
            return false;
        }
        let Some(s) = self.active.as_mut() else {
            return false;
        };
        if s.session_id != frame.session_id || !s.control {
            return false;
        }
        if validate_input(&frame.event).is_err() {
            return false;
        }
        if now_ms.saturating_sub(s.input_window_start_ms) >= 1000 {
            s.input_window_start_ms = now_ms;
            s.input_count = 0;
        }
        if s.input_count >= REMOTE_MAX_INPUT_PER_SEC {
            return false;
        }
        s.input_count += 1;
        ui_pipe.send(&PipeCommand::RemoteInput { event: frame.event });
        true
    }

    /// Tears down any active remote session when the mTLS connection drops so the student overlay
    /// and capture loop never remain stuck after disconnect.
    pub fn on_disconnect(&mut self, ui_pipe: &UiPipeHandle) {
        if self.active.take().is_some() {
            ui_pipe.send(&PipeCommand::RemoteStop);
        }
        let _ = ui_pipe.drain_remote_tiles();
        let _ = ui_pipe.drain_remote_statuses();
        let _ = ui_pipe.take_remote_tiles_dropped();
    }

    /// Drains helper replies (`RemoteStatus` + `RemoteTiles`) and converts them into validated
    /// wire frames ready for `net.rs` to transmit over the mTLS session.
    pub fn drain_outbound(&mut self, ui_pipe: &UiPipeHandle) -> Vec<Frame> {
        let mut out = Vec::new();
        let mut need_keyframe = ui_pipe.take_remote_tiles_dropped();

        for st in ui_pipe.drain_remote_statuses() {
            let Some(session_id) = self.active.as_ref().map(|s| s.session_id.clone()) else {
                continue;
            };
            if !st.ok {
                self.active = None;
                ui_pipe.send(&PipeCommand::RemoteStop);
                let _ = ui_pipe.drain_remote_tiles();
                let _ = ui_pipe.take_remote_tiles_dropped();
            }
            out.push(Self::status_frame(session_id, st.ok, st.message));
        }

        let tiles_batch = ui_pipe.drain_remote_tiles();
        let Some(s) = self.active.as_mut() else {
            return out;
        };

        // If the pipe queue evicted a frame while busy, discard any remaining diff chunks whose
        // reference frame was lost and request a clean full keyframe immediately (prevents torn
        // half-old / half-new frames on moving video).
        if need_keyframe {
            ui_pipe.send(&PipeCommand::RemoteStart { control: s.control, max_fps: s.max_fps });
            return out;
        }

        for chunk in tiles_batch {
            let payload = chunk.payload;
            let next_seq = s.next_seq.saturating_add(1);
            let hdr = RemoteFrameHeader {
                session_id: s.session_id.clone(),
                seq: next_seq,
                screen_w: chunk.screen_w,
                screen_h: chunk.screen_h,
                cursor: chunk.cursor,
                tiles: chunk.tiles,
                frame_end: chunk.frame_end,
                h264: chunk.h264,
                keyframe: chunk.keyframe,
            };
            if validate_frame_header(&hdr, payload.len()).is_err() {
                need_keyframe = true;
                continue;
            }
            let Ok(header_json) = serde_json::to_string(&hdr) else {
                need_keyframe = true;
                continue;
            };
            if header_json.len() > elab_proto::MAX_HEADER_BYTES {
                need_keyframe = true;
                continue;
            }
            s.next_seq = next_seq;
            out.push(Frame { kind: FrameKind::RemoteFrame, header_json, payload });
        }

        if need_keyframe {
            ui_pipe.send(&PipeCommand::RemoteStart { control: s.control, max_fps: s.max_fps });
        }

        out
    }
}

#[cfg(test)]
mod tests {
    use elab_proto::MAX_HEADER_BYTES;
    use elab_proto::messages::RemoteInputMsg;

    use super::*;

    #[test]
    fn clamp_dimensions_and_cursor_scaling() {
        assert_eq!(clamp_remote_dimensions(1920, 1080), (1920, 1080));
        assert_eq!(clamp_remote_dimensions(3840, 2160), (3840, 2160));
        let (w, h) = clamp_remote_dimensions(5120, 2880);
        assert!(w <= REMOTE_MAX_W && h <= REMOTE_MAX_H);
        assert_eq!((w, h), (3840, 2160));

        let c = scale_cursor_to_remote((960, 540), (0, 0, 1920, 1080), (1920, 1080)).unwrap();
        assert_eq!(c, RemoteCursor { x: 960, y: 540 });
        assert!(scale_cursor_to_remote((-1, 0), (0, 0, 1920, 1080), (1920, 1080)).is_none());
    }

    #[test]
    fn tile_encoder_diffs_and_chunks_1080p_under_header_limit() {
        let mut enc = RemoteTileEncoder::new();
        let mut fb = vec![0x20u8; 1920 * 1080 * 4];
        let chunks = enc.encode_frame(1920, 1080, &fb, 0, Some(RemoteCursor { x: 10, y: 20 })).unwrap();
        // 1920x1080 has 30 * 17 = 510 tiles -> must split into >=3 chunks so every header <= 16 KiB.
        assert!(chunks.len() >= 3, "got {} chunks", chunks.len());
        let mut total_tiles = 0usize;
        for ch in &chunks {
            total_tiles += ch.tiles.len();
            let hdr = RemoteFrameHeader {
                session_id: "1b4e28ba-2fa1-11d2-883f-0016d3cca427".into(),
                seq: ch.seq,
                screen_w: ch.screen_w,
                screen_h: ch.screen_h,
                cursor: ch.cursor,
                tiles: ch.tiles.clone(),
                frame_end: ch.frame_end,
                h264: false,
                keyframe: false,
            };
            validate_frame_header(&hdr, ch.payload.len()).unwrap();
            let hdr_json = serde_json::to_string(&hdr).unwrap();
            assert!(
                hdr_json.len() <= MAX_HEADER_BYTES,
                "header {} exceeds {}",
                hdr_json.len(),
                MAX_HEADER_BYTES
            );
        }
        assert_eq!(total_tiles, 30 * 17);

        // Identical second frame produces 0 chunks (0 bandwidth on idle screen).
        let idle = enc.encode_frame(1920, 1080, &fb, 0, Some(RemoteCursor { x: 10, y: 20 })).unwrap();
        assert!(idle.is_empty());

        // Mutating 1 pixel inside tile (128, 64) emits exactly 1 tile.
        let off = (70 * 1920 + 130) * 4;
        fb[off] = 0xFF;
        let diff = enc.encode_frame(1920, 1080, &fb, 0, Some(RemoteCursor { x: 10, y: 20 })).unwrap();
        assert_eq!(diff.len(), 1);
        assert_eq!(diff[0].tiles.len(), 1);
        assert_eq!((diff[0].tiles[0].x, diff[0].tiles[0].y), (128, 64));
    }

    #[test]
    fn stamped_picture_is_not_compared_again_but_the_pointer_still_moves() {
        let mut enc = RemoteTileEncoder::new();
        let fb = vec![0x20u8; 128 * 64 * 4];
        let at = |x| Some(RemoteCursor { x, y: 1 });
        assert_eq!(enc.encode_frame(128, 64, &fb, 7, at(1)).unwrap()[0].tiles.len(), 2);
        assert!(enc.encode_frame(128, 64, &fb, 7, at(1)).unwrap().is_empty());
        let moved = enc.encode_frame(128, 64, &fb, 7, at(2)).unwrap();
        assert_eq!((moved.len(), moved[0].tiles.len(), moved[0].cursor), (1, 0, at(2)));
        // A forced keyframe sends everything even though the picture is the same one.
        enc.force_keyframe();
        assert_eq!(enc.encode_frame(128, 64, &fb, 7, at(2)).unwrap()[0].tiles.len(), 2);
        // Another picture is compared again.
        let mut other = fb.clone();
        other[0] = 1;
        assert_eq!(enc.encode_frame(128, 64, &other, 8, at(2)).unwrap()[0].tiles.len(), 1);
    }

    #[test]
    fn previous_picture_trusts_equal_stamps_only() {
        let mut prev = PreviousPicture::default();
        let a = vec![0u8; 128 * 64 * 4];
        let mut b = a.clone();
        b[0] = 1;
        assert_eq!(prev.changed_tiles(&a, 1, 128, 64, 9), usize::MAX);
        prev.remember(&a, 1);
        assert_eq!(prev.changed_tiles(&a, 1, 128, 64, 9), 0);
        assert_eq!(prev.changed_tiles(&b, 2, 128, 64, 9), 1);
        assert_eq!(prev.changed_tiles(&b, 0, 128, 64, 9), 1);
        // Presented again with the same content: from now on known by its new stamp.
        assert_eq!(prev.changed_tiles(&a, 3, 128, 64, 9), 0);
        assert_eq!(prev.stamp, 3);
        prev.remember(&b, 0);
        assert_eq!(prev.changed_tiles(&a, 0, 128, 64, 9), 1, "an unknown stamp never matches");
        prev.clear();
        assert_eq!(prev.changed_tiles(&a, 3, 128, 64, 9), usize::MAX);
    }

    #[test]
    fn calm_picture_switches_to_lossless_and_motion_back_to_video() {
        let mut t = StillTracker::default();
        assert_eq!(t.next(usize::MAX, true), RemoteStep::Video);
        let steps: Vec<_> = (0..20).map(|_| t.next(0, true)).collect();
        assert!(steps[..14].iter().all(|s| *s == RemoteStep::Video));
        assert_eq!(steps[14], RemoteStep::Tiles { full: true });
        assert!(steps[15..].iter().all(|s| *s == RemoteStep::Tiles { full: false }));
        // Typing stays lossless, scrolling or video does not.
        assert_eq!(t.next(REMOTE_CALM_TILES, true), RemoteStep::Tiles { full: false });
        assert_eq!(t.next(REMOTE_CALM_TILES + 1, true), RemoteStep::Video);
        assert_eq!(t.next(0, true), RemoteStep::Video);

        assert!((0..149).all(|_| !t.heartbeat_due(false)));
        assert!(t.heartbeat_due(false));
        assert!(!t.heartbeat_due(false));
    }

    #[test]
    fn changed_tiles_are_counted_up_to_the_limit() {
        let a = vec![0u8; 130 * 70 * 4];
        let mut b = a.clone();
        assert_eq!(count_changed_tiles(&a, &b, 130, 70, 9), 0);
        b[0] = 1;
        let last = b.len() - 1;
        b[last] = 1;
        assert_eq!(count_changed_tiles(&a, &b, 130, 70, 9), 2);
        assert_eq!(count_changed_tiles(&a, &b, 130, 70, 1), 1);
        assert_eq!(count_changed_tiles(&a[4..], &b, 130, 70, 9), usize::MAX);
    }

    #[test]
    fn area_downscale_keeps_thin_lines_and_flat_colours() {
        // White 8x8 picture with a one pixel wide black column at every possible position.
        for line in 0..8 {
            let mut src = vec![255u8; 8 * 8 * 4];
            for y in 0..8 {
                src[(y * 8 + line) * 4..][..3].fill(0);
            }
            let mut out = Vec::new();
            assert!(downscale_bgra_area(&src, 32, (8, 8), (6, 6), &mut out));
            assert_eq!(out.len(), 6 * 6 * 4);
            assert!(out.as_chunks::<4>().0.iter().take(6).any(|p| p[0] < 160), "line {line} lost");
        }
        let flat = [10u8, 20, 30, 255].repeat(9 * 9);
        let mut out = Vec::new();
        assert!(downscale_bgra_area(&flat, 36, (9, 9), (4, 5), &mut out));
        assert!(out.as_chunks::<4>().0.iter().all(|p| *p == [10, 20, 30, 255]));
        assert!(!downscale_bgra_area(&flat, 36, (9, 9), (10, 5), &mut out));
    }

    #[test]
    fn remote_client_state_enforces_session_control_validation_and_rate_limit() {
        let pipe = UiPipeHandle::new();
        let mut st = RemoteClientState::new();

        // Without an active helper PID, Start returns ok=false Status and does not start.
        let no_helper = st.handle_ctl(
            RemoteCtlMsg::Start { session_id: "sess-1".into(), control: true, max_fps: 20 },
            &pipe,
        );
        assert!(!st.is_active());
        let msg: RemoteCtlMsg = serde_json::from_str(&no_helper.unwrap().header_json).unwrap();
        assert!(matches!(msg, RemoteCtlMsg::Status { ok: false, .. }));

        // View-only session (control=false) must drop all input events.
        pipe.set_expected_helper_pid(Some(4242));
        let _ = st.handle_ctl(
            RemoteCtlMsg::Start { session_id: "sess-view".into(), control: false, max_fps: 15 },
            &pipe,
        );
        assert!(st.active.as_ref().is_some_and(|s| !s.control));
        assert!(!st.handle_input(
            RemoteInputFrame { session_id: "sess-view".into(), event: RemoteInputMsg::MouseMove { x: 1, y: 2 } },
            100,
            &pipe,
        ));

        // Control session accepts valid matching events, drops wrong session_id / invalid key,
        // and enforces REMOTE_MAX_INPUT_PER_SEC.
        let _ = st.handle_ctl(
            RemoteCtlMsg::Start { session_id: "sess-ctl".into(), control: true, max_fps: 25 },
            &pipe,
        );
        let _ = pipe.drain_queued();
        assert!(!st.handle_input(
            RemoteInputFrame { session_id: "wrong-id".into(), event: RemoteInputMsg::MouseMove { x: 1, y: 2 } },
            100,
            &pipe,
        ));
        assert!(!st.handle_input(
            RemoteInputFrame { session_id: "sess-ctl".into(), event: RemoteInputMsg::Key { vk: 0, scan: 0, down: true } },
            100,
            &pipe,
        ));
        for _ in 0..REMOTE_MAX_INPUT_PER_SEC {
            assert!(st.handle_input(
                RemoteInputFrame { session_id: "sess-ctl".into(), event: RemoteInputMsg::MouseMove { x: 10, y: 20 } },
                200,
                &pipe,
            ));
        }
        assert!(!st.handle_input(
            RemoteInputFrame { session_id: "sess-ctl".into(), event: RemoteInputMsg::MouseMove { x: 10, y: 20 } },
            500,
            &pipe,
        ));

        // Disconnect stops session and notifies helper.
        st.on_disconnect(&pipe);
        assert!(!st.is_active());
        assert!(pipe.drain_queued().contains(&PipeCommand::RemoteStop));
    }

    #[test]
    fn start_drains_stale_tiles_and_service_assigns_fresh_seq() {
        let pipe = UiPipeHandle::new();
        pipe.set_expected_helper_pid(Some(4242));
        let mut st = RemoteClientState::new();
        let _ = st.handle_ctl(
            RemoteCtlMsg::Start { session_id: "sess-old".into(), control: false, max_fps: 15 },
            &pipe,
        );
        // Simulate a stale high-seq tile lingering from the old session.
        let raw = vec![1u8; 64 * 64 * 4];
        let comp = zstd::bulk::compress(&raw, 1).unwrap();
        pipe.push_remote_tiles(crate::win::RemoteTilesReply {
            seq: 4000,
            screen_w: 128,
            screen_h: 128,
            cursor: None,
            tiles: vec![RemoteTile { x: 0, y: 0, w: 64, h: 64, len: comp.len() as u32 }],
            payload: comp.clone(),
            frame_end: true,
            h264: false,
            keyframe: false,
        });

        // Switch to control (new session): old stale tile MUST be drained and not leak seq=4000.
        let _ = st.handle_ctl(
            RemoteCtlMsg::Start { session_id: "sess-new".into(), control: true, max_fps: 20 },
            &pipe,
        );
        assert!(st.drain_outbound(&pipe).is_empty(), "stale tiles must be discarded on new Start");

        // Next helper tile (even with arbitrary helper seq=99) gets service-assigned seq=1.
        pipe.push_remote_tiles(crate::win::RemoteTilesReply {
            seq: 99,
            screen_w: 128,
            screen_h: 128,
            cursor: None,
            tiles: vec![RemoteTile { x: 0, y: 0, w: 64, h: 64, len: comp.len() as u32 }],
            payload: comp,
            frame_end: true,
            h264: false,
            keyframe: false,
        });
        let frames = st.drain_outbound(&pipe);
        assert_eq!(frames.len(), 1);
        let hdr: RemoteFrameHeader = serde_json::from_str(&frames[0].header_json).unwrap();
        assert_eq!(hdr.session_id, "sess-new");
        assert_eq!(hdr.seq, 1);
    }

    #[test]
    fn dropped_or_corrupt_tile_requests_keyframe_restart() {
        let pipe = UiPipeHandle::new();
        pipe.set_expected_helper_pid(Some(4242));
        let mut st = RemoteClientState::new();
        let _ = st.handle_ctl(
            RemoteCtlMsg::Start { session_id: "sess-kf".into(), control: true, max_fps: 20 },
            &pipe,
        );
        let _ = pipe.drain_queued();

        // Mismatched payload length chunk is skipped and must re-issue RemoteStart to force a full keyframe.
        pipe.push_remote_tiles(crate::win::RemoteTilesReply {
            seq: 1,
            screen_w: 128,
            screen_h: 128,
            cursor: None,
            tiles: vec![RemoteTile { x: 0, y: 0, w: 64, h: 64, len: 10 }],
            payload: vec![1, 2, 3],
            frame_end: true,
            h264: false,
            keyframe: false,
        });
        let frames = st.drain_outbound(&pipe);
        assert!(frames.is_empty());
        assert_eq!(
            pipe.drain_queued(),
            vec![PipeCommand::RemoteStart { control: true, max_fps: 20 }]
        );
    }
}
