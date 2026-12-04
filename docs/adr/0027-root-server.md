# 0027: A root server that stays, and boot checks in a task of their own

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

Epic #20 asks for a root server that bootstraps the user-space tree.
`user/root` is mostly boot-time checks: it starts each server, proves it
works, revokes it and exits, and the kernel then reaps it and asserts that
every frame came back. Nothing in user space is running after boot.

## Options considered

1. **One task: check, clean up, then start the servers and stay.**
   - Pros: one program.
   - Cons: the task is never reaped, so the boot loses its proof that
     reaping takes everything back (ADR 0020, #105).
2. **Two boot modules, run one after the other:** a checks task, reaped as
   today, then a root server that stays.
   - Pros: every existing check stays as it is, and the root server holds
     only what serving needs.
   - Cons: a second boot task for the kernel to set up.
3. **The checks task starts the root server** as a child.
   - Pros: no new kernel loading.
   - Cons: the checks task could then never exit without taking it along.

## Decision

Option 2.

- Today's `user/root` becomes **`user/checks`**. The kernel runs it first and
  reaps it, with the same assertions.
- A new, small **`user/root`** runs after it, with the same capabilities and
  fresh memory. It starts the device manager and the serial driver, confirms
  each is ready, reports to the kernel, and then waits for good.
- The **device manager keeps running**: after its scan it serves an endpoint
  that answers "which is function number `i`?", so a later driver can ask for
  its device.
- The **serial driver keeps running**, serving its endpoint. The line the
  boot test reads from COM2 is sent by the root server.
- Starting a program from an Untyped moves into `libs/server`, so both tasks
  use one copy.
- The kernel logs `ready:` only once the root server has reported.

*As built:*
- `server::start` takes the slots to build in; both tasks use it.
- The device manager's reply is `pci::Function::to_words`; it remembers 32
  functions.
- The checks task has console badge 1 and the root server badge 2; the kernel
  takes each one's report only from its own badge.
- The root server's memory is never reclaimed, since it never exits. If it
  cannot start its servers it exits, and the kernel panics.

## Consequences

- After boot, user-space servers are running, each with only what it was
  given.
- The root server holds the hardware capabilities for the life of the system;
  it is small, so it can be reviewed as part of what is trusted.
- A server that faults stays down. **Revisit** restarting with a fault
  notification, which the kernel does not have.
- M5 is then complete, and can be released as v0.5.0.
