#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! A parser for one read-only snapshot at a time
//! ([ARP](../../../docs/adr/0033-arp-parser-server.md),
//! [IPv4](../../../docs/adr/0034-ipv4-headers.md) and
//! [UDP](../../../docs/adr/0037-udp-delivery.md)). Root owns all
//! network I/O and supplies the expected addresses in a synchronous IPC call.

use arp::protocol::{self as arp_ipc, SNAPSHOT_AT};
use ipv4::{protocol as ip_ipc, udp};
use server::{serve, Port, Reply, Request};
use sys::{label, MessageInfo, SysError};

const READY: u64 = 1;
const REQUESTS: u64 = 2;

/// The kernel looks up the slot before dispatch. Identify is read-only
/// on a frame. If an endpoint was installed accidentally, naming its own
/// occupied slot for the reply capability prevents the call from blocking.
fn unused_slots_empty() -> bool {
    let info = MessageInfo::new(label::FRAME_IDENTIFY, 0, 0);
    (3..server::CNODE_SLOTS).all(|slot| {
        matches!(
            sys::call(slot, info, [0; 4], slot),
            Err(SysError::InvalidCap)
        )
    })
}

/// The mapping exists by the time root makes the first parse request.
/// All three fixed snapshot sizes end with a two-byte access.
fn snapshot<const N: usize>() -> [u8; N] {
    let mut frame = [0; N];
    for (i, chunk) in (0u64..).zip(frame.chunks_mut(4)) {
        let at = SNAPSHOT_AT + 4 * i;
        let word = if chunk.len() == 4 {
            sys::read_device(at)
        } else {
            sys::read_sized(at, 2)
        };
        chunk.copy_from_slice(&word.to_le_bytes()[..chunk.len()]);
    }
    frame
}

fn parse(request: &Request) -> Reply {
    let invalid = Reply::words(arp_ipc::MALFORMED);
    let op = request.info.label();
    if request.badge != 0 || request.info != MessageInfo::new(op, 3, 0) {
        return invalid;
    }
    match op {
        arp_ipc::PARSE => {
            let Ok(query) = arp_ipc::decode_request(request.mr) else {
                return invalid;
            };
            Reply::words(arp_ipc::reply(
                query.reply(&snapshot::<{ arp::FRAME_LEN }>()),
            ))
        }
        ip_ipc::PARSE => {
            let Ok(query) = ip_ipc::decode_request(request.mr) else {
                return Reply::words(ip_ipc::MALFORMED);
            };
            Reply::words(ip_ipc::reply(query.parse(&snapshot())))
        }
        udp::protocol::PARSE => {
            let Ok(query) = udp::protocol::decode_request(request.mr) else {
                return invalid;
            };
            let bytes = snapshot::<{ udp::MAX_LEN }>();
            Reply::words(udp::protocol::reply(udp::parse(query, &bytes)))
        }
        _ => invalid,
    }
}

fn main() -> ! {
    let ready = unused_slots_empty();
    let status = if ready { 1 } else { 2 };
    let sent = sys::invoke(READY, label::NOTIFICATION_SIGNAL, &[status]);
    if ready && sent.is_ok() {
        serve(&mut Port(REQUESTS), parse);
    }
    sys::exit()
}

sys::entry!(main);
