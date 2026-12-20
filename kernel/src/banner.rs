//! The boot banner: the Magnetite logo, wordmark and a one-screen system summary,
//! printed to every log sink before bring-up starts.
//!
//! Everything shown is either stamped in at build time (`build.rs`) or already
//! known on entry to `kmain` (boot handoff, CPUID). Protections that are only
//! switched on later in bring-up are reported by `kmain` once verified.

use boot_info::BootInfo;
use hal::cpuid::CpuInfo;

use crate::log;

/// The Magnetite M cut out of the HexGuard hexagon. Plain ASCII works on
/// both the serial line and the framebuffer's bitmap font.
const MARK: [&str; 11] = [
    "     ##############",
    "    ################",
    "   ###   ######   ###",
    "  ####    ####    ####",
    " #####     ##     #####",
    "######            ######",
    " #####   ##  ##   #####",
    "  ####   ######   ####",
    "   ###   ######   ###",
    "    ################",
    "     ##############",
];

/// The MAGNETITE wordmark, in the FIGlet "small" style.
const WORDMARK: [&str; 4] = [
    r" __  __   _   ___ _  _ ___ _____ ___ _____ ___",
    r"|  \/  | /_\ / __| \| | __|_   _|_ _|_   _| __|",
    r"| |\/| |/ _ \ (_ | .` | _|  | |  | |  | | | _|",
    r"|_|  |_/_/ \_\___|_|\_|___| |_| |___| |_| |___|",
];

/// Link-time base of the kernel image; the KASLR slide is measured from here.
pub const KERNEL_LINK_BASE: u64 = 0xffff_ffff_8000_0000;

/// Print the banner and summary.
pub fn print(boot_info: &BootInfo, cpu: &CpuInfo) {
    log::raw(format_args!(""));
    for (i, mark) in MARK.iter().enumerate() {
        match i {
            1..=4 => log::raw(format_args!("  {mark:<24}   {}", WORDMARK[i - 1])),
            5 => log::raw(format_args!("  {mark:<24}   BY HEXGUARD SECURITY")),
            7 => log::raw(format_args!("  {mark:<24}   x86_64 capability microkernel")),
            8 => log::raw(format_args!(
                "  {mark:<24}   {} - {} build",
                env!("MAGNETITE_VERSION"),
                env!("MAGNETITE_PROFILE")
            )),
            9 => log::raw(format_args!(
                "  {mark:<24}   pre-alpha - for authorized security research"
            )),
            _ => log::raw(format_args!("  {mark}")),
        }
    }
    log::raw(format_args!(""));
    log::raw(format_args!("  toolchain  {}", env!("MAGNETITE_RUSTC")));

    let loader = boot_info.bootloader_name.as_str();
    let loader = if loader.is_empty() {
        "unknown bootloader"
    } else {
        loader
    };
    log::raw(format_args!(
        "  boot       {} {} via {}",
        loader,
        boot_info.bootloader_version.as_str(),
        boot_info.firmware.as_str()
    ));

    log::raw(format_args!(
        "  cpu        {} \"{}\"",
        cpu.vendor(),
        cpu.brand()
    ));
    let f = &cpu.features;
    let flags = [
        ("nx", f.nx),
        ("sse2", f.sse2),
        ("syscall", f.syscall),
        ("smep", f.smep),
        ("smap", f.smap),
        ("x2apic", f.x2apic),
        ("xsave", f.xsave),
        ("pcid", f.pcid),
        ("1gib", f.gib_pages),
        ("rdrand", f.rdrand),
        ("invtsc", f.invariant_tsc),
    ];
    let mut have = Line::new();
    let mut lack = Line::new();
    for (name, present) in flags {
        if present {
            have.push(name)
        } else {
            lack.push(name)
        }
    }
    log::raw(format_args!("  features   {}", have.as_str()));
    if !lack.as_str().is_empty() {
        log::raw(format_args!("  missing    {}", lack.as_str()));
    }

    log::raw(format_args!(
        "  memory     {} MiB usable / {} MiB total, {} regions",
        boot_info.usable_bytes() / (1024 * 1024),
        boot_info.total_bytes() / (1024 * 1024),
        boot_info.regions().len()
    ));
    log::raw(format_args!(
        "  layout     hhdm={:#x} kernel phys={:#x} virt={:#x}",
        boot_info.hhdm_offset, boot_info.kernel_phys_base, boot_info.kernel_virt_base
    ));
    // Subtract the slide from backtrace addresses before `llvm-addr2line`.
    log::raw(format_args!(
        "  kaslr      slide={:#x}",
        boot_info.kernel_virt_base.wrapping_sub(KERNEL_LINK_BASE)
    ));
    log::raw(format_args!(""));
}

/// A space-separated list of short names in a fixed buffer (no heap yet).
struct Line {
    buf: [u8; 96],
    len: usize,
}

impl Line {
    fn new() -> Self {
        Self {
            buf: [0; 96],
            len: 0,
        }
    }

    /// Append `word`, preceded by a space if not first. Words that would not
    /// fit are dropped; the flag names above fit with room to spare.
    fn push(&mut self, word: &str) {
        let sep = usize::from(self.len > 0);
        if self.len + sep + word.len() > self.buf.len() {
            return;
        }
        if sep == 1 {
            self.buf[self.len] = b' ';
        }
        let start = self.len + sep;
        self.buf[start..start + word.len()].copy_from_slice(word.as_bytes());
        self.len = start + word.len();
    }

    fn as_str(&self) -> &str {
        core::str::from_utf8(&self.buf[..self.len]).unwrap_or("")
    }
}
