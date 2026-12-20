#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! A polled 16550 UART driver
//! ([ADR 0026](../../docs/adr/0026-io-port-capability.md)). Registers are
//! reached through the caller's [`Registers`], so this is host-tested.

#[cfg(test)]
mod tests;

/// The chip's eight registers, by offset from its base.
pub trait Registers {
    /// Why a register could not be reached.
    type Error;

    /// Read register `reg`.
    ///
    /// # Errors
    /// The implementation's own.
    fn read(&mut self, reg: u8) -> Result<u8, Self::Error>;

    /// Write register `reg`.
    ///
    /// # Errors
    /// The implementation's own.
    fn write(&mut self, reg: u8, value: u8) -> Result<(), Self::Error>;
}

/// Why the driver gave up.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error<E> {
    /// No chip answered the loopback test.
    Absent,
    /// The chip stayed busy.
    Timeout,
    /// A register could not be reached.
    Registers(E),
}

/// Data, or the divisor's low byte while [`DIVISOR_LATCH`] is set.
const DATA: u8 = 0;
/// Interrupt enable, or the divisor's high byte.
const INTERRUPTS: u8 = 1;
const FIFO: u8 = 2;
const LINE: u8 = 3;
const MODEM: u8 = 4;
const STATUS: u8 = 5;

const DIVISOR_LATCH: u8 = 0x80;
/// 8 data bits, no parity, 1 stop bit.
const FORMAT: u8 = 0x03;
const DATA_READY: u8 = 0x01;
const CAN_SEND: u8 = 0x20;
/// DTR, RTS and the two outputs, and the same with loopback on.
const NORMAL: u8 = 0x0f;
const LOOPBACK: u8 = 0x1e;
const TEST_BYTE: u8 = 0xae;
/// Polls of the status register before giving up.
const PATIENCE: u32 = 10_000;

fn set<R: Registers>(r: &mut R, reg: u8, value: u8) -> Result<(), Error<R::Error>> {
    r.write(reg, value).map_err(Error::Registers)
}

fn get<R: Registers>(r: &mut R, reg: u8) -> Result<u8, Error<R::Error>> {
    r.read(reg).map_err(Error::Registers)
}

fn wait<R: Registers>(r: &mut R, bit: u8) -> Result<(), Error<R::Error>> {
    for _ in 0..PATIENCE {
        if get(r, STATUS)? & bit != 0 {
            return Ok(());
        }
    }
    Err(Error::Timeout)
}

/// Set the chip to 115200 baud, 8N1, polled, after checking in loopback that
/// it is there.
///
/// # Errors
/// [`Error::Absent`] if the test byte does not come back.
pub fn init<R: Registers>(r: &mut R) -> Result<(), Error<R::Error>> {
    // A previous driver may have left the divisor latch set. Restore
    // access to the interrupt-enable register before clearing it.
    set(r, LINE, FORMAT)?;
    set(r, INTERRUPTS, 0)?;
    set(r, LINE, DIVISOR_LATCH)?;
    set(r, DATA, 1)?;
    set(r, INTERRUPTS, 0)?;
    set(r, LINE, FORMAT)?;
    // FIFOs on and cleared.
    set(r, FIFO, 0xc7)?;
    set(r, MODEM, LOOPBACK)?;
    set(r, DATA, TEST_BYTE)?;
    let back = match wait(r, DATA_READY) {
        Ok(()) => get(r, DATA)?,
        Err(Error::Timeout) => return Err(Error::Absent),
        Err(e) => return Err(e),
    };
    if back != TEST_BYTE {
        return Err(Error::Absent);
    }
    set(r, MODEM, NORMAL)
}

/// Send `bytes`, waiting for room before each.
///
/// # Errors
/// [`Error::Timeout`] if the chip stays busy; the bytes before have gone.
pub fn send<R: Registers>(r: &mut R, bytes: &[u8]) -> Result<(), Error<R::Error>> {
    for &b in bytes {
        wait(r, CAN_SEND)?;
        set(r, DATA, b)?;
    }
    Ok(())
}
