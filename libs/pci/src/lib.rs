#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! PCIe enumeration over configuration space
//! ([ADR 0025](../../docs/adr/0025-pci-configuration-access.md)): which
//! functions exist and what they are. How a page of configuration space is
//! read is the caller's [`Config`], so this is host-tested.

#[cfg(test)]
mod tests;

/// The words of a function's configuration header this needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Header {
    /// Offset 0x00: vendor ID (low) and device ID.
    pub ids: u32,
    /// Offset 0x08: revision and class code.
    pub class: u32,
    /// Offset 0x0C: its bits 16 to 23 are the header type.
    pub kind: u32,
}

/// Configuration space, one function's page at a time.
pub trait Config {
    /// Why a page could not be read.
    type Error;

    /// The header in the page at `offset` into the space, or `None` past its
    /// end.
    ///
    /// # Errors
    /// The reader's own.
    fn header(&mut self, offset: u64) -> Result<Option<Header>, Self::Error>;
}

/// A function found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Function {
    /// Its bus, counted from the start of the space.
    pub bus: u8,
    /// Its device on that bus.
    pub device: u8,
    /// Its function of that device.
    pub function: u8,
    /// Who made it.
    pub vendor: u16,
    /// Which part it is.
    pub device_id: u16,
    /// Its base class.
    pub class: u8,
    /// Its subclass.
    pub subclass: u8,
}

impl Function {
    /// The function as a server's reply: found (1), where it is, who made it
    /// and what it is. Four zero words mean there is no such function.
    #[must_use]
    pub fn to_words(self) -> [u64; 4] {
        let at = u64::from(self.bus) << 8 | u64::from(self.device) << 3 | u64::from(self.function);
        [
            1,
            at,
            u64::from(self.vendor) | u64::from(self.device_id) << 16,
            u64::from(self.class) << 8 | u64::from(self.subclass),
        ]
    }

    /// The function in a reply [`to_words`](Self::to_words) made.
    #[must_use]
    pub fn from_words([found, at, ids, class]: [u64; 4]) -> Option<Self> {
        (found == 1).then_some(Self {
            bus: (at >> 8) as u8,
            device: (at >> 3) as u8 & 0x1f,
            function: at as u8 & 7,
            vendor: ids as u16,
            device_id: (ids >> 16) as u16,
            class: (class >> 8) as u8,
            subclass: class as u8,
        })
    }
}

/// The vendor ID an absent function reads as.
const NO_VENDOR: u16 = 0xffff;
/// The header-type bit of a device with more than one function.
const MULTIFUNCTION: u32 = 0x80 << 16;

/// Maximum number of functions in one segment, across all 256 buses.
pub const MAX_FUNCTIONS: u64 = 256 * 32 * 8;

/// The device manager could not enumerate any functions or read a requested
/// function. This fits neither a valid count nor a successful reply's first
/// word. Zero would leave a waiter on the startup Notification asleep.
pub const UNAVAILABLE: u64 = u64::MAX;

/// An index into a scan of a fixed PCI topology. Keep common requests in
/// memory and count functions per bus so later lookups read at most one bus.
/// Even a completely populated bus has only 256 functions.
pub struct Inventory {
    first: [Option<Function>; 32],
    per_bus: [u16; 256],
    count: u32,
}

impl Inventory {
    /// Build the index while reporting every function in scan order.
    ///
    /// # Errors
    /// A configuration read failure discards the partial index.
    pub fn scan<C: Config>(
        config: &mut C,
        mut found: impl FnMut(Function),
    ) -> Result<Self, C::Error> {
        let mut first = [None; 32];
        let mut per_bus = [0; 256];
        let mut cache = first.iter_mut();
        let count = scan(config, |f| {
            if let Some(slot) = cache.next() {
                *slot = Some(f);
            }
            per_bus[usize::from(f.bus)] += 1;
            found(f);
        })?;
        Ok(Self {
            first,
            per_bus,
            count,
        })
    }

    /// The number of functions found, including those outside the cache.
    #[must_use]
    pub fn count(&self) -> u32 {
        self.count
    }

    /// Look up a zero-based ordinal in the same configuration space.
    /// The topology must be unchanged since the scan. Returns `None` past
    /// the end or if the selected bus no longer has enough functions.
    ///
    /// # Errors
    /// The first configuration read failure while resolving an uncached entry.
    pub fn get<C: Config>(
        &self,
        config: &mut C,
        mut index: u64,
    ) -> Result<Option<Function>, C::Error> {
        if index >= u64::from(self.count) {
            return Ok(None);
        }
        if let Some(&f) = self.first.get(index as usize) {
            return Ok(f);
        }
        for (bus, &count) in (0..=u8::MAX).zip(&self.per_bus) {
            if index < u64::from(count) {
                return find(config, bus..=bus, |_| {
                    if index == 0 {
                        return true;
                    }
                    index -= 1;
                    false
                });
            }
            index -= u64::from(count);
        }
        Ok(None)
    }
}

/// Call `found` for every function in `config`, in order; returns how many.
///
/// Every bus is looked at, so bridges need not be followed.
///
/// # Errors
/// The first [`Config::Error`].
pub fn scan<C: Config>(config: &mut C, mut found: impl FnMut(Function)) -> Result<u32, C::Error> {
    let mut count = 0;
    find(config, 0..=u8::MAX, |f| {
        count += 1;
        found(f);
        false
    })?;
    Ok(count)
}

/// Walk in bus/device/function order until the predicate accepts a function.
fn find<C: Config>(
    config: &mut C,
    buses: core::ops::RangeInclusive<u8>,
    mut accept: impl FnMut(Function) -> bool,
) -> Result<Option<Function>, C::Error> {
    for bus in buses {
        for device in 0..32u8 {
            let mut functions = 1;
            let mut function = 0u8;
            while function < functions {
                let offset =
                    u64::from(bus) << 20 | u64::from(device) << 15 | u64::from(function) << 12;
                let Some(header) = config.header(offset)? else {
                    return Ok(None);
                };
                let vendor = header.ids as u16;
                if vendor != NO_VENDOR {
                    if function == 0 && header.kind & MULTIFUNCTION != 0 {
                        functions = 8;
                    }
                    let f = Function {
                        bus,
                        device,
                        function,
                        vendor,
                        device_id: (header.ids >> 16) as u16,
                        class: (header.class >> 24) as u8,
                        subclass: (header.class >> 16) as u8,
                    };
                    if accept(f) {
                        return Ok(Some(f));
                    }
                }
                function += 1;
            }
        }
    }
    Ok(None)
}

/// A base address register of an ordinary function
/// ([ADR 0030](../../docs/adr/0030-pci-device-capability.md)).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Bar {
    /// Registers in memory.
    Memory {
        /// Where the firmware put them.
        base: u64,
        /// How many bytes, a power of two.
        size: u64,
        /// Whether it is a 64-bit register, which uses the next one too.
        wide: bool,
    },
    /// I/O ports, unimplemented, or never given an address.
    Other,
}

/// Decode a register from its value and what it reads back after all ones are
/// written to it; `high` and `high_mask` are the next register's, used by a
/// 64-bit one.
#[must_use]
pub fn bar(low: u32, high: u32, low_mask: u32, high_mask: u32) -> Bar {
    if low & 1 != 0 {
        return Bar::Other;
    }
    let wide = low & 0b110 == 0b100;
    let upper = |v: u32| if wide { u64::from(v) << 32 } else { 0 };
    let base = upper(high) | u64::from(low & !0xf);
    let mut mask = upper(high_mask) | u64::from(low_mask & !0xf);
    if !wide && mask != 0 {
        mask |= 0xffff_ffff_0000_0000;
    }
    let size = (!mask).wrapping_add(1);
    if base == 0 || mask == 0 || !size.is_power_of_two() || !base.is_multiple_of(size) {
        return Bar::Other;
    }
    Bar::Memory { base, size, wide }
}

/// Bytes of a function's registers that no driver may reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Span {
    /// Which register.
    pub bar: u8,
    /// From its start.
    pub offset: u64,
    /// How many bytes.
    pub len: u64,
}

/// A capability list that does not end, or an MSI-X entry out of range.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BadCapabilities;

/// The only MSI layout accepted by the user interrupt check (ADR 0039).
/// QEMU edu has a single 64-bit MSI, disabled, and no next capability.
pub const EDU_MSI: u32 = 0x0080_0005;

/// Return the offset of edu's MSI capability only on an active function
/// with legacy interrupts off and the expected capability list.
#[must_use]
pub fn edu_msi(read: impl Fn(u16) -> u32) -> Option<u16> {
    // Memory space, bus master, INTx disable, capability list present.
    const REQUIRED: u32 = (1 << 1) | (1 << 2) | (1 << 10) | (1 << 20);
    if read(0) != 0x11e8_1234 || read(4) & REQUIRED != REQUIRED {
        return None;
    }
    let at = (read(0x34) & 0xff) as u16;
    ((0x40..=0xf0).contains(&at) && at.is_multiple_of(4) && read(at) == EDU_MSI).then_some(at)
}

/// Where the MSI-X table and pending bits are, if the function has them.
/// `read` gives the 32-bit word at an offset into its configuration space.
///
/// # Errors
/// [`BadCapabilities`].
pub fn msix(read: impl Fn(u16) -> u32) -> Result<Option<[Span; 2]>, BadCapabilities> {
    const HAS_LIST: u32 = 1 << 20;
    const MSI_X: u32 = 0x11;
    if read(0x04) & HAS_LIST == 0 {
        return Ok(None);
    }
    let mut at = (read(0x34) & 0xfc) as u16;
    // A list cannot be longer than the space it is in.
    for _ in 0..48 {
        if at == 0 {
            return Ok(None);
        }
        let head = read(at);
        if head & 0xff == MSI_X {
            if at > 0xf4 {
                return Err(BadCapabilities);
            }
            let entries = u64::from((head >> 16) & 0x7ff) + 1;
            let span = |word: u32, len: u64| {
                let bar = (word & 7) as u8;
                let offset = u64::from(word & !7);
                (bar < 6)
                    .then_some(Span { bar, offset, len })
                    .ok_or(BadCapabilities)
            };
            return Ok(Some([
                span(read(at + 4), entries * 16)?,
                span(read(at + 8), entries.div_ceil(64) * 8)?,
            ]));
        }
        at = ((head >> 8) & 0xfc) as u16;
    }
    Err(BadCapabilities)
}

/// The physical page `offset` bytes into register `index`, if a driver may
/// have it: a whole page of memory registers touching nothing `hidden`.
#[must_use]
pub fn register_page(
    bars: &[Bar; 6],
    hidden: Option<[Span; 2]>,
    index: u64,
    offset: u64,
) -> Option<u64> {
    const PAGE: u64 = 4096;
    let index = usize::try_from(index).ok()?;
    let Bar::Memory { base, size, .. } = *bars.get(index)? else {
        return None;
    };
    if size < PAGE || !offset.is_multiple_of(PAGE) || offset >= size {
        return None;
    }
    let touches = |s: &Span| {
        usize::from(s.bar) == index && s.offset < offset + PAGE && offset < s.offset + s.len
    };
    if hidden.iter().flatten().any(touches) {
        return None;
    }
    base.checked_add(offset)
}
