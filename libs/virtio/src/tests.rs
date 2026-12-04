extern crate std;

use std::vec;
use std::vec::Vec;

use super::*;

const QUEUE_AT: u64 = 0x1000;
const DATA_AT: u64 = 0x2000;
const VERSION_1: u64 = 1 << 32;
const ACCESS_PLATFORM: u64 = 1 << 33;
const RO: u64 = 1 << 5;

/// A configuration page holding virtio capabilities `(type, bar, offset, len)`.
fn config(caps: &[(u8, u8, u32, u32)]) -> [u32; 64] {
    let mut page = [0u32; 64];
    page[1] = 1 << 20; // has a capability list
    page[0x34 / 4] = 0x40;
    for (i, &(kind, bar, offset, len)) in caps.iter().enumerate() {
        let at = 0x40 + i * 0x14;
        let next = if i + 1 == caps.len() { 0 } else { at + 0x14 };
        page[at / 4] = 0x09 | (next as u32) << 8 | 0x14 << 16 | u32::from(kind) << 24;
        page[at / 4 + 1] = u32::from(bar);
        page[at / 4 + 2] = offset;
        page[at / 4 + 3] = len;
        page[at / 4 + 4] = 4; // the notify multiplier
    }
    page
}

fn parse(page: [u32; 64]) -> Result<Layout, Error> {
    layout(|at| page[usize::from(at) / 4])
}

const COMMON: (u8, u8, u32, u32) = (1, 4, 0, 0x1000);
const NOTIFY: (u8, u8, u32, u32) = (2, 4, 0x3000, 0x1000);
const DEVICE: (u8, u8, u32, u32) = (4, 4, 0x2000, 0x1000);

#[test]
fn finds_the_register_blocks() {
    let got = parse(config(&[COMMON, NOTIFY, DEVICE])).unwrap();
    let block = |offset| Block {
        bar: 4,
        offset,
        len: 0x1000,
    };
    assert_eq!(got.common, block(0));
    assert_eq!(got.notify, block(0x3000));
    assert_eq!(got.device, block(0x2000));
    assert_eq!(got.multiplier, 4);
}

#[test]
fn refuses_missing_or_impossible_blocks() {
    assert_eq!(parse(config(&[COMMON, NOTIFY])), Err(Error::Layout));
    // No such register.
    let bar = (1, 6, 0, 0x1000);
    assert_eq!(parse(config(&[bar, NOTIFY, DEVICE])), Err(Error::Layout));
    // Crosses a page.
    let across = (1, 4, 0xff0, 0x40);
    assert_eq!(parse(config(&[across, NOTIFY, DEVICE])), Err(Error::Layout));
    // Too small for the common configuration.
    let small = (1, 4, 0, 0x20);
    assert_eq!(parse(config(&[small, NOTIFY, DEVICE])), Err(Error::Layout));
    // Not aligned.
    let odd = (1, 4, 2, 0x100);
    assert_eq!(parse(config(&[odd, NOTIFY, DEVICE])), Err(Error::Layout));
}

#[test]
fn a_looping_capability_list_ends() {
    let mut page = config(&[COMMON]);
    page[0x40 / 4] = 0x09 | 0x40 << 8 | 0x14 << 16 | 1 << 24;
    assert_eq!(parse(page), Err(Error::Layout));
}

/// A block device good or bad in chosen ways.
struct Fake {
    features: u64,
    accepted: u64,
    select: [u32; 2],
    status: u8,
    queue_size: u16,
    enabled: bool,
    addresses: [u64; 3],
    queue: Vec<u8>,
    data: [u8; 512],
    disk: Vec<[u8; 512]>,
    served: u16,
    silent: bool,
    lie_len: Option<u32>,
    lie_id: u32,
    status_byte: u8,
}

fn fake() -> Fake {
    let mut disk = vec![[0u8; 512]; 4];
    disk[1] = [0xab; 512];
    Fake {
        features: VERSION_1 | ACCESS_PLATFORM,
        accepted: 0,
        select: [0; 2],
        status: 0xff,
        queue_size: 256,
        enabled: false,
        addresses: [0; 3],
        queue: vec![0; 4096],
        data: [0; 512],
        disk,
        served: 0,
        silent: false,
        lie_len: None,
        lie_id: 0,
        status_byte: 0,
    }
}

impl Fake {
    fn bytes(&self, at: u64, n: usize) -> u64 {
        let mut v = [0; 8];
        v[..n].copy_from_slice(&self.queue[at as usize..at as usize + n]);
        u64::from_le_bytes(v)
    }

    fn put(&mut self, at: u64, n: usize, v: u64) {
        self.queue[at as usize..at as usize + n].copy_from_slice(&v.to_le_bytes()[..n]);
    }

    /// Serve the newest request in the available ring.
    fn serve(&mut self) {
        if self.silent {
            return;
        }
        assert!(
            self.enabled && self.status & 4 != 0,
            "notified before ready"
        );
        let [desc, avail, used] = self.addresses.map(|a| a - QUEUE_AT);
        let size = u64::from(self.queue_size);
        assert_eq!(self.bytes(avail + 2, 2) as u16, self.served.wrapping_add(1));
        let head = self.bytes(avail + 4 + (u64::from(self.served) % size) * 2, 2);
        let mut chain = Vec::new();
        let mut at = head;
        loop {
            let d = desc + at * 16;
            let flags = self.bytes(d + 12, 2);
            chain.push((self.bytes(d, 8), self.bytes(d + 8, 4), flags & 2 != 0));
            if flags & 1 == 0 {
                break;
            }
            at = self.bytes(d + 14, 2);
        }
        let [(header, 16, false), (data, 512, writable), (status, 1, true)] = chain[..] else {
            panic!("bad chain {chain:?}");
        };
        assert_eq!(data, DATA_AT);
        let kind = self.bytes(header - QUEUE_AT, 4);
        let sector = self.bytes(header - QUEUE_AT + 8, 8) as usize;
        assert_eq!(writable, kind == 0, "direction");
        if self.status_byte == 0 {
            match kind {
                0 => self.data = self.disk[sector],
                1 => self.disk[sector] = self.data,
                other => panic!("request type {other}"),
            }
        }
        self.put(status - QUEUE_AT, 1, u64::from(self.status_byte));
        let elem = used + 4 + (u64::from(self.served) % size) * 8;
        self.put(elem, 4, u64::from(self.lie_id));
        let len = if kind == 0 { 513 } else { 1 };
        self.put(elem + 4, 4, u64::from(self.lie_len.unwrap_or(len)));
        self.served = self.served.wrapping_add(1);
        let served = u64::from(self.served);
        self.put(used + 2, 2, served);
    }
}

impl Bus for Fake {
    fn read(&mut self, area: Area, at: u32, width: u8) -> u32 {
        match (area, at, width) {
            (Area::Common, 0x04, 4) => (self.features >> (32 * self.select[0])) as u32,
            (Area::Common, 0x14, 1) => u32::from(self.status),
            (Area::Common, 0x18, 2) => u32::from(self.queue_size),
            (Area::Common, 0x1e, 2) => 1,
            (Area::Device, 0, 4) => self.disk.len() as u32,
            (Area::Device, 4, 4) => 0,
            (Area::Queue, at, w) => self.bytes(u64::from(at), usize::from(w)) as u32,
            other => panic!("read {other:?}"),
        }
    }

    fn write(&mut self, area: Area, at: u32, width: u8, value: u32) {
        match (area, at, width) {
            (Area::Common, 0x00, 4) => self.select[0] = value,
            (Area::Common, 0x08, 4) => self.select[1] = value,
            (Area::Common, 0x0c, 4) => {
                self.accepted |= u64::from(value) << (32 * self.select[1]);
            }
            (Area::Common, 0x14, 1) => self.status = value as u8,
            (Area::Common, 0x16, 2) => assert_eq!(value, 0),
            (Area::Common, 0x18, 2) => self.queue_size = value as u16,
            (Area::Common, 0x1a, 2) => assert_eq!(value, 0xffff, "no interrupts"),
            (Area::Common, 0x1c, 2) => self.enabled = value == 1,
            (Area::Common, 0x20..0x38, 4) => {
                let i = (at as usize - 0x20) / 8;
                let shift = 8 * (at % 8);
                self.addresses[i] |= u64::from(value) << shift;
            }
            // Queue 0's notify offset is 1, times the multiplier.
            (Area::Notify, 4, 2) => self.serve(),
            (Area::Queue, at, w) => self.put(u64::from(at), usize::from(w), u64::from(value)),
            other => panic!("write {other:?}"),
        }
    }

    fn pause(&mut self) {}
}

fn layout_for_fake() -> Layout {
    parse(config(&[COMMON, NOTIFY, DEVICE])).unwrap()
}

fn start(f: &mut Fake) -> Result<Blk, Error> {
    Blk::start(f, &layout_for_fake(), QUEUE_AT, DATA_AT)
}

#[test]
fn brings_the_device_up_with_only_what_it_uses() {
    let mut f = fake();
    f.features |= RO | 1 << 9;
    let blk = start(&mut f).unwrap();
    assert_eq!(f.accepted, VERSION_1 | ACCESS_PLATFORM | RO);
    assert_eq!(f.status, 1 | 2 | 4 | 8);
    assert_eq!(f.queue_size, 8);
    assert!(f.enabled);
    assert_eq!(blk.capacity(), 4);
}

#[test]
fn refuses_a_device_that_would_bypass_the_iommu() {
    for features in [VERSION_1, ACCESS_PLATFORM] {
        let mut f = fake();
        f.features = features;
        assert_eq!(start(&mut f).unwrap_err(), Error::Features);
        assert_eq!(f.status & 128, 128, "told it failed");
        assert!(!f.enabled);
    }
}

#[test]
fn refuses_a_short_queue() {
    let mut f = fake();
    f.queue_size = 4;
    assert_eq!(start(&mut f).unwrap_err(), Error::Queue);
}

#[test]
fn reads_and_writes_sectors_many_times_around_the_ring() {
    let mut f = fake();
    let mut blk = start(&mut f).unwrap();
    for i in 0..20u8 {
        assert_eq!(blk.read(&mut f, 1), Ok(()));
        assert_eq!(f.data, [0xab; 512]);
        f.data = [i; 512];
        assert_eq!(blk.write(&mut f, 2), Ok(()));
        assert_eq!(f.disk[2], [i; 512]);
    }
}

#[test]
fn refuses_what_is_past_the_end_or_read_only() {
    let mut f = fake();
    let mut blk = start(&mut f).unwrap();
    assert_eq!(blk.read(&mut f, 4), Err(Error::Range));
    assert_eq!(blk.write(&mut f, u64::MAX), Err(Error::Range));
    let mut f = fake();
    f.features |= RO;
    let mut blk = start(&mut f).unwrap();
    assert_eq!(blk.write(&mut f, 0), Err(Error::ReadOnly));
    assert_eq!(f.served, 0);
}

#[test]
fn reports_a_failed_request_and_carries_on() {
    let mut f = fake();
    let mut blk = start(&mut f).unwrap();
    f.status_byte = 1;
    f.lie_len = Some(1);
    assert_eq!(blk.read(&mut f, 1), Err(Error::Device));
    f.status_byte = 0;
    f.lie_len = None;
    assert_eq!(blk.read(&mut f, 1), Ok(()));
}

#[test]
fn stops_using_a_device_that_is_silent_or_lies() {
    let spoil: [fn(&mut Fake); 3] = [
        |f| f.silent = true,
        |f| f.lie_id = 5,
        |f| f.lie_len = Some(100),
    ];
    for bad in spoil {
        let mut f = fake();
        let mut blk = start(&mut f).unwrap();
        bad(&mut f);
        assert_eq!(blk.read(&mut f, 1), Err(Error::Broken));
        f.silent = false;
        assert_eq!(blk.read(&mut f, 1), Err(Error::Broken));
    }
}

#[test]
fn refuses_a_queue_at_address_zero() {
    // A device takes it to mean there is no queue, and never answers.
    let mut f = fake();
    let got = Blk::start(&mut f, &layout_for_fake(), 0, DATA_AT);
    assert_eq!(got.unwrap_err(), Error::Queue);
    assert!(!f.enabled);
}
