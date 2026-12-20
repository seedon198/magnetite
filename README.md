<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/assets/brand/banner-dark.svg">
  <img src="docs/assets/brand/banner-light.svg" alt="Magnetite by HexGuard Security" width="440">
</picture>

**A hardened, capability-based x86-64 microkernel written in Rust.**

[![CI](https://img.shields.io/github/actions/workflow/status/seedon198/magnetite/ci.yml?branch=main&label=CI&style=flat-square&labelColor=000000)](https://github.com/seedon198/magnetite/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/seedon198/magnetite?include_prereleases&style=flat-square&labelColor=000000&color=4D4840)](https://github.com/seedon198/magnetite/releases)
[![License: MIT](https://img.shields.io/badge/license-MIT-4D4840?style=flat-square&labelColor=000000)](LICENSE)
![Rust: no_std](https://img.shields.io/badge/rust-no__std-4D4840?style=flat-square&labelColor=000000)
![Arch: x86--64](https://img.shields.io/badge/arch-x86--64-4D4840?style=flat-square&labelColor=000000)
![Status: pre-alpha](https://img.shields.io/badge/status-pre--alpha-FF5A1F?style=flat-square&labelColor=000000)

[HexGuard Security](https://github.com/HexGuard-Security) ·
[Documentation](docs/README.md) ·
[Architecture](docs/architecture/overview.md) ·
[Roadmap](docs/roadmap.md) ·
[Threat model](docs/architecture/threat-model.md) ·
[Security](SECURITY.md) ·
[Changelog](CHANGELOG.md)

</div>

---

> [!WARNING]
> **Pre-alpha.** Magnetite boots on x86-64 (UEFI and BIOS) **in QEMU only**. A
> root server starts a device manager and serial, disk and network drivers in
> user space, each holding only the capabilities it is given, and an IOMMU
> keeps their devices to the memory their drivers map. The network stack and
> the security tooling are still ahead. Releases lag `main`: the latest is
> [v0.5.0](https://github.com/seedon198/magnetite/releases/tag/v0.5.0).
> For authorized security research and testing only.

<p align="center">
  <img src="docs/assets/boot.gif" alt="Magnetite booting in QEMU: the boot banner, system summary and serial log, recorded from a real UEFI boot" width="820">
</p>

From `cargo xtask run`:

```text
[INFO] iommu: devices are confined
[INFO] console[2]: root: the serial driver sends
[INFO] pci: claimed 00:02.0
[INFO] console[2]: root: the disk reads and writes
[INFO] pci: claimed 00:03.0
[INFO] console[2]: root: ARP parser isolated
[INFO] console[2]: root: gateway MAC [52, 55, 0a, 00, 02, 02]
[INFO] console[2]: root: the network answered
```

## What it is

Magnetite is an x86-64 **microkernel**. It keeps the privileged core small
by running drivers in isolated user-space servers. Each server can use only
the resources it receives. The planned network stack, filesystems and
security tools will follow the same model.

Two goals drive the design.

1. **Hardened by construction.** Written in Rust, with **no `unsafe` code
   outside three small, audited places**: the hardware crate, the kernel's
   boot glue, and the user side of the syscall stubs. Every resource is reached
   through an unforgeable **capability**; there is no ambient authority, so a
   bug in a parser cannot reach the kernel or anything it was not handed.
2. **A foundation for security work.** The long-term aim is a platform that
   *does* security work (raw packet access, sniffing, scanning, fuzzing)
   through native tools and an embedded scripting runtime (milestone M7).

## Highlights

What works on `main` today, verified on every boot in QEMU:

| | |
|---|---|
| **Memory safety** | No `unsafe` outside `hal`, the kernel's `boot` module (linker and bootloader glue) and `libs/sys/src/arch.rs` (the ring-3 syscall stubs); every block carries a `// SAFETY:` justification. Pure crates and user programs `#![forbid(unsafe_code)]`; the kernel `#![deny(unsafe_code)]`; CI-checked ([ADR 0007](docs/adr/0007-unsafe-policy.md)) |
| **Exploit mitigations** | W^X enforced and self-verified, NX on everything including the direct map, SMEP and SMAP, KASLR, unmapped stack guard pages |
| **Capabilities** | CNode-backed capability spaces, Untyped memory and retype (the kernel never heap-allocates objects), attenuate-only rights, rights-checked invocation |
| **Threads and IPC** | Context switching, LAPIC-timer preemption, ring-3 entry and a `syscall`/`sysret` boundary; synchronous IPC with badges, capability transfer under `GRANT` and optional [timeouts](docs/adr/0036-bounded-ipc-calls.md) for register-only calls |
| **Revoke** | Every capability records where it was derived from; revoking takes back everything derived, and a task is reaped that way ([ADR 0020](docs/adr/0020-capability-derivation-and-revoke.md)) |
| **Device confinement** | Intel IOMMU: all DMA and device interrupts blocked by default; a claimed device reaches only the memory its driver maps ([ADR 0028](docs/adr/0028-iommu-default-deny.md), [0029](docs/adr/0029-interrupt-remapping.md), [0030](docs/adr/0030-pci-device-capability.md)) |
| **User-space servers** | A root server, an [isolated ARP, IPv4 and UDP parser](docs/adr/0037-udp-delivery.md), a PCI device manager, and [serial](docs/adr/0038-serial-driver-recovery.md), [virtio disk](docs/adr/0031-virtio-blk-server.md) and [virtio network](docs/adr/0032-virtio-net-server.md) drivers, all in ring 3 |
| **Diagnostics** | Exception register dumps, page-fault classification (guard page, heap, text, direct map), backtraces |
| **Testable core** | Policy and protocol logic lives in pure `no_std` crates (such as `capability`, `sched`, `loader`, `pci` and `virtio`) that are unit-tested on the host |

## Not there yet

- **Real hardware.** Testing covers QEMU. The [device isolation review](docs/adr/0040-device-isolation.md)
  lists the checks still needed for physical devices.
- **Interrupt-driven storage and networking.** A [QEMU test driver](docs/adr/0039-user-device-interrupt.md)
  handles interrupts in user space. The virtio disk and network drivers
  still poll.
- **A network stack.** The driver moves Ethernet frames. A bounded
  [ARP check](docs/architecture/overview.md#checking-the-gateway-in-qemu)
  resolves the QEMU gateway at boot. A separate server checks IPv4
  headers and can deliver [one small UDP payload](docs/adr/0037-udp-delivery.md)
  during that exchange. Sockets, UDP transmit, TCP and IPv6 remain on
  the roadmap.
- **Service recovery.** Root can restart the serial driver once if it
  exits during the startup probe. Ongoing supervision and recovery of
  drivers that use DMA remain open.
- **Filesystems.** The disk driver reads and writes single sectors.
- **Security tooling** and the scripting runtime (milestone M7).

## Architecture

<p align="center">
  <img src="docs/assets/architecture.svg" alt="Magnetite architecture: user space, the syscall boundary, the kernel, hal, and boot" width="820">
</p>

| Area | Choice | Why | ADR |
|---|---|---|---|
| Language | **Rust** (`no_std`) | Memory safety removes whole exploit classes from the kernel | [0001](docs/adr/0001-implementation-language.md) |
| `unsafe` policy | **No `unsafe`** outside `hal`, `kernel/src/boot` and `libs/sys/src/arch.rs` | Shrinks the trusted, unsafe surface to an auditable core | [0007](docs/adr/0007-unsafe-policy.md) |
| Kernel model | **Microkernel** | Minimal ring-0 TCB; isolate drivers, network and filesystems in user space | [0004](docs/adr/0004-kernel-architecture.md) |
| Security model | **Capabilities** (least privilege) | No ambient authority; every resource is an unforgeable handle | [0006](docs/adr/0006-security-model.md) |
| Offensive layer | **Native tools + scripting runtime** | Write and run security tooling without rebuilding the kernel | [0008](docs/adr/0008-native-tooling.md) |
| Toolchain | **Rust + LLVM**, QEMU | Cross-compiles to bare metal from macOS or Linux out of the box | [0002](docs/adr/0002-toolchain.md) |
| Bootloader | **Limine** | Long mode, higher half, UEFI and BIOS, memory map on entry | [0003](docs/adr/0003-bootloader.md) |
| Build | **Cargo + `xtask`** | Native Rust build; a Rust task runner wraps ISO, run and debug | [0005](docs/adr/0005-build-system.md) |

Every decision is recorded as an [ADR](docs/adr/) with the alternatives
considered, and is made **with the maintainer**, not unilaterally.

## Security model: capabilities

Every resource is reached through a capability: an unforgeable handle to a kernel
object plus the rights over it. A task can do exactly what its capabilities allow
and nothing else. Objects are carved out of Untyped memory the task already
holds, so the kernel never allocates on a task's behalf. Deriving a capability
can only remove rights, never add them.

<p align="center">
  <img src="docs/assets/capabilities.svg" alt="Capability model: a task's capability space points at kernel objects; objects are retyped out of Untyped memory; a derived capability has fewer rights; every action is a rights-checked invoke" width="820">
</p>

More: [Capabilities](docs/architecture/capabilities.md) · [Security model](docs/architecture/security-model.md) · [ADR 0016](docs/adr/0016-capability-implementation.md)

## How it boots

Limine loads the kernel at a randomized address, `_start` copies the boot
information into a bootloader-neutral struct, and `kmain` brings the system up
step by step, verifying each protection as it goes.

<p align="center">
  <img src="docs/assets/boot-sequence.svg" alt="Boot sequence: firmware, Limine, _start, then kmain's numbered steps, then the root server" width="820">
</p>

More: [Boot process](docs/architecture/boot.md) · [Interrupts and preemption](docs/architecture/interrupts.md)

## Memory layout

The kernel half of every address space is identical; user space is private to
each task. No page is ever both writable and executable, and the kernel image
lands at a new random base on every boot.

<p align="center">
  <img src="docs/assets/memory-layout.svg" alt="Virtual address space: kernel image with W^X sections in the KASLR window, kernel heap, LAPIC page, HHDM, the non-canonical hole, user space, and the unmapped NULL page" width="820">
</p>

More: [Memory layout](docs/architecture/memory-layout.md) · [Memory management](docs/architecture/memory-management.md)

## Quick start

Development works on **macOS (Apple Silicon and Intel)**, **Linux** and
**Windows via WSL2**; you do not need an x86 machine. Full setup:
[docs/development-environment.md](docs/development-environment.md).

```sh
# macOS
rustup target add x86_64-unknown-none
brew install qemu xorriso

# Debian, Ubuntu or WSL2 (install Rust from https://rustup.rs first)
sudo apt install qemu-system-x86 xorriso ovmf git
rustup target add x86_64-unknown-none

# then, on any of them
git clone https://github.com/seedon198/magnetite.git && cd magnetite
cargo xtask run        # build the ISO and boot it in QEMU (serial on your terminal)
```

`cargo xtask run` gives the machine an IOMMU, a small disk (`build/disk.img`)
and a network card on QEMU's private network, so the drivers have something to
drive.

<p align="center">
  <img src="docs/assets/dev-toolchain.svg" alt="Toolchain: cargo build makes the kernel ELF, cargo xtask iso makes kernel.iso, cargo xtask run boots it in QEMU" width="820">
</p>

| Command | Does |
|---|---|
| `cargo xtask test` | Run host tests for the workspace default members |
| `cargo xtask run` | Build and boot in QEMU (UEFI); `--bios` for legacy boot, `--kvm` on Linux |
| `cargo xtask debug` | Boot paused with a GDB stub |

## Roadmap

| Milestone | Goal | Status |
|---|---|---|
| **M0** Foundation | Bare-metal Rust build, Limine boot, serial output, `xtask`, CI | ✅ [v0.0.1](https://github.com/seedon198/magnetite/releases/tag/v0.0.1) |
| **M1** Kernel core | GDT/IDT/exceptions in `hal`, panic, logging, memory map | ✅ [v0.1.0](https://github.com/seedon198/magnetite/releases/tag/v0.1.0) |
| **M2** Memory & isolation | Frame allocator, own page tables, W^X, KASLR, guard pages | ✅ [v0.2.0](https://github.com/seedon198/magnetite/releases/tag/v0.2.0) |
| **M3** Capabilities | Capability spaces, Untyped and retype, invocation | ✅ [v0.3.0](https://github.com/seedon198/magnetite/releases/tag/v0.3.0) |
| **M4** Scheduling & IPC | Threads, preemption, ring 3, synchronous IPC | ✅ [v0.4.0](https://github.com/seedon198/magnetite/releases/tag/v0.4.0) |
| **M5** User servers | First user-space server and device manager over IPC | ✅ [v0.5.0](https://github.com/seedon198/magnetite/releases/tag/v0.5.0) |
| **M6** Devices & network | virtio and real NIC drivers as servers, network stack | in progress |
| **M7** Security runtime | Embedded scripting runtime and the first native tools | planned |

Details and the hardening checklist: [docs/roadmap.md](docs/roadmap.md).

## Repository layout

```
.
├── kernel/      # the microkernel (no_std, deny(unsafe_code); boot/ is the one exception)
├── hal/         # the hardware crate, allowed `unsafe`: CPU tables, paging, context switch, asm
├── libs/        # no_std crates; the pure ones are host-tested
│   ├── capability/    # capability model and message ABI
│   ├── ipc/           # synchronous IPC logic
│   ├── elf/           # program image validation
│   ├── acpi/          # finds PCIe configuration space and the IOMMU
│   ├── pci/           # PCI enumeration
│   ├── uart/          # 16550 serial driver logic
│   ├── vtd/           # Intel VT-d register encodings
│   ├── arp/           # Ethernet/IPv4 ARP request and reply checks
│   ├── ipv4/          # bounded IPv4 and UDP validation and IPC
│   ├── virtio/        # virtio disk and network driver logic
│   ├── driver/        # what the virtio driver servers share (system calls)
│   ├── loader/        # which pages a program needs
│   ├── server/        # server runtime: receive loop, program building
│   ├── sys/           # user-side system calls (the one lib with `unsafe`)
│   ├── sched/         # scheduling policy
│   ├── frame-alloc/   # physical frame allocator
│   ├── page-table/    # page-table logic
│   └── boot-info/     # bootloader-independent boot information
├── user/        # ring-3 programs: root, device manager, drivers, packet parser, checks
├── xtask/       # build, ISO, run and debug automation (cargo xtask ...)
├── boot/        # Limine configuration
├── scripts/     # CI boot test, unsafe audit
└── docs/        # architecture, ADRs, threat model, roadmap
```

## Documentation

- [Development environment](docs/development-environment.md) · [Coding style](docs/coding-style.md)
- [Architecture overview](docs/architecture/overview.md) · [Boot process](docs/architecture/boot.md) · [Interrupts](docs/architecture/interrupts.md)
- [Security model](docs/architecture/security-model.md) · [Capabilities](docs/architecture/capabilities.md) · [Threat model](docs/architecture/threat-model.md)
- [Memory layout](docs/architecture/memory-layout.md) · [Memory management](docs/architecture/memory-management.md)
- [Architecture Decision Records](docs/adr/)

## Why "Magnetite"

Magnetite (Fe₃O₄) is black iron oxide: a relative of rust, a dense and hard
iron ore, and lodestone, the natural magnet people first navigated by. A small,
hard core that everything else is oriented around is what this kernel is
trying to be.

The [Magnetite mark and artwork](docs/assets/README.md) follow the
[HexGuard Security design guidelines](https://github.com/HexGuard-Security/hexguard-brand).

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md) and the [Code of Conduct](CODE_OF_CONDUCT.md).
Issues labelled [`good first issue`](https://github.com/seedon198/magnetite/labels/good%20first%20issue)
are a good place to start. Report vulnerabilities privately: see [SECURITY.md](SECURITY.md).

## Learning resources

- [OSDev Wiki](https://wiki.osdev.org/) · [Writing an OS in Rust](https://os.phil-opp.com/) (Philipp Oppermann)
- [Intel® 64 and IA-32 SDM](https://www.intel.com/content/www/us/en/developer/articles/technical/intel-sdm.html) · [AMD64 APM](https://www.amd.com/en/search/documentation/hub.html)
- [seL4](https://sel4.systems/): capability microkernel design and verification
- [Limine boot protocol](https://github.com/limine-bootloader/limine-protocol)
- *Operating Systems: Three Easy Pieces* ([free](https://pages.cs.wisc.edu/~remzi/OSTEP/))

## License

[MIT](LICENSE) © 2026 Adlin Seedon D'Souza
