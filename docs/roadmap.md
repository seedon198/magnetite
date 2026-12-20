# Roadmap

Development is organized into **milestones**. Each ends in a state that boots
in QEMU (and, where relevant, on real hardware) and passes CI. Tracked on
GitHub: <https://github.com/seedon198/magnetite/milestones>.

**Keeping this current:** a PR that completes a roadmap item ticks it here in
the same PR, and a release that closes a milestone marks its status line.

| Milestone | Status |
|---|---|
| M0 Foundation | done, [v0.0.1](https://github.com/seedon198/magnetite/releases/tag/v0.0.1) |
| M1 Kernel core | done, [v0.1.0](https://github.com/seedon198/magnetite/releases/tag/v0.1.0) |
| M2 Memory & isolation | done, [v0.2.0](https://github.com/seedon198/magnetite/releases/tag/v0.2.0) |
| M3 Capabilities | done, [v0.3.0](https://github.com/seedon198/magnetite/releases/tag/v0.3.0) |
| M4 Scheduling & userspace | done, [v0.4.0](https://github.com/seedon198/magnetite/releases/tag/v0.4.0) |
| M5 User servers | done, [v0.5.0](https://github.com/seedon198/magnetite/releases/tag/v0.5.0) |
| M6 Devices & network | in progress |
| M7 Security runtime & tools | planned |

Two themes run through every milestone:

- **Hardening** - the privileged core stays tiny and memory-safe; every
  addition is justified against the [threat model](architecture/threat-model.md).
- **Offense enablement** - the kernel is steadily shaped toward running native
  security tooling.

---

## M0: Foundation

**Status: done** ([v0.0.1](https://github.com/seedon198/magnetite/releases/tag/v0.0.1)).

*Goal: a Rust `no_std` kernel boots via Limine and prints "hello" over serial;
`cargo xtask run` does it in one command; CI proves it.*

- [x] Workspace skeleton (`kernel`, `hal`, `xtask`, `libs`) and `rust-toolchain.toml`
- [x] `x86_64-unknown-none` build with `panic=abort` (no custom target or `build-std` needed)
- [x] Higher-half linker script; Limine protocol requests
- [x] `_start` → `kmain`, base-revision check, halt loop
- [x] 16550 UART serial driver (in `hal`) for early output
- [x] `cargo xtask {build,run,debug,iso}` wrapping Limine + xorriso + QEMU
- [x] CI: build, `cargo clippy -D warnings`, `rustfmt --check`, QEMU boot smoke test (UEFI and BIOS)
- [x] Unsafe policy enforced from commit one: `kernel` is `deny(unsafe_code)`, with linker glue only in its `boot` module ([ADR 0007](adr/0007-unsafe-policy.md))

## M1: Kernel core

**Status: done** ([v0.1.0](https://github.com/seedon198/magnetite/releases/tag/v0.1.0)).

- [x] `hal`: GDT/TSS, IDT, all CPU exception handlers (the audited unsafe core)
- [x] `panic` handler with a backtrace; exception handlers dump registers
- [x] Structured logging (levels; serial and framebuffer sinks)
- [x] Parse the Limine memory map and CPU features (NX, SMEP, SMAP, x2APIC)
- [x] Host-testable core logic in pure `libs/` crates

## M2: Memory & isolation

**Status: done** ([v0.2.0](https://github.com/seedon198/magnetite/releases/tag/v0.2.0)).
See [architecture/memory-management.md](architecture/memory-management.md).

- [x] Physical frame allocator (bitmap)
- [x] Virtual memory: own page tables, per-address-space isolation
- [x] **W^X** enforced, **NX** everywhere (incl. HHDM), **KASLR** for the kernel image
- [x] SMEP/SMAP enabled; guard pages; kernel heap
- [x] Page-fault diagnostics
- [x] `architecture/memory-management.md`; threat model updated

## M3: Capabilities & IPC

**Status: done** ([v0.3.0](https://github.com/seedon198/magnetite/releases/tag/v0.3.0)).
*The microkernel's heart. See [security model](architecture/security-model.md)
and [capabilities.md](architecture/capabilities.md).*

- [x] Capability object model (unforgeable handles, rights, derivation)
- [x] Per-task capability space; no ambient authority (flat table / CNode)
- [x] Untyped memory & retype; core object kinds
- [x] Capability invocation API (rights-checked `invoke`)
- [x] ADR finalizing the capability design ([ADR 0016](adr/0016-capability-implementation.md))

Synchronous IPC (blocking `Endpoint` send/receive/call) and the ring-3
`syscall` entry need threads/userspace and are part of **M4**.

## M4: Scheduling & userspace

**Status: done** ([v0.4.0](https://github.com/seedon198/magnetite/releases/tag/v0.4.0)).

- [x] Threads, context switch, round-robin scheduler (#78)
- [x] Preemptive scheduling via the LAPIC timer (#80)
- [x] Ring 3 entry/return (`syscall`/`sysret`) with SMEP/SMAP (#79)
- [x] Blocking synchronous IPC: `Endpoint` send/receive/call, capability transfer (#81)
- [x] First user task running under a restricted capability set (#82)
- [x] FPU/SSE state save and restore (#83, [ADR 0021](adr/0021-fpu-sse-state.md))
- [x] Docs: threads, scheduling, IPC and the syscall boundary (#84): [scheduling.md](architecture/scheduling.md), [ipc.md](architecture/ipc.md), [syscalls.md](architecture/syscalls.md)

## M5: User servers

**Status: done** ([v0.5.0](https://github.com/seedon198/magnetite/releases/tag/v0.5.0), epic #20). Revoke is done: every capability records its place in the derivation tree, `CNodeRevoke` takes back what was derived, the last capability destroys its object, and a task is reaped through revoke. #162 is done: tasks wait on Notifications, split Untyped memory, and build CNodes, address spaces and threads, so a task can build and revoke a whole task. The server runtime library is in `libs/server`. The device manager lists the PCI devices. A serial driver runs as a server, and a root server keeps both running.

- [x] Capability revoke: the derivation tree of [ADR 0020](adr/0020-capability-derivation-and-revoke.md) (#156), before any `GRANT` path between tasks
- [x] Notification wait ([ADR 0022](adr/0022-notification-wait.md)), Untyped splitting, user-created `Thread` and `AddressSpace` objects ([ADR 0023](adr/0023-user-threads-and-address-spaces.md)) (#162)
- [x] The root task loads and starts a program ([ADR 0024](adr/0024-user-space-loader.md))
- [x] Server runtime library (`libs/server`): receive loop, capability plumbing
- [x] Device manager; bus enumeration (PCI/PCIe via ECAM), [ADR 0025](adr/0025-pci-configuration-access.md)
- [x] Driver-as-server model proven end to end: a serial driver on COM2 ([ADR 0026](adr/0026-io-port-capability.md))
- [x] A root server that starts the servers and keeps them running ([ADR 0027](adr/0027-root-server.md))

## M6: Devices & network

**Status: in progress** (epic #21).

- [x] An Intel IOMMU blocks all DMA by default ([ADR 0028](adr/0028-iommu-default-deny.md))
- [x] Interrupt remapping blocks device interrupts by default ([ADR 0029](adr/0029-interrupt-remapping.md))
- [x] Claim a PCI device and reach its registers ([ADR 0030](adr/0030-pci-device-capability.md))
- [x] DMA mappings for a claimed device (ADR 0030)
- [x] A virtio disk driver as a server ([ADR 0031](adr/0031-virtio-blk-server.md))
- [x] A virtio network driver as a server ([ADR 0032](adr/0032-virtio-net-server.md))
- [ ] Real NIC drivers (Intel e1000e / Realtek) for generic laptops
- [ ] NVMe and xHCI (USB) drivers as servers
- [ ] **Sandboxed** network stack (Ethernet/ARP/IPv4/IPv6/TCP/UDP) in a server
- [ ] **Raw packet / promiscuous-mode** capability for offensive tooling

### M6 integration and next steps

- [x] Start drivers even when their devices fall beyond the first 32 PCI
  functions (#205). Keep a [crowded PCI bus](development-environment.md#boot-regression-tests)
  in CI and check the disk contents and network response.
- [x] Check root readiness against the [timer](architecture/scheduling.md#root-server-readiness)
  when available and test the cooperative fallback (#204).
- [x] Bound [register-only IPC calls](adr/0036-bounded-ipc-calls.md)
  across delivery and reply. Test late replies, queue cleanup and the
  cooperative fallback (#206).
- [x] Recover from a [serial driver exit](adr/0038-serial-driver-recovery.md)
  during the probe, reclaim its resources and initialize COM2 again.
- [ ] Detect faults outside a call and define safe device reset and DMA
  teardown before restarting disk or network drivers (#207).
- [x] Boot the developer command headlessly in CI, including KVM when
  available (#212).
- [x] Deliver a [test interrupt](adr/0035-device-interrupts.md) to a single
  owner in QEMU and verify that revocation blocks the next interrupt.
- [x] Bind an interrupt to a [ring-3 QEMU driver](adr/0039-user-device-interrupt.md).
  Check masking, owner-only rearming and revocation while waiting (#211).
- [ ] Define a reusable interrupt allocation policy and support virtio
  interrupts before replacing disk and network polling.
- [x] Build and validate the QEMU [gateway exchange](architecture/overview.md#checking-the-gateway-in-qemu)
  in a host-tested Ethernet/IPv4 ARP library. Compare the result with an
  independent packet capture.
- [x] Define the [ARP parser's IPC contract](adr/0033-arp-parser-server.md#ipc-contract)
  and check the gateway reply in a separate server. Give it a read-only
  snapshot and keep all network device access in the driver.
- [x] Check [bounded IPv4 headers](adr/0034-ipv4-headers.md) in the isolated
  packet server. Test both length fields over a private QEMU link.
- [x] Define [receive buffer ownership](adr/0037-udp-delivery.md) and
  deliver a UDP payload of up to 16 bytes by value during the boot check.
- [ ] Define port ownership, queue limits and transmit rights before
  offering UDP to applications. Keep the parser separate from device access.
- [x] Review [device isolation beyond QEMU](adr/0040-device-isolation.md)
  and track each requirement separately (#208).
- [ ] Check [peer isolation](https://github.com/seedon198/magnetite/issues/228)
  before assigning sibling PCI functions to different owners.
- [ ] Verify [bridge paths and requester IDs](https://github.com/seedon198/magnetite/issues/229)
  before supporting downstream PCI devices.
- [ ] Validate [firmware register assignments](https://github.com/seedon198/magnetite/issues/230)
  against platform resources.
- [ ] Require a [verified reset](https://github.com/seedon198/magnetite/issues/231)
  before reassigning a device.

## M7: Security runtime & native tools

**Status: planned.**

- [ ] Embedded scripting runtime in a user-space service
- [ ] Capability-mediated API surface exposed to scripts (raw sockets, etc.)
- [ ] First native tools: port scanner, packet sniffer, a basic fuzzer harness
- [ ] Tooling that is auditable and runs without recompiling the kernel

## Beyond

Wireless (802.11 + firmware - hard), storage filesystems, a shell, a package
format for native tools, reproducible builds, optional formal verification of
the capability core, self-hosting.

## Hardening checklist (continuous)

- [x] No `unsafe` outside `hal`, the kernel's `boot` glue and `libs/sys/src/arch.rs` (CI: `scripts/check-unsafe.sh`); every `unsafe` block carries a `// SAFETY:` invariant (clippy `undocumented_unsafe_blocks`)
- [x] `cargo clippy -D warnings`, `cargo deny`, `cargo audit` in CI
- [x] Run the host libraries under [Miri](development-environment.md#host-tests-with-miri) in CI (#209)
- [ ] Fuzzing on all parsers (#209)
- [x] W^X, NX, KASLR, SMEP/SMAP, guard pages
- [x] [Guarded boot thread stack and inline stack probes](architecture/memory-management.md#6-stack-guards-and-probes)
  with CI checks on debug and release kernels (#66, #210)
- [ ] Documented, minimal TCB; each privileged addition reviewed against the threat model (ongoing)
