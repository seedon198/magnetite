# 0031: A virtio-blk driver as a server

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

A task can claim a PCI function, reach its registers and give it DMA memory
([ADR 0030](0030-pci-device-capability.md)). The first real driver (#21) is a
disk. Messages carry 32 bytes ([ADR 0019](0019-first-user-task.md)); a sector
is 512.

## Options considered

**How data reaches the client**

A. **One shared page**, given to the driver and its client at startup.
   - Pros: permissions fixed at startup; the driver handles no capability
     from its client.
   - Cons: one client and one request at a time.
B. **The client sends its own page** with each request.
   - Pros: no copying; many clients.
   - Cons: the driver handles pages it cannot trust, and how a sent Frame
     capability interacts with DMA mappings is not yet checked.
C. **Data inside messages**, 16 replies per sector.
   - Cons: slow, and thrown away once a filesystem exists.

**Which virtio interface**

i. **Modern (virtio 1.x) only.**
   - Pros: memory registers, and DMA the IOMMU can confine.
ii. **Legacy**, through I/O ports.
    - Cons: such a device bypasses the IOMMU.

## Decision

Options A and i. No new kernel methods.

**Starting it**
- The root server finds the disk through the device manager and claims it from
  the driver's own Untyped, so revoking that Untyped takes the driver and its
  claim.
- The driver gets the `PciDevice`, a read-only frame of that one function's
  configuration page, the shared page and its endpoint. It gets neither
  `DeviceControl` nor the whole `DeviceRegion`.
- With no disk, or devices not confined, the root server says so and carries
  on, as without COM2.

**Driving it**
- The driver finds the register blocks from the virtio capabilities in its
  configuration page. That parsing is a pure, host-tested library: bounded,
  and refusing anything outside a BAR.
- It resets the device, and refuses one that does not offer
  `VIRTIO_F_VERSION_1` and `VIRTIO_F_ACCESS_PLATFORM`. Without the latter the
  device may bypass the IOMMU.
- One queue, one request at a time, completion by polling with a bound. No
  interrupts.
- The queue and request headers are in pages only the driver holds. The device
  gets those and the shared page, nothing else.
- The device's answers are untrusted: lengths, indexes and status are checked.

**Interface**
- Requests: capacity, read sector, write sector. A read or write moves one
  sector between the disk and the start of the shared page.
- The reply says done, out of range, or failed.
- A read-only disk refuses writes.

**Client.** For now the root server is the only client.

**Library.** Servers get more than 8 capability slots when they ask for them.

**Tests.** The boot tests attach a small disk with known contents. The client
reads a known sector, writes another, reads it back and tries one past the
end. The boot test then checks the image file from outside. One mode boots
without a disk.

## Consequences

- The first driver that moves real data, entirely in user space.
- The client and driver can both change the shared page at any time. Only the
  client's own data is at risk.
- A second client, or concurrent requests, needs option B or one page per
  client. **Revisit** with the first filesystem.
- [ADR 0036](0036-bounded-ipc-calls.md) bounds root's wait when the
  timer runs. Root abandons a timed-out request without retrying a write.
  Without a periodic timer, a hung driver can still block its client.
- The root server holds a lot of capability slots; its CNode of 64 may need to
  grow.
- QEMU only.

*As built:*
- The device finds the queue page at address 0x1000 and the shared page at
  0x2000. A queue at address 0 means no queue to a virtio device.
- The root server writes only to a disk whose first sector starts
  `MAGNETITE-DISK-0`, the one the boot tests attach. It only reads others.
- The driver's CNode has 32 slots and its budget is 128 KiB.
- The root server's CNode did not grow: its own slots now start at 6, which
  leaves two to spare. **Revisit** before a fourth server.
- Without confinement the claim fails and no driver starts.
