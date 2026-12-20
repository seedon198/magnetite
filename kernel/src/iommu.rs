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

/// What the units translate through, and the units, once they are on. A leaf
/// lock.
static STATE: SpinLock<State> = SpinLock::new(State {
    units: [None; acpi::MAX_UNITS],
    context: 0,
    levels: 0,
    coherent: true,
});

struct State {
    units: [Option<Unit>; acpi::MAX_UNITS],
    /// Bus 0's context table, shared by every unit.
    context: u64,
    /// How deep a device's second-level tables are.
    levels: u8,
    /// Whether every unit snoops the CPU caches.
    coherent: bool,
}

/// How deep a claimed device's tables must be.
pub fn levels() -> u8 {
    STATE.lock().levels
}

/// Write `words` at `phys`, a table the units read.
pub fn write_table(phys: u64, words: &[u64]) {
    let hhdm = crate::ipc::hhdm();
    for (i, word) in words.iter().enumerate() {
        hal::object::write_phys(phys + i as u64 * 8, hhdm, &word.to_le_bytes());
    }
    if !STATE.lock().coherent {
        hal::vtd::flush(hhdm + (phys & !(hal::paging::PAGE - 1)));
    }
}

/// Make every unit forget what it cached from the tables. Memory a device
/// could reach may be reused once this returns, so failing is fatal.
pub fn invalidate() {
    let units = STATE.lock().units;
    for unit in units.iter().flatten() {
        unit.invalidate_translations()
            .expect("iommu: a unit did not invalidate");
    }
}

/// Let function `devfn` of bus 0 translate through `table`, or (`None`) reach
/// nothing.
pub fn set_context(devfn: u64, table: Option<(u64, u16)>) {
    let (context, levels) = {
        let state = STATE.lock();
        (state.context, state.levels)
    };
    let (low, high) = match table {
        Some((table, domain)) => vtd::context_entry(table, levels, domain),
        None => (0, 0),
    };
    let at = context + devfn * 16;
    // The half with the present bit last when adding, first when removing.
    if table.is_some() {
        write_table(at + 8, &[high]);
        write_table(at, &[low]);
    } else {
        write_table(at, &[low]);
        write_table(at + 8, &[high]);
    }
    invalidate();
}

/// Where the units' registers are, for what must never be given to a driver.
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

    // One root table for all units, naming one context table for bus 0, with
    // no entry in it.
    let (Some(root), Some(context)) = (hal::frame::alloc_frame(), hal::frame::alloc_frame()) else {
        crate::warn!("iommu: no memory for tables; {NONE}");
        return;
    };
    let (root, context) = (root.addr(), context.addr());
    let hhdm = boot_info.hhdm_offset;
    hal::object::write_phys(root, hhdm, &vtd::root_entry(context).to_le_bytes());
    // For a unit that does not snoop.
    hal::vtd::flush(hhdm + root);
    hal::vtd::flush(hhdm + context);

    let mut units = [None; acpi::MAX_UNITS];
    let mut failed = false;
    for (i, (&phys, slot)) in dmar.units().iter().zip(&mut units).enumerate() {
        let virt = UNITS_VA + i as u64 * hal::vtd::WINDOW;
        match block(boot_info, virt, phys, root) {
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

    if block_interrupts(boot_info, &dmar, &mut units) {
        let test = check_interrupt(&units, None);
        // Every unit must walk tables of one depth.
        let all =
            |f: fn(vtd::Capabilities) -> bool| units.iter().flatten().all(|u| f(u.capabilities()));
        let levels = if all(|c| c.levels() == Some(3)) {
            Some(3)
        } else if all(|c| c.levels() == Some(4)) {
            Some(4)
        } else {
            None
        };
        if let Some(levels) = levels {
            *STATE.lock() = State {
                units,
                context,
                levels,
                coherent: all(|c| c.coherent()),
            };
            *TEST_INTERRUPT.lock() = test;
            CONFINED.store(true, Ordering::Relaxed);
        }
    }
    if confined() {
        crate::info!("iommu: devices are confined");
    } else {
        crate::info!("iommu: devices are not confined; {NONE}");
    }
}

/// Block every device interrupt, if the platform and every unit can.
fn block_interrupts(boot_info: &BootInfo, dmar: &acpi::Dmar, units: &mut [Option<Unit>]) -> bool {
    if !dmar.interrupt_remapping() {
        crate::info!("iommu: the platform has no interrupt remapping");
        return false;
    }
    for unit in units.iter_mut().flatten() {
        if let Err(e) = unit.block_interrupts(boot_info.hhdm_offset) {
            crate::warn!("iommu: interrupts are not blocked ({e:?})");
            return false;
        }
    }
    crate::info!("iommu: interrupt remapping on, all device interrupts blocked");
    true
}

fn block(boot_info: &BootInfo, virt: u64, phys: u64, root: u64) -> Result<Unit, hal::vtd::Error> {
    if crate::pci::touches_ram(boot_info, phys, hal::vtd::WINDOW) {
        return Err(hal::vtd::Error::Absent);
    }
    let mut unit = hal::cpu::without_interrupts(|| {
        let mut space = KERNEL_SPACE.lock();
        Unit::map(space.as_mut().ok_or(hal::vtd::Error::Map)?, virt, phys)
    })?;
    unit.block_all(boot_info.hhdm_offset, root)?;
    Ok(unit)
}

/// Forget recorded faults, so that the next is a check's own evidence.
fn clear_faults(units: &[Option<Unit>]) {
    for unit in units.iter().flatten() {
        // Revocation runs under the IPC lock with interrupts disabled.
        // A device refilling the fault log must not keep us here forever.
        assert!(
            unit.capabilities().drain_faults(|| unit.take_fault()),
            "iommu: fault log did not drain"
        );
    }
}

/// Only the remapper that faulted this device's first MSI gets an entry.
pub struct TestInterrupt {
    unit: Unit,
    source: u16,
}

static TEST_INTERRUPT: SpinLock<Option<TestInterrupt>> = SpinLock::new(None);

/// The one boot interrupt source, available only after full confinement.
pub fn take_test_interrupt() -> Option<TestInterrupt> {
    if !confined() {
        return None;
    }
    TEST_INTERRUPT.lock().take()
}

impl TestInterrupt {
    /// Route one test MSI. The handler and its owner must already be installed.
    pub fn send(&self, apic: u8, vector: u8) {
        raise(|source| {
            assert_eq!(source, self.source, "iommu: test device changed");
            let entry = vtd::InterruptEntry::new(source, apic, vector)
                .expect("iommu: invalid interrupt destination");
            self.unit
                .set_interrupt(0, Some(entry))
                .expect("iommu: install interrupt");
        })
        .expect("iommu: test device disappeared");
    }

    /// The device has MSI off. Remove the route and synchronously invalidate
    /// it before the Notification can be destroyed.
    pub fn revoke(self) {
        self.unit
            .set_interrupt(0, None)
            .expect("iommu: revoke interrupt");
        check_interrupt(&[Some(self.unit)], Some(self.source))
            .expect("iommu: test device disappeared");
        crate::info!("iommu: blocked the revoked test interrupt");
        crate::ipc::driver_irq::prepare(self);
    }

    /// The verified PCI requester and the unit that blocked it.
    pub fn requester(&self) -> (u16, Unit) {
        (self.source, self.unit)
    }
}

fn raise(prepare: impl FnOnce(u16)) -> Option<u16> {
    let (ecam, _) = crate::pci::bounds()?;
    hal::cpu::without_interrupts(|| {
        let mut space = KERNEL_SPACE.lock();
        hal::edu::raise_interrupt(space.as_mut()?, PROBE_VA, ecam, prepare)
    })
}

/// Have `edu` raise an interrupt and require a fresh not-present fault.
fn check_interrupt(units: &[Option<Unit>], expected: Option<u16>) -> Option<TestInterrupt> {
    const NOT_PRESENT: u8 = 0x22;
    clear_faults(units);
    let source = raise(|source| {
        if let Some(expected) = expected {
            assert_eq!(source, expected, "iommu: test device changed");
        }
    })?;
    let (unit, fault) = units
        .iter()
        .flatten()
        .find_map(|u| u.take_fault().map(|fault| (*u, fault)))
        .expect("iommu: no fault recorded for the test interrupt");
    assert!(
        fault.source == source && fault.reason == NOT_PRESENT,
        "iommu: the recorded fault is not the test interrupt's: {fault:?}"
    );
    if expected.is_none() {
        crate::info!(
            "iommu: blocked a test interrupt from device 00:{:02x}.0 (reason {})",
            source >> 3,
            fault.reason
        );
    }
    Some(TestInterrupt { unit, source })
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
