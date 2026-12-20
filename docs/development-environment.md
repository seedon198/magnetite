# Development Environment

You do **not** need an x86 machine to work on this kernel. Rust cross-compiles
to bare-metal x86-64 from any host, and QEMU runs the result. Real hardware is
only needed for occasional validation and for USB-boot testing.

## Contents

- [How it works](#how-it-works)
- [macOS (Apple Silicon and Intel)](#macos-apple-silicon-and-intel)
- [Linux](#linux)
- [Windows (WSL2)](#windows-wsl2)
- [Running](#running)
- [Host tests with Miri](#host-tests-with-miri)
- [Boot regression tests](#boot-regression-tests)
- [Debugging](#debugging)
- [Testing on real hardware](#testing-on-real-hardware)
- [Troubleshooting](#troubleshooting)

## How it works

<p align="center">
  <img src="assets/dev-toolchain.svg" alt="Toolchain: cargo builds the kernel ELF, cargo xtask iso makes kernel.iso with Limine and xorriso, cargo xtask run boots it in QEMU with serial output and a GDB stub" width="820">
</p>

- **Rust is a cross-compiler by default.** `rustup target add x86_64-unknown-none`
  installs a bare-metal (`no_std`, no OS) target. One `cargo build
  --target x86_64-unknown-none` on an Apple Silicon Mac produces an x86-64 ELF.
  Verified: `rustc` 1.94 builds and links a `no_std` x86-64 kernel on arm64 macOS.
- **No C cross-toolchain is required** for the kernel itself. If we later need a
  custom target spec (e.g. to disable the red zone or SSE), that uses
  `-Zbuild-std` on a **nightly** toolchain, pinned in `rust-toolchain.toml`.
- **QEMU** emulates a full x86-64 PC. On Apple Silicon it uses software
  emulation (TCG) - slower than native but deterministic and easy to debug.

## macOS (Apple Silicon and Intel)

```sh
# Rust (if not already installed)
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup target add x86_64-unknown-none
rustup component add rust-src llvm-tools clippy rustfmt

# Emulator + ISO tooling + a debugger
brew install qemu xorriso x86_64-elf-gdb
```

| Tool | Purpose |
|---|---|
| `rustup` / `cargo` / `rustc` | the Rust toolchain and cross-compilation |
| `rust-src` | required for `-Zbuild-std` if we use a custom target |
| `llvm-tools` | `llvm-objdump`, `llvm-nm`, `llvm-size` via `cargo` |
| `qemu` | `qemu-system-x86_64` |
| `xorriso` | builds the bootable ISO |
| `x86_64-elf-gdb` | source-level kernel debugging (`lldb` also works) |

The exact toolchain (a specific stable release today, or a pinned nightly if
ever needed) is set by `rust-toolchain.toml` in the repo, so `cargo` and
`rustup` select and install it automatically.

## Linux

Debian / Ubuntu:

```sh
sudo apt install qemu-system-x86 xorriso ovmf gdb git
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
rustup target add x86_64-unknown-none
rustup component add rust-src llvm-tools clippy rustfmt
```

On an x86-64 Linux host QEMU can use KVM for near-native speed
(`cargo xtask run --kvm`).

## Windows (WSL2)

Install Ubuntu under WSL2 and follow the Linux steps. QEMU's display works via
WSLg; serial output works everywhere.

## Running

`cargo xtask run` builds the ISO and boots it in QEMU, with the kernel's serial
output on your terminal. It defaults to **UEFI** (auto-locating OVMF firmware;
set `OVMF=/path/to/edk2-x86_64-code.fd` to override). Flags:

```sh
cargo xtask run                 # UEFI boot (recommended)
cargo xtask run --bios          # SeaBIOS boot (flaky on QEMU/macOS; fine on Linux)
cargo xtask run --kvm           # enable KVM (Linux x86-64 hosts)
cargo xtask run -- -d int,cpu_reset   # pass extra flags through to QEMU
```

## Host tests with Miri

Run `cargo xtask test` for the full native suite. The separate Miri job
interprets each default workspace library's unit tests to detect undefined
behaviour. The bare-metal kernel, HAL and user programs run in QEMU.

```sh
rustup toolchain install nightly-2026-12-15 --profile minimal --component miri,rust-src --no-self-update
cargo +nightly-2026-12-15 miri test --lib --locked
```

The `+` selects nightly for this command only. Miri prepares its sysroot
on the first run. To check a single library, append `-p pci` or another
package name.

Miri runs every library test. Two loops use fewer iterations under the
interpreter. The capability test checks two sequences of 64 operations
and the virtio test polls its silent fake device eight times. Native tests
keep all 200 sequences of 300 operations and the million-poll timeout.

## Boot regression tests

The CLI smoke test builds an ISO and runs the actual developer command
headlessly. It checks device confinement, disk I/O, the network response,
root startup and the kernel readiness line. Python 3 controls the timeout
and stops QEMU. The log is in `build/serial-xtask.log`, or
`build/serial-xtask-kvm.log` for KVM. The default timeout includes the
build and can be changed with `BOOT_TEST_TIMEOUT` in seconds.

```sh
python3 scripts/xtask-run-test.py
python3 scripts/xtask-run-test.py --kvm  # Linux x86-64 with access to /dev/kvm
```

For the kernel boot matrix, build the ISO once. Each mode creates its own
serial logs and test media under `build/`. The crowded bus test adds four
multifunction devices with eight functions each before the virtio devices.
It verifies both drivers by inspecting the disk and a packet capture from
the host. A successful gateway check requires `root: ARP parser isolated`.
This means the worker found no extra capabilities, the kernel refused a
writable mapping and the parser ignored a request presented as a reply.
Modes without the test card must omit this marker. The no-PIT test
exercises startup without a calibrated timer.

Every mode checks [serial driver recovery](adr/0038-serial-driver-recovery.md).
Expect one user page fault at `0x207000` during the checks task. The
replacement driver sends `serial: checks line` once. Root's driver then
sends `serial: hello from user space` once. The second serial log is
`build/serial-<mode>-com2.log`. In `uefi-no-com2`, QEMU omits that port.
Both tasks must report its absence, leave the output empty and finish
boot. This mode still checks the disk and network.

The `uefi-other-mac` test changes the last byte of the MAC address from
`47` to `48`. Root must claim the card and log the new address without starting
the [gateway check](architecture/overview.md#checking-the-gateway-in-qemu).
This mode disables IPv6 on QEMU's user network to avoid
unsolicited router advertisements. The capture must have a valid Ethernet
pcap header and zero frames.

The `uefi-ipv4` test connects the virtual NIC to a
[private peer](../scripts/ipv4-boot-test.py) over a local socket pair.
No listener or external interface is needed. The peer sends four invalid
frames and one valid IPv4 frame before the ARP reply. The capture must
contain exactly seven frames including the guest's ARP request. The
only IPv4 report should be `root: IPv4 from 10.0.2.2 protocol 253 length 24`.
See [ADR 0034](adr/0034-ipv4-headers.md) for the header checks.

The `uefi-udp` test uses the same link to check [UDP delivery](adr/0037-udp-delivery.md).
The peer sends a packet for the wrong port, a length mismatch, an oversized
payload, an omitted checksum, a corrupt checksum and a valid datagram.
Only the last one should produce `root: UDP port 4242 received 9 bytes from port 4000`.
The capture must show all six fixtures between the ARP request and reply.

```sh
cargo xtask iso
scripts/boot-test.sh uefi-many-pci
scripts/boot-test.sh uefi-other-mac
scripts/boot-test.sh uefi-ipv4
scripts/boot-test.sh uefi-udp
scripts/boot-test.sh uefi-nopit
scripts/boot-test.sh uefi-no-com2
```

## Debugging

`cargo xtask debug` boots QEMU paused with a GDB remote stub on `:1234`:

```sh
cargo xtask debug          # boots QEMU paused, listening on :1234
# another terminal:
x86_64-elf-gdb target/x86_64-unknown-none/debug/kernel -ex "target remote :1234"
# or
lldb target/x86_64-unknown-none/debug/kernel -o "gdb-remote 1234"
```

Useful QEMU options (passthrough after `--`): `-d int,cpu_reset` (trace
interrupts, stop on triple fault), `-monitor stdio`.

## Testing on real hardware

Write the ISO to a USB stick and boot a generic x86-64 PC from it. Watch the
serial port (USB-serial adapter) or the framebuffer.

```sh
# macOS - verify the disk number with `diskutil list` first!
sudo dd if=build/kernel.iso of=/dev/rdiskN bs=4m
```

> [!CAUTION]
> `dd` to the wrong disk destroys data. Double-check the device name.

## Troubleshooting

| Symptom | Likely cause |
|---|---|
| `error[E0463]: can't find crate for core` | missing `rustup target add x86_64-unknown-none` |
| `-Zbuild-std` errors | not on the pinned nightly, or `rust-src` not installed |
| QEMU reboots in a loop | triple fault - rerun with `-d int,cpu_reset -no-reboot` |
| Black screen, no serial | check `limine.conf` path and that the kernel is on the ISO |
| `unsafe` won't compile in `kernel` | intended - `unsafe` belongs in `hal` (see ADR 0007) |
