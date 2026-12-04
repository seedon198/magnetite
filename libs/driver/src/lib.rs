#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! What the virtio driver servers share
//! ([ADR 0031](../../docs/adr/0031-virtio-blk-server.md),
//! [ADR 0032](../../docs/adr/0032-virtio-net-server.md)): the slots the root
//! server fills for them, and reaching their device. It is all system calls;
//! what can be tested on the host is in `virtio`.

use core::fmt::{self, Write};

use sys::{kind_code, label, ObjectKind, Rights, SysError};
use virtio::{Area, Block, Bus, Error, Layout};

/// The Notification a driver reports on.
pub const DONE: u64 = 1;
/// The endpoint it serves.
pub const REQUESTS: u64 = 2;
/// Its `PciDevice`.
pub const DEVICE: u64 = 4;
/// Its function's configuration page.
pub const CONFIG: u64 = 5;
/// Its own address space and CNode, and memory of its own.
pub const SPACE: u64 = 6;
/// Its own CNode.
pub const CNODE: u64 = 7;
/// Memory of its own.
pub const MEMORY: u64 = 8;
/// The page it shares with its client.
pub const SHARED: u64 = 9;
/// Three empty slots for register pages.
const REGISTERS: u64 = 10;
/// The first slot a driver may use for its own pages.
pub const FREE: u64 = 13;
/// Slots a driver's CNode needs.
pub const CNODE_SLOTS: u64 = 32;

/// Where it maps what, under the same page table as its image.
const CONFIG_AT: u64 = 0x5f_0000;
const REGISTERS_AT: u64 = 0x5f_1000;
const OWN_AT: u64 = 0x5f_4000;
const SHARED_AT: u64 = 0x5f_a000;
/// Where its device finds its own pages. Not 0: a queue there is none.
pub const OWN_DMA: u64 = 0x1000;
/// Bytes in a page.
pub const PAGE: u64 = 4096;

/// Why a device was not brought up.
#[derive(Debug, Clone, Copy)]
pub enum Failed {
    /// A system call failed.
    Kernel(SysError),
    /// The device, or what it says about itself.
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
    buf: [u8; 80],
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

/// Say on the console why the driver `name` did not start.
pub fn report(name: &str, why: Failed) {
    let mut line = Line {
        buf: [0; 80],
        len: 0,
    };
    let _ = match why {
        Failed::Kernel(e) => writeln!(line, "{name}: a kernel call failed: {e:?}"),
        Failed::Device(e) => writeln!(line, "{name}: unusable device: {e:?}"),
    };
    let _ = sys::write(sys::CONSOLE, &line.buf[..line.len]);
}

fn rights(r: Rights) -> u64 {
    u64::from(r.bits())
}

fn map(slot: u64, at: u64, r: Rights) -> Result<(), SysError> {
    let args = [slot, at, rights(r)];
    sys::invoke(SPACE, label::ADDRESS_SPACE_MAP_FRAME, &args).map(|_| ())
}

/// Let the device reach the Frame in `slot` at `address`.
///
/// # Errors
/// The kernel's.
pub fn give(slot: u64, address: u64) -> Result<(), SysError> {
    let args = [slot, address, rights(Rights::READ | Rights::WRITE)];
    sys::invoke(DEVICE, label::PCI_DEVICE_MAP_DMA, &args).map(|_| ())
}

/// The device's registers and the memory the driver reaches, mapped.
#[derive(Debug, Clone, Copy)]
pub struct Window {
    common: u64,
    notify: u64,
    device: u64,
}

impl Window {
    fn address(&self, area: Area, at: u32) -> u64 {
        let base = match area {
            Area::Common => self.common,
            Area::Notify => self.notify,
            Area::Device => self.device,
            Area::Queue => OWN_AT,
            Area::Shared => SHARED_AT,
        };
        base + u64::from(at)
    }
}

impl Bus for Window {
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
    let offset = u64::from(block.offset);
    let page = offset / PAGE * PAGE;
    let args = [u64::from(block.bar), page, REGISTERS + index];
    sys::invoke(DEVICE, label::PCI_DEVICE_FRAME, &args)?;
    let at = REGISTERS_AT + index * PAGE;
    map(REGISTERS + index, at, Rights::READ | Rights::WRITE)?;
    Ok(at + offset % PAGE)
}

/// Find the device's register blocks, switch it on and map them.
///
/// # Errors
/// [`Failed`].
pub fn open() -> Result<(Layout, Window), Failed> {
    map(CONFIG, CONFIG_AT, Rights::READ)?;
    let layout = virtio::layout(|at| sys::read_device(CONFIG_AT + u64::from(at & 0xffc)))?;
    sys::invoke(DEVICE, label::PCI_DEVICE_SET, &[1])?;
    let window = Window {
        common: registers(layout.common, 0)?,
        notify: registers(layout.notify, 1)?,
        device: registers(layout.device, 2)?,
    };
    Ok((layout, window))
}

/// Make `pages` zeroed pages of the driver's own, for [`Area::Queue`], and
/// give them to the device from [`OWN_DMA`] on. They take the slots from
/// [`FREE`], two each: one capability maps once, so the device gets a copy.
///
/// # Errors
/// The kernel's.
pub fn own_pages(pages: u64) -> Result<(), SysError> {
    let rw = Rights::READ | Rights::WRITE;
    for i in 0..pages {
        let (frame, copy) = (FREE + 2 * i, FREE + 2 * i + 1);
        let args = [kind_code(ObjectKind::Frame), 1, frame];
        sys::invoke(MEMORY, label::UNTYPED_RETYPE, &args)?;
        sys::invoke(CNODE, label::CNODE_COPY, &[frame, copy, rights(rw)])?;
        map(frame, OWN_AT + i * PAGE, rw)?;
        give(copy, OWN_DMA + i * PAGE)?;
    }
    Ok(())
}

/// Map the shared page, for [`Area::Shared`].
///
/// # Errors
/// The kernel's.
pub fn map_shared() -> Result<(), SysError> {
    map(SHARED, SHARED_AT, Rights::READ | Rights::WRITE)
}

/// Switch the device off, so it can no longer reach memory.
pub fn close() {
    let _ = sys::invoke(DEVICE, label::PCI_DEVICE_SET, &[0]);
}
