#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The serial driver ([ADR 0026](../../../docs/adr/0026-io-port-capability.md)):
//! a server for COM2. It signals 1 once the chip answers (2 if there is none),
//! then sends what each request carries: the label is the byte count (32 at
//! most), the message registers the bytes. The reply's first word is the count
//! sent, 0 if the chip stayed busy. When its endpoint is taken away it
//! signals 0x100 and exits.

use server::{serve, Port, Reply};
use sys::{label, SysError, MSG_REGISTERS};

/// Its slots: the Notification it reports on, its endpoint, and COM2's ports.
const DONE: u64 = 1;
const REQUESTS: u64 = 2;
const PORTS: u64 = 4;

/// The chip, through the port capability.
struct Com2;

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

fn main() -> ! {
    let signal = |bits| sys::invoke(DONE, label::NOTIFICATION_SIGNAL, &[bits]);
    if uart::init(&mut Com2).is_err() {
        let _ = signal(2);
        sys::exit()
    }
    let _ = signal(1);
    let why = serve(&mut Port(REQUESTS), |request| {
        let mut bytes = [0; 8 * MSG_REGISTERS];
        for (chunk, word) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(request.mr) {
            *chunk = word.to_le_bytes();
        }
        let n = (request.info.label() as usize).min(bytes.len());
        let sent = match uart::send(&mut Com2, &bytes[..n]) {
            Ok(()) => n as u64,
            Err(_) => 0,
        };
        Reply::words([sent, 0, 0, 0])
    });
    if why == SysError::Revoked {
        let _ = signal(0x100);
    }
    sys::exit()
}

sys::entry!(main);
