<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="../assets/brand/banner-dark.svg">
  <img src="../assets/brand/banner-light.svg" alt="Magnetite by HexGuard Security" width="440">
</picture>

[Project](../../README.md) · [Documentation](../README.md) · [Decisions](../adr/README.md) · [Roadmap](../roadmap.md)

</div>

# Architecture overview

Magnetite is an x86-64 [microkernel](../adr/0004-kernel-architecture.md).
The kernel runs in ring 0 and manages memory, scheduling, capabilities,
interprocess communication (IPC) and device isolation. The root server,
PCI device manager and drivers run in ring 3, each in its own address space.

<p align="center">
  <img src="../assets/architecture.svg" alt="User-space servers call the kernel through the syscall boundary. The hardware abstraction layer provides CPU, paging, timer and console support." width="820">
</p>

The diagram shows running components in solid boxes and planned work in
dashed boxes. Magnetite currently boots in QEMU. The disk driver moves
sectors and the network driver moves Ethernet frames. A filesystem, a
network stack and a scripting runtime remain on the [roadmap](../roadmap.md).

## From boot to user space

[Limine](../adr/0003-bootloader.md) loads the kernel and its boot modules.
The [boot code](../../kernel/src/boot/mod.rs) collects firmware and memory
information for [`kmain`](../../kernel/src/main.rs). The kernel sets up page
tables, interrupt handling and device isolation before running user programs.

The kernel runs the [boot checks](../../user/checks/src/main.rs), reclaims
their resources and starts the [root server](../../user/root/src/main.rs).
The root server starts the device manager and the drivers for available
devices. It reports `root: servers running` to the console, then waits.
A server that faults stays down. A client waiting for an IPC reply has no
timeout. See [ADR 0027](../adr/0027-root-server.md) for the startup sequence.

## How a disk read works

A [capability](capabilities.md) names a kernel object and specifies what the
holder can do with it. The kernel checks those rights on each invocation.
The [virtio disk driver](../adr/0031-virtio-blk-server.md) illustrates how
that works across a process boundary.

1. **Find the disk.** The root server asks the [device manager](../../user/devmgr/src/main.rs)
   for PCI functions. The manager reads PCI configuration space through
   a read-only capability.
2. **Claim the device.** The root server claims the disk on PCI bus 0 and
   gives the driver a `PciDevice` capability for that function, a read-only
   configuration page, a shared data page and an IPC endpoint.
3. **Set up the queue.** The [driver](../../user/disk/src/main.rs) maps its
   queue page and the shared page into the device's DMA address space.
   The kernel uses the Intel IOMMU to enforce those mappings.
4. **Read a sector.** The root server calls the endpoint with a sector number.
   The driver submits the request, polls for completion and replies with the
   result. The disk writes the 512-byte sector directly into the shared page.

The [network driver](../adr/0032-virtio-net-server.md) keeps its shared page
outside the device's DMA mappings. It copies frames between the shared page
and private buffers so the client cannot change a frame in flight.

## Checking the gateway in QEMU

The [root server](../../user/root/src/main.rs) reads the card's MAC address.
Only the QEMU test address `52:54:00:4d:41:47` triggers an ARP request.
Root asks for `10.0.2.2` from `10.0.2.77` and polls for a reply up to
10,000 times. It checks the frame length before copying the first 42 bytes
out of the shared page. A shorter frame can leave stale data after its end.

The [ARP library](../../libs/arp/src/lib.rs) checks the Ethernet and IPv4
ARP headers, both protocol addresses and the destination MAC. The sender
MAC must be a distinct unicast address and match the Ethernet source.
Padding is ignored. The boot test compares the gateway address reported
over serial with a [capture outside the guest](../../scripts/check-boot-arp.py).

## Looking up a PCI function

The device manager reports a count and answers zero-based queries in
bus, device and function order. It caches the first 32 functions and keeps
a count for each bus. For later entries it reads just the selected bus
again through the same read-only configuration window. The index fits in
1 KiB even for 65,536 functions. The topology must stay fixed during use.

A reply contains four zero words past the end of the list. A failed read
of an expected entry returns `pci::UNAVAILABLE` in the first word instead.
An empty or failed initial scan signals the same nonzero value so the
caller wakes up. Root stops startup on an error. Its driver search ends
at the first function outside bus 0, the only bus it can claim from.

## Device isolation and its limits

The kernel initially [blocks DMA](../adr/0028-iommu-default-deny.md) and
[device interrupts](../adr/0029-interrupt-remapping.md) on the supported
Intel VT-d configuration. Drivers poll for completion. Without both forms
of isolation, the kernel refuses PCI claims and the system can boot without
the disk and network drivers.

The kernel trusts firmware register assignments. Peer-to-peer transfers
between devices may bypass the IOMMU. These limits matter before moving
beyond QEMU. See the [PCI capability design](../adr/0030-pci-device-capability.md)
and the [threat model](threat-model.md#device-access).

## Where to find the code

| Subsystem | Implementation | Guide |
|---|---|---|
| Memory | [Frame allocator](../../libs/frame-alloc/), [page tables](../../libs/page-table/), [address spaces](../../kernel/src/vspace.rs) | [Memory management](memory-management.md) |
| Capabilities | [Object model](../../libs/capability/), [capability spaces](../../kernel/src/cspace.rs), [invocation](../../kernel/src/invoke.rs) | [Security model](security-model.md) |
| Scheduling | [Policy](../../libs/sched/), [threads](../../kernel/src/thread.rs) | [Scheduling](scheduling.md) |
| IPC | [Message delivery](../../libs/ipc/), [kernel IPC](../../kernel/src/ipc.rs) | [IPC](ipc.md) |
| System calls | [User API](../../libs/sys/), [kernel dispatch](../../kernel/src/syscall.rs) | [System calls](syscalls.md) |
| Servers | [Program loader](../../libs/loader/), [server library](../../libs/server/), [programs](../../user/) | [Server startup](../adr/0027-root-server.md) |
| Devices | [PCI](../../libs/pci/), [IOMMU](../../kernel/src/iommu.rs), [driver setup](../../libs/driver/), [virtio](../../libs/virtio/) | [Device access](threat-model.md#device-access) |

## Rust and the unsafe boundary

The kernel and user programs use Rust with `no_std`. Pure libraries and
user programs forbid `unsafe` code. The [unsafe policy](../adr/0007-unsafe-policy.md)
and [CI check](../../scripts/check-unsafe.sh) limit exceptions to three places.

- [`hal`](../../hal/) handles privileged CPU operations, page tables and hardware access.
- [`kernel/src/boot`](../../kernel/src/boot/) handles the entry point, Limine requests and bootloader memory.
- [`libs/sys/src/arch.rs`](../../libs/sys/src/arch.rs) handles user-mode system calls and volatile memory access.

Run `cargo xtask test` to exercise the host-testable libraries. The
[QEMU boot tests](../../scripts/boot-test.sh) exercise the complete system,
including how it behaves when isolation or timer calibration is unavailable.
