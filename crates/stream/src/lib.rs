// SPDX-License-Identifier: GPL-3.0-or-later
//! ELab Phase 1b screen streaming: 64x64 lossless zstd tiles with
//! AES-256-GCM authenticated encryption, sliding-window replay protection and the teacher's
//! Ed25519 batch signature (`auth`).

#![forbid(unsafe_code)]

mod auth;
pub mod pixels;

use aes_gcm::aead::{Aead, AeadInPlace, KeyInit};
use aes_gcm::{Aes256Gcm, Nonce};

pub use auth::{BatchSigner, MAX_BATCH, MAX_TRAILER_LEN};

pub const TILE_SIZE: u16 = 64;
pub const MAX_TILE_BGRA_BYTES: usize = (TILE_SIZE as usize) * (TILE_SIZE as usize) * 4;
/// Maximum compressed payload that still fits inside a single 1500-byte Ethernet/Wi-Fi
/// UDP datagram without IP fragmentation: 12B nonce + 8B header + 1200B payload + 16B GCM tag +
/// at most 146B signature trailer = 1382B.
pub const MAX_SINGLE_MTU_PAYLOAD: usize = 1200;
/// Magic `x` value in the 8-byte encrypted inner header marking an H.264 Annex-B video chunk.
/// Real tile `x` coordinates are <= 3840, so `0xFFFF` can never collide with a valid tile.
pub const H264_MAGIC_X: u16 = 0xFFFF;
/// High bit of the `h` field in an H.264 chunk header indicating an IDR keyframe access unit.
pub const H264_KEYFRAME_FLAG: u16 = 0x8000;
/// Hard cap on chunks per H.264 access unit (~614 KB max, prevents OOM DoS on corrupted headers).
pub const MAX_H264_CHUNKS_PER_FRAME: u16 = 512;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum StreamError {
    #[error("packet too short")]
    PacketTooShort,
    #[error("AES-GCM authentication failed — packet dropped before parsing")]
    AuthFailed,
    #[error("packet is not signed by the teacher")]
    SignatureInvalid,
    #[error("replayed or out-of-window sequence number: {0}")]
    ReplayDetected(u64),
    #[error("tile out of screen bounds")]
    TileOutOfBounds,
    #[error("decompressed tile exceeds maximum size (zip bomb rejected)")]
    DecompressionBomb,
    #[error("zstd error: {0}")]
    Zstd(String),
    #[error("corrupt payload format")]
    CorruptPayload,
    #[error("AES-GCM encryption failed (payload too large for a single datagram)")]
    EncryptFailed,
}

/// Derives a deterministic multicast group `239.255.x.y` from the lab CA SHA-256 bytes (plan.md §13).
pub fn multicast_group_from_ca(ca_sha256: &[u8; 32]) -> std::net::Ipv4Addr {
    let x = if ca_sha256[0] == 0 { 1 } else { ca_sha256[0] };
    let y = if ca_sha256[1] == 0 { 1 } else { ca_sha256[1] };
    std::net::Ipv4Addr::new(239, 255, x, y)
}

/// 64-packet sliding-window replay detector for UDP multicast stream packets.
#[derive(Clone, Debug, Default)]
pub struct ReplayWindow {
    highest_seq: u64,
    bitmap: u64,
    initialized: bool,
}

impl ReplayWindow {
    /// Read-only look-ahead: would [`Self::check_and_record`] reject this sequence number?
    /// Used BEFORE decryption as a cheap drop for replays. It must NEVER mutate state — an
    /// attacker without the key could otherwise burn window slots with forged high `seq` values
    /// and permanently DoS the broadcast.
    pub fn is_rejected(&self, seq: u64) -> bool {
        if !self.initialized || seq > self.highest_seq {
            return false;
        }
        let diff = self.highest_seq - seq;
        diff >= 64 || (self.bitmap & (1u64 << diff)) != 0
    }

    pub fn check_and_record(&mut self, seq: u64) -> Result<(), StreamError> {
        if !self.initialized {
            self.initialized = true;
            self.highest_seq = seq;
            self.bitmap = 1;
            return Ok(());
        }
        if seq > self.highest_seq {
            let shift = seq - self.highest_seq;
            self.bitmap = if shift >= 64 { 1 } else { (self.bitmap << shift) | 1 };
            self.highest_seq = seq;
            Ok(())
        } else {
            let diff = self.highest_seq - seq;
            if diff >= 64 {
                return Err(StreamError::ReplayDetected(seq));
            }
            let mask = 1u64 << diff;
            if (self.bitmap & mask) != 0 {
                return Err(StreamError::ReplayDetected(seq));
            }
            self.bitmap |= mask;
            Ok(())
        }
    }
}

/// Appends one sealed datagram to `out`: `4B session_tag | 8B seq (BE) | ciphertext | 16B tag`,
/// where the plaintext is the four header fields followed by `payload`. Returns an error instead
/// of panicking (a network path must never take the broadcaster down) and then leaves `out` as it was.
fn seal_into(
    cipher: &Aes256Gcm,
    session_tag: [u8; 4],
    seq: u64,
    header: [u16; 4],
    payload: &[u8],
    out: &mut Vec<u8>,
) -> Result<(), StreamError> {
    let mut nonce_bytes = [0u8; 12];
    nonce_bytes[..4].copy_from_slice(&session_tag);
    nonce_bytes[4..12].copy_from_slice(&seq.to_be_bytes());

    let start = out.len();
    out.reserve(12 + 8 + payload.len() + 16);
    out.extend_from_slice(&nonce_bytes);
    for v in header {
        out.extend_from_slice(&v.to_be_bytes());
    }
    out.extend_from_slice(payload);
    match cipher.encrypt_in_place_detached(Nonce::from_slice(&nonce_bytes), b"", &mut out[start + 12..]) {
        Ok(tag) => {
            out.extend_from_slice(tag.as_slice());
            Ok(())
        }
        Err(_) => {
            out.truncate(start);
            Err(StreamError::EncryptFailed)
        }
    }
}

/// JPEG at quality 75, or 55 when that does not fit a single datagram. `false` = not encodable.
fn encode_jpeg_tile(out: &mut Vec<u8>, bgra: &[u8], w: u16, h: u16) -> bool {
    for quality in [75, 55] {
        out.clear();
        let encoder = jpeg_encoder::Encoder::new(&mut *out, quality);
        if encoder.encode(bgra, w, h, jpeg_encoder::ColorType::Bgra).is_err() {
            return false;
        }
        if out.len() <= MAX_SINGLE_MTU_PAYLOAD {
            break;
        }
    }
    true
}

/// Reusable teacher-side hybrid tile encoder + AES-256-GCM sealer.
/// Uses lossless zstd level 1 when the tile fits in a single UDP MTU (text, UI, code, solid fills)
/// and falls back to JPEG (`ColorType::Bgra`) for complex video/photo tiles so every datagram
/// stays below 1400 bytes (zero IP fragmentation on Wi-Fi/Ethernet, 10-20x less video bandwidth).
pub struct StreamSealer {
    cipher: Aes256Gcm,
    session_tag: [u8; 4],
    compressor: zstd::bulk::Compressor<'static>,
    zstd_buf: Vec<u8>,
    jpeg_buf: Vec<u8>,
}

impl StreamSealer {
    pub fn new(key: &[u8; 32], session_tag: [u8; 4]) -> Result<Self, StreamError> {
        let compressor = zstd::bulk::Compressor::new(1)
            .map_err(|e| StreamError::Zstd(e.to_string()))?;
        Ok(Self {
            cipher: Aes256Gcm::new(key.into()),
            session_tag,
            compressor,
            // Worst-case zstd frame size for a 64x64 BGRA tile (16 KiB + header/overhead).
            zstd_buf: vec![0u8; MAX_TILE_BGRA_BYTES + 256],
            jpeg_buf: Vec::with_capacity(2048),
        })
    }

    /// Compresses a single `w x h` BGRA tile and seals it with AES-256-GCM directly into `out`.
    /// When `prefer_jpeg` is `true` (tile was JPEG on the previous frame), skips zstd completely
    /// and encodes directly to JPEG to avoid double-compressing video tiles.
    /// Returns `Ok(used_jpeg)` so the caller can feed it back on the next frame.
    #[allow(clippy::too_many_arguments)]
    pub fn seal_tile_into_hint(
        &mut self,
        seq: u64,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        bgra: &[u8],
        prefer_jpeg: bool,
        out: &mut Vec<u8>,
    ) -> Result<bool, StreamError> {
        let expected = (w as usize) * (h as usize) * 4;
        if w == 0 || h == 0 || w > TILE_SIZE || h > TILE_SIZE || bgra.len() != expected {
            return Err(StreamError::TileOutOfBounds);
        }

        let mut zstd_len = 0;
        let mut use_jpeg = prefer_jpeg && encode_jpeg_tile(&mut self.jpeg_buf, bgra, w, h);
        if !use_jpeg {
            zstd_len = self
                .compressor
                .compress_to_buffer(bgra, &mut self.zstd_buf)
                .map_err(|e| StreamError::Zstd(e.to_string()))?;
            use_jpeg = zstd_len > MAX_SINGLE_MTU_PAYLOAD
                && encode_jpeg_tile(&mut self.jpeg_buf, bgra, w, h)
                && self.jpeg_buf.len() < zstd_len;
        }
        let payload = if use_jpeg { &self.jpeg_buf[..] } else { &self.zstd_buf[..zstd_len] };
        seal_into(&self.cipher, self.session_tag, seq, [x, y, w, h], payload, out)?;
        Ok(use_jpeg)
    }

    /// Compresses a single `w x h` BGRA tile (lossless zstd when it fits, else JPEG q=75/55
    /// so the datagram fits in a single MTU without IP fragmentation) and seals it with
    /// AES-256-GCM directly into `out` (`[12B nonce | ciphertext | 16B tag]`).
    #[allow(clippy::too_many_arguments)]
    pub fn seal_tile_into(
        &mut self,
        seq: u64,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        bgra: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), StreamError> {
        self.seal_tile_into_hint(seq, x, y, w, h, bgra, false, out).map(|_| ())
    }

    /// Lossless-only variant of [`Self::seal_tile_into`]: returns `Ok(false)` and writes nothing if
    /// the zstd payload does not fit a single MTU, so the caller can split the tile and retry.
    /// A 16x16 tile (1 KiB raw) always fits.
    #[allow(clippy::too_many_arguments)]
    pub fn try_seal_tile_lossless_into(
        &mut self,
        seq: u64,
        x: u16,
        y: u16,
        w: u16,
        h: u16,
        bgra: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<bool, StreamError> {
        let expected = (w as usize) * (h as usize) * 4;
        if w == 0 || h == 0 || w > TILE_SIZE || h > TILE_SIZE || bgra.len() != expected {
            return Err(StreamError::TileOutOfBounds);
        }
        let len = self
            .compressor
            .compress_to_buffer(bgra, &mut self.zstd_buf)
            .map_err(|e| StreamError::Zstd(e.to_string()))?;
        if len > MAX_SINGLE_MTU_PAYLOAD {
            return Ok(false);
        }
        seal_into(&self.cipher, self.session_tag, seq, [x, y, w, h], &self.zstd_buf[..len], out)?;
        Ok(true)
    }

    /// Seals one encrypted single-MTU H.264 Annex-B chunk directly into `out`.
    /// Inner header: `[0xFFFF | frame_id(BE) | chunk_idx(BE) | (chunk_total | keyframe_bit)(BE)]`.
    #[allow(clippy::too_many_arguments)]
    pub fn seal_h264_chunk_into(
        &mut self,
        seq: u64,
        frame_id: u16,
        chunk_idx: u16,
        chunk_total: u16,
        is_keyframe: bool,
        chunk: &[u8],
        out: &mut Vec<u8>,
    ) -> Result<(), StreamError> {
        if chunk.is_empty()
            || chunk.len() > MAX_SINGLE_MTU_PAYLOAD
            || chunk_total == 0
            || chunk_total > MAX_H264_CHUNKS_PER_FRAME
            || chunk_idx >= chunk_total
        {
            return Err(StreamError::CorruptPayload);
        }
        let flags_total = chunk_total | if is_keyframe { H264_KEYFRAME_FLAG } else { 0 };
        let header = [H264_MAGIC_X, frame_id, chunk_idx, flags_total];
        seal_into(&self.cipher, self.session_tag, seq, header, chunk, out)
    }

    /// Seals a 36-byte authenticated `EndOfFrame` marker (`x=0, y=0, w=0, h=0`, empty payload)
    /// directly into `out` so the student viewer swaps its staging framebuffer into the visible
    /// framebuffer atomically with zero mid-frame tearing.
    pub fn seal_eof_into(&mut self, seq: u64, out: &mut Vec<u8>) -> Result<(), StreamError> {
        seal_into(&self.cipher, self.session_tag, seq, [0; 4], &[], out)
    }
}

/// Authenticated, bounds-checked, decompressed 64x64 BGRA tile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodedTile {
    pub seq: u64,
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
    pub bgra: Vec<u8>,
}

/// Authenticated event returned by [`StreamOpener::open_packet_event`]: supports both legacy
/// hybrid tiles (fallback) and zero-fragmentation H.264 Annex-B chunks.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum StreamEvent {
    Tile(DecodedTile),
    EndOfFrame { seq: u64 },
    H264Chunk {
        seq: u64,
        frame_id: u16,
        chunk_idx: u16,
        chunk_total: u16,
        is_keyframe: bool,
        data: Vec<u8>,
    },
}

/// Bounded single-frame H.264 Annex-B reassembler on the student receiver.
/// Emits a complete access unit ONLY when every chunk `0..chunk_total` of `frame_id` has arrived;
/// drops partial frames cleanly when a newer `frame_id` begins (zero corrupted frames / zero OOM).
#[derive(Default)]
pub struct H264Reassembler {
    active_frame: Option<u16>,
    is_keyframe: bool,
    chunk_total: u16,
    received_count: u16,
    /// Flat reusable staging buffer indexed by `chunk_idx * MAX_SINGLE_MTU_PAYLOAD`.
    /// Eliminates per-chunk heap allocations across 60 FPS video frames.
    slot_buf: Vec<u8>,
    /// Stored byte length for each chunk slot; `0` means not yet received.
    slot_lens: Vec<u16>,
}

impl H264Reassembler {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn reset(&mut self) {
        self.active_frame = None;
        self.is_keyframe = false;
        self.chunk_total = 0;
        self.received_count = 0;
        self.slot_lens.clear();
    }

    /// Pushes one authenticated H.264 chunk. Returns `Some((is_keyframe, full_annex_b_bytes))`
    /// once all chunks of the current frame have arrived.
    pub fn push(
        &mut self,
        frame_id: u16,
        chunk_idx: u16,
        chunk_total: u16,
        is_keyframe: bool,
        data: Vec<u8>,
    ) -> Option<(bool, Vec<u8>)> {
        self.push_slice(frame_id, chunk_idx, chunk_total, is_keyframe, &data)
    }

    /// Zero-slot-allocation variant of [`Self::push`] that copies directly into a reusable flat
    /// staging buffer.
    pub fn push_slice(
        &mut self,
        frame_id: u16,
        chunk_idx: u16,
        chunk_total: u16,
        is_keyframe: bool,
        data: &[u8],
    ) -> Option<(bool, Vec<u8>)> {
        if chunk_total == 0
            || chunk_total > MAX_H264_CHUNKS_PER_FRAME
            || chunk_idx >= chunk_total
            || data.is_empty()
            || data.len() > MAX_SINGLE_MTU_PAYLOAD
        {
            return None;
        }
        let need_reset = if let Some(cur) = self.active_frame {
            if frame_id != cur {
                // Wrapping u16 order check: ignore late chunks from older frames.
                let ahead = frame_id.wrapping_sub(cur);
                if ahead == 0 || ahead >= 32_768 {
                    return None;
                }
                true
            } else if chunk_total != self.chunk_total {
                return None;
            } else {
                false
            }
        } else {
            true
        };
        if need_reset {
            self.active_frame = Some(frame_id);
            self.is_keyframe = is_keyframe;
            self.chunk_total = chunk_total;
            self.received_count = 0;
            let count = usize::from(chunk_total);
            self.slot_lens.clear();
            self.slot_lens.resize(count, 0);
            let required = count * MAX_SINGLE_MTU_PAYLOAD;
            if self.slot_buf.len() < required {
                self.slot_buf.resize(required, 0);
            }
        }

        let idx = usize::from(chunk_idx);
        if self.slot_lens[idx] == 0 {
            let off = idx * MAX_SINGLE_MTU_PAYLOAD;
            self.slot_buf[off..off + data.len()].copy_from_slice(data);
            self.slot_lens[idx] = data.len() as u16;
            self.received_count += 1;
        }
        if self.received_count == self.chunk_total {
            let count = usize::from(self.chunk_total);
            let total_len: usize = self.slot_lens[..count].iter().map(|&l| usize::from(l)).sum();
            let mut full = Vec::with_capacity(total_len);
            for (i, &len) in self.slot_lens[..count].iter().enumerate() {
                let off = i * MAX_SINGLE_MTU_PAYLOAD;
                full.extend_from_slice(&self.slot_buf[off..off + usize::from(len)]);
            }
            let kf = self.is_keyframe;
            self.received_count = 0;
            self.chunk_total = 0;
            self.slot_lens.clear();
            return Some((kf, full));
        }
        None
    }
}

/// Reusable student-side AES-256-GCM verifier + replay guard + bounded zstd tile decoder.
pub struct StreamOpener {
    cipher: Aes256Gcm,
    expected_session_tag: [u8; 4],
    replay: ReplayWindow,
    decompressor: zstd::bulk::Decompressor<'static>,
    /// `Some` for a real broadcast: packets without the teacher's signature are dropped.
    verifier: Option<auth::BatchVerifier>,
}

impl StreamOpener {
    /// Opener for a live broadcast. The session key is shared by the whole class, so only the
    /// teacher's signature proves where a packet comes from.
    pub fn new_signed(
        key: &[u8; 32],
        expected_session_tag: [u8; 4],
        teacher_public_key: &[u8; 32],
    ) -> Result<Self, StreamError> {
        let mut opener = Self::new(key, expected_session_tag)?;
        opener.verifier = Some(auth::BatchVerifier::new(teacher_public_key)?);
        Ok(opener)
    }

    /// Opener without a signature check: proves only that the sender knows the session key.
    pub fn new(key: &[u8; 32], expected_session_tag: [u8; 4]) -> Result<Self, StreamError> {
        let decompressor = zstd::bulk::Decompressor::new()
            .map_err(|e| StreamError::Zstd(e.to_string()))?;
        Ok(Self {
            cipher: Aes256Gcm::new(key.into()),
            expected_session_tag,
            replay: ReplayWindow::default(),
            decompressor,
            verifier: None,
        })
    }

    /// Verifies AES-256-GCM tag, signature and replay window FIRST, then dispatches either an H.264 video
    /// chunk (`x == 0xFFFF`), an `EndOfFrame` marker (`[0; 8]`), or a bounded hybrid tile.
    pub fn open_packet_event(
        &mut self,
        datagram: &[u8],
        screen_w: u16,
        screen_h: u16,
    ) -> Result<StreamEvent, StreamError> {
        let (datagram, trailer) = if self.verifier.is_some() {
            let (sealed, trailer) = auth::split_trailer(datagram)?;
            (sealed, Some(trailer))
        } else {
            (datagram, None)
        };
        if datagram.len() < 12 + 16 {
            return Err(StreamError::PacketTooShort);
        }
        if datagram[..4] != self.expected_session_tag {
            return Err(StreamError::AuthFailed);
        }
        let mut seq_bytes = [0u8; 8];
        seq_bytes.copy_from_slice(&datagram[4..12]);
        let seq = u64::from_be_bytes(seq_bytes);
        if self.replay.is_rejected(seq) {
            return Err(StreamError::ReplayDetected(seq));
        }
        let plain = self
            .cipher
            .decrypt(Nonce::from_slice(&datagram[..12]), &datagram[12..])
            .map_err(|_| StreamError::AuthFailed)?;
        // Before the replay window: a student's packet must not use up the teacher's numbers.
        if let (Some(verifier), Some(trailer)) = (&mut self.verifier, &trailer) {
            verifier.verify(datagram, trailer)?;
        }
        self.replay.check_and_record(seq)?;

        if plain.len() < 8 {
            return Err(StreamError::CorruptPayload);
        }
        let x = u16::from_be_bytes([plain[0], plain[1]]);
        let y = u16::from_be_bytes([plain[2], plain[3]]);
        let w = u16::from_be_bytes([plain[4], plain[5]]);
        let h = u16::from_be_bytes([plain[6], plain[7]]);

        if x == H264_MAGIC_X {
            let is_keyframe = (h & H264_KEYFRAME_FLAG) != 0;
            let chunk_total = h & !H264_KEYFRAME_FLAG;
            let payload = &plain[8..];
            if chunk_total == 0
                || chunk_total > MAX_H264_CHUNKS_PER_FRAME
                || w >= chunk_total
                || payload.is_empty()
                || payload.len() > MAX_SINGLE_MTU_PAYLOAD
            {
                return Err(StreamError::CorruptPayload);
            }
            return Ok(StreamEvent::H264Chunk {
                seq,
                frame_id: y,
                chunk_idx: w,
                chunk_total,
                is_keyframe,
                data: payload.to_vec(),
            });
        }
        if x == 0 && y == 0 && w == 0 && h == 0 && plain.len() == 8 {
            return Ok(StreamEvent::EndOfFrame { seq });
        }
        if w == 0
            || h == 0
            || w > TILE_SIZE
            || h > TILE_SIZE
            || usize::from(x) + usize::from(w) > usize::from(screen_w)
            || usize::from(y) + usize::from(h) > usize::from(screen_h)
        {
            return Err(StreamError::TileOutOfBounds);
        }
        let expected_len = (w as usize) * (h as usize) * 4;
        if expected_len > MAX_TILE_BGRA_BYTES {
            return Err(StreamError::DecompressionBomb);
        }
        let payload = &plain[8..];
        let out = if payload.starts_with(&[0xFF, 0xD8]) {
            let opts = zune_core::options::DecoderOptions::default()
                .set_max_width(usize::from(TILE_SIZE))
                .set_max_height(usize::from(TILE_SIZE))
                .jpeg_set_out_colorspace(zune_core::colorspace::ColorSpace::BGRA);
            let mut dec = zune_jpeg::JpegDecoder::new_with_options(
                zune_core::bytestream::ZCursor::new(payload),
                opts,
            );
            dec.decode().map_err(|_| StreamError::CorruptPayload)?
        } else {
            self.decompressor
                .decompress(payload, expected_len + 1)
                .map_err(|e| {
                    let msg = e.to_string();
                    if msg.contains("Destination buffer is too small") {
                        StreamError::DecompressionBomb
                    } else {
                        StreamError::Zstd(msg)
                    }
                })?
        };
        if out.len() > expected_len {
            return Err(StreamError::DecompressionBomb);
        }
        if out.len() != expected_len {
            return Err(StreamError::CorruptPayload);
        }
        Ok(StreamEvent::Tile(DecodedTile { seq, x, y, w, h, bgra: out }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: [u8; 32] = [0x33; 32];
    const TAG: [u8; 4] = [1, 2, 3, 4];

    fn seal_tile(s: &mut StreamSealer, seq: u64, x: u16, bgra: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        s.seal_tile_into(seq, x, 0, 16, 16, bgra, &mut out).unwrap();
        out
    }

    fn open_tile(o: &mut StreamOpener, datagram: &[u8], screen_w: u16) -> Result<DecodedTile, StreamError> {
        match o.open_packet_event(datagram, screen_w, 1080)? {
            StreamEvent::Tile(t) => Ok(t),
            other => panic!("{other:?}"),
        }
    }

    #[test]
    fn forged_high_sequence_does_not_move_the_replay_window() {
        let mut sealer = StreamSealer::new(&KEY, TAG).unwrap();
        let mut opener = StreamOpener::new(&KEY, TAG).unwrap();
        let bgra = vec![0x10u8; 16 * 16 * 4];
        let good = seal_tile(&mut sealer, 10, 0, &bgra);
        assert!(!opener.replay.is_rejected(10)); // fresh window accepts
        open_tile(&mut opener, &good, 1920).unwrap();
        // Window now at 10 (64 slots): unseen older seqs are still acceptable, 10 itself is spent.
        assert!(!opener.replay.is_rejected(4));
        assert!(opener.replay.is_rejected(10));
        // Read-only: looking ahead must not consume the slot.
        assert!(!opener.replay.is_rejected(11));
        assert!(open_tile(&mut opener, &seal_tile(&mut sealer, 11, 0, &bgra), 1920).is_ok());
        // A forged datagram carrying a huge seq fails authentication and leaves the window
        // untouched (otherwise an attacker without the key could DoS the broadcast).
        let mut forged = good.clone();
        forged[4..12].copy_from_slice(&4_000_000_000u64.to_be_bytes());
        assert_eq!(open_tile(&mut opener, &forged, 1920), Err(StreamError::AuthFailed));
        assert_eq!(opener.replay.highest_seq, 11);
    }

    #[test]
    fn classmate_with_the_session_key_cannot_forge_or_silence_the_broadcast() {
        let teacher = BatchSigner::from_seed(&[1; 32]);
        let student = BatchSigner::from_seed(&[2; 32]);
        let mut sealer = StreamSealer::new(&KEY, TAG).unwrap();
        let mut opener = StreamOpener::new_signed(&KEY, TAG, &teacher.public_key()).unwrap();
        let bgra = vec![0x10u8; 16 * 16 * 4];
        let sign = |s: &BatchSigner, pkt: &[u8]| [pkt, &s.sign_batch(&[pkt])[0]].concat();

        let first = seal_tile(&mut sealer, 1, 0, &bgra);
        assert!(open_tile(&mut opener, &sign(&teacher, &first), 1920).is_ok());

        // Correct AES key, highest possible number, but no or a wrong signature.
        let fake = seal_tile(&mut sealer, u64::MAX, 0, &bgra);
        assert!(open_tile(&mut opener, &fake, 1920).is_err());
        assert_eq!(
            open_tile(&mut opener, &sign(&student, &fake), 1920),
            Err(StreamError::SignatureInvalid)
        );

        // The forged number was not recorded, so the teacher's next packet still arrives.
        let next = seal_tile(&mut sealer, 2, 0, &bgra);
        assert!(open_tile(&mut opener, &sign(&teacher, &next), 1920).is_ok());
    }

    #[test]
    fn stream_sealer_and_opener_enforce_auth_replay_bounds_and_zip_bomb() {
        let mut sealer = StreamSealer::new(&KEY, TAG).unwrap();
        let mut opener = StreamOpener::new(&KEY, TAG).unwrap();

        let bgra = vec![0x77u8; 16 * 16 * 4];
        let dgram = seal_tile(&mut sealer, 1, 0, &bgra);
        let tile = open_tile(&mut opener, &dgram, 1920).unwrap();
        assert_eq!((tile.seq, tile.x, tile.y, tile.w, tile.h), (1, 0, 0, 16, 16));
        assert_eq!(tile.bgra, bgra);

        // Replay must be rejected
        assert_eq!(open_tile(&mut opener, &dgram, 1920), Err(StreamError::ReplayDetected(1)));

        // Corrupt GCM tag must be rejected (fresh seq: a spent one is dropped as a replay first)
        let mut tampered = seal_tile(&mut sealer, 3, 0, &bgra);
        *tampered.last_mut().unwrap() ^= 0xFF;
        assert_eq!(open_tile(&mut opener, &tampered, 1920), Err(StreamError::AuthFailed));

        // Near-u16::MAX bounds check must reject (x=65527, w=16, screen_w=65535). x=0xFFFF itself
        // is the H.264 chunk marker (H264_MAGIC_X), so it cannot be used as a tile coordinate.
        let oob = seal_tile(&mut sealer, 2, u16::MAX - 8, &bgra);
        assert_eq!(open_tile(&mut opener, &oob, u16::MAX), Err(StreamError::TileOutOfBounds));

        // Zip bomb: 4x4 header (64B) with 4096B compressed payload
        let zstd_huge = zstd::bulk::compress(&vec![0u8; 4096], 1).unwrap();
        let mut bomb = Vec::new();
        seal_into(&sealer.cipher, TAG, 3, [0, 0, 4, 4], &zstd_huge, &mut bomb).unwrap();
        assert_eq!(open_tile(&mut opener, &bomb, 1920), Err(StreamError::DecompressionBomb));
    }

    #[test]
    fn noisy_tile_is_sent_as_jpeg_unless_lossless_is_asked() {
        let mut sealer = StreamSealer::new(&KEY, TAG).unwrap();
        let mut state = 1u32;
        let noise: Vec<u8> = (0..32 * 32 * 4)
            .map(|_| {
                state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (state >> 24) as u8
            })
            .collect();
        let mut out = Vec::new();
        for prefer_jpeg in [false, true] {
            assert_eq!(sealer.seal_tile_into_hint(1, 0, 0, 32, 32, &noise, prefer_jpeg, &mut out), Ok(true));
        }
        let before = out.len();
        assert_eq!(sealer.try_seal_tile_lossless_into(3, 0, 0, 32, 32, &noise, &mut out), Ok(false));
        assert_eq!(out.len(), before);
        // A flat tile stays lossless.
        let flat = vec![9u8; 32 * 32 * 4];
        assert_eq!(sealer.seal_tile_into_hint(4, 0, 0, 32, 32, &flat, false, &mut out), Ok(false));
    }
}
