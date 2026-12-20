//! QEMU's `edu` test device, used at boot to show that the IOMMU blocks a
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

const STATUS: u64 = 0x06;
const CAPABILITIES: u64 = 0x34;
const HAS_CAPABILITIES: u16 = 1 << 4;
/// The capability ID of message-signalled interrupts.
const MSI: u8 = 0x05;
const MSI_64BIT: u16 = 1 << 7;
const MSI_ENABLE: u16 = 1;
/// A remappable format interrupt request for entry 0 of the table.
const REMAPPABLE_ENTRY_0: u32 = vtd::interrupt_address(0);
const RAISE_INTERRUPT: u64 = 0x60;
const ACKNOWLEDGE: u64 = 0x64;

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
    unmap(space, virt);
    found
}

/// Have `edu` send a message-signalled interrupt, as a remappable format
/// request for entry 0 of the interrupt remapping table. Only call this once
/// the IOMMU remaps interrupts; without that the message would mean something
/// else. `space` and `virt` are as for [`probe`]. `prepare` gets the requester
/// ID with MSI off, before programming the message. Leaves MSI off.
pub fn raise_interrupt(
    space: &mut AddressSpace,
    virt: u64,
    ecam: u64,
    prepare: impl FnOnce(u16),
) -> Option<u16> {
    let sent = send(space, virt, ecam, prepare);
    unmap(space, virt);
    sent
}

/// Leave no writable device mappings behind.
fn unmap(space: &mut AddressSpace, virt: u64) {
    for page in 0..33 {
        space.unmap(virt + page * PAGE);
    }
}

/// The device found and its registers mapped.
struct Edu {
    config: u64,
    registers: u64,
    source: u16,
}

fn find(space: &mut AddressSpace, virt: u64, ecam: u64) -> Option<Edu> {
    // Function 0 of each device on the bus.
    let (config, device) = (0..32u64).find_map(|device| {
        let page = virt + device * PAGE;
        if !map(space, page, ecam + (device << 15)) {
            return None;
        }
        // SAFETY: the page just mapped is that function's configuration space.
        (unsafe { (page as *const u32).read_volatile() } == ID).then_some((page, device))
    })?;
    // SAFETY: an aligned register in that function's mapped configuration space.
    let bar = unsafe { ((config + BAR0) as *const u32).read_volatile() };
    let registers = virt + 32 * PAGE;
    let bar = u64::from(bar & !0xf);
    if bar == 0 || crate::frame::owns(bar, PAGE) || !map(space, registers, bar) {
        return None;
    }
    Some(Edu {
        config,
        registers,
        source: (device << 3) as u16,
    })
}

fn send(space: &mut AddressSpace, virt: u64, ecam: u64, prepare: impl FnOnce(u16)) -> Option<u16> {
    let edu = find(space, virt, ecam)?;
    let config = edu.config;
    // SAFETY: every access is an aligned register inside the function's mapped
    // 4 KiB of configuration space (capability pointers are below 256) or its
    // mapped registers. The only interrupt raised is a remappable request,
    // which the caller has the IOMMU check against entry zero.
    unsafe {
        let read16 = |at: u64| ((config + at) as *const u16).read_volatile();
        let write16 = |at: u64, v: u16| ((config + at) as *mut u16).write_volatile(v);
        let write32 = |at: u64, v: u32| ((config + at) as *mut u32).write_volatile(v);
        if read16(STATUS) & HAS_CAPABILITIES == 0 {
            return None;
        }
        let mut at = u64::from(read16(CAPABILITIES) & 0xfc);
        let mut steps = 0;
        while at != 0 && read16(at) as u8 != MSI {
            at = u64::from(read16(at) >> 8) & 0xfc;
            steps += 1;
            if steps == 48 {
                return None;
            }
        }
        if at == 0 {
            return None;
        }
        let control = read16(at + 2);
        write16(at + 2, control & !MSI_ENABLE);
        prepare(edu.source);
        let data = if control & MSI_64BIT != 0 {
            write32(at + 8, 0);
            at + 12
        } else {
            at + 8
        };
        write32(at + 4, REMAPPABLE_ENTRY_0);
        write16(data, 0);
        let command = read16(COMMAND);
        write16(COMMAND, command | (MEMORY_SPACE | BUS_MASTER) as u16);
        write16(at + 2, control | MSI_ENABLE);
        ((edu.registers + RAISE_INTERRUPT) as *mut u32).write_volatile(1);
        ((edu.registers + ACKNOWLEDGE) as *mut u32).write_volatile(1);
        write16(at + 2, control & !MSI_ENABLE);
        write16(COMMAND, command & !(BUS_MASTER as u16));
    }
    Some(edu.source)
}

fn run(space: &mut AddressSpace, virt: u64, ecam: u64, hhdm: u64) -> Option<Probe> {
    let Edu {
        config,
        registers,
        source,
    } = find(space, virt, ecam)?;
    // SAFETY: an aligned register in the function's mapped configuration space.
    let command = unsafe { ((config + COMMAND) as *const u32).read_volatile() } & 0xffff;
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
        source,
        target,
        finished,
        unchanged,
    })
}
