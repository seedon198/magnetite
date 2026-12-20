//! A driver's private interrupt Notification (ADR 0039).

use capability::Rights;
use sched::ThreadId;

use crate::{Ipc, IpcError, NotificationQueue, Outcome};

/// A non-transferable source. Each hardware enable permits at most one signal.
/// The kernel serializes these operations with masking and invalidation.
pub struct DriverInterrupt {
    owner: Option<ThreadId>,
    armed: bool,
    queue: NotificationQueue,
}

impl DriverInterrupt {
    /// Grant one initially armed interrupt to a live thread.
    #[must_use]
    pub fn new(owner: ThreadId) -> Self {
        Self {
            owner: Some(owner),
            armed: true,
            queue: NotificationQueue::default(),
        }
    }

    /// The only thread that may receive or rearm, until retirement.
    #[must_use]
    pub fn owner(&self) -> Option<ThreadId> {
        self.owner
    }

    /// Receive the latched bit or wait for the next event.
    ///
    /// # Errors
    /// A retired binding or another thread, even with the same CNode.
    pub fn wait(&mut self, ipc: &mut Ipc, thread: ThreadId) -> Result<Outcome, IpcError> {
        if self.owner.ok_or(IpcError::Revoked)? != thread {
            return Err(IpcError::MissingRight);
        }
        Ok(ipc.wait(&mut self.queue, thread, Rights::RECV))
    }

    /// Latch one bit or wake the owner. Mask before applying the outcome.
    #[must_use]
    pub fn deliver(&mut self, ipc: &mut Ipc) -> Option<Outcome> {
        if !self.armed {
            return None;
        }
        self.armed = false;
        Some(ipc.signal(&mut self.queue, 1))
    }

    /// Accept only one rearm by the owner after consuming the event.
    #[must_use]
    pub fn rearm(&mut self, thread: ThreadId) -> bool {
        if self.owner != Some(thread) || self.armed || self.queue.signal != 0 {
            return false;
        }
        self.armed = true;
        true
    }

    /// Discard pending bits, detach permanently and wake a waiter with Revoked.
    #[must_use]
    pub fn retire(&mut self, ipc: &mut Ipc) -> Outcome {
        self.owner = None;
        self.armed = false;
        self.queue.signal = 0;
        ipc.destroy_notification(&mut self.queue)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Effect;

    const OWNER: ThreadId = ThreadId(5);
    const OTHER: ThreadId = ThreadId(6);

    #[test]
    fn only_the_owner_can_wait_and_rearm_after_delivery() {
        let mut ipc = Ipc::new();
        let mut irq = DriverInterrupt::new(OWNER);
        assert!(!irq.rearm(OWNER));
        assert_eq!(irq.wait(&mut ipc, OTHER), Err(IpcError::MissingRight));
        assert_eq!(irq.wait(&mut ipc, OWNER).unwrap().caller, Effect::Block);
        let wake = irq.deliver(&mut ipc).unwrap();
        assert!(wake.woken().eq([OWNER]));
        assert_eq!(ipc.take_result(OWNER).unwrap().unwrap().unwrap().badge, 1);
        assert!(!irq.rearm(OTHER));
        assert!(irq.deliver(&mut ipc).is_none());
        assert!(irq.rearm(OWNER));
        assert!(!irq.rearm(OWNER));
        // A second MSI before the owner waits must be latched.
        assert_eq!(irq.deliver(&mut ipc).unwrap().woken().count(), 0);
        assert!(!irq.rearm(OWNER));
        assert_eq!(irq.wait(&mut ipc, OWNER).unwrap().caller, Effect::Done);
        assert_eq!(ipc.take_result(OWNER).unwrap().unwrap().unwrap().badge, 1);
        assert!(irq.rearm(OWNER));
    }

    #[test]
    fn retirement_cancels_a_waiter_and_thread_reuse_cannot_revive_it() {
        let mut ipc = Ipc::new();
        let mut irq = DriverInterrupt::new(OWNER);
        irq.wait(&mut ipc, OWNER).unwrap();
        assert!(irq.retire(&mut ipc).woken().eq([OWNER]));
        assert_eq!(ipc.take_result(OWNER), Some(Err(IpcError::Revoked)));
        assert!(!ipc.queued(OWNER));
        assert_eq!(irq.retire(&mut ipc).woken().count(), 0);
        ipc.exit(OWNER);
        assert!(irq.deliver(&mut ipc).is_none());
        assert!(!irq.rearm(OWNER));
        assert_eq!(irq.wait(&mut ipc, OWNER), Err(IpcError::Revoked));
    }

    #[test]
    fn retirement_drops_a_signal_that_arrived_before_wait() {
        let mut ipc = Ipc::new();
        let mut irq = DriverInterrupt::new(OWNER);
        assert!(irq.deliver(&mut ipc).is_some());
        assert_eq!(irq.retire(&mut ipc).woken().count(), 0);
        assert_eq!(irq.queue.signal, 0);
        assert_eq!(irq.wait(&mut ipc, OWNER), Err(IpcError::Revoked));
        assert_eq!(irq.owner(), None);
    }
}
