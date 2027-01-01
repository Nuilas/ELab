// SPDX-License-Identifier: GPL-3.0-or-later
//! Proof that a stream packet comes from the teacher.
//!
//! Every student PC holds the AES-GCM session key, so the GCM tag alone only proves "someone in this
//! class". The teacher therefore signs packets with an Ed25519 key made for one broadcast; students
//! get its public half over mTLS. One signature covers up to [`MAX_BATCH`] packets through a Merkle
//! tree, and each packet carries its own path, so packet loss or reordering never blocks the rest.
//!
//! Trailer after the sealed packet: `path (16 B per level) | signature (64 B) | index | depth`.

use ed25519_dalek::{Signature, Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

use crate::StreamError;

/// Packets covered by one signature.
pub const MAX_BATCH: usize = 32;
const MAX_DEPTH: usize = 5;
const NODE_LEN: usize = 16;
const SIG_LEN: usize = 64;
/// Largest trailer: 5 path nodes, signature, index and depth.
pub const MAX_TRAILER_LEN: usize = MAX_DEPTH * NODE_LEN + SIG_LEN + 2;

const LEAF_DOMAIN: &[u8] = b"elab-stream-v1 leaf";
const NODE_DOMAIN: &[u8] = b"elab-stream-v1 node";
const ROOT_DOMAIN: &[u8] = b"elab-stream-v1 root";

type Node = [u8; NODE_LEN];

fn hash(domain: &[u8], parts: [&[u8]; 2]) -> Node {
    let mut h = Sha256::new();
    h.update(domain);
    for p in parts {
        h.update(p);
    }
    let digest = h.finalize();
    let mut out = [0u8; NODE_LEN];
    out.copy_from_slice(&digest[..NODE_LEN]);
    out
}

const ROOT_MSG_LEN: usize = ROOT_DOMAIN.len() + NODE_LEN;

fn root_message(root: &Node) -> [u8; ROOT_MSG_LEN] {
    let mut msg = [0u8; ROOT_MSG_LEN];
    msg[..ROOT_DOMAIN.len()].copy_from_slice(ROOT_DOMAIN);
    msg[ROOT_DOMAIN.len()..].copy_from_slice(root);
    msg
}

/// Teacher side. The key lives only as long as one broadcast.
pub struct BatchSigner {
    key: SigningKey,
}

impl BatchSigner {
    pub fn from_seed(seed: &[u8; 32]) -> Self {
        Self { key: SigningKey::from_bytes(seed) }
    }

    pub fn public_key(&self) -> [u8; 32] {
        self.key.verifying_key().to_bytes()
    }

    /// Returns one trailer per packet. Callers pass at most [`MAX_BATCH`] packets; students refuse
    /// deeper trees.
    pub fn sign_batch(&self, packets: &[&[u8]]) -> Vec<Vec<u8>> {
        if packets.is_empty() {
            return Vec::new();
        }
        let mut levels: Vec<Vec<Node>> = vec![packets.iter().map(|p| hash(LEAF_DOMAIN, [p, b""])).collect()];
        while let Some(level) = levels.last_mut()
            && level.len() > 1
        {
            if level.len() % 2 == 1 {
                level.extend_from_within(level.len() - 1..);
            }
            let next = level.as_chunks::<2>().0.iter().map(|[l, r]| hash(NODE_DOMAIN, [l, r])).collect();
            levels.push(next);
        }
        let depth = levels.len() - 1;
        let signature = self.key.sign(&root_message(&levels[depth][0])).to_bytes();
        (0..packets.len())
            .map(|index| {
                let mut out = Vec::with_capacity(depth * NODE_LEN + SIG_LEN + 2);
                for (l, level) in levels[..depth].iter().enumerate() {
                    out.extend_from_slice(&level[(index >> l) ^ 1]);
                }
                out.extend_from_slice(&signature);
                out.push(index as u8);
                out.push(depth as u8);
                out
            })
            .collect()
    }
}

/// Parsed (not yet verified) trailer of a received packet.
pub(crate) struct Trailer<'a> {
    path: &'a [u8],
    signature: [u8; SIG_LEN],
    index: usize,
}

/// Splits a datagram into the sealed packet and its trailer.
pub(crate) fn split_trailer(datagram: &[u8]) -> Result<(&[u8], Trailer<'_>), StreamError> {
    let [rest @ .., index, depth] = datagram else {
        return Err(StreamError::PacketTooShort);
    };
    let (index, depth) = (usize::from(*index), usize::from(*depth));
    if depth > MAX_DEPTH || index >= (1 << depth) {
        return Err(StreamError::SignatureInvalid);
    }
    let sealed_len = rest
        .len()
        .checked_sub(depth * NODE_LEN + SIG_LEN)
        .ok_or(StreamError::PacketTooShort)?;
    let (sealed, tail) = rest.split_at(sealed_len);
    let (path, sig) = tail.split_at(depth * NODE_LEN);
    let mut signature = [0u8; SIG_LEN];
    signature.copy_from_slice(sig);
    Ok((sealed, Trailer { path, signature, index }))
}

/// Student side. Remembers the last verified batch root, so a batch costs one signature check.
pub(crate) struct BatchVerifier {
    key: VerifyingKey,
    last_root: Option<Node>,
}

impl BatchVerifier {
    pub(crate) fn new(public_key: &[u8; 32]) -> Result<Self, StreamError> {
        let key = VerifyingKey::from_bytes(public_key).map_err(|_| StreamError::SignatureInvalid)?;
        Ok(Self { key, last_root: None })
    }

    pub(crate) fn verify(&mut self, sealed: &[u8], trailer: &Trailer<'_>) -> Result<(), StreamError> {
        let mut node = hash(LEAF_DOMAIN, [sealed, b""]);
        for (level, sibling) in trailer.path.as_chunks::<NODE_LEN>().0.iter().enumerate() {
            node = if (trailer.index >> level) & 1 == 0 {
                hash(NODE_DOMAIN, [&node, sibling])
            } else {
                hash(NODE_DOMAIN, [sibling, &node])
            };
        }
        if self.last_root == Some(node) {
            return Ok(());
        }
        self.key
            .verify_strict(&root_message(&node), &Signature::from_bytes(&trailer.signature))
            .map_err(|_| StreamError::SignatureInvalid)?;
        self.last_root = Some(node);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn check(v: &mut BatchVerifier, wire: &[u8]) -> Result<(), StreamError> {
        let (sealed, trailer) = split_trailer(wire)?;
        v.verify(sealed, &trailer)
    }

    #[test]
    fn every_packet_of_every_batch_size_verifies_alone_and_in_any_order() {
        let signer = BatchSigner::from_seed(&[7; 32]);
        for n in 1..=MAX_BATCH {
            let packets: Vec<Vec<u8>> = (0..n).map(|i| vec![i as u8; 40 + i]).collect();
            let refs: Vec<&[u8]> = packets.iter().map(Vec::as_slice).collect();
            let trailers = signer.sign_batch(&refs);
            assert_eq!(trailers.len(), n);
            let mut shared = BatchVerifier::new(&signer.public_key()).unwrap();
            for i in (0..n).rev() {
                assert!(trailers[i].len() <= MAX_TRAILER_LEN);
                let wire = [packets[i].as_slice(), &trailers[i]].concat();
                assert_eq!(check(&mut shared, &wire), Ok(()));
                let mut fresh = BatchVerifier::new(&signer.public_key()).unwrap();
                assert_eq!(check(&mut fresh, &wire), Ok(()));
            }
        }
        assert!(signer.sign_batch(&[]).is_empty());
    }

    #[test]
    fn altered_packets_other_keys_and_malformed_trailers_are_refused() {
        let teacher = BatchSigner::from_seed(&[7; 32]);
        let packets: [&[u8]; 3] = [b"one", b"two", b"three"];
        let trailers = teacher.sign_batch(&packets);
        let mut v = BatchVerifier::new(&teacher.public_key()).unwrap();
        assert_eq!(check(&mut v, &[packets[0], &trailers[0]].concat()), Ok(()));

        // The cached batch root must not let another packet through.
        assert_eq!(check(&mut v, &[b"ONE", trailers[0].as_slice()].concat()), Err(StreamError::SignatureInvalid));
        assert_eq!(check(&mut v, &[packets[1], &trailers[0]].concat()), Err(StreamError::SignatureInvalid));

        let student = BatchSigner::from_seed(&[8; 32]);
        let fake: [&[u8]; 3] = [b"uno", b"two", b"three"];
        let forged = student.sign_batch(&fake);
        for (packet, trailer) in fake.iter().zip(&forged) {
            assert_eq!(check(&mut v, &[*packet, trailer].concat()), Err(StreamError::SignatureInvalid));
        }
        // Even a copy of the teacher's own packets needs the teacher's signature the first time.
        let copied = student.sign_batch(&packets);
        let mut fresh = BatchVerifier::new(&teacher.public_key()).unwrap();
        assert_eq!(check(&mut fresh, &[packets[0], &copied[0]].concat()), Err(StreamError::SignatureInvalid));

        assert_eq!(check(&mut v, b""), Err(StreamError::PacketTooShort));
        assert_eq!(check(&mut v, &[0, 0]), Err(StreamError::PacketTooShort));
        assert_eq!(check(&mut v, &[0, 255]), Err(StreamError::SignatureInvalid));
        assert_eq!(check(&mut v, &[2, 1]), Err(StreamError::SignatureInvalid));
    }
}
