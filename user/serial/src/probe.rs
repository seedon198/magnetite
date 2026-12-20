//! The normal driver and the checks-only image take the same first call.
use server::serial::{ABSENT, PORTS, PROBE, READY, REQUESTS};
use sys::{label, SysError};

/// The chip, through the port capability.
pub(super) struct Com2;

impl uart::Registers for Com2 {
    type Error = SysError;

    fn read(&mut self, reg: u8) -> Result<u8, SysError> {
        sys::invoke(PORTS, label::IO_PORT_READ, &[u64::from(reg)]).map(|r| r[0] as u8)
    }

    fn write(&mut self, reg: u8, value: u8) -> Result<(), SysError> {
        let args = [u64::from(reg), u64::from(value)];
        sys::invoke(PORTS, label::IO_PORT_WRITE, &args).map(|_| ())
    }
}

/// Do not touch COM2 until the supervisor's probe is in our reply slot.
pub(super) fn initialize() -> u64 {
    if !sys::recv(REQUESTS, sys::NO_SLOT).is_ok_and(|r| r.info == PROBE) {
        sys::exit()
    }
    match uart::init(&mut Com2) {
        Ok(()) => READY,
        Err(uart::Error::Absent) => ABSENT,
        Err(_) => 0,
    }
}
