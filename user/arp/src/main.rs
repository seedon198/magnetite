#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! A parser for one read-only snapshot at a time
//! ([ADR 0033](../../../docs/adr/0033-arp-parser-server.md)). Root owns all
//! network I/O and supplies the expected addresses in a synchronous IPC call.

use arp::protocol::{self, SNAPSHOT_AT};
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
/// Read the final two bytes separately so the copy covers exactly 42 bytes.
fn snapshot() -> [u8; arp::FRAME_LEN] {
    let mut frame = [0; arp::FRAME_LEN];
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
    if request.badge != 0 || request.info != MessageInfo::new(protocol::PARSE, 3, 0) {
        return Reply::words(protocol::MALFORMED);
    }
    let Ok(query) = protocol::decode_request(request.mr) else {
        return Reply::words(protocol::MALFORMED);
    };
    Reply::words(protocol::reply(query.reply(&snapshot())))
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
