//! Claimed PCI functions
//! ([ADR 0030](../../docs/adr/0030-pci-device-capability.md)). The rules on
//! which registers a driver may have are the pure `pci` crate's.

use capability::{Capability, DmaMapping, ObjectKind, ObjectRef, Rights};
use hal::pci_function::ConfigPage;
use hal::sync::SpinLock;
use pci::{Bar, Span};

use crate::cspace::Registry;
use crate::KERNEL_SPACE;

/// How many functions can be claimed at once.
const MAX_CLAIMS: usize = 8;
/// Kernel virtual addresses of claimed functions' configuration pages, one per
/// claim slot, and one more for looking.
const CONFIG_VA: u64 = 0xffff_fe00_0030_0000;
const PAGE: u64 = hal::paging::PAGE;
/// The base class of bridges.
const BRIDGE: u32 = 0x06;
/// The interrupt controllers, HPET and their neighbours.
const PLATFORM: core::ops::Range<u64> = 0xfec0_0000..0xff00_0000;

/// A claimed function.
#[derive(Clone, Copy)]
struct Claimed {
    /// The PciDevice object's memory.
    object: u64,
    function: u64,
    config: ConfigPage,
    bars: [Bar; 6],
    hidden: Option<[Span; 2]>,
}

/// Pages of Untyped memory a PciDevice takes: its second-level tables, top
/// first.
pub const TABLE_PAGES: u64 = 4;
/// Pages of a device's DMA window: what one leaf table covers.
const WINDOW_PAGES: u64 = 512;

/// How often each claim slot has been released, which dates DMA records.
static GENERATIONS: SpinLock<[u32; MAX_CLAIMS]> = SpinLock::new([0; MAX_CLAIMS]);

/// A leaf lock but for `KERNEL_SPACE`, taken under `CSPACES`.
static CLAIMS: SpinLock<[Option<Claimed>; MAX_CLAIMS]> = SpinLock::new([None; MAX_CLAIMS]);

/// A function that may be claimed.
pub struct Claim {
    function: u64,
}

fn in_kernel_space<T>(f: impl FnOnce(&mut hal::paging::AddressSpace) -> T) -> T {
    hal::cpu::without_interrupts(|| {
        let mut space = KERNEL_SPACE.lock();
        f(space.as_mut().expect("device: the kernel space"))
    })
}

fn map_config(slot: usize, function: u64) -> Option<ConfigPage> {
    let (start, len) = crate::pci::bounds()?;
    let offset = function.checked_mul(PAGE).filter(|&o| o < len)?;
    let virt = CONFIG_VA + slot as u64 * PAGE;
    in_kernel_space(|space| ConfigPage::map(space, virt, start + offset))
}

fn name(function: u64) -> (u64, u64) {
    (function >> 3, function & 7)
}

/// Whether `function` may be claimed now.
pub fn check(reg: &Registry, function: u64) -> Option<Claim> {
    if !crate::iommu::confined() {
        crate::info!("pci: claim refused, devices are not confined");
        return None;
    }
    // Bus 0 only: nothing behind a bridge.
    if function >= 256
        || CLAIMS
            .lock()
            .iter()
            .flatten()
            .any(|c| c.function == function)
    {
        return None;
    }
    let config = map_config(MAX_CLAIMS, function)?;
    let ids = config.read(0x00);
    let class = config.read(0x08) >> 24;
    let header = (config.read(0x0c) >> 16) & 0x7f;
    let ordinary = ids & 0xffff != 0xffff && header == 0 && class != BRIDGE;
    // Nobody may still hold a page of its registers from an earlier claim.
    let free = ordinary && {
        config.quiet();
        let held = config.bars().iter().any(|b| match *b {
            Bar::Memory { base, size, .. } => reg
                .find_reference(base, base.saturating_add(size))
                .is_some(),
            Bar::Other => false,
        });
        !held
    };
    in_kernel_space(|space| config.unmap(space));
    free.then_some(Claim { function })
}

/// Claim the function as the PciDevice `object`, switched off.
pub fn claim(object: ObjectRef, claim: Claim) -> Option<()> {
    let function = claim.function;
    let slot = CLAIMS.lock().iter().position(Option::is_none)?;
    let config = map_config(slot, function)?;
    config.quiet();
    let bars = config.bars();
    let Ok(hidden) = pci::msix(|at| config.read(at)) else {
        in_kernel_space(|space| config.unmap(space));
        return None;
    };
    // Empty tables, each naming the next, then the device's context entry.
    let levels = u64::from(crate::iommu::levels());
    for i in 0..TABLE_PAGES {
        crate::iommu::write_table(object.phys + i * PAGE, &[0; 512]);
    }
    for i in 0..levels - 1 {
        let next = object.phys + (i + 1) * PAGE;
        crate::iommu::write_table(object.phys + i * PAGE, &[vtd::page_entry(next, true)]);
    }
    crate::iommu::set_context(function, Some((object.phys, slot as u16 + 1)));
    CLAIMS.lock()[slot] = Some(Claimed {
        object: object.phys,
        function,
        config,
        bars,
        hidden,
    });
    let (device, f) = name(function);
    crate::info!("pci: claimed 00:{device:02x}.{f}");
    Some(())
}

fn find(object: ObjectRef) -> Option<Claimed> {
    CLAIMS
        .lock()
        .iter()
        .flatten()
        .find(|c| c.object == object.phys)
        .copied()
}

/// The active edu function, if this claim matches the source probed at boot.
pub fn edu_msi(object: ObjectRef, source: u16) -> Option<hal::pci_function::EduMsi> {
    let claim = find(object)?;
    if claim.function != u64::from(source) {
        return None;
    }
    hal::pci_function::EduMsi::find(claim.config)
}

/// The physical page `offset` bytes into register `bar`, if a driver may map
/// it.
pub fn page(object: ObjectRef, bar: u64, offset: u64) -> Option<u64> {
    let claimed = find(object)?;
    let phys = pci::register_page(&claimed.bars, claimed.hidden, bar, offset)?;
    let (ecam, len) = crate::pci::bounds()?;
    // Firmware chose the address; still refuse one that is not a device's.
    let forbidden = PLATFORM.contains(&phys)
        || (ecam..ecam + len).contains(&phys)
        || crate::iommu::covers(phys)
        || crate::pci::touches_ram(crate::boot::info(), phys, PAGE);
    (!forbidden).then_some(phys)
}

/// Switch the device on or off.
pub fn set(object: ObjectRef, on: bool) -> Option<()> {
    find(object)?.config.set(on);
    Some(())
}

fn leaf(object: u64) -> u64 {
    object + (u64::from(crate::iommu::levels()) - 1) * PAGE
}

fn slot_of(object: ObjectRef) -> Option<usize> {
    CLAIMS
        .lock()
        .iter()
        .position(|c| c.is_some_and(|c| c.object == object.phys))
}

/// Why a frame was not mapped for a device.
pub enum MapError {
    /// The address is not a page of the window.
    Address,
    /// Something is mapped there.
    Occupied,
}

/// Let the device reach the page at physical `frame` at `address`, and return
/// the record for the Frame capability.
pub fn map_dma(
    object: ObjectRef,
    address: u64,
    frame: u64,
    write: bool,
) -> Result<DmaMapping, MapError> {
    let claim = slot_of(object).ok_or(MapError::Address)?;
    let page = address / PAGE;
    if !address.is_multiple_of(PAGE) || page >= WINDOW_PAGES {
        return Err(MapError::Address);
    }
    let at = leaf(object.phys) + page * 8;
    let mut now = [0; 8];
    hal::object::read_phys(at, crate::ipc::hhdm(), &mut now);
    if u64::from_le_bytes(now) != 0 {
        return Err(MapError::Occupied);
    }
    crate::iommu::write_table(at, &[vtd::page_entry(frame, write)]);
    crate::iommu::invalidate();
    Ok(DmaMapping {
        claim: claim as u8,
        generation: GENERATIONS.lock()[claim],
        page: page as u16,
    })
}

/// The DMA mapping `cap` records, if its device is still claimed.
pub fn dma_mapping(cap: &Capability<ObjectRef>) -> Option<(DmaMapping, u64)> {
    if cap.object.kind != ObjectKind::Frame {
        return None;
    }
    let m = DmaMapping::unpack(cap.badge)?;
    let slot = usize::from(m.claim);
    let claimed = (*CLAIMS.lock().get(slot)?)?;
    (GENERATIONS.lock()[slot] == m.generation).then_some((m, claimed.object))
}

/// Undo the DMA mapping `cap` records, if any. The device can no longer reach
/// the frame once this returns.
pub fn unmap_dma(cap: &Capability<ObjectRef>) {
    let Some((m, object)) = dma_mapping(cap) else {
        return;
    };
    let at = leaf(object) + u64::from(m.page) * 8;
    crate::iommu::write_table(at, &[0]);
    crate::iommu::invalidate();
}

/// Whether `rights` are ones a device can be given.
pub fn dma_rights(rights: Rights) -> bool {
    rights == Rights::READ || rights == Rights::READ | Rights::WRITE
}

/// The last capability to the device is gone: switch it off, take away its
/// memory and free the claim.
pub fn release(object: ObjectRef) {
    let taken = {
        let mut claims = CLAIMS.lock();
        claims
            .iter_mut()
            .enumerate()
            .find(|(_, c)| c.is_some_and(|c| c.object == object.phys))
            .and_then(|(i, c)| c.take().map(|c| (i, c)))
    };
    let Some((slot, claimed)) = taken else {
        return;
    };
    claimed.config.set(false);
    crate::iommu::set_context(claimed.function, None);
    {
        let mut generations = GENERATIONS.lock();
        generations[slot] = (generations[slot] + 1) % DmaMapping::GENERATIONS;
    }
    in_kernel_space(|space| claimed.config.unmap(space));
    let (device, f) = name(claimed.function);
    crate::info!("pci: released 00:{device:02x}.{f}");
}
