// SPDX-License-Identifier: GPL-3.0-or-later
//! Bounded JSON-line and binary framing on the helper pipes.

use super::*;

pub(super) fn default_meta_frame_end() -> bool {
    true
}

#[derive(serde::Serialize)]
pub(super) struct RemoteTilesPipeMetaRef<'a> {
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
pub(super) const MAX_PIPE_LINE_BYTES: u64 = 4 * 1024 * 1024;
pub(super) const PIPE_BIN_SHOW_TILE: u8 = 0x01;
pub(super) const PIPE_BIN_REMOTE_TILES: u8 = 0x02;
pub(super) const PIPE_BIN_SHOW_COMMIT: u8 = 0x03;
pub(super) const PIPE_BIN_SHOW_H264: u8 = 0x04;
pub(super) const MAX_PIPE_META_BYTES: usize = 64 * 1024;
pub(super) const MAX_PIPE_H264_BYTES: usize = 1024 * 1024;

#[derive(serde::Serialize, serde::Deserialize)]
pub(super) struct RemoteTilesPipeMeta {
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
pub(super) fn read_pipe_line_bounded<R: BufRead>(rd: &mut R, out: &mut String) -> std::io::Result<usize> {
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
pub(in crate::win) fn write_pipe_command<W: Write>(wr: &mut W, cmd: &PipeCommand) -> std::io::Result<()> {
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
pub(in crate::win) fn read_pipe_command_bounded<R: BufRead>(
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
pub(in crate::win) fn write_pipe_reply<W: Write>(wr: &mut W, reply: &PipeReply) -> std::io::Result<()> {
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
pub(in crate::win) fn read_pipe_reply_bounded<R: BufRead>(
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
