use super::*;

const QUERY: Query = Query {
    local_mac: [0x52, 0x54, 0, 0x4d, 0x41, 0x47],
    local_ip: [10, 0, 2, 77],
    target_ip: [10, 0, 2, 2],
};
const GATEWAY: [u8; 6] = [0x52, 0x55, 10, 0, 2, 2];

// Independent wire fixtures from the QEMU boot test capture. The reply
// below excludes the 22 bytes of padding added by QEMU's user network.
const QUESTION: [u8; FRAME_LEN] = [
    0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x52, 0x54, 0, 0x4d, 0x41, 0x47, 0x08, 0x06, 0, 1, 0x08, 0,
    6, 4, 0, 1, 0x52, 0x54, 0, 0x4d, 0x41, 0x47, 10, 0, 2, 77, 0, 0, 0, 0, 0, 0, 10, 0, 2, 2,
];
const ANSWER: [u8; FRAME_LEN] = [
    0x52, 0x54, 0, 0x4d, 0x41, 0x47, 0x52, 0x55, 10, 0, 2, 2, 0x08, 0x06, 0, 1, 0x08, 0, 6, 4, 0,
    2, 0x52, 0x55, 10, 0, 2, 2, 10, 0, 2, 2, 0x52, 0x54, 0, 0x4d, 0x41, 0x47, 10, 0, 2, 77,
];

#[test]
fn matches_the_boot_exchange_with_or_without_padding() {
    assert_eq!(QUERY.request(), QUESTION);
    assert_eq!(QUERY.reply(&QUESTION), None);
    assert_eq!(QUERY.reply(&ANSWER), Some(GATEWAY));
    let mut padded = [0; 64];
    padded[..FRAME_LEN].copy_from_slice(&ANSWER);
    assert_eq!(QUERY.reply(&padded), Some(GATEWAY));
    padded[FRAME_LEN..].fill(0xff);
    assert_eq!(QUERY.reply(&padded), Some(GATEWAY));
}

#[test]
fn rejects_every_truncated_prefix() {
    for len in 0..FRAME_LEN {
        assert_eq!(QUERY.reply(&ANSWER[..len]), None, "length {len}");
    }
}

#[test]
fn checks_both_headers_and_all_addresses() {
    // Changing either copy of a hardware address alone must also fail.
    for offset in 0..FRAME_LEN {
        let mut changed = ANSWER;
        changed[offset] ^= 1;
        assert_eq!(QUERY.reply(&changed), None, "offset {offset}");
    }
}

#[test]
fn accepts_only_a_distinct_unicast_sender() {
    let mut frame = ANSWER;
    let mut reply_from = |mac: [u8; 6]| {
        frame[6..12].copy_from_slice(&mac);
        frame[22..28].copy_from_slice(&mac);
        QUERY.reply(&frame)
    };
    for invalid in [[0; 6], [0xff; 6], [1, 0, 0, 0, 0, 1], QUERY.local_mac] {
        assert_eq!(reply_from(invalid), None);
    }
    let other = [2, 1, 2, 3, 4, 5];
    assert_eq!(reply_from(other), Some(other));
}

#[test]
fn addresses_come_from_the_query() {
    let query = Query {
        local_mac: [2, 0, 0, 0, 0, 1],
        local_ip: [192, 0, 2, 1],
        target_ip: [192, 0, 2, 2],
    };
    let sent = query.request();
    assert_eq!(&sent[6..12], &query.local_mac);
    assert_eq!(&sent[22..28], &query.local_mac);
    assert_eq!(&sent[28..32], &query.local_ip);
    assert_eq!(&sent[38..42], &query.target_ip);
    assert_eq!(query.reply(&ANSWER), None);
    let mut answer = ANSWER;
    answer[..6].copy_from_slice(&query.local_mac);
    answer[28..32].copy_from_slice(&query.target_ip);
    answer[32..38].copy_from_slice(&query.local_mac);
    answer[38..42].copy_from_slice(&query.local_ip);
    assert_eq!(query.reply(&answer), Some(GATEWAY));
}

#[test]
fn ipc_encodes_each_address_low_byte_first() {
    let words = [0x4741_4d00_5452, 0x4d02_000a, 0x0202_000a, 0];
    assert_eq!(protocol::request(QUERY), words);
    let query = protocol::decode_request(words).unwrap();
    assert_eq!(query, QUERY);
    let matched = protocol::reply(query.reply(&ANSWER));
    assert_eq!(matched, [1, 0x0202_000a_5552, 0, 0]);
    assert_eq!(protocol::decode_reply(QUERY, matched), Ok(Some(GATEWAY)));
    let ignored = protocol::reply(query.reply(&QUESTION));
    assert_eq!(ignored, [0; 4]);
    assert_eq!(protocol::decode_reply(QUERY, ignored), Ok(None));
}

#[test]
fn ipc_rejects_nonzero_request_padding() {
    for (index, used) in [(0, 48), (1, 32), (2, 32), (3, 0)] {
        for bit in used..64 {
            let mut words = protocol::request(QUERY);
            words[index] |= 1 << bit;
            assert_eq!(
                protocol::decode_request(words),
                Err(protocol::InvalidMessage)
            );
        }
    }
}

#[test]
fn ipc_rejects_invalid_addresses_at_both_ends() {
    for mac in [[0; 6], [0xff; 6], [1, 0, 0, 0, 0, 1]] {
        let request = protocol::request(Query {
            local_mac: mac,
            ..QUERY
        });
        assert!(protocol::decode_request(request).is_err());
        assert!(protocol::decode_reply(QUERY, protocol::reply(Some(mac))).is_err());
    }
    assert!(protocol::decode_reply(QUERY, protocol::reply(Some(QUERY.local_mac))).is_err());
}

#[test]
fn ipc_keeps_malformed_replies_distinct_from_ignored_frames() {
    let peer = protocol::reply(Some(GATEWAY))[1];
    assert_eq!(protocol::MALFORMED, [2, 0, 0, 0]);
    for words in [
        protocol::MALFORMED,
        [3, peer, 0, 0],
        [u64::MAX, 0, 0, 0],
        [0, peer, 0, 0],
        [0, 0, 1, 0],
        [0, 0, 0, 1],
        [1, peer | (1 << 48), 0, 0],
        [1, peer | (1 << 63), 0, 0],
        [1, peer, 1, 0],
        [1, peer, 0, 1],
    ] {
        assert_eq!(
            protocol::decode_reply(QUERY, words),
            Err(protocol::InvalidMessage)
        );
    }
}
