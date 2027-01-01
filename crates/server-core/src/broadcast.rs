// SPDX-License-Identifier: GPL-3.0-or-later
//! Phase 1b teacher screen broadcast sender (`7445/udp`, TTL=1, AES-256-GCM + 64x64 zstd tiles).
//! Pure safe Rust (`#![forbid(unsafe_code)]`): platform screen capture is injected via
//! `FrameCapturer` from `server-ui` so `server-core` stays OS-agnostic and unit-testable.

#![forbid(unsafe_code)]

use std::net::{Ipv4Addr, SocketAddrV4};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, Instant};

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64;
use elab_proto::messages::ShowStartMsg;
use elab_stream::{BatchSigner, MAX_BATCH, MAX_TRAILER_LEN, StreamSealer, TILE_SIZE, multicast_group_from_ca};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use tokio::net::UdpSocket;

/// Delivery mode for teacher screen broadcast (`7445/udp`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BroadcastMode {
    /// Unicast for 1..=MAX_UNICAST_PEERS (Wi-Fi/VM safe), multicast above that.
    #[default]
    Auto,
    /// Always send a single multicast stream (`239.255.x.y`).
    Multicast,
    /// Always send unicast copies directly to each active target student PC.
    Unicast,
}

impl BroadcastMode {
    pub const fn as_u8(self) -> u8 {
        match self {
            Self::Auto => 0,
            Self::Multicast => 1,
            Self::Unicast => 2,
        }
    }

    pub const fn from_u8(v: u8) -> Self {
        match v {
            1 => Self::Multicast,
            2 => Self::Unicast,
            _ => Self::Auto,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Auto => "auto",
            Self::Multicast => "multicast",
            Self::Unicast => "unicast",
        }
    }
}

/// Normalizes configured broadcast FPS to the supported values (`30` or `60`).
pub const fn normalize_broadcast_fps(fps: u32) -> u32 {
    if fps >= 60 { 60 } else { 30 }
}

/// Runtime options passed when starting a broadcast sender.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BroadcastOptions {
    pub fps: u32,
    pub mode: BroadcastMode,
}

impl Default for BroadcastOptions {
    fn default() -> Self {
        Self { fps: 30, mode: BroadcastMode::Auto }
    }
}

/// Top-down 32-bit BGRA frame captured from the teacher display.
#[derive(Clone, Debug, Default)]
pub struct CapturedFrame {
    pub width: u16,
    pub height: u16,
    pub bgra: Vec<u8>,
    /// Equal non-zero stamps mean equal pictures, which saves copying and comparing 8 MB per
    /// tick on a still screen. `0`: the source cannot tell.
    pub stamp: u64,
}

impl CapturedFrame {
    /// Takes over the picture `stamp` stands for; copies nothing if it is already here.
    pub fn set(&mut self, width: u16, height: u16, stamp: u64, bgra: &[u8]) {
        if stamp != 0 && stamp == self.stamp {
            return;
        }
        (self.width, self.height, self.stamp) = (width, height, stamp);
        self.bgra.clear();
        self.bgra.extend_from_slice(bgra);
    }
}

/// A [`CapturedFrame::stamp`] that no other picture of this process has.
pub fn next_frame_stamp() -> u64 {
    static NEXT: AtomicU64 = AtomicU64::new(1);
    NEXT.fetch_add(1, Ordering::Relaxed)
}

/// Pluggable screen capture callback (implemented via DXGI Desktop Duplication + GDI fallback in `server-ui`).
/// Writes directly into the caller-owned `CapturedFrame` buffer so steady-state frames
/// allocate zero heap memory. `None`: nobody needs the picture, only keep the source up to date.
pub type FrameCapturer = Arc<dyn Fn(Option<&mut CapturedFrame>) -> bool + Send + Sync>;

/// `true` while the screen shows something students must not see (the ELab tray menu).
pub type CaptureHold = Arc<dyn Fn() -> bool + Send + Sync>;

/// Teacher-side "freeze" switch of one broadcast. The stream itself keeps running, so students who
/// connect or reboot later get the frozen picture as well.
#[derive(Debug, Default)]
pub struct BroadcastFreeze {
    frozen: AtomicBool,
    want_frame: AtomicBool,
}

impl BroadcastFreeze {
    /// Freezes on the next clean frame; until it arrives the last sent one stays.
    pub fn freeze(&self) {
        self.want_frame.store(true, Ordering::Release);
        self.frozen.store(true, Ordering::Release);
    }

    pub fn resume(&self) {
        self.frozen.store(false, Ordering::Release);
        self.want_frame.store(false, Ordering::Release);
    }

    pub fn is_frozen(&self) -> bool {
        self.frozen.load(Ordering::Acquire)
    }

    /// A frame was asked for by [`Self::freeze`] but has not been captured yet.
    pub fn is_pending(&self) -> bool {
        self.want_frame.load(Ordering::Acquire)
    }
}

/// Wraps a capturer so that it repeats the last sent frame while frozen or on hold.
///
/// The source is kept up to date on every tick even then: Windows queues captured frames, and an
/// undrained queue would later hand out a picture from the moment of freezing instead of the
/// current one.
pub fn freezable_capturer(
    inner: FrameCapturer,
    freeze: Arc<BroadcastFreeze>,
    hold: Option<CaptureHold>,
) -> FrameCapturer {
    let scratch = std::sync::Mutex::new(CapturedFrame::default());
    Arc::new(move |out: Option<&mut CapturedFrame>| {
        let Some(out) = out else {
            return inner(None);
        };
        let Ok(mut fresh) = scratch.lock() else {
            return false;
        };
        let held = || hold.as_ref().is_some_and(|h| h());
        let pending = freeze.is_pending();
        let empty = out.bgra.is_empty();
        if freeze.is_frozen() && !pending && !empty {
            inner(None);
            return true;
        }
        // Checked on both sides: the menu may open while the screen is being copied.
        let held_before = held();
        let captured = inner(Some(&mut *fresh));
        let on_hold = held_before || held();
        let frozen = freeze.is_frozen();
        if captured && !on_hold && (!frozen || pending || empty) {
            std::mem::swap(out, &mut *fresh);
            if frozen {
                freeze.want_frame.store(false, Ordering::Release);
            }
            return true;
        }
        (frozen || on_hold) && !empty
    })
}

/// Single H.264 Annex-B access unit emitted by a hardware/Media Foundation encoder.
#[derive(Clone, Debug, Default)]
pub struct EncodedVideoFrame {
    pub is_keyframe: bool,
    pub annex_b: Vec<u8>,
}

/// Pluggable stateful H.264 video encoder instance: `(bgra, force_keyframe, out) -> produced`.
pub type BoxedVideoEncoder =
    Box<dyn FnMut(&[u8], bool, &mut EncodedVideoFrame) -> bool + Send>;

/// Factory creating an H.264 encoder for `(width, height, fps)` (implemented via Windows Media
/// Foundation `CLSID_CMSH264EncoderMFT` in `server-ui`, keeping `server-core` OS-agnostic).
pub type VideoEncoderFactory =
    Arc<dyn Fn(u16, u16, u32) -> Option<BoxedVideoEncoder> + Send + Sync>;

/// Derives the lab's deterministic `239.255.x.y` multicast group from its CA SHA-256 hex digest.
/// Shared by both REST (`rest.rs`) and UI (`bridge.rs`) so there is never a mismatch.
pub fn multicast_group_for_ca(ca_sha256_hex: &str) -> Ipv4Addr {
    let mut bytes = [0u8; 32];
    if let Ok(decoded) = hex::decode(ca_sha256_hex.trim())
        && decoded.len() == 32
    {
        bytes.copy_from_slice(&decoded);
    } else {
        bytes.copy_from_slice(&Sha256::digest(ca_sha256_hex.as_bytes()));
    }
    multicast_group_from_ca(&bytes)
}

/// Derives the exact 32-byte AES-256-GCM key and 4-byte session nonce tag used by
/// `client/src/net.rs::run_multicast_receiver`.
pub fn derive_stream_crypto(session_id: &str, session_key_b64: &str) -> Option<([u8; 32], [u8; 4])> {
    let raw_key = B64.decode(session_key_b64.as_bytes()).ok()?;
    let digest = Sha256::digest(&raw_key);
    let mut key = [0u8; 32];
    key.copy_from_slice(&digest);
    let tag_digest = Sha256::digest(session_id.as_bytes());
    let session_tag = [tag_digest[0], tag_digest[1], tag_digest[2], tag_digest[3]];
    Some((key, session_tag))
}

/// Fresh Ed25519 signing key for one broadcast. It never leaves this process; students receive the
/// public half in `ShowStartMsg::sign_pub_b64`.
pub fn new_stream_signer() -> BatchSigner {
    use rand::RngCore;
    let mut seed = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut seed);
    BatchSigner::from_seed(&seed)
}

/// Threshold below which the broadcaster sends UDP unicast directly to each target student PC
/// instead of `239.255.x.y` multicast. Over Wi-Fi (802.11), multicast is throttled to the lowest
/// basic rate (6-12 Mbps) with zero MAC-layer ACK/retransmit, whereas unicast runs at full link
/// speed with hardware retransmission. Above this count (wired classroom), single-MTU multicast wins.
pub const MAX_UNICAST_PEERS: usize = 6;

/// Handle to a running UDP broadcast sender task. Dropping it stops the stream immediately.
pub struct BroadcastSender {
    stop: Arc<AtomicBool>,
    force_full_refresh: Arc<AtomicBool>,
    unicast_peers: Arc<std::sync::Mutex<Vec<Ipv4Addr>>>,
    mode: Arc<AtomicU8>,
    fps: Arc<AtomicU32>,
    repair: Arc<RepairLink>,
    task: tokio::task::JoinHandle<()>,
}

impl BroadcastSender {
    /// Requests a full-frame tile refresh on the next capture tick so a newly joined or
    /// reconnected student PC converges immediately instead of waiting for the rolling sweep.
    pub fn request_full_refresh(&self) {
        self.force_full_refresh.store(true, Ordering::Release);
    }

    /// Updates the active student IPv4 peer list (switches between UDP unicast and multicast
    /// dynamically as students join or leave).
    pub fn set_unicast_peers(&self, peers: Vec<Ipv4Addr>) {
        if let Ok(mut g) = self.unicast_peers.lock() {
            *g = peers;
        }
    }

    /// Repair packets are sent if `any` student uses them; keyframes become rare only if `all` do.
    pub fn set_repair(&self, support: RepairSupport) {
        self.repair.any.store(support.any, Ordering::Release);
        self.repair.all.store(support.all, Ordering::Release);
    }

    /// Takes the report of one student. Nobody can raise the repair share above
    /// [`MAX_REPAIR_PERCENT`] or get a keyframe more often than every [`KEYFRAME_REQUEST_INTERVAL`].
    pub fn on_report(&self, lost: u32, expected: u32, refresh: bool) {
        // A few packets say nothing about the network.
        let of = expected.max(lost).max(100);
        let loss = (u64::from(lost) * 1000 / u64::from(of)) as u32;
        self.repair.worst_loss.fetch_max(loss, Ordering::AcqRel);
        if refresh {
            self.repair.wants_keyframe.store(true, Ordering::Release);
        }
    }

    /// Updates delivery mode (`Auto` / `Multicast` / `Unicast`) without restarting the stream.
    pub fn set_mode(&self, mode: BroadcastMode) {
        self.mode.store(mode.as_u8(), Ordering::Release);
    }

    /// Updates target frame rate (`30` or `60` FPS) without restarting the broadcast session.
    pub fn set_fps(&self, fps: u32) {
        self.fps.store(normalize_broadcast_fps(fps), Ordering::Release);
    }
}

/// Which students can use repair packets and ask for a keyframe (`Hello::stream_repair`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RepairSupport {
    pub any: bool,
    pub all: bool,
}

/// What the students report back, shared between [`BroadcastSender`] and its encoder.
#[derive(Default)]
struct RepairLink {
    any: AtomicBool,
    all: AtomicBool,
    /// A student cannot show the picture until a new keyframe arrives.
    wants_keyframe: AtomicBool,
    /// Highest loss reported since the encoder last looked, in lost packets per thousand.
    worst_loss: AtomicU32,
}

impl Drop for BroadcastSender {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self.task.abort();
    }
}

/// Extracts a contiguous `w x h` BGRA tile from a top-down full-frame BGRA buffer.
pub fn extract_tile_bgra(
    frame: &CapturedFrame,
    x: u16,
    y: u16,
    w: u16,
    h: u16,
    out: &mut Vec<u8>,
) -> bool {
    let fw = frame.width as usize;
    let fh = frame.height as usize;
    let (xu, yu, wu, hu) = (x as usize, y as usize, w as usize, h as usize);
    if wu == 0 || hu == 0 || xu + wu > fw || yu + hu > fh {
        return false;
    }
    if frame.bgra.len() != fw.saturating_mul(fh).saturating_mul(4) {
        return false;
    }
    out.clear();
    out.reserve(wu * hu * 4);
    let stride = fw * 4;
    let row_bytes = wu * 4;
    for row in 0..hu {
        let off = (yu + row) * stride + xu * 4;
        out.extend_from_slice(&frame.bgra[off..off + row_bytes]);
    }
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum H264Step {
    Keyframe,
    Delta,
    /// Unchanged picture: 0 bytes.
    Skip,
    /// Unchanged picture sent once more as lossless tiles instead of H.264.
    Lossless,
}

/// What to encode this tick; `still_ticks` counts ticks without a change since the last keyframe.
///
/// H.264 halves the colour resolution and has to fit a bit budget, which leaves small text hard to
/// read. A picture that stands still (frozen, slide, document) therefore gets a few sharpening delta
/// frames and after 0.3 s a lossless pass, repeated two seconds after the last change and then
/// every 10 s for PCs that lost packets. A moving picture gets a keyframe after `keyframe_ticks`,
/// see [`KEYFRAME_INTERVAL_SECS`]. New PCs request their own keyframe.
///
/// A `calm` picture changes in a few tiles at most. It gets its lossless pass at the same time,
/// and from then on its changes are sent as tiles.
fn next_h264_step(
    (unchanged, calm): (bool, bool),
    still_ticks: u32,
    (ticks_since_kf, keyframe_ticks): (u32, u32),
    fps: u32,
) -> H264Step {
    if !calm || still_ticks < first_pass(fps) {
        return if ticks_since_kf >= keyframe_ticks && (unchanged || !calm) {
            H264Step::Keyframe
        } else {
            H264Step::Delta
        };
    }
    if lossless_due(still_ticks, fps) {
        H264Step::Lossless
    } else if unchanged {
        H264Step::Skip
    } else {
        H264Step::Delta
    }
}

/// Ticks without motion before the first lossless pass: longer than the pause between two turns of
/// the mouse wheel. Motion ends a running pass at once.
fn first_pass(fps: u32) -> u32 {
    fps * 3 / 10
}

/// Lossless passes of a calm picture: the first one, after two seconds and then every 10 s.
fn lossless_due(still_ticks: u32, fps: u32) -> bool {
    still_ticks == first_pass(fps)
        || (still_ticks >= fps * 2 && (still_ticks - fps * 2).is_multiple_of(fps * 10))
}

/// Whether an Annex-B access unit contains an IDR slice (NAL type 5).
fn has_idr(annex_b: &[u8]) -> bool {
    annex_b.windows(4).any(|w| w[..3] == [0, 0, 1] && w[3] & 0x1F == 5)
}

/// Packets of one lossless pass after which complex (photo-like) areas fall back to JPEG, so a
/// pass stays below the students' 4 MiB receive buffer.
const MAX_LOSSLESS_PACKETS: usize = 2_500;
/// Packets per second of a lossless pass (~40 Mbit/s): the student's helper queue holds 1024 tiles
/// and Wi-Fi drops large bursts. It is spread over many ticks, so new pictures never wait for it.
const PASS_PACKETS_PER_SEC: u32 = 4_000;
/// Seconds between keyframes of a moving picture. One is as large as a second of video and costs the
/// frames after it their quality, so they are rare as long as every student can ask for one. The
/// encoder's own GOP is the same.
pub const KEYFRAME_INTERVAL_SECS: u32 = 4;
/// For this long after the start keyframes still come every second: the students join one by one.
const JOIN_SECS: u32 = 5;
/// Students who lost packets get a new keyframe at most this often (plan.md §13).
const KEYFRAME_REQUEST_INTERVAL: Duration = Duration::from_secs(2);
/// Repair packets per 100 packets of a frame: the least, and the most however bad the network is.
const MIN_REPAIR_PERCENT: u32 = 5;
const MAX_REPAIR_PERCENT: u32 = 20;
/// Students report every two seconds; after this time a loss that is not reported again is over.
const LOSS_MEMORY: Duration = Duration::from_secs(5);

/// Repair packets for a frame of `chunks` packets at this loss. Losing 1 % of the packets needs more
/// than 1 % of repair, because a small frame easily loses two of its few packets.
fn repair_count(chunks: usize, loss_per_mille: u32) -> u16 {
    let percent = (MIN_REPAIR_PERCENT + loss_per_mille / 2).min(MAX_REPAIR_PERCENT);
    (chunks * percent as usize).div_ceil(100).min(usize::from(elab_stream::MAX_REPAIR_PACKETS)) as u16
}

/// Packets per second of a large H.264 frame (~95 Mbit/s). A switch has to hold back what arrives
/// faster than a student's 100 Mbit/s port empties, and small ones have room for only ~100 packets.
const FRAME_PACKETS_PER_SEC: u32 = 8_500;
/// H.264 frames up to this size are sent in one burst.
const UNPACED_PACKETS: usize = 64;
/// Packets a paced send hands to the network at once.
const PACED_BURST: usize = 32;

/// When the next packet may go out, counted from the first one. `None`: at once.
fn paced_wait(packets_per_sec: u32, sent: usize) -> Option<Duration> {
    (packets_per_sec > 0 && sent.is_multiple_of(PACED_BURST))
        .then(|| Duration::from_secs_f64(sent as f64 / f64::from(packets_per_sec)))
}

/// Changed tiles per tick that still count as "calm" (typing, a blinking caret, the mouse pointer).
/// Once the picture is sharp they are sent lossless; anything bigger is motion and goes through H.264.
const CALM_TILES: usize = 8;
/// Packets per second those tiles may need (~9 Mbit/s). Beyond that it is a small video, which H.264
/// sends with far less data.
const CALM_PACKETS_PER_SEC: u32 = 960;
/// Packets saved up for a single change: one letter in dense, coloured text takes over 20.
const CALM_BURST: usize = 128;

/// Top-left corners of the 64x64 tiles that differ, or `None` if there are too many for
/// [`CALM_TILES`] or they make up more than an eighth of the picture.
fn calm_changes(prev: &[u8], cur: &[u8], w: u16, h: u16) -> Option<Vec<(u16, u16)>> {
    let tile = usize::from(TILE_SIZE);
    let (fw, fh) = (usize::from(w), usize::from(h));
    let limit = CALM_TILES.min(fw.div_ceil(tile) * fh.div_ceil(tile) / 8);
    let mut changed = Vec::new();
    for y in (0..h).step_by(tile) {
        let rows = usize::from(y)..fh.min(usize::from(y) + tile);
        let band = rows.start * fw * 4..rows.end * fw * 4;
        if prev[band.clone()] == cur[band] {
            continue;
        }
        for x in (0..w).step_by(tile) {
            let row = tile.min(fw - usize::from(x)) * 4;
            let differs = rows.clone().any(|r| {
                let off = (r * fw + usize::from(x)) * 4;
                prev[off..off + row] != cur[off..off + row]
            });
            if differs {
                if changed.len() == limit {
                    return None;
                }
                changed.push((x, y));
            }
        }
    }
    Some(changed)
}

struct TileJob {
    seq: u64,
    idx: usize,
    tx: u16,
    ty: u16,
    tw: u16,
    th: u16,
    prefer_jpeg: bool,
}

struct TileWorker {
    sealer: StreamSealer,
    tile_buf: Vec<u8>,
    pkt_buf: Vec<u8>,
    pkt_ranges: Vec<std::ops::Range<usize>>,
    jpeg_results: Vec<(usize, bool)>,
    /// Packets of the running lossless pass in earlier ticks, see [`MAX_LOSSLESS_PACKETS`].
    pass_packets: usize,
}

impl TileWorker {
    fn new(key: &[u8; 32], session_tag: [u8; 4]) -> Result<Self, elab_stream::StreamError> {
        Ok(Self {
            sealer: StreamSealer::new(key, session_tag)?,
            tile_buf: Vec::with_capacity((TILE_SIZE as usize) * (TILE_SIZE as usize) * 4),
            pkt_buf: Vec::with_capacity(64 * 1024),
            pkt_ranges: Vec::with_capacity(160),
            jpeg_results: Vec::with_capacity(160),
            pass_packets: 0,
        })
    }

    fn run_batch(&mut self, frame: &CapturedFrame, jobs: &[TileJob], stop_flag: &AtomicBool) {
        self.pkt_buf.clear();
        self.pkt_ranges.clear();
        self.jpeg_results.clear();
        for job in jobs {
            if stop_flag.load(Ordering::Relaxed) {
                return;
            }
            if !extract_tile_bgra(frame, job.tx, job.ty, job.tw, job.th, &mut self.tile_buf) {
                continue;
            }
            let start = self.pkt_buf.len();
            if let Ok(used_jpeg) = self.sealer.seal_tile_into_hint(
                job.seq,
                job.tx,
                job.ty,
                job.tw,
                job.th,
                &self.tile_buf,
                job.prefer_jpeg,
                &mut self.pkt_buf,
            ) {
                let end = self.pkt_buf.len();
                self.pkt_ranges.push(start..end);
                self.jpeg_results.push((job.idx, used_jpeg));
            }
        }
    }

    /// Queues the whole picture as tiles plus the end-of-frame marker (the wire format of the
    /// non-H.264 fallback).
    fn seal_still_frame(&mut self, frame: &CapturedFrame, seq: &mut u64, stop_flag: &AtomicBool) {
        self.pass_packets = 0;
        let tile = usize::from(TILE_SIZE);
        let corners = (0..frame.height)
            .step_by(tile)
            .flat_map(|y| (0..frame.width).step_by(tile).map(move |x| (x, y)));
        for corner in corners {
            if stop_flag.load(Ordering::Relaxed) {
                return;
            }
            self.seal_still_corner(frame, seq, corner);
        }
        self.seal_eof(seq);
    }

    fn seal_still_corner(&mut self, frame: &CapturedFrame, seq: &mut u64, (x, y): (u16, u16)) {
        let w = TILE_SIZE.min(frame.width - x);
        let h = TILE_SIZE.min(frame.height - y);
        self.seal_still_tile(frame, seq, (x, y, w, h));
    }

    /// Students show the tiles sent so far once this marker arrives.
    fn seal_eof(&mut self, seq: &mut u64) {
        let start = self.pkt_buf.len();
        if let Some(next) = seq.checked_add(1)
            && self.sealer.seal_eof_into(*seq, &mut self.pkt_buf).is_ok()
        {
            self.pkt_ranges.push(start..self.pkt_buf.len());
            *seq = next;
        }
    }

    /// Splits a tile into quarters until each part fits one datagram without loss.
    fn seal_still_tile(
        &mut self,
        frame: &CapturedFrame,
        seq: &mut u64,
        (x, y, w, h): (u16, u16, u16, u16),
    ) {
        let Some(next) = seq.checked_add(1) else { return };
        if !extract_tile_bgra(frame, x, y, w, h, &mut self.tile_buf) {
            return;
        }
        let start = self.pkt_buf.len();
        let lossless = self
            .sealer
            .try_seal_tile_lossless_into(*seq, x, y, w, h, &self.tile_buf, &mut self.pkt_buf);
        let sealed = match lossless {
            Ok(true) => true,
            Ok(false) if w > 32 || h > 32 || self.pass_packets + self.pkt_ranges.len() < MAX_LOSSLESS_PACKETS => {
                let (lw, th) = (w.div_ceil(2), h.div_ceil(2));
                for (py, ph) in [(y, th), (y + th, h - th)] {
                    for (px, pw) in [(x, lw), (x + lw, w - lw)] {
                        if pw > 0 && ph > 0 {
                            self.seal_still_tile(frame, seq, (px, py, pw, ph));
                        }
                    }
                }
                return;
            }
            Ok(false) => self
                .sealer
                .seal_tile_into(*seq, x, y, w, h, &self.tile_buf, &mut self.pkt_buf)
                .is_ok(),
            Err(_) => false,
        };
        if sealed {
            self.pkt_ranges.push(start..self.pkt_buf.len());
            *seq = next;
        }
    }
}

/// Persistent blocking-thread encoder state for teacher screen broadcast.
/// Keeps 4 pre-warmed `StreamSealer` workers + reusable buffers alive across frames so
/// multi-tile video frames encode in parallel across CPU cores with zero per-frame allocations.
struct BroadcastEncoderState {
    workers: Vec<TileWorker>,
    h264_factory: Option<VideoEncoderFactory>,
    h264_enc: Option<(u16, u16, BoxedVideoEncoder)>,
    h264_frame: EncodedVideoFrame,
    h264_frame_id: u16,
    h264_ticks_since_kf: u32,
    /// A delta frame was too large to send: ask for a keyframe on the next tick.
    h264_force_kf: bool,
    /// Students miss a frame: deltas are useless to them until a real keyframe was sent.
    h264_need_idr: bool,
    repair: Arc<RepairLink>,
    /// Loss the repair packets are sized for (per thousand), and since when.
    loss: (u32, Instant),
    last_request_kf: Option<Instant>,
    /// Ticks since the start of the broadcast.
    ticks: u32,
    /// Ticks since the picture last changed or a keyframe reset its quality.
    h264_still_ticks: u32,
    /// Packets that small changes may still take, see [`CALM_PACKETS_PER_SEC`].
    calm_credit: usize,
    /// The lossless pass has begun: a few changed tiles are sent lossless as well.
    sharp: bool,
    /// Next tile of the running lossless pass, counted row by row.
    pass_next: Option<usize>,
    /// Tiles changed since the last repeat, and ticks until they are sent once more: a student who
    /// lost one would otherwise show old text until the next lossless pass.
    resend: Vec<(u16, u16)>,
    resend_in: u32,
    /// Packets per second this tick is sent with, 0 = in one burst.
    send_rate: u32,
    target_fps: u32,
    max_w: u16,
    max_h: u16,
    seq: u64,
    frame_buf: CapturedFrame,
    prev_frame: Vec<u8>,
    /// [`CapturedFrame::stamp`] of `prev_frame`.
    prev_stamp: u64,
    prev_dims: (u16, u16),
    has_prev: bool,
    tile_prefer_jpeg: Vec<bool>,
    jobs: Vec<TileJob>,
    tick_idx: usize,
    /// When to capture, see [`CaptureWindow`]. `None`: at once.
    window: Option<CaptureWindow>,
    /// The last tick had a new picture, captured at `tick_at`.
    moving: bool,
    tick_at: Instant,
}

/// A tick captures as soon as the picture changes, but not before `opens` and at the latest at
/// `closes`. Looking only once per tick would show every change half a tick later on average.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct CaptureWindow {
    opens: Instant,
    closes: Instant,
}

/// Pause between two looks at an unchanged screen.
const CAPTURE_POLL: Duration = Duration::from_millis(4);

impl CaptureWindow {
    /// A new picture follows the one before it after a full `tick` at the earliest. It may take
    /// another one, which locks a moving picture onto the rhythm of the screen. After a tick
    /// without a change the next change is taken at once.
    fn after(tick_at: Instant, tick: Duration, moving: bool) -> Self {
        if moving {
            Self { opens: tick_at + tick, closes: tick_at + tick * 2 }
        } else {
            Self { opens: tick_at, closes: tick_at + tick }
        }
    }
}

impl BroadcastEncoderState {
    fn new(
        workers: Vec<TileWorker>,
        h264_factory: Option<VideoEncoderFactory>,
        target_fps: u32,
        (max_w, max_h): (u16, u16),
    ) -> Self {
        Self {
            workers,
            h264_factory,
            h264_enc: None,
            h264_frame: EncodedVideoFrame::default(),
            h264_frame_id: 1,
            h264_ticks_since_kf: u32::MAX,
            h264_force_kf: false,
            h264_need_idr: false,
            repair: Arc::default(),
            loss: (0, Instant::now()),
            last_request_kf: None,
            ticks: 0,
            h264_still_ticks: 0,
            calm_credit: CALM_BURST,
            sharp: false,
            pass_next: None,
            resend: Vec::new(),
            resend_in: 0,
            send_rate: 0,
            target_fps,
            max_w,
            max_h,
            seq: 1,
            frame_buf: CapturedFrame::default(),
            prev_frame: Vec::new(),
            prev_stamp: 0,
            prev_dims: (0, 0),
            has_prev: false,
            tile_prefer_jpeg: Vec::new(),
            jobs: Vec::with_capacity(512),
            tick_idx: 0,
            window: None,
            moving: false,
            tick_at: Instant::now(),
        }
    }

    fn set_target_fps(&mut self, fps: u32) {
        let fps = normalize_broadcast_fps(fps);
        if self.target_fps != fps {
            self.target_fps = fps;
            // Rebuild H.264 encoder on the next frame with the new rate/GOP settings.
            self.h264_enc = None;
            self.h264_ticks_since_kf = u32::MAX;
        }
    }

    fn keyframe_ticks(&self) -> u32 {
        if self.repair.all.load(Ordering::Acquire) && self.ticks > self.target_fps * JOIN_SECS {
            self.target_fps * KEYFRAME_INTERVAL_SECS
        } else {
            self.target_fps
        }
    }

    /// Whether to answer the students' request for a keyframe now. A sharp picture waits with it: its
    /// lossless tiles reach every student, and a keyframe would only blur the text again.
    fn take_keyframe_request(&mut self) -> bool {
        let due = !self.sharp
            && self.last_request_kf.is_none_or(|at| at.elapsed() >= KEYFRAME_REQUEST_INTERVAL)
            && self.repair.wants_keyframe.swap(false, Ordering::AcqRel);
        if due {
            self.last_request_kf = Some(Instant::now());
        }
        due
    }

    /// The loss to size repair packets for. It rises at once and falls after [`LOSS_MEMORY`].
    fn current_loss(&mut self) -> u32 {
        let reported = self.repair.worst_loss.load(Ordering::Acquire);
        if reported > self.loss.0 || self.loss.1.elapsed() >= LOSS_MEMORY {
            self.repair.worst_loss.store(0, Ordering::Release);
            self.loss = (reported, Instant::now());
        }
        self.loss.0
    }

    /// Whether the captured picture is the one in `prev_frame`.
    fn is_unchanged(&mut self) -> bool {
        let stamp = self.frame_buf.stamp;
        let same = self.has_prev
            && ((stamp != 0 && stamp == self.prev_stamp) || self.frame_buf.bgra == self.prev_frame);
        if same {
            self.prev_stamp = stamp;
        }
        same
    }

    fn remember_frame(&mut self, unchanged: bool) {
        if !unchanged {
            // Not swapped: `frame_buf` has to keep the picture its stamp stands for, because
            // `CapturedFrame::set` and a frozen broadcast reuse it without copying again.
            self.prev_frame.copy_from_slice(&self.frame_buf.bgra);
            self.prev_stamp = self.frame_buf.stamp;
        }
        self.has_prev = true;
    }

    /// Seals the changed tiles if the picture is calm. Sequence numbers of tiles that are dropped
    /// again stay used up, so no nonce is ever repeated.
    fn seal_calm_changes(&mut self) -> bool {
        let Some(worker) = self.workers.first_mut() else { return false };
        let frame = &self.frame_buf;
        let Some(tiles) = calm_changes(&self.prev_frame, &frame.bgra, frame.width, frame.height) else {
            return false;
        };
        for &tile in &tiles {
            worker.seal_still_corner(frame, &mut self.seq, tile);
            if worker.pkt_ranges.len() > self.calm_credit {
                self.calm_credit = 0;
                worker.pkt_buf.clear();
                worker.pkt_ranges.clear();
                return false;
            }
        }
        self.calm_credit -= worker.pkt_ranges.len();
        if self.sharp {
            if self.resend.is_empty() {
                self.resend_in = self.target_fps / 4;
            }
            for tile in tiles {
                if !self.resend.contains(&tile) {
                    self.resend.push(tile);
                }
            }
        }
        true
    }

    /// Ends a tick of a sharp picture: due repeats, the marker that shows the new tiles and the next
    /// part of a lossless pass.
    fn finish_sharp_tick(&mut self) {
        let Some(worker) = self.workers.first_mut() else { return };
        if !self.resend.is_empty() {
            self.resend_in = self.resend_in.saturating_sub(1);
            if self.resend_in == 0 {
                for tile in self.resend.drain(..) {
                    worker.seal_still_corner(&self.frame_buf, &mut self.seq, tile);
                }
            }
        }
        if !worker.pkt_ranges.is_empty() {
            worker.seal_eof(&mut self.seq);
        }
        let Some(first) = self.pass_next else { return };
        let tile = usize::from(TILE_SIZE);
        let cols = usize::from(self.frame_buf.width).div_ceil(tile);
        let total = cols * usize::from(self.frame_buf.height).div_ceil(tile);
        let before = worker.pkt_ranges.len();
        let budget = (PASS_PACKETS_PER_SEC / self.target_fps) as usize;
        let mut next = first;
        while next < total && worker.pkt_ranges.len() - before < budget {
            let corner = ((next % cols * tile) as u16, (next / cols * tile) as u16);
            worker.seal_still_corner(&self.frame_buf, &mut self.seq, corner);
            next += 1;
        }
        worker.pass_packets += worker.pkt_ranges.len() - before;
        self.pass_next = (next < total).then_some(next);
        if self.pass_next.is_none() {
            worker.seal_eof(&mut self.seq);
        }
    }

    fn encode_next_frame(
        &mut self,
        capturer: &FrameCapturer,
        stop_flag: &AtomicBool,
        refresh_flag: &AtomicBool,
    ) {
        for w in &mut self.workers {
            w.pkt_buf.clear();
            w.pkt_ranges.clear();
        }
        self.jobs.clear();
        self.send_rate = 0;
        let window = self.window.take();
        if let Some(w) = window {
            // Sources without stamps are too expensive to look at more than once per tick.
            let stamped = !self.has_prev || self.prev_stamp != 0;
            let from = if stamped { w.opens } else { w.closes };
            std::thread::sleep(from.saturating_duration_since(Instant::now()));
        }
        loop {
            if !capturer(Some(&mut self.frame_buf)) {
                self.moving = false;
                // Without a picture the window still sets the pace.
                if let Some(w) = window {
                    std::thread::sleep(w.closes.saturating_duration_since(Instant::now()));
                }
                self.tick_at = Instant::now();
                return;
            }
            let stamp = self.frame_buf.stamp;
            self.moving = stamp != 0 && stamp != self.prev_stamp;
            let left = window.map(|w| w.closes.saturating_duration_since(Instant::now()));
            let Some(left) = left.filter(|l| !l.is_zero()) else { break };
            if stamp == 0
                || self.moving
                || refresh_flag.load(Ordering::Acquire)
                || stop_flag.load(Ordering::Relaxed)
            {
                break;
            }
            std::thread::sleep(left.min(CAPTURE_POLL));
        }
        self.tick_at = Instant::now();
        self.ticks = self.ticks.saturating_add(1);
        let fw = self.frame_buf.width as usize;
        let fh = self.frame_buf.height as usize;
        let Some(frame_len) = fw.checked_mul(fh).and_then(|n| n.checked_mul(4)) else {
            return;
        };
        if self.frame_buf.bgra.len() != frame_len {
            return;
        }
        let w = self.frame_buf.width.min(self.max_w);
        let h = self.frame_buf.height.min(self.max_h);
        if w == 0 || h == 0 {
            return;
        }
        let force_full = refresh_flag.swap(false, Ordering::AcqRel);

        // Preferred path: Media Foundation H.264 Low-Latency stream (single-MTU chunks, 0 tearing).
        if let Some(factory) = &self.h264_factory
            && w == self.frame_buf.width
            && h == self.frame_buf.height
            && (w & 1) == 0
            && (h & 1) == 0
        {
            let dims_changed = self.prev_dims != (w, h) || self.prev_frame.len() != frame_len;
            if dims_changed {
                self.prev_dims = (w, h);
                self.prev_frame.resize(frame_len, 0);
                self.has_prev = false;
                self.h264_enc = None;
            }
            if self.h264_enc.is_none()
                && let Some(enc) = factory(w, h, self.target_fps)
            {
                self.h264_enc = Some((w, h, enc));
                self.h264_ticks_since_kf = u32::MAX;
            }
            let unchanged = self.is_unchanged();
            let asked = self.take_keyframe_request();
            let forced = force_full || asked || !self.has_prev || self.h264_force_kf;
            let keyframe_ticks = self.keyframe_ticks();
            let loss = self.current_loss();
            let refill = (CALM_PACKETS_PER_SEC / self.target_fps) as usize;
            self.calm_credit = (self.calm_credit + refill).min(CALM_BURST);
            // The tiles that changed, already sealed into the first worker.
            let calm = unchanged || (!forced && self.seal_calm_changes());
            if forced || !calm {
                self.sharp = false;
                self.pass_next = None;
                self.resend.clear();
            }
            if let Some((_, _, enc)) = self.h264_enc.as_mut() {
                let step = if forced {
                    H264Step::Keyframe
                } else {
                    next_h264_step(
                        (unchanged, calm),
                        self.h264_still_ticks,
                        (self.h264_ticks_since_kf, keyframe_ticks),
                        self.target_fps,
                    )
                };
                let force_kf = step == H264Step::Keyframe;
                self.h264_still_ticks = if calm && !force_kf {
                    self.h264_still_ticks.saturating_add(1)
                } else {
                    0
                };
                if step == H264Step::Lossless {
                    self.sharp = true;
                    self.pass_next = Some(0);
                    if let Some(worker) = self.workers.first_mut() {
                        worker.pass_packets = 0;
                    }
                }
                if self.sharp {
                    self.h264_ticks_since_kf = self.h264_ticks_since_kf.saturating_add(1);
                    self.finish_sharp_tick();
                    self.remember_frame(unchanged);
                    return;
                }
                if let Some(worker) = self.workers.first_mut() {
                    worker.pkt_buf.clear();
                    worker.pkt_ranges.clear();
                }
                if step == H264Step::Skip {
                    self.h264_ticks_since_kf = self.h264_ticks_since_kf.saturating_add(1);
                    return;
                }
                if enc(&self.frame_buf.bgra, force_kf, &mut self.h264_frame)
                    && !self.h264_frame.annex_b.is_empty()
                {
                    let max_chunk = elab_stream::MAX_SINGLE_MTU_PAYLOAD;
                    let total_chunks = self.h264_frame.annex_b.len().div_ceil(max_chunk);
                    self.h264_force_kf = false;
                    if self.h264_need_idr
                        && total_chunks <= usize::from(elab_stream::MAX_H264_CHUNKS_PER_FRAME)
                    {
                        // Hardware encoders answer a tick late, so `force_kf` proves nothing here.
                        if !self.h264_frame.is_keyframe && !has_idr(&self.h264_frame.annex_b) {
                            self.remember_frame(unchanged);
                            self.h264_ticks_since_kf = self.h264_ticks_since_kf.saturating_add(1);
                            return;
                        }
                        self.h264_need_idr = false;
                    }
                    if total_chunks > 0
                        && total_chunks <= usize::from(elab_stream::MAX_H264_CHUNKS_PER_FRAME)
                        && let Some(worker) = self.workers.first_mut()
                    {
                        if total_chunks > UNPACED_PACKETS {
                            self.send_rate = FRAME_PACKETS_PER_SEC;
                        }
                        let frame_id = self.h264_frame_id;
                        self.h264_frame_id = self.h264_frame_id.wrapping_add(1);
                        // A late encoder answers `force_kf` with the next frame: a delta must not
                        // pass for a keyframe, students would decode it onto the wrong picture.
                        let is_kf = self.h264_frame.is_keyframe || has_idr(&self.h264_frame.annex_b);
                        let chunk_total_u16 = total_chunks as u16;
                        for (idx, chunk) in self.h264_frame.annex_b.chunks(max_chunk).enumerate() {
                            if stop_flag.load(Ordering::Relaxed) {
                                return;
                            }
                            let Some(next_seq) = self.seq.checked_add(1) else {
                                stop_flag.store(true, Ordering::Relaxed);
                                return;
                            };
                            let start = worker.pkt_buf.len();
                            if worker
                                .sealer
                                .seal_h264_chunk_into(
                                    self.seq,
                                    frame_id,
                                    idx as u16,
                                    chunk_total_u16,
                                    is_kf,
                                    chunk,
                                    &mut worker.pkt_buf,
                                )
                                .is_ok()
                            {
                                let end = worker.pkt_buf.len();
                                worker.pkt_ranges.push(start..end);
                                self.seq = next_seq;
                            }
                        }
                        if self.repair.any.load(Ordering::Acquire) {
                            let frame = &self.h264_frame.annex_b;
                            let count = repair_count(total_chunks, loss);
                            for (idx, symbol) in elab_stream::repair_symbols(frame, count).iter().enumerate() {
                                let Some(next_seq) = self.seq.checked_add(1) else { break };
                                let start = worker.pkt_buf.len();
                                let id = (frame_id, frame.len(), is_kf);
                                if worker
                                    .sealer
                                    .seal_h264_repair_into(self.seq, id, idx as u16, symbol, &mut worker.pkt_buf)
                                    .is_ok()
                                {
                                    worker.pkt_ranges.push(start..worker.pkt_buf.len());
                                    self.seq = next_seq;
                                }
                            }
                        }
                        self.remember_frame(unchanged);
                        self.h264_ticks_since_kf = if is_kf || force_kf {
                            0
                        } else {
                            self.h264_ticks_since_kf.saturating_add(1)
                        };
                        return;
                    } else if total_chunks > usize::from(elab_stream::MAX_H264_CHUNKS_PER_FRAME) {
                        // Students refuse larger frames. The unused id shows them the gap, so they
                        // wait for a keyframe instead of decoding deltas onto the wrong picture.
                        self.h264_frame_id = self.h264_frame_id.wrapping_add(1);
                        self.h264_need_idr = true;
                        self.remember_frame(unchanged);
                        if !self.h264_frame.is_keyframe && !has_idr(&self.h264_frame.annex_b) {
                            self.h264_force_kf = true;
                            return;
                        }
                        // Not even a keyframe fits: send the picture as tiles. A moving picture
                        // tries the next keyframe in half a second, a still one not at all.
                        self.h264_ticks_since_kf = keyframe_ticks - self.target_fps / 2;
                        if let Some(worker) = self.workers.first_mut() {
                            worker.seal_still_frame(&self.frame_buf, &mut self.seq, stop_flag);
                            self.send_rate = PASS_PACKETS_PER_SEC;
                        }
                        return;
                    }
                }
                // Never mix tile fallback packets into an active H.264 stream when the encoder
                // needs 1 warm-up frame; simply wait for the next tick.
                return;
            }
        }
        // Tiles are compared one by one below, so `prev_frame` may be a mix of two pictures.
        self.prev_stamp = 0;
        let cols = (w as usize).div_ceil(TILE_SIZE as usize);
        let rows = (h as usize).div_ceil(TILE_SIZE as usize);
        let total_tiles = cols * rows;
        if self.prev_dims != (self.frame_buf.width, self.frame_buf.height)
            || self.prev_frame.len() != frame_len
        {
            self.prev_dims = (self.frame_buf.width, self.frame_buf.height);
            self.prev_frame.resize(frame_len, 0);
            self.tile_prefer_jpeg.clear();
            self.tile_prefer_jpeg.resize(total_tiles, false);
            self.has_prev = false;
        } else {
            if self.tile_prefer_jpeg.len() != total_tiles {
                self.tile_prefer_jpeg.resize(total_tiles, false);
            }
            if force_full {
                self.has_prev = false;
            }
        }
        // Fast initial sweep (every 2 ticks for ~2s) so newly joined students converge quickly,
        // then calm rolling refresh (every 8 ticks).
        let fast_ticks = (self.target_fps as usize).saturating_mul(2);
        let refresh_stride = if self.tick_idx < fast_ticks { 2 } else { 8 };
        let refresh_row = if rows > 0 && self.tick_idx.is_multiple_of(refresh_stride) {
            Some((self.tick_idx / refresh_stride) % rows)
        } else {
            None
        };
        self.tick_idx = self.tick_idx.wrapping_add(1);

        let stride = fw * 4;
        for r in 0..rows {
            let ty = (r as u16) * TILE_SIZE;
            let th = TILE_SIZE.min(h - ty);
            let force_refresh = refresh_row == Some(r);
            for c in 0..cols {
                if stop_flag.load(Ordering::Relaxed) {
                    return;
                }
                let tx = (c as u16) * TILE_SIZE;
                let tw = TILE_SIZE.min(w - tx);
                let row_bytes = (tw as usize) * 4;
                let x_off = (tx as usize) * 4;

                if self.has_prev && !force_refresh {
                    let mut changed = false;
                    for row in 0..(th as usize) {
                        let off = (ty as usize + row) * stride + x_off;
                        if self.frame_buf.bgra[off..off + row_bytes]
                            != self.prev_frame[off..off + row_bytes]
                        {
                            changed = true;
                            break;
                        }
                    }
                    if !changed {
                        continue;
                    }
                }

                let Some(next_seq) = self.seq.checked_add(1) else {
                    stop_flag.store(true, Ordering::Relaxed);
                    return;
                };
                let idx = r * cols + c;
                // Re-probe zstd on rolling refresh rows so regions that switched back to text/UI
                // return to lossless zstd automatically.
                let prefer_jpeg = !force_refresh && self.tile_prefer_jpeg[idx];
                self.jobs.push(TileJob {
                    seq: self.seq,
                    idx,
                    tx,
                    ty,
                    tw,
                    th,
                    prefer_jpeg,
                });
                self.seq = next_seq;
                for row in 0..(th as usize) {
                    let off = (ty as usize + row) * stride + x_off;
                    self.prev_frame[off..off + row_bytes]
                        .copy_from_slice(&self.frame_buf.bgra[off..off + row_bytes]);
                }
            }
        }
        self.has_prev = true;

        if self.jobs.is_empty() {
            return;
        }
        let frame = &self.frame_buf;
        let jobs = &self.jobs;
        if jobs.len() >= 32 && self.workers.len() > 1 {
            let n = self.workers.len().min(jobs.len());
            let chunk_sz = jobs.len().div_ceil(n);
            std::thread::scope(|s| {
                for (worker, slice) in self.workers.iter_mut().zip(jobs.chunks(chunk_sz)) {
                    s.spawn(move || {
                        worker.run_batch(frame, slice, stop_flag);
                    });
                }
            });
        } else if let Some(worker) = self.workers.first_mut() {
            worker.run_batch(frame, jobs, stop_flag);
        }

        for worker in &self.workers {
            for &(idx, used_jpeg) in &worker.jpeg_results {
                if let Some(slot) = self.tile_prefer_jpeg.get_mut(idx) {
                    *slot = used_jpeg;
                }
            }
        }
        // Append an authenticated `EndOfFrame` marker after the last tile of this frame so
        // student viewers commit the full frame atomically (zero mid-frame tearing).
        if let Some(next_seq) = self.seq.checked_add(1)
            && let Some(last_worker) = self.workers.last_mut()
        {
            let start = last_worker.pkt_buf.len();
            if last_worker.sealer.seal_eof_into(self.seq, &mut last_worker.pkt_buf).is_ok() {
                let end = last_worker.pkt_buf.len();
                last_worker.pkt_ranges.push(start..end);
                self.seq = next_seq;
            }
        }
    }
}

async fn send_dgram_fast(sock: &UdpSocket, pkt: &[u8], dst: SocketAddrV4) -> bool {
    match sock.try_send_to(pkt, std::net::SocketAddr::V4(dst)) {
        Ok(_) => true,
        Err(ref e) if e.kind() == std::io::ErrorKind::WouldBlock => sock.send_to(pkt, dst).await.is_ok(),
        Err(_) => false,
    }
}

/// Spawns the live `7445/udp` (TTL=1) encrypted broadcaster.
/// Static screen regions send 0 bytes; prefers H.264 Low-Latency stream with 64x64 hybrid
/// zstd/JPEG tile fallback sealed with AES-256-GCM at the configured FPS (30 or 60).
/// `signer` proves to students that packets come from here and not from a classmate.
pub fn start_broadcast_sender(
    msg: ShowStartMsg,
    signer: BatchSigner,
    capturer: FrameCapturer,
    h264_factory: Option<VideoEncoderFactory>,
    initial_peers: Vec<Ipv4Addr>,
    options: BroadcastOptions,
) -> BroadcastSender {
    let stop = Arc::new(AtomicBool::new(false));
    let stop_flag = stop.clone();
    let force_full_refresh = Arc::new(AtomicBool::new(false));
    let refresh_flag = force_full_refresh.clone();
    let unicast_peers = Arc::new(std::sync::Mutex::new(initial_peers));
    let peers_ref = unicast_peers.clone();
    let mode = Arc::new(AtomicU8::new(options.mode.as_u8()));
    let mode_ref = mode.clone();
    let target_fps = normalize_broadcast_fps(options.fps);
    let fps = Arc::new(AtomicU32::new(target_fps));
    let fps_ref = fps.clone();
    let repair = Arc::new(RepairLink::default());
    let repair_ref = repair.clone();

    let task = tokio::spawn(async move {
        let Ok(mcast) = msg.multicast_group.parse::<Ipv4Addr>() else {
            return;
        };
        let Some((key, session_tag)) = derive_stream_crypto(&msg.session_id, &msg.session_key_b64) else {
            return;
        };
        let worker_count = std::thread::available_parallelism()
            .map(|n| n.get().clamp(1, 4))
            .unwrap_or(2);
        let mut workers = Vec::with_capacity(worker_count);
        for _ in 0..worker_count {
            let Ok(w) = TileWorker::new(&key, session_tag) else {
                return;
            };
            workers.push(w);
        }
        let Ok(sock) = UdpSocket::bind(SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0)).await else {
            return;
        };
        let _ = sock.set_multicast_ttl_v4(1);
        let mcast_dest = SocketAddrV4::new(mcast, msg.udp_port);

        let mut wire = Vec::with_capacity(
            12 + 8 + elab_stream::MAX_SINGLE_MTU_PAYLOAD + 16 + MAX_TRAILER_LEN,
        );
        let mut encoder =
            BroadcastEncoderState::new(workers, h264_factory, target_fps, (msg.width, msg.height));
        encoder.repair = repair_ref;
        let mut encoder = Some(encoder);
        let mut active_fps = target_fps;
        while !stop_flag.load(Ordering::Relaxed) {
            let desired_fps = normalize_broadcast_fps(fps_ref.load(Ordering::Acquire));
            if desired_fps != active_fps {
                active_fps = desired_fps;
                if let Some(enc) = encoder.as_mut() {
                    enc.set_target_fps(active_fps);
                }
            }
            let Some(mut enc) = encoder.take() else {
                break;
            };
            let tick = Duration::from_millis(if active_fps >= 60 { 16 } else { 33 });
            enc.window = Some(CaptureWindow::after(enc.tick_at, tick, enc.moving));
            let cap = capturer.clone();
            let sf = stop_flag.clone();
            let rf = refresh_flag.clone();
            let Ok(enc) = tokio::task::spawn_blocking(move || {
                enc.encode_next_frame(&cap, &sf, &rf);
                enc
            })
            .await
            else {
                break;
            };

            let peers_snap: Vec<Ipv4Addr> = peers_ref.lock().map(|g| g.clone()).unwrap_or_default();
            let use_unicast = match BroadcastMode::from_u8(mode_ref.load(Ordering::Acquire)) {
                BroadcastMode::Auto => {
                    !peers_snap.is_empty() && peers_snap.len() <= MAX_UNICAST_PEERS
                }
                BroadcastMode::Unicast => !peers_snap.is_empty(),
                BroadcastMode::Multicast => false,
            };
            let mut sent = 0usize;
            let send_start = Instant::now();
            let packets: Vec<&[u8]> = enc
                .workers
                .iter()
                .flat_map(|w| w.pkt_ranges.iter().map(|r| &w.pkt_buf[r.clone()]))
                .collect();
            for batch in packets.chunks(MAX_BATCH) {
                for (sealed, trailer) in batch.iter().zip(signer.sign_batch(batch)) {
                    if stop_flag.load(Ordering::Relaxed) {
                        return;
                    }
                    wire.clear();
                    wire.extend_from_slice(sealed);
                    wire.extend_from_slice(&trailer);
                    let pkt = wire.as_slice();
                    let sent_ok = if use_unicast {
                        let mut any_ok = false;
                        for &ip in &peers_snap {
                            if send_dgram_fast(&sock, pkt, SocketAddrV4::new(ip, msg.udp_port)).await {
                                any_ok = true;
                            }
                        }
                        any_ok
                    } else {
                        send_dgram_fast(&sock, pkt, mcast_dest).await
                    };
                    if sent_ok {
                        sent += 1;
                        if let Some(due) = paced_wait(enc.send_rate, sent) {
                            // Tokio's timers are far too coarse on Windows (~16 ms).
                            let wait = due.saturating_sub(send_start.elapsed());
                            let _ = tokio::task::spawn_blocking(move || std::thread::sleep(wait)).await;
                        } else if sent.is_multiple_of(32) {
                            tokio::task::yield_now().await;
                        }
                    }
                }
            }
            encoder = Some(enc);
        }
    });

    BroadcastSender {
        stop,
        force_full_refresh,
        unicast_peers,
        mode,
        fps,
        repair,
        task,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use elab_stream::{StreamEvent, StreamOpener};

    #[test]
    fn ca_hex_multicast_group_is_deterministic_and_in_admin_scope() {
        let hex_ca = "ab12".repeat(16);
        let ip = multicast_group_for_ca(&hex_ca);
        assert_eq!(ip.octets()[0], 239);
        assert_eq!(ip.octets()[1], 255);
        assert_eq!(ip.octets()[2], 0xab);
        assert_eq!(ip.octets()[3], 0x12);
    }

    #[test]
    fn frozen_capturer_repeats_its_frame_until_a_new_one_is_requested() {
        // Each capture is a 1x1 picture whose value is the capture's number.
        let count = Arc::new(AtomicU8::new(0));
        let n = count.clone();
        let unused = Arc::new(AtomicU8::new(0));
        let u = unused.clone();
        let source: FrameCapturer = Arc::new(move |out: Option<&mut CapturedFrame>| {
            let v = n.fetch_add(1, Ordering::Relaxed) + 1;
            match out {
                Some(out) => *out = CapturedFrame { width: 1, height: 1, bgra: vec![v; 4], stamp: 0 },
                None => _ = u.fetch_add(1, Ordering::Relaxed),
            }
            true
        });
        let menu = Arc::new(AtomicBool::new(false));
        let m = menu.clone();
        let freeze = Arc::new(BroadcastFreeze::default());
        let cap = freezable_capturer(
            source,
            freeze.clone(),
            Some(Arc::new(move || m.load(Ordering::Relaxed))),
        );
        let mut out = CapturedFrame::default();
        let mut next = || {
            assert!(cap(Some(&mut out)));
            out.bgra[0]
        };

        assert_eq!((next(), next()), (1, 2));
        // The tray menu is never captured, and a freeze picked from it waits until it is gone.
        menu.store(true, Ordering::Relaxed);
        assert_eq!(next(), 2);
        freeze.freeze();
        assert_eq!(next(), 2);
        assert!(freeze.is_pending());
        menu.store(false, Ordering::Relaxed);
        assert_eq!((next(), next(), next()), (5, 5, 5));
        assert!(!freeze.is_pending());
        // "Yeni donuk kare" takes the current picture, not one queued since the freeze.
        freeze.freeze();
        assert_eq!((next(), next()), (8, 8));
        // While frozen the source is only kept up to date: ticks 6, 7 and 9 made no picture.
        assert_eq!(unused.load(Ordering::Relaxed), 3);
        freeze.resume();
        assert_eq!((next(), next()), (10, 11));
    }

    #[test]
    fn frozen_picture_survives_a_lost_source() {
        let alive = Arc::new(AtomicBool::new(true));
        let a = alive.clone();
        let source: FrameCapturer = Arc::new(move |out: Option<&mut CapturedFrame>| {
            if let Some(out) = out {
                *out = CapturedFrame { width: 1, height: 1, bgra: vec![7; 4], stamp: 0 };
            }
            a.load(Ordering::Relaxed)
        });
        let freeze = Arc::new(BroadcastFreeze::default());
        let cap = freezable_capturer(source, freeze.clone(), None);
        let mut out = CapturedFrame::default();
        assert!(cap(Some(&mut out)));
        freeze.freeze();
        assert!(cap(Some(&mut out)));
        alive.store(false, Ordering::Relaxed);
        freeze.freeze();
        assert!(cap(Some(&mut out)));
        assert_eq!(out.bgra, vec![7; 4]);
        assert!(freeze.is_pending());
        freeze.resume();
        assert!(!cap(Some(&mut out)));
    }

    #[test]
    fn stamped_picture_is_copied_once() {
        let mut f = CapturedFrame::default();
        f.set(1, 1, 5, &[1; 4]);
        f.set(1, 1, 5, &[2; 4]);
        assert_eq!(f.bgra, [1; 4]);
        f.set(1, 1, 6, &[3; 4]);
        assert_eq!(f.bgra, [3; 4]);
        // Without a stamp nothing is assumed.
        f.set(1, 1, 0, &[4; 4]);
        f.set(1, 1, 0, &[5; 4]);
        assert_eq!(f.bgra, [5; 4]);
        assert_ne!(next_frame_stamp(), next_frame_stamp());
    }

    #[test]
    fn every_new_picture_is_encoded_and_a_still_one_stops() {
        let (key, tag) = derive_stream_crypto("sess-1", &crate::rest::new_show_session_key_b64()).unwrap();
        let shown = Arc::new(std::sync::Mutex::new((1u64, 1u8)));
        let s = shown.clone();
        let source: FrameCapturer = Arc::new(move |out: Option<&mut CapturedFrame>| {
            let (stamp, v) = *s.lock().unwrap();
            if let Some(out) = out {
                out.set(64, 64, stamp, &[v; 64 * 64 * 4]);
            }
            true
        });
        // The "video" of a picture is the value of its first pixel.
        let factory: VideoEncoderFactory = Arc::new(|_, _, _| {
            Some(Box::new(|bgra: &[u8], kf: bool, out: &mut EncodedVideoFrame| {
                *out = EncodedVideoFrame { is_keyframe: kf, annex_b: vec![bgra[0]] };
                true
            }))
        });
        let worker = TileWorker::new(&key, tag).unwrap();
        let mut enc = BroadcastEncoderState::new(vec![worker], Some(factory), 30, (64, 64));
        let (stop, refresh) = (AtomicBool::new(false), AtomicBool::new(false));
        let mut tick = || {
            enc.h264_frame.annex_b.clear();
            enc.encode_next_frame(&source, &stop, &refresh);
            enc.h264_frame.annex_b.first().copied()
        };

        assert_eq!(tick(), Some(1));
        let sharpening = (0..29).filter(|_| tick().is_some()).count();
        assert_eq!(sharpening, 9);
        assert_eq!(tick(), None);
        *shown.lock().unwrap() = (2, 9);
        assert_eq!(tick(), Some(9));
        // A source without stamps is still compared pixel by pixel.
        *shown.lock().unwrap() = (0, 9);
        for _ in 0..19 {
            tick();
        }
        assert_eq!(tick(), None);
        *shown.lock().unwrap() = (0, 4);
        assert_eq!(tick(), Some(4));
    }

    #[test]
    fn unchanged_picture_is_sharpened_and_then_sent_lossless() {
        let fps = 30;
        // Keyframe just sent, picture never changes again.
        let steps: Vec<_> = (0..fps * 13).map(|t| next_h264_step((true, true), t, (t, fps), fps)).collect();
        assert!(steps[..9].iter().all(|s| *s == H264Step::Delta));
        let lossless: Vec<_> =
            (0..steps.len()).filter(|&i| steps[i] == H264Step::Lossless).collect();
        assert_eq!(lossless, [9, 60, 360]);
        assert!(!steps.contains(&H264Step::Keyframe));
        // Moving pictures get their keyframe on time.
        assert_eq!(next_h264_step((false, false), 0, (fps * 4 - 1, fps * 4), fps), H264Step::Delta);
        assert_eq!(next_h264_step((false, false), 0, (fps * 4, fps * 4), fps), H264Step::Keyframe);
    }

    #[test]
    fn still_picture_is_never_replaced_by_an_older_one() {
        let (key, tag) = derive_stream_crypto("sess-1", &crate::rest::new_show_session_key_b64()).unwrap();
        // The freeze switch hands buffers back and forth, so both ways are checked.
        for freeze in [None, Some(Arc::new(BroadcastFreeze::default()))] {
            let shown = Arc::new(AtomicU8::new(1));
            let s = shown.clone();
            let mut source: FrameCapturer = Arc::new(move |out: Option<&mut CapturedFrame>| {
                let v = s.load(Ordering::Relaxed);
                if let Some(out) = out {
                    out.set(64, 64, u64::from(v), &[v; 64 * 64 * 4]);
                }
                true
            });
            if let Some(f) = &freeze {
                source = freezable_capturer(source, f.clone(), None);
            }
            let factory: VideoEncoderFactory = Arc::new(|_, _, _| {
                Some(Box::new(|bgra: &[u8], kf: bool, out: &mut EncodedVideoFrame| {
                    *out = EncodedVideoFrame { is_keyframe: kf, annex_b: vec![bgra[0]] };
                    true
                }))
            });
            let worker = TileWorker::new(&key, tag).unwrap();
            let mut enc = BroadcastEncoderState::new(vec![worker], Some(factory), 30, (64, 64));
            let (stop, refresh) = (AtomicBool::new(false), AtomicBool::new(false));
            // Every picture sent in `ticks` ticks, as video or as lossless tiles.
            let mut sent = |ticks: usize| {
                let mut seen = Vec::new();
                for _ in 0..ticks {
                    enc.h264_frame.annex_b.clear();
                    enc.encode_next_frame(&source, &stop, &refresh);
                    seen.extend(enc.h264_frame.annex_b.first());
                    if enc.h264_frame.annex_b.is_empty() && !enc.workers[0].pkt_ranges.is_empty() {
                        seen.push(enc.frame_buf.bgra[0]);
                    }
                }
                seen
            };
            assert_eq!(sent(1), [1]);
            shown.store(2, Ordering::Relaxed);
            assert_eq!(sent(1), [2]);
            // 9 sharpening frames and the lossless passes after 0.3 and two seconds.
            assert_eq!(sent(70), [2; 11]);
            // A student who joins now gets the same picture.
            refresh.store(true, Ordering::Relaxed);
            assert_eq!(sent(40), [2; 11]);
            if let Some(f) = &freeze {
                shown.store(3, Ordering::Relaxed);
                f.freeze();
                assert_eq!(sent(1), [3]);
                shown.store(4, Ordering::Relaxed);
                assert_eq!(sent(40), [3; 10]);
            }
        }
    }

    #[test]
    fn oversized_frame_leaves_a_gap_that_only_a_real_keyframe_closes() {
        const BIG: usize =
            elab_stream::MAX_SINGLE_MTU_PAYLOAD * elab_stream::MAX_H264_CHUNKS_PER_FRAME as usize + 1;
        let (key, tag) = derive_stream_crypto("sess-1", &crate::rest::new_show_session_key_b64()).unwrap();
        // A new picture on every capture.
        let source: FrameCapturer = Arc::new(|out: Option<&mut CapturedFrame>| {
            if let Some(out) = out {
                let stamp = next_frame_stamp();
                out.set(64, 64, stamp, &[stamp as u8; 64 * 64 * 4]);
            }
            true
        });
        // What the encoder returns next, and whether the last call asked for a keyframe.
        let reply = Arc::new(std::sync::Mutex::new((true, 1usize)));
        let asked = Arc::new(AtomicBool::new(false));
        let (r, a) = (reply.clone(), asked.clone());
        let factory: VideoEncoderFactory = Arc::new(move |_, _, _| {
            let (r, a) = (r.clone(), a.clone());
            Some(Box::new(move |_: &[u8], kf: bool, out: &mut EncodedVideoFrame| {
                a.store(kf, Ordering::Relaxed);
                let (is_keyframe, len) = *r.lock().unwrap();
                *out = EncodedVideoFrame { is_keyframe, annex_b: vec![9; len] };
                true
            }))
        });
        let worker = TileWorker::new(&key, tag).unwrap();
        let mut enc = BroadcastEncoderState::new(vec![worker], Some(factory), 30, (64, 64));
        let (stop, refresh) = (AtomicBool::new(false), AtomicBool::new(false));
        let mut opener = StreamOpener::new(&key, tag).unwrap();
        // One tick: (keyframe requested, ids of the sent H.264 chunks, sent tiles).
        let mut tick = |is_keyframe: bool, len: usize| {
            *reply.lock().unwrap() = (is_keyframe, len);
            enc.encode_next_frame(&source, &stop, &refresh);
            let (mut ids, mut tiles) = (Vec::new(), 0);
            for range in &enc.workers[0].pkt_ranges {
                match opener.open_packet_event(&enc.workers[0].pkt_buf[range.clone()], 64, 64).unwrap() {
                    StreamEvent::H264Chunk { frame_id, .. } => ids.push(frame_id),
                    StreamEvent::Tile(_) => tiles += 1,
                    StreamEvent::EndOfFrame { .. } => {}
                    StreamEvent::H264Repair { .. } => panic!("nobody uses repair packets"),
                }
            }
            (asked.load(Ordering::Relaxed), ids, tiles)
        };
        assert_eq!(tick(true, 1), (true, vec![1], 0));
        assert_eq!(tick(false, 1), (false, vec![2], 0));
        // Too large: nothing is sent, but its id is used up.
        assert_eq!(tick(false, BIG), (false, vec![], 0));
        // Hardware answers the request one tick late; that delta must not reach anybody.
        assert_eq!(tick(false, 1), (true, vec![], 0));
        assert_eq!(tick(true, 1), (false, vec![4], 0));
        assert_eq!(tick(false, 1), (false, vec![5], 0));

        // A keyframe that does not fit is replaced by tiles and tried again half a second later.
        assert_eq!(tick(true, BIG), (false, vec![], 1));
        for _ in 0..15 {
            assert_eq!(tick(false, 1), (false, vec![], 0));
        }
        assert_eq!(tick(true, 1), (true, vec![7], 0));
    }

    #[test]
    fn small_changes_stay_lossless_and_wait_for_no_keyframe() {
        const SIDE: u16 = 1024;
        let side = usize::from(SIDE);
        let (key, tag) = derive_stream_crypto("sess-1", &crate::rest::new_show_session_key_b64()).unwrap();
        let shown = Arc::new(std::sync::Mutex::new((1u64, vec![9u8; side * side * 4])));
        let s = shown.clone();
        let source: FrameCapturer = Arc::new(move |out: Option<&mut CapturedFrame>| {
            let g = s.lock().unwrap();
            if let Some(out) = out {
                out.set(SIDE, SIDE, g.0, &g.1);
            }
            true
        });
        let factory: VideoEncoderFactory = Arc::new(|_, _, _| {
            Some(Box::new(|_: &[u8], kf: bool, out: &mut EncodedVideoFrame| {
                *out = EncodedVideoFrame { is_keyframe: kf, annex_b: vec![1] };
                true
            }))
        });
        let worker = TileWorker::new(&key, tag).unwrap();
        let mut enc = BroadcastEncoderState::new(vec![worker], Some(factory), 30, (SIDE, SIDE));
        let (stop, refresh) = (AtomicBool::new(false), AtomicBool::new(false));
        let mut opener = StreamOpener::new(&key, tag).unwrap();
        let mut seen = vec![0u8; side * side * 4];
        // One tick: (video sent, tiles sent, student has the exact picture).
        let mut tick = || {
            enc.encode_next_frame(&source, &stop, &refresh);
            let (mut video, mut tiles) = (false, 0);
            for range in &enc.workers[0].pkt_ranges {
                match opener.open_packet_event(&enc.workers[0].pkt_buf[range.clone()], SIDE, SIDE).unwrap() {
                    StreamEvent::H264Chunk { .. } | StreamEvent::H264Repair { .. } => video = true,
                    StreamEvent::Tile(t) => {
                        tiles += 1;
                        for (i, line) in t.bgra.chunks_exact(usize::from(t.w) * 4).enumerate() {
                            let at = ((usize::from(t.y) + i) * side + usize::from(t.x)) * 4;
                            seen[at..at + line.len()].copy_from_slice(line);
                        }
                    }
                    StreamEvent::EndOfFrame { .. } => {}
                }
            }
            (video, tiles, seen == shown.lock().unwrap().1)
        };
        // Fills `n` tiles of the first two rows.
        let paint = |n: usize, v: &mut dyn FnMut() -> u8| {
            let mut g = shown.lock().unwrap();
            g.0 += 1;
            for t in 0..n {
                let (x, y) = (t % 16 * 64, t / 16 * 64);
                for row in y..y + 64 {
                    g.1[(row * side + x) * 4..][..64 * 4].fill_with(&mut *v);
                }
            }
        };

        // A letter every 8 ticks: video until the first lossless pass, then tiles.
        let mut all = Vec::new();
        for i in 0..60u8 {
            if i % 8 == 1 {
                paint(1, &mut || i);
            }
            all.push(tick());
        }
        let first = all.iter().position(|t| t.1 > 0).unwrap();
        assert!((9..12).contains(&first), "{first}");
        // 256 tiles, spread over ticks that still send every new letter.
        assert!(all[first..].iter().all(|t| !t.0 && t.1 <= 140));
        assert!(all[first + 2..].iter().all(|t| t.2));

        // A changed tile is repeated once, a quarter of a second later.
        for _ in 0..40 {
            tick();
        }
        paint(1, &mut || 200);
        assert_eq!(tick(), (false, 1, true));
        let repeats: Vec<_> = (0..20).filter(|_| tick().1 == 1).collect();
        assert_eq!(repeats, [5]);

        // Too many tiles, or few that hardly compress, are video again.
        paint(9, &mut || 50);
        assert!(tick().0);
        for _ in 0..45 {
            tick();
        }
        assert!(tick().2);
        let mut state = 1u32;
        // A single one is fine, a small film of them is not.
        let film: Vec<_> = (0..90)
            .map(|_| {
                paint(4, &mut || {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    (state >> 24) as u8
                });
                tick()
            })
            .collect();
        assert!(film[0].1 > 0 && film[0].2);
        assert!(film[4..].iter().all(|t| t.0 && t.1 == 0));
    }

    #[test]
    fn capture_waits_for_a_change_but_keeps_the_pace() {
        let stamp = Arc::new(AtomicU64::new(1));
        let looks = Arc::new(AtomicU32::new(0));
        let (s, l) = (stamp.clone(), looks.clone());
        let source: FrameCapturer = Arc::new(move |out: Option<&mut CapturedFrame>| {
            l.fetch_add(1, Ordering::Relaxed);
            if let Some(out) = out {
                let stamp = s.load(Ordering::Relaxed);
                out.set(64, 64, stamp, &[stamp as u8; 64 * 64 * 4]);
            }
            true
        });
        let (key, tag) = derive_stream_crypto("sess-1", &crate::rest::new_show_session_key_b64()).unwrap();
        let worker = TileWorker::new(&key, tag).unwrap();
        let factory: VideoEncoderFactory = Arc::new(|_, _, _| Some(Box::new(|_, _, _| true)));
        let mut enc = BroadcastEncoderState::new(vec![worker], Some(factory), 30, (64, 64));
        let (stop, refresh) = (AtomicBool::new(false), AtomicBool::new(false));
        let tick = Duration::from_millis(60);
        // Waiting time of one tick and how often it looked at the screen.
        let run = |enc: &mut BroadcastEncoderState| {
            enc.window = Some(CaptureWindow::after(enc.tick_at, tick, enc.moving));
            let (from, before) = (enc.tick_at, looks.load(Ordering::Relaxed));
            enc.encode_next_frame(&source, &stop, &refresh);
            enc.remember_frame(false);
            (enc.tick_at - from, looks.load(Ordering::Relaxed) - before)
        };
        run(&mut enc);
        assert!(enc.moving);
        // No change: gives up after the second tick, and from then on after one.
        assert!(run(&mut enc).0 >= tick * 2);
        let (waited, seen) = run(&mut enc);
        assert!(waited >= tick && seen > 2);
        // A change is taken at once, the one after it only a full tick later.
        stamp.store(2, Ordering::Relaxed);
        assert_eq!(run(&mut enc).1, 1);
        stamp.store(3, Ordering::Relaxed);
        let (waited, seen) = run(&mut enc);
        assert!(waited >= tick && seen == 1);
        // A source without stamps is looked at once per tick.
        stamp.store(0, Ordering::Relaxed);
        run(&mut enc);
        for _ in 0..2 {
            let (waited, seen) = run(&mut enc);
            assert!(waited >= tick && waited < tick * 2 && seen == 1, "{waited:?} {seen}");
        }
    }

    #[test]
    fn keyframes_are_rare_only_while_every_student_can_ask_for_one() {
        const FPS: usize = 30;
        let (key, tag) = derive_stream_crypto("sess-1", &crate::rest::new_show_session_key_b64()).unwrap();
        // A new picture on every capture.
        let source: FrameCapturer = Arc::new(|out: Option<&mut CapturedFrame>| {
            if let Some(out) = out {
                let stamp = next_frame_stamp();
                out.set(64, 64, stamp, &[stamp as u8; 64 * 64 * 4]);
            }
            true
        });
        let factory: VideoEncoderFactory = Arc::new(|_, _, _| {
            Some(Box::new(|_: &[u8], kf: bool, out: &mut EncodedVideoFrame| {
                *out = EncodedVideoFrame { is_keyframe: kf, annex_b: vec![9; 30_000] };
                true
            }))
        });
        let mut enc =
            BroadcastEncoderState::new(vec![TileWorker::new(&key, tag).unwrap()], Some(factory), 30, (64, 64));
        let link = Arc::new(RepairLink::default());
        enc.repair = link.clone();
        let (stop, refresh) = (AtomicBool::new(false), AtomicBool::new(false));
        // Packets of each tick, and the ticks with a keyframe.
        let mut run = |ticks: usize| {
            let mut keyframes = Vec::new();
            for i in 0..ticks {
                enc.encode_next_frame(&source, &stop, &refresh);
                if enc.h264_frame.is_keyframe {
                    keyframes.push(i);
                }
            }
            (enc.workers[0].pkt_ranges.len(), keyframes)
        };
        // Old clients only: 25 chunks without repair packets and a keyframe every second.
        let (packets, keyframes) = run(FPS * 10);
        assert_eq!((packets, keyframes.len()), (25, 10), "{keyframes:?}");
        link.any.store(true, Ordering::Relaxed);
        assert_eq!(run(1).0, 27);
        link.all.store(true, Ordering::Relaxed);
        let (_, keyframes) = run(FPS * 12);
        assert_eq!(keyframes.len(), 3, "{keyframes:?}");

        // Only the first request is answered at once.
        let (_, due) = run(FPS);
        assert!(due.len() <= 1);
        link.wants_keyframe.store(true, Ordering::Relaxed);
        assert_eq!(run(3).1, [0]);
        link.wants_keyframe.store(true, Ordering::Relaxed);
        assert!(run(FPS).1.is_empty());
        // Loss makes the next frame safer, up to the limit.
        link.worst_loss.store(1000, Ordering::Relaxed);
        assert_eq!(run(1).0, 25 + 5);
        assert_eq!((repair_count(25, 0), repair_count(25, 10), repair_count(1, 0)), (2, 3, 1));
        assert_eq!(repair_count(512, 1000), 103);
    }

    #[test]
    fn large_send_is_spread_over_time() {
        assert_eq!(paced_wait(0, 3200), None);
        assert_eq!(paced_wait(FRAME_PACKETS_PER_SEC, 33), None);
        // The largest frame students accept must not hold up the next pictures for long.
        let largest = usize::from(elab_stream::MAX_H264_CHUNKS_PER_FRAME);
        let wait = paced_wait(FRAME_PACKETS_PER_SEC, largest).unwrap();
        assert!((55..65).contains(&wait.as_millis()), "{wait:?}");
        // 64 packets per 16 ms, which the students' helper queue keeps up with.
        assert_eq!(paced_wait(PASS_PACKETS_PER_SEC, 64), Some(Duration::from_millis(16)));
    }

    #[test]
    fn idr_is_found_by_its_nal_type() {
        assert!(has_idr(&[0, 0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x65, 9]));
        assert!(!has_idr(&[0, 0, 0, 1, 0x41, 0x65, 5, 5]));
        assert!(!has_idr(&[]));
    }

    #[test]
    fn still_frame_reaches_the_student_pixel_for_pixel() {
        let key_b64 = crate::rest::new_show_session_key_b64();
        let (key, tag) = derive_stream_crypto("sess-1", &key_b64).unwrap();
        let (w, h) = (150u16, 90u16);
        // Left half flat, right half incompressible noise that needs 16x16 parts.
        let mut state = 1u32;
        let mut bgra = Vec::new();
        for _ in 0..h {
            for x in 0..w {
                for _ in 0..4 {
                    state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                    bgra.push(if x < 75 { 40 } else { (state >> 24) as u8 });
                }
            }
        }
        let frame = CapturedFrame { width: w, height: h, bgra, stamp: 0 };
        let mut worker = TileWorker::new(&key, tag).unwrap();
        let mut seq = 1;
        worker.seal_still_frame(&frame, &mut seq, &AtomicBool::new(false));
        assert_eq!(seq as usize, worker.pkt_ranges.len() + 1);

        let mut opener = StreamOpener::new(&key, tag).unwrap();
        let mut seen = vec![0u8; frame.bgra.len()];
        let mut finished = false;
        for r in &worker.pkt_ranges {
            assert!(r.len() <= 12 + 8 + elab_stream::MAX_SINGLE_MTU_PAYLOAD + 16);
            match opener.open_packet_event(&worker.pkt_buf[r.clone()], w, h).unwrap() {
                StreamEvent::Tile(t) => {
                    let row = usize::from(t.w) * 4;
                    for (i, line) in t.bgra.chunks_exact(row).enumerate() {
                        let at = ((usize::from(t.y) + i) * usize::from(w) + usize::from(t.x)) * 4;
                        seen[at..at + row].copy_from_slice(line);
                    }
                }
                StreamEvent::EndOfFrame { .. } => finished = true,
                other => panic!("{other:?}"),
            }
        }
        assert!(finished);
        assert!(seen == frame.bgra);
    }

    #[test]
    fn broadcast_tile_roundtrip_matches_client_receiver_crypto() {
        let key_b64 = crate::rest::new_show_session_key_b64();
        let (key, tag) = derive_stream_crypto("sess-1", &key_b64).unwrap();
        let frame = CapturedFrame {
            width: 80,
            height: 70,
            bgra: vec![0x42; 80 * 70 * 4],
            stamp: 0,
        };
        let mut tile = Vec::new();
        assert!(extract_tile_bgra(&frame, 64, 64, 16, 6, &mut tile));
        let mut sealer = StreamSealer::new(&key, tag).unwrap();
        let mut opener = StreamOpener::new(&key, tag).unwrap();
        let mut sealed = Vec::new();
        sealer.seal_tile_into(8, 64, 64, 16, 6, &tile, &mut sealed).unwrap();
        let StreamEvent::Tile(dt) = opener.open_packet_event(&sealed, 80, 70).unwrap() else {
            panic!("karo bekleniyordu");
        };
        assert_eq!((dt.seq, dt.x, dt.y, dt.w, dt.h), (8, 64, 64, 16, 6));
        assert_eq!(dt.bgra, tile);
    }
}
