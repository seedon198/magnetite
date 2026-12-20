//! Private UDP IPC. The request reuses the IPv4 query. A successful reply
//! carries the source address, port and payload length in one word followed
//! by two little-endian payload words. All unused bytes must be zero.

use super::{snapshot_len, Datagram, HEADER_LEN, MAX_PAYLOAD};
use crate::{Packet, Query};

pub use crate::protocol::{request, InvalidMessage, MALFORMED};

/// Validate a bounded UDP snapshot with three request words and no caps.
pub const PARSE: u32 = 3;

/// Validate the query before reading the snapshot.
///
/// # Errors
/// Reject malformed IPv4 queries and frames too short for a UDP header.
pub fn decode_request(words: [u64; 4]) -> Result<Query, InvalidMessage> {
    let query = crate::protocol::decode_request(words)?;
    (query.frame_len >= HEADER_LEN)
        .then_some(query)
        .ok_or(InvalidMessage)
}

/// Encode one datagram, or all zeros for an ignored frame.
#[must_use]
pub fn reply(datagram: Option<Datagram>) -> [u64; 4] {
    let Some(d) = datagram else {
        return [0; 4];
    };
    let source = u64::from(u32::from_le_bytes(d.source_ip))
        | (u64::from(d.source_port) << 32)
        | (u64::from(d.len) << 48);
    let (words, _) = d.data.as_chunks::<8>();
    [
        1,
        source,
        u64::from_le_bytes(words[0]),
        u64::from_le_bytes(words[1]),
    ]
}

/// Check a reply against the original query and accepted IPv4 header.
///
/// # Errors
/// Reject invalid requests, statuses, inconsistent source addresses or
/// lengths, zero source ports, and any nonzero padding.
pub fn decode_reply(
    query: Query,
    packet: Packet,
    words: [u64; 4],
) -> Result<Option<Datagram>, InvalidMessage> {
    if !query.valid() || !packet.fits(query.frame_len) {
        return Err(InvalidMessage);
    }
    let expected = snapshot_len(packet).ok_or(InvalidMessage)? - HEADER_LEN;
    let [1, source, low, high] = words else {
        return (words == [0; 4]).then_some(None).ok_or(InvalidMessage);
    };
    let [a, b, c, d, p, q, len, 0] = source.to_le_bytes() else {
        return Err(InvalidMessage);
    };
    let source_port = u16::from_le_bytes([p, q]);
    if [a, b, c, d] != packet.source_ip || source_port == 0 || usize::from(len) != expected {
        return Err(InvalidMessage);
    }
    let mut data = [0; MAX_PAYLOAD];
    data[..8].copy_from_slice(&low.to_le_bytes());
    data[8..].copy_from_slice(&high.to_le_bytes());
    if data[expected..].iter().any(|&b| b != 0) {
        return Err(InvalidMessage);
    }
    Ok(Some(Datagram {
        source_ip: packet.source_ip,
        source_port,
        len,
        data,
    }))
}
