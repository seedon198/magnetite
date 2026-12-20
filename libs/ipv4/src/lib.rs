#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Validate an untagged Ethernet frame carrying IPv4. The caller supplies
//! the full frame length separately. Header validation needs only 34 bytes.
//! A second, bounded snapshot can deliver a small [UDP datagram](udp).
//! Checksums do not authenticate the sender.

pub mod protocol;
pub mod udp;

#[cfg(test)]
mod tests;

const ETHERNET_LEN: usize = 14;
const IPV4_LEN: usize = 20;

/// Ethernet and IPv4 headers without tags or options.
pub const HEADER_LEN: usize = ETHERNET_LEN + IPV4_LEN;
/// Largest frame accepted from the driver, excluding the Ethernet FCS.
pub const MAX_FRAME_LEN: usize = ETHERNET_LEN + 1500;

fn individual(mac: [u8; 6]) -> bool {
    mac != [0; 6] && mac[0] & 1 == 0
}

fn unicast_ip(ip: [u8; 4]) -> bool {
    matches!(ip[0], 1..=126 | 128..=223)
}

/// The interface receiving the frame and the size reported by its driver.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Query {
    /// Individual hardware address of the receiving interface.
    pub local_mac: [u8; 6],
    /// Local IPv4 address in network order.
    pub local_ip: [u8; 4],
    /// Number of bytes including Ethernet padding and excluding the FCS.
    pub frame_len: usize,
}

/// Information from a validated IPv4 header.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Packet {
    /// Sender's IPv4 address in network order.
    pub source_ip: [u8; 4],
    /// Opaque IP protocol number. This layer does not interpret the payload.
    pub protocol: u8,
    /// IPv4 header and payload length, excluding any Ethernet padding.
    pub total_len: u16,
}

impl Packet {
    fn fits(self, frame_len: usize) -> bool {
        let len = usize::from(self.total_len);
        unicast_ip(self.source_ip)
            && (IPV4_LEN..=frame_len.saturating_sub(ETHERNET_LEN)).contains(&len)
    }
}

impl Query {
    fn valid(self) -> bool {
        (HEADER_LEN..=MAX_FRAME_LEN).contains(&self.frame_len)
            && individual(self.local_mac)
            && unicast_ip(self.local_ip)
    }

    /// Accept a checksum-valid unfragmented datagram addressed to this
    /// interface. Skip options, expired datagrams and frames from our own
    /// MAC or a group or zero MAC. Both IPv4 addresses must have a first
    /// octet from 1 to 126 or 128 to 223. No subnet mask is assumed.
    #[must_use]
    pub fn parse(&self, header: &[u8; HEADER_LEN]) -> Option<Packet> {
        let sender = header[6..12].try_into().ok()?;
        if !self.valid()
            || header[..6] != self.local_mac
            || !individual(sender)
            || sender == self.local_mac
            || header[12..14] != [0x08, 0x00]
        {
            return None;
        }

        let ip = header.last_chunk::<IPV4_LEN>()?;
        // Only the Don't Fragment flag may be set. This also checks the
        // reserved bit and all 13 bits of the fragment offset.
        let fragment = u16::from_be_bytes([ip[6], ip[7]]);
        if ip[0] != 0x45
            || fragment & !0x4000 != 0
            || ip[8] == 0
            || ip[16..] != self.local_ip
            || !checksum_valid(word_sum(ip))
        {
            return None;
        }
        let packet = Packet {
            source_ip: ip[12..16].try_into().ok()?,
            protocol: ip[9],
            total_len: u16::from_be_bytes([ip[2], ip[3]]),
        };
        packet.fits(self.frame_len).then_some(packet)
    }
}

// Sum network-order words, treating an odd last byte as the high byte
// of a zero-padded word. Only fixed headers and bounded UDP data reach here.
fn word_sum(bytes: &[u8]) -> u32 {
    let (words, tail) = bytes.as_chunks::<2>();
    let mut sum = 0u32;
    for &word in words {
        sum += u32::from(u16::from_be_bytes(word));
    }
    if let [last] = tail {
        sum += u32::from(*last) << 8;
    }
    sum
}

// The one's-complement sum includes the received checksum. Two folds
// cover the initial carry and any carry it creates.
fn checksum_valid(mut sum: u32) -> bool {
    sum = (sum & 0xffff) + (sum >> 16);
    (sum & 0xffff) + (sum >> 16) == 0xffff
}
