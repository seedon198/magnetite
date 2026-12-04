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

/// Call `found` for every function in `config`, in order; returns how many.
///
/// Every bus is looked at, so bridges need not be followed.
///
/// # Errors
/// The first [`Config::Error`].
pub fn scan<C: Config>(config: &mut C, mut found: impl FnMut(Function)) -> Result<u32, C::Error> {
    let mut count = 0;
    for bus in 0..=u8::MAX {
        for device in 0..32u8 {
            let mut functions = 1;
            let mut function = 0u8;
            while function < functions {
                let offset =
                    u64::from(bus) << 20 | u64::from(device) << 15 | u64::from(function) << 12;
                let Some(header) = config.header(offset)? else {
                    return Ok(count);
                };
                let vendor = header.ids as u16;
                if vendor != NO_VENDOR {
                    if function == 0 && header.kind & MULTIFUNCTION != 0 {
                        functions = 8;
                    }
                    count += 1;
                    found(Function {
                        bus,
                        device,
                        function,
                        vendor,
                        device_id: (header.ids >> 16) as u16,
                        class: (header.class >> 24) as u8,
                        subclass: (header.class >> 16) as u8,
                    });
                }
                function += 1;
            }
        }
    }
    Ok(count)
}
