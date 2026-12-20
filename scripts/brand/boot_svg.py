"""Draw the boot sequence. Usage: boot_svg.py <out.svg>"""
import sys

from diagram import BG, FG, LINE, MARGIN, MONO, MUTED, TOP, W, Diagram

chart = Diagram(
    "Boot sequence",
    "Firmware loads Limine. The kernel validates the handoff, initializes hardware and memory, "
    "then starts scheduling and launches the root server. Each M label identifies a milestone.",
)


def stage(y, title, location, lines):
    height = 44 + 21 * len(lines)
    chart.rect(MARGIN, y, W - 2 * MARGIN, height)
    chart.text(44, y + 27, title, 15, FG, 600, font=MONO)
    chart.text(W - 44, y + 27, location, 12, MUTED, 400, "end", MONO)
    for i, line in enumerate(lines):
        chart.text(44, y + 50 + 21 * i, line, 14, MUTED)
    return y + height


y = stage(TOP, "Firmware", "UEFI or legacy BIOS", [
    "Load Limine from the boot image.",
])
y = stage(chart.arrow(y), "Limine", "boot/limine.conf", [
    "Load the kernel at a randomized higher-half address and prepare the user programs as boot modules.",
    "Set up long mode, four-level paging and the higher-half direct map (HHDM).",
])
y = stage(chart.arrow(y), "_start", "kernel/src/boot/mod.rs", [
    "Check the Limine base revision. Halt if it is unsupported.",
    "Copy the bootloader responses into BootInfo.",
])

# Keep the two columns in execution order, including the switch to kmain_guarded.
steps = [
    ("M1", "Set up serial and framebuffer logging"),
    ("M4", "Print the banner and system summary"),
    ("M1", "Install the GDT, TSS and IDT"),
    ("M2", "Check NX, SSE2, SMEP and SMAP"),
    ("M4", "Initialize FPU and SSE state"),
    ("M2", "Build the bitmap frame allocator"),
    ("M2", "Install the kernel's page tables"),
    ("M2", "Enforce and verify W^X and NX"),
    ("M2", "Set up guard pages and the kernel heap"),
    ("M2", "Register page fault diagnostics"),
    ("M5", "Discover PCI configuration space"),
    ("M6", "Block device DMA and interrupts via the IOMMU"),
    ("M2", "Switch stacks and reclaim bootloader memory"),
    ("M3", "Test retype and CNode capability spaces"),
    ("M3", "Test rights checks on kernel objects"),
    ("M4", "Start round-robin scheduling"),
    ("M4", "Set up LAPIC timer preemption if available"),
    ("M4", "Test synchronous IPC between kernel threads"),
    ("M4", "Set up system calls and test ring 3 entry"),
    ("M4", "Load tasks from the boot modules"),
]
y = chart.arrow(y)
rows = (len(steps) + 1) // 2
height = 54 + 26 * rows
chart.rect(MARGIN, y, W - 2 * MARGIN, height)
chart.text(44, y + 27, "kmain(&BootInfo) / kmain_guarded", 15, FG, 600, font=MONO)
chart.text(W - 44, y + 27, "kernel/src/main.rs", 12, MUTED, 400, "end", MONO)
for i, (milestone, step) in enumerate(steps):
    col, row = divmod(i, rows)
    x = 44 + col * 404
    top = y + 42 + row * 26
    chart.text(x + 16, top + 14, f"{i + 1:02}", 12, MUTED, 400, "end", MONO)
    chart.rect(x + 24, top, 30, 20, BG, LINE)
    chart.text(x + 39, top + 14, milestone, 12, FG, 500, "middle", MONO)
    chart.text(x + 64, top + 14, step, 13)
y = stage(chart.arrow(y + height), "Root server", "User space / M5", [
    "Start the device manager and serial, disk and network drivers with only the capabilities they need.",
])
chart.text(24, y + 32, "M = milestone", 12, MUTED, 500, font=MONO)
chart.text(W - 24, y + 32, "After boot checks, the kernel logs its protections and idles.", 13, FG, 400, "end")
chart.save(sys.argv[1], y + 36)
