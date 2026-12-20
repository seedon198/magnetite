//! Receive one small UDP datagram for the boot diagnostic.
//! Only the declared bytes participate in the checksum and delivery.

use crate::{checksum_valid, word_sum, Packet, Query, ETHERNET_LEN};

pub mod protocol;

#[cfg(test)]
mod tests;

const UDP_LEN: usize = 8;

/// Ethernet, fixed IPv4 and UDP headers together.
pub const HEADER_LEN: usize = crate::HEADER_LEN + UDP_LEN;
/// The payload must fit in two message registers.
pub const MAX_PAYLOAD: usize = 16;
/// Maximum number of bytes needed from the frame, excluding padding.
pub const MAX_LEN: usize = HEADER_LEN + MAX_PAYLOAD;
/// Destination port of the local boot diagnostic.
pub const PORT: u16 = 4242;
/// IPv4 protocol number for UDP.
pub const PROTOCOL: u8 = 17;

/// A received UDP payload and the sender reported by its headers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Datagram {
    /// Sender's IPv4 address in network order.
    pub source_ip: [u8; 4],
    /// Nonzero sender port in host byte order.
    pub source_port: u16,
    data: [u8; MAX_PAYLOAD],
    len: u8,
}

impl Datagram {
    /// Exact payload, including any trailing zero bytes sent by the peer.
    #[must_use]
    pub fn payload(&self) -> &[u8] {
        &self.data[..usize::from(self.len)]
    }
}

/// Bytes to copy for a previously validated IPv4 packet. Skip other
/// protocols and packets outside the diagnostic's fixed size limit.
#[must_use]
pub fn snapshot_len(packet: Packet) -> Option<usize> {
    let len = ETHERNET_LEN.checked_add(usize::from(packet.total_len))?;
    (packet.protocol == PROTOCOL && (HEADER_LEN..=MAX_LEN).contains(&len)).then_some(len)
}

/// Check the UDP header before copying any payload. The caller must first
/// match the Ethernet and IPv4 header against `packet` using [`Query::parse`].
/// A nonzero checksum field is required here. [`parse`] verifies its value
/// once the payload is available.
#[must_use]
pub fn accepts_prefix(packet: Packet, prefix: &[u8; HEADER_LEN]) -> bool {
    checked_fields(packet, prefix).is_some()
}

// The source port and length are usable only if the UDP datagram fills
// the IP payload exactly and is addressed to the diagnostic port.
fn checked_fields(packet: Packet, prefix: &[u8; HEADER_LEN]) -> Option<(u16, u16)> {
    let end = snapshot_len(packet)?;
    let header = prefix.last_chunk::<UDP_LEN>()?;
    let source_port = u16::from_be_bytes([header[0], header[1]]);
    let length = u16::from_be_bytes([header[4], header[5]]);
    if source_port == 0
        || header[2..4] != PORT.to_be_bytes()
        || usize::from(length) != end - crate::HEADER_LEN
        || header[6..8] == [0, 0]
    {
        return None;
    }
    Some((source_port, length))
}

/// Recheck the Ethernet and IPv4 headers and require the entire declared
/// datagram. The diagnostic requires a nonzero source port and checksum
/// even when UDP allows omission.
#[must_use]
pub fn parse(query: Query, bytes: &[u8]) -> Option<Datagram> {
    let packet = query.parse(bytes.first_chunk()?)?;
    let (source_port, length) = checked_fields(packet, bytes.first_chunk()?)?;
    let udp = bytes.get(crate::HEADER_LEN..crate::HEADER_LEN + usize::from(length))?;
    let payload = &udp[UDP_LEN..];

    // The pseudo-header uses the checked source and destination addresses,
    // a zero byte followed by the protocol number, and the UDP length.
    let pseudo = word_sum(&packet.source_ip)
        + word_sum(&query.local_ip)
        + u32::from(PROTOCOL)
        + u32::from(length);
    if !checksum_valid(pseudo + word_sum(udp)) {
        return None;
    }
    let mut data = [0; MAX_PAYLOAD];
    data[..payload.len()].copy_from_slice(payload);
    Some(Datagram {
        source_ip: packet.source_ip,
        source_port,
        data,
        len: payload.len() as u8,
    })
}
