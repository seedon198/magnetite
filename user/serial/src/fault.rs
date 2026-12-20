#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! Checks-only first serial driver. Leave COM2 in loopback with its divisor
//! latch set, then take a real page fault while holding the probe reply slot.
//! This image is never embedded in root.

mod probe;

fn main() -> ! {
    if probe::initialize() == 0 {
        sys::exit()
    }
    let write = |reg, value| {
        sys::invoke(
            server::serial::PORTS,
            sys::label::IO_PORT_WRITE,
            &[reg, value],
        )
    };
    if write(4, 0x1e).is_err() || write(3, 0x80).is_err() {
        sys::exit()
    }
    let _ = sys::debug::read_u64(0x20_7000);
    sys::exit()
}

sys::entry!(main);
