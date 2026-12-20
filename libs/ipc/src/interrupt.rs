//! One interrupt, one private Notification and one waiting owner (ADR 0035).

use capability::{mdb::Entry, ObjectKind, ObjectRef, Rights};
use sched::ThreadId;

use crate::NotificationQueue;

#[derive(PartialEq, Eq)]
enum State {
    Free,
    Armed(ObjectRef),
    Delivered(ObjectRef),
    Retired,
}

/// A single-use vector. The caller looks up the owner's designated slot
/// under the capability lock both at bind time and at interrupt time.
pub struct Interrupt {
    owner: ThreadId,
    state: State,
}

fn private(entry: Entry<ObjectRef>) -> bool {
    entry.cap.object.kind == ObjectKind::Notification
        && entry.cap.rights == Rights::RECV
        && entry.link == Default::default()
}

impl Interrupt {
    /// Reserve the vector for this thread.
    #[must_use]
    pub const fn new(owner: ThreadId) -> Self {
        Self {
            owner,
            state: State::Free,
        }
    }

    /// Bind a receive-only Notification with no parent or copies.
    #[must_use]
    pub fn bind(&mut self, entry: Entry<ObjectRef>) -> bool {
        if self.state != State::Free || !private(entry) {
            return false;
        }
        self.state = State::Armed(entry.cap.object);
        true
    }

    /// Consume the interrupt only if the same private Notification still
    /// belongs to the owner and that thread is its only waiter.
    #[must_use]
    pub fn deliver(&mut self, entry: Entry<ObjectRef>, queue: &NotificationQueue) -> bool {
        if self.state != State::Armed(entry.cap.object)
            || !private(entry)
            || queue.waiters.head != Some(self.owner)
            || queue.waiters.tail != Some(self.owner)
            || queue.signal != 0
        {
            return false;
        }
        self.state = State::Delivered(entry.cap.object);
        true
    }

    /// Whether the handler has delivered its one signal.
    #[must_use]
    pub fn delivered(&self) -> bool {
        matches!(self.state, State::Delivered(_))
    }

    /// Disconnect before destroying a Notification. A true result requires
    /// synchronous removal of the hardware route. Never recycle the vector.
    #[must_use]
    pub fn revoke(&mut self, object: ObjectRef) -> bool {
        if self.state != State::Armed(object) && self.state != State::Delivered(object) {
            return false;
        }
        self.state = State::Retired;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use capability::{Capability, SlotRef};

    const OWNER: ThreadId = ThreadId(5);
    const OTHER: ThreadId = ThreadId(6);

    fn note(phys: u64) -> Entry<ObjectRef> {
        Entry {
            cap: Capability::new(ObjectRef::new(ObjectKind::Notification, phys), Rights::RECV),
            link: Default::default(),
        }
    }

    fn waiting(t: ThreadId) -> NotificationQueue {
        let mut q = NotificationQueue::default();
        let out = crate::Ipc::new().wait(&mut q, t, Rights::RECV);
        assert_eq!(out.caller, crate::Effect::Block);
        q
    }

    #[test]
    fn only_a_private_receive_only_notification_can_bind() {
        let mut irq = Interrupt::new(OWNER);
        let mut entry = note(1);
        entry.cap.object.kind = ObjectKind::Endpoint;
        assert!(!irq.bind(entry));
        entry = note(1);
        entry.cap.rights = Rights::ALL;
        assert!(!irq.bind(entry));
        entry = note(1);
        entry.link.next = Some(SlotRef::new(1, 2));
        assert!(!irq.bind(entry));
    }

    #[test]
    fn checks_the_owner_again_and_delivers_once() {
        let mut irq = Interrupt::new(OWNER);
        let owner = note(1);
        assert!(irq.bind(owner));
        assert!(!irq.bind(note(2)));
        assert!(!irq.deliver(owner, &waiting(OTHER)));
        let mut q = waiting(OWNER);
        assert!(!irq.deliver(note(2), &q));
        let mut copied = owner;
        copied.link.next = Some(SlotRef::new(2, 4));
        assert!(!irq.deliver(copied, &q));
        q.signal = 1;
        assert!(!irq.deliver(owner, &q));
        q.signal = 0;
        q.waiters.tail = Some(OTHER);
        assert!(!irq.deliver(owner, &q));
        q.waiters.tail = Some(OWNER);
        assert!(irq.deliver(owner, &q));
        assert!(irq.delivered());
        assert!(!irq.deliver(owner, &q));
        assert!(irq.revoke(owner.cap.object));
        assert!(!irq.deliver(owner, &q));
    }

    #[test]
    fn revocation_before_delivery_cannot_redirect_a_late_interrupt() {
        let mut irq = Interrupt::new(OWNER);
        let owner = note(1);
        assert!(irq.bind(owner));
        assert!(!irq.revoke(note(2).cap.object));
        assert!(irq.revoke(owner.cap.object));
        assert!(!irq.revoke(owner.cap.object));
        assert!(!irq.bind(note(2)));
        assert!(!irq.bind(owner));
        assert!(!irq.deliver(owner, &waiting(OWNER)));
    }
}
