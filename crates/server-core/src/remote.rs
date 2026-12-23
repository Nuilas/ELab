// SPDX-License-Identifier: GPL-3.0-or-later
//! Server side of remote view / remote control (plan.md §0 2026-12-16, §13 "Ekran aktarımı").
//!
//! Pure state, no I/O: `transport.rs` feeds it the client's `RemoteFrame` / `RemoteCtl` frames
//! and sends what it returns; `server-ui` starts/stops sessions, reads the framebuffer and
//! submits input. Rules (plan.md §13 "Güvenlik"):
//! - only the teacher UI starts a session — there is no REST/MCP route to this module,
//! - input is accepted only for a `control` session, validated and rate limited,
//! - every frame is bounds-checked (`elab_proto::remote`) and every tile is decompressed
//!   into a buffer of exactly its raw size (no zstd bomb),
//! - at most [`MAX_REMOTE_SESSIONS`] PCs at once (each framebuffer is up to 33 MB).

#![forbid(unsafe_code)]

use std::collections::HashMap;
use std::sync::Arc;

use elab_proto::messages::RemoteInputMsg;
use elab_proto::remote::{
    REMOTE_MAX_FPS, REMOTE_MAX_INPUT_PER_SEC, RemoteCtlMsg, RemoteCursor, RemoteFrameHeader, RemoteInputFrame,
    validate_frame_header, validate_input,
};

pub const MAX_REMOTE_SESSIONS: usize = 2;
/// A session that has produced no frame for this long is reported as stalled to the UI.
pub const REMOTE_STALL_SECS: i64 = 10;

/// Stateful H.264 Annex-B decoder instance: `(annex_b, is_keyframe, out_bgra) -> Option<(w, h)>`.
pub type BoxedVideoDecoder =
    Box<dyn FnMut(&[u8], bool, &mut Vec<u8>) -> Option<(u16, u16)> + Send>;

/// Factory creating a low-latency H.264 decoder for `(expected_w, expected_h)` (implemented via
/// Windows Media Foundation `CLSID_MSH264DecoderMFT` in `server-ui`).
pub type RemoteH264DecoderFactory =
    Arc<dyn Fn(u16, u16) -> Option<BoxedVideoDecoder> + Send + Sync>;

pub struct RemoteSession {
    pub session_id: String,
    pub actor: String,
    pub control: bool,
    pub started_at_unix: i64,
    pub last_frame_unix: i64,
    pub screen_w: u16,
    pub screen_h: u16,
    /// Staging BGRA buffer where multi-chunk frames accumulate until `header.frame_end == true`.
    staging_fb: Vec<u8>,
    /// Visible front BGRA framebuffer (`screen_w * screen_h * 4`), atomically updated on
    /// `frame_end == true` so the viewer window never paints half-new / half-old frames. Shared
    /// with that window: a 1080p picture is 8 MB, too much to copy for every frame.
    fb: Arc<Vec<u8>>,
    /// Earlier pictures the viewer window may still be showing.
    retired: Vec<Arc<Vec<u8>>>,
    /// Buffer for the next picture.
    spare: Vec<u8>,
    /// Optional per-session H.264 decoder (`(expected_w, expected_h, decoder)`).
    h264_dec: Option<(u16, u16, BoxedVideoDecoder)>,
    pub cursor: Option<RemoteCursor>,
    last_seq: u64,
    in_progress_frame: bool,
    frame_corrupted: bool,
    /// Tiles were drawn into `staging_fb` since the last picture (not so for a mere mouse move).
    tiles_pending: bool,
    /// Number of the picture in `fb`, unique across all sessions; 0 = none yet.
    pub frame_gen: u64,
    input_window_start_ms: i64,
    input_count: u32,
}

impl RemoteSession {
    pub fn framebuffer(&self) -> &[u8] {
        &self.fb
    }

    /// Shows `picture` and returns a buffer for the next one, taken from an earlier picture the
    /// viewer window has let go of: a running video allocates nothing.
    fn publish(&mut self, picture: Vec<u8>) -> Vec<u8> {
        const MAX_RETIRED: usize = 2;
        self.frame_gen = crate::broadcast::next_frame_stamp();
        self.retired.push(std::mem::replace(&mut self.fb, Arc::new(picture)));
        let free = self.retired.iter_mut().position(|p| Arc::get_mut(p).is_some());
        let spare = free.and_then(|i| Arc::try_unwrap(self.retired.remove(i)).ok()).unwrap_or_default();
        if self.retired.len() > MAX_RETIRED {
            self.retired.remove(0);
        }
        spare
    }
}

/// Snapshot for the viewer window (`RemoteSessions::view_if_changed`).
pub struct RemoteView {
    pub frame_gen: u64,
    pub width: u16,
    pub height: u16,
    /// BGRA `width * height * 4`; `None` when unchanged since the caller's `known_gen`.
    pub bgra: Option<Arc<Vec<u8>>>,
    pub cursor: Option<RemoteCursor>,
    pub control: bool,
    /// No frame for [`REMOTE_STALL_SECS`]: show "görüntü donmuş" (e.g. UAC / Ctrl+Alt+Del screen).
    pub stalled: bool,
}

/// A session's H.264 decoder lent out of the sessions lock ([`RemoteSessions::take_h264_job`]).
pub struct H264Job {
    decoder: Option<(u16, u16, BoxedVideoDecoder)>,
    factory: Option<RemoteH264DecoderFactory>,
    scratch: Vec<u8>,
}

/// Result of [`H264Job::run`], handed back via [`RemoteSessions::finish_h264`].
pub struct H264Decoded {
    decoder: Option<(u16, u16, BoxedVideoDecoder)>,
    scratch: Vec<u8>,
    /// Decoded size when a complete picture of exactly `w * h * 4` bytes is in `scratch`.
    dims: Option<(u16, u16)>,
}

impl H264Job {
    /// Step 2 (blocking thread): (re)creates the decoder on a size change and decodes one access unit.
    pub fn run(mut self, header: &RemoteFrameHeader, payload: &[u8]) -> H264Decoded {
        let need_new = self
            .decoder
            .as_ref()
            .is_none_or(|(w, h, _)| *w != header.screen_w || *h != header.screen_h);
        if need_new {
            self.decoder = self
                .factory
                .as_ref()
                .and_then(|f| f(header.screen_w, header.screen_h))
                .map(|d| (header.screen_w, header.screen_h, d));
        }
        let scratch = &mut self.scratch;
        let dims = self.decoder.as_mut().and_then(|(_, _, dec)| {
            dec(payload, header.keyframe, scratch)
                .filter(|&(w, h)| usize::from(w) * usize::from(h) * 4 == scratch.len())
        });
        H264Decoded { decoder: self.decoder, scratch: self.scratch, dims }
    }
}

#[derive(Default)]
pub struct RemoteSessions {
    by_host: HashMap<String, RemoteSession>,
    h264_decoder_factory: Option<RemoteH264DecoderFactory>,
}

/// What the caller must audit / show after a state change.
#[derive(Debug, PartialEq, Eq)]
pub struct RemoteEnded {
    pub host_id: String,
    pub session_id: String,
    pub reason: String,
}

impl RemoteSessions {
    pub fn set_h264_decoder_factory(&mut self, factory: RemoteH264DecoderFactory) {
        self.h264_decoder_factory = Some(factory);
    }

    pub fn get(&self, host_id: &str) -> Option<&RemoteSession> {
        self.by_host.get(host_id)
    }

    pub fn active_hosts(&self) -> Vec<String> {
        self.by_host.keys().cloned().collect()
    }

    /// Starts (or restarts) a session for `host_id`. Returns the `Start` message to send.
    pub fn start(
        &mut self,
        host_id: &str,
        actor: &str,
        control: bool,
        max_fps: u8,
        now_unix: i64,
    ) -> Result<RemoteCtlMsg, String> {
        if !self.by_host.contains_key(host_id) && self.by_host.len() >= MAX_REMOTE_SESSIONS {
            return Err(format!("aynı anda en fazla {MAX_REMOTE_SESSIONS} PC izlenebilir"));
        }
        let session_id = uuid::Uuid::new_v4().to_string();
        let max_fps = max_fps.clamp(1, REMOTE_MAX_FPS);
        self.by_host.insert(
            host_id.to_owned(),
            RemoteSession {
                session_id: session_id.clone(),
                actor: actor.to_owned(),
                control,
                started_at_unix: now_unix,
                last_frame_unix: now_unix,
                screen_w: 0,
                screen_h: 0,
                staging_fb: Vec::new(),
                fb: Arc::default(),
                retired: Vec::new(),
                spare: Vec::new(),
                h264_dec: None,
                cursor: None,
                last_seq: 0,
                in_progress_frame: false,
                frame_corrupted: false,
                tiles_pending: false,
                frame_gen: 0,
                input_window_start_ms: 0,
                input_count: 0,
            },
        );
        Ok(RemoteCtlMsg::Start { session_id, control, max_fps })
    }

    /// Teacher closed the viewer. Returns the `Stop` message to send (if a session existed).
    pub fn stop(&mut self, host_id: &str) -> Option<RemoteCtlMsg> {
        self.by_host
            .remove(host_id)
            .map(|s| RemoteCtlMsg::Stop { session_id: s.session_id })
    }

    /// Ends the session only if it is still `session_id` (a newer start is left alone).
    pub fn end_session(&mut self, host_id: &str, session_id: &str) -> bool {
        if self.by_host.get(host_id).is_some_and(|s| s.session_id == session_id) {
            self.by_host.remove(host_id);
            true
        } else {
            false
        }
    }

    /// For the viewer window: session state plus the picture, only when it changed since
    /// `known_gen` (`bgra = None` otherwise). `None` = no session for this PC.
    pub fn view_if_changed(&self, host_id: &str, known_gen: u64, now_unix: i64) -> Option<RemoteView> {
        let s = self.by_host.get(host_id)?;
        let changed = s.frame_gen != known_gen && !s.fb.is_empty();
        Some(RemoteView {
            frame_gen: s.frame_gen,
            width: s.screen_w,
            height: s.screen_h,
            bgra: changed.then(|| Arc::clone(&s.fb)),
            cursor: s.cursor,
            control: s.control,
            stalled: now_unix.saturating_sub(s.last_frame_unix) >= REMOTE_STALL_SECS,
        })
    }

    /// The PC's mTLS session closed: the remote session cannot continue.
    pub fn on_disconnect(&mut self, host_id: &str) -> Option<RemoteEnded> {
        self.by_host.remove(host_id).map(|s| RemoteEnded {
            host_id: host_id.to_owned(),
            session_id: s.session_id,
            reason: "bağlantı koptu".into(),
        })
    }

    /// Client `Status`. `ok = false` ends the session; unknown sessions are ignored.
    pub fn on_status(&mut self, host_id: &str, msg: &RemoteCtlMsg) -> Option<RemoteEnded> {
        let RemoteCtlMsg::Status { session_id, ok: false, message } = msg else {
            return None;
        };
        if self.by_host.get(host_id).is_none_or(|s| &s.session_id != session_id) {
            return None;
        }
        self.by_host.remove(host_id);
        Some(RemoteEnded {
            host_id: host_id.to_owned(),
            session_id: session_id.clone(),
            reason: elab_proto::sanitize_display_text(message, 200),
        })
    }

    /// Cheap pre-check under the lock: is this frame for the live session and newer than the last?
    pub fn accepts(&self, host_id: &str, header: &RemoteFrameHeader) -> bool {
        self.by_host
            .get(host_id)
            .is_some_and(|s| s.session_id == header.session_id && header.seq > s.last_seq)
    }

    /// Writes already-decoded tiles ([`decode_frame_tiles`]) into the framebuffer. Re-checks
    /// session and `seq` (the lock was released while decoding). `Ok(false)` = dropped.
    pub fn apply_decoded(
        &mut self,
        host_id: &str,
        header: &RemoteFrameHeader,
        decoded: &[Vec<u8>],
        now_unix: i64,
    ) -> Result<bool, String> {
        if !self.accepts(host_id, header) {
            return Ok(false);
        }
        validate_frame_header(header, header.tiles.iter().map(|t| t.len as usize).sum())
            .map_err(|e| e.to_string())?;
        if decoded.len() != header.tiles.len() {
            return Err("karo sayısı uyuşmuyor".into());
        }
        let Some(s) = self.by_host.get_mut(host_id) else {
            return Ok(false);
        };
        let (w, h) = (usize::from(header.screen_w), usize::from(header.screen_h));
        for (t, raw) in header.tiles.iter().zip(decoded) {
            let row = usize::from(t.w) * 4;
            if raw.len() != row * usize::from(t.h) {
                return Err("karo boyutu başlıkla uyuşmuyor".into());
            }
        }
        if header.screen_w != s.screen_w
            || header.screen_h != s.screen_h
            || s.staging_fb.len() != w * h * 4
        {
            // Resolution change or H.264 -> tile transition: initialize staging buffer cleanly.
            s.staging_fb = vec![0; w * h * 4];
            if s.fb.len() != w * h * 4 {
                s.fb = Arc::new(vec![0; w * h * 4]);
            }
            s.screen_w = header.screen_w;
            s.screen_h = header.screen_h;
            s.in_progress_frame = false;
            s.frame_corrupted = false;
            s.tiles_pending = false;
        }
        if s.in_progress_frame && header.seq != s.last_seq.saturating_add(1) {
            // A middle chunk of this frame was lost; do not commit a torn half-frame.
            s.frame_corrupted = true;
        }
        if !s.frame_corrupted {
            for (t, raw) in header.tiles.iter().zip(decoded) {
                let row = usize::from(t.w) * 4;
                for r in 0..usize::from(t.h) {
                    let dst = ((usize::from(t.y) + r) * w + usize::from(t.x)) * 4;
                    s.staging_fb[dst..dst + row].copy_from_slice(&raw[r * row..(r + 1) * row]);
                }
            }
            s.tiles_pending |= !decoded.is_empty();
        }
        s.cursor = header.cursor;
        s.last_seq = header.seq;
        s.last_frame_unix = now_unix;
        if header.frame_end {
            if s.frame_corrupted {
                // Roll back partial staging writes from the dropped frame.
                if s.staging_fb.len() == s.fb.len() {
                    s.staging_fb.copy_from_slice(&s.fb);
                }
            } else if s.tiles_pending {
                let mut next = std::mem::take(&mut s.spare);
                next.clear();
                next.extend_from_slice(&s.staging_fb);
                s.spare = s.publish(next);
            }
            s.in_progress_frame = false;
            s.frame_corrupted = false;
            s.tiles_pending = false;
        } else {
            s.in_progress_frame = true;
        }
        Ok(true)
    }

    /// Step 1 of an H.264 frame (under the sessions lock, cheap): validates the header and lends
    /// the session's decoder + scratch buffer out. `Ok(None)` = stale/unknown session, drop it.
    /// Decoding itself ([`H264Job::run`]) must run on a blocking thread, never under the lock:
    /// a Media Foundation decode stalls every PC's reader and the teacher's input while it runs.
    pub fn take_h264_job(
        &mut self,
        host_id: &str,
        header: &RemoteFrameHeader,
        payload_len: usize,
    ) -> Result<Option<H264Job>, String> {
        if !header.h264 || !self.accepts(host_id, header) {
            return Ok(None);
        }
        validate_frame_header(header, payload_len).map_err(|e| e.to_string())?;
        let factory = self.h264_decoder_factory.clone();
        let Some(s) = self.by_host.get_mut(host_id) else {
            return Ok(None);
        };
        Ok(Some(H264Job {
            decoder: s.h264_dec.take(),
            factory,
            scratch: std::mem::take(&mut s.spare),
        }))
    }

    /// Step 3: returns the decoder and commits the decoded picture atomically. Re-checks session
    /// and `seq` (the lock was released while decoding); a stale result is dropped with its decoder.
    pub fn finish_h264(
        &mut self,
        host_id: &str,
        header: &RemoteFrameHeader,
        done: H264Decoded,
        now_unix: i64,
    ) -> bool {
        if !self.accepts(host_id, header) {
            return false;
        }
        let Some(s) = self.by_host.get_mut(host_id) else {
            return false;
        };
        let H264Decoded { decoder, scratch, dims } = done;
        s.h264_dec = decoder;
        s.cursor = header.cursor;
        s.last_seq = header.seq;
        s.in_progress_frame = false;
        s.frame_corrupted = false;
        s.tiles_pending = false;
        let Some((w, h)) = dims else {
            s.spare = scratch;
            return false;
        };
        s.spare = s.publish(scratch);
        s.screen_w = w;
        s.screen_h = h;
        s.last_frame_unix = now_unix;
        true
    }

    /// `accepts` + [`decode_frame_tiles`] + `apply_decoded` in one call.
    #[cfg(test)]
    pub fn apply_frame(
        &mut self,
        host_id: &str,
        header: &RemoteFrameHeader,
        payload: &[u8],
        now_unix: i64,
    ) -> Result<bool, String> {
        if !self.accepts(host_id, header) {
            return Ok(false);
        }
        let decoded = decode_frame_tiles(header, payload)?;
        self.apply_decoded(host_id, header, &decoded, now_unix)
    }

    /// Teacher input from the viewer. Returns the `Input` frame header to send.
    pub fn check_input(&mut self, host_id: &str, event: RemoteInputMsg, now_ms: i64) -> Result<RemoteInputFrame, String> {
        let s = self.by_host.get_mut(host_id).ok_or("uzaktan oturum yok")?;
        if !s.control {
            return Err("oturum yalnız izleme".into());
        }
        validate_input(&event).map_err(|e| e.to_string())?;
        if now_ms.saturating_sub(s.input_window_start_ms) >= 1000 {
            s.input_window_start_ms = now_ms;
            s.input_count = 0;
        }
        if s.input_count >= REMOTE_MAX_INPUT_PER_SEC {
            return Err("giriş hızı sınırı aşıldı".into());
        }
        s.input_count += 1;
        Ok(RemoteInputFrame { session_id: s.session_id.clone(), event })
    }

    /// Clears active remote sessions while preserving the registered H.264 decoder factory.
    pub fn clear_sessions(&mut self) {
        self.by_host.clear();
    }
}

/// Validates a frame and decompresses each tile into a buffer of exactly `w*h*4` bytes
/// (a tile that expands to more or less is an error: no zstd bomb, no short tile).
/// CPU-heavy: call it **without** holding the sessions lock (e.g. in `spawn_blocking`).
pub fn decode_frame_tiles(header: &RemoteFrameHeader, payload: &[u8]) -> Result<Vec<Vec<u8>>, String> {
    use std::cell::RefCell;

    thread_local! {
        static ZSTD_DEC: RefCell<Option<zstd::bulk::Decompressor<'static>>> = const { RefCell::new(None) };
    }

    validate_frame_header(header, payload.len()).map_err(|e| e.to_string())?;
    ZSTD_DEC.with(|cell| {
        let mut guard = cell.borrow_mut();
        let decompressor = match guard.as_mut() {
            Some(d) => d,
            None => {
                let d = zstd::bulk::Decompressor::new()
                    .map_err(|e| format!("zstd çözücü başlatılamadı: {e}"))?;
                guard.insert(d)
            }
        };
        let mut decoded = Vec::with_capacity(header.tiles.len());
        let mut off = 0usize;
        for t in &header.tiles {
            let len = t.len as usize;
            let raw_len = usize::from(t.w) * usize::from(t.h) * 4;
            let raw = decompressor
                .decompress(&payload[off..off + len], raw_len)
                .map_err(|e| format!("karo açılamadı: {e}"))?;
            if raw.len() != raw_len {
                return Err("karo boyutu başlıkla uyuşmuyor".into());
            }
            decoded.push(raw);
            off += len;
        }
        Ok(decoded)
    })
}

#[cfg(test)]
mod tests {
    use elab_proto::remote::RemoteTile;

    use super::*;

    fn frame(session_id: &str, seq: u64, tiles: &[(u16, u16, u16, u16, u8)]) -> (RemoteFrameHeader, Vec<u8>) {
        let mut payload = Vec::new();
        let mut hdr_tiles = Vec::new();
        for &(x, y, w, h, fill) in tiles {
            let raw = vec![fill; usize::from(w) * usize::from(h) * 4];
            let c = zstd::bulk::compress(&raw, 1).unwrap();
            hdr_tiles.push(RemoteTile { x, y, w, h, len: c.len() as u32 });
            payload.extend_from_slice(&c);
        }
        (
            RemoteFrameHeader {
                session_id: session_id.into(),
                seq,
                screen_w: 100,
                screen_h: 70,
                cursor: None,
                tiles: hdr_tiles,
                frame_end: true,
                h264: false,
                keyframe: false,
            },
            payload,
        )
    }

    fn sid(m: &RemoteCtlMsg) -> String {
        match m {
            RemoteCtlMsg::Start { session_id, .. } => session_id.clone(),
            _ => unreachable!(),
        }
    }

    #[test]
    fn frames_apply_in_order_and_edges_land_correctly() {
        let mut r = RemoteSessions::default();
        let id = sid(&r.start("PC-01", "ogretmen", true, 30, 0).unwrap());
        let (h, p) = frame(&id, 1, &[(0, 0, 64, 64, 1), (64, 64, 36, 6, 9)]);
        assert_eq!(r.apply_frame("PC-01", &h, &p, 1), Ok(true));
        let s = r.get("PC-01").unwrap();
        assert_eq!(s.framebuffer().len(), 100 * 70 * 4);
        assert_eq!(s.framebuffer()[0], 1);
        assert_eq!(s.framebuffer()[(69 * 100 + 99) * 4], 9);
        let shown = s.frame_gen;
        assert_ne!(shown, 0);
        // Same seq again and a foreign session are dropped, not errors.
        assert_eq!(r.apply_frame("PC-01", &h, &p, 2), Ok(false));
        let (h2, p2) = frame("baska-oturum", 5, &[(0, 0, 64, 64, 2)]);
        assert_eq!(r.apply_frame("PC-01", &h2, &p2, 2), Ok(false));
        assert_eq!(r.get("PC-01").unwrap().frame_gen, shown);
    }

    #[test]
    fn mouse_moves_carry_no_picture_and_pictures_are_shared_not_copied() {
        let mut r = RemoteSessions::default();
        let id = sid(&r.start("PC-01", "ogretmen", false, 30, 0).unwrap());
        let mut shown = Vec::new();
        for seq in 1..=5u8 {
            let (h, p) = frame(&id, u64::from(seq), &[(0, 0, 64, 64, seq)]);
            r.apply_frame("PC-01", &h, &p, 1).unwrap();
            // The window still shows the previous picture while the next one arrives.
            shown.push(r.view_if_changed("PC-01", 0, 1).unwrap().bgra.unwrap());
            assert!(shown.iter().zip(1..).all(|(b, fill)| b[0] == fill), "a shown picture changed");
        }
        assert!(Arc::ptr_eq(&shown[4], &r.view_if_changed("PC-01", 0, 1).unwrap().bgra.unwrap()));

        let gen_before = r.get("PC-01").unwrap().frame_gen;
        let (mut h, p) = frame(&id, 6, &[]);
        h.cursor = Some(RemoteCursor { x: 5, y: 6 });
        assert_eq!(r.apply_frame("PC-01", &h, &p, 2), Ok(true));
        let v = r.view_if_changed("PC-01", gen_before, 2).unwrap();
        assert!(v.bgra.is_none());
        assert_eq!(v.cursor, h.cursor);

        // Tiles of a later chunk still count when the last chunk of the frame has none.
        let (mut h, p) = frame(&id, 7, &[(0, 0, 64, 64, 77)]);
        h.frame_end = false;
        r.apply_frame("PC-01", &h, &p, 3).unwrap();
        assert!(r.view_if_changed("PC-01", gen_before, 3).unwrap().bgra.is_none());
        let (h, p) = frame(&id, 8, &[]);
        r.apply_frame("PC-01", &h, &p, 3).unwrap();
        assert_eq!(r.view_if_changed("PC-01", gen_before, 3).unwrap().bgra.unwrap()[0], 77);
    }

    #[test]
    fn viewer_copies_the_framebuffer_only_when_it_changed() {
        let mut r = RemoteSessions::default();
        let id = sid(&r.start("PC-01", "ogretmen", false, 30, 0).unwrap());
        assert!(r.view_if_changed("PC-01", 0, 0).unwrap().bgra.is_none());
        let (h, p) = frame(&id, 1, &[(0, 0, 64, 64, 3)]);
        r.apply_frame("PC-01", &h, &p, 1).unwrap();
        let v = r.view_if_changed("PC-01", 0, 1).unwrap();
        assert_eq!(v.bgra.as_ref().map(|b| b.len()), Some(100 * 70 * 4));
        assert!(r.view_if_changed("PC-01", v.frame_gen, 2).unwrap().bgra.is_none());
        assert!(r.view_if_changed("PC-01", v.frame_gen, 1 + REMOTE_STALL_SECS).unwrap().stalled);
        assert!(!r.end_session("PC-01", "eski"));
        assert!(r.end_session("PC-01", &id));
        assert!(r.view_if_changed("PC-01", 0, 0).is_none());
    }

    #[test]
    fn lying_tile_size_is_rejected_without_touching_the_framebuffer() {
        let mut r = RemoteSessions::default();
        let id = sid(&r.start("PC-01", "ogretmen", true, 30, 0).unwrap());
        // Header says 64×64, data is 64×32: decompression into the exact raw size must fail.
        let raw = vec![7u8; 64 * 32 * 4];
        let c = zstd::bulk::compress(&raw, 1).unwrap();
        let h = RemoteFrameHeader {
            session_id: id,
            seq: 1,
            screen_w: 100,
            screen_h: 70,
            cursor: None,
            tiles: vec![RemoteTile { x: 0, y: 0, w: 64, h: 64, len: c.len() as u32 }],
            frame_end: true,
            h264: false,
            keyframe: false,
        };
        assert!(r.apply_frame("PC-01", &h, &c, 1).is_err());
        assert_eq!(r.get("PC-01").unwrap().frame_gen, 0);
    }

    #[test]
    fn input_needs_control_and_is_rate_limited() {
        let mut r = RemoteSessions::default();
        r.start("PC-01", "ogretmen", false, 30, 0).unwrap();
        let mv = RemoteInputMsg::MouseMove { x: 1, y: 1 };
        assert!(r.check_input("PC-01", mv.clone(), 0).is_err());
        r.start("PC-01", "ogretmen", true, 30, 0).unwrap();
        for _ in 0..REMOTE_MAX_INPUT_PER_SEC {
            assert!(r.check_input("PC-01", mv.clone(), 10).is_ok());
        }
        assert!(r.check_input("PC-01", mv.clone(), 999).is_err());
        assert!(r.check_input("PC-01", mv, 1010).is_ok());
        assert!(r.check_input("PC-02", RemoteInputMsg::MouseMove { x: 0, y: 0 }, 0).is_err());
    }

    #[test]
    fn session_cap_status_and_disconnect() {
        let mut r = RemoteSessions::default();
        r.start("PC-01", "o", true, 30, 0).unwrap();
        let id2 = sid(&r.start("PC-02", "o", true, 30, 0).unwrap());
        assert!(r.start("PC-03", "o", true, 30, 0).is_err());
        // Restarting an existing PC does not count against the cap.
        assert!(r.start("PC-01", "o", false, 30, 0).is_ok());
        let fail = RemoteCtlMsg::Status { session_id: id2, ok: false, message: "oturum yok\r\n".into() };
        let ended = r.on_status("PC-02", &fail).unwrap();
        assert_eq!(ended.reason, "oturum yok");
        assert!(r.on_disconnect("PC-01").is_some());
        assert!(r.active_hosts().is_empty());
    }
}
