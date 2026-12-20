//! The user→kernel system-call boundary and first ring-3 entry.
//!
//! Uses the `syscall`/`sysret` fast path: [`init`] programs the MSRs
//! (`EFER.SCE`, `STAR`, `LSTAR`, `FMASK`), [`syscall_entry`] is the kernel entry
//! stub, and [`enter_user_once`] drops to ring 3 via `iretq`. The other entry
//! paths are closed: `CSTAR` (a `syscall` from compatibility mode) points at a
//! stub that hands the caller to a registered [`KillHandler`] to be killed,
//! and `SYSENTER_CS` is 0, so `sysenter` faults in ring 3 (#102). The return
//! path kills the caller the same way, rather than `sysretq` to a
//! non-canonical address (#103). The
//! message-register ABI is [`capability::abi`]: `rdi` = invoked capability id,
//! `rsi` = packed `MessageInfo`, `rdx`/`r8`/`r9`/`r10` = message registers 0-3
//! (`rcx`/`r11` are reserved by the CPU for the return RIP/RFLAGS); `rax`
//! returns a status word.
//!
//! The entry stub switches to the current thread's own kernel stack, which the
//! kernel installs with [`set_kernel_stack`] on every context switch (single
//! core; a per-CPU/GS scheme comes with SMP). A registered kernel [`Handler`]
//! does the work. See [ADR 0017](../../docs/adr/0017-threads-and-scheduling.md)
//! and [ADR 0019](../../docs/adr/0019-first-user-task.md).

use core::arch::global_asm;
use core::sync::atomic::{AtomicPtr, AtomicU64, Ordering};

use crate::cell::Racy;
use crate::cpu::{rdmsr, wrmsr};
use crate::gdt::{KERNEL_CODE, KERNEL_DATA, USER_CODE, USER_DATA};

const IA32_EFER: u32 = 0xC000_0080;
const IA32_STAR: u32 = 0xC000_0081;
const IA32_LSTAR: u32 = 0xC000_0082;
const IA32_CSTAR: u32 = 0xC000_0083;
const IA32_FMASK: u32 = 0xC000_0084;
const IA32_SYSENTER_CS: u32 = 0x174;
const IA32_SYSENTER_ESP: u32 = 0x175;
const IA32_SYSENTER_EIP: u32 = 0x176;
const EFER_SCE: u64 = 1 << 0;

/// AMD SYSRET adds 8 to the return base for SS without forcing RPL 3
/// (AMD64 APM vol. 3, SYSRET). Keep both RPL bits or a later interrupt
/// return to that stack faults. The descriptor at offset 0x18 stays null.
const SYSRET_BASE: u16 = USER_DATA - 8;
const STAR_VALUE: u64 = ((KERNEL_CODE as u64) << 32) | ((SYSRET_BASE as u64) << 48);

// Check the selectors the CPU derives from the actual MSR value.
const _: () = {
    let entry = (STAR_VALUE >> 32) as u16;
    let ret = (STAR_VALUE >> 48) as u16;
    assert!(entry & 3 == 0 && entry + 8 == KERNEL_DATA);
    assert!(ret & 3 == 3 && ret + 8 == USER_DATA && ret + 16 == USER_CODE);
};

/// Clear on syscall entry: IF (no interrupts in the stub), TF, DF, AC and NT.
/// User code can set NT with `popfq`; `syscall` would carry it into the
/// kernel, the context switch does not save RFLAGS, and a later `iretq` with NT
/// set faults in ring 0. Linux masks NT for the same reason.
const FMASK_VALUE: u64 = 0x200 | 0x100 | 0x400 | 0x4_0000 | 0x4000;

/// Raw system-call arguments, as the entry stub lays them out. The handler
/// may overwrite `cap`, `msg_info` and `mr`: the stub loads them back into
/// `rdi`, `rsi`, `rdx`, `r8`, `r9` and `r10` for the return to ring 3
/// (ADR 0019 decision 6: badge, message info and message registers out).
#[repr(C)]
pub struct SyscallArgs {
    /// The syscall number (`rax`).
    pub number: u64,
    /// Invoked capability id (`rdi`); the badge on the way out.
    pub cap: u64,
    /// Packed `MessageInfo` (`rsi`).
    pub msg_info: u64,
    /// Message registers 0-3 (`rdx`, `r8`, `r9`, `r10`).
    pub mr: [u64; 4],
    /// Receive slot (`r12`); `u64::MAX` for none. Returned unchanged.
    pub recv_slot: u64,
    /// Capability slot to send, or the tick budget for `CallTimeout` (`r13`).
    /// Returned unchanged.
    pub send_slot: u64,
}

/// A fresh ring-3 entry: where to start and the initial message.
#[repr(C)]
pub struct UserEntry {
    /// User instruction pointer.
    pub rip: u64,
    /// User stack pointer.
    pub rsp: u64,
    /// Invoked capability id placed in `rdi`.
    pub cap: u64,
    /// Packed `MessageInfo` placed in `rsi`.
    pub msg_info: u64,
    /// Message registers 0-3 placed in `rdx`/`r8`/`r9`/`r10`.
    pub mr: [u64; 4],
}

/// A kernel system-call handler: given the arguments, returns a status word
/// (delivered to the caller in `rax`).
pub type Handler = fn(&mut SyscallArgs) -> u64;

static HANDLER: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

/// Why the syscall boundary ends the calling thread instead of returning to it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kill {
    /// A `syscall` from compatibility mode (the `CSTAR` entry, #102).
    CompatSyscall,
    /// The return address is not canonical: `sysretq` would raise `#GP` in
    /// ring 0 with the user's stack pointer loaded (#103).
    NonCanonicalReturn,
}

/// Ends the current thread for a [`Kill`] reason. Runs on that thread's kernel
/// stack with interrupts off and never returns to it.
pub type KillHandler = fn(Kill) -> !;

static KILL_HANDLER: AtomicPtr<()> = AtomicPtr::new(core::ptr::null_mut());

/// Fallback kernel stack for the syscall entry stub, used until the kernel
/// installs a thread's own with [`set_kernel_stack`].
#[repr(C, align(16))]
struct KStack([u8; 16 * 1024]);
static SYSCALL_KSTACK: Racy<KStack> = Racy::new(KStack([0; 16 * 1024]));

/// Top of the syscall kernel stack; read by the entry stub. (`no_mangle` so the
/// assembly can reach it by name.)
#[unsafe(no_mangle)]
static SYSCALL_KSTACK_TOP: AtomicU64 = AtomicU64::new(0);
/// Scratch slot the entry stub uses for one instruction, to move the user
/// `rsp` onto the kernel stack. Never held across the call: a thread that
/// blocks inside a syscall keeps its user `rsp` on its own kernel stack.
#[unsafe(no_mangle)]
static SYSCALL_USER_RSP: AtomicU64 = AtomicU64::new(0);

/// Register the kernel's system-call handler. Call before entering ring 3.
pub fn register(handler: Handler) {
    HANDLER.store(handler as *mut (), Ordering::Release);
}

/// Register the handler that kills a thread the syscall boundary will not
/// return to (see [`Kill`]). Call before entering ring 3.
pub fn register_kill(handler: KillHandler) {
    KILL_HANDLER.store(handler as *mut (), Ordering::Release);
}

/// Set the kernel stack the entry stub switches to. The kernel calls this on
/// every context switch with the next thread's kernel stack (ADR 0019).
pub fn set_kernel_stack(top: u64) {
    SYSCALL_KSTACK_TOP.store(top, Ordering::Relaxed);
}

/// Program the syscall MSRs and the kernel stack top. Call once, after the GDT
/// and TSS are installed.
pub fn init() {
    let top = {
        let p = SYSCALL_KSTACK.get() as u64;
        (p + core::mem::size_of::<KStack>() as u64) & !0xf
    };
    SYSCALL_KSTACK_TOP.store(top, Ordering::Relaxed);

    let efer = rdmsr(IA32_EFER);
    // SAFETY: enabling SCE only turns on the `syscall`/`sysret` instructions;
    // STAR/LSTAR/FMASK then define a valid kernel entry per the GDT layout.
    // CSTAR gets a stub that switches stacks before touching memory, and a
    // zero SYSENTER_CS makes `sysenter` raise #GP, so neither leaves an entry
    // into ring 0 at a firmware-chosen address.
    unsafe {
        wrmsr(IA32_EFER, efer | EFER_SCE);
        wrmsr(IA32_STAR, STAR_VALUE);
        wrmsr(IA32_LSTAR, syscall_entry as *const () as u64);
        wrmsr(IA32_CSTAR, syscall_compat_entry as *const () as u64);
        wrmsr(IA32_FMASK, FMASK_VALUE);
        wrmsr(IA32_SYSENTER_CS, 0);
        wrmsr(IA32_SYSENTER_ESP, 0);
        wrmsr(IA32_SYSENTER_EIP, 0);
    }
}

/// Drop to ring 3 for good with `entry`'s registers, saving nothing. A user
/// thread's kernel trampoline calls this once; the thread then lives in ring 3
/// and returns to the kernel only through syscalls and interrupts.
pub fn enter_user_once(entry: &UserEntry) -> ! {
    // SAFETY: `entry` describes a mapped, user-accessible code page and stack
    // in the current address space; the asm loads the message registers and
    // `iretq`s to ring 3 with IF set, never returning.
    unsafe { enter_user_once_asm(entry as *const UserEntry) }
}

/// The Rust trampoline the entry stub calls: dispatch to the registered handler.
#[unsafe(no_mangle)]
extern "C" fn syscall_dispatch(args: *mut SyscallArgs) -> u64 {
    let raw = HANDLER.load(Ordering::Acquire);
    if raw.is_null() {
        return u64::MAX;
    }
    // SAFETY: `raw` is a `Handler` fn pointer stored by `register`, and `args`
    // points at the `SyscallArgs` the entry stub built on the kernel stack.
    unsafe {
        let handler: Handler = core::mem::transmute(raw);
        handler(&mut *args)
    }
}

/// The Rust side of the stubs' kill paths: hand the caller to the kill
/// handler with `reason` (0 = [`Kill::CompatSyscall`], 1 =
/// [`Kill::NonCanonicalReturn`]). With none registered, there is no thread to
/// end, so halt the kernel.
#[unsafe(no_mangle)]
extern "C" fn syscall_kill_dispatch(reason: u64) -> ! {
    let raw = KILL_HANDLER.load(Ordering::Acquire);
    assert!(
        !raw.is_null(),
        "syscall: a thread must be killed but no handler is registered"
    );
    let kill = if reason == 0 {
        Kill::CompatSyscall
    } else {
        Kill::NonCanonicalReturn
    };
    // SAFETY: `raw` is a `KillHandler` fn pointer stored by `register_kill`.
    let handler: KillHandler = unsafe { core::mem::transmute(raw) };
    handler(kill)
}

extern "C" {
    fn syscall_entry();
    fn syscall_compat_entry();
    fn enter_user_once_asm(entry: *const UserEntry) -> !;
}

// The syscall entry stub (LSTAR target). `syscall` leaves the user rsp in rsp
// (it does not switch stacks), the return RIP in rcx, and RFLAGS in r11. We park
// the user rsp in a scratch slot for one instruction, switch to the kernel stack
// and push it there (so a thread that blocks in a syscall keeps its own), build a
// `SyscallArgs` on it, call the dispatcher, then restore and `sysretq`. IF is clear
// throughout (FMASK). ABI: rax=number, rdi=cap, rsi=msg_info, rdx/r8/r9/r10 =
// mr0..3, r12 = receive slot, r13 = slot to send or CallTimeout budget.
// On return rax = status, and rdi, rsi, rdx, r8 to r10 are reloaded from
// SyscallArgs (the handler's outputs).
// The user's rbp is saved and rbp zeroed before the call, so the kernel's frame
// chain ends here and never follows a user-chosen pointer (#111). Fourteen
// words are pushed (one is padding), keeping rsp 16-byte aligned for the call.
//
// syscall_compat_entry (CSTAR target) is unreachable while the GDT has no
// 32-bit user code segment, and kept closed in case one appears. It trusts no
// user register: it switches to the thread's kernel stack before any memory
// access and never returns to ring 3. IF is clear (FMASK applies here too).
//
// enter_user_once_asm `iretq`s to ring 3 for good with the message registers
// loaded and the scratch registers cleared. User selectors: CS 0x2b, SS 0x23
// (see hal::gdt).
global_asm!(
    ".global syscall_entry",
    ".p2align 4",
    "syscall_entry:",
    "    mov [rip + SYSCALL_USER_RSP], rsp",
    "    mov rsp, [rip + SYSCALL_KSTACK_TOP]",
    "    push qword ptr [rip + SYSCALL_USER_RSP]", // user RSP, kept on this stack
    "    push rbp",                                // user RBP
    "    push 0",                                  // padding, for alignment
    "    push rcx",                                // user RIP
    "    push r11",                                // user RFLAGS
    "    push r13",                                // send slot or tick budget
    "    push r12",                                // receive slot
    "    push r10",                                // mr3
    "    push r9",                                 // mr2
    "    push r8",                                 // mr1
    "    push rdx",                                // mr0
    "    push rsi",                                // msg_info
    "    push rdi",                                // cap
    "    push rax",                                // number  -> rsp = &SyscallArgs
    "    mov rdi, rsp",
    "    xor ebp, ebp", // end the kernel's frame chain here
    "    call syscall_dispatch",
    // Reload the argument registers from SyscallArgs, so whatever the Rust
    // handler left in caller-saved registers never reaches ring 3. (rbx and
    // r12 to r15 are callee-saved: the call preserved the user's values; rbp
    // is restored from the stack.)
    "    mov rdi, [rsp + 8]",
    "    mov rsi, [rsp + 16]",
    "    mov rdx, [rsp + 24]",
    "    mov r8,  [rsp + 32]",
    "    mov r9,  [rsp + 40]",
    "    mov r10, [rsp + 48]",
    "    add rsp, 72", // pop the nine SyscallArgs words (rax holds status)
    // The return RIP (at [rsp + 8]) must be canonical, bits 47 to 63 all
    // zero: `sysretq` to anything else raises #GP in ring 0 after rsp is the
    // user's (#103). USER_TOP keeps code out of the last user page, so this
    // never fires today; it is the backstop if that changes.
    "    cmp word ptr [rsp + 14], 0", // bits 48 to 63
    "    jne 3f",
    "    test byte ptr [rsp + 13], 0x80", // bit 47
    "    jnz 3f",
    "    pop r11",
    "    pop rcx",
    "    add rsp, 8", // padding
    "    pop rbp",    // user RBP
    "    pop rsp",    // user RSP
    "    sysretq",
    "3:", // still on this thread's kernel stack; never returns to ring 3
    "    and rsp, -16",
    "    xor ebp, ebp",
    "    mov edi, 1", // Kill::NonCanonicalReturn
    "    call syscall_kill_dispatch",
    "    ud2",
    //
    ".global syscall_compat_entry",
    ".p2align 4",
    "syscall_compat_entry:",
    "    mov rsp, [rip + SYSCALL_KSTACK_TOP]",
    "    xor ebp, ebp",
    "    xor edi, edi", // Kill::CompatSyscall
    "    call syscall_kill_dispatch",
    "    ud2",
    //
    ".global enter_user_once_asm",
    ".p2align 4",
    "enter_user_once_asm:",
    "    mov r11, rdi",        // UserEntry*
    "    mov rax, [r11 + 0]",  // rip
    "    mov rbx, [r11 + 8]",  // rsp
    "    mov rdi, [r11 + 16]", // cap
    "    mov rsi, [r11 + 24]", // msg_info
    "    mov rdx, [r11 + 32]", // mr0
    "    mov r8,  [r11 + 40]", // mr1
    "    mov r9,  [r11 + 48]", // mr2
    "    mov r10, [r11 + 56]", // mr3
    "    push {user_data}",    // user SS
    "    push rbx",            // user RSP
    "    push 0x202",          // RFLAGS (IF set)
    "    push {user_code}",    // user CS
    "    push rax",            // user RIP
    // Clear every register that is not an input: the kernel trampoline left
    // kernel addresses in them (r12 holds the entry point, rbp a kernel stack
    // address), which would hand ring 3 the KASLR slide.
    "    xor eax, eax",
    "    xor ebx, ebx",
    "    xor ecx, ecx",
    "    xor ebp, ebp",
    "    xor r11d, r11d",
    "    xor r12d, r12d",
    "    xor r13d, r13d",
    "    xor r14d, r14d",
    "    xor r15d, r15d",
    "    iretq",
    user_data = const USER_DATA,
    user_code = const USER_CODE,
);
