# 0039: Give a user driver one revocable, rearmable MSI

- **Status:** Proposed
- **Date:** 2026-12-20

## Context

[ADR 0035](0035-device-interrupts.md) showed that VT-d can route a test
interrupt to a kernel IPC server and then block further requests. A driver
in ring 3 adds two requirements. It must handle repeated interrupts, and
the route must stop working when the owner exits or loses authority.
The [device threat model](../architecture/threat-model.md#device-access)
requires the kernel to keep control of the source, destination and vector.

## Options considered

1. Bind a driver-supplied Notification. Other holders or senders could steal
   a wakeup or fake one. Sharing and deletion would require extra checks.
2. Give one thread an Interrupt capability with a kernel-private Notification
   and no means to delegate it. The kernel can keep its lifetime within that
   of a single device claim.

## Decision

Implement option 2 for QEMU's `edu` test device only (#211). Disk and
network drivers still poll.

### Authority

- `DeviceGrantInterrupt` requires `WRITE` on DeviceControl, a live
  [PciDevice claim](0030-pci-device-capability.md), a running Thread and
  its current CNode. It installs the sole `RECV` Interrupt capability in
  an empty slot of that CNode, as a child of the claim capability.
- The kernel accepts only the exact bus-0 requester and remapping unit
  verified by both fault checks in ADR 0035. The enabled device must have
  the expected single-vector, 64-bit MSI layout, with MSI and legacy
  interrupts disabled. A new entry (1) and vector (`0x41`) keep this route
  separate from the kernel test. Only the kernel chooses these values,
  the remappable MSI address and the physical xAPIC destination.
- No retype, copy, mint, move or IPC transfer is allowed. `Recv` and
  `InterruptRearm` check the actual calling thread, even in a shared CNode.
  The internal Notification has no capability of its own.

### Delivery and teardown

The first grant arms the source. The handler disables MSI and removes the
remapping entry with synchronous interrupt-cache invalidation before making
a waiter runnable. It acknowledges the LAPIC. A single signal bit remains
pending if the owner has yet to call `Recv`. Duplicate vectors while masked
have no effect.

The owner must consume the bit before `InterruptRearm` can restore the
same route. The driver reads the device's cause, writes its acknowledgement
and checks that the status cleared. **The kernel verifies ownership and
signal consumption. It cannot verify a device-level acknowledgement.**

Deleting the Interrupt capability, revoking its parent, turning off or
releasing the device, or stopping the owner retires the route. Owner exit
and fatal user faults take the same path. With interrupts disabled and
the IPC lock held, the kernel discards any pending bit, masks MSI, clears
the entry and waits for invalidation before releasing the claim's config
mapping or reusing a thread slot. A blocked waiter receives `Revoked`.
An already completed receive can still return its result. A stopped thread
loses its pending IPC result. Any surviving Interrupt capability is inert.
Late vectors receive only an EOI, and the route cannot be reassigned this
boot. A failed invalidation stops the kernel.

A DeviceFrame or Interrupt can separate two copies of a PCI claim in the
derivation list. If neither neighbour of a deleted claim names that same
object, the kernel checks all registered slots before treating it as the
last copy. The test deletes an unrelated copy after the grant and requires
the device and route to remain live.

## Verification and limits

The [boot checks](../../user/checks/src/main.rs) give an isolated
[edu driver](../../user/edu/src/main.rs) a reporting Notification, a
handshake endpoint, one mapped register page and the Interrupt. The claim
has no DMA mappings during this check. The driver has no console, writable
configuration space, DeviceControl, PciDevice or mapping capabilities.

The checks reject an attenuated claim, a different CNode, a second grant,
an attempted transfer and premature rearming. The driver acknowledges two
distinct causes and rearms each time. Revocation during a third wait must
wake it and leave its slot unusable. The driver is reclaimed before the
parent tests DMA. Host tests also cover non-owner access, a pending bit,
duplicate delivery, late vectors and reuse of a thread ID after retirement.

These checks cover one CPU, one QEMU device and one binding for the life
of the system. They do not demonstrate safe reuse of a vector, arbitrary
PCI topologies, MSI-X or protection against a device causing excess work.
