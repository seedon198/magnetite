//! An Intel VT-d remapping unit's registers
//! ([ADR 0028](../../docs/adr/0028-iommu-default-deny.md)). The layout and
//! encodings are the pure `vtd` crate's.

use core::arch::x86_64::{_mm_clflush, _mm_mfence};

use vtd::{Capabilities, Fault};

use crate::paging::{AddressSpace, Flags, PAGE};

/// How many register reads to wait for a unit to finish something.
const SPINS: u32 = 10_000_000;

/// Why a unit could not be set up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Its registers could not be mapped.
    Map,
    /// No frame for its root table.
    NoMemory,
    /// It reports no usable registers.
    Absent,
    /// It did not finish a command in time.
    Timeout,
}

/// A remapping unit whose registers are mapped.
#[derive(Debug, Clone, Copy)]
pub struct Unit {
    base: u64,
    capabilities: Capabilities,
}

/// The most bytes of registers a unit can have.
pub const WINDOW: u64 = 0x8000;

fn map_page(space: &mut AddressSpace, virt: u64, phys: u64) -> Result<(), Error> {
    space
        .map(
            virt,
            phys,
            Flags::WRITABLE | Flags::NO_EXECUTE | Flags::NO_CACHE | Flags::WRITE_THROUGH,
        )
        .map_err(|_| Error::Map)
}

impl Unit {
    /// Map the registers at physical `phys`, which the firmware names, at
    /// `virt`. `space` must be the active address space, `virt` the start of
    /// [`WINDOW`] unused bytes of its higher half, and `phys` not RAM.
    ///
    /// # Errors
    /// [`Error::Map`], or [`Error::Absent`] if nothing answers there.
    pub fn map(space: &mut AddressSpace, virt: u64, phys: u64) -> Result<Self, Error> {
        if crate::frame::owns(phys, PAGE) {
            return Err(Error::Absent);
        }
        map_page(space, virt, phys)?;
        let mut unit = Self {
            base: virt,
            capabilities: Capabilities::new(0, 0),
        };
        let (cap, ecap) = (unit.read64(vtd::CAP), unit.read64(vtd::ECAP));
        if cap == u64::MAX || cap == 0 {
            return Err(Error::Absent);
        }
        unit.capabilities = Capabilities::new(cap, ecap);
        for offset in (PAGE..unit.capabilities.register_bytes()).step_by(PAGE as usize) {
            map_page(space, virt + offset, phys + offset)?;
        }
        Ok(unit)
    }

    /// Give the unit a root table with no entries and turn translation on, so
    /// that it faults every DMA from the devices it covers.
    ///
    /// # Errors
    /// [`Error::NoMemory`] or [`Error::Timeout`].
    pub fn block_all(&self, hhdm: u64) -> Result<(), Error> {
        // A zeroed frame, never freed: every entry is "not present".
        let root = crate::frame::alloc_frame().ok_or(Error::NoMemory)?;
        let root = root.addr();
        if !self.capabilities.coherent() {
            flush(hhdm + root);
        }
        // Firmware may have left queued invalidation on, which disables the
        // register-based invalidation below.
        if self.read32(vtd::GSTS) & vtd::QUEUED_INVALIDATION != 0 {
            self.set(0, vtd::QUEUED_INVALIDATION);
            self.wait(|| self.read32(vtd::GSTS) & vtd::QUEUED_INVALIDATION == 0)?;
        }
        self.write64(vtd::RTADDR, root);
        self.set(vtd::SET_ROOT_POINTER, 0);
        self.wait(|| self.read32(vtd::GSTS) & vtd::ROOT_POINTER != 0)?;
        if self.capabilities.needs_write_buffer_flush() {
            self.set(vtd::WRITE_BUFFER_FLUSH, 0);
            self.wait(|| self.read32(vtd::GSTS) & vtd::WRITE_BUFFER_FLUSH == 0)?;
        }
        self.write64(vtd::CCMD, vtd::INVALIDATE_CONTEXTS);
        self.wait(|| self.read64(vtd::CCMD) & vtd::INVALIDATING == 0)?;
        let iotlb = self.capabilities.iotlb_register();
        self.write64(iotlb, vtd::INVALIDATE_IOTLB);
        self.wait(|| self.read64(iotlb) & vtd::INVALIDATING == 0)?;
        self.set(vtd::TRANSLATION, 0);
        self.wait(|| self.read32(vtd::GSTS) & vtd::TRANSLATION != 0)
    }

    /// Take a recorded fault, clearing its record.
    #[must_use]
    pub fn take_fault(&self) -> Option<Fault> {
        let (first, count) = self.capabilities.fault_records();
        for i in 0..count {
            let at = first + i * 16;
            let high = self.read64(at + 8);
            if let Some(fault) = Fault::decode(self.read64(at), high) {
                // The fault bit is cleared by writing it.
                self.write64(at + 8, 1 << 63);
                self.write32(vtd::FSTS, 1);
                return Some(fault);
            }
        }
        None
    }

    fn set(&self, set: u32, clear: u32) {
        let status = self.read32(vtd::GSTS);
        self.write32(vtd::GCMD, vtd::command(status, set, clear));
    }

    fn wait(&self, done: impl Fn() -> bool) -> Result<(), Error> {
        for _ in 0..SPINS {
            if done() {
                return Ok(());
            }
            core::hint::spin_loop();
        }
        Err(Error::Timeout)
    }

    fn read32(&self, offset: u64) -> u32 {
        // SAFETY: `map` mapped every register page this offset can fall in
        // (uncached); offsets are aligned register offsets from `vtd`.
        unsafe { ((self.base + offset) as *const u32).read_volatile() }
    }

    fn read64(&self, offset: u64) -> u64 {
        // SAFETY: as in `read32`.
        unsafe { ((self.base + offset) as *const u64).read_volatile() }
    }

    fn write32(&self, offset: u64, value: u32) {
        // SAFETY: as in `read32`; the pages are writable, and every write here
        // programs the remapping unit as the VT-d specification describes.
        unsafe { ((self.base + offset) as *mut u32).write_volatile(value) }
    }

    fn write64(&self, offset: u64, value: u64) {
        // SAFETY: as in `write32`.
        unsafe { ((self.base + offset) as *mut u64).write_volatile(value) }
    }
}

/// Write the page at `virt` back to memory, for a unit that does not snoop.
fn flush(virt: u64) {
    for line in (virt..virt + PAGE).step_by(64) {
        // SAFETY: the page is a mapped frame; flushing a line changes no data.
        unsafe { _mm_clflush(line as *const u8) };
    }
    // SAFETY: a fence has no memory safety requirements.
    unsafe { _mm_mfence() };
}
