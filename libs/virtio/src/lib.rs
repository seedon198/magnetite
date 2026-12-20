#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! virtio 1.x drivers: finding the register blocks, bringing a device up, a
//! block device that moves one sector at a time
//! ([ADR 0031](../../docs/adr/0031-virtio-blk-server.md)) and a network card
//! ([`net`]).
//! It reaches the hardware only through [`Bus`], so it is host-tested.
//! Nothing the device says is trusted.

#[cfg(test)]
mod tests;

/// The disk server's requests: the label says which, the first message
/// register the sector. The reply is an outcome, then the capacity.
pub mod protocol {
    /// How many sectors there are.
    pub const CAPACITY: u32 = 1;
    /// Read a sector into the start of the shared page.
    pub const READ: u32 = 2;
    /// Write the start of the shared page to a sector.
    pub const WRITE: u32 = 3;

    /// Done.
    pub const DONE: u64 = 0;
    /// Past the end of the disk.
    pub const OUT_OF_RANGE: u64 = 1;
    /// Not done.
    pub const FAILED: u64 = 2;
}

/// Bytes in a sector.
pub const SECTOR: u32 = 512;
/// Entries in the one queue.
const QUEUE: u16 = 8;

/// Where one register block is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Block {
    /// Which base address register.
    pub bar: u8,
    /// From its start.
    pub offset: u32,
    /// How many bytes.
    pub len: u32,
}

/// The register blocks a block device needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Layout {
    /// The common configuration.
    pub common: Block,
    /// Where queues are notified.
    pub notify: Block,
    /// The device's own configuration.
    pub device: Block,
    /// Bytes between two queues' notify registers, per unit of notify offset.
    pub multiplier: u32,
}

/// Memory the driver reads and writes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Area {
    /// The common configuration block.
    Common,
    /// The notify block.
    Notify,
    /// The device configuration block.
    Device,
    /// The driver's own pages: the queues and, for a card, its buffers.
    Queue,
    /// The page shared with the client.
    Shared,
}

/// One naturally aligned access of 1, 2 or 4 bytes.
pub trait Bus {
    /// Read `width` bytes at `at` in `area`.
    fn read(&mut self, area: Area, at: u32, width: u8) -> u32;
    /// Write the low `width` bytes of `value` at `at` in `area`.
    fn write(&mut self, area: Area, at: u32, width: u8, value: u32);
    /// Let time pass between two polls.
    fn pause(&mut self);
}

/// Why something was not done.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The capabilities do not describe a usable device.
    Layout,
    /// It lacks a feature the driver requires, or refused them.
    Features,
    /// Its queue is unusable.
    Queue,
    /// Past the end of the disk.
    Range,
    /// The disk is read-only.
    ReadOnly,
    /// The device reported a failure.
    Device,
    /// It did not answer in time, or answered nonsense: it is not used again.
    Broken,
}

/// The common configuration's registers, and how far they reach.
mod common {
    pub const DEVICE_FEATURE_SELECT: u32 = 0x00;
    pub const DEVICE_FEATURE: u32 = 0x04;
    pub const DRIVER_FEATURE_SELECT: u32 = 0x08;
    pub const DRIVER_FEATURE: u32 = 0x0c;
    pub const STATUS: u32 = 0x14;
    pub const QUEUE_SELECT: u32 = 0x16;
    pub const QUEUE_SIZE: u32 = 0x18;
    pub const QUEUE_VECTOR: u32 = 0x1a;
    pub const QUEUE_ENABLE: u32 = 0x1c;
    pub const QUEUE_NOTIFY_OFF: u32 = 0x1e;
    /// The descriptor table, then the available and used rings, 8 bytes each.
    pub const QUEUE_ADDRESSES: u32 = 0x20;
    pub const LEN: u32 = 0x38;
}

mod status {
    pub const ACKNOWLEDGE: u32 = 1;
    pub const DRIVER: u32 = 2;
    pub const DRIVER_OK: u32 = 4;
    pub const FEATURES_OK: u32 = 8;
    pub const FAILED: u32 = 128;
}

const READ_ONLY: u64 = 1 << 5;
const VERSION_1: u64 = 1 << 32;
/// The device's DMA goes through the IOMMU.
const ACCESS_PLATFORM: u64 = 1 << 33;

/// Where a queue's parts are, from its start, and how much room it takes.
const RINGS: u32 = 0x200;
const DESCRIPTORS: u32 = 0;
const AVAILABLE: u32 = 0x80;
const USED: u32 = 0x100;
const HEADER: u32 = 0x200;
const STATUS_BYTE: u32 = 0x210;

const NEXT: u32 = 1;
const DEVICE_WRITES: u32 = 2;
const NO_INTERRUPT: u32 = 1;
const NO_VECTOR: u32 = 0xffff;
const IN: u32 = 0;
const OUT: u32 = 1;

/// Polls before the device is given up on. In the Miri unit tests the fake
/// device answers immediately or stays silent, so a few retries test both paths.
const PATIENCE: u32 = if cfg!(all(test, miri)) { 8 } else { 1_000_000 };
const PAGE: u32 = 4096;

/// Find the register blocks. `read` gives the 32-bit word at an offset into
/// the function's configuration page. Each block must lie within one page of
/// a register.
///
/// # Errors
/// [`Error::Layout`].
pub fn layout(read: impl Fn(u16) -> u32) -> Result<Layout, Error> {
    const HAS_LIST: u32 = 1 << 20;
    const VENDOR_SPECIFIC: u32 = 0x09;
    if read(0x04) & HAS_LIST == 0 {
        return Err(Error::Layout);
    }
    let (mut common, mut notify, mut device, mut multiplier) = (None, None, None, 0);
    let mut at = (read(0x34) & 0xfc) as u16;
    // A list cannot be longer than the space it is in.
    for _ in 0..48 {
        if at == 0 {
            break;
        }
        let head = read(at);
        // The longest of these capabilities is 20 bytes.
        if head & 0xff == VENDOR_SPECIFIC && at <= 0xec {
            let block = Block {
                bar: read(at + 4) as u8,
                offset: read(at + 8),
                len: read(at + 12),
            };
            // The first of each type is the one the device prefers.
            match head >> 24 {
                1 if common.is_none() => common = Some(block),
                2 if notify.is_none() => {
                    notify = Some(block);
                    multiplier = read(at + 16);
                }
                4 if device.is_none() => device = Some(block),
                _ => {}
            }
        }
        at = ((head >> 8) & 0xfc) as u16;
    }
    let usable = |b: Option<Block>, least: u32| {
        b.filter(|b| {
            b.bar < 6
                && b.offset.is_multiple_of(4)
                && b.len >= least
                && b.len <= PAGE
                && b.offset % PAGE <= PAGE - b.len
        })
        .ok_or(Error::Layout)
    };
    Ok(Layout {
        common: usable(common, common::LEN)?,
        notify: usable(notify, 2)?,
        // The capacity is its first eight bytes.
        device: usable(device, 8)?,
        multiplier,
    })
}

/// Reset the device, then let `configure` start it; a device it refuses is
/// told so.
fn bring_up<B: Bus, T>(
    bus: &mut B,
    configure: impl FnOnce(&mut B) -> Result<T, Error>,
) -> Result<T, Error> {
    set_status(bus, 0);
    wait(bus, |b| b.read(Area::Common, common::STATUS, 1) == 0)?;
    let started = configure(bus);
    if started.is_err() {
        set_status(bus, status::FAILED);
    }
    started
}

/// Agree on features: `required` and what every driver here requires, and
/// those of `optional` the device offers. Nothing else. Returns what was
/// taken.
fn negotiate<B: Bus>(bus: &mut B, required: u64, optional: u64) -> Result<u64, Error> {
    let mut state = status::ACKNOWLEDGE;
    set_status(bus, state);
    state |= status::DRIVER;
    set_status(bus, state);

    let mut offered = 0;
    for half in 0..2 {
        bus.write(Area::Common, common::DEVICE_FEATURE_SELECT, 4, half);
        let bits = bus.read(Area::Common, common::DEVICE_FEATURE, 4);
        offered |= u64::from(bits) << (32 * half);
    }
    let required = required | VERSION_1 | ACCESS_PLATFORM;
    if offered & required != required {
        return Err(Error::Features);
    }
    let taken = required | offered & optional;
    for half in 0..2 {
        bus.write(Area::Common, common::DRIVER_FEATURE_SELECT, 4, half);
        let bits = (taken >> (32 * half)) as u32;
        bus.write(Area::Common, common::DRIVER_FEATURE, 4, bits);
    }
    set_status(bus, state | status::FEATURES_OK);
    if bus.read(Area::Common, common::STATUS, 1) & status::FEATURES_OK == 0 {
        return Err(Error::Features);
    }
    Ok(taken)
}

/// Give the device queue `index`, of [`QUEUE`] entries, whose rings are `at`
/// bytes into the driver's pages, which it knows by `own`. Returns the
/// queue's notify register.
fn set_up_queue<B: Bus>(
    bus: &mut B,
    layout: &Layout,
    index: u16,
    at: u32,
    own: u64,
) -> Result<u32, Error> {
    bus.write(Area::Common, common::QUEUE_SELECT, 2, u32::from(index));
    // A descriptor table at address 0 means no queue.
    if own == 0 || bus.read(Area::Common, common::QUEUE_SIZE, 2) < u32::from(QUEUE) {
        return Err(Error::Queue);
    }
    bus.write(Area::Common, common::QUEUE_SIZE, 2, u32::from(QUEUE));
    bus.write(Area::Common, common::QUEUE_VECTOR, 2, NO_VECTOR);
    let notify = bus
        .read(Area::Common, common::QUEUE_NOTIFY_OFF, 2)
        .checked_mul(layout.multiplier)
        .filter(|&n| n.is_multiple_of(2) && n <= layout.notify.len - 2)
        .ok_or(Error::Queue)?;
    bus.write(Area::Queue, at + AVAILABLE, 2, NO_INTERRUPT);
    for (i, part) in [DESCRIPTORS, AVAILABLE, USED].into_iter().enumerate() {
        let register = common::QUEUE_ADDRESSES + 8 * i as u32;
        wide(bus, Area::Common, register, own + u64::from(at + part));
    }
    bus.write(Area::Common, common::QUEUE_ENABLE, 2, 1);
    Ok(notify)
}

/// The queues are set up: the device may start.
fn driver_ok<B: Bus>(bus: &mut B) {
    let all = status::ACKNOWLEDGE | status::DRIVER | status::FEATURES_OK | status::DRIVER_OK;
    set_status(bus, all);
}

/// Write descriptor `index` of the queue whose rings are `at` bytes in.
fn describe<B: Bus>(
    bus: &mut B,
    at: u32,
    index: u16,
    (address, len, flags): (u64, u32, u32),
    next: u16,
) {
    let d = at + DESCRIPTORS + 16 * u32::from(index);
    wide(bus, Area::Queue, d, address);
    bus.write(Area::Queue, d + 8, 4, len);
    bus.write(Area::Queue, d + 12, 2, flags);
    bus.write(Area::Queue, d + 14, 2, u32::from(next));
}

/// Offer the chain starting at `head` as the `made`th of its queue.
fn offer<B: Bus>(bus: &mut B, at: u32, made: &mut u16, head: u16) {
    let slot = u32::from(*made % QUEUE);
    bus.write(
        Area::Queue,
        at + AVAILABLE + 4 + 2 * slot,
        2,
        u32::from(head),
    );
    *made = made.wrapping_add(1);
    bus.write(Area::Queue, at + AVAILABLE + 2, 2, u32::from(*made));
}

/// A running block device.
#[derive(Debug)]
pub struct Blk {
    capacity: u64,
    read_only: bool,
    /// Where the device knows the queue page and the buffer.
    queue: u64,
    data: u64,
    /// The queue's notify register, in the notify block.
    notify: u32,
    /// Requests made, as the rings count them.
    made: u16,
    broken: bool,
}

fn wide<B: Bus>(bus: &mut B, area: Area, at: u32, value: u64) {
    bus.write(area, at, 4, value as u32);
    bus.write(area, at + 4, 4, (value >> 32) as u32);
}

/// Poll until `done`, a bounded number of times.
fn wait<B: Bus>(bus: &mut B, mut done: impl FnMut(&mut B) -> bool) -> Result<(), Error> {
    for _ in 0..PATIENCE {
        if done(bus) {
            return Ok(());
        }
        bus.pause();
    }
    Err(Error::Broken)
}

fn set_status<B: Bus>(bus: &mut B, value: u32) {
    bus.write(Area::Common, common::STATUS, 1, value);
}

impl Blk {
    /// Reset the device and bring it up. `queue` and `data` are the addresses
    /// the device knows the queue page and the sector buffer by; the queue
    /// page must be zero, and its address must not be.
    ///
    /// # Errors
    /// [`Error::Features`], [`Error::Queue`] or [`Error::Broken`].
    pub fn start<B: Bus>(
        bus: &mut B,
        layout: &Layout,
        queue: u64,
        data: u64,
    ) -> Result<Self, Error> {
        bring_up(bus, |bus| Self::configure(bus, layout, queue, data))
    }

    fn configure<B: Bus>(
        bus: &mut B,
        layout: &Layout,
        queue: u64,
        data: u64,
    ) -> Result<Self, Error> {
        let taken = negotiate(bus, 0, READ_ONLY)?;
        let notify = set_up_queue(bus, layout, 0, 0, queue)?;
        driver_ok(bus);

        let low = bus.read(Area::Device, 0, 4);
        let high = bus.read(Area::Device, 4, 4);
        Ok(Self {
            capacity: u64::from(high) << 32 | u64::from(low),
            read_only: taken & READ_ONLY != 0,
            queue,
            data,
            notify,
            made: 0,
            broken: false,
        })
    }

    /// Sectors on the disk.
    #[must_use]
    pub fn capacity(&self) -> u64 {
        self.capacity
    }

    /// Read `sector` into the buffer.
    ///
    /// # Errors
    /// [`Error::Range`], [`Error::Device`] or [`Error::Broken`].
    pub fn read<B: Bus>(&mut self, bus: &mut B, sector: u64) -> Result<(), Error> {
        self.request(bus, IN, sector)
    }

    /// Write the buffer to `sector`.
    ///
    /// # Errors
    /// As [`read`](Self::read), and [`Error::ReadOnly`].
    pub fn write<B: Bus>(&mut self, bus: &mut B, sector: u64) -> Result<(), Error> {
        if self.read_only {
            return Err(Error::ReadOnly);
        }
        self.request(bus, OUT, sector)
    }

    fn request<B: Bus>(&mut self, bus: &mut B, kind: u32, sector: u64) -> Result<(), Error> {
        if self.broken {
            return Err(Error::Broken);
        }
        if sector >= self.capacity {
            return Err(Error::Range);
        }
        bus.write(Area::Queue, HEADER, 4, kind);
        bus.write(Area::Queue, HEADER + 4, 4, 0);
        wide(bus, Area::Queue, HEADER + 8, sector);
        bus.write(Area::Queue, STATUS_BYTE, 1, 0xff);

        // Header, data, status: always descriptors 0 to 2.
        let into = if kind == IN { DEVICE_WRITES } else { 0 };
        let chain = [
            (self.queue + u64::from(HEADER), 16, NEXT),
            (self.data, SECTOR, NEXT | into),
            (self.queue + u64::from(STATUS_BYTE), 1, DEVICE_WRITES),
        ];
        for (i, part) in (0..).zip(chain) {
            describe(bus, 0, i, part, i + 1);
        }
        let slot = u32::from(self.made % QUEUE);
        offer(bus, 0, &mut self.made, 0);
        let made = u32::from(self.made);
        bus.write(Area::Notify, self.notify, 2, 0);

        // Until it answers, the device owns the buffers.
        self.broken = true;
        let before = u32::from(self.made.wrapping_sub(1));
        wait(bus, |b| b.read(Area::Queue, USED + 2, 2) != before)?;
        if bus.read(Area::Queue, USED + 2, 2) != made {
            return Err(Error::Broken);
        }
        let element = USED + 4 + 8 * slot;
        let id = bus.read(Area::Queue, element, 4);
        let written = bus.read(Area::Queue, element + 4, 4);
        let result = bus.read(Area::Queue, STATUS_BYTE, 1);
        // The status, and for a read the sector before it.
        let whole = if kind == IN { SECTOR + 1 } else { 1 };
        if id != 0 || written > whole || (result == 0 && written != whole) {
            return Err(Error::Broken);
        }
        self.broken = false;
        match result {
            0 => Ok(()),
            _ => Err(Error::Device),
        }
    }
}

pub mod net;
