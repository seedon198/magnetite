//! QEMU's `edu` test device, used once at boot to show that the IOMMU blocks a
//! real DMA ([ADR 0028](../../docs/adr/0028-iommu-default-deny.md)). Nothing
//! happens unless the device is present.

use crate::paging::{AddressSpace, Flags, PAGE};

/// Vendor 0x1234, device 0x11e8.
const ID: u32 = 0x11e8_1234;
const COMMAND: u64 = 0x04;
const BAR0: u64 = 0x10;
const MEMORY_SPACE: u32 = 1 << 1;
const BUS_MASTER: u32 = 1 << 2;

const DMA_SOURCE: u64 = 0x80;
const DMA_DESTINATION: u64 = 0x88;
const DMA_COUNT: u64 = 0x90;
const DMA_COMMAND: u64 = 0x98;
/// Start, copying from the device to memory.
const TO_MEMORY: u64 = 0b11;
/// The device's own buffer, as its DMA addresses name it.
const BUFFER: u64 = 0x4_0000;

const PATTERN: u8 = 0xa5;
const SPINS: u32 = 50_000_000;

/// What happened to a DMA `edu` was told to make.
#[derive(Debug, Clone, Copy)]
pub struct Probe {
    /// The device, as a fault record names it.
    pub source: u16,
    /// The page it was told to write.
    pub target: u64,
    /// Whether the device said it had finished.
    pub finished: bool,
    /// Whether the page still holds what the kernel put there.
    pub unchanged: bool,
}

fn map(space: &mut AddressSpace, virt: u64, phys: u64) -> bool {
    space
        .map(
            virt,
            phys,
            Flags::WRITABLE | Flags::NO_EXECUTE | Flags::NO_CACHE | Flags::WRITE_THROUGH,
        )
        .is_ok()
}

/// Look for `edu` on the first bus of the configuration space at `ecam` and,
/// if it is there, have it write to a page of the kernel's. `space` must be
/// the active address space, and `virt` the start of 33 unused pages of its
/// higher half.
pub fn probe(space: &mut AddressSpace, virt: u64, ecam: u64, hhdm: u64) -> Option<Probe> {
    let found = run(space, virt, ecam, hhdm);
    // Leave no writable device mappings behind.
    for page in 0..33 {
        space.unmap(virt + page * PAGE);
    }
    found
}

fn run(space: &mut AddressSpace, virt: u64, ecam: u64, hhdm: u64) -> Option<Probe> {
    // Function 0 of each device on the bus.
    let (config, device) = (0..32u64).find_map(|device| {
        let page = virt + device * PAGE;
        if !map(space, page, ecam + (device << 15)) {
            return None;
        }
        // SAFETY: the page just mapped is that function's configuration space.
        (unsafe { (page as *const u32).read_volatile() } == ID).then_some((page, device))
    })?;
    // SAFETY: aligned registers in that function's mapped configuration space.
    let (command, bar) = unsafe {
        (
            ((config + COMMAND) as *const u32).read_volatile() & 0xffff,
            ((config + BAR0) as *const u32).read_volatile(),
        )
    };
    let registers = virt + 32 * PAGE;
    let bar = u64::from(bar & !0xf);
    if bar == 0 || crate::frame::owns(bar, PAGE) || !map(space, registers, bar) {
        return None;
    }
    let frame = crate::frame::alloc_frame()?;
    let target = frame.addr();
    let words = (hhdm + target) as *mut u8;
    // SAFETY: the frame was just allocated, so only this function uses it.
    unsafe { words.write_bytes(PATTERN, PAGE as usize) };

    // SAFETY: the registers are the device's, mapped uncached; the command
    // register is written with the status half (write-one-to-clear) zero. The
    // only DMA the device is told to make targets the frame owned above.
    let finished = unsafe {
        let command_register = (config + COMMAND) as *mut u32;
        command_register.write_volatile(command | MEMORY_SPACE | BUS_MASTER);
        let set =
            |offset: u64, value: u64| ((registers + offset) as *mut u64).write_volatile(value);
        set(DMA_SOURCE, BUFFER);
        set(DMA_DESTINATION, target);
        set(DMA_COUNT, 64);
        set(DMA_COMMAND, TO_MEMORY);
        let status = (registers + DMA_COMMAND) as *const u64;
        let finished = (0..SPINS).any(|_| status.read_volatile() & 1 == 0);
        command_register.write_volatile(command & !BUS_MASTER);
        finished
    };
    // SAFETY: as above; read volatile, since a device may have written it.
    let unchanged = (0..PAGE as usize).all(|i| unsafe { words.add(i).read_volatile() } == PATTERN);
    // A device that has not finished might still write the page: keep it.
    if finished {
        crate::frame::free_frame(frame);
    }
    Some(Probe {
        source: (device << 3) as u16,
        target,
        finished,
        unchanged,
    })
}
