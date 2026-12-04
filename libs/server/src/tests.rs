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

const PROGRAM: Layout = Layout {
    untyped: UT,
    cnode: 11,
    space: SPACE,
    thread: 12,
    slots: 8,
};

#[test]
fn start_gives_the_program_its_capabilities_before_it_runs() {
    let image = test_image();
    let (mut k, mut slots) = (Recorder::default(), Slots::new(20, 60));
    let given = [(7, 1, Rights::SEND)];
    start(&mut k, &mut slots, PROGRAM, OWN, FILL, &image, &given).unwrap();
    let at = |want: &Did| k.did.iter().position(|d| d == want).expect("missing");
    let cnode = vec![kind_code(ObjectKind::CNode), 1, 11, 8];
    assert_eq!(k.did[0], Did::Invoke(UT, label::UNTYPED_RETYPE, cnode));
    let send = u64::from(Rights::SEND.bits());
    let copied = at(&Did::Invoke(11, label::CNODE_COPY, vec![7, 1, send]));
    let resumed = at(&Did::Invoke(12, label::THREAD_RESUME, vec![]));
    assert!(copied < resumed);
    assert_eq!(resumed, k.did.len() - 1);
}

#[test]
fn start_makes_a_cnode_as_big_as_asked() {
    let (mut k, mut slots) = (Recorder::default(), Slots::new(20, 60));
    let bigger = Layout {
        slots: 32,
        ..PROGRAM
    };
    start(&mut k, &mut slots, bigger, OWN, FILL, &test_image(), &[]).unwrap();
    let cnode = vec![kind_code(ObjectKind::CNode), 1, 11, 32];
    assert_eq!(k.did[0], Did::Invoke(UT, label::UNTYPED_RETYPE, cnode));
}

#[test]
fn start_runs_nothing_from_a_bad_image() {
    let (mut k, mut slots) = (Recorder::default(), Slots::new(20, 60));
    let got = start(&mut k, &mut slots, PROGRAM, OWN, FILL, &[], &[]);
    assert!(matches!(got, Err(StartError::Load(_))));
    assert!(!k
        .did
        .iter()
        .any(|d| matches!(d, Did::Invoke(_, label::THREAD_RESUME, _))));
}

/// The smallest image the loader takes: one page of code at 0x40_0000.
fn test_image() -> Vec<u8> {
    let mut b = vec![0u8; 0x2000];
    b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    let mut put =
        |at: usize, v: u64, n: usize| b[at..at + n].copy_from_slice(&v.to_le_bytes()[..n]);
    // Type, machine, version, entry, program headers.
    put(16, 2, 2);
    put(18, 62, 2);
    put(20, 1, 4);
    put(24, 0x40_0000, 8);
    put(32, 64, 8);
    put(54, 56, 2);
    put(56, 1, 2);
    // One loadable, read and execute segment of four bytes.
    put(64, 1, 4);
    put(68, 5, 4);
    put(72, 0x1000, 8);
    put(80, 0x40_0000, 8);
    put(96, 4, 8);
    put(104, 4, 8);
    b
}
