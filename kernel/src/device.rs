//! Claimed PCI functions
//! ([ADR 0030](../../docs/adr/0030-pci-device-capability.md)). The rules on
//! which registers a driver may have are the pure `pci` crate's.

use capability::ObjectRef;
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

/// The last capability to the device is gone: switch it off and free the
/// claim.
pub fn release(object: ObjectRef) {
    let taken = {
        let mut claims = CLAIMS.lock();
        claims
            .iter_mut()
            .find(|c| c.is_some_and(|c| c.object == object.phys))
            .and_then(Option::take)
    };
    let Some(claimed) = taken else {
        return;
    };
    claimed.config.set(false);
    in_kernel_space(|space| claimed.config.unmap(space));
    let (device, f) = name(claimed.function);
    crate::info!("pci: released 00:{device:02x}.{f}");
}
