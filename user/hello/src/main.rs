#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! A program the root task loads and starts itself
//! ([ADR 0024](../../../docs/adr/0024-user-space-loader.md)). It prints,
//! reports through the Notification in slot 1 what it found in its data and
//! bss (6 if both were loaded right), then serves the endpoint in slot 2:
//! each request's first word comes back doubled. When the endpoint is taken
//! away it signals 0x100 and exits.

use core::sync::atomic::{AtomicU64, Ordering};

use server::{serve, Port, Reply};
use sys::{label, SysError, CONSOLE};

/// The Notification the root task gave it.
const DONE: u64 = 1;
/// The endpoint it serves.
const REQUESTS: u64 = 2;

/// In `.data`: loaded from the file.
static DATA: AtomicU64 = AtomicU64::new(5);
/// In `.bss`: zeroed by the loader.
static BSS: AtomicU64 = AtomicU64::new(0);

fn main() -> ! {
    let _ = sys::print(CONSOLE, "hello: running from my own image\n");
    BSS.fetch_add(1, Ordering::Relaxed);
    let found = DATA.load(Ordering::Relaxed) + BSS.load(Ordering::Relaxed);
    let signal = |bits| sys::invoke(DONE, label::NOTIFICATION_SIGNAL, &[bits]);
    let _ = signal(found);
    let why = serve(&mut Port(REQUESTS), |request| {
        Reply::words([request.mr[0].wrapping_mul(2), 0, 0, 0])
    });
    if why == SysError::Revoked {
        let _ = signal(0x100);
    }
    sys::exit()
}

sys::entry!(main);
