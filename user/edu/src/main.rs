#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! A QEMU edu interrupt driver for the boot checks (ADR 0039). The parent
//! maps one register page and raises each test interrupt from outside.

use sys::{label, MessageInfo, SysError};

const REPORT: u64 = 1;
const START: u64 = 2;
const IRQ: u64 = 3;
const REGISTERS: u64 = 0x5f_f000;
const STATUS: u64 = REGISTERS + 0x24;
const ACK: u64 = REGISTERS + 0x64;

fn run() -> Result<(), SysError> {
    sys::recv(START, sys::NO_SLOT)?;
    let rearm = || sys::invoke(IRQ, label::INTERRUPT_REARM, &[]);
    // Even a reply into the parent's empty slot cannot copy this capability.
    let transfer = sys::syscall(
        sys::number::REPLY,
        0,
        MessageInfo::new(0, 0, 1),
        [0; 4],
        sys::NO_SLOT,
        IRQ,
    );
    if transfer != Err(SysError::SourceEmpty) || rearm() != Err(SysError::Unsupported) {
        return Err(SysError::InvalidSyscall);
    }
    sys::reply(MessageInfo::new(0, 0, 0), [0; 4])?;

    for cause in [1, 2] {
        if sys::wait(IRQ)? != 1 || sys::read_device(STATUS) != cause {
            return Err(SysError::InvalidSyscall);
        }
        sys::write_device(ACK, cause);
        if sys::read_device(STATUS) != 0 {
            return Err(SysError::InvalidSyscall);
        }
        rearm()?;
        if rearm() != Err(SysError::Unsupported) {
            return Err(SysError::InvalidSyscall);
        }
        sys::invoke(REPORT, label::NOTIFICATION_SIGNAL, &[u64::from(cause)])?;
    }
    // The last wait is interrupted by revoke. Neither a new wait nor a
    // rearm on the deleted slot can resurrect the source.
    if sys::wait(IRQ) != Err(SysError::Revoked)
        || sys::wait(IRQ) != Err(SysError::InvalidCap)
        || rearm() != Err(SysError::InvalidCap)
    {
        return Err(SysError::InvalidSyscall);
    }
    Ok(())
}

fn main() -> ! {
    let result = if run().is_ok() { 4 } else { 0x100 };
    let _ = sys::invoke(REPORT, label::NOTIFICATION_SIGNAL, &[result]);
    sys::exit()
}

sys::entry!(main);
