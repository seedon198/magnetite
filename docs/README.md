<div align="center">

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="assets/brand/banner-dark.svg">
  <img src="assets/brand/banner-light.svg" alt="Magnetite by HexGuard Security" width="440">
</picture>

[Project](../README.md) · [Architecture](architecture/overview.md) · [Roadmap](roadmap.md) · [Changelog](../CHANGELOG.md)

</div>

# Magnetite documentation

Magnetite is a pre-alpha x86-64 microkernel written in Rust. The supported
test environment is QEMU with UEFI or BIOS. Follow the
[development guide](development-environment.md) to boot it, or
[trace a disk read](architecture/overview.md#how-a-disk-read-works) to see
how a driver in user space talks to a device.

## Architecture

| Guide | What it covers |
|---|---|
| [Overview](architecture/overview.md) | Kernel responsibilities, user-space servers and their source files |
| [Boot process](architecture/boot.md) | Limine handoff, boot information and serial output |
| [Interrupts and exceptions](architecture/interrupts.md) | Interrupt tables, trap frames and dispatch |
| [Memory layout](architecture/memory-layout.md) | The virtual address map and isolated address spaces |
| [Memory management](architecture/memory-management.md) | Frame allocation, paging, the kernel heap and page faults |
| [Threads and scheduling](architecture/scheduling.md) | Context switches, preemption and floating-point state |
| [System calls](architecture/syscalls.md) | Register conventions and entry into the kernel |
| [IPC](architecture/ipc.md) | Endpoints, calls and replies, badges and capability transfer |
| [Security model](architecture/security-model.md) | Least privilege and explicit delegation |
| [Capabilities](architecture/capabilities.md) | Rights, capability spaces and object creation |
| [Threat model](architecture/threat-model.md) | Trust boundaries, device isolation and authorized use |

## User-space servers and devices

The [architecture decision records](adr/README.md) explain the design and
trade-offs behind each subsystem. These records follow the path from
starting a server to moving data through a driver.

- [Program loader](adr/0024-user-space-loader.md) and [root server](adr/0027-root-server.md)
- [PCI device manager](adr/0025-pci-configuration-access.md) and [serial driver](adr/0026-io-port-capability.md) with [startup recovery](adr/0038-serial-driver-recovery.md)
- [DMA isolation](adr/0028-iommu-default-deny.md), [interrupt remapping](adr/0029-interrupt-remapping.md) and [PCI device capabilities](adr/0030-pci-device-capability.md)
- [virtio disk driver](adr/0031-virtio-blk-server.md) and [virtio network driver](adr/0032-virtio-net-server.md)
- [Isolated packet server](adr/0033-arp-parser-server.md), [IPv4 headers](adr/0034-ipv4-headers.md) and [UDP delivery](adr/0037-udp-delivery.md)
- [Kernel interrupt check](adr/0035-device-interrupts.md) and [ring-3 interrupt driver](adr/0039-user-device-interrupt.md)
- [Timed IPC calls](adr/0036-bounded-ipc-calls.md) and [device isolation review](adr/0040-device-isolation.md)

## Contributing

See [Contributing](../CONTRIBUTING.md) for the development workflow,
[coding style](coding-style.md) for Rust conventions and the
[asset guide](assets/README.md) for regenerating diagrams and artwork.
Report vulnerabilities privately through the [security policy](../SECURITY.md).

1. Update the docs in the same pull request as the code they describe.
2. Discuss significant or hard-to-reverse decisions with the maintainer
   before acceptance. Record the decision using the [ADR template](adr/0000-template.md).
3. Document each new subsystem under `architecture/`.
4. Cite the relevant manual and section when describing hardware behavior.
5. Update the [threat model](architecture/threat-model.md) for security-relevant changes.
