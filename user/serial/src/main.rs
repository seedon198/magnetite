#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! COM2 server (ADRs 0026 and 0038). Probe once, then send each write
//! at most once. The boot checks also request a stop notification.

mod probe;

use probe::Com2;
use server::serial::{READY, REQUESTS, STOPPED};
use server::{serve, Port, Reply};
use sys::{label, MessageInfo, SysError, MSG_REGISTERS};

fn main() -> ! {
    let status = probe::initialize();
    let reply = Reply::words([status, 0, 0, 0]);
    if sys::reply(reply.info, reply.mr).is_err() || status != READY {
        sys::exit()
    }
    let why = serve(&mut Port(REQUESTS), |request| {
        let n = request.info.label() as usize;
        if !(1..=8 * MSG_REGISTERS).contains(&n)
            || request.info != MessageInfo::new(n as u32, MSG_REGISTERS as u8, 0)
        {
            return Reply::words([0; MSG_REGISTERS]);
        }
        let mut bytes = [0; 8 * MSG_REGISTERS];
        for (chunk, word) in bytes.as_chunks_mut::<8>().0.iter_mut().zip(request.mr) {
            *chunk = word.to_le_bytes();
        }
        let sent = match uart::send(&mut Com2, &bytes[..n]) {
            Ok(()) => n as u64,
            Err(_) => 0,
        };
        Reply::words([sent, 0, 0, 0])
    });
    if why == SysError::Revoked {
        let _ = sys::invoke(STOPPED, label::NOTIFICATION_SIGNAL, &[0x100]);
    }
    sys::exit()
}

sys::entry!(main);
