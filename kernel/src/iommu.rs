//! Blocking all DMA at boot
//! ([ADR 0028](../../docs/adr/0028-iommu-default-deny.md)). The firmware table
//! is parsed by the pure `acpi` crate, and the hardware is `hal`'s.

use core::sync::atomic::{AtomicBool, Ordering};

use boot_info::BootInfo;
use hal::sync::SpinLock;
use hal::vtd::Unit;

use crate::KERNEL_SPACE;

/// Kernel virtual addresses of the units' register windows.
const UNITS_VA: u64 = 0xffff_fe00_0010_0000;
/// And of the pages the DMA check uses.
const PROBE_VA: u64 = 0xffff_fe00_0020_0000;

/// Whether devices can reach neither memory nor the CPU without being given
/// the means (ADR 0029).
static CONFINED: AtomicBool = AtomicBool::new(false);

/// Where the units' registers are: (start, length) of each, for what must
/// never be given to a driver.
static UNITS: SpinLock<[Option<u64>; acpi::MAX_UNITS]> = SpinLock::new([None; acpi::MAX_UNITS]);

/// Whether the page at `phys` is a remapping unit's.
pub fn covers(phys: u64) -> bool {
    UNITS
        .lock()
        .iter()
        .flatten()
        .any(|&base| (base..base + hal::vtd::WINDOW).contains(&phys))
}

/// The one answer every grant of DMA must check first.
pub fn confined() -> bool {
    CONFINED.load(Ordering::Relaxed)
}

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
    for (slot, &phys) in UNITS.lock().iter_mut().zip(dmar.units()) {
        *slot = Some(phys);
    }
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
    check_dma(boot_info, &units);

    if block_interrupts(boot_info, &dmar, &units) {
        check_interrupt(&units);
        CONFINED.store(true, Ordering::Relaxed);
    }
    if confined() {
        crate::info!("iommu: devices are confined");
    } else {
        crate::info!("iommu: devices are not confined; {NONE}");
    }
}

/// Block every device interrupt, if the platform and every unit can.
fn block_interrupts(boot_info: &BootInfo, dmar: &acpi::Dmar, units: &[Option<Unit>]) -> bool {
    if !dmar.interrupt_remapping() {
        crate::info!("iommu: the platform has no interrupt remapping");
        return false;
    }
    for unit in units.iter().flatten() {
        if let Err(e) = unit.block_interrupts(boot_info.hhdm_offset) {
            crate::warn!("iommu: interrupts are not blocked ({e:?})");
            return false;
        }
    }
    crate::info!("iommu: interrupt remapping on, all device interrupts blocked");
    true
}

fn block(boot_info: &BootInfo, virt: u64, phys: u64) -> Result<Unit, hal::vtd::Error> {
    if crate::pci::touches_ram(boot_info, phys, hal::vtd::WINDOW) {
        return Err(hal::vtd::Error::Absent);
    }
    let mut unit = hal::cpu::without_interrupts(|| {
        let mut space = KERNEL_SPACE.lock();
        Unit::map(space.as_mut().ok_or(hal::vtd::Error::Map)?, virt, phys)
    })?;
    unit.block_all(boot_info.hhdm_offset)?;
    Ok(unit)
}

/// Forget recorded faults, so that the next is a check's own evidence.
fn clear_faults(units: &[Option<Unit>]) {
    for unit in units.iter().flatten() {
        while unit.take_fault().is_some() {}
    }
}

/// If QEMU's `edu` device is there, have it raise an interrupt and require
/// that the IOMMU stopped it.
fn check_interrupt(units: &[Option<Unit>]) {
    /// Fault reason: the interrupt table entry is not present.
    const NOT_PRESENT: u8 = 0x22;

    let Some((ecam, _)) = crate::pci::bounds() else {
        return;
    };
    clear_faults(units);
    let source = hal::cpu::without_interrupts(|| {
        let mut space = KERNEL_SPACE.lock();
        hal::edu::raise_interrupt(space.as_mut()?, PROBE_VA, ecam)
    });
    let Some(source) = source else {
        return;
    };
    let fault = units
        .iter()
        .flatten()
        .find_map(Unit::take_fault)
        .expect("iommu: no fault recorded for the test interrupt");
    assert!(
        fault.source == source && fault.reason == NOT_PRESENT,
        "iommu: the recorded fault is not the test interrupt's: {fault:?}"
    );
    crate::info!(
        "iommu: blocked a test interrupt from device 00:{:02x}.0 (reason {})",
        source >> 3,
        fault.reason
    );
}

/// If QEMU's `edu` device is there, have it attempt a DMA and require that the
/// IOMMU stopped it.
fn check_dma(boot_info: &BootInfo, units: &[Option<Unit>]) {
    let Some((ecam, _)) = crate::pci::bounds() else {
        return;
    };
    clear_faults(units);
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
