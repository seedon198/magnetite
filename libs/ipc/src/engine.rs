//! The IPC engine: per-thread IPC state, endpoint queues and the rendezvous.
//!
//! Every operation is a pure state transition. It returns an [`Outcome`]
//! saying whether the calling thread keeps running or blocks, and which
//! threads become ready again. The kernel applies that to the scheduler. A
//! thread reads the result of its operation with [`Ipc::take_result`]: at once
//! if it kept running, or when it resumes after being woken.
//!
//! Errors always land on the thread at fault (ADR 0018). A capability transfer
//! that cannot complete fails the **sender**, whichever side arrived first,
//! and moves nothing; the receiver is never penalized.

use capability::{CapError, CapId, Capability, MessageInfo, Rights, MSG_REGISTERS};
use sched::ThreadId;

use crate::{EndpointQueue, IpcError, Message, NotificationQueue, QueueKind, Received};

/// How many threads the engine tracks: one slot per schedulable thread.
pub const MAX_THREADS: usize = sched::MAX_THREADS;

// Woken thread ids are stored in a byte each.
const _: () = assert!(MAX_THREADS <= u8::MAX as usize);

/// The kernel's access to the threads' capability spaces, which the engine
/// needs only to move a capability with a message.
pub trait CapAccess {
    /// The kernel's object handle, carried opaquely.
    type Obj: Copy;
    /// The capability in thread `t`'s `slot`.
    fn get(&mut self, t: ThreadId, slot: CapId) -> Result<Capability<Self::Obj>, CapError>;
    /// Whether thread `t`'s `slot` exists and is empty (an out-of-range slot
    /// is not empty).
    fn is_empty(&mut self, t: ThreadId, slot: CapId) -> bool;
    /// Copy the capability in thread `s`'s `src` into thread `r`'s empty
    /// `dst`, unchanged: the same rights and badge. The copy is derived from
    /// the sender's capability, so revoking that one takes it back too
    /// (ADR 0020).
    fn transfer(
        &mut self,
        s: ThreadId,
        src: CapId,
        r: ThreadId,
        dst: CapId,
    ) -> Result<(), CapError>;
}

/// What happens to the thread that invoked an operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Effect {
    /// It keeps running; its result is ready in [`Ipc::take_result`].
    Done,
    /// It must block until a later operation wakes it.
    Block,
}

/// The result of one operation: the caller's fate and the threads to make
/// ready again, in order. One operation can wake many threads (a receiver
/// fails every queued sender it cannot take on its way to a match), so the
/// list holds every thread, a byte each.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Outcome {
    /// Whether the caller keeps running or blocks.
    pub caller: Effect,
    wake: [u8; MAX_THREADS],
    len: u8,
}

impl Outcome {
    fn new(caller: Effect) -> Self {
        Self {
            caller,
            wake: [0; MAX_THREADS],
            len: 0,
        }
    }

    fn push(&mut self, t: ThreadId) {
        // Each thread is queued at most once, so it is woken at most once.
        self.wake[usize::from(self.len)] = t.0 as u8;
        self.len += 1;
    }

    /// The threads to make ready again, in order.
    pub fn woken(&self) -> impl Iterator<Item = ThreadId> + '_ {
        self.wake[..usize::from(self.len)]
            .iter()
            .map(|&t| ThreadId(usize::from(t)))
    }
}

/// What a thread is doing, from IPC's point of view.
#[derive(Debug, Clone, Copy)]
enum State {
    /// Not blocked in IPC.
    Idle,
    /// Queued on an endpoint, waiting for a receiver.
    Sending(Pending),
    /// Queued on an endpoint, waiting for a sender. `slot` is where an
    /// incoming capability may land.
    Receiving { slot: Option<CapId> },
    /// The request was taken. Keep its budget and the matching reply slot
    /// here so cancellation never needs the old endpoint again.
    AwaitingReply { call: Call, server: ThreadId },
    /// Queued on a Notification, waiting for a signal.
    Waiting,
}

/// Carried from the sender queue into the reply wait. A timed call can
/// neither send a capability nor consent to receiving one (ADR 0036).
#[derive(Debug, Clone, Copy)]
enum Call {
    Blocking(Option<CapId>),
    Timed(u64),
}

/// A message on its way: everything a queued sender needs to complete later.
#[derive(Debug, Clone, Copy)]
struct Pending {
    msg: Message,
    badge: u64,
    /// The sender's slot holding the capability to transfer, if any.
    cap: Option<CapId>,
    /// Only a call waits for a reply.
    call: Option<Call>,
}

/// One thread's IPC state.
#[derive(Debug, Clone, Copy)]
struct Tcb {
    state: State,
    /// The next thread in the endpoint queue this thread is on.
    next: Option<ThreadId>,
    /// The one-shot reply slot: the caller whose `Call` this thread took.
    reply_to: Option<ThreadId>,
    /// The result of this thread's last operation, until it is taken.
    result: Option<Result<Option<Received>, IpcError>>,
}

impl Tcb {
    const IDLE: Self = Self {
        state: State::Idle,
        next: None,
        reply_to: None,
        result: None,
    };
}

/// The IPC engine: the IPC state of every thread.
pub struct Ipc {
    t: [Tcb; MAX_THREADS],
}

impl Default for Ipc {
    fn default() -> Self {
        Self::new()
    }
}

// The operations take the invocation's parts as plain arguments, matching the
// register ABI one to one; bundling them would only rename them.
#[allow(clippy::too_many_arguments)]
impl Ipc {
    /// No thread is blocked and no result is pending.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            t: [Tcb::IDLE; MAX_THREADS],
        }
    }

    /// Take the result of `me`'s last operation: `Ok(None)` for a completed
    /// send or reply, `Ok(Some(_))` for a receive. `None` while still blocked.
    pub fn take_result(&mut self, me: ThreadId) -> Option<Result<Option<Received>, IpcError>> {
        self.t[me.0].result.take()
    }

    /// Send `msg` through an endpoint capability with `ep_rights` and
    /// `ep_badge`. Blocks until a receiver takes it. With `msg.info.caps()`
    /// of 1, the capability in `cap` is copied to the receiver; that needs
    /// `GRANT` on the endpoint capability.
    pub fn send<C: CapAccess>(
        &mut self,
        caps: &mut C,
        ep: &mut EndpointQueue,
        me: ThreadId,
        ep_rights: Rights,
        ep_badge: u64,
        msg: Message,
        cap: Option<CapId>,
    ) -> Outcome {
        self.send_inner(caps, ep, me, ep_rights, ep_badge, msg, cap, None)
    }

    /// Send `msg` like [`send`](Self::send), then wait for the reply as one
    /// step. The receiver that takes it holds this thread in its reply slot.
    /// `reply_recv_slot` is where a capability carried by the reply may land;
    /// naming none refuses capabilities in the reply.
    pub fn call<C: CapAccess>(
        &mut self,
        caps: &mut C,
        ep: &mut EndpointQueue,
        me: ThreadId,
        ep_rights: Rights,
        ep_badge: u64,
        msg: Message,
        cap: Option<CapId>,
        reply_recv_slot: Option<CapId>,
    ) -> Outcome {
        let call = Some(Call::Blocking(reply_recv_slot));
        self.send_inner(caps, ep, me, ep_rights, ep_badge, msg, cap, call)
    }

    /// Call an endpoint with one budget for both rendezvous and reply.
    /// Zero ticks fails immediately, even if a receiver is already waiting.
    /// Both messages are register-only.
    pub fn call_timeout<C: CapAccess>(
        &mut self,
        caps: &mut C,
        ep: &mut EndpointQueue,
        me: ThreadId,
        ep_rights: Rights,
        ep_badge: u64,
        msg: Message,
        ticks: u64,
    ) -> Outcome {
        self.send_inner(
            caps,
            ep,
            me,
            ep_rights,
            ep_badge,
            msg,
            None,
            Some(Call::Timed(ticks)),
        )
    }

    /// Charge one delivered timer tick to every timed call. For a queued
    /// sender, `with_queue` must run the supplied edit on its endpoint queue
    /// and persist it before returning. No queue is touched once a receiver
    /// has taken the call. The caller's own reply slot survives a nested call.
    pub fn tick(
        &mut self,
        mut with_queue: impl FnMut(ThreadId, &mut dyn FnMut(&mut EndpointQueue)),
    ) -> Outcome {
        let mut out = Outcome::new(Effect::Done);
        for i in 0..MAX_THREADS {
            let (remaining, server) = match &mut self.t[i].state {
                State::Sending(Pending {
                    call: Some(Call::Timed(n)),
                    ..
                }) => (n, None),
                State::AwaitingReply {
                    call: Call::Timed(n),
                    server,
                } => (n, Some(*server)),
                _ => continue,
            };
            *remaining -= 1;
            if *remaining != 0 {
                continue;
            }
            let caller = ThreadId(i);
            if let Some(server) = server {
                self.clear_reply(server, caller);
            } else {
                with_queue(caller, &mut |q| self.unlink(q, caller));
            }
            self.t[i].state = State::Idle;
            self.t[i].result = Some(Err(IpcError::TimedOut));
            out.push(caller);
        }
        out
    }

    fn clear_reply(&mut self, server: ThreadId, caller: ThreadId) {
        let slot = &mut self.t[server.0].reply_to;
        assert_eq!(*slot, Some(caller), "ipc: inconsistent reply slot");
        *slot = None;
    }

    /// Receive through an endpoint capability with `ep_rights`, blocking
    /// until a sender arrives. `recv_slot` is where an incoming capability may
    /// land; it must be empty. Fails with `ReplySlotFull` while a caller
    /// awaits this thread's reply.
    pub fn recv<C: CapAccess>(
        &mut self,
        caps: &mut C,
        ep: &mut EndpointQueue,
        me: ThreadId,
        ep_rights: Rights,
        recv_slot: Option<CapId>,
    ) -> Outcome {
        if let Err(e) = self.recv_checks(caps, me, ep_rights, recv_slot) {
            return self.fail(me, e);
        }
        if self.t[me.0].reply_to.is_some() {
            return self.fail(me, IpcError::ReplySlotFull);
        }
        self.recv_unchecked(caps, ep, me, recv_slot, Outcome::new(Effect::Done))
    }

    /// Answer the thread in `me`'s reply slot with `msg`, waking it and
    /// emptying the slot. A capability in the reply lands in the slot the
    /// caller named in its `Call`; if it named none, the reply fails with
    /// `NoReceiveSlot`. On any failure the caller stays waiting in the slot.
    pub fn reply<C: CapAccess>(
        &mut self,
        caps: &mut C,
        me: ThreadId,
        msg: Message,
        cap: Option<CapId>,
    ) -> Outcome {
        let Some(caller) = self.t[me.0].reply_to else {
            return self.fail(me, IpcError::NoReplySlot);
        };
        let State::AwaitingReply { call, .. } = self.t[caller.0].state else {
            unreachable!("ipc: the thread in a reply slot awaits a reply");
        };
        let slot = match call {
            Call::Blocking(slot) => slot,
            Call::Timed(_) => None,
        };
        let reply = Pending {
            msg,
            badge: 0,
            cap: if msg.info.caps() == 1 { cap } else { None },
            call: None,
        };
        let checked = Self::sender_checks(caps, me, &msg, cap)
            .and_then(|()| Self::transfer_checks(caps, &reply, me, caller, slot));
        if let Err(e) = checked {
            return self.fail(me, e);
        }
        self.t[me.0].reply_to = None;
        self.deliver(caps, reply, me, caller, slot);
        self.t[me.0].result = Some(Ok(None));
        let mut out = Outcome::new(Effect::Done);
        out.push(caller);
        out
    }

    /// `me` is exiting: clear its IPC state. A caller waiting in its reply
    /// slot would otherwise wait forever, so it is woken with `PeerExited`.
    ///
    /// `me` must be running, so it is on no endpoint queue (a blocked thread
    /// cannot exit; it is not executing).
    pub fn exit(&mut self, me: ThreadId) -> Outcome {
        let mut out = Outcome::new(Effect::Done);
        if let Some(caller) = self.t[me.0].reply_to.take() {
            self.t[caller.0].state = State::Idle;
            self.t[caller.0].result = Some(Err(IpcError::PeerExited));
            out.push(caller);
        }
        self.t[me.0] = Tcb::IDLE;
        out
    }

    /// The endpoint behind `ep` is being destroyed: its last capability is
    /// gone (ADR 0020). Every thread queued on it, sender or receiver, is
    /// woken with `Revoked`, and the queue is left empty. A caller already
    /// taken by a receiver is not on the queue; it waits on that receiver's
    /// reply slot, which the endpoint does not own.
    pub fn destroy_endpoint(&mut self, ep: &mut EndpointQueue) -> Outcome {
        let mut out = Outcome::new(Effect::Done);
        while let Some(t) = self.dequeue(ep) {
            self.t[t.0].state = State::Idle;
            self.t[t.0].result = Some(Err(IpcError::Revoked));
            out.push(t);
        }
        out
    }

    /// Wait on a Notification through a capability with `rights`
    /// ([ADR 0022](../../docs/adr/0022-notification-wait.md)): with bits
    /// pending, take them all at once; otherwise block until a signal. The
    /// bits come back as the result's badge, with an empty message. Needs
    /// `RECV`.
    pub fn wait(&mut self, n: &mut NotificationQueue, me: ThreadId, rights: Rights) -> Outcome {
        if !rights.contains(Rights::RECV) {
            return self.fail(me, IpcError::MissingRight);
        }
        if n.signal != 0 {
            self.t[me.0].result = Some(Ok(Some(Self::bits(n))));
            return Outcome::new(Effect::Done);
        }
        self.enqueue(&mut n.waiters, me, QueueKind::Receivers, State::Waiting);
        Outcome::new(Effect::Block)
    }

    /// Signal a Notification: OR `bits` into its word. If any bit is then
    /// pending and a thread waits, the longest waiter wakes with the whole
    /// word, which is cleared. The signaller never blocks.
    pub fn signal(&mut self, n: &mut NotificationQueue, bits: u64) -> Outcome {
        n.signal |= bits;
        let mut out = Outcome::new(Effect::Done);
        if n.signal != 0 {
            if let Some(t) = self.dequeue(&mut n.waiters) {
                self.t[t.0].state = State::Idle;
                self.t[t.0].result = Some(Ok(Some(Self::bits(n))));
                out.push(t);
            }
        }
        out
    }

    /// The Notification behind `n` is being destroyed: every waiter wakes
    /// with `Revoked` (ADR 0020).
    pub fn destroy_notification(&mut self, n: &mut NotificationQueue) -> Outcome {
        self.destroy_endpoint(&mut n.waiters)
    }

    /// Take every pending bit of `n`, as what a waiter receives.
    fn bits(n: &mut NotificationQueue) -> Received {
        let badge = core::mem::take(&mut n.signal);
        Received {
            info: MessageInfo::new(0, 0, 0),
            mr: [0; MSG_REGISTERS],
            badge,
        }
    }

    /// Whether `t` is on an endpoint or Notification queue.
    #[must_use]
    pub fn queued(&self, t: ThreadId) -> bool {
        matches!(
            self.t[t.0].state,
            State::Sending(_) | State::Receiving { .. } | State::Waiting
        )
    }

    /// Stop thread `t` wherever it is in IPC
    /// ([ADR 0023](../../docs/adr/0023-user-threads-and-address-spaces.md)):
    /// take it off the endpoint or Notification queue it waits on, which the
    /// caller passes as `queue`; out of the reply slot of the receiver that
    /// took its `Call`, so that receiver's `Reply` fails with `NoReplySlot`;
    /// and wake a caller waiting in its own reply slot with `PeerExited`. Its
    /// state and any pending result are cleared.
    pub fn stop(&mut self, t: ThreadId, queue: Option<&mut EndpointQueue>) -> Outcome {
        let mut out = Outcome::new(Effect::Done);
        if let Some(caller) = self.t[t.0].reply_to.take() {
            self.t[caller.0].state = State::Idle;
            self.t[caller.0].result = Some(Err(IpcError::PeerExited));
            out.push(caller);
        }
        match self.t[t.0].state {
            State::Sending(_) | State::Receiving { .. } | State::Waiting => {
                if let Some(q) = queue {
                    self.unlink(q, t);
                }
            }
            State::AwaitingReply { server, .. } => self.clear_reply(server, t),
            State::Idle => {}
        }
        self.t[t.0] = Tcb::IDLE;
        out
    }

    /// Remove `t` from `q`, wherever it is in the queue.
    fn unlink(&mut self, q: &mut EndpointQueue, t: ThreadId) {
        let mut prev: Option<ThreadId> = None;
        let mut cur = q.head;
        while let Some(c) = cur {
            if c == t {
                let next = self.t[c.0].next.take();
                match prev {
                    Some(p) => self.t[p.0].next = next,
                    None => q.head = next,
                }
                if q.tail == Some(t) {
                    q.tail = prev;
                }
                if q.head.is_none() {
                    q.kind = QueueKind::Empty;
                }
                return;
            }
            prev = cur;
            cur = self.t[c.0].next;
        }
    }

    /// `Reply` (if the reply slot holds a caller), then `Recv`, as one
    /// operation: a server's loop. With an empty reply slot it just receives.
    /// If the reply fails, the receive does not run.
    pub fn reply_recv<C: CapAccess>(
        &mut self,
        caps: &mut C,
        ep: &mut EndpointQueue,
        me: ThreadId,
        ep_rights: Rights,
        msg: Message,
        cap: Option<CapId>,
        recv_slot: Option<CapId>,
    ) -> Outcome {
        if let Err(e) = self.recv_checks(caps, me, ep_rights, recv_slot) {
            return self.fail(me, e);
        }
        let mut out = Outcome::new(Effect::Done);
        if self.t[me.0].reply_to.is_some() {
            out = self.reply(caps, me, msg, cap);
            if let Some(Err(_)) = self.t[me.0].result {
                return out;
            }
            self.t[me.0].result = None;
        }
        self.recv_unchecked(caps, ep, me, recv_slot, out)
    }

    fn send_inner<C: CapAccess>(
        &mut self,
        caps: &mut C,
        ep: &mut EndpointQueue,
        me: ThreadId,
        ep_rights: Rights,
        ep_badge: u64,
        msg: Message,
        cap: Option<CapId>,
        call: Option<Call>,
    ) -> Outcome {
        if !ep_rights.contains(Rights::SEND) {
            return self.fail(me, IpcError::MissingRight);
        }
        if let Some(Call::Timed(ticks)) = call {
            if msg.info.caps() != 0 {
                return self.fail(me, IpcError::TooManyCaps);
            }
            if ticks == 0 {
                return self.fail(me, IpcError::TimedOut);
            }
        }
        if msg.info.caps() == 1 && !ep_rights.contains(Rights::GRANT) {
            return self.fail(me, IpcError::NoGrant);
        }
        if let Err(e) = Self::sender_checks(caps, me, &msg, cap) {
            return self.fail(me, e);
        }
        // A caller consents to a capability in the reply by naming an empty
        // slot; a full one is its own mistake, refused now rather than failing
        // the server's reply later.
        if let Some(Call::Blocking(Some(slot))) = call {
            if !caps.is_empty(me, slot) {
                return self.fail(me, IpcError::ReceiveSlotFull);
            }
        }
        let pending = Pending {
            msg,
            badge: ep_badge,
            cap: if msg.info.caps() == 1 { cap } else { None },
            call,
        };
        if ep.kind == QueueKind::Receivers {
            let r = ep.head.expect("ipc: a receivers queue has a head");
            let State::Receiving { slot } = self.t[r.0].state else {
                unreachable!("ipc: a queued receiver is in the Receiving state");
            };
            // A transfer the waiting receiver cannot take fails this sender;
            // the receiver keeps waiting.
            if let Err(e) = Self::transfer_checks(caps, &pending, me, r, slot) {
                return self.fail(me, e);
            }
            self.dequeue(ep);
            let mut out = Outcome::new(Effect::Done);
            out.push(r);
            if !self.complete(caps, pending, me, r, slot) {
                out.caller = Effect::Block;
            }
            out
        } else {
            self.enqueue(ep, me, QueueKind::Senders, State::Sending(pending));
            Outcome::new(Effect::Block)
        }
    }

    /// The receive half, after its checks: take the first queued sender whose
    /// message can be delivered, failing (and waking) every sender ahead of it
    /// whose capability transfer cannot complete; block if none is left.
    /// `out` carries wakes from an earlier half of the operation.
    fn recv_unchecked<C: CapAccess>(
        &mut self,
        caps: &mut C,
        ep: &mut EndpointQueue,
        me: ThreadId,
        recv_slot: Option<CapId>,
        mut out: Outcome,
    ) -> Outcome {
        while ep.kind == QueueKind::Senders {
            let s = self.dequeue(ep).expect("ipc: a senders queue has a head");
            let State::Sending(pending) = self.t[s.0].state else {
                unreachable!("ipc: a queued sender is in the Sending state");
            };
            if let Err(e) = Self::transfer_checks(caps, &pending, s, me, recv_slot) {
                self.t[s.0].state = State::Idle;
                self.t[s.0].result = Some(Err(e));
                out.push(s);
                continue;
            }
            if self.complete(caps, pending, s, me, recv_slot) {
                out.push(s);
            }
            out.caller = Effect::Done;
            return out;
        }
        let state = State::Receiving { slot: recv_slot };
        self.enqueue(ep, me, QueueKind::Receivers, state);
        out.caller = Effect::Block;
        out
    }

    /// Checks on the receiving side at invocation: the `RECV` right, and a
    /// named receive slot that exists and is empty.
    fn recv_checks<C: CapAccess>(
        &self,
        caps: &mut C,
        me: ThreadId,
        ep_rights: Rights,
        recv_slot: Option<CapId>,
    ) -> Result<(), IpcError> {
        if !ep_rights.contains(Rights::RECV) {
            return Err(IpcError::MissingRight);
        }
        match recv_slot {
            Some(slot) if !caps.is_empty(me, slot) => Err(IpcError::ReceiveSlotFull),
            _ => Ok(()),
        }
    }

    /// The sender's own checks at invocation: at most one capability, and a
    /// capability actually in the named slot.
    fn sender_checks<C: CapAccess>(
        caps: &mut C,
        me: ThreadId,
        msg: &Message,
        cap: Option<CapId>,
    ) -> Result<(), IpcError> {
        match msg.info.caps() {
            0 => Ok(()),
            1 => match cap {
                Some(src) if caps.get(me, src).is_ok() => Ok(()),
                _ => Err(IpcError::SourceEmpty),
            },
            _ => Err(IpcError::TooManyCaps),
        }
    }

    /// Whether `p`'s capability (if any) can move from `s` to `r`'s `slot`
    /// right now. Checked again at every rendezvous: the source may have been
    /// emptied, or the receive slot filled, since the threads queued.
    fn transfer_checks<C: CapAccess>(
        caps: &mut C,
        p: &Pending,
        s: ThreadId,
        r: ThreadId,
        slot: Option<CapId>,
    ) -> Result<(), IpcError> {
        let Some(src) = p.cap else {
            return Ok(());
        };
        if caps.get(s, src).is_err() {
            return Err(IpcError::SourceEmpty);
        }
        let Some(slot) = slot else {
            return Err(IpcError::NoReceiveSlot);
        };
        if !caps.is_empty(r, slot) {
            return Err(IpcError::ReceiveSlotFull);
        }
        Ok(())
    }

    /// Complete a rendezvous of sender `s` and receiver `r` (transfer already
    /// checked): deliver the message and capability, then settle the sender.
    /// A `Call` sender moves to awaiting its reply and fills `r`'s reply slot;
    /// any other sender is done. Returns whether the sender may run (it then
    /// has its result).
    fn complete<C: CapAccess>(
        &mut self,
        caps: &mut C,
        p: Pending,
        s: ThreadId,
        r: ThreadId,
        slot: Option<CapId>,
    ) -> bool {
        self.deliver(caps, p, s, r, slot);
        match p.call {
            Some(call) => {
                self.t[s.0].state = State::AwaitingReply { call, server: r };
                self.t[r.0].reply_to = Some(s);
                false
            }
            None => {
                self.t[s.0].state = State::Idle;
                self.t[s.0].result = Some(Ok(None));
                true
            }
        }
    }

    /// Deliver `p` from `s` to `r`: only `length` registers, the rest zero,
    /// and the capability (already checked) copied into `r`'s `slot`.
    fn deliver<C: CapAccess>(
        &mut self,
        caps: &mut C,
        p: Pending,
        s: ThreadId,
        r: ThreadId,
        slot: Option<CapId>,
    ) {
        let mut arrived = 0;
        if let (Some(src), Some(dst)) = (p.cap, slot) {
            caps.transfer(s, src, r, dst)
                .expect("ipc: transfer source and destination checked");
            arrived = 1;
        }
        let len = usize::from(p.msg.info.length());
        let mut mr = [0; MSG_REGISTERS];
        mr[..len].copy_from_slice(&p.msg.mr[..len]);
        let info = MessageInfo::new(p.msg.info.label(), p.msg.info.length(), arrived);
        self.t[r.0].state = State::Idle;
        self.t[r.0].result = Some(Ok(Some(Received {
            info,
            mr,
            badge: p.badge,
        })));
    }

    /// End `me`'s operation with `e`: it keeps running and nothing changes.
    fn fail(&mut self, me: ThreadId, e: IpcError) -> Outcome {
        self.t[me.0].result = Some(Err(e));
        Outcome::new(Effect::Done)
    }

    /// Append `t` to `ep`'s queue, in `state`.
    fn enqueue(&mut self, ep: &mut EndpointQueue, t: ThreadId, kind: QueueKind, state: State) {
        debug_assert!(ep.kind == QueueKind::Empty || ep.kind == kind);
        self.t[t.0].state = state;
        self.t[t.0].next = None;
        match ep.tail {
            Some(tail) => self.t[tail.0].next = Some(t),
            None => ep.head = Some(t),
        }
        ep.tail = Some(t);
        ep.kind = kind;
    }

    /// Remove and return the head of `ep`'s queue.
    fn dequeue(&mut self, ep: &mut EndpointQueue) -> Option<ThreadId> {
        let head = ep.head?;
        ep.head = self.t[head.0].next.take();
        if ep.head.is_none() {
            ep.tail = None;
            ep.kind = QueueKind::Empty;
        }
        Some(head)
    }
}
