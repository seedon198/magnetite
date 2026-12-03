# 0026: An I/O port capability, and a serial driver in user space

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

M5 needs one driver proven end to end as a server (#20). A 16550 serial port
is the smallest: eight I/O ports, no DMA, and it can be polled. Ring 3 has no
way to reach I/O ports. COM1 carries the kernel's log; COM2 (`0x2F8` to
`0x2FF`) is unused.

## Options considered

1. **A capability over a port range, used through system calls.**
   - Pros: every access is checked against the capability; revoke takes
     effect at once; no per-thread hardware state.
   - Cons: a system call per byte.
2. **The TSS I/O permission bitmap**, so a driver runs `in` and `out` itself.
   - Pros: fast.
   - Cons: an 8 KiB bitmap to switch with each thread, and revoke must find
     and rewrite it. More `unsafe`, and `libs/sys` would grow port I/O.
3. **The kernel keeps the driver** and offers send and receive calls.
   - Pros: least work.
   - Cons: it proves nothing about drivers outside the kernel.

## Decision

Option 1.

- A new object kind, **`IoPort`**, names a range of ports. The kernel makes
  one, for COM2 only, and gives it to the root task. Tasks cannot create or
  widen one: it cannot be retyped, and copies cover the same range.
- Two methods, a byte at a time: **`IoPortRead(offset)`** (`READ`) and
  **`IoPortWrite(offset, byte)`** (`WRITE`). An offset outside the range is
  refused.
- **`user/serial`** is a server the root task loads and gives the capability.
  It checks the UART answers (loopback), then serves an endpoint: a client's
  `Call` carries bytes to send. It polls; there are no interrupts.
- **Pure driver logic** in `libs/uart`, over a trait for register access, so
  it is host-tested.
- **Every boot** sends a line through the server, and the boot test reads it
  from COM2's output.

*As built:*
- The driver signals 1 when ready, or 2 if no chip answers.
- A request's label is its byte count (32 at most); the reply's first word is
  the count sent.
- The HAL's safe port functions accept COM2's ports and nothing else, so a
  second range needs a deliberate change there.

## Consequences

- A driver runs with exactly eight ports, and revoke takes them back.
- No DMA and no new memory mappings, so no new way to reach memory.
- A machine without COM2 reports it and carries on.
- A polling driver can use its whole time slice waiting.
- **Revisit** when a driver needs interrupts (a Notification bound to an
  interrupt line), or throughput that a call per byte cannot give.
