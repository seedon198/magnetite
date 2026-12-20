use super::*;
use protocol::{decode_reply, decode_request, reply, request, InvalidMessage, MALFORMED};

const QUERY: Query = Query {
    local_mac: [0x52, 0x54, 0, 0x4d, 0x41, 0x47],
    local_ip: [10, 0, 2, 77],
    frame_len: 42,
};
const PACKET: Packet = Packet {
    source_ip: [10, 0, 2, 2],
    protocol: 17,
    total_len: 28,
};
// The 34 bytes visible to the parser for a datagram with an 8-byte payload.
const HEADER: [u8; HEADER_LEN] = [
    0x52, 0x54, 0, 0x4d, 0x41, 0x47, 0x52, 0x55, 10, 0, 2, 2, 0x08, 0x00, 0x45, 0, 0, 28, 0xb3,
    0x5f, 0x40, 0, 64, 17, 0x6f, 0x23, 10, 0, 2, 2, 10, 0, 2, 77,
];

// Repair the checksum after changing a field so that the field's own
// validation must reject the packet. Fold carries after each addition.
fn changed(offset: usize, bytes: &[u8]) -> [u8; HEADER_LEN] {
    let mut header = HEADER;
    let ip = &mut header[14..];
    ip[offset..offset + bytes.len()].copy_from_slice(bytes);
    ip[10..12].fill(0);
    let mut sum = 0u16;
    for &pair in ip.as_chunks::<2>().0 {
        let (next, carry) = sum.overflowing_add(u16::from_be_bytes(pair));
        sum = next + u16::from(carry);
    }
    ip[10..12].copy_from_slice(&(!sum).to_be_bytes());
    header
}

#[test]
fn validates_a_fixed_header_with_or_without_ethernet_padding() {
    assert_eq!(QUERY.parse(&HEADER), Some(PACKET));
    assert_eq!(changed(2, &[0, 28]), HEADER);
    for frame_len in [42, 60, 64, 1514] {
        let query = Query { frame_len, ..QUERY };
        assert_eq!(query.parse(&HEADER), Some(PACKET));
        assert_eq!(decode_request(request(query)), Ok(query));
        assert_eq!(decode_reply(query, reply(Some(PACKET))), Ok(Some(PACKET)));
    }
}

#[test]
fn checks_lengths_on_the_wire_and_in_the_reply() {
    for (frame_len, total_len, accept) in [
        (34, 0u16, false),
        (34, 19, false),
        (34, 20, true),
        (34, 21, false),
        (41, 28, false),
        (42, 28, true),
        (1514, 1500, true),
        (1514, 1501, false),
        (1514, u16::MAX, false),
    ] {
        let query = Query { frame_len, ..QUERY };
        let packet = Packet {
            total_len,
            ..PACKET
        };
        let header = changed(2, &total_len.to_be_bytes());
        assert_eq!(query.parse(&header), accept.then_some(packet));
        let expected = accept.then_some(Some(packet)).ok_or(InvalidMessage);
        assert_eq!(decode_reply(query, reply(Some(packet))), expected);
    }
}

fn invalid_query(query: Query, header: &[u8; HEADER_LEN]) {
    assert_eq!(query.parse(header), None);
    assert_eq!(decode_request(request(query)), Err(InvalidMessage));
    assert_eq!(
        decode_reply(query, reply(Some(PACKET))),
        Err(InvalidMessage)
    );
    assert_eq!(decode_reply(query, [0; 4]), Err(InvalidMessage));
}

#[test]
fn validates_the_original_frame_length_before_using_a_snapshot() {
    for frame_len in (0..34).chain([1515, usize::MAX]) {
        let header = changed(2, &[0, 20]);
        invalid_query(Query { frame_len, ..QUERY }, &header);
    }
}

#[test]
fn requires_untagged_ipv4_and_individual_distinct_ethernet_addresses() {
    for kind in [0x8100u16, 0x88a8, 0x86dd, 0x0806, 0x0008] {
        let mut header = HEADER;
        header[12..14].copy_from_slice(&kind.to_be_bytes());
        assert_eq!(QUERY.parse(&header), None);
    }
    for mac in [[0; 6], [0xff; 6], [1, 0, 0, 0, 0, 1]] {
        let mut header = HEADER;
        header[6..12].copy_from_slice(&mac);
        assert_eq!(QUERY.parse(&header), None);
        header = HEADER;
        header[..6].copy_from_slice(&mac);
        invalid_query(
            Query {
                local_mac: mac,
                ..QUERY
            },
            &header,
        );
    }
    let mut header = HEADER;
    header[6..12].copy_from_slice(&QUERY.local_mac);
    assert_eq!(QUERY.parse(&header), None);
    let other = [2, 1, 2, 3, 4, 5];
    header = HEADER;
    header[..6].copy_from_slice(&other);
    assert_eq!(QUERY.parse(&header), None);
    let query = Query {
        local_mac: other,
        ..QUERY
    };
    assert_eq!(query.parse(&header), Some(PACKET));
}

#[test]
fn validates_source_and_destination_ipv4_addresses() {
    for first in [0, 127, 224, 239, 240, 255] {
        let ip = [first, 0, 0, 1];
        let query = Query {
            local_ip: ip,
            ..QUERY
        };
        invalid_query(query, &changed(16, &ip));
        assert_eq!(QUERY.parse(&changed(12, &ip)), None);
        let packet = Packet {
            source_ip: ip,
            ..PACKET
        };
        assert_eq!(
            decode_reply(QUERY, reply(Some(packet))),
            Err(InvalidMessage)
        );
    }
    for first in [1, 126, 128, 223] {
        let ip = [first, 1, 2, 3];
        let header = changed(16, &ip);
        assert_eq!(QUERY.parse(&header), None);
        let query = Query {
            local_ip: ip,
            ..QUERY
        };
        assert_eq!(query.parse(&header), Some(PACKET));
        let packet = Packet {
            source_ip: ip,
            ..PACKET
        };
        assert_eq!(QUERY.parse(&changed(12, &ip)), Some(packet));
    }
}

#[test]
fn rejects_each_single_bit_change_in_the_ipv4_header() {
    for index in 14..HEADER_LEN {
        for bit in 0..8 {
            let mut header = HEADER;
            header[index] ^= 1 << bit;
            assert_eq!(QUERY.parse(&header), None, "byte {index}, bit {bit}");
        }
    }
}

#[test]
fn accepts_only_fixed_ipv4_headers_with_remaining_ttl() {
    for first in 0..=u8::MAX {
        let header = changed(0, &[first]);
        assert_eq!(QUERY.parse(&header).is_some(), first == 0x45);
    }
    assert_eq!(QUERY.parse(&changed(8, &[0])), None);
    for ttl in [1, 255] {
        assert_eq!(QUERY.parse(&changed(8, &[ttl])), Some(PACKET));
    }
}

#[test]
fn only_the_dont_fragment_flag_may_be_set() {
    assert_eq!(QUERY.parse(&changed(6, &[0, 0])), Some(PACKET));
    for bit in 0..16 {
        let header = changed(6, &(1u16 << bit).to_be_bytes());
        assert_eq!(QUERY.parse(&header).is_some(), bit == 14);
    }
    assert_eq!(QUERY.parse(&changed(6, &[0x60, 0])), None);
}

#[test]
fn treats_the_protocol_as_one_opaque_byte() {
    for protocol in [0, 1, 6, 253, 255] {
        let packet = Packet { protocol, ..PACKET };
        assert_eq!(QUERY.parse(&changed(9, &[protocol])), Some(packet));
        assert_eq!(decode_reply(QUERY, reply(Some(packet))), Ok(Some(packet)));
    }
}

#[test]
fn ipc_preserves_address_byte_order_and_keeps_ignore_distinct_from_error() {
    let request_words = [0x4741_4d00_5452, 0x4d02_000a, 42, 0];
    let reply_words = [1, 0x0202_000a, 17, 28];
    assert_eq!(protocol::PARSE, 2);
    assert_eq!(request(QUERY), request_words);
    assert_eq!(decode_request(request_words), Ok(QUERY));
    assert_eq!(reply(Some(PACKET)), reply_words);
    assert_eq!(decode_reply(QUERY, reply_words), Ok(Some(PACKET)));
    assert_eq!(reply(None), [0; 4]);
    assert_eq!(decode_reply(QUERY, [0; 4]), Ok(None));
    assert_eq!(MALFORMED, [2, 0, 0, 0]);
    for words in [
        MALFORMED,
        [3, 0, 0, 0],
        [0, 1, 0, 0],
        [0, 0, 1, 0],
        [0, 0, 0, 1],
    ] {
        assert_eq!(decode_reply(QUERY, words), Err(InvalidMessage));
    }
}

#[test]
fn ipc_rejects_nonzero_padding_and_overwide_fields() {
    for (index, used) in [(0, 48), (1, 32), (2, 11), (3, 0)] {
        for bit in used..64 {
            let mut words = request(QUERY);
            words[index] |= 1 << bit;
            assert_eq!(decode_request(words), Err(InvalidMessage));
        }
    }
    for (index, used) in [(0, 1), (1, 32), (2, 8), (3, 16)] {
        for bit in used..64 {
            let mut words = reply(Some(PACKET));
            words[index] |= 1 << bit;
            assert_eq!(decode_reply(QUERY, words), Err(InvalidMessage));
        }
    }
}
