#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The disk driver
//! ([ADR 0031](../../../docs/adr/0031-virtio-blk-server.md)): a server for one
//! virtio block device. It signals 1 once the device is up (2 if it will not
//! drive it), then moves one sector per request between the disk and the start
//! of the page it shares with its client. When its endpoint is taken away it
//! signals 0x100 and exits.

use core::fmt::{self, Write};

use server::{serve, Port, Reply};
use sys::{kind_code, label, ObjectKind, Rights, SysError, MSG_REGISTERS};
use virtio::{protocol, Area, Blk, Block, Bus, Error, Layout};

/// Its slots: the Notification it reports on, its endpoint, its device, that
/// function's configuration page, its own address space and CNode, memory of
/// its own and the shared page.
const DONE: u64 = 1;
const REQUESTS: u64 = 2;
const DEVICE: u64 = 4;
const CONFIG: u64 = 5;
const SPACE: u64 = 6;
const CNODE: u64 = 7;
const MEMORY: u64 = 8;
const SHARED: u64 = 9;
/// Empty slots: three register pages, the queue page and the device's copy.
const REGISTERS: u64 = 10;
const QUEUE: u64 = 13;
const QUEUE_COPY: u64 = 14;

/// Where it maps them, under the same page table as its image.
const CONFIG_AT: u64 = 0x5f_0000;
const REGISTERS_AT: u64 = 0x5f_1000;
const QUEUE_AT: u64 = 0x5f_4000;
/// Where the device finds the queue page and the shared page. Not 0: a queue
/// there is none.
const QUEUE_DMA: u64 = 0x1000;
const SHARED_DMA: u64 = 0x2000;
const PAGE: u32 = 4096;

fn rights(r: Rights) -> u64 {
    u64::from(r.bits())
}

fn map(slot: u64, at: u64, r: Rights) -> Result<(), SysError> {
    let args = [slot, at, rights(r)];
    sys::invoke(SPACE, label::ADDRESS_SPACE_MAP_FRAME, &args).map(|_| ())
}

/// The mapped register blocks and queue.
struct Mapped {
    common: u64,
    notify: u64,
    device: u64,
}

impl Mapped {
    fn address(&self, area: Area, at: u32) -> u64 {
        let base = match area {
            Area::Common => self.common,
            Area::Notify => self.notify,
            Area::Device => self.device,
            Area::Queue => QUEUE_AT,
        };
        base + u64::from(at)
    }
}

impl Bus for Mapped {
    fn read(&mut self, area: Area, at: u32, width: u8) -> u32 {
        sys::read_sized(self.address(area, at), width)
    }

    fn write(&mut self, area: Area, at: u32, width: u8, value: u32) {
        sys::write_sized(self.address(area, at), width, value);
    }

    fn pause(&mut self) {
        sys::yield_now();
    }
}

/// Map the page of registers holding `block` as the `index`th, and return
/// where the block starts.
fn registers(block: Block, index: u64) -> Result<u64, SysError> {
    let page = u64::from(block.offset / PAGE * PAGE);
    let args = [u64::from(block.bar), page, REGISTERS + index];
    sys::invoke(DEVICE, label::PCI_DEVICE_FRAME, &args)?;
    let at = REGISTERS_AT + index * u64::from(PAGE);
    map(REGISTERS + index, at, Rights::READ | Rights::WRITE)?;
    Ok(at + u64::from(block.offset % PAGE))
}

fn give(slot: u64, address: u64) -> Result<(), SysError> {
    let args = [slot, address, rights(Rights::READ | Rights::WRITE)];
    sys::invoke(DEVICE, label::PCI_DEVICE_MAP_DMA, &args).map(|_| ())
}

/// Why the device was not brought up.
enum Failed {
    Kernel(SysError),
    Device(Error),
}

impl From<SysError> for Failed {
    fn from(e: SysError) -> Self {
        Self::Kernel(e)
    }
}

impl From<Error> for Failed {
    fn from(e: Error) -> Self {
        Self::Device(e)
    }
}

/// A line built on the stack.
struct Line {
    buf: [u8; 64],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

fn start() -> Result<(Mapped, Blk), Failed> {
    map(CONFIG, CONFIG_AT, Rights::READ)?;
    let layout: Layout = virtio::layout(|at| sys::read_device(CONFIG_AT + u64::from(at & 0xffc)))?;
    sys::invoke(DEVICE, label::PCI_DEVICE_SET, &[1])?;

    // A new frame is zero, as the queue must be. The device gets a copy of
    // the capability: one capability maps once.
    let args = [kind_code(ObjectKind::Frame), 1, QUEUE];
    sys::invoke(MEMORY, label::UNTYPED_RETYPE, &args)?;
    let rw = Rights::READ | Rights::WRITE;
    let args = [QUEUE, QUEUE_COPY, rights(rw)];
    sys::invoke(CNODE, label::CNODE_COPY, &args)?;
    map(QUEUE, QUEUE_AT, rw)?;
    give(QUEUE_COPY, QUEUE_DMA)?;
    give(SHARED, SHARED_DMA)?;

    let mut bus = Mapped {
        common: registers(layout.common, 0)?,
        notify: registers(layout.notify, 1)?,
        device: registers(layout.device, 2)?,
    };
    let blk = Blk::start(&mut bus, &layout, QUEUE_DMA, SHARED_DMA)?;
    Ok((bus, blk))
}

fn main() -> ! {
    let signal = |bits| sys::invoke(DONE, label::NOTIFICATION_SIGNAL, &[bits]);
    let (mut bus, mut blk) = match start() {
        Ok(up) => up,
        Err(e) => {
            let mut line = Line {
                buf: [0; 64],
                len: 0,
            };
            let _ = match e {
                Failed::Kernel(e) => writeln!(line, "disk: a kernel call failed: {e:?}"),
                Failed::Device(e) => writeln!(line, "disk: unusable device: {e:?}"),
            };
            let _ = sys::write(sys::CONSOLE, &line.buf[..line.len]);
            let _ = signal(2);
            sys::exit()
        }
    };
    let _ = signal(1);
    let why = serve(&mut Port(REQUESTS), |request| {
        let sector = request.mr[0];
        let done = match request.info.label() {
            protocol::CAPACITY => Ok(()),
            protocol::READ => blk.read(&mut bus, sector),
            protocol::WRITE => blk.write(&mut bus, sector),
            _ => Err(Error::Device),
        };
        let outcome = match done {
            Ok(()) => protocol::DONE,
            Err(Error::Range) => protocol::OUT_OF_RANGE,
            Err(_) => protocol::FAILED,
        };
        let mut reply = [0; MSG_REGISTERS];
        reply[0] = outcome;
        reply[1] = blk.capacity();
        Reply::words(reply)
    });
    // The device may not be left able to reach memory.
    let _ = sys::invoke(DEVICE, label::PCI_DEVICE_SET, &[0]);
    if why == SysError::Revoked {
        let _ = signal(0x100);
    }
    sys::exit()
}

sys::entry!(main);
