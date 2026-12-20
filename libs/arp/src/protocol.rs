//! Private IPC between the root server and the ARP parser
//! ([ADR 0033](../../../docs/adr/0033-arp-parser-server.md)).
//! Each address starts at the low byte of its own register. The bytes
//! retain their order on the wire. All unused bytes and words must be zero.

use crate::{unicast, Query};

/// Address of the read-only snapshot in the parser's address space.
pub const SNAPSHOT_AT: u64 = 0x5f_c000;
/// Check the snapshot against a query carried in three words, without caps.
pub const PARSE: u32 = 1;
/// Reply to an invalid IPC request. An unrelated frame instead gets zeros.
pub const MALFORMED: [u64; 4] = [2, 0, 0, 0];

/// The parser rejected the request or a message did not match the protocol.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InvalidMessage;

fn pack_mac([a, b, c, d, e, f]: [u8; 6]) -> u64 {
    u64::from_le_bytes([a, b, c, d, e, f, 0, 0])
}

fn unpack_mac(word: u64) -> Result<[u8; 6], InvalidMessage> {
    let [a, b, c, d, e, f, 0, 0] = word.to_le_bytes() else {
        return Err(InvalidMessage);
    };
    let mac = [a, b, c, d, e, f];
    unicast(mac).then_some(mac).ok_or(InvalidMessage)
}

/// Encode the expected local MAC, local IPv4 address and peer IPv4 address.
#[must_use]
pub fn request(query: Query) -> [u64; 4] {
    [
        pack_mac(query.local_mac),
        u64::from(u32::from_le_bytes(query.local_ip)),
        u64::from(u32::from_le_bytes(query.target_ip)),
        0,
    ]
}

/// Decode the query before accessing the snapshot.
///
/// # Errors
/// Reject nonzero padding and invalid local hardware addresses.
pub fn decode_request(words: [u64; 4]) -> Result<Query, InvalidMessage> {
    let [mac, local, target, 0] = words else {
        return Err(InvalidMessage);
    };
    let ip = |word| {
        u32::try_from(word)
            .map(u32::to_le_bytes)
            .map_err(|_| InvalidMessage)
    };
    Ok(Query {
        local_mac: unpack_mac(mac)?,
        local_ip: ip(local)?,
        target_ip: ip(target)?,
    })
}

/// Return a matching peer address, or an all-zero reply for an ignored frame.
#[must_use]
pub fn reply(peer: Option<[u8; 6]>) -> [u64; 4] {
    match peer {
        Some(mac) => [1, pack_mac(mac), 0, 0],
        None => [0; 4],
    }
}

/// Decode a parser reply and check the peer address independently in root.
///
/// # Errors
/// Reject a failed request, invalid status or padding, or a peer address
/// that is zero, a group address or the requesting interface itself.
pub fn decode_reply(query: Query, words: [u64; 4]) -> Result<Option<[u8; 6]>, InvalidMessage> {
    match words {
        [0, 0, 0, 0] => Ok(None),
        [1, word, 0, 0] => {
            let mac = unpack_mac(word)?;
            if mac == query.local_mac {
                return Err(InvalidMessage);
            }
            Ok(Some(mac))
        }
        _ => Err(InvalidMessage),
    }
}
