//! COM2's ports, for the capability that lets user space drive it
//! ([ADR 0026](../../docs/adr/0026-io-port-capability.md)).
//!
//! These are safe because they reach nothing else: a 16550 cannot touch
//! memory, and the kernel itself only uses COM1.

/// The first of COM2's ports.
pub const BASE: u16 = 0x2f8;
/// How many it has.
pub const COUNT: u16 = 8;

fn check(port: u16) {
    assert!(
        (BASE..BASE + COUNT).contains(&port),
        "com2: port {port:#x} is not COM2's"
    );
}

/// Read one of COM2's ports.
///
/// # Panics
/// If `port` is not one of them.
#[must_use]
pub fn read(port: u16) -> u8 {
    check(port);
    // SAFETY: a 16550 register; reading it affects only that chip.
    unsafe { crate::io::inb(port) }
}

/// Write one of COM2's ports.
///
/// # Panics
/// If `port` is not one of them.
pub fn write(port: u16, value: u8) {
    check(port);
    // SAFETY: a 16550 register; writing it affects only that chip.
    unsafe { crate::io::outb(port, value) }
}
