#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! A program the root task loads and starts itself
//! ([ADR 0024](../../../docs/adr/0024-user-space-loader.md)). It prints, then
//! reports through the Notification in slot 1 what it found in its data and
//! bss: 6 if both were loaded right.

use core::sync::atomic::{AtomicU64, Ordering};

use sys::{label, CONSOLE};

/// The Notification the root task gave it.
const DONE: u64 = 1;

/// In `.data`: loaded from the file.
static DATA: AtomicU64 = AtomicU64::new(5);
/// In `.bss`: zeroed by the loader.
static BSS: AtomicU64 = AtomicU64::new(0);

fn main() -> ! {
    let _ = sys::print(CONSOLE, "hello: running from my own image\n");
    BSS.fetch_add(1, Ordering::Relaxed);
    let found = DATA.load(Ordering::Relaxed) + BSS.load(Ordering::Relaxed);
    let _ = sys::invoke(DONE, label::NOTIFICATION_SIGNAL, &[found]);
    sys::exit()
}

sys::entry!(main);
