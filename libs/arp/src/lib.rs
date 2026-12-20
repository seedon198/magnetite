#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Ethernet/IPv4 address resolution for the boot check
//! ([RFC 826](https://www.rfc-editor.org/rfc/rfc826.html)).
//! The caller chooses the interface, sends the request and bounds the wait.

pub mod protocol;

#[cfg(test)]
mod tests;

/// An untagged Ethernet header and its IPv4 ARP packet, without padding.
pub const FRAME_LEN: usize = 14 + 28;

// Ethernet type ARP, Ethernet hardware, IPv4 protocol, then the address
// lengths. RFC 826 puts the high byte of each two-byte field first.
const HEADER: [u8; 8] = [0x08, 0x06, 0, 1, 0x08, 0, 6, 4];
const REQUEST: [u8; 2] = 1u16.to_be_bytes();
const REPLY: [u8; 2] = 2u16.to_be_bytes();

fn unicast(mac: [u8; 6]) -> bool {
    mac != [0; 6] && mac[0] & 1 == 0
}

/// One outstanding request for a peer's Ethernet address.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Query {
    /// Hardware address of the requesting interface.
    pub local_mac: [u8; 6],
    /// IPv4 address of the requester, in network order.
    pub local_ip: [u8; 4],
    /// IPv4 address of the peer, in network order.
    pub target_ip: [u8; 4],
}

impl Query {
    /// Build an Ethernet broadcast request, leaving the unknown
    /// target hardware address in the ARP packet zeroed.
    #[must_use]
    pub fn request(&self) -> [u8; FRAME_LEN] {
        let mut frame = [0; FRAME_LEN];
        frame[..6].fill(0xff);
        frame[6..12].copy_from_slice(&self.local_mac);
        frame[12..20].copy_from_slice(&HEADER);
        frame[20..22].copy_from_slice(&REQUEST);
        frame[22..28].copy_from_slice(&self.local_mac);
        frame[28..32].copy_from_slice(&self.local_ip);
        frame[38..42].copy_from_slice(&self.target_ip);
        frame
    }

    /// The peer's MAC from a matching unicast reply. Ignore Ethernet padding.
    /// A match checks the fields of this exchange only. ARP does not
    /// authenticate the sender.
    #[must_use]
    pub fn reply(&self, frame: &[u8]) -> Option<[u8; 6]> {
        let frame = frame.first_chunk::<FRAME_LEN>()?;
        let sender: [u8; 6] = frame[6..12].try_into().ok()?;
        if frame[..6] != self.local_mac
            || frame[12..20] != HEADER
            || frame[20..22] != REPLY
            || frame[22..28] != sender
            || frame[28..32] != self.target_ip
            || frame[32..38] != self.local_mac
            || frame[38..42] != self.local_ip
        {
            return None;
        }
        // The gateway must have a distinct, nonzero, individual address.
        (sender != self.local_mac && unicast(sender)).then_some(sender)
    }
}
