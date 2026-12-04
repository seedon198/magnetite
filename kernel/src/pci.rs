//! Finding PCIe configuration space from the firmware's ACPI tables
//! ([ADR 0025](../../docs/adr/0025-pci-configuration-access.md)). The parsing
//! is the pure `acpi` crate's; this supplies it with physical memory.

use boot_info::{BootInfo, RegionKind};
use capability::{ObjectKind, ObjectRef};
use hal::paging::{Flags, PAGE};
use hal::sync::SpinLock;

use crate::KERNEL_SPACE;

/// The configuration space found at boot: (start, length). A leaf lock.
static REGION: SpinLock<Option<(u64, u64)>> = SpinLock::new(None);

/// The configuration space as a DeviceRegion object, if there is one.
pub fn region() -> Option<ObjectRef> {
    hal::cpu::without_interrupts(|| *REGION.lock())
        .map(|(start, _)| ObjectRef::new(ObjectKind::DeviceRegion, start))
}

/// Where configuration space is: (start, length), if there is any.
pub fn bounds() -> Option<(u64, u64)> {
    hal::cpu::without_interrupts(|| *REGION.lock())
}

/// The physical page `offset` bytes into region `object`; `None` unless the
/// offset is page-aligned and inside it.
pub fn page(object: ObjectRef, offset: u64) -> Option<u64> {
    let (start, len) = hal::cpu::without_interrupts(|| *REGION.lock())?;
    (object.phys == start && offset.is_multiple_of(PAGE) && offset < len).then(|| start + offset)
}

/// Whether `[start, start + len)` touches memory that is RAM the kernel or
/// the bootloader uses: never firmware tables to read this way, and never
/// device memory to give out.
pub fn touches_ram(boot_info: &BootInfo, start: u64, len: u64) -> bool {
    let end = start.saturating_add(len);
    boot_info.regions().iter().any(|r| {
        matches!(
            r.kind,
            RegionKind::Usable | RegionKind::BootloaderReclaimable | RegionKind::KernelAndModules
        ) && start < r.base.saturating_add(r.length)
            && r.base < end
    })
}

/// Fill `buf` from firmware memory at physical `at`, mapping its pages into
/// the direct map, read-only, if the bootloader did not.
pub fn read(boot_info: &BootInfo, at: u64, buf: &mut [u8]) -> bool {
    let len = buf.len() as u64;
    if len == 0 || touches_ram(boot_info, at, len) {
        return false;
    }
    let hhdm = boot_info.hhdm_offset;
    let mapped = hal::cpu::without_interrupts(|| {
        let mut guard = KERNEL_SPACE.lock();
        let Some(kernel) = guard.as_mut() else {
            return false;
        };
        ((at & !(PAGE - 1))..at + len)
            .step_by(PAGE as usize)
            .all(|page| {
                kernel.translate(hhdm + page).is_some()
                    || kernel.map(hhdm + page, page, Flags::NO_EXECUTE).is_ok()
            })
    });
    if mapped {
        hal::object::read_phys(at, hhdm, buf);
    }
    mapped
}

/// Log where PCIe configuration space is, or why it is not known.
pub fn discover(boot_info: &BootInfo) {
    let Some(rsdp) = boot_info.rsdp else {
        crate::warn!("pci: no ACPI root pointer; no configuration space");
        return;
    };
    let ecam = match acpi::find_ecam(rsdp, |at, buf| read(boot_info, at, buf)) {
        Ok(ecam) => ecam,
        Err(e) => {
            crate::warn!("pci: no configuration space ({e:?})");
            return;
        }
    };
    let (start, len) = ecam.region();
    if touches_ram(boot_info, start, len) {
        crate::warn!("pci: configuration space at {start:#x} overlaps RAM; ignored");
        return;
    }
    hal::cpu::without_interrupts(|| *REGION.lock() = Some((start, len)));
    crate::info!(
        "pci: configuration space at {start:#x}, {} MiB, buses {} to {}",
        len >> 20,
        ecam.first_bus,
        ecam.last_bus
    );
}
