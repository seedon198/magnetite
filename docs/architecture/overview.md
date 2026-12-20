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
PCI device manager, drivers and packet parser run in ring 3, each in its own
address space.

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
During [startup](../adr/0027-root-server.md), root gives each call to
the device manager, drivers and packet server a
[200-tick budget](../adr/0036-bounded-ipc-calls.md), about two seconds at
100 Hz. A timeout ends startup. On machines without the periodic timer
these calls use the original blocking operation. Waiting on a server's
startup Notification is separate from an endpoint call.

The [serial driver](../adr/0038-serial-driver-recovery.md) reports
readiness through its first endpoint call. If it exits after accepting
this probe, root removes the driver's COM2 access, reclaims its memory
and starts it once more. Root never retries a write. Other server faults
still leave the service down.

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
Only the QEMU test address `52:54:00:4d:41:47` triggers this check.

1. Root starts a [separate packet parser](../../user/packet/src/main.rs).
   Root alone calls the network driver. It sends a request for `10.0.2.2`
   from `10.0.2.77` and polls for a reply up to 10,000 times.
2. For ARP, root checks the length before copying the first 42 bytes
   to a separate page. It skips shorter frames because bytes past the end can belong
   to a previous frame. The parser sees the copy read-only.
3. Root calls the parser with the addresses from the original query.
   The [ARP library](../../libs/arp/src/lib.rs) checks the Ethernet and
   ARP headers and both IPv4 addresses. The sender MAC must be a distinct
   unicast address that matches the Ethernet source.
4. Root validates the [IPC reply](../adr/0033-arp-parser-server.md#ipc-contract)
   and logs the matching address. The [boot test](../../scripts/check-boot-arp.py)
   compares it with a capture outside the guest.

## Receiving IPv4 headers

While waiting for the gateway, root can pass the same worker the first
34 bytes of an Ethernet frame carrying IPv4. The [worker](../../user/packet/)
checks the address, checksum, flags and total length against the original
frame size. Root checks the result and reports at most one valid header.
[ADR 0034](../adr/0034-ipv4-headers.md) defines this first request.

For UDP to port 4242, root checks the saved headers and supplies a second
snapshot with at most 16 payload bytes. The worker verifies the UDP
checksum and returns the bytes in two message registers. Root compares
them with its private copy and consumes at most one datagram. The
[boot diagnostic](../adr/0037-udp-delivery.md) sends no UDP traffic.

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
Intel VT-d configuration. With QEMU's test device, the kernel briefly
routes one [interrupt to an IPC server](../adr/0035-device-interrupts.md).
It revokes the route and requires a fresh interrupt to be blocked before
starting user programs. The checks task then grants a separate route to a
[ring-3 edu driver](../adr/0039-user-device-interrupt.md), verifies two
deliveries and revokes it. Disk and network drivers poll. Without both forms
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
| Address resolution | [ARP library](../../libs/arp/), [parser server](../../user/packet/) | [Parser isolation](../adr/0033-arp-parser-server.md) |
| IPv4 and UDP | [Validator](../../libs/ipv4/), [boot peer](../../scripts/ipv4-boot-test.py) | [Header checks](../adr/0034-ipv4-headers.md), [UDP delivery](../adr/0037-udp-delivery.md) |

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
