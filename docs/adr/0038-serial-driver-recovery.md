# 0038: Restart the serial driver once during its startup probe

- **Status:** Accepted
- **Date:** 2026-12-20

## Context

A server can fault before reporting readiness. Waiting for its startup
Notification gives the caller no indication that the server has exited.
The [serial driver](0026-io-port-capability.md) is a useful first case for
recovery (#207). It has one client, eight I/O ports, no DMA and a loopback
test that can run again before any client bytes leave the chip.

## Decision

[Root](../../user/root/src/main.rs) and the [boot checks](../../user/checks/src/main.rs)
share a [serial supervisor](../../libs/server/src/serial.rs). Root uses
the same embedded image on both attempts. Only the checks task embeds a
deliberately faulting first image.

### Startup protocol

Replace the serial readiness signal with a register-only endpoint call.
The driver takes the request before initializing COM2, so the kernel can
report `PeerExited` if the thread exits while holding the reply slot.
The supervisor accepts only the exact reply format below.

| Operation | Request | Reply with label 0 and four words |
|---|---|---|
| Initial probe | Label `0x100`, zero words | `[1, 0, 0, 0]` for ready or `[2, 0, 0, 0]` for absent |
| Write | Label 1 to 32, four little-endian words holding that many bytes | `[count, 0, 0, 0]` with the full byte count |

Each call has the [200-tick budget](0036-bounded-ipc-calls.md). A
timerless kernel returns `Unsupported` before delivery. Only that case
uses blocking `Call`. An exit before receiving the probe can leave an
unanswered request in the queue. With ticks it times out. Without ticks
this wait remains unbounded.

### Handoff

The driver gets a `RECV` endpoint in slot 2 and COM2 with `READ | WRITE`
in slot 4. Only the checks task also grants a `SEND` Notification in slot 1
to verify endpoint destruction. The driver has no console, CNode or
address-space capability.

1. Reserve a child Untyped and record the first available frame slot.
   Build the endpoint, CNode, address space, Thread, frames and page
   tables from this child. Copy the required capabilities before resume.
2. If the probe fails or reports absent hardware, suspend the Thread,
   delete its COM2 capability through the child's CNode and revoke all
   descendants of the child Untyped. Complete every revoke batch before
   rewinding the slot cursor. A cleanup failure prevents reuse.
3. Only the first probe's `PeerExited` permits a new launch. Rebuild the
   entire driver, including its endpoint, in the reclaimed budget. Restore
   register access by clearing the divisor latch, disable interrupts,
   program the divisor and format, clear the FIFOs and run the loopback
   test again. Only a ready reply allows client bytes to be sent.
4. An absent UART allows startup to continue without a serial driver.
   A second exit, a malformed reply or a timeout fails startup. No write
   is replayed. An incomplete acknowledgement can mean some or all of
   the bytes have already reached the wire.

## Consequences

This changes the serial protocol in [ADR 0026](0026-io-port-capability.md)
and the startup policy in [ADR 0027](0027-root-server.md). It adds no
kernel interfaces. `PeerExited` covers a normal exit, a stop and a fault.
The kernel log distinguishes the page fault in the boot check.

Recovery covers a single startup probe. A general watcher for idle
servers, multiple clients, shared buffers and DMA devices would need a
separate design. Restarting after an arbitrary failed write could produce
duplicate output, so writes fail back to the caller.

## Verification

The [checks-only driver](../../user/serial/src/fault.rs) leaves the UART
in loopback with its divisor latch set and reads the unmapped address
`0x207000` before replying. The [QEMU tests](../../scripts/boot-test.sh)
require one such fault, a successful restart and exactly one line each
from the replacement and root's own driver. The `uefi-no-com2` test
requires both clients to report the missing port and forbids a write.

[Supervisor tests](../../libs/server/src/tests.rs) check cleanup order,
slot reuse, capability grants, the restart limit, failed cleanup and write
errors. [UART tests](../../libs/uart/src/tests.rs) start with stale data,
interrupts enabled and the divisor latch set.
