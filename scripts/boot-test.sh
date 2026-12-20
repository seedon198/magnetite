#!/usr/bin/env bash
# Boot the kernel ISO headless in QEMU and assert the whole boot succeeds: the
# serial console shows the boot checks' success, the root server running and `ready:`, which `kmain`
# logs only after every boot-time self-check has passed. Fails at once if the
# kernel panics or halts on an unrecoverable exception. Exits 0 on success.
#
# The markers match whole kernel log lines from their start, so text a user
# task sends to the console (logged as `[INFO] console[N]: ...`) can never
# satisfy them.
#
# A healthy boot also logs no warning or error: any `[WARN]` or `[ERROR]` line
# the mode does not expect fails the test (#71). Every in-kernel self-check
# panics on failure, and the fallbacks that only warn (a missing boot module,
# a timer that cannot be calibrated) are caught here.
#
# We poll the serial log and stop as soon as either appears (no fixed long
# wait). Pure serial-grep: no special kernel instrumentation is needed.
#
# `uefi-nopit` boots UEFI on a machine with no 8254 PIT. LAPIC timer
# calibration must notice and fall back to cooperative scheduling (#109), so
# that mode also requires the warning and a cooperative `ready:` line.
#
# Every mode but one boots with an Intel IOMMU and QEMU's `edu` device, and
# requires the kernel to block a DMA `edu` attempts (ADR 0028).
# It must also block an interrupt `edu` raises and call devices confined
# (ADR 0029). `uefi-nointremap` boots an IOMMU without interrupt remapping,
# where devices are not confined, and `uefi-noiommu` a machine without one.
#
# Every mode but `uefi-nopit` attaches a virtio disk with known contents. Where
# devices are confined, the disk driver in user space must read it and write
# its second sector, which is checked in the image file; where they are not,
# the image must be untouched (ADR 0031).
#
# The same modes attach a virtio network card on QEMU's user network. Where
# devices are confined, the root server must get an answer to an ARP request
# through the driver, and a capture taken outside the machine must show both;
# where they are not, the capture must show neither (ADR 0032).
#
# Usage: scripts/boot-test.sh <bios|uefi|uefi-nopit|uefi-many-pci|uefi-noiommu|uefi-nointremap>
set -euo pipefail

cd "$(dirname "$0")/.."

MODE="${1:-bios}"
MARKERS=(
    '^\[INFO\] pci: configuration space at '
    '^\[INFO\] task: boot checks confined'
    '^\[INFO\] task: the root server is running'
    '^\[INFO\] ready: '
)
FATAL_MARKERS='KERNEL PANIC|^  unrecoverable exception - halting'
# Warnings this mode expects, as one extended regex ('' = none).
EXPECTED_WARNINGS='^$'
ISO="build/kernel.iso"
LOG="build/serial-${MODE}.log"
# COM2, which only the serial driver in user space writes (ADR 0026).
COM2="build/serial-${MODE}-com2.log"
TIMEOUT_SECS="${BOOT_TEST_TIMEOUT:-60}"

if [[ ! -f "$ISO" ]]; then
    echo "boot-test: no ISO at $ISO (run 'cargo xtask iso' first)" >&2
    exit 1
fi

MACHINE=q35
if [[ "$MODE" == uefi-nopit ]]; then
    MACHINE=q35,pit=off
    MARKERS+=(
        '^\[WARN\] lapic: timer start failed: CalibrationFailed'
        '^\[INFO\] ready: .*cooperative scheduling'
    )
    EXPECTED_WARNINGS='^\[WARN\] lapic: timer start failed: CalibrationFailed$'
fi

qemu_args=(-M "$MACHINE" -cpu qemu64,+smep,+smap -m 256M -cdrom "$ISO" -serial "file:$LOG" -serial "file:$COM2" -display none -no-reboot)

if [[ "$MODE" == uefi-noiommu ]]; then
    MARKERS+=('^\[INFO\] iommu: none; no DMA capability will be given out')
else
    intremap=on
    if [[ "$MODE" == uefi-nointremap ]]; then
        intremap=off
        MARKERS+=(
            '^\[INFO\] iommu: devices are not confined'
            '^\[INFO\] pci: claim refused, devices are not confined'
        )
    else
        MARKERS+=(
            '^\[INFO\] iommu: blocked a test interrupt'
            '^\[INFO\] iommu: devices are confined'
            '^\[INFO\] pci: claimed 00:03.0'
            '^\[INFO\] pci: released 00:03.0'
        )
    fi
    # The IOMMU must come before the devices it translates.
    qemu_args+=(-device "intel-iommu,intremap=$intremap" -device edu,addr=0x3)
    MARKERS+=(
        '^\[INFO\] iommu: translation on, all DMA blocked'
        '^\[INFO\] iommu: blocked a test DMA'
    )
fi

# Put both virtio devices beyond the first 32 functions in scan order
# (#205). Slots 4-7 each hold eight functions ahead of the disk and NIC.
disk_slot=0x4
net_slot=0x5
if [[ "$MODE" == uefi-many-pci ]]; then
    for slot in 4 5 6 7; do
        for function in {0..7}; do
            qemu_args+=(-device "pci-testdev,addr=0x${slot}.${function},multifunction=on")
        done
    done
    disk_slot=0x8
    net_slot=0x9
    MARKERS+=(
        '^\[INFO\] pci: claimed 00:08\.0'
        '^\[INFO\] pci: claimed 00:09\.0'
    )
fi

# The disk, after the other devices so their places do not move.
DISK="build/disk-${MODE}.img"
CAPTURE="build/net-${MODE}.pcap"
rm -f "$CAPTURE"
ARPS=''  # ARP request and reply, as the capture should show them
WRITTEN=''
if [[ "$MODE" != uefi-nopit ]]; then
    : > "$DISK"
    printf 'MAGNETITE-DISK-0' > "$DISK"
    dd if=/dev/zero of="$DISK" bs=512 seek=64 count=0 2>/dev/null
    qemu_args+=(-drive "if=none,id=disk0,format=raw,file=${DISK}"
        -device virtio-blk-pci,drive=disk0,addr="$disk_slot",disable-legacy=on,iommu_platform=on)
    # No option ROM: firmware need not boot from it.
    qemu_args+=(-netdev user,id=net0
        -device virtio-net-pci,netdev=net0,addr="$net_slot",mac=52:54:00:4d:41:47,disable-legacy=on,iommu_platform=on,romfile=
        -object "filter-dump,id=dump0,netdev=net0,file=${CAPTURE}")
fi
case "$MODE" in
    uefi-nopit)
        MARKERS+=(
            '^\[INFO\] console\[2\]: root: no disk; no disk driver'
            '^\[INFO\] console\[2\]: root: no net; no net driver'
        )
        ;;
    uefi-noiommu | uefi-nointremap)
        MARKERS+=(
            '^\[INFO\] console\[2\]: root: the disk cannot be claimed'
            '^\[INFO\] console\[2\]: root: the net cannot be claimed'
        )
        ARPS='none' 
        ;;
    *)
        WRITTEN=written-by-root
        MARKERS+=(
            '^\[INFO\] console\[2\]: root: the disk reads and writes'
            '^\[INFO\] console\[2\]: root: the network answered'
        )
        ARPS='request reply' 
        ;;
esac

case "$MODE" in
    bios)
        qemu_args+=(-boot d)
        ;;
    uefi | uefi-nopit | uefi-many-pci | uefi-noiommu | uefi-nointremap)
        ovmf=""
        for cand in \
            /usr/share/OVMF/OVMF_CODE_4M.fd \
            /usr/share/OVMF/OVMF_CODE.fd \
            /usr/share/qemu/edk2-x86_64-code.fd \
            /usr/share/edk2/x64/OVMF_CODE.fd \
            /usr/share/edk2-ovmf/x64/OVMF_CODE.fd \
            /opt/homebrew/opt/qemu/share/qemu/edk2-x86_64-code.fd \
            /opt/homebrew/share/qemu/edk2-x86_64-code.fd \
            "${OVMF:-}"; do
            if [[ -n "$cand" && -f "$cand" ]]; then
                ovmf="$cand"
                break
            fi
        done
        if [[ -z "$ovmf" ]]; then
            echo "boot-test: OVMF firmware not found (set OVMF=/path/to/edk2-x86_64-code.fd)" >&2
            exit 1
        fi
        qemu_args+=(-drive "if=pflash,unit=0,format=raw,file=${ovmf},readonly=on")
        ;;
    *)
        echo "usage: boot-test.sh <bios|uefi|uefi-nopit|uefi-many-pci|uefi-noiommu|uefi-nointremap>" >&2
        exit 2
        ;;
esac

: > "$LOG"
: > "$COM2"
echo "boot-test[$MODE]: booting $ISO ..."
qemu-system-x86_64 "${qemu_args[@]}" &
qpid=$!

cleanup() { kill "$qpid" 2>/dev/null || true; wait "$qpid" 2>/dev/null || true; }
trap cleanup EXIT

# Poll twice a second for the marker, or until QEMU exits or we time out.
for ((i = 0; i < TIMEOUT_SECS * 2; i++)); do
    # A fatal error and the success markers can land in the same poll.
    if grep -aqE "$FATAL_MARKERS" "$LOG" 2>/dev/null; then
        sleep 1 # let the crash report finish
        echo "boot-test[$MODE]: FAIL - kernel panic or unrecoverable exception. Serial log:" >&2
        echo "---------------------------------------------------------------" >&2
        cat "$LOG" >&2 || true
        echo "---------------------------------------------------------------" >&2
        exit 1
    fi
    found=1
    for m in "${MARKERS[@]}"; do
        grep -qE "$m" "$LOG" 2>/dev/null || found=0
    done
    # Not anchored: firmware may leave terminal escapes on the same line.
    grep -aq 'serial: hello from user space' "$COM2" 2>/dev/null || found=0
    if [[ "$found" -eq 1 ]]; then
        unexpected="$(tr -d '\r' < "$LOG" | grep -E '^\[(WARN|ERROR)\]' | grep -vE "$EXPECTED_WARNINGS" || true)"
        if [[ -n "$unexpected" ]]; then
            echo "boot-test[$MODE]: FAIL - the boot logged unexpected warnings:" >&2
            echo "$unexpected" >&2
            exit 1
        fi
        if [[ "$MODE" == uefi-many-pci ]]; then
            count=$(grep -cE '^\[INFO\] console\[2\]: devmgr: 00:0[4-7]\.[0-7] ' "$LOG" || true)
            if [[ "$count" != 32 ]]; then
                echo "boot-test[$MODE]: FAIL - expected 32 test functions, saw $count" >&2
                exit 1
            fi
        fi
        if [[ "$MODE" != uefi-nopit ]]; then
            # The second sector, from outside the machine.
            sector="$(dd if="$DISK" bs=512 skip=1 count=1 2>/dev/null | tr -d '\0\n')"
            if [[ "$sector" != "$WRITTEN" ]]; then
                echo "boot-test[$MODE]: FAIL - the disk's second sector is '$sector', not '$WRITTEN'" >&2
                exit 1
            fi
        fi
        if [[ -n "$ARPS" ]]; then
            # What crossed the wire from or to the address the checks use.
            seen="$(python3 -I - "$CAPTURE" <<'PY'
import struct, sys
data = open(sys.argv[1], "rb").read()
at, seen = 24, set()
ours = bytes([10, 0, 2, 77])
while at + 16 <= len(data):
    n = struct.unpack_from("<I", data, at + 8)[0]
    f = data[at + 16:at + 16 + n]
    at += 16 + n
    if len(f) >= 42 and f[12:14] == b"\x08\x06":
        if f[20:22] == b"\x00\x01" and f[28:32] == ours:
            seen.add("request")
        if f[20:22] == b"\x00\x02" and f[38:42] == ours:
            seen.add("reply")
print(" ".join(w for w in ("request", "reply") if w in seen) or "none")
PY
)"
            if [[ "$seen" != "$ARPS" ]]; then
                echo "boot-test[$MODE]: FAIL - the capture shows '$seen', not '$ARPS'" >&2
                exit 1
            fi
        fi
        echo "boot-test[$MODE]: PASS - the checks passed, the root server is running and the kernel is ready"
        exit 0
    fi
    if ! kill -0 "$qpid" 2>/dev/null; then
        echo "boot-test[$MODE]: QEMU exited before the markers appeared" >&2
        break
    fi
    sleep 0.5
done

echo "boot-test[$MODE]: FAIL - success markers not seen within ${TIMEOUT_SECS}s. Serial log:" >&2
echo "---------------------------------------------------------------" >&2
cat "$LOG" >&2 || true
echo "---------------------------------------------------------------" >&2
exit 1
