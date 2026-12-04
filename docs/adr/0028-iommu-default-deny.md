# 0028: An Intel IOMMU that blocks all DMA by default

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

M6 drivers (#21) program their devices to read and write memory (DMA).
Without an IOMMU a device reaches all of RAM, so its driver is as powerful as
the kernel. [ADR 0025](0025-pci-configuration-access.md) left this open. This
is the first step: find the IOMMU and block everything. Giving drivers memory
to DMA into, writing configuration space and mapping device registers are
later decisions.

## Options considered

**Whether to depend on an IOMMU**

1. **IOMMU first.**
   - Pros: a driver's device reaches only what the driver was given.
   - Cons: the most kernel work before any driver runs.
2. **Trust the driver for now.**
   - Pros: a disk driver much sooner.
   - Cons: the driver is trusted, and the DMA interface would likely change
     later.
3. **The kernel checks every DMA request.**
   - Pros: no IOMMU needed.
   - Cons: queue handling for each device type moves into the kernel.

**Proving that DMA is blocked**

A. **A boot check with QEMU's `edu` test device**, which copies memory on
   command.
   - Pros: shows a real transfer being stopped.
   - Cons: a little kernel code that exists only for the test.
B. **Read back the IOMMU's status registers.**
   - Pros: no test code.
   - Cons: shows the unit says it is on, not that anything is blocked.

## Decision

Options 1 and A.

- `libs/acpi` also reads the DMAR table: each remapping unit's registers and
  the reserved memory ranges (RMRR).
- The kernel gives every unit in segment 0 a root table with no entries and
  turns translation on, so every DMA is faulted. Table formats and register
  encodings are pure, host-tested code in a new `libs/vtd`; the register
  access is in `hal`. Legacy mode only.
- Reserved memory ranges are **not** mapped. They are logged.
- Without a DMAR table, or if a unit cannot be turned on, the kernel says so
  and boots. No capability that allows DMA will be given out on such a
  machine.
- Boot tests run with `-device intel-iommu`, plus one without it. When the
  `edu` device (1234:11e8) is present, the kernel has it write to a known
  page, then checks that the page is unchanged and a fault was recorded.

*As built:*
- A DMAR table naming more than 8 units or 16 reserved ranges is refused, so
  no unit is left out silently.
- Queued invalidation left on by firmware is turned off, and the root table is
  flushed from the cache for a unit that does not snoop.
- The `edu` check requires the fault to name that device and the target page.
  Its mappings are removed afterwards.

## Consequences

- No device can DMA once the kernel has started, including one the firmware
  left running.
- **Real hardware may need the reserved ranges.** Firmware and integrated
  graphics can rely on them, so blocking them may break the display or USB
  keyboard emulation. Untested until we boot a real machine.
- DMA is open until the kernel turns translation on.
- Intel only. AMD's IOMMU is a separate piece of work.
- Interrupts are not remapped. **Revisit** before a driver gets interrupts.
- The `edu` check enables bus mastering and maps that device's registers in
  the kernel. It does nothing unless that device is present.
