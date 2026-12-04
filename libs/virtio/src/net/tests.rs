extern crate std;

use std::vec;
use std::vec::Vec;

use super::*;
use crate::{Area, Block};

/// Where the card knows the driver's pages.
const OWN: u64 = 0x1000;
const VERSION_1: u64 = 1 << 32;
const ACCESS_PLATFORM: u64 = 1 << 33;
const MAC: u64 = 1 << 5;
const HARDWARE: [u8; 6] = [0x52, 0x54, 0, 1, 2, 3];

fn layout() -> Layout {
    let block = |offset| Block {
        bar: 4,
        offset,
        len: 0x1000,
    };
    Layout {
        common: block(0),
        notify: block(0x3000),
        device: block(0x2000),
        multiplier: 4,
    }
}

#[derive(Default, Clone, Copy)]
struct Queue {
    size: u16,
    enabled: bool,
    addresses: [u64; 3],
    /// Entries of the available ring taken.
    taken: u16,
    used: u16,
}

/// A card good or bad in chosen ways.
struct Fake {
    features: u64,
    accepted: u64,
    select: [u32; 2],
    status: u8,
    selected: usize,
    queues: [Queue; 2],
    own: Vec<u8>,
    shared: Vec<u8>,
    sent: Vec<Vec<u8>>,
    silent: bool,
}

fn fake() -> Fake {
    Fake {
        features: VERSION_1 | ACCESS_PLATFORM | MAC,
        accepted: 0,
        select: [0; 2],
        status: 0,
        selected: 0,
        queues: [Queue {
            size: 256,
            ..Queue::default()
        }; 2],
        own: vec![0; (PAGES * 4096) as usize],
        shared: vec![0; 4096],
        sent: Vec::new(),
        silent: false,
    }
}

fn load(mem: &[u8], at: u64, n: usize) -> u64 {
    let mut v = [0; 8];
    v[..n].copy_from_slice(&mem[at as usize..at as usize + n]);
    u64::from_le_bytes(v)
}

fn store(mem: &mut [u8], at: u64, n: usize, v: u64) {
    mem[at as usize..at as usize + n].copy_from_slice(&v.to_le_bytes()[..n]);
}

impl Fake {
    /// The next buffer made available on queue `q`: its descriptor's number,
    /// offset in the driver's pages, length and flags.
    fn take(&mut self, q: usize) -> Option<(u64, u64, u64, u64)> {
        let queue = self.queues[q];
        let [desc, avail, _] = queue.addresses.map(|a| a - OWN);
        if load(&self.own, avail + 2, 2) as u16 == queue.taken {
            return None;
        }
        let size = u64::from(queue.size);
        let slot = u64::from(queue.taken) % size;
        let id = load(&self.own, avail + 4 + slot * 2, 2);
        self.queues[q].taken = queue.taken.wrapping_add(1);
        let d = desc + id * 16;
        let at = load(&self.own, d, 8) - OWN;
        Some((
            id,
            at,
            load(&self.own, d + 8, 4),
            load(&self.own, d + 12, 2),
        ))
    }

    fn finish(&mut self, q: usize, id: u64, len: u64) {
        let queue = self.queues[q];
        let used = queue.addresses[2] - OWN;
        let slot = u64::from(queue.used) % u64::from(queue.size);
        store(&mut self.own, used + 4 + slot * 8, 4, id);
        store(&mut self.own, used + 4 + slot * 8 + 4, 4, len);
        self.queues[q].used = queue.used.wrapping_add(1);
        let idx = u64::from(self.queues[q].used);
        store(&mut self.own, used + 2, 2, idx);
    }

    /// A frame arrives; false if there is no buffer for it.
    fn arrive(&mut self, frame: &[u8]) -> bool {
        let Some((id, at, len, flags)) = self.take(0) else {
            return false;
        };
        assert_eq!(flags, 2, "a receive buffer is for the card to write");
        assert!(len >= 12 + 1514);
        let at_data = at as usize + 12;
        self.own[at_data..at_data + frame.len()].copy_from_slice(frame);
        self.finish(0, id, 12 + frame.len() as u64);
        true
    }

    fn transmit(&mut self) {
        if self.silent {
            return;
        }
        while let Some((id, at, len, flags)) = self.take(1) {
            assert_eq!(flags, 0, "a frame to send is only read");
            let at = at as usize;
            assert_eq!(&self.own[at..at + 12], &[0; 12], "no offloads");
            self.sent
                .push(self.own[at + 12..at + len as usize].to_vec());
            self.finish(1, id, 0);
        }
    }
}

impl Bus for Fake {
    fn read(&mut self, area: Area, at: u32, width: u8) -> u32 {
        let n = usize::from(width);
        match (area, at, width) {
            (Area::Common, 0x04, 4) => (self.features >> (32 * self.select[0])) as u32,
            (Area::Common, 0x14, 1) => u32::from(self.status),
            (Area::Common, 0x18, 2) => u32::from(self.queues[self.selected].size),
            (Area::Common, 0x1e, 2) => self.selected as u32,
            (Area::Device, at @ 0..6, 1) => u32::from(HARDWARE[at as usize]),
            (Area::Queue, at, _) => load(&self.own, u64::from(at), n) as u32,
            (Area::Shared, at, _) => load(&self.shared, u64::from(at), n) as u32,
            other => panic!("read {other:?}"),
        }
    }

    fn write(&mut self, area: Area, at: u32, width: u8, value: u32) {
        let n = usize::from(width);
        let v = u64::from(value);
        match (area, at, width) {
            (Area::Common, 0x00, 4) => self.select[0] = value,
            (Area::Common, 0x08, 4) => self.select[1] = value,
            (Area::Common, 0x0c, 4) => self.accepted |= v << (32 * self.select[1]),
            (Area::Common, 0x14, 1) => self.status = value as u8,
            (Area::Common, 0x16, 2) => self.selected = value as usize,
            (Area::Common, 0x18, 2) => self.queues[self.selected].size = value as u16,
            (Area::Common, 0x1a, 2) => assert_eq!(value, 0xffff, "no interrupts"),
            (Area::Common, 0x1c, 2) => self.queues[self.selected].enabled = value == 1,
            (Area::Common, 0x20..0x38, 4) => {
                let i = (at as usize - 0x20) / 8;
                self.queues[self.selected].addresses[i] |= v << (8 * (at % 8));
            }
            // Queue q's notify offset is q, times the multiplier.
            (Area::Notify, at @ (0 | 4), 2) => {
                assert_eq!(u32::from(value as u16), at / 4);
                assert!(self.status & 4 != 0, "notified before ready");
                if at == 4 {
                    self.transmit();
                }
            }
            (Area::Queue, at, _) => store(&mut self.own, u64::from(at), n, v),
            (Area::Shared, at, _) => store(&mut self.shared, u64::from(at), n, v),
            other => panic!("write {other:?}"),
        }
    }

    fn pause(&mut self) {}
}

fn start(f: &mut Fake) -> Result<Net, Error> {
    Net::start(f, &layout(), OWN)
}

fn frame(len: usize, fill: u8) -> Vec<u8> {
    (0..len).map(|i| fill.wrapping_add(i as u8)).collect()
}

#[test]
fn comes_up_with_buffers_ready_and_nothing_it_does_not_use() {
    let mut f = fake();
    f.features |= 1 | 1 << 15 | 1 << 17; // checksums, merged buffers, control
    let net = start(&mut f).unwrap();
    assert_eq!(f.accepted, VERSION_1 | ACCESS_PLATFORM | MAC);
    assert_eq!(f.status, 1 | 2 | 4 | 8);
    assert!(f.queues.iter().all(|q| q.enabled && q.size == 8));
    assert_eq!(net.mac(), HARDWARE);
    let avail = f.queues[0].addresses[1] - OWN;
    assert_eq!(load(&f.own, avail + 2, 2), 8, "all buffers given");
}

#[test]
fn refuses_a_card_without_what_it_requires() {
    for features in [
        VERSION_1 | MAC,
        ACCESS_PLATFORM | MAC,
        VERSION_1 | ACCESS_PLATFORM,
    ] {
        let mut f = fake();
        f.features = features;
        assert_eq!(start(&mut f).unwrap_err(), Error::Features);
        assert!(f.queues.iter().all(|q| !q.enabled));
    }
}

#[test]
fn refuses_pages_at_address_zero() {
    let mut f = fake();
    assert_eq!(Net::start(&mut f, &layout(), 0).unwrap_err(), Error::Queue);
}

#[test]
fn sends_what_is_in_the_shared_page_again_and_again() {
    let mut f = fake();
    let mut net = start(&mut f).unwrap();
    for i in 0..20u8 {
        let want = frame(14 + usize::from(i) * 7, i);
        f.shared[..want.len()].copy_from_slice(&want);
        assert_eq!(net.send(&mut f, want.len() as u64), Ok(()));
        assert_eq!(f.sent.last(), Some(&want));
    }
    assert_eq!(f.sent.len(), 20);
}

#[test]
fn refuses_to_send_what_is_no_frame() {
    let mut f = fake();
    let mut net = start(&mut f).unwrap();
    for len in [0, 13, 1515, 1 << 32 | 60] {
        assert_eq!(net.send(&mut f, len), Err(Error::Range));
    }
    assert!(f.sent.is_empty());
}

#[test]
fn receives_in_order_many_times_around_the_ring() {
    let mut f = fake();
    let mut net = start(&mut f).unwrap();
    assert_eq!(net.receive(&mut f), Ok(None));
    for i in 0..30u8 {
        let (a, b) = (frame(60, i), frame(1514, i.wrapping_add(1)));
        assert!(f.arrive(&a) && f.arrive(&b));
        for want in [a, b] {
            assert_eq!(net.receive(&mut f), Ok(Some(want.len() as u32)));
            assert_eq!(&f.shared[..want.len()], &want[..]);
        }
        assert_eq!(net.receive(&mut f), Ok(None));
    }
}

#[test]
fn drops_a_frame_of_a_size_it_does_not_move() {
    let mut f = fake();
    let mut net = start(&mut f).unwrap();
    assert!(f.arrive(&frame(1518, 0)) && f.arrive(&frame(60, 9)));
    assert_eq!(net.receive(&mut f), Ok(Some(60)));
    // Both buffers are the card's again.
    for i in 0..8 {
        assert!(f.arrive(&frame(60, i)), "buffer {i}");
    }
}

#[test]
fn stops_using_a_card_that_lies_or_is_silent() {
    // A buffer it was not given, more than a buffer holds, less than its own
    // header, and more completions than there are buffers.
    let lies: [fn(&mut Fake); 4] = [
        |f| f.finish(0, 9, 72),
        |f| f.finish(0, 0, 4096),
        |f| f.finish(0, 0, 4),
        |f| (0..9).for_each(|i| f.finish(0, i % 8, 72)),
    ];
    for lie in lies {
        let mut f = fake();
        let mut net = start(&mut f).unwrap();
        lie(&mut f);
        assert_eq!(net.receive(&mut f), Err(Error::Broken));
        assert_eq!(net.send(&mut f, 60), Err(Error::Broken));
    }
    let mut f = fake();
    let mut net = start(&mut f).unwrap();
    f.silent = true;
    assert_eq!(net.send(&mut f, 60), Err(Error::Broken));
    assert_eq!(net.receive(&mut f), Err(Error::Broken));
}
