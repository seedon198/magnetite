//! One boot-only MSI for the IPC server (ADR 0035). No user binding API.

use capability::{ObjectKind, ObjectRef};
use hal::idt::TrapFrame;
use hal::sync::SpinLock;
use ipc::{Interrupt, NotificationQueue};

use super::{hhdm, signal, with_caps, NOTE, SERVER};
use crate::iommu::{take_test_interrupt, TestInterrupt};

const VECTOR: u8 = 0x40;
static IRQ: SpinLock<Interrupt> = SpinLock::new(Interrupt::new(SERVER));
static SOURCE: SpinLock<Option<TestInterrupt>> = SpinLock::new(None);

fn receive(_: &mut TrapFrame) {
    with_caps(|ipc, r| {
        let Some(entry) = r.slot(SERVER, NOTE).ok().and_then(|slot| r.entry(slot)) else {
            return;
        };
        let note = entry.cap.object;
        if note.kind != ObjectKind::Notification {
            return;
        }
        let queue = NotificationQueue::load(&hal::object::load_notification(note, hhdm()));
        if IRQ.lock().deliver(entry, &queue) {
            signal(ipc, note, 0b110);
        }
    });
    hal::lapic::eoi();
}

/// Under IPC and CSPACES, before freeing the last Notification reference.
/// A cached MSI may already be in the LAPIC. Retire the vector permanently.
pub(super) fn revoke(note: ObjectRef) {
    if IRQ.lock().revoke(note) {
        hal::idt::register_handler(VECTOR, |_| hal::lapic::eoi());
        let source = SOURCE.lock().take().expect("irq: missing source");
        source.revoke();
    }
}

/// No device route may survive the IPC demo, even if deletion changes.
pub(super) fn assert_unbound() {
    assert!(SOURCE.lock().is_none(), "irq: test route is still bound");
}

/// Exercise the one authorized waiter. Only a machine without a LAPIC or
/// confined test device may fall back to a synthetic signal.
pub(super) fn test() -> bool {
    let (Some(apic), Some(source)) = (hal::lapic::id(), take_test_interrupt()) else {
        return false;
    };
    with_caps(|_, r| {
        let at = r.slot(SERVER, NOTE).expect("irq: server slot");
        let entry = r.entry(at).expect("irq: server capability");
        assert!(IRQ.lock().bind(entry), "irq: invalid interrupt owner");
        hal::idt::register_handler(VECTOR, receive);
        source.send(apic, VECTOR);
        *SOURCE.lock() = Some(source);
    });

    // A missing PIT leaves IF clear on the boot thread. The LAPIC can still
    // receive this MSI. Allow a bounded wait, restoring the prior state.
    let enabled = hal::cpu::interrupts_enabled();
    hal::cpu::enable_interrupts();
    let delivered = (0..100_000).any(|_| {
        core::hint::spin_loop();
        IRQ.lock().delivered()
    });
    if !enabled {
        hal::cpu::disable_interrupts();
    }
    assert!(delivered, "irq: the test interrupt did not reach its owner");
    crate::info!("irq: delivered the test interrupt to its sole owner");
    true
}
