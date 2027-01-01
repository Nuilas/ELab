// SPDX-License-Identifier: GPL-3.0-or-later
//! RaptorQ repair packets for H.264 frames (plan.md §13 "FEC"). A multicast packet cannot be sent
//! again; with a few repair packets a student rebuilds a frame from any packets that did arrive.
//!
//! One frame is one source block whose symbols are the chunks themselves, so a student who lost
//! nothing ignores the repair packets and does no work for them.

use crate::{MAX_H264_CHUNKS_PER_FRAME, MAX_SINGLE_MTU_PAYLOAD};
use raptorq::{
    EncodingPacket, ObjectTransmissionInformation, PayloadId, SourceBlockDecoder, SourceBlockEncoder,
};

/// Most repair packets of one frame.
pub const MAX_REPAIR_PACKETS: u16 = 128;

/// Every symbol of a frame has this size; the last chunk is padded with zeros.
pub(crate) fn symbol_len(chunk_total: u16, last_len: usize) -> usize {
    if chunk_total == 1 { last_len } else { MAX_SINGLE_MTU_PAYLOAD }
}

fn block_config(chunk_total: u16, symbol: usize) -> ObjectTransmissionInformation {
    ObjectTransmissionInformation::new((usize::from(chunk_total) * symbol) as u64, symbol as u16, 1, 1, 1)
}

/// The repair symbols of a frame, which is cut into chunks of [`MAX_SINGLE_MTU_PAYLOAD`] bytes.
pub fn repair_symbols(frame: &[u8], count: u16) -> Vec<Vec<u8>> {
    let chunks = frame.len().div_ceil(MAX_SINGLE_MTU_PAYLOAD);
    if chunks == 0 || chunks > usize::from(MAX_H264_CHUNKS_PER_FRAME) || count == 0 {
        return Vec::new();
    }
    let total = chunks as u16;
    let symbol = symbol_len(total, frame.len());
    let mut block = frame.to_vec();
    block.resize(chunks * symbol, 0);
    SourceBlockEncoder::new(0, &block_config(total, symbol), &block)
        .repair_packets(0, u32::from(count.min(MAX_REPAIR_PACKETS)))
        .into_iter()
        .map(|packet| packet.split().1)
        .collect()
}

/// Rebuilds the padded chunks from `(index, symbol)` pairs. Index `chunk_total` is the first repair
/// symbol. Every symbol must be `symbol` bytes long.
pub(crate) fn rebuild(
    chunk_total: u16,
    symbol: usize,
    received: impl Iterator<Item = (u16, Vec<u8>)>,
) -> Option<Vec<u8>> {
    let len = usize::from(chunk_total) * symbol;
    let packets: Vec<EncodingPacket> = received
        .filter(|(_, data)| data.len() == symbol)
        .map(|(index, data)| EncodingPacket::new(PayloadId::new(0, u32::from(index)), data))
        .collect();
    if chunk_total == 0 || symbol == 0 || packets.len() < usize::from(chunk_total) {
        return None;
    }
    SourceBlockDecoder::new(0, &block_config(chunk_total, symbol), len as u64)
        .decode(packets)
        .filter(|block| block.len() == len)
}
