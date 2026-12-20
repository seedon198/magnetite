//! One owner-bound, non-transferable edu interrupt (ADR 0039). All live
//! transitions run under IPC with interrupts disabled on the single CPU.

use capability::{mdb, CapError, Capability, InvokeError, ObjectKind, ObjectRef, Rights, SlotRef};
use hal::{idt, lapic, pci_function::EduMsi, sync::SpinLock, vtd::Unit};
use ipc::{DriverInterrupt, Ipc, IpcError, Outcome};
use sched::ThreadId;

use crate::{cspace::Registry, iommu::TestInterrupt};

// Separate from the retired kernel demo vector and its remapping entry.
const VECTOR: u8 = 0x41;
const INDEX: u8 = 1;
const IRQ: ObjectRef = ObjectRef::new(ObjectKind::Interrupt, 0);

enum State {
    Off,
    Ready(TestInterrupt),
    Live(Route),
}

struct Route {
    claim: ObjectRef,
    notification: DriverInterrupt,
    msi: EduMsi,
    unit: Unit,
    entry: vtd::InterruptEntry,
}

impl Route {
    fn enable(&self) {
        self.unit
            .set_interrupt(INDEX, Some(self.entry))
            .expect("irq: enable route");
        self.msi.enable(INDEX);
    }

    fn mask(&self) {
        self.msi.mask();
        self.unit
            .set_interrupt(INDEX, None)
            .expect("irq: mask route");
    }
}

static STATE: SpinLock<State> = SpinLock::new(State::Off);

/// Called once, after both source checks in the kernel demo succeeded.
pub(crate) fn prepare(source: TestInterrupt) {
    *STATE.lock() = State::Ready(source);
}

/// With DeviceControl and write authority over the claim, Thread and CNode,
/// install the only receiving capability as a child of the PCI claim.
pub(crate) fn grant(
    reg: &mut Registry,
    parent: SlotRef,
    thread: ThreadId,
    dst: SlotRef,
) -> Result<(), InvokeError> {
    let claim = reg.cap(parent).map_err(InvokeError::Cap)?.object;
    if reg.of(thread) != Some(dst.cnode) || !crate::thread::is_running(thread) {
        return Err(InvokeError::Unsupported);
    }
    let mut state = STATE.lock();
    let State::Ready(source) = &*state else {
        return Err(InvokeError::Unsupported);
    };
    let (sid, unit) = source.requester();
    let msi = crate::device::edu_msi(claim, sid).ok_or(InvokeError::Unsupported)?;
    let apic = lapic::id().ok_or(InvokeError::Unsupported)?;
    let entry = vtd::InterruptEntry::new(sid, apic, VECTOR).ok_or(InvokeError::Unsupported)?;
    mdb::insert_child(reg, parent, dst, Capability::new(IRQ, Rights::RECV))
        .map_err(|e| InvokeError::Cap(CapError::from(e)))?;
    let route = Route {
        claim,
        notification: DriverInterrupt::new(thread),
        msi,
        unit,
        entry,
    };
    idt::register_handler(VECTOR, receive);
    route.enable();
    *state = State::Live(route);
    Ok(())
}

fn receive(_: &mut idt::TrapFrame) {
    let mut ipc = super::IPC.lock();
    let outcome = {
        let mut state = STATE.lock();
        if let State::Live(route) = &mut *state {
            let delivery = route.notification.deliver(&mut ipc);
            if delivery.is_some() {
                route.mask();
            }
            delivery
        } else {
            None
        }
    };
    if let Some(outcome) = outcome {
        super::wake(&outcome);
    }
    lapic::eoi();
}

pub(super) fn wait(ipc: &mut Ipc, me: ThreadId) -> Result<Outcome, IpcError> {
    match &mut *STATE.lock() {
        State::Live(route) => route.notification.wait(ipc, me),
        _ => Err(IpcError::Revoked),
    }
}

pub(crate) fn rearm(me: ThreadId) -> Result<(), InvokeError> {
    let mut state = STATE.lock();
    let State::Live(route) = &mut *state else {
        return Err(InvokeError::Unsupported);
    };
    if !route.notification.rearm(me) {
        return Err(InvokeError::Unsupported);
    }
    route.enable();
    Ok(())
}

pub(crate) fn destroyed(ipc: &mut Ipc, object: ObjectRef) {
    if matches!(object.kind, ObjectKind::Interrupt | ObjectKind::PciDevice) {
        retire(ipc, |route| object == IRQ || object == route.claim);
    }
}

pub(super) fn stopping(ipc: &mut Ipc, thread: ThreadId) {
    retire(ipc, |route| route.notification.owner() == Some(thread));
}

/// Disconnect before releasing the config page or recycling the thread.
/// The receive handler only acknowledges late vectors in State::Off.
fn retire(ipc: &mut Ipc, matches: impl FnOnce(&Route) -> bool) {
    let mut state = STATE.lock();
    let State::Live(route) = &mut *state else {
        return;
    };
    if !matches(route) {
        return;
    }
    let outcome = route.notification.retire(ipc);
    route.mask();
    *state = State::Off;
    drop(state);
    super::wake(&outcome);
}
