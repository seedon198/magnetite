# 0036: Bound synchronous IPC calls with timer ticks

- **Status:** Accepted
- **Date:** 2026-12-20

## Context

A server can take a request and never reply. It can also stop receiving,
leaving its clients in an endpoint queue. Both cases block an ordinary
[`Call`](0018-synchronous-ipc.md) indefinitely (#206). Root needs to bound
its waits for the device manager, drivers and packet parser. These requests
and replies use only message registers.

## Decision

Add `CallTimeout` (syscall 8) on Endpoint capabilities with `SEND`.
The [ABI](../architecture/syscalls.md#numbers) uses `r13` for a relative
`u64` tick budget. Require zero capabilities and `NO_SLOT` in `r12`.
A capability transfer could outlive a timeout and would need separate
ownership rules. Existing `Call`, kernel object methods and server loops
keep their ABI.

A zero budget returns `TimedOut` (24) before delivery. Without a calibrated
periodic timer, a positive budget returns `Unsupported` before delivery.
Otherwise each delivered LAPIC timer interrupt consumes one tick, including
the first interrupt after blocking. Taking the request carries the remaining
budget into the reply wait.

### Expiry and races

The timer scans the 64 thread slots under the IPC lock, with interrupts
off, before choosing the next thread. Each expired caller becomes runnable
once with `TimedOut`.

- While queued, unlink the sender from its endpoint, preserving FIFO order.
- After delivery, clear only the matching one-shot slot in the receiving
  thread. Never follow the old endpoint reference, since the endpoint may
  already have been destroyed. Preserve any caller waiting in the expiring
  thread's own slot so a nested call can return an error to its client.

The first operation to complete under the lock wins. A reply, peer exit
(`PeerExited`) or destruction of an endpoint with a queued caller
(`Revoked`) removes the timed state. Stopping the caller removes it too.
There is no separate timer entry to cancel or carry into a reused thread.

A late `Reply` sees `NoReplySlot` even if the same client has queued a new
request. An empty-slot `ReplyRecv` drops the outgoing reply and receives
the next request. Once a server takes a new call its slot belongs to that
call. The server must pair each reply with the request it took.

### Root server policy

[Root](../../user/root/src/main.rs) gives each service request 200 ticks
(about two seconds at 100 Hz). It falls back to `Call` only on
`Unsupported` before delivery, preserving cooperative boot. On timeout it
reports the error and exits startup. It neither retries the operation nor
reuses a shared request page.

## Consequences

Expiry bounds the wait in delivered ticks. Interrupt masking can delay a
tick and scheduling can delay execution after wakeup. A server can still
process a delivered message, even if it had no CPU time before expiry.
Device writes and accesses to shared memory may continue. A client must
establish completion or stop the server before reusing shared buffers.

The scan needs no allocation. Unlinking multiple expired callers can take
a queue walk per caller, bounded by the same thread limit. Revisit the
scan if that limit grows. Timerless machines still have unbounded ordinary
calls, and this change introduces no watchdog or restart policy.

## Alternatives

Waiting for a reply or a Notification would require a new wait operation
and a source of timer notifications. A watchdog that revokes a server
would also interrupt unrelated clients. A timeout can release one caller
without changing the server's authority.

## Verification

The [IPC tests](../../libs/ipc/src/lib.rs) cover queue order, one shared
budget, nested calls, failed transfers, teardown and late replies during
thread reuse. The [boot checks](../../user/checks/src/main.rs) exercise
both timeout phases and a successful call from ring 3. The
[QEMU harness](../../scripts/boot-test.sh) checks the timerless result
separately.
