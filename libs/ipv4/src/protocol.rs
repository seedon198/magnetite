//! Private messages for a single IPv4 header snapshot. Each address
//! occupies the low bytes of a little-endian word in wire order.

use crate::{Packet, Query};

/// Parse the current header using three words and no capabilities.
pub const PARSE: u32 = 2;
/// An invalid IPC request. The parser ignores unrelated frames separately.
pub const MALFORMED: [u64; 4] = [2, 0, 0, 0];

/// The request was rejected or the message did not match the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidMessage;

fn ip(word: u64) -> Result<[u8; 4], InvalidMessage> {
    u32::try_from(word)
        .map(u32::to_le_bytes)
        .map_err(|_| InvalidMessage)
}

/// Encode the receiving MAC, local IP and original frame length.
#[must_use]
pub fn request(query: Query) -> [u64; 4] {
    let [a, b, c, d, e, f] = query.local_mac;
    [
        u64::from_le_bytes([a, b, c, d, e, f, 0, 0]),
        u64::from(u32::from_le_bytes(query.local_ip)),
        query.frame_len as u64,
        0,
    ]
}

/// Check the request before reading any bytes of the snapshot.
///
/// # Errors
/// Reject nonzero padding, invalid local addresses or an out-of-range length.
pub fn decode_request(words: [u64; 4]) -> Result<Query, InvalidMessage> {
    let [mac, local, len, 0] = words else {
        return Err(InvalidMessage);
    };
    let [a, b, c, d, e, f, 0, 0] = mac.to_le_bytes() else {
        return Err(InvalidMessage);
    };
    let query = Query {
        local_mac: [a, b, c, d, e, f],
        local_ip: ip(local)?,
        frame_len: usize::try_from(len).map_err(|_| InvalidMessage)?,
    };
    query.valid().then_some(query).ok_or(InvalidMessage)
}

/// Encode the accepted packet metadata, or all zeros for an ignored frame.
#[must_use]
pub fn reply(packet: Option<Packet>) -> [u64; 4] {
    match packet {
        Some(packet) => [
            1,
            u64::from(u32::from_le_bytes(packet.source_ip)),
            u64::from(packet.protocol),
            u64::from(packet.total_len),
        ],
        None => [0; 4],
    }
}

/// Recheck the worker's reply against the original frame length.
///
/// # Errors
/// Reject malformed requests, unknown statuses, nonzero padding, invalid
/// addresses and lengths inconsistent with the Ethernet frame.
pub fn decode_reply(query: Query, words: [u64; 4]) -> Result<Option<Packet>, InvalidMessage> {
    if !query.valid() {
        return Err(InvalidMessage);
    }
    match words {
        [0, 0, 0, 0] => Ok(None),
        [1, source, protocol, len] => {
            let packet = Packet {
                source_ip: ip(source)?,
                protocol: u8::try_from(protocol).map_err(|_| InvalidMessage)?,
                total_len: u16::try_from(len).map_err(|_| InvalidMessage)?,
            };
            if packet.fits(query.frame_len) {
                Ok(Some(packet))
            } else {
                Err(InvalidMessage)
            }
        }
        _ => Err(InvalidMessage),
    }
}
