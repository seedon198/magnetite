# 0030: A capability for one PCI function

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

Devices are now confined ([ADR 0028](0028-iommu-default-deny.md),
[ADR 0029](0029-interrupt-remapping.md)): no device can reach memory or
interrupt the CPU. The first driver, virtio-blk (#21), needs its device's
registers, the device switched on, and memory its device may DMA to. No task
may write configuration space ([ADR 0025](0025-pci-configuration-access.md)).

## Options considered

**Giving a driver its device**

1. **A capability per function**, with narrow kernel operations.
   - Pros: the driver cannot move its device or touch another.
   - Cons: more kernel code.
2. **A writable configuration page.**
   - Cons: the driver could move registers over another device or over RAM.
3. **The device manager writes configuration space.**
   - Cons: the device manager becomes fully trusted.

**DMA memory**

A. **The driver maps its own Frames** into its device's table.
   - Pros: paid from the driver's memory, taken back by revoke.
B. **The kernel hands out DMA buffers.**
   - Cons: a second way of accounting for memory.

**Paying for IOMMU page tables**

i. **A fixed 2 MiB DMA window**, its tables part of the device object, taken
   from Untyped when the device is claimed.
   - Pros: no new table methods; the cost is known up front.
   - Cons: one driver's device sees at most 512 pages at a time.
ii. **The driver installs IOMMU tables level by level**, as for address
    spaces ([ADR 0023](0023-user-threads-and-address-spaces.md)).
    - Pros: no size limit.
    - Cons: a second set of table objects and methods before any driver needs
      them.

## Decision

Options 1, A and i.

**Claiming**
- A new `DeviceControl` capability, given only to the root server, makes a
  `PciDevice` capability for one function from the caller's Untyped. The
  device manager's `DeviceRegion` stays read-only and claims nothing.
- Refused unless devices are confined, if the function is already claimed, if
  it is not an ordinary endpoint (header type 0), or if it is not on bus 0.

**Registers**
- `PciDevice` makes a `DeviceFrame` for one page of a memory BAR, readable and
  writable, never executable, mapped uncached.
- Refused for I/O BARs, BARs smaller than a page, pages holding the MSI-X
  table or pending bits, and any page overlapping RAM, configuration space or
  the interrupt controllers' or IOMMU's registers.
- The kernel sizes the BARs when the device is claimed, with decoding off.

**Switching it on**
- `PciDevice` turns memory decoding and bus mastering on and off, and keeps
  legacy interrupts disabled. The driver writes no other configuration.

**DMA**
- `PciDevice` maps an ordinary Frame at an address in the window, read-only or
  read-write. The Frame capability records the mapping, as it records a CPU
  mapping, so one capability is mapped in one place: to share a page with its
  device, a driver copies the capability.
- Deleting that capability, directly or by revoke, removes the mapping and
  invalidates the IOTLB, draining transfers in flight, before it returns.

**Release**
- Deleting the last `PciDevice` capability turns bus mastering off, removes
  the device's IOMMU entry and invalidates, and makes its mapping records
  stale. Its BAR frames are its children, so revoke takes them first.

**Tests.** The boot checks claim QEMU's `edu` device: a DMA to a mapped Frame
arrives, one to an unmapped address does not, and neither does one after the
Frame capability is revoked. Without confinement the claim is refused.

*As built (claiming and registers):*
- Bridges by class are refused too, so the host bridge cannot be claimed.
- A function cannot be claimed while any capability still names a page of its
  registers from an earlier claim. Deleting the last `PciDevice` capability
  leaves such pages with their holders; revoke takes them.
- A `PciDevice` takes one page of Untyped memory. The DMA window's tables will
  add to it.
- The kernel gives `DeviceControl` to both first programs: the boot checks,
  which are reclaimed before the root server starts, and the root server.
- Up to 8 functions can be claimed at once.

*As built (DMA):*
- A claim takes 16 KiB: up to four levels of tables, three where the unit
  allows 39-bit addresses. The window is addresses 0 to 2 MiB.
- All units share one root table and one context table for bus 0. Every map
  and unmap invalidates all cached translations. A unit that does not finish
  an invalidation panics the kernel, since the memory could be reused.
- `FrameUnmap` removes a DMA mapping too.
- The first programs get 512 KiB of Untyped memory, up from 256 KiB.

## Consequences

- A driver reaches its own device's registers and the Frames it mapped.
- **Peer-to-peer transfers are not covered.** A device may be able to reach
  another device's registers without passing the IOMMU. Bus 0 only keeps
  switches out of scope; functions of one chip can still do it. **Revisit**
  before real hardware, which also puts devices behind bridges.
- Firmware's BAR assignments are trusted.
- A released device keeps its internal state; the next driver must reset it.
- No interrupts: drivers poll.
- The root server gains the power to hand out devices.
- Built in steps, each its own PR: claim and registers, then DMA.
