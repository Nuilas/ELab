// SPDX-License-Identifier: GPL-3.0-or-later
//! ELab binary framing protocol, message schemas (Phases 1a, 1b, 2, 3, 4),
//! and security validators (domain, path, hosts, CSV, links).

#![forbid(unsafe_code)]

pub mod messages;
pub mod remote;
pub mod validate;

/// Integer wire protocol version, independent of application SemVer (plan.md §8.1).
pub const PROTOCOL_VERSION: u16 = 1;

/// Default network ports (plan.md §2, §4).
pub const PORT_TLS_TCP: u16 = 7443;
pub const PORT_DISCOVER_UDP: u16 = 7444;
pub const PORT_STREAM_UDP: u16 = 7445;
pub const PORT_REST_LOCAL: u16 = 7080;

/// TLS 1.3 ALPN identifiers separating mTLS sessions from SPAKE2 enrollment (plan.md §5).
pub const ALPN_V1: &[u8] = b"elab-v1";
pub const ALPN_ENROLL: &[u8] = b"elab-enroll";

/// Hard frame size limits (plan.md §3).
pub const MAX_ENROLL_FRAME_BYTES: usize = 64 * 1024;
pub const MAX_SESSION_FRAME_BYTES: usize = 16 * 1024 * 1024;
pub const MAX_HEADER_BYTES: usize = 16 * 1024;
pub const BULK_CHUNK_BYTES: usize = 16 * 1024;
pub const MAX_FG_ICON_BYTES: usize = 8 * 1024;
pub const MAX_SITE_LIST_LEN: usize = 5000;
/// Upper bound for a list moved from the JSON header into the frame payload
/// (`messages::encode_list_header`): 5000 domains or 500 file entries fit comfortably.
pub const MAX_LIST_PAYLOAD_BYTES: usize = 4 * 1024 * 1024;

/// Binary frame type tag (1 byte).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum FrameKind {
    Enroll = 1,
    EnrollOk = 2,
    Hello = 3,
    Ping = 4,
    Cmd = 5,
    Result = 6,
    Thumb = 7,
    Chunk = 8,
    Session = 9,
    FgApp = 10,
    FreezeState = 11,
    RestrictEvent = 12,
    UpdateData = 13,
    ShowStart = 14,
    ShowStop = 15,
    ShowReport = 16,
    ShowData = 17,
    Input = 18,
    FxPut = 19,
    FxGet = 20,
    FxManifest = 21,
    FxData = 22,
    FxResult = 23,
    FxList = 24,
    FxListing = 25,
    FxOp = 26,
    /// Remote view/control start/stop (S→İ) and status (İ→S), `remote::RemoteCtlMsg`.
    RemoteCtl = 27,
    /// Remote screen tiles (İ→S, bulk), `remote::RemoteFrameHeader`.
    RemoteFrame = 28,
}

impl FrameKind {
    pub fn from_u8(v: u8) -> Option<Self> {
        match v {
            1 => Some(Self::Enroll),
            2 => Some(Self::EnrollOk),
            3 => Some(Self::Hello),
            4 => Some(Self::Ping),
            5 => Some(Self::Cmd),
            6 => Some(Self::Result),
            7 => Some(Self::Thumb),
            8 => Some(Self::Chunk),
            9 => Some(Self::Session),
            10 => Some(Self::FgApp),
            11 => Some(Self::FreezeState),
            12 => Some(Self::RestrictEvent),
            13 => Some(Self::UpdateData),
            14 => Some(Self::ShowStart),
            15 => Some(Self::ShowStop),
            16 => Some(Self::ShowReport),
            17 => Some(Self::ShowData),
            18 => Some(Self::Input),
            19 => Some(Self::FxPut),
            20 => Some(Self::FxGet),
            21 => Some(Self::FxManifest),
            22 => Some(Self::FxData),
            23 => Some(Self::FxResult),
            24 => Some(Self::FxList),
            25 => Some(Self::FxListing),
            26 => Some(Self::FxOp),
            27 => Some(Self::RemoteCtl),
            28 => Some(Self::RemoteFrame),
            _ => None,
        }
    }

    /// True if this frame kind is permitted on the unauthenticated `elab-enroll` ALPN.
    pub fn allowed_in_enroll(self) -> bool {
        matches!(self, Self::Enroll | Self::EnrollOk)
    }

    /// Control frames preempt bulk chunks in the priority write queue (plan.md §3).
    pub fn is_control(self) -> bool {
        !matches!(
            self,
            Self::Thumb | Self::Chunk | Self::UpdateData | Self::ShowData | Self::FxData | Self::RemoteFrame
        )
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub kind: FrameKind,
    pub header_json: String,
    pub payload: Vec<u8>,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum CodecError {
    #[error("truncated frame")]
    Truncated,
    #[error("frame too large: {len} > {max}")]
    FrameTooLarge { len: usize, max: usize },
    #[error("header too large: {len} > {max}")]
    HeaderTooLarge { len: usize, max: usize },
    #[error("unknown frame kind: {0}")]
    UnknownKind(u8),
    #[error("invalid UTF-8 in frame header")]
    InvalidHeaderUtf8,
    #[error("header length exceeds frame length")]
    HeaderExceedsFrame,
}

/// Encodes a frame as `4B BE body_len | 1B kind | 2B BE header_len | header_utf8 | payload`.
pub fn encode_frame(frame: &Frame, max_frame_bytes: usize) -> Result<Vec<u8>, CodecError> {
    let hdr = frame.header_json.as_bytes();
    if hdr.len() > MAX_HEADER_BYTES || hdr.len() > u16::MAX as usize {
        return Err(CodecError::HeaderTooLarge { len: hdr.len(), max: MAX_HEADER_BYTES });
    }
    let body_len = 1usize
        .checked_add(2)
        .and_then(|n| n.checked_add(hdr.len()))
        .and_then(|n| n.checked_add(frame.payload.len()))
        .ok_or(CodecError::FrameTooLarge { len: usize::MAX, max: max_frame_bytes })?;
    if body_len > max_frame_bytes {
        return Err(CodecError::FrameTooLarge { len: body_len, max: max_frame_bytes });
    }
    let mut out = Vec::with_capacity(4 + body_len);
    out.extend_from_slice(&(body_len as u32).to_be_bytes());
    out.push(frame.kind as u8);
    out.extend_from_slice(&(hdr.len() as u16).to_be_bytes());
    out.extend_from_slice(hdr);
    out.extend_from_slice(&frame.payload);
    Ok(out)
}

/// Decodes a single complete frame buffer with strict length and UTF-8 checks.
pub fn decode_frame(buf: &[u8], max_frame_bytes: usize) -> Result<Frame, CodecError> {
    if buf.len() < 4 {
        return Err(CodecError::Truncated);
    }
    let body_len = u32::from_be_bytes([buf[0], buf[1], buf[2], buf[3]]) as usize;
    if body_len > max_frame_bytes {
        return Err(CodecError::FrameTooLarge { len: body_len, max: max_frame_bytes });
    }
    if body_len < 3 || buf.len() < 4 + body_len {
        return Err(CodecError::Truncated);
    }
    let body = &buf[4..4 + body_len];
    let kind = FrameKind::from_u8(body[0]).ok_or(CodecError::UnknownKind(body[0]))?;
    let hdr_len = u16::from_be_bytes([body[1], body[2]]) as usize;
    if hdr_len > MAX_HEADER_BYTES {
        return Err(CodecError::HeaderTooLarge { len: hdr_len, max: MAX_HEADER_BYTES });
    }
    if 3 + hdr_len > body.len() {
        return Err(CodecError::HeaderExceedsFrame);
    }
    let header_json = std::str::from_utf8(&body[3..3 + hdr_len])
        .map_err(|_| CodecError::InvalidHeaderUtf8)?
        .to_owned();
    let payload = body[3 + hdr_len..].to_vec();
    Ok(Frame { kind, header_json, payload })
}

/// Strips ASCII control characters and truncates untrusted client display strings (plan.md §5.5).
pub fn sanitize_display_text(input: &str, max_chars: usize) -> String {
    input
        .chars()
        .filter(|c| {
            // Bidi overrides/isolates, zero-width and BOM characters can visually reorder or hide
            // text in Win32 labels and window titles (OWASP A03 / CWE-838).
            !c.is_control()
                && !matches!(
                    c,
                    '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                        | '\u{200B}'..='\u{200F}'
                        | '\u{FEFF}'
                )
        })
        .take(max_chars)
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip_frame_with_binary_payload() {
        let f = Frame {
            kind: FrameKind::Thumb,
            header_json: r#"{"w":480,"h":270}"#.into(),
            payload: vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10],
        };
        let bytes = encode_frame(&f, MAX_SESSION_FRAME_BYTES).unwrap();
        let decoded = decode_frame(&bytes, MAX_SESSION_FRAME_BYTES).unwrap();
        assert_eq!(decoded, f);
    }

    #[test]
    fn rejects_oversized_enroll_frame() {
        let f = Frame {
            kind: FrameKind::Enroll,
            header_json: "{}".into(),
            payload: vec![0u8; MAX_ENROLL_FRAME_BYTES + 1],
        };
        assert!(matches!(
            encode_frame(&f, MAX_ENROLL_FRAME_BYTES),
            Err(CodecError::FrameTooLarge { .. })
        ));
    }

    #[test]
    fn enroll_alpn_only_allows_enroll_frames() {
        assert!(FrameKind::Enroll.allowed_in_enroll());
        assert!(FrameKind::EnrollOk.allowed_in_enroll());
        assert!(!FrameKind::Cmd.allowed_in_enroll());
        assert!(!FrameKind::Hello.allowed_in_enroll());
        assert!(!FrameKind::FxData.allowed_in_enroll());
    }

    #[test]
    fn priority_separates_control_from_bulk() {
        assert!(FrameKind::Cmd.is_control());
        assert!(FrameKind::Ping.is_control());
        assert!(!FrameKind::Thumb.is_control());
        assert!(!FrameKind::FxData.is_control());
        assert!(!FrameKind::UpdateData.is_control());
    }

    #[test]
    fn sanitize_strips_control_chars_and_truncates() {
        assert_eq!(sanitize_display_text("PC-01\x00\n\r\tOK", 7), "PC-01OK");
    }

    #[test]
    fn sanitize_drops_bidi_and_zero_width_characters() {
        // Trojan-Source style reordering must not survive into window titles or UI labels.
        assert_eq!(sanitize_display_text("PC\u{202E}01", 10), "PC01");
        assert_eq!(sanitize_display_text("a\u{200B}b\u{FEFF}c", 10), "abc");
        assert_eq!(sanitize_display_text("\u{2066}LAB\u{2069}", 10), "LAB");
        // Ordinary Turkish text is untouched.
        assert_eq!(sanitize_display_text("Sınav Çalışması", 30), "Sınav Çalışması");
    }
}
