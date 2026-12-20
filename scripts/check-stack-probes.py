"""Check LLVM's inline x86-64 stack probes.

Usage: python3 scripts/check-stack-probes.py KERNEL_ELF
"""
import re
import subprocess
import sys
from pathlib import Path

PAGE = 4096
# llvm-objdump with decimal immediates, AT&T syntax and no addresses or bytes.
ADJUST = re.compile(r"(?:subq \$(\d+)|addq \$-(\d+)|leaq -(\d+)\(%rsp\)), %rsp")
TOUCH = "movq $0, (%rsp)"


def check(disassembly):
    """Check fixed-size stack allocations, independent of function names."""
    symbol = "<unknown>"
    probes = 0
    saw_allocation = False
    need_touch = False
    for line in disassembly.splitlines():
        insn = " ".join(line.partition("#")[0].split())
        if need_touch:
            if insn != TOUCH:
                raise ValueError(f"{symbol} expected a stack probe, got {insn!r}")
            probes += 1
            need_touch = False
        elif insn.endswith(">:"):
            symbol = insn[:-1]
        elif insn.endswith(", %rsp"):
            match = ADJUST.fullmatch(insn)
            if match:
                saw_allocation = True
                size = int(match[match.lastindex])
                if size > PAGE:
                    raise ValueError(f"{symbol} skips a guard page with {insn!r}")
                need_touch = size == PAGE
            elif insn.startswith("subq "):
                raise ValueError(f"{symbol} unrecognized stack allocation {insn!r}")
    if need_touch:
        raise ValueError(f"{symbol} missing final stack probe")
    if not saw_allocation:
        raise ValueError("no stack allocations recognized in disassembly")
    return probes


def main(elf):
    sysroot = Path(subprocess.check_output(["rustc", "--print", "sysroot"], text=True).strip())
    objdump = next(sysroot.glob("lib/rustlib/*/bin/llvm-objdump"), None)
    if objdump is None:
        sys.exit("llvm-objdump missing. Run rustup component add llvm-tools")
    dump = [
        objdump, "-d", "--demangle", "--no-addresses", "--no-show-raw-insn", "--no-print-imm-hex",
    ]

    # Keep a positive control even if all kernel frames shrink below a page.
    # Compile only to an object, with the same bare-metal target as the kernel.
    source = b"""#![no_std]
#[no_mangle]
pub fn large_frame() { core::hint::black_box(&mut [0u8; 8193]); }
"""
    for opt in ("0", "3"):
        args = [
            "rustc", "--target=x86_64-unknown-none", "--crate-type=lib",
            "--emit=obj", "-o", "-", f"-Copt-level={opt}", "-",
        ]
        obj = subprocess.check_output(args, input=source)
        assembly = subprocess.check_output([*dump, "-"], input=obj).decode()
        if check(assembly) < 2:
            sys.exit(f"large_frame at opt-level {opt} needs two stack probes")

    # A missing write or a single jump over a page must fail the check.
    for bad in ("subq $8192, %rsp", "subq $4096, %rsp\nsubq $16, %rsp"):
        try:
            check("subq $16, %rsp\n" + bad)
        except ValueError:
            continue
        sys.exit(f"checker accepted an unprobed allocation: {bad!r}")

    count = check(subprocess.check_output([*dump, elf], text=True))
    print(f"{elf}: {count} inline stack probes verified")


if __name__ == "__main__":
    if len(sys.argv) != 2:
        sys.exit(__doc__)
    try:
        main(sys.argv[1])
    except ValueError as error:
        sys.exit(f"check-stack-probes: {error}")
