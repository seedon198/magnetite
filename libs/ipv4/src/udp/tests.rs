use super::*;
use protocol::{decode_reply, decode_request, reply, request, InvalidMessage, MALFORMED};

const QUERY: Query = Query {
    local_mac: [0x52, 0x54, 0, 0x4d, 0x41, 0x47],
    local_ip: [10, 0, 2, 77],
    frame_len: 64,
};
const PACKET: Packet = Packet {
    source_ip: [10, 0, 2, 2],
    protocol: 17,
    total_len: 37,
};
// An independently checksummed UDP datagram with a nine-byte payload.
const ODD: [u8; 51] = [
    0x52, 0x54, 0, 0x4d, 0x41, 0x47, 0x52, 0x55, 10, 0, 2, 2, 0x08, 0x00, 0x45, 0, 0, 37, 0xb3,
    0x5f, 0x40, 0, 64, 17, 0x6f, 0x1a, 10, 0, 2, 2, 10, 0, 2, 77, 0x12, 0x34, 0x10, 0x92, 0, 17,
    0xbb, 0xfe, b'm', b'a', b'g', b'n', b'e', b't', b'i', b't', b'e',
];

// Repair test fixtures independently using arithmetic modulo 65535.
fn check(bytes: &[u8]) -> [u8; 2] {
    let mut sum = 0u32;
    for (i, &byte) in bytes.iter().enumerate() {
        sum += u32::from(byte) << (8 * (1 - (i & 1)));
    }
    (0xffff - (sum % 0xffff) as u16).to_be_bytes()
}

fn fix_ip(frame: &mut [u8]) {
    frame[24..26].fill(0);
    let checksum = check(&frame[14..34]);
    frame[24..26].copy_from_slice(&checksum);
}

fn fix_udp(frame: &mut [u8]) {
    let len = usize::from(u16::from_be_bytes([frame[38], frame[39]]));
    frame[40..42].fill(0);
    let mut bytes = [0; 64];
    bytes[..8].copy_from_slice(&frame[26..34]);
    bytes[9] = frame[23];
    bytes[10..12].copy_from_slice(&frame[38..40]);
    bytes[12..12 + len].copy_from_slice(&frame[34..34 + len]);
    frame[40..42].copy_from_slice(&check(&bytes[..12 + len]));
}

fn fixture(payload: &[u8]) -> [u8; 64] {
    let mut frame = [0xee; 64];
    frame[..42].copy_from_slice(&ODD[..42]);
    frame[17] = 28 + payload.len() as u8;
    frame[39] = 8 + payload.len() as u8;
    frame[42..42 + payload.len()].copy_from_slice(payload);
    fix_ip(&mut frame);
    fix_udp(&mut frame);
    frame
}

#[test]
fn accepts_an_odd_payload_and_ignores_ethernet_padding() {
    let frame = fixture(b"magnetite");
    assert_eq!(frame[..51], ODD);
    let d = parse(QUERY, &ODD).unwrap();
    assert_eq!(d.source_ip, [10, 0, 2, 2]);
    assert_eq!(d.source_port, 0x1234);
    assert_eq!(d.payload(), b"magnetite");
    assert_eq!(parse(QUERY, &frame), Some(d));
    assert_eq!(
        parse(
            Query {
                frame_len: 51,
                ..QUERY
            },
            &ODD
        ),
        Some(d)
    );
}

#[test]
fn checks_the_prefix_before_exposing_payload_bytes() {
    let prefix = ODD.first_chunk::<HEADER_LEN>().unwrap();
    assert!(accepts_prefix(PACKET, prefix));
    for (offset, field) in [(34, 0u16), (36, 4241), (38, 16), (38, 18), (40, 0)] {
        let mut bad = *prefix;
        bad[offset..offset + 2].copy_from_slice(&field.to_be_bytes());
        assert!(!accepts_prefix(PACKET, &bad));
    }
    for total_len in [27, 36, 38, 45, u16::MAX] {
        assert!(!accepts_prefix(
            Packet {
                total_len,
                ..PACKET
            },
            prefix
        ));
    }
    assert!(!accepts_prefix(
        Packet {
            protocol: 6,
            ..PACKET
        },
        prefix
    ));
    // Only the complete datagram lets the worker verify a nonzero checksum.
    let mut bad = ODD;
    bad[40] ^= 1;
    assert!(accepts_prefix(PACKET, bad.first_chunk().unwrap()));
    assert_eq!(parse(QUERY, &bad), None);
}

#[test]
fn every_supported_size_preserves_binary_data_and_zero_fills_unused_register_bytes() {
    let data = [0, 1, 2, 3, 4, 5, 6, 0, 8, 9, 10, 11, 12, 13, 0xff, 0];
    for len in 0..=16 {
        let frame = fixture(&data[..len]);
        let packet = QUERY.parse(frame.first_chunk().unwrap()).unwrap();
        assert_eq!(snapshot_len(packet), Some(42 + len));
        assert!(accepts_prefix(packet, frame.first_chunk().unwrap()));
        let d = parse(QUERY, &frame[..42 + len]).unwrap();
        assert_eq!(d.payload(), &data[..len]);
        let words = reply(Some(d));
        assert_eq!(decode_reply(QUERY, packet, words), Ok(Some(d)));
        for i in len..16 {
            let mut bad = words;
            bad[2 + i / 8] |= 1 << (8 * (i % 8));
            assert_eq!(decode_reply(QUERY, packet, bad), Err(InvalidMessage));
        }
    }
}

#[test]
fn requires_the_entire_datagram_in_the_snapshot_and_driver_frame() {
    for len in 0..ODD.len() {
        assert_eq!(parse(QUERY, &ODD[..len]), None);
        assert_eq!(
            parse(
                Query {
                    frame_len: len,
                    ..QUERY
                },
                &ODD
            ),
            None
        );
    }
    assert_eq!(parse(QUERY, &fixture(&[1; 17])), None);
    for total_len in [0, 27, 45, u16::MAX] {
        assert_eq!(
            snapshot_len(Packet {
                total_len,
                ..PACKET
            }),
            None
        );
    }
}

#[test]
fn rechecks_the_ipv4_header_and_protocol_before_delivery() {
    for (index, byte) in [(0, 2), (12, 0x86), (14, 0x46), (20, 0x20), (22, 0), (23, 6)] {
        let mut frame = ODD;
        frame[index] = byte;
        fix_ip(&mut frame);
        fix_udp(&mut frame);
        assert_eq!(parse(QUERY, &frame), None);
    }
    let mut frame = ODD;
    frame[24] ^= 1;
    assert_eq!(parse(QUERY, &frame), None);
}

#[test]
fn requires_udp_to_fill_the_ip_payload_exactly() {
    for length in [0u16, 7, 8, 16, 18, u16::MAX] {
        let mut frame = fixture(b"magnetite");
        frame[38..40].copy_from_slice(&length.to_be_bytes());
        if (8..=18).contains(&length) {
            fix_udp(&mut frame);
        }
        assert_eq!(parse(QUERY, &frame), None);
    }
}

#[test]
fn checks_both_ports_even_with_a_correct_checksum() {
    for (offset, port) in [(34, 0u16), (36, 0), (36, 4243), (36, 4242u16.swap_bytes())] {
        let mut frame = ODD;
        frame[offset..offset + 2].copy_from_slice(&port.to_be_bytes());
        fix_udp(&mut frame);
        assert_eq!(parse(QUERY, &frame), None);
    }
}

#[test]
fn checks_the_pseudoheader_and_every_udp_bit() {
    for offset in [29, 33] {
        let mut frame = ODD;
        frame[offset] ^= 1;
        fix_ip(&mut frame);
        let mut query = QUERY;
        query.local_ip.copy_from_slice(&frame[30..34]);
        assert!(query.parse(frame.first_chunk().unwrap()).is_some());
        assert_eq!(parse(query, &frame), None);
        fix_udp(&mut frame);
        assert!(parse(query, &frame).is_some());
    }
    for index in 34..ODD.len() {
        for bit in 0..8 {
            let mut frame = ODD;
            frame[index] ^= 1 << bit;
            assert_eq!(parse(QUERY, &frame), None, "byte {index}, bit {bit}");
        }
    }
}

#[test]
fn requires_all_ones_on_the_wire_for_a_computed_zero_checksum() {
    let mut frame = fixture(&[0xc4, 0xc5]);
    assert_eq!(frame[40..42], [0xff; 2]);
    assert!(parse(QUERY, &frame).is_some());
    frame[40..42].fill(0);
    assert_eq!(parse(QUERY, &frame), None);
}

#[test]
fn ipc_reuses_ipv4_addresses_and_encodes_two_little_endian_payload_words() {
    assert_eq!(protocol::PARSE, 3);
    assert_eq!(request(QUERY), crate::protocol::request(QUERY));
    assert_eq!(decode_request(request(QUERY)), Ok(QUERY));
    let words = [1, 0x0009_1234_0202_000a, 0x7469_7465_6e67_616d, 0x65];
    let d = parse(QUERY, &ODD);
    assert_eq!(reply(d), words);
    assert_eq!(decode_reply(QUERY, PACKET, words), Ok(d));
    assert_eq!(reply(None), [0; 4]);
    assert_eq!(decode_reply(QUERY, PACKET, [0; 4]), Ok(None));
    for bad in [
        MALFORMED,
        [3, 0, 0, 0],
        [0, 1, 0, 0],
        [0, 0, 1, 0],
        [0, 0, 0, 1],
    ] {
        assert_eq!(decode_reply(QUERY, PACKET, bad), Err(InvalidMessage));
    }
}

#[test]
fn ipc_rejects_inconsistent_queries_packets_and_metadata() {
    let words = reply(parse(QUERY, &ODD));
    for frame_len in [41, 1515, usize::MAX] {
        let query = Query { frame_len, ..QUERY };
        assert_eq!(decode_request(request(query)), Err(InvalidMessage));
        assert_eq!(decode_reply(query, PACKET, words), Err(InvalidMessage));
    }
    for packet in [
        Packet {
            source_ip: [10, 0, 2, 3],
            ..PACKET
        },
        Packet {
            source_ip: [0; 4],
            ..PACKET
        },
        Packet {
            protocol: 6,
            ..PACKET
        },
        Packet {
            total_len: 36,
            ..PACKET
        },
        Packet {
            total_len: 38,
            ..PACKET
        },
        Packet {
            total_len: 45,
            ..PACKET
        },
    ] {
        assert_eq!(decode_reply(QUERY, packet, words), Err(InvalidMessage));
    }
    for mask in [1, 0x1234 << 32, 1 << 48, 31 << 48, 1 << 56, 1 << 63] {
        let mut bad = words;
        bad[1] ^= mask;
        assert_eq!(decode_reply(QUERY, PACKET, bad), Err(InvalidMessage));
    }
}
