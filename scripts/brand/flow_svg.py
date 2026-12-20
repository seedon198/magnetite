"""Draw the development and interrupt flows. Usage: flow_svg.py <out_dir>"""
import sys
from pathlib import Path

from diagram import FG, MARGIN, MONO, MUTED, TOP, W, Diagram


class Flow(Diagram):
    def __init__(self, title, description):
        super().__init__(title, description)
        self.y = TOP

    def stage(self, name, location, details=(), *, transition=None):
        """A step with an optional incoming arrow and rows of code beside notes."""
        if transition is not None:
            self.y = self.arrow(self.y, transition)
        height = 44 + 23 * len(details)
        self.rect(MARGIN, self.y, W - 2 * MARGIN, height)
        left, right = MARGIN + 20, W - MARGIN - 20
        self.text(left, self.y + 27, name, 15, FG, 600, font=MONO)
        self.text(right, self.y + 27, location, 12, MUTED, 400, "end", MONO)
        code_width = max((len(code) for code, _ in details), default=0)
        note_x = left + (code_width * 8 + 24 if code_width else 0)
        for i, (code, note) in enumerate(details):
            y = self.y + 51 + 23 * i
            if code:
                self.text(left, y, code, 13, FG, 400, font=MONO)
            self.text(note_x, y, note, 14, MUTED)
        self.y += height


out = Path(sys.argv[1])

f = Flow("Development toolchain", "Compile the kernel, package the boot image and launch it in QEMU.")
f.stage("Rust crates", "kernel, hal, libs/*")
f.stage("Kernel ELF", "Higher-half PIE", transition="cargo xtask build")
f.stage("build/kernel.iso", "Limine, kernel and user programs", transition="cargo xtask iso")
f.stage("qemu-system-x86_64", "q35 / OVMF for UEFI", [
    ("serial", "QEMU sends the kernel log to your terminal."),
    ("cargo xtask debug", "Boot paused with a GDB stub on port 1234."),
], transition="cargo xtask run")
f.save(out / "dev-toolchain.svg", f.y)

f = Flow("Interrupt dispatch", "A per-vector stub and the shared assembly routine build a "
         "TrapFrame for the Rust dispatcher. Returning handlers resume the interrupted code.")
f.stage("CPU raises vector V", "Hardware", [
    ("", "The CPU pushes SS, RSP, RFLAGS, CS and RIP. Some vectors also push an error code."),
])
f.stage("vector_stub_V", "One stub per vector", [
    ("push 0", "Supply a dummy error code if the CPU did not push one."),
    ("push V", "Save the vector number and jump to common_stub."),
], transition="")
f.stage("common_stub", "Shared assembly", [
    ("push 15 GPRs", "Complete the TrapFrame on the stack."),
    ("rdi = rsp", "Pass the frame by reference. Align the stack to 16 bytes and call idt_dispatch."),
], transition="")
f.stage("idt_dispatch(&mut TrapFrame)", "Rust / hal::idt", [
    ("HANDLERS[vector]", "Call the registered handler if one exists."),
    ("User exception", "An unhandled ring 3 exception ends the faulting thread."),
    ("Other unhandled vector", "default_exception reports the fault and decides whether execution can resume."),
], transition="")
f.stage("common_stub", "Return to the interrupted code", [
    ("pop 15 GPRs", "Restore the general-purpose registers. Drop the vector and error code."),
    ("iretq", "Restore the CPU frame and resume execution."),
], transition="If the handler returns")
f.save(out / "interrupt-flow.svg", f.y)

f = Flow("Timer preemption", "The LAPIC tick can preempt kernel or user code. Each thread "
         "keeps its saved registers on its own kernel stack until the scheduler selects it again.")
f.stage("Timer IRQ / vector 0x30", "LAPIC / every 10 ms", [
    ("", "common_stub builds a TrapFrame on the running thread's kernel stack, even for a tick in user mode."),
])
f.stage("timer_interrupt", "kernel/src/main.rs", [
    ("TICKS += 1", "Count this timer interrupt."),
    ("lapic::eoi()", "Acknowledge the interrupt before another thread can run."),
    ("pick_next()", "Rotate the round-robin queue and release the scheduler lock."),
    ("thread::switch_to(cur, next)", "If a different thread is ready, switch to it. The saved frame stays on cur's stack."),
], transition="")
f.stage("Resume cur", "Back on the original kernel stack", [
    ("switch_to returns", "The handler returns to common_stub, which restores the saved registers."),
    ("iretq", "Continue at the point of interruption."),
], transition="After a switch, a later scheduling decision selects cur again")
f.save(out / "timer-preemption.svg", f.y)
