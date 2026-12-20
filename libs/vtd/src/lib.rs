#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Intel VT-d register layout and encodings
//! ([ADR 0028](../../docs/adr/0028-iommu-default-deny.md)), for legacy mode.
//! The register accesses are in `hal`.

#[cfg(test)]
mod tests;

/// Capability register.
pub const CAP: u64 = 0x08;
/// Extended capability register.
pub const ECAP: u64 = 0x10;
/// Global command register (32 bits).
pub const GCMD: u64 = 0x18;
/// Global status register (32 bits).
pub const GSTS: u64 = 0x1c;
/// Root table address register.
pub const RTADDR: u64 = 0x20;
/// Context command register.
pub const CCMD: u64 = 0x28;
/// Fault status register (32 bits). Its low bit, overflow, is cleared by
/// writing it.
pub const FSTS: u64 = 0x34;

/// Invalidation queue head register: how far the unit has read.
pub const IQH: u64 = 0x80;
/// Invalidation queue tail register: how far software has written.
pub const IQT: u64 = 0x88;
/// Invalidation queue address register. With a page-aligned address and
/// nothing else, a queue of one page of 128-bit descriptors.
pub const IQA: u64 = 0x90;
/// Interrupt remapping table address register.
pub const IRTA: u64 = 0xb8;
/// [`IRTA`] size field for a table of one page (256 entries), xAPIC mode.
pub const IRTA_ONE_PAGE: u64 = 7;
/// [`FSTS`] bit: the unit rejected an invalidation descriptor.
pub const INVALIDATION_ERROR: u32 = 1 << 4;
/// Descriptors in a one-page queue.
pub const QUEUE_ENTRIES: u64 = 256;

/// Command bit: latch the interrupt remapping table pointer. One-shot.
pub const SET_INTERRUPT_TABLE: u32 = 1 << 24;
/// Status bit: the interrupt remapping table pointer is latched.
pub const INTERRUPT_TABLE: u32 = 1 << 24;
/// Command and status bit: interrupt remapping enabled.
pub const INTERRUPT_REMAPPING: u32 = 1 << 25;
/// Command and status bit: compatibility format interrupts pass unremapped.
pub const COMPATIBILITY_FORMAT: u32 = 1 << 23;

/// Command and status bit: translation enabled.
pub const TRANSLATION: u32 = 1 << 31;
/// Command bit: latch the root table pointer. One-shot.
pub const SET_ROOT_POINTER: u32 = 1 << 30;
/// Status bit: the root table pointer is latched.
pub const ROOT_POINTER: u32 = 1 << 30;
/// Command bit: flush the write buffer. One-shot. As status: still flushing.
pub const WRITE_BUFFER_FLUSH: u32 = 1 << 27;
/// Command and status bit: queued invalidation enabled.
pub const QUEUED_INVALIDATION: u32 = 1 << 26;

/// Status bits that are not state, and must be written to GCMD as zero.
const ONE_SHOT: u32 = (1 << 30) | (1 << 29) | (1 << 27) | (1 << 24);

/// [`CCMD`] value: invalidate the whole context cache. The bit 63 stays set
/// until it is done.
pub const INVALIDATE_CONTEXTS: u64 = (1 << 63) | (1 << 61);
/// IOTLB register value: invalidate everything, draining reads and writes.
/// Bit 63 stays set until it is done.
pub const INVALIDATE_IOTLB: u64 = (1 << 63) | (1 << 60) | (1 << 49) | (1 << 48);
/// The "still invalidating" bit of both.
pub const INVALIDATING: u64 = 1 << 63;

/// The value to write to [`GCMD`] so that, from `status`, the bits in `set`
/// are on and those in `clear` off, and everything else is unchanged.
#[must_use]
pub const fn command(status: u32, set: u32, clear: u32) -> u32 {
    (status & !ONE_SHOT & !clear) | set
}

/// A root table entry naming the context table at `context`.
#[must_use]
pub const fn root_entry(context: u64) -> u64 {
    context | 1
}

/// A context entry, low then high half: the device's addresses are translated
/// by the `levels`-deep tables at `table`, in domain `domain`.
#[must_use]
pub const fn context_entry(table: u64, levels: u8, domain: u16) -> (u64, u64) {
    (table | 1, ((domain as u64) << 8) | (levels as u64 - 2))
}

/// A second-level table entry for the page at `page`, a table or memory:
/// readable, and writable if `write`.
#[must_use]
pub const fn page_entry(page: u64, write: bool) -> u64 {
    page | 1 | ((write as u64) << 1)
}

/// Remappable MSI address for one of the 256 entries in a one-page table.
/// No subhandle, so the message data is zero.
#[must_use]
pub const fn interrupt_address(index: u8) -> u32 {
    0xfee0_0010 | ((index as u32) << 5)
}

/// One legacy, fixed, edge-triggered interrupt to a single physical xAPIC.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct InterruptEntry(u64, u64);

impl InterruptEntry {
    /// Require an exact PCI requester ID, including the function number.
    /// Refuse exception vectors, the spurious vector and broadcast destinations.
    #[must_use]
    pub const fn new(source: u16, apic: u8, vector: u8) -> Option<Self> {
        if apic == 0xff || vector < 0x20 || vector == 0xff {
            return None;
        }
        // xAPIC destination in bits 15:8 of the 32-bit destination field.
        let low = ((apic as u64) << 40) | ((vector as u64) << 16) | 1;
        // SVT=01 (verify SID), SQ=00 (compare all 16 bits).
        let high = (1 << 18) | source as u64;
        Some(Self(low, high))
    }

    /// Low (present) and high (source validation) words, in memory order.
    #[must_use]
    pub const fn words(self) -> (u64, u64) {
        (self.0, self.1)
    }
}

/// An invalidation queue entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Descriptor {
    /// Its first 64 bits.
    pub low: u64,
    /// Its last 64 bits.
    pub high: u64,
}

impl Descriptor {
    /// Invalidate the whole context cache.
    pub const CONTEXTS: Self = Self { low: 0x11, high: 0 };
    /// Invalidate the whole IOTLB, draining reads and writes.
    pub const IOTLB: Self = Self { low: 0xd2, high: 0 };
    /// Invalidate the whole interrupt entry cache.
    pub const INTERRUPTS: Self = Self { low: 0x4, high: 0 };

    /// Write `value` at physical `address` once everything before it is done.
    #[must_use]
    pub const fn wait(address: u64, value: u32) -> Self {
        Self {
            low: ((value as u64) << 32) | 0x25,
            high: address,
        }
    }
}

/// A unit's capability and extended capability registers.
#[derive(Debug, Clone, Copy)]
pub struct Capabilities {
    cap: u64,
    ecap: u64,
}

impl Capabilities {
    /// From the values of [`CAP`] and [`ECAP`].
    #[must_use]
    pub const fn new(cap: u64, ecap: u64) -> Self {
        Self { cap, ecap }
    }

    /// Whether software must flush the unit's write buffer.
    #[must_use]
    pub const fn needs_write_buffer_flush(&self) -> bool {
        self.cap & (1 << 4) != 0
    }

    /// Whether the unit snoops the CPU caches when it reads its tables.
    #[must_use]
    pub const fn coherent(&self) -> bool {
        self.ecap & 1 != 0
    }

    /// Whether the unit has an invalidation queue.
    #[must_use]
    pub const fn queued_invalidation(&self) -> bool {
        self.ecap & (1 << 1) != 0
    }

    /// Whether the unit can remap interrupts.
    #[must_use]
    pub const fn interrupt_remapping(&self) -> bool {
        self.ecap & (1 << 3) != 0
    }

    /// The shallowest second-level tables the unit walks that this kernel
    /// builds: 3 (39-bit addresses) or 4 (48-bit).
    #[must_use]
    pub const fn levels(&self) -> Option<u8> {
        let supported = self.cap >> 8;
        if supported & (1 << 1) != 0 {
            Some(3)
        } else if supported & (1 << 2) != 0 {
            Some(4)
        } else {
            None
        }
    }

    /// The fault recording registers: (offset of the first, how many).
    #[must_use]
    pub const fn fault_records(&self) -> (u64, u64) {
        (
            ((self.cap >> 24) & 0x3ff) * 16,
            ((self.cap >> 40) & 0xff) + 1,
        )
    }

    /// Drain at most one full set of recorded faults, then check once for
    /// an empty log. Return false if the unit keeps producing new faults.
    #[must_use]
    pub fn drain_faults(&self, mut take: impl FnMut() -> Option<Fault>) -> bool {
        let (_, count) = self.fault_records();
        (0..=count).any(|_| take().is_none())
    }

    /// The offset of the IOTLB invalidate register.
    #[must_use]
    pub const fn iotlb_register(&self) -> u64 {
        ((self.ecap >> 8) & 0x3ff) * 16 + 8
    }

    /// How many bytes of registers there are, in whole pages.
    #[must_use]
    pub const fn register_bytes(&self) -> u64 {
        let (first, count) = self.fault_records();
        let faults = first + count * 16;
        let iotlb = self.iotlb_register() + 8;
        let end = if faults > iotlb { faults } else { iotlb };
        let end = if end > 0x100 { end } else { 0x100 };
        end.div_ceil(4096) * 4096
    }
}

/// A transfer the unit blocked.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Fault {
    /// The device: bus in bits 8 to 15, device 3 to 7, function 0 to 2.
    pub source: u16,
    /// The page it tried to reach.
    pub address: u64,
    /// Whether it tried to write.
    pub write: bool,
    /// Why it was blocked.
    pub reason: u8,
}

impl Fault {
    /// From the two halves of a fault recording register, if it holds one.
    #[must_use]
    pub const fn decode(low: u64, high: u64) -> Option<Self> {
        if high & (1 << 63) == 0 {
            return None;
        }
        Some(Self {
            source: high as u16,
            address: low & !0xfff,
            write: high & (1 << 62) == 0,
            reason: (high >> 32) as u8,
        })
    }
}
