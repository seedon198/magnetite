//! Blocking all DMA at boot
//! ([ADR 0028](../../docs/adr/0028-iommu-default-deny.md)). The firmware table
//! is parsed by the pure `acpi` crate, and the hardware is `hal`'s.

use boot_info::BootInfo;
use hal::vtd::Unit;

use crate::KERNEL_SPACE;

/// Kernel virtual addresses of the units' register windows.
const UNITS_VA: u64 = 0xffff_fe00_0010_0000;
/// And of the pages the DMA check uses.
const PROBE_VA: u64 = 0xffff_fe00_0020_0000;

/// Turn on every remapping unit with nothing mapped. Without one, or if any
/// fails, no capability that allows DMA may be given out.
pub fn init(boot_info: &BootInfo) {
    const NONE: &str = "no DMA capability will be given out";
    let Some(rsdp) = boot_info.rsdp else {
        crate::info!("iommu: none; {NONE}");
        return;
    };
    let read = |at, buf: &mut [u8]| crate::pci::read(boot_info, at, buf);
    let dmar = match acpi::find_dmar(rsdp, read) {
        Ok(dmar) => dmar,
        Err(acpi::Error::NoDmar) => {
            crate::info!("iommu: none; {NONE}");
            return;
        }
        Err(e) => {
            crate::warn!("iommu: unusable DMAR table ({e:?}); {NONE}");
            return;
        }
    };
    for (first, last) in dmar.reserved() {
        crate::info!("iommu: reserved range {first:#x} to {last:#x} stays blocked");
    }

    let mut units = [None; acpi::MAX_UNITS];
    let mut failed = false;
    for (i, (&phys, slot)) in dmar.units().iter().zip(&mut units).enumerate() {
        match block(boot_info, UNITS_VA + i as u64 * hal::vtd::WINDOW, phys) {
            Ok(unit) => *slot = Some(unit),
            Err(e) => {
                crate::warn!("iommu: unit at {phys:#x} failed ({e:?})");
                failed = true;
            }
        }
    }
    if failed {
        crate::warn!("iommu: DMA is not fully blocked; {NONE}");
        return;
    }
    crate::info!(
        "iommu: translation on, all DMA blocked ({} unit(s))",
        dmar.units().len()
    );
    check(boot_info, &units);
}

fn block(boot_info: &BootInfo, virt: u64, phys: u64) -> Result<Unit, hal::vtd::Error> {
    if crate::pci::touches_ram(boot_info, phys, hal::vtd::WINDOW) {
        return Err(hal::vtd::Error::Absent);
    }
    let unit = hal::cpu::without_interrupts(|| {
        let mut space = KERNEL_SPACE.lock();
        Unit::map(space.as_mut().ok_or(hal::vtd::Error::Map)?, virt, phys)
    })?;
    unit.block_all(boot_info.hhdm_offset)?;
    Ok(unit)
}

/// If QEMU's `edu` device is there, have it attempt a DMA and require that the
/// IOMMU stopped it.
fn check(boot_info: &BootInfo, units: &[Option<Unit>]) {
    let Some((ecam, _)) = crate::pci::bounds() else {
        return;
    };
    // Faults from before this check are not its evidence.
    for unit in units.iter().flatten() {
        while unit.take_fault().is_some() {}
    }
    let probe = hal::cpu::without_interrupts(|| {
        let mut space = KERNEL_SPACE.lock();
        hal::edu::probe(space.as_mut()?, PROBE_VA, ecam, boot_info.hhdm_offset)
    });
    let Some(probe) = probe else {
        return;
    };
    assert!(probe.finished, "iommu: the test device did not finish");
    assert!(probe.unchanged, "iommu: a test DMA reached memory");
    let fault = units
        .iter()
        .flatten()
        .find_map(Unit::take_fault)
        .expect("iommu: no fault recorded for the test DMA");
    assert!(
        fault.source == probe.source && fault.write && fault.address == probe.target,
        "iommu: the recorded fault is not the test DMA's: {fault:?}"
    );
    crate::info!(
        "iommu: blocked a test DMA from device 00:{:02x}.0 (reason {})",
        fault.source >> 3,
        fault.reason
    );
}
