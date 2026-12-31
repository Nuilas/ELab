// SPDX-License-Identifier: GPL-3.0-or-later
//! Remote view / remote control over the existing mTLS session (plan.md §0 2026-12-16 decision,
//! §13 "Ekran aktarımı": "Bir öğrenciyi izle / kontrol et — TLS 1:1").
//!
//! Wire (all inside the authenticated per-PC mTLS session; nothing listens on a new port):
//! - `FrameKind::RemoteCtl` S→İ: [`RemoteCtlMsg::Start`] / [`RemoteCtlMsg::Stop`];
//!   İ→S: [`RemoteCtlMsg::Status`] (start failed, helper missing, session ended).
//! - `FrameKind::RemoteFrame` İ→S (bulk queue): header [`RemoteFrameHeader`], payload = the
//!   tiles' zstd-compressed raw BGRA (`w*h*4` bytes each), concatenated in header order.
//! - `FrameKind::Input` S→İ (control queue): header [`RemoteInputFrame`].
//!
//! v1 is the lossless-tile path only (64×64 tiles, changed tiles only, at most
//! [`REMOTE_MAX_TILES_PER_FRAME`] per message); H.264 comes later.
//! Every value from the network is bounds-checked here before anyone allocates or indexes
//! with it (OWASP A03/A04, plan.md §13 "Güvenlik").

#![forbid(unsafe_code)]

use serde::{Deserialize, Serialize};

use crate::messages::RemoteInputMsg;

/// Tile edge in pixels; tiles start on multiples of this.
pub const REMOTE_TILE: u16 = 64;
/// Largest accepted remote screen (4K); the client downscales anything bigger.
pub const REMOTE_MAX_W: u16 = 3840;
pub const REMOTE_MAX_H: u16 = 2160;
pub const REMOTE_MAX_FPS: u8 = 30;
/// Tiles per `RemoteFrame` message. Bounded by the 16 KiB JSON header limit (`MAX_HEADER_BYTES`,
/// ~47 bytes per tile); a full screen (1080p = 510 tiles) is sent as several messages, each with
/// its own increasing `seq`.
pub const REMOTE_MAX_TILES_PER_FRAME: usize = 256;
/// Raw BGRA bytes of one full tile.
pub const REMOTE_TILE_RAW_BYTES: usize = REMOTE_TILE as usize * REMOTE_TILE as usize * 4;
/// zstd worst case for incompressible input is input + small overhead.
pub const REMOTE_TILE_MAX_COMPRESSED: u32 = (REMOTE_TILE_RAW_BYTES + 1024) as u32;
/// Hard cap on a single H.264 Annex-B access unit in a 1:1 remote session (OWASP A04).
pub const REMOTE_H264_MAX_BYTES: usize = 1024 * 1024;
/// Teacher input events accepted per second per session (a fast mouse is ~250/s).
pub const REMOTE_MAX_INPUT_PER_SEC: u32 = 500;
pub const REMOTE_MAX_WHEEL_DELTA: i16 = 1200;
/// Maximum UTF-8 byte length of a single teacher-to-student clipboard paste event.
pub const REMOTE_MAX_PASTE_BYTES: usize = 8192;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum RemoteCtlMsg {
    /// Server → client. `control = false` is view-only: the client must drop `Input` frames.
    Start { session_id: String, control: bool, max_fps: u8 },
    /// Server → client.
    Stop { session_id: String },
    /// Client → server: `ok = false` ends the session (e.g. no user session, secure desktop).
    Status { session_id: String, ok: bool, message: String },
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteTile {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    /// Compressed length of this tile inside the frame payload.
    pub len: u32,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteCursor {
    pub x: u16,
    pub y: u16,
}

fn default_frame_end() -> bool {
    true
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteFrameHeader {
    pub session_id: String,
    /// Strictly increasing per session; older or repeated frames are dropped.
    pub seq: u64,
    pub screen_w: u16,
    pub screen_h: u16,
    #[serde(default)]
    pub cursor: Option<RemoteCursor>,
    pub tiles: Vec<RemoteTile>,
    /// `true` on the final chunk of a captured frame (or single-chunk frames).
    /// Intermediate chunks have `frame_end = false` so the server buffers them into a staging
    /// framebuffer and commits atomically on `frame_end = true` (zero horizontal mid-frame tear).
    #[serde(default = "default_frame_end")]
    pub frame_end: bool,
    /// When `true`, `payload` carries one complete H.264 Annex-B access unit and `tiles` is empty.
    #[serde(default)]
    pub h264: bool,
    /// Valid when `h264 == true`: marks an IDR keyframe for decoder synchronization.
    #[serde(default)]
    pub keyframe: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
pub struct RemoteInputFrame {
    pub session_id: String,
    #[serde(flatten)]
    pub event: RemoteInputMsg,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum RemoteError {
    #[error("geçersiz oturum kimliği")]
    BadSessionId,
    #[error("geçersiz ekran boyutu {0}x{1}")]
    BadScreen(u16, u16),
    #[error("karede çok fazla karo ({0})")]
    TooManyTiles(usize),
    #[error("geçersiz karo {0:?}")]
    BadTile(RemoteTile),
    #[error("karo uzunlukları yükle uyuşmuyor (başlık {header}, yük {payload})")]
    PayloadMismatch { header: u64, payload: u64 },
    #[error("geçersiz giriş olayı")]
    BadInput,
    #[error("geçersiz fps {0}")]
    BadFps(u8),
}

/// `session_id` is a server-generated UUID; accept only that shape so it can be logged safely.
pub fn validate_session_id(id: &str) -> Result<(), RemoteError> {
    let ok = (1..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    if ok { Ok(()) } else { Err(RemoteError::BadSessionId) }
}

pub fn validate_ctl(msg: &RemoteCtlMsg) -> Result<(), RemoteError> {
    match msg {
        RemoteCtlMsg::Start { session_id, max_fps, .. } => {
            validate_session_id(session_id)?;
            if *max_fps == 0 || *max_fps > REMOTE_MAX_FPS {
                return Err(RemoteError::BadFps(*max_fps));
            }
            Ok(())
        }
        RemoteCtlMsg::Stop { session_id } | RemoteCtlMsg::Status { session_id, .. } => {
            validate_session_id(session_id)
        }
    }
}

/// Checks a frame header against its payload length: screen in range, tiles aligned, inside
/// the screen, within the per-tile compressed bound, and lengths summing exactly to the payload.
pub fn validate_frame_header(h: &RemoteFrameHeader, payload_len: usize) -> Result<(), RemoteError> {
    validate_session_id(&h.session_id)?;
    if h.screen_w == 0 || h.screen_h == 0 || h.screen_w > REMOTE_MAX_W || h.screen_h > REMOTE_MAX_H {
        return Err(RemoteError::BadScreen(h.screen_w, h.screen_h));
    }
    if h.h264 {
        if !h.tiles.is_empty() {
            return Err(RemoteError::TooManyTiles(h.tiles.len()));
        }
        if payload_len == 0 || payload_len > REMOTE_H264_MAX_BYTES {
            return Err(RemoteError::PayloadMismatch {
                header: REMOTE_H264_MAX_BYTES as u64,
                payload: payload_len as u64,
            });
        }
        if let Some(c) = h.cursor
            && (c.x >= h.screen_w || c.y >= h.screen_h)
        {
            return Err(RemoteError::BadScreen(c.x, c.y));
        }
        return Ok(());
    }
    if h.tiles.len() > REMOTE_MAX_TILES_PER_FRAME {
        return Err(RemoteError::TooManyTiles(h.tiles.len()));
    }
    let mut total: u64 = 0;
    for t in &h.tiles {
        let bad = t.w == 0
            || t.h == 0
            || t.w > REMOTE_TILE
            || t.h > REMOTE_TILE
            || t.x % REMOTE_TILE != 0
            || t.y % REMOTE_TILE != 0
            || u32::from(t.x) + u32::from(t.w) > u32::from(h.screen_w)
            || u32::from(t.y) + u32::from(t.h) > u32::from(h.screen_h)
            || t.len == 0
            || t.len > REMOTE_TILE_MAX_COMPRESSED;
        if bad {
            return Err(RemoteError::BadTile(*t));
        }
        total += u64::from(t.len);
    }
    if total != payload_len as u64 {
        return Err(RemoteError::PayloadMismatch { header: total, payload: payload_len as u64 });
    }
    if let Some(c) = h.cursor
        && (c.x >= h.screen_w || c.y >= h.screen_h)
    {
        return Err(RemoteError::BadScreen(c.x, c.y));
    }
    Ok(())
}

/// Mouse buttons: 0 left, 1 right, 2 middle, 3 X1, 4 X2. Keys: Windows virtual-key 1..=254.
pub fn validate_input(ev: &RemoteInputMsg) -> Result<(), RemoteError> {
    let ok = match ev {
        RemoteInputMsg::MouseMove { .. } => true,
        RemoteInputMsg::MouseButton { button, .. } => *button <= 4,
        RemoteInputMsg::Wheel { delta, .. } => delta.unsigned_abs() <= REMOTE_MAX_WHEEL_DELTA.unsigned_abs(),
        RemoteInputMsg::Key { vk, .. } => (1..=254).contains(vk),
        RemoteInputMsg::Paste { text } => !text.is_empty() && text.len() <= REMOTE_MAX_PASTE_BYTES,
    };
    if ok { Ok(()) } else { Err(RemoteError::BadInput) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hdr(tiles: Vec<RemoteTile>) -> RemoteFrameHeader {
        RemoteFrameHeader {
            session_id: "1b4e28ba-2fa1-11d2-883f-0016d3cca427".into(),
            seq: 1,
            screen_w: 1366,
            screen_h: 768,
            cursor: Some(RemoteCursor { x: 10, y: 10 }),
            tiles,
            frame_end: true,
            h264: false,
            keyframe: false,
        }
    }

    #[test]
    fn frame_header_bounds() {
        // Edge tile of a 1366-wide screen: x=1344, w=22.
        let t = RemoteTile { x: 1344, y: 704, w: 22, h: 64, len: 100 };
        assert!(validate_frame_header(&hdr(vec![t]), 100).is_ok());
        assert!(validate_frame_header(&hdr(vec![t]), 101).is_err());
        // Past the right edge, unaligned, oversized, empty, over-compressed.
        for bad in [
            RemoteTile { x: 1344, y: 0, w: 23, h: 64, len: 1 },
            RemoteTile { x: 10, y: 0, w: 64, h: 64, len: 1 },
            RemoteTile { x: 0, y: 0, w: 65, h: 64, len: 1 },
            RemoteTile { x: 0, y: 0, w: 64, h: 64, len: 0 },
            RemoteTile { x: 0, y: 0, w: 64, h: 64, len: REMOTE_TILE_MAX_COMPRESSED + 1 },
        ] {
            assert!(validate_frame_header(&hdr(vec![bad]), bad.len as usize).is_err(), "{bad:?}");
        }
        let mut h = hdr(vec![]);
        h.screen_w = REMOTE_MAX_W + 1;
        assert!(validate_frame_header(&h, 0).is_err());
        let mut h = hdr(vec![]);
        h.cursor = Some(RemoteCursor { x: 1366, y: 0 });
        assert!(validate_frame_header(&h, 0).is_err());
        let mut h = hdr(vec![]);
        h.session_id = "../x".into();
        assert!(validate_frame_header(&h, 0).is_err());
    }

    #[test]
    fn input_and_ctl_bounds() {
        assert!(validate_input(&RemoteInputMsg::MouseButton { button: 4, down: true, x: 0, y: 0 }).is_ok());
        assert!(validate_input(&RemoteInputMsg::MouseButton { button: 5, down: true, x: 0, y: 0 }).is_err());
        assert!(validate_input(&RemoteInputMsg::Key { vk: 0, scan: 0, down: true }).is_err());
        assert!(validate_input(&RemoteInputMsg::Wheel { delta: -1200, x: 0, y: 0 }).is_ok());
        assert!(validate_input(&RemoteInputMsg::Wheel { delta: i16::MIN, x: 0, y: 0 }).is_err());
        let start = RemoteCtlMsg::Start { session_id: "abc-1".into(), control: true, max_fps: 31 };
        assert!(validate_ctl(&start).is_err());
        let json = serde_json::to_string(&RemoteInputFrame {
            session_id: "abc-1".into(),
            event: RemoteInputMsg::MouseMove { x: 1, y: 2 },
        })
        .unwrap();
        assert!(json.contains(r#""input":"mouse_move""#), "{json}");
    }

    #[test]
    fn largest_frame_header_fits_the_frame_header_limit() {
        let t = RemoteTile { x: 3776, y: 2112, w: 64, h: 64, len: REMOTE_TILE_MAX_COMPRESSED };
        let mut h = hdr(vec![t; REMOTE_MAX_TILES_PER_FRAME]);
        h.session_id = "x".repeat(64);
        h.seq = u64::MAX;
        h.screen_w = REMOTE_MAX_W;
        h.screen_h = REMOTE_MAX_H;
        let json = serde_json::to_string(&h).unwrap();
        assert!(json.len() < crate::MAX_HEADER_BYTES, "{}", json.len());
    }
}
