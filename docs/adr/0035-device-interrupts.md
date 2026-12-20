# 0035: Deliver one device interrupt to a private Notification

- **Status:** Proposed
- **Date:** 2026-12-20

## Context

The [device threat model](../architecture/threat-model.md#device-access)
requires the kernel to control which interrupts reach the CPU. [ADR 0029](0029-interrupt-remapping.md)
starts with an empty interrupt remapping table. Before replacing polling in
a driver, #211 asks for evidence that an interrupt wakes only its owner and
that revocation stops further delivery.

## Options considered

1. Let a driver choose an MSI address and vector. This gives it control of
   CPU interrupt routing and leaves revocation to the driver.
2. Have the kernel route a device interrupt to a private
   [Notification](0022-notification-wait.md). The kernel must control both
   the remapping entry and the lifetime of the recipient. The existing
   wait, signal and destruction paths can handle wakeup.

## Decision

Try option 2 in a boot check before any user program runs. The kernel
controls QEMU's `edu` device exclusively at this point. Only its test MSI
can get a route. No system call or driver capability changes.

1. Start with every entry absent. Require a fresh VT-d fault for the
   remappable MSI sent to entry zero. Record the unit that faulted and the
   full requester ID, checked against the device found on bus 0. Only make
   this source available once all units confine devices.
2. The kernel IPC server holds the only capability to its Notification,
   with just `RECV`. The client checks that waiting on the same slot in its
   own CNode fails. Once the server waits, bind that Notification to vector
   `0x40` and install the handler.
3. With MSI disabled, check the device's requester ID again. On the unit
   that faulted, publish its exact source check before setting the present
   bit. Use fixed, edge-triggered delivery to the local physical xAPIC.
   Invalidate the interrupt entry cache and wait for completion. Have
   `edu` send one MSI, acknowledge it at the device and disable MSI.
4. The handler checks the server's capability again and requires that the
   server is the sole waiter. Deliver one signal, make that waiter runnable
   and acknowledge the LAPIC. The server checks the bits and waits again.
5. Deleting the last Notification capability disconnects the handler
   before object destruction. Clear presence and wait for interrupt cache
   invalidation. Require a fresh MSI from the same device to fault on that
   unit with reason `0x22` (entry absent). The waiting server must wake
   with `Revoked`.

Run these transitions with interrupts off on the single CPU, using the
usual IPC and capability locks. Before each probe, clear at most one
full log of old faults and check once for an empty log. A persistent
fault stream, failed invalidation or missing delivery stops boot. A machine without a confined test source or a usable xAPIC
retains the ordinary IPC signal check. The QEMU boot tests require hardware
delivery and revocation whenever they provide a confined test device,
including when the PIT is absent.

## Consequences

A message already accepted by the LAPIC can survive an invalidation.
The vector is retired for this boot. Its handler only acknowledges late
interrupts, and the binding cannot be reused. The remapper checks the
source, since an xAPIC vector itself carries no requester identity.
The compatibility-format limitation from [ADR 0029](0029-interrupt-remapping.md)
still applies.

Disk and network drivers keep polling. The boot check covers a single MSI
on one CPU. It does not establish safe MSI-X, shared interrupt, or SMP
delivery.

## Proposed follow-up for ring 3

Only the root server holding `DeviceControl` could grant an interrupt
capability derived from a live [PCI claim](0030-pci-device-capability.md).
Grant it to one driver thread for one MSI source on that function. The
driver could bind it to one fresh, private `RECV` Notification. The kernel
would choose the vector, remapper and destination. Refuse additional
bindings, delegation of the interrupt capability, and copying or moving the
bound Notification. Only the designated thread could wait on it.

Mask on delivery and require that owner to acknowledge the device before
rearming. Loss of either capability, exit of the owner or release of the
claim must disconnect delivery, mask MSI and finish invalidation before
any object is reused. Wake a blocked owner with `Revoked` and discard
pending bits. Retire each disconnected vector for the rest of the boot.
Refuse new bindings on exhaustion.

[ADR 0039](0039-user-device-interrupt.md) implements a narrower version for
QEMU's `edu` driver. The kernel keeps the Notification private inside the
Interrupt object, and the driver checks its device acknowledgement.
