# Threat Model

> Status: **living document.** Revised as the system grows.

Magnetite is both a *hardened* kernel and a *base for offensive security
work*. Those two roles have different threat models; this page keeps them
straight, and sets the ethical boundary.

## Intended use

This is software for **authorized** security testing, research and education:
testing systems you own or have written permission to test, CTFs, lab work,
and learning OS/security internals. It is **not** for unauthorized access to
systems or data. See [SECURITY.md](../../SECURITY.md).

## Part 1 - Threats *to* the kernel (what we harden against)

The memory-level mitigations below (W^X, NX, SMEP/SMAP, KASLR, guard pages, zeroed
frames, per-address-space isolation) are **implemented as of milestone M2** - see
[memory-management.md](memory-management.md). A ✓ marks mitigations already in the
kernel; others are design commitments realized in later milestones.

| Asset | Threat | Mitigation |
|---|---|---|
| Kernel integrity (TCB) | Exploit in a driver/parser escalating to ring 0 | Microkernel: drivers/parsers are isolated user servers (ADR 0004); kernel is safe Rust (ADR 0001/0007) |
| Memory safety | UAF, buffer overflow, type confusion | Rust `forbid(unsafe)` outside `hal`; the few `unsafe` blocks audited ✓ |
| Task isolation | One task reading/writing another's memory | Per-address-space paging ✓ (own page tables, M2); capability model - no ambient authority, attenuation-only ✓ (M3); user tasks run in ring 3 in their own address spaces, and a fault there ends only that task ✓ (M4, #82); a dead task's memory is freed only when no capability anywhere still names it, so a stale capability can never reach reused frames ✓ (#105; revoke planned) |
| CPU availability | A thread that never yields (buggy or hostile) starving every other thread | LAPIC-timer preemption, 10 ms round-robin slices ✓ for kernel threads (M4, #80); a timer calibration that fails or measures an implausible clock falls back to cooperative scheduling instead of an interrupt storm ✓ (#109) and for ring 3, on per-thread kernel stacks ✓ (#82); interrupt-safe locks keep preemption deadlock-free |
| Code injection | Overwriting code, running injected code | W^X + NX enforced and verified; HHDM non-executable; SMEP/SMAP enabled ✓ (M2). The HHDM alias of kernel code and read-only data is read-only, so no writable mapping reaches code ✓ (#119). RELRO: the GOT and `.data.rel.ro` are read-only once Limine has relocated them, so a write primitive cannot redirect an indirect call through them ✓ (#126). `Frame` caps separate map/exec rights (later) |
| Exploit reliability | Predictable kernel addresses | Kernel KASLR ✓; a randomized HHDM base ✓ (#70); zeroed-on-alloc frames ✓ (M2) |
| Kernel stack overflow | A large frame skips an unmapped guard page | Boot tests check the [guard pages](memory-management.md#6-stack-guards-and-probes) and CI checks inline probes in both kernel profiles ✓ (#66, #210) |
| Hostile input | Malicious packets, filesystems, images | The planned network stack and filesystems run in isolated servers. Parser fuzzing in CI is tracked in #209. The kernel has two parsers, both pure safe Rust and host-tested against malformed input. The one for user program images checks every header and segment before anything is mapped, ✓ (`libs/elf`, #82). The one for the firmware's ACPI tables bounds every length and verifies every checksum ✓ (`libs/acpi`, ADR 0025) |
| Syscall boundary | A task passing hostile registers, naming slots it does not hold, or probing for kernel addresses | Every argument decoded and range-checked in pure, host-tested code (`capability::abi`); slot 0 and unknown numbers refused; a task can name only its own capabilities; no physical address ever returned ✓ (#82). `syscall` from 64-bit mode is the only way in: the GDT has no 32-bit user code segment, so compatibility mode is unreachable, `CSTAR` is a stub that kills the caller on its own kernel stack, and `SYSENTER_CS` is 0 so `sysenter` faults in ring 3; a boot regression check tries both ✓ (#102). A user-chosen `rbp` never enters the kernel's frame chain: both kernel entries zero `rbp`, the backtrace probes every frame before reading it, and a fault inside the crash reporter halts instead of recursing ✓ (#111) |
| Return to user space | A timer interrupt saves an invalid user stack selector and the kernel faults on return | Compile-time checks keep the [system call return selectors](syscalls.md#user-selectors-on-return) consistent with the GDT. The boot tests resume preempted ring-3 threads after system calls. |
| Kernel as a side channel | The kernel printing or acting for a task without a capability | The kernel never prints for a task: output goes over IPC to a console server, which sees the sender's badge ✓ (#82) |
| Supply chain | Compromised dependency or bootloader | Minimal deps; `cargo deny` / `cargo audit`; the Rust toolchain pinned to an exact release ✓ (#114); Limine pinned to one commit, fetched by hash and re-verified (commit and clean tree) on every build ✓ (#112); CI actions pinned to commit SHAs, with a read-only token that checkouts do not persist ✓ (#26, #113). Limine's Makefile still runs on the host, so the pinned commit is trusted |

### Trust boundaries

- **Fully trusted:** the microkernel and `hal`. Correctness here is required
  for all security. Kept small and reviewed.
- **Confined:** every user server, by its capability set. Assumed buggy;
  contained by design.
- **Hostile:** all external input (network, storage, USB) and anything a
  native tool interacts with on a target.

## Part 2 - The kernel *as* a base for security tools (what it is allowed to do)

The kernel intentionally provides capabilities that are "offensive":

- raw packet transmit/receive and promiscuous capture,
- port/host scanning primitives,
- a fuzzing harness and scripting runtime for writing tooling.

These are gated the same way as everything else - a task must **hold the
capability** to use them (see [security model](security-model.md)). They are
powerful, not unconfined.

### Ethical and legal boundary

- Offensive capabilities are for use against systems the operator is
  **authorized** to test.
- The project will not ship features whose only purpose is to cause harm to
  non-consenting third parties (e.g. self-spreading worm logic, botnet C2,
  destructive payloads, mass-exploitation automation aimed at the public
  internet). Dual-use primitives (raw sockets, scanners, fuzzers) are in
  scope; weaponized malware is not.
- Contributions are expected to respect this boundary; see
  [CONTRIBUTING.md](../../CONTRIBUTING.md) and [SECURITY.md](../../SECURITY.md).

## Device access

The device manager assumes a fixed set of PCI functions. It can read
configuration space again for an uncached query. A topology change can
invalidate the scan order, so hotplug remains unsupported. The kernel
still checks every claim independently. See [PCI discovery](overview.md#looking-up-a-pci-function).

No task can write PCI configuration space
([ADR 0025](../adr/0025-pci-configuration-access.md)), so no task can move a
device's registers. The holder of a `DeviceControl` capability (the boot
checks and the root server) can claim a function on bus 0, only on a machine
where devices are confined. Its holder can write that device's registers,
except the pages with its interrupt table, have the kernel switch it on, and
map its own Frames into a 2 MiB window the device can DMA to
([ADR 0030](../adr/0030-pci-device-capability.md)). The device reaches those
frames and no other memory; deleting a mapped Frame capability takes the
frame away, transfers in flight drained, before the call returns.
Devices may still reach each other's registers without passing the IOMMU.
The kernel trusts firmware register assignments and does not reset every
device on release. The [hardware review](../adr/0040-device-isolation.md)
explains the limits of the QEMU tests and tracks these conditions along
with the bus 0 restriction.

After boot, the root server holds the hardware capabilities and the servers
it started keep their parts of them
([ADR 0027](../adr/0027-root-server.md)), so the root server is trusted.
The serial driver has COM2 alone, through eight I/O ports checked on every
access; a serial port cannot reach memory
([ADR 0026](../adr/0026-io-port-capability.md)). On a peer exit during
the startup probe, the [supervisor](../adr/0038-serial-driver-recovery.md)
stops the thread, removes its COM2 capability and revokes the dedicated
memory budget before rebuilding once. It never retries a timed-out probe
or replays a write whose effects are unknown. The disk driver has one
virtio disk, and its device reaches the driver's queue page and the page
shared with its client ([ADR 0031](../adr/0031-virtio-blk-server.md)). It
refuses a device that would bypass the IOMMU. The client trusts the driver
with the disk's contents.
The network driver has one virtio card, which reaches only the driver's own
pages ([ADR 0032](../adr/0032-virtio-net-server.md)). Whoever holds its
endpoint can send any frame, with any source address, and sees every frame the
card delivers; only the root server does.

On a machine with an Intel IOMMU, the kernel turns it on with nothing mapped,
so no device can reach memory
([ADR 0028](../adr/0028-iommu-default-deny.md)). DMA is open until that point
in boot. Reserved ranges the firmware asks for are blocked too. Interrupt
remapping starts with an empty table
([ADR 0029](../adr/0029-interrupt-remapping.md)). A [boot check](../adr/0035-device-interrupts.md)
temporarily permits one exact requester ID to interrupt a kernel IPC server
through a dedicated vector. It removes that route and verifies a fresh fault
before starting user programs. A separate [test driver](../adr/0039-user-device-interrupt.md)
can then receive interrupts from that requester on a different vector.
The driver's Interrupt is non-transferable and usable by only its owner.
The kernel masks the route at delivery and requires consumption before
rearming. It trusts the driver to acknowledge the device and cannot prevent
the device or its driver from causing excess work. Revocation, owner exit
or claim release retires the vector. Blocking the compatibility interrupt format
rests on the VT-d specification. Boot tests
only exercise the remappable format. On a machine without interrupt remapping
or without an IOMMU (or with only an AMD one), devices are not confined, and
no capability that allows DMA may be given out.

### ARP reply parser

Root treats both the incoming Ethernet frame and the
[parser's reply](../adr/0033-arp-parser-server.md#ipc-contract) as
untrusted. It checks the driver-reported length before copying the ARP
header (42 bytes) or [IPv4 header](../adr/0034-ipv4-headers.md) (34 bytes
including Ethernet) to a dedicated page outside the driver's mappings.
Before exposing [UDP data](../adr/0037-udp-delivery.md), root rechecks the
saved IPv4 header, the port, both lengths and the presence of a checksum.
A second snapshot contains up to 58 bytes, excluding Ethernet padding.
The parser can read the page but cannot change it. Root clears the window
after each completed call and abandons it on timeout. An untrusted driver
could supply inconsistent bytes during the copy. Root compares the returned
payload and sender with the saved bytes. A compromised parser can still
lie about the checksum. The data confers no authority.

The parser can signal readiness and answer calls on a private endpoint.
It has no console, device, driver endpoint or mapping capabilities. At
startup it checks that its other slots are empty. Root verifies that the
capability used for the parser's mapping cannot grant write access.

A compromised parser could still return a plausible address or stop
replying. ARP cannot authenticate the sender. Root checks the response
format and uses the result
only for the [QEMU boot check](overview.md#checking-the-gateway-in-qemu).
The address grants no authority.

### Unresponsive servers

Root uses [bounded calls](../adr/0036-bounded-ipc-calls.md) for the device
manager, drivers and packet server. Expiry removes a queued request or
invalidates the outstanding reply. Work already delivered may still
complete, including a disk write or transmission. Root exits startup on
timeout without retrying or reusing a shared page. The kernel treats that
exit as a boot failure. Timers count delivered ticks. On a machine without
a periodic timer, root deliberately uses blocking calls. A server can still
stall a cooperative system. The separate [startup check](scheduling.md#root-server-readiness)
also covers waiting for a driver's readiness signal.

## Out of scope (currently)

- Physical attacks (DMA/Thunderbolt, cold boot, evil maid) beyond basic IOMMU
  use later.
- Microarchitectural side channels (Spectre/Meltdown-class).
- Defending the *targets* of the offensive tooling - that is the user's
  responsibility and authorization.
