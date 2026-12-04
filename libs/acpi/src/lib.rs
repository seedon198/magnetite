#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! Finds PCIe configuration space (ECAM,
//! [ADR 0025](../../docs/adr/0025-pci-configuration-access.md)) and the DMA
//! remapping units ([ADR 0028](../../docs/adr/0028-iommu-default-deny.md))
//! from the firmware's ACPI tables: RSDP, then the XSDT or RSDT, then MCFG or
//! DMAR.
//!
//! The tables are untrusted input. Physical memory is reached only through the
//! caller's reader, every length is bounded before use, every table's checksum
//! is verified, and nothing is allocated.

#[cfg(test)]
mod tests;

/// The longest table accepted.
pub const MAX_TABLE: u32 = 64 * 1024;

const HEADER: u32 = 36;
/// MCFG's header and reserved words, before its entries.
const MCFG_ENTRIES: u32 = 44;
const MCFG_ENTRY: u32 = 16;
/// Bytes of configuration space per bus.
const PER_BUS: u64 = 1 << 20;
/// The end of the physical address space x86-64 can name.
const PHYS_END: u64 = 1 << 52;

/// The configuration space of PCI segment group 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Ecam {
    /// Where bus 0's configuration space is, or would be.
    pub base: u64,
    /// The first bus decoded.
    pub first_bus: u8,
    /// The last bus decoded.
    pub last_bus: u8,
}

impl Ecam {
    /// The physical memory it occupies: (start, length).
    #[must_use]
    pub fn region(&self) -> (u64, u64) {
        let start = self.base + u64::from(self.first_bus) * PER_BUS;
        let buses = u64::from(self.last_bus - self.first_bus) + 1;
        (start, buses * PER_BUS)
    }
}

/// Why no region was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The root pointer is not a valid RSDP.
    Rsdp,
    /// The reader could not supply memory a table names.
    Unreadable,
    /// A table's length is out of bounds.
    Length,
    /// A table's bytes do not sum to zero.
    Checksum,
    /// An MCFG entry does not describe a usable region.
    Region,
    /// There is no MCFG, or none of its entries is for segment group 0.
    NoEcam,
    /// There is no DMAR, or it names no unit for segment group 0.
    NoDmar,
    /// More units or reserved ranges than there is room for. A unit left out
    /// would leave its devices unblocked.
    TooMany,
}

/// The most remapping units accepted.
pub const MAX_UNITS: usize = 8;
/// The most reserved memory ranges accepted.
pub const MAX_RESERVED: usize = 16;

/// DMAR's header, address width, flags and reserved bytes.
const DMAR_STRUCTURES: u32 = 48;

/// The DMA remapping hardware of PCI segment group 0.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Dmar {
    units: [u64; MAX_UNITS],
    unit_count: usize,
    reserved: [(u64, u64); MAX_RESERVED],
    reserved_count: usize,
    interrupt_remapping: bool,
}

impl Dmar {
    /// Whether the platform allows interrupt remapping.
    #[must_use]
    pub fn interrupt_remapping(&self) -> bool {
        self.interrupt_remapping
    }

    /// Where each remapping unit's registers are.
    #[must_use]
    pub fn units(&self) -> &[u64] {
        &self.units[..self.unit_count]
    }

    /// Memory the firmware says devices expect to reach: (first, last byte).
    #[must_use]
    pub fn reserved(&self) -> &[(u64, u64)] {
        &self.reserved[..self.reserved_count]
    }
}

fn get<const N: usize>(
    read: &mut impl FnMut(u64, &mut [u8]) -> bool,
    at: u64,
) -> Result<[u8; N], Error> {
    let mut b = [0; N];
    if at.checked_add(N as u64).is_none_or(|end| end > PHYS_END) || !read(at, &mut b) {
        return Err(Error::Unreadable);
    }
    Ok(b)
}

fn sum(bytes: &[u8]) -> u8 {
    bytes.iter().fold(0, |a, b| a.wrapping_add(*b))
}

/// The signature and length of the table at `at`, once its length is in
/// bounds and its checksum holds.
fn checked(
    read: &mut impl FnMut(u64, &mut [u8]) -> bool,
    at: u64,
) -> Result<([u8; 4], u32), Error> {
    let signature = get::<4>(read, at)?;
    let length = u32::from_le_bytes(get(read, at + 4)?);
    if !(HEADER..=MAX_TABLE).contains(&length) {
        return Err(Error::Length);
    }
    let mut total = 0u8;
    for i in 0..u64::from(length) {
        total = total.wrapping_add(get::<1>(read, at + i)?[0]);
    }
    if total != 0 {
        return Err(Error::Checksum);
    }
    Ok((signature, length))
}

/// The region MCFG entry `e` describes, if it is for segment group 0.
fn region(e: [u8; 16]) -> Result<Option<Ecam>, Error> {
    let mut base = [0; 8];
    base.copy_from_slice(&e[..8]);
    let base = u64::from_le_bytes(base);
    if u16::from_le_bytes([e[8], e[9]]) != 0 {
        return Ok(None);
    }
    let (first_bus, last_bus) = (e[10], e[11]);
    let end = base.checked_add((u64::from(last_bus) + 1) * PER_BUS);
    if base == 0 || base % PER_BUS != 0 || last_bus < first_bus || end.is_none_or(|e| e > PHYS_END)
    {
        return Err(Error::Region);
    }
    Ok(Some(Ecam {
        base,
        first_bus,
        last_bus,
    }))
}

/// Where the first table called `wanted` is, starting at the RSDP.
fn find_table(
    rsdp: u64,
    wanted: [u8; 4],
    read: &mut impl FnMut(u64, &mut [u8]) -> bool,
) -> Result<Option<u64>, Error> {
    let first = get::<20>(read, rsdp)?;
    if first[..8] != *b"RSD PTR " || sum(&first) != 0 {
        return Err(Error::Rsdp);
    }
    // ACPI 2 and later add a 64-bit table list, with its own checksum.
    let (list, width, name) = if first[15] >= 2 {
        let full = get::<36>(read, rsdp)?;
        if sum(&full) != 0 {
            return Err(Error::Rsdp);
        }
        let mut at = [0; 8];
        at.copy_from_slice(&full[24..32]);
        (u64::from_le_bytes(at), 8, *b"XSDT")
    } else {
        let at = [first[16], first[17], first[18], first[19]];
        (u64::from(u32::from_le_bytes(at)), 4, *b"RSDT")
    };
    let (signature, length) = checked(read, list)?;
    if signature != name {
        return Err(Error::Rsdp);
    }
    for i in 0..(length - HEADER) / width {
        let at = list + u64::from(HEADER + i * width);
        let table = if width == 8 {
            u64::from_le_bytes(get(read, at)?)
        } else {
            u64::from(u32::from_le_bytes(get(read, at)?))
        };
        if get::<4>(read, table)? == wanted {
            return Ok(Some(table));
        }
    }
    Ok(None)
}

/// Find segment group 0's configuration space, starting at the RSDP at
/// physical address `rsdp`. `read` fills a buffer from physical memory, or
/// returns `false` for memory it will not read.
///
/// # Errors
/// The first thing wrong with the tables.
pub fn find_ecam(rsdp: u64, mut read: impl FnMut(u64, &mut [u8]) -> bool) -> Result<Ecam, Error> {
    let read = &mut read;
    let table = find_table(rsdp, *b"MCFG", read)?.ok_or(Error::NoEcam)?;
    let (_, length) = checked(read, table)?;
    for e in 0..length.saturating_sub(MCFG_ENTRIES) / MCFG_ENTRY {
        let at = table + u64::from(MCFG_ENTRIES + e * MCFG_ENTRY);
        if let Some(found) = region(get(read, at)?)? {
            return Ok(found);
        }
    }
    Err(Error::NoEcam)
}

/// Find segment group 0's remapping units and reserved memory, as
/// [`find_ecam`] finds configuration space.
///
/// # Errors
/// The first thing wrong with the tables.
pub fn find_dmar(rsdp: u64, mut read: impl FnMut(u64, &mut [u8]) -> bool) -> Result<Dmar, Error> {
    let read = &mut read;
    let table = find_table(rsdp, *b"DMAR", read)?.ok_or(Error::NoDmar)?;
    let (_, length) = checked(read, table)?;
    let mut found = Dmar {
        units: [0; MAX_UNITS],
        unit_count: 0,
        reserved: [(0, 0); MAX_RESERVED],
        reserved_count: 0,
        interrupt_remapping: false,
    };
    if length < DMAR_STRUCTURES {
        return Err(Error::Length);
    }
    // The flags follow the host address width.
    found.interrupt_remapping = get::<1>(read, table + u64::from(HEADER) + 1)?[0] & 1 != 0;
    let mut offset = DMAR_STRUCTURES;
    while offset < length {
        let at = table + u64::from(offset);
        let head = get::<4>(read, at)?;
        let kind = u16::from_le_bytes([head[0], head[1]]);
        let size = u32::from(u16::from_le_bytes([head[2], head[3]]));
        if size < 4 || size > length - offset {
            return Err(Error::Region);
        }
        offset += size;
        // Only units (DRHD) and reserved ranges (RMRR) matter here.
        let needed = match kind {
            0 => 16,
            1 => 24,
            _ => continue,
        };
        if size < needed {
            return Err(Error::Region);
        }
        if u16::from_le_bytes(get(read, at + 6)?) != 0 {
            continue;
        }
        let base = u64::from_le_bytes(get(read, at + 8)?);
        if kind == 0 {
            if base == 0 || base % 4096 != 0 || base >= PHYS_END {
                return Err(Error::Region);
            }
            *found
                .units
                .get_mut(found.unit_count)
                .ok_or(Error::TooMany)? = base;
            found.unit_count += 1;
        } else {
            let limit = u64::from_le_bytes(get(read, at + 16)?);
            let slot = found.reserved.get_mut(found.reserved_count);
            *slot.ok_or(Error::TooMany)? = (base, limit);
            found.reserved_count += 1;
        }
    }
    if found.unit_count == 0 {
        return Err(Error::NoDmar);
    }
    Ok(found)
}
