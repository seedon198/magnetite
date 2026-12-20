"""Draw the Magnetite architecture diagram. Usage: arch_svg.py <out.svg>"""
import sys

from diagram import ACCENT, BG, FG, LINE, MARGIN, MONO, MUTED, PANEL, TOP, W, Diagram

chart = Diagram(
    "System architecture",
    "Isolated user servers invoke kernel capabilities through system calls. "
    "The hardware abstraction layer handles privileged access. Dashed boxes show future work.",
)


def layer(y, title, note, items):
    gap, start = 10, MARGIN + 16
    width = (W - 2 * start - gap * (len(items) - 1)) / len(items)
    height = 38 + 18 * max(len(rows) for _, rows, _ in items)
    chart.rect(MARGIN, y, W - 2 * MARGIN, height + 56)
    chart.text(start, y + 26, title, 15, FG, 600, font=MONO)
    chart.text(W - start, y + 26, note, 12, MUTED, 400, "end", MONO)
    for i, (name, rows, planned) in enumerate(items):
        x = start + i * (width + gap)
        chart.rect(x, y + 40, width, height, BG, MUTED if planned else LINE, planned)
        chart.text(x + 10, y + 62, name, 13, FG, 600, font=MONO)
        for j, row in enumerate(rows):
            chart.text(x + 10, y + 82 + j * 18, row, 13, MUTED)
    return y + height + 70


y = layer(TOP, "User space / ring 3", "Isolated servers with limited capabilities", [
    ("Core servers", ["Root server and", "PCI device manager"], False),
    ("Drivers", ["Serial, virtio disk", "and virtio network"], False),
    ("Network stack", ["Sandboxed packet", "parsing (M6)"], True),
    ("Filesystem", ["Virtual filesystem", "server"], True),
    ("Security tools", ["Scripting runtime", "and native tools (M7)"], True),
])

chart.rect(MARGIN, y, W - 2 * MARGIN, 38, ACCENT, ACCENT)
chart.text(W / 2, y + 24, "syscall / sysret  ·  capability invocation  ·  synchronous IPC",
           14, BG, 600, "middle", MONO)

y = layer(y + 52, "Kernel / ring 0", "Unsafe code limited to boot glue in kernel/src/boot", [
    ("Capabilities", ["CNode capability space", "Untyped memory and retype",
                      "Rights checks and revoke"], False),
    ("Scheduling", ["Threads and context switch", "Round-robin scheduling",
                    "LAPIC timer preemption"], False),
    ("Memory", ["Frame allocator and heap", "Page tables and IOMMU",
                "W^X, NX, KASLR and guards"], False),
    ("IPC", ["Endpoint send and receive", "Call, reply and notifications",
             "Capability transfer"], False),
])

y = layer(y, "Hardware abstraction / hal", "Audited hardware access", [
    ("CPU tables", ["GDT, TSS, IDT", "Exceptions"], False),
    ("Paging", ["Page tables", "TLB and CR3"], False),
    ("Context", ["Thread switch", "Ring 3 entry"], False),
    ("Syscall", ["STAR / LSTAR", "Entry stub"], False),
    ("Timers", ["LAPIC and PIC", "PIT calibration"], False),
    ("Console", ["16550 serial", "Framebuffer"], False),
])

chart.rect(MARGIN, y, W - 2 * MARGIN, 38, PANEL, LINE)
chart.text(W / 2, y + 24, "Limine  ·  UEFI or BIOS  ·  x86-64 hardware  ·  QEMU q35",
           14, FG, 500, "middle", MONO)
chart.text(MARGIN, y + 68, "Host-tested libraries", 13, FG, 500, font=MONO)
chart.text(W - MARGIN, y + 68, "capability  /  ipc  /  sched  /  loader  /  pci  /  vtd  /  virtio",
           13, MUTED, 400, "end", MONO)

for x, planned, label in [(MARGIN, False, "Implemented"), (196, True, "Planned")]:
    chart.rect(x, y + 88, 26, 14, BG, MUTED, dashed=planned)
    chart.text(x + 38, y + 100, label, 13, MUTED)
chart.save(sys.argv[1], y + 104)
