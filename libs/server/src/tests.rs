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
    Call(u64, MessageInfo, [u64; MSG_REGISTERS]),
    Revoke(u64),
}

/// A kernel that records, and reports a missing table `missing` times.
#[derive(Default)]
struct Recorder {
    did: Vec<Did>,
    missing: usize,
    replies: VecDeque<Result<Reply, SysError>>,
    revoke_error: Option<SysError>,
    port_error: Option<SysError>,
}

impl Kernel for Recorder {
    fn invoke(&mut self, slot: u64, l: u32, args: &[u64]) -> Result<(), SysError> {
        self.did.push(Did::Invoke(slot, l, args.to_vec()));
        if l == label::CNODE_DELETE && args == [serial::PORTS] {
            if let Some(error) = self.port_error {
                return Err(error);
            }
        }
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

impl serial::Host for Recorder {
    const SPACE: u64 = OWN;
    const COM2: u64 = 62;

    fn call(
        &mut self,
        ep: u64,
        info: MessageInfo,
        mr: [u64; MSG_REGISTERS],
    ) -> Result<Reply, SysError> {
        self.did.push(Did::Call(ep, info, mr));
        self.replies.pop_front().expect("unexpected call or retry")
    }

    fn revoke(&mut self, slot: u64) -> Result<(), SysError> {
        self.did.push(Did::Revoke(slot));
        self.revoke_error.map_or(Ok(()), Err)
    }
}

const DRIVER: serial::Driver = serial::Driver {
    layout: PROGRAM,
    requests: 13,
    fill_at: FILL,
    stopped: None,
};

fn stopped() -> [Did; 3] {
    [
        Did::Invoke(PROGRAM.thread, label::THREAD_SUSPEND, vec![]),
        Did::Invoke(PROGRAM.cnode, label::CNODE_DELETE, vec![serial::PORTS]),
        Did::Revoke(UT),
    ]
}

#[test]
fn serial_restart_drops_ports_and_reclaims_slots_before_rebuilding() {
    let mut first = test_image();
    first[0x1000] = 1;
    let clean = test_image();
    let mut k = Recorder::default();
    k.replies.extend([
        Err(SysError::PeerExited),
        Ok(Reply::words([serial::READY, 0, 0, 0])),
    ]);
    // One code frame, two stack frames and one page table. Without reclaim
    // the replacement could not fit.
    k.missing = 1;
    let mut slots = Slots::new(20, 24);
    let status = DRIVER.start(&mut k, &mut slots, &first, &clean).unwrap();
    assert_eq!(
        status,
        serial::Startup {
            available: true,
            restarted: true
        }
    );
    assert_eq!(slots.take(), Ok(23));
    let call = Did::Call(DRIVER.requests, serial::PROBE, [0; 4]);
    let i = k.did.iter().position(|event| *event == call).unwrap();
    assert_eq!(k.did[i + 1..i + 4], stopped());
    let endpoint = retype(ObjectKind::Endpoint, DRIVER.requests);
    assert_eq!(k.did[0], endpoint);
    assert_eq!(k.did[i + 4], endpoint);
    assert_eq!(k.did.last(), Some(&call));
    let copied = |src, dst, rights: Rights| {
        Did::Invoke(
            PROGRAM.cnode,
            label::CNODE_COPY,
            vec![src, dst, u64::from(rights.bits())],
        )
    };
    for (generation, code) in [(&k.did[..i], 1), (&k.did[i + 4..], 0)] {
        assert!(generation.contains(&Did::Write(FILL, vec![code, 0, 0, 0])));
        let caps: Vec<_> = generation
            .iter()
            .filter(|op| matches!(op, Did::Invoke(_, label::CNODE_COPY, _)))
            .collect();
        assert_eq!(
            caps,
            [
                &copied(DRIVER.requests, serial::REQUESTS, Rights::RECV),
                &copied(62, serial::PORTS, Rights::READ | Rights::WRITE),
            ]
        );
    }
}

#[test]
fn only_one_restart_even_if_the_replacement_exits() {
    let image = test_image();
    let mut k = Recorder::default();
    k.replies.extend([Err(SysError::PeerExited); 2]);
    let mut slots = Slots::new(20, 23);
    assert_eq!(
        DRIVER.start(&mut k, &mut slots, &image, &image),
        Err(SysError::PeerExited)
    );
    assert_eq!(slots.take(), Ok(20));
    assert!(k.did.ends_with(&stopped()));
    assert_eq!(k.did.iter().filter(|d| **d == Did::Revoke(UT)).count(), 2);
}

#[test]
fn absent_chip_timeout_and_invalid_probe_do_not_restart() {
    let image = test_image();
    for (reply, expected) in [
        (
            Ok(Reply::words([serial::ABSENT, 0, 0, 0])),
            Ok(serial::Startup {
                available: false,
                restarted: false,
            }),
        ),
        (Err(SysError::TimedOut), Err(SysError::TimedOut)),
        (Err(SysError::Revoked), Err(SysError::Revoked)),
        (
            Ok(Reply::words([serial::READY, 1, 0, 0])),
            Err(SysError::InvalidSyscall),
        ),
        (
            Ok(Reply {
                info: MessageInfo::new(0, 1, 0),
                mr: [serial::READY, 0, 0, 0],
            }),
            Err(SysError::InvalidSyscall),
        ),
    ] {
        let mut k = Recorder::default();
        k.replies.push_back(reply);
        let mut slots = Slots::new(20, 23);
        assert_eq!(DRIVER.start(&mut k, &mut slots, &image, &image), expected);
        assert!(k.did.ends_with(&stopped()));
        assert_eq!(slots.take(), Ok(20));
    }
}

#[test]
fn failed_port_removal_or_revoke_leaves_slots_reserved() {
    let image = test_image();
    for port in [false, true] {
        let mut k = Recorder::default();
        k.replies.push_back(Err(SysError::PeerExited));
        if port {
            k.port_error = Some(SysError::InvalidCap);
        } else {
            k.revoke_error = Some(SysError::InvalidCap);
        }
        let mut slots = Slots::new(20, 23);
        assert_eq!(
            DRIVER.start(&mut k, &mut slots, &image, &image),
            Err(SysError::InvalidCap)
        );
        assert_eq!(slots.take(), Err(SysError::OutOfMemory));
        assert!(k.did.ends_with(&stopped()[..if port { 2 } else { 3 }]));
    }
}

#[test]
fn startup_loader_failure_reclaims_the_partial_image_without_retrying() {
    let image = test_image();
    let mut slots = Slots::new(20, 21);
    let mut k = Recorder::default();
    assert!(DRIVER.start(&mut k, &mut slots, &image, &image).is_err());
    assert_eq!(k.did.last(), Some(&Did::Revoke(UT)));
    assert_eq!(slots.take(), Ok(20));
    assert!(!k
        .did
        .iter()
        .any(|d| matches!(d, Did::Invoke(_, label::THREAD_RESUME, _))));
}

#[test]
fn writes_are_never_replayed_even_on_peer_exit() {
    for result in [
        Err(SysError::PeerExited),
        Err(SysError::TimedOut),
        Ok(Reply::words([1, 0, 0, 0])),
    ] {
        let mut k = Recorder::default();
        k.replies.push_back(result);
        assert!(DRIVER.write(&mut k, b"hi").is_err());
        assert_eq!(
            k.did[0],
            Did::Call(
                DRIVER.requests,
                MessageInfo::new(2, 4, 0),
                [0x6968, 0, 0, 0]
            )
        );
        assert_eq!(k.did[1..], stopped());
    }
}
