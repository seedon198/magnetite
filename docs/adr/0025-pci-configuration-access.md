# 0025: Read-only PCI configuration space for a device manager

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

M5 needs a device manager that lists the PCI devices (#20). On PCIe, each
function has a 4 KiB configuration page in a memory region (ECAM), up to
256 MiB for 256 buses. No task can reach device memory today, and the kernel
does not read ACPI, whose MCFG table says where ECAM is.

Configuration writes can move a device's registers and enable bus mastering,
so DMA. Without an IOMMU, that reaches all of memory.

## Options considered

**Finding ECAM**

1. **The kernel reads ACPI MCFG**, through a pure, host-tested parser of the
   RSDP, XSDT/RSDT and MCFG.
   - Pros: the kernel knows which physical range it is giving out.
   - Cons: another parser of firmware data in the kernel.
2. **A user-space ACPI reader names the range** to the kernel.
   - Pros: no parser in the kernel.
   - Cons: a task that can name physical addresses can map any memory.

**Giving it out**

A. **A `DeviceRegion` capability**, from which single `DeviceFrame`
   capabilities are made by page offset.
   - Pros: no capability per page up front; a server can be given exactly
     one function's page.
   - Cons: two new object kinds.
B. **A Frame capability per page**, installed at boot.
   - Cons: 65536 slots, more than a CNode holds.
C. **The kernel reads configuration space on request** (a system call).
   - Pros: no device mappings in user space.
   - Cons: device policy in the kernel, which the microkernel design avoids
     ([ADR 0004](0004-kernel-architecture.md)).

## Decision

Options 1 and A, **read-only**.

- The kernel parses MCFG at boot (first segment group only) and gives the
  root task one `DeviceRegion` capability over ECAM. Without an MCFG it gives
  none, and logs it.
- `DeviceRegionFrame(offset, slot)` makes a `DeviceFrame` capability for one
  page, a child of the region's, so revoke takes it back.
- A `DeviceFrame` maps uncached, and only readable: never writable or
  executable. It is never zeroed, and never memory an Untyped can reuse.
- The device manager is a server the root task loads
  ([ADR 0024](0024-user-space-loader.md)) and gives the region. It reports
  each function's vendor, device and class.

*As built:*
- A `DeviceFrame` capability can be copied and transferred like a Frame's (a
  copy starts unmapped), but not minted.
- The region starts at the first bus ECAM decodes, and the device manager
  counts buses from there.
- The device manager also holds its own address space and CNode, to map one
  page at a time.

## Consequences

- No task can reconfigure a device or start DMA.
- The threat model gains a firmware parser in the kernel; it is safe Rust,
  bounded, and tested against malformed tables.
- **Revisit before the first driver:** writing configuration space, mapping
  device registers, interrupts, and what DMA needs (an IOMMU, or trusting
  the driver).
