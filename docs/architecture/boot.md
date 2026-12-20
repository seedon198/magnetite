# Boot Process

> Status: **implemented** (M0 onward; updated as `kmain` grows).

## Sequence

<p align="center">
  <img src="../assets/boot-sequence.svg" alt="Magnetite boots from firmware through Limine, _start and kmain to the root server" width="820">
</p>

Limine loads the kernel and three user programs. The kernel runs and
reclaims the `fault` and `checks` tasks before starting the
[root server](../adr/0027-root-server.md). The root server starts the PCI
device manager and launches the serial, virtio disk and virtio network
drivers for the devices it can use. It reports readiness to the kernel
and stays in user space.

## Machine state on entry (Limine protocol, x86-64)

- 64-bit **long mode**, paging on, interrupts **disabled**.
- Limine maps the kernel at a randomized higher-half address and reports
  the offset of the higher-half direct map (**HHDM**).
- The kernel starts on Limine's stack. Once it has its own page tables
  and a guarded stack, it reclaims bootloader memory.
- The kernel installs its own GDT and IDT in `hal` before enabling interrupts.

## Limine requests

| Request | Milestone | Used for |
|---|---|---|
| Base revision | M0 | Protocol compatibility |
| Framebuffer | M1 | Graphical log sink |
| Memory map | M2 | Frame allocator |
| HHDM | M2 | Accessing physical memory |
| Kernel address | M2 | Phys↔virt of the kernel image; KASLR base |
| Paging mode | M4 | Four-level paging and HHDM randomization |
| Bootloader info | M4 | Bootloader name and version, for the boot banner |
| Firmware type | M4 | BIOS or UEFI, for the boot banner |
| Modules | M4 | Loading user programs alongside the kernel |
| RSDP | M5-M6 | Finding PCIe configuration space and Intel VT-d through ACPI |

## Boot banner

`kmain` prints the Magnetite wordmark and the HexGuard hexagon with an M
cut out in ASCII. The same plain text goes to the serial port and, when
available, the framebuffer console. The [boot recording](../assets/boot.gif)
adds colour to the serial output.

The banner gives the version, build profile, toolchain, bootloader, firmware,
CPU and feature flags, memory, address layout and KASLR slide. Subtract
the slide from backtrace addresses before using `llvm-addr2line`.

The version comes from `git describe --tags --always --dirty`, stamped in by
`kernel/build.rs` with the `rustc` version and build profile. There is no
timestamp. Outside a Git checkout the build uses the crate version.

Protections switched on later in bring-up are reported once verified, in a
single `ready:` line just before the kernel idles.

All Limine-specific code is confined to the boot module so the rest of the
kernel consumes our own `BootInfo` and never the raw protocol.
