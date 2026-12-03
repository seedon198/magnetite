# 0024: The root task loads programs

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

ADR 0023 lets the root task build a task from its own memory, but the only
program it could give one was a few hand-assembled instructions: the ELF
loader is in the kernel (`task::spawn`), for boot modules. M5's servers are
separate programs the root task must start.

## Options considered

1. **Embed each program's ELF in the root task** and load it in user space.
   - Pros: no new kernel code or authority.
   - Cons: changing a server rebuilds the root task, and the images sit in
     its memory.
2. **The kernel gives the root task read-only Frame capabilities to boot
   modules.**
   - Pros: programs stay separate files on the boot medium.
   - Cons: new kernel surface: capabilities over bootloader memory, and a way
     to tell the root task where each module is.
3. **A system call that loads a module.** Puts policy back in the kernel,
   which ADR 0023 set out to remove.

## Decision

Option 1 for now. `xtask` builds the embedded program first and passes its
path to `user/root/build.rs`. The pure `loader` crate turns the image into
pages with an access each (never writable and executable), on top of the
`elf` validator the kernel already uses; the root task implements the
mapping with its own capabilities, paying for every frame and table from one
child Untyped, so one revoke takes the program back.

## Consequences

- Every boot loads, starts and revokes the `hello` program.
- A build without `xtask` embeds an empty image, which fails at boot.
- **Revisit** (option 2) when programs outgrow the root task's image, or must
  be replaced without rebuilding it.
