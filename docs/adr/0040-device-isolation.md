# 0040: Device isolation beyond QEMU

- **Status:** Proposed
- **Date:** 2026-12-20

## Context

This review of [#208](https://github.com/seedon198/magnetite/issues/208)
covers four assumptions in [PCI device claims](0030-pci-device-capability.md).
The [kernel's confinement check](../../kernel/src/iommu.rs)
requires [DMA translation](0028-iommu-default-deny.md),
[interrupt remapping](0029-interrupt-remapping.md) and a common
page-table depth. The [boot tests](../../scripts/boot-test.sh) require disk
and network claims to fail without an IOMMU or interrupt remapping.

## Options considered

1. Treat passing the QEMU tests as sufficient evidence for physical drivers.
   Those tests cover the emulated devices and their configured topology.
2. Require evidence for each physical platform before enabling its drivers.
   This adds work but accounts for differences in routing, firmware and reset
   behavior that the emulator cannot establish.

## Decision

Choose option 2. Support remains limited to the tested QEMU configurations.
The kernel checks confinement when granting a claim and does not require
the machine to be a QEMU guest. Physical NIC, NVMe and USB drivers in
[#21](https://github.com/seedon198/magnetite/issues/21) remain blocked on
the following four open requirements.

### Peer-to-peer access

The [DMA window](../../kernel/src/device.rs) limits accesses
translated by the IOMMU. The [`edu` tests](../../user/checks/src/main.rs)
exercise DMA to memory and revocation. They do not establish that accesses
to another device's registers traverse the IOMMU.

[#228](https://github.com/seedon198/magnetite/issues/228) tracks verification
that the platform blocks or remaps peer traffic, including traffic between
functions of the same chip. Refuse independent claims without that evidence.
Test that inseparable functions cannot be split between drivers.

### Devices behind bridges

Keep claims limited to ordinary endpoints on bus 0. The
[inventory tests](../../libs/pci/src/tests.rs) cover multiple buses.
The [claim check](../../kernel/src/device.rs) rejects bridges and
other buses, and the [boot checks](../../user/checks/src/main.rs)
exercise both refusals. The [IOMMU context table](../../kernel/src/iommu.rs)
only addresses bus 0.

[#229](https://github.com/seedon198/magnetite/issues/229) tracks the bridge
path, DMA requester IDs and remapping unit coverage required for a downstream
claim. Test a supported endpoint and require rejection of ambiguous paths,
requester IDs shared across owners and missing remapper coverage.

### Firmware register assignments

Continue to rely on QEMU firmware for register placement. The kernel
[sizes the base address registers](../../hal/src/pci_function.rs)
with decoding off and [filters requested pages](../../kernel/src/device.rs).
The [PCI tests](../../libs/pci/src/tests.rs) cover BAR sizes,
page bounds and MSI-X exclusions. They cannot establish which physical
function decodes a firmware-assigned address.

[#230](https://github.com/seedon198/magnetite/issues/230) tracks validation
of each register range against a platform resource map before exposing it.
Require exclusive ownership. Test rejection of overlapping, unassigned and
out-of-window ranges, including conflicts with RAM, reserved platform
resources and another function's registers.

### Device reassignment

[Release](../../kernel/src/device.rs) disables bus mastering and removes
the DMA context. The [reclaim test](../../user/checks/src/main.rs) verifies
that outstanding register capabilities block a new claim. Device state
can survive release. The [virtio reset](../../libs/virtio/src/lib.rs) runs
in the next driver, after [device enablement](../../libs/driver/src/lib.rs).
Restarting a serial driver or revoking a test interrupt does not demonstrate
that a PCI device is safe to hand to a new owner.

[#231](https://github.com/seedon198/magnetite/issues/231) tracks a verified
reset before a new owner receives register access or enables DMA. Establish
the reset's scope across sibling functions. Test that old queues, pending
interrupts and device buffers cannot affect the next owner. Refuse
reassignment if reset is unavailable, times out or would disturb another
owner.
