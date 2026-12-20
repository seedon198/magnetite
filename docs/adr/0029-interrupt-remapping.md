# 0029: Interrupt remapping that blocks every device interrupt

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

[ADR 0028](0028-iommu-default-deny.md) blocks DMA to memory, but a device
write to `0xFEExxxxx` is an interrupt request, not a memory access. A driver
that controls its device's DMA could so send the CPU any vector. No task can
start a DMA yet, so this must be closed before one can.

The kernel takes no device interrupts: its timer is the local APIC's, the
legacy PIC is masked and serial is polled.

## Options considered

**When**

1. **Before the first driver.**
   - Pros: a driver is confined from the start.
   - Cons: one more step before a disk is read.
2. **Later, with a known limit.**
   - Pros: a disk driver sooner.
   - Cons: until then any driver with DMA can disturb the kernel.

**Invalidation.** Interrupt remapping caches its entries, and only the
invalidation queue can invalidate them.

A. **Use the queue for everything**, DMA translation included.
   - Pros: one path, which later DMA mapping needs anyway. The specification
     does not allow mixing it with register invalidation.
   - Cons: replaces the register invalidation just written.
B. **Register invalidation for DMA, the queue only for interrupts.**
   - Cons: not allowed once the queue is on.

## Decision

Options 1 and A.

- Each unit gets an invalidation queue, and all invalidation goes through it.
- Each unit gets an interrupt remapping table with no entries, in xAPIC mode,
  and remapping is turned on with compatibility format interrupts disabled.
  So every device interrupt is faulted.
- A unit that cannot remap interrupts, or a platform whose DMAR table does not
  allow it, keeps DMA blocked, and **no capability that allows DMA is given
  out**, as with no IOMMU.
- The kernel records one answer, "devices are confined", which later steps
  must check.
- Boot tests run with `intremap=on`. The `edu` device is made to send a
  message-signalled interrupt, and the kernel requires a recorded fault. One
  new mode with `intremap=off` checks that such a machine boots and is not
  reported as confined.

*As built:*
- A unit with no invalidation queue cannot remap interrupts either. Its DMA
  is still blocked, invalidated through registers, and its queue is never on.
- A unit without a queue, or any failure turning remapping on, leaves devices
  not confined.

## Consequences

- All device interrupts start blocked. [ADR 0035](0035-device-interrupts.md)
  describes a temporary exception for the QEMU boot test. That route is
  removed before user programs start.
- QEMU may let compatibility format interrupts through even when they are
  disabled. The test therefore sends a remappable format request; blocking
  compatibility format would rest on the specification, not on a test.
- The kernel's own timer is not a device interrupt and is unaffected.
- Machines without interrupt remapping get no DMA drivers.
- Intel only, as before.
