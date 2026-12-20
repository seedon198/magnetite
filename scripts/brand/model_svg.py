"""Draw the capability model and memory layout. Usage: model_svg.py <out_dir>"""
import sys
from pathlib import Path

from diagram import ACCENT, BG, FG, LINE, MARGIN, MONO, MUTED, PANEL, TOP, W, Diagram

out = Path(sys.argv[1])

# Each slot references one object. A minted capability still names its source's object.
s = Diagram(
    "Capability model",
    "Two endpoint capabilities with different rights refer to one object. The kernel creates "
    "objects from Untyped memory and checks the capability on each invocation.",
)
s.rect(24, TOP, 410, 386)
s.text(44, TOP + 28, "Task capability space", 15, FG, 600, font=MONO)
s.text(414, TOP + 28, "Example CNode", 12, MUTED, 400, "end", MONO)

slots = [
    ("Untyped", "RETYPE"),
    ("CNode", "READ WRITE"),
    ("Endpoint", "SEND RECV GRANT"),
    ("Endpoint", "SEND"),
    ("Notification", "SEND"),
    ("Frame", "READ WRITE MAP"),
    (None, ""),
]
centers = []
for i, (kind, rights) in enumerate(slots):
    y = TOP + 48 + i * 46
    s.rect(68, y, 346, 38, BG, LINE, dashed=not kind)
    s.text(82, y + 24, str(i), 13, MUTED, 400, font=MONO)
    s.text(108, y + 24, kind or "Empty slot", 14, FG if kind else MUTED, 500, font=MONO)
    if i == 3:
        s.text(202, y + 24, "Badge 7", 12, ACCENT, 500, font=MONO)
    if rights:
        s.text(400, y + 24, rights, 13, FG, 400, "end", MONO)
    centers.append(y + 19)

# The additional orange arrow shows derivation, distinct from the object references.
s.line(f"M 68 {centers[2]} H 44 V {centers[3]} H 60")
s.head(68, centers[3], "right")

s.rect(478, TOP, 378, 386)
s.text(498, TOP + 28, "Kernel objects", 15, FG, 600, font=MONO)
s.text(836, TOP + 28, "Physical memory", 12, MUTED, 400, "end", MONO)
objects = [
    ("Untyped", "A region of memory for new objects"),
    ("CNode", "A table of capability slots"),
    ("Endpoint", "A meeting point for synchronous IPC"),
    ("Notification", "A signal word and its waiters"),
    ("Frame", "One physical page that a task can map"),
]
targets = {}
for i, (kind, note) in enumerate(objects):
    y = TOP + 48 + 64 * i
    s.rect(498, y, 284, 54, BG, LINE)
    s.text(512, y + 22, kind, 14, FG, 500, font=MONO)
    s.text(512, y + 41, note, 13, MUTED)
    targets[kind] = y + 27

# Retype carves and zeroes storage from the Untyped region.
s.line(f"M 782 {targets['Untyped']} H 804 V {targets['Frame']}")
for kind, _ in objects[1:]:
    y = targets[kind]
    s.line(f"M 804 {y} H 790")
    s.head(782, y, "left")
mid = targets["Endpoint"]
s.text(822, mid, "RETYPE", 13, ACCENT, 500, "middle", MONO,
       extra=f' transform="rotate(90 822 {mid})" letter-spacing="2"')

for i, (kind, _) in enumerate(slots):
    if kind:
        y0, y1 = centers[i], targets[kind]
        s.line(f"M 414 {y0} C 462 {y0}, 450 {y1}, 490 {y1}", MUTED)
        s.head(498, y1, "right", MUTED)

s.text(24, 482, "Mint", 14, ACCENT, 500, font=MONO)
s.text(110, 482, "Slot 3 derives from slot 2 with badge 7 and only SEND. Both refer to the same endpoint.", 14)
s.text(24, 506, "Retype", 14, ACCENT, 500, font=MONO)
s.text(110, 506, "The kernel allocates space for each object from Untyped memory and clears it before use.", 14)
s.rect(24, 530, W - 48, 72)
s.text(44, 557, "invoke(cspace, invoked, method)", 15, FG, 600, font=MONO)
s.text(44, 581, "The kernel looks up the capability in the caller's space and checks the object type and required rights.", 14, MUTED)
s.save(out / "capabilities.svg", 602)

# Lower bounds in descending order. The HHDM begins at a randomized offset.
s = Diagram(
    "Virtual address space",
    "The kernel shares the upper half across tasks. User mappings are private to each task. "
    "No page can be both writable and executable. High addresses appear first.",
)
s.text(MARGIN, TOP + 12, "LOWER BOUND", 12, MUTED, 500, font=MONO)
s.text(220, TOP + 12, "REGION", 12, MUTED, 500, font=MONO)
s.text(732, TOP + 12, "PERMISSIONS", 12, MUTED, 500, font=MONO)
rows = [
    ("0xffffffff80000000", "Kernel image", "KASLR places the image in the top 2 GiB.", "W^X"),
    ("0xffffff8000000000", "Kernel heap", "Grows on demand up to the KASLR window.", "RW  NX"),
    ("0xfffffe0000000000", "LAPIC registers", "One uncached page for the timer.", "RW  NX  UC"),
    ("0xfffffd0000000000", "Kernel stacks", "Each 16 KiB stack sits above a 4 KiB guard page.", "RW  NX"),
    ("0xffff800000000000", "HHDM", "The direct map of physical RAM starts at a randomized offset.", "RW  NX"),
    ("0x0000800000000000", "Non-canonical hole", "Addresses between the two canonical halves are invalid.", ""),
    ("0x0000000000001000", "User space", "Per-task mappings. Initial stack top at 0x7fffffff0000.", "User"),
    ("0x0000000000000000", "Unmapped page", "The first 4 KiB stay unmapped to catch null dereferences.", ""),
]
y = TOP + 28
for address, title, note, perms in rows:
    height = 142 if title == "Kernel image" else 58
    stroke = ACCENT if title == "User space" else (LINE if perms else MUTED)
    s.rect(206, y, 502, height, PANEL if perms else BG, stroke, dashed=not perms)
    s.text(MARGIN, y + height - 10, address, 13, FG, 400, font=MONO)
    s.text(220, y + 23, title, 14, FG, 600, font=MONO)
    s.text(220, y + 44, note, 13, MUTED)
    if perms:
        s.text(732, y + 23, perms, 13, FG, 500, font=MONO)
    if title == "Kernel image":
        sections = [(".text", "R   X"), (".rodata and RELRO", "R  NX"), (".data and .bss", "RW  NX")]
        for i, (section, flags) in enumerate(sections):
            top = y + 54 + i * 26
            s.rect(220, top, 474, 22, BG, LINE)
            s.text(232, top + 16, section, 13, FG, 400, font=MONO)
            s.text(682, top + 16, flags, 13, FG, 500, "end", MONO)
        for i, line in enumerate(["No page is both", "writable and", "executable."]):
            s.text(732, y + 46 + i * 18, line, 13, MUTED)
    if title == "HHDM":
        bottom = y + height
    y += height + 8

start = TOP + 28
s.line(f"M 196 {start} H 188 V {bottom} H 196")
s.text(MARGIN, y + 20, "The bracket marks the shared kernel half. Sizes are schematic.", 13, MUTED)
s.text(W - MARGIN, y + 20, "NX = no execute   /   UC = uncached", 12, FG, 400, "end", MONO)
s.save(out / "memory-layout.svg", y + 24)
