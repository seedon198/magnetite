extern crate std;

use std::collections::VecDeque;
use std::vec;
use std::vec::Vec;

use capability::abi::{kind_code, label, SysError};
use capability::{MessageInfo, ObjectKind, Rights};
use loader::{Access, Target};

use super::*;

/// An endpoint that hands out a script of results and records the replies.
struct Script {
    incoming: VecDeque<Result<Request, SysError>>,
    replies: Vec<Reply>,
}

impl Endpoint for Script {
    fn recv(&mut self) -> Result<Request, SysError> {
        self.incoming.pop_front().expect("script ran out")
    }

    fn reply_recv(&mut self, reply: Reply) -> Result<Request, SysError> {
        self.replies.push(reply);
        self.recv()
    }
}

fn request(word: u64) -> Request {
    Request {
        badge: 7,
        info: MessageInfo::new(0, 1, 0),
        mr: [word, 0, 0, 0],
    }
}

#[test]
fn serve_answers_each_request_until_the_endpoint_goes() {
    let mut ep = Script {
        incoming: [Ok(request(1)), Ok(request(2)), Err(SysError::Revoked)].into(),
        replies: vec![],
    };
    let ended = serve(&mut ep, |r| Reply::words([r.mr[0] * 2, r.badge, 0, 0]));
    assert_eq!(ended, SysError::Revoked);
    assert_eq!(
        ep.replies,
        vec![Reply::words([2, 7, 0, 0]), Reply::words([4, 7, 0, 0])]
    );
}

#[test]
fn serve_replies_to_nothing_if_the_first_receive_fails() {
    let mut ep = Script {
        incoming: [Err(SysError::InvalidCap)].into(),
        replies: vec![],
    };
    let ended = serve(&mut ep, |_| unreachable!("no request"));
    assert_eq!(ended, SysError::InvalidCap);
    assert!(ep.replies.is_empty());
}

#[test]
fn slots_run_out_at_the_end_of_their_range() {
    let mut slots = Slots::new(4, 6);
    assert_eq!(slots.take(), Ok(4));
    assert_eq!(slots.take(), Ok(5));
    assert_eq!(slots.take(), Err(SysError::OutOfMemory));
}

#[derive(Debug, PartialEq)]
enum Did {
    Invoke(u64, u32, Vec<u64>),
    Write(u64, Vec<u8>),
}

/// A kernel that records, and reports a missing table `missing` times.
#[derive(Default)]
struct Recorder {
    did: Vec<Did>,
    missing: usize,
}

impl Kernel for Recorder {
    fn invoke(&mut self, slot: u64, l: u32, args: &[u64]) -> Result<(), SysError> {
        self.did.push(Did::Invoke(slot, l, args.to_vec()));
        if l == label::ADDRESS_SPACE_MAP_FRAME && slot == SPACE && self.missing > 0 {
            self.missing -= 1;
            return Err(SysError::MissingTable);
        }
        Ok(())
    }

    fn write(&mut self, addr: u64, bytes: &[u8]) {
        self.did.push(Did::Write(addr, bytes.to_vec()));
    }
}

const UT: u64 = 2;
const SPACE: u64 = 10;
const OWN: u64 = 5;
const FILL: u64 = 0x5000_0000;

fn retype(kind: ObjectKind, at: u64) -> Did {
    Did::Invoke(UT, label::UNTYPED_RETYPE, vec![kind_code(kind), 1, at])
}

fn builder<'a>(k: &'a mut Recorder, slots: &'a mut Slots) -> Builder<'a, Recorder> {
    Builder {
        kernel: k,
        slots,
        untyped: UT,
        space: SPACE,
        own_space: OWN,
        fill_at: FILL,
    }
}

#[test]
fn builder_fills_a_frame_through_its_own_space_then_maps_it() {
    let (mut k, mut slots) = (Recorder::default(), Slots::new(20, 30));
    builder(&mut k, &mut slots)
        .map(0x40_0000, Access::Execute, 8, b"code")
        .unwrap();
    let rw = u64::from((Rights::READ | Rights::WRITE).bits());
    let rx = u64::from((Rights::READ | Rights::EXECUTE).bits());
    assert_eq!(
        k.did,
        vec![
            retype(ObjectKind::Frame, 20),
            Did::Invoke(OWN, label::ADDRESS_SPACE_MAP_FRAME, vec![20, FILL, rw]),
            Did::Write(FILL + 8, b"code".to_vec()),
            Did::Invoke(20, label::FRAME_UNMAP, vec![]),
            Did::Invoke(
                SPACE,
                label::ADDRESS_SPACE_MAP_FRAME,
                vec![20, 0x40_0000, rx]
            ),
        ]
    );
}

#[test]
fn builder_installs_missing_tables_and_retries() {
    let (mut k, mut slots) = (Recorder::default(), Slots::new(20, 30));
    k.missing = 1;
    builder(&mut k, &mut slots)
        .map(0x40_0000, Access::Read, 0, &[])
        .unwrap();
    let r = u64::from(Rights::READ.bits());
    let map = || {
        Did::Invoke(
            SPACE,
            label::ADDRESS_SPACE_MAP_FRAME,
            vec![20, 0x40_0000, r],
        )
    };
    assert_eq!(
        k.did,
        vec![
            retype(ObjectKind::Frame, 20),
            map(),
            retype(ObjectKind::PageTable, 21),
            Did::Invoke(SPACE, label::ADDRESS_SPACE_MAP_TABLE, vec![21, 0x40_0000]),
            map(),
        ]
    );
}
