//! An Intel VT-d remapping unit's registers
//! ([ADR 0028](../../docs/adr/0028-iommu-default-deny.md)). The layout and
//! encodings are the pure `vtd` crate's.

use core::arch::x86_64::{_mm_clflush, _mm_mfence};

use vtd::{Capabilities, Descriptor, Fault};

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
    /// It cannot do what was asked.
    Unsupported,
}

/// A remapping unit whose registers are mapped.
#[derive(Debug, Clone, Copy)]
pub struct Unit {
    base: u64,
    capabilities: Capabilities,
    queue: Option<Queue>,
    interrupt_table: Option<u64>,
}

/// A unit's invalidation queue: its page, and a page the unit writes to when
/// it has caught up.
#[derive(Debug, Clone, Copy)]
struct Queue {
    entries: u64,
    done: u64,
    hhdm: u64,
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
            queue: None,
            interrupt_table: None,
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
    /// that it faults every DMA from the devices it covers. A unit with an
    /// invalidation queue gets one, and is only invalidated through it.
    ///
    /// # Errors
    /// [`Error::NoMemory`] or [`Error::Timeout`].
    pub fn block_all(&mut self, hhdm: u64, root: u64) -> Result<(), Error> {
        // The caller's root table, whose entries decide what any device
        // reaches: nothing, until a context entry is written.
        // Firmware may have left its own queue on.
        if self.read32(vtd::GSTS) & vtd::QUEUED_INVALIDATION != 0 {
            self.set(0, vtd::QUEUED_INVALIDATION);
            self.wait(|| self.read32(vtd::GSTS) & vtd::QUEUED_INVALIDATION == 0)?;
        }
        self.write64(vtd::RTADDR, root);
        self.set(vtd::SET_ROOT_POINTER, 0);
        self.wait(|| self.read32(vtd::GSTS) & vtd::ROOT_POINTER != 0)?;
        self.flush_write_buffer()?;
        if self.capabilities.queued_invalidation() {
            let queue = Queue {
                entries: self.table(hhdm)?,
                done: self.table(hhdm)?,
                hhdm,
            };
            self.write64(vtd::IQT, 0);
            self.write64(vtd::IQA, queue.entries);
            self.set(vtd::QUEUED_INVALIDATION, 0);
            self.wait(|| self.read32(vtd::GSTS) & vtd::QUEUED_INVALIDATION != 0)?;
            self.queue = Some(queue);
            self.invalidate(queue, &[Descriptor::CONTEXTS, Descriptor::IOTLB])?;
        } else {
            self.invalidate_by_register()?;
        }
        self.set(vtd::TRANSLATION, 0);
        self.wait(|| self.read32(vtd::GSTS) & vtd::TRANSLATION != 0)
    }

    /// The unit's capabilities.
    #[must_use]
    pub fn capabilities(&self) -> Capabilities {
        self.capabilities
    }

    /// Drop every cached context entry and translation, draining transfers in
    /// flight, and return once that is done. For after a table changes.
    ///
    /// # Errors
    /// [`Error::Unsupported`] or [`Error::Timeout`].
    pub fn invalidate_translations(&self) -> Result<(), Error> {
        let queue = self.queue.ok_or(Error::Unsupported)?;
        self.flush_write_buffer()?;
        self.invalidate(queue, &[Descriptor::CONTEXTS, Descriptor::IOTLB])
    }

    /// Give the unit an interrupt remapping table with no entries and turn
    /// remapping on, with the compatibility format off, so that it faults
    /// every interrupt from the devices it covers. Call after
    /// [`block_all`](Self::block_all).
    ///
    /// # Errors
    /// [`Error::Unsupported`], [`Error::NoMemory`] or [`Error::Timeout`].
    pub fn block_interrupts(&mut self, hhdm: u64) -> Result<(), Error> {
        let queue = self.queue.ok_or(Error::Unsupported)?;
        if !self.capabilities.interrupt_remapping() {
            return Err(Error::Unsupported);
        }
        let table = self.table(hhdm)?;
        self.write64(vtd::IRTA, table | vtd::IRTA_ONE_PAGE);
        self.set(vtd::SET_INTERRUPT_TABLE, 0);
        self.wait(|| self.read32(vtd::GSTS) & vtd::INTERRUPT_TABLE != 0)?;
        self.invalidate(queue, &[Descriptor::INTERRUPTS])?;
        self.set(vtd::INTERRUPT_REMAPPING, vtd::COMPATIBILITY_FORMAT);
        self.wait(|| {
            let status = self.read32(vtd::GSTS);
            status & (vtd::INTERRUPT_REMAPPING | vtd::COMPATIBILITY_FORMAT)
                == vtd::INTERRUPT_REMAPPING
        })?;
        self.interrupt_table = Some(hhdm + table);
        Ok(())
    }

    /// Install or remove one of the 256 interrupt remapping entries.
    /// The caller serializes access to the unit and keeps the source masked.
    ///
    /// # Errors
    /// An uninitialized unit, occupied entry, or invalidation failure. A
    /// failure after writing the entry must stop boot.
    pub fn set_interrupt(
        &self,
        index: u8,
        entry: Option<vtd::InterruptEntry>,
    ) -> Result<(), Error> {
        let table = self.interrupt_table.ok_or(Error::Unsupported)?;
        let queue = self.queue.ok_or(Error::Unsupported)?;
        let at = (table + u64::from(index) * 16) as *mut u64;
        // SAFETY: block_interrupts retained this unit's dedicated, page-aligned
        // HHDM frame. Each aligned word store is atomic on x86-64. Publish the
        // source check before presence, clear presence before invalidating.
        unsafe {
            if let Some(entry) = entry {
                if at.read_volatile() & 1 != 0 {
                    return Err(Error::Unsupported);
                }
                let (low, high) = entry.words();
                at.add(1).write_volatile(high);
                at.write_volatile(low);
            } else {
                // Leave the exact SID check in place for any concurrent
                // fetch of the old present word. Rearm uses the same SID.
                at.write_volatile(0);
            }
        }
        if !self.capabilities.coherent() {
            flush(table);
        }
        self.flush_write_buffer()?;
        self.invalidate(queue, &[Descriptor::INTERRUPTS])
    }

    /// A zeroed frame for the unit to read, never freed.
    fn table(&self, hhdm: u64) -> Result<u64, Error> {
        let frame = crate::frame::alloc_frame().ok_or(Error::NoMemory)?.addr();
        if !self.capabilities.coherent() {
            flush(hhdm + frame);
        }
        Ok(frame)
    }

    fn flush_write_buffer(&self) -> Result<(), Error> {
        if self.capabilities.needs_write_buffer_flush() {
            self.set(vtd::WRITE_BUFFER_FLUSH, 0);
            self.wait(|| self.read32(vtd::GSTS) & vtd::WRITE_BUFFER_FLUSH == 0)?;
        }
        Ok(())
    }

    fn invalidate_by_register(&self) -> Result<(), Error> {
        self.write64(vtd::CCMD, vtd::INVALIDATE_CONTEXTS);
        self.wait(|| self.read64(vtd::CCMD) & vtd::INVALIDATING == 0)?;
        let iotlb = self.capabilities.iotlb_register();
        self.write64(iotlb, vtd::INVALIDATE_IOTLB);
        self.wait(|| self.read64(iotlb) & vtd::INVALIDATING == 0)
    }

    /// Queue `descriptors` and wait until the unit has carried them out. One
    /// caller at a time, which holds while this runs only at boot.
    fn invalidate(&self, queue: Queue, descriptors: &[Descriptor]) -> Result<(), Error> {
        let mut tail = (self.read64(vtd::IQT) >> 4) % vtd::QUEUE_ENTRIES;
        let status = (queue.hhdm + queue.done) as *mut u32;
        // SAFETY: `done` is this queue's own frame, mapped in the HHDM.
        unsafe { status.write_volatile(0) };
        let wait = Descriptor::wait(queue.done, 1);
        for d in descriptors.iter().chain(core::iter::once(&wait)) {
            let at = (queue.hhdm + queue.entries + tail * 16) as *mut u64;
            // SAFETY: `tail` is below the queue's entry count, so both words
            // are inside the queue's own frame.
            unsafe {
                at.write_volatile(d.low);
                at.add(1).write_volatile(d.high);
            }
            tail = (tail + 1) % vtd::QUEUE_ENTRIES;
        }
        if !self.capabilities.coherent() {
            flush(queue.hhdm + queue.entries);
            flush(queue.hhdm + queue.done);
        }
        self.write64(vtd::IQT, tail << 4);
        self.wait(|| {
            if !self.capabilities.coherent() {
                flush(queue.hhdm + queue.done);
            }
            // SAFETY: as above; read volatile, since the unit writes it.
            unsafe { status.read_volatile() == 1 }
        })?;
        if self.read32(vtd::FSTS) & vtd::INVALIDATION_ERROR != 0 {
            return Err(Error::Unsupported);
        }
        Ok(())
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

/// Write the mapped page at `virt` back to memory, for a unit that does not
/// snoop the CPU caches.
pub fn flush(virt: u64) {
    assert!(virt.is_multiple_of(PAGE), "vtd: not a page");
    for line in (virt..virt + PAGE).step_by(64) {
        // SAFETY: the page is a mapped frame; flushing a line changes no data.
        unsafe { _mm_clflush(line as *const u8) };
    }
    // SAFETY: a fence has no memory safety requirements.
    unsafe { _mm_mfence() };
}
