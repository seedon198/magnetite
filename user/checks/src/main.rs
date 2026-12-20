#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The boot checks (#82, [ADR 0019](../../../docs/adr/0019-first-user-task.md)
//! decision 9; [ADR 0027](../../../docs/adr/0027-root-server.md)): the first
//! user program. It holds four slots (0 null, 1 its
//! CNode, 2 Untyped, 3 the console) and proves it is confined to them,
//! reporting each step through the console server over IPC.

use core::fmt::{self, Write};
use core::sync::atomic::{AtomicU64, Ordering};

use server::{Layout, Slots, Syscalls};
use sys::{kind_code, label, MessageInfo, ObjectKind, SysError, CONSOLE, UNTYPED};

/// The slot root retypes a Notification into.
const NOTE: u64 = 4;
/// The slot root retypes an Endpoint into.
const ENDPOINT: u64 = 7;
/// The slots of a child Untyped root splits off, and a frame from it.
const CHILD: u64 = 8;
const CHILD_FRAME: u64 = 9;
/// The slot of the AddressSpace root retypes, and the address the kernel
/// finds the frame copy in slot 16 mapped at.
const SPACE: u64 = 11;
const MAPPED: u64 = 0x4000_1000;
const PAGE: u64 = 4096;
/// The slot of a CNode root retypes.
const KID: u64 = 10;
/// The slot root copies its console capability into, then revokes.
const COPY: u64 = 6;

/// A line built on the stack, then written to the console.
struct Line {
    buf: [u8; 128],
    len: usize,
}

impl Write for Line {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        let n = s.len().min(self.buf.len() - self.len);
        self.buf[self.len..self.len + n].copy_from_slice(&s.as_bytes()[..n]);
        self.len += n;
        Ok(())
    }
}

fn say(args: fmt::Arguments) {
    let mut line = Line {
        buf: [0; 128],
        len: 0,
    };
    let _ = line.write_fmt(args);
    let _ = line.write_str("\n");
    let _ = sys::write(CONSOLE, &line.buf[..line.len]);
}

/// Log `what` with its outcome, and whether it matched `want`.
fn check<T: fmt::Debug>(what: &str, got: Result<T, SysError>, want: Result<(), SysError>) -> bool {
    let ok = got.as_ref().map(|_| ()).map_err(|e| *e) == want;
    match &got {
        Ok(_) => say(format_args!("checks: {what}: ok")),
        Err(e) => say(format_args!("checks: {what}: {e:?}")),
    }
    if !ok {
        say(format_args!("checks: {what}: expected {want:?}"));
    }
    ok
}

/// An address space of its own making (ADR 0023): tables installed level by
/// level, frames mapped once per capability, W^X, and the copy and mint
/// rules. The kernel inspects the result after root exits: `MAPPED` maps the
/// copy in slot 16, and `MAPPED - PAGE` and `MAPPED + PAGE` are unmapped.
/// Slots for the thread checks: the Thread, a Notification the child
/// signals, one it waits on, its stack frame, and tables for that stack.
const RUN: u64 = 20;
const TOLD: u64 = 22;
const WAITS: u64 = 23;
const STACK: u64 = 24;
const TABLES: u64 = 25;
/// Where the child's stack page goes in root's own address space.
const CHILD_STACK: u64 = 0x5000_0000;

/// What the child does when it starts: 0 signal and exit, 1 wait for good,
/// 2 signal and delete its own Thread, 3 answer a call after it expires.
static MODE: AtomicU64 = AtomicU64::new(0);

fn signal(n: u64, bits: u64) -> Result<[u64; 4], SysError> {
    sys::invoke(n, label::NOTIFICATION_SIGNAL, &[bits])
}

/// A thread root starts in its own address space and capability space.
extern "C" fn child() -> ! {
    match MODE.load(Ordering::Acquire) {
        1 => {
            let _ = sys::wait(WAITS);
            let _ = signal(TOLD, 0x100);
        }
        2 => {
            let _ = signal(TOLD, 2);
            let _ = sys::invoke(sys::CNODE, label::CNODE_DELETE, &[RUN]);
            let _ = signal(TOLD, 0x200);
        }
        3 => {
            // The readiness reply and the next receive are atomic. Once the
            // parent sees the reply it cannot time out in the sender queue.
            let request = sys::recv(ENDPOINT, sys::NO_SLOT)
                .and_then(|hello| sys::reply_recv(ENDPOINT, hello.info, [0; 4], sys::NO_SLOT));
            // The caller signals only after its deadline has passed.
            let _ = sys::wait(WAITS);
            let late = sys::reply(MessageInfo::new(0, 0, 0), [0; 4]);
            let ok =
                request.is_ok_and(|r| r.info.label() == 36) && late == Err(SysError::NoReplySlot);
            let _ = signal(TOLD, if ok { 4 } else { 0x400 });
        }
        _ => {
            let _ = signal(TOLD, 1);
        }
    }
    sys::exit()
}

/// The endpoint has no receiver. A timed call must leave its queue empty,
/// or refuse to wait on a machine without a timer (ADR 0036).
fn timeout_checks() -> bool {
    let info = MessageInfo::new(0, 0, 0);
    let mut ok = check(
        "bounded call with zero ticks",
        sys::call_timeout(ENDPOINT, info, [0; 4], 0),
        Err(SysError::TimedOut),
    );
    ok &= check(
        "bounded call on a Notification",
        sys::call_timeout(NOTE, info, [0; 4], 1),
        Err(SysError::InvalidCap),
    );
    ok &= check(
        "bounded call with a receive slot",
        sys::syscall(sys::number::CALL_TIMEOUT, ENDPOINT, info, [0; 4], NOTE, 1),
        Err(SysError::InvalidSyscall),
    );
    ok &= check(
        "bounded call with a capability",
        sys::call_timeout(ENDPOINT, MessageInfo::new(0, 0, 1), [0; 4], 0),
        Err(SysError::TooManyCaps),
    );
    let wait = sys::call_timeout(ENDPOINT, info, [0; 4], 2);
    // The boot harness checks the exact result against the machine.
    let expected = if wait == Err(SysError::Unsupported) {
        SysError::Unsupported
    } else {
        SysError::TimedOut
    };
    ok &= check("bounded call without a receiver", wait, Err(expected));
    if expected == SysError::Unsupported {
        return ok;
    }
    ok &= check(
        "bounded console call",
        sys::call_timeout(CONSOLE, info, [0; 4], 100),
        Ok(()),
    );

    // Reuse the endpoint after a queued timeout. The child must see
    // the handshake, then lose the next reply slot while waiting on WAITS.
    MODE.store(3, Ordering::Release);
    ok &= check(
        "start the slow server",
        sys::invoke(RUN, label::THREAD_RESUME, &[]),
        Ok(()),
    );
    let ready = sys::call_timeout(ENDPOINT, MessageInfo::new(35, 0, 0), [0; 4], 100);
    if !check("slow server ready", ready, Ok(())) || !ready.is_ok_and(|r| r.info.label() == 35) {
        let _ = sys::invoke(RUN, label::THREAD_SUSPEND, &[]);
        return false;
    }
    ok &= check(
        "bounded call waiting for a reply",
        sys::call_timeout(ENDPOINT, MessageInfo::new(36, 0, 0), [0; 4], 4),
        Err(SysError::TimedOut),
    );
    ok &= check("let it reply", signal(WAITS, 1), Ok(()));
    ok &= bits("late reply refused", TOLD, 4);
    settle();
    ok
}

/// Give the scheduler to everyone else for a while.
fn settle() {
    for _ in 0..50 {
        sys::yield_now();
    }
}

/// Wait on `n` and check the bits that come back.
fn bits(what: &str, n: u64, want: u64) -> bool {
    let got = match sys::wait(n) {
        Ok(b) if b == want => Ok(()),
        Ok(other) => {
            say(format_args!("checks: {what}: got {other:#x}"));
            Err(SysError::InvalidSyscall)
        }
        Err(e) => Err(e),
    };
    check(what, got, Ok(()))
}

/// Threads of root's own making (ADR 0023): configured into root's own
/// spaces with a stack page root maps, started, stopped while waiting,
/// destroyed while waiting, and destroying themselves.
fn thread_checks() -> bool {
    let mut ok = true;
    let retype = |k, at| sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[kind_code(k), 1, at]);
    let mut made = Ok(());
    for (k, at) in [
        (ObjectKind::Thread, RUN),
        (ObjectKind::Notification, TOLD),
        (ObjectKind::Notification, WAITS),
        (ObjectKind::Frame, STACK),
    ] {
        made = made.and(retype(k, at).map(|_| ()));
    }
    ok &= check(
        "retype a Thread, two Notifications and a stack frame",
        made,
        Ok(()),
    );
    // Tables for the stack page, one level at a time, until all are there.
    let mut at = TABLES;
    loop {
        let _ = retype(ObjectKind::PageTable, at);
        match sys::invoke(
            sys::SPACE,
            label::ADDRESS_SPACE_MAP_TABLE,
            &[at, CHILD_STACK],
        ) {
            Ok(_) => at += 1,
            Err(_) => {
                let _ = sys::invoke(sys::CNODE, label::CNODE_DELETE, &[at]);
                break;
            }
        }
    }
    let rw = u64::from((sys::Rights::READ | sys::Rights::WRITE).bits());
    let map = sys::invoke(
        sys::SPACE,
        label::ADDRESS_SPACE_MAP_FRAME,
        &[STACK, CHILD_STACK, rw],
    );
    ok &= check("map the stack into root's own space", map, Ok(()));
    let entry = child as *const () as u64;
    // As if called: the stack pointer is 8 below 16-byte alignment.
    let stack = CHILD_STACK + PAGE - 8;
    let thread = |l, args: &[u64]| sys::invoke(RUN, l, args);
    let resume = || thread(label::THREAD_RESUME, &[]);
    ok &= check(
        "resume an unconfigured Thread",
        resume(),
        Err(SysError::Unsupported),
    );
    let bad = thread(
        label::THREAD_CONFIGURE,
        &[sys::CNODE, sys::SPACE, 1 << 47, stack],
    );
    ok &= check(
        "configure a kernel-half entry",
        bad,
        Err(SysError::Unsupported),
    );
    let config = [sys::CNODE, sys::SPACE, entry, stack];
    ok &= check(
        "configure it in root's spaces",
        thread(label::THREAD_CONFIGURE, &config),
        Ok(()),
    );
    MODE.store(0, Ordering::Release);
    ok &= check("start it", resume(), Ok(()));
    ok &= bits("it signals 1", TOLD, 1);
    settle();
    ok &= timeout_checks();
    // Stopped while it waits: a signal then finds no waiter.
    MODE.store(1, Ordering::Release);
    ok &= check("start it again, to wait", resume(), Ok(()));
    settle();
    ok &= check("suspend it", thread(label::THREAD_SUSPEND, &[]), Ok(()));
    ok &= check("signal what it waited on", signal(WAITS, 1), Ok(()));
    ok &= bits("the bits stay pending", WAITS, 1);
    // Destroyed while it waits.
    ok &= check("start it again, to wait", resume(), Ok(()));
    settle();
    let del = sys::invoke(sys::CNODE, label::CNODE_DELETE, &[RUN]);
    ok &= check("delete the Thread while it waits", del, Ok(()));
    ok &= check("signal what it waited on", signal(WAITS, 1), Ok(()));
    ok &= bits("the bits stay pending", WAITS, 1);
    // A thread that deletes its own Thread never comes back.
    ok &= check(
        "retype another Thread",
        retype(ObjectKind::Thread, RUN),
        Ok(()),
    );
    let again = thread(label::THREAD_CONFIGURE, &config);
    ok &= check("configure it", again, Ok(()));
    MODE.store(2, Ordering::Release);
    ok &= check("start it, to delete itself", resume(), Ok(()));
    ok &= bits("it signals 2", TOLD, 2);
    settle();
    ok &= check("its Thread is gone", resume(), Err(SysError::InvalidCap));
    ok &= check("signal it saw nothing more", signal(TOLD, 0x1000), Ok(()));
    ok &= bits("nothing came after the delete", TOLD, 0x1000);
    ok
}

/// The child task's program: signal slot 1 with 5, then wait on slot 2 for
/// good. Hand-assembled, so it needs no loader: it is all the child is.
#[rustfmt::skip]
const CHILD_CODE: &[u8] = &[
    0xb8, 3, 0, 0, 0,                             // mov eax, CALL
    0xbf, 1, 0, 0, 0,                             // mov edi, 1
    0x48, 0xbe, 7, 0, 0, 0, 1, 0, 0, 0,           // mov rsi, signal, 1 word
    0xba, 5, 0, 0, 0,                             // mov edx, 5
    0x49, 0xc7, 0xc4, 0xff, 0xff, 0xff, 0xff,     // mov r12, NO_SLOT
    0x0f, 0x05,                                   // syscall
    0xb8, 2, 0, 0, 0,                             // mov eax, RECV
    0xbf, 2, 0, 0, 0,                             // mov edi, 2
    0x31, 0xf6,                                   // xor esi, esi
    0x0f, 0x05,                                   // syscall
    0xb8, 3, 0, 0, 0,                             // mov eax, CALL: never
    0xbf, 1, 0, 0, 0,                             // mov edi, 1
    0xba, 0, 1, 0, 0,                             // mov edx, 0x100
    0x0f, 0x05,                                   // syscall
    0xb8, 7, 0, 0, 0,                             // mov eax, EXIT
    0x0f, 0x05,                                   // syscall
    0xeb, 0xfe,                                   // jmp $
];

/// Slots for the child task: the Untyped it is built from, its CNode,
/// address space, three tables, code frame and a copy, stack frame and
/// Thread, and root's Notifications it signals and waits on.
const BUDGET: u64 = 32;
const K_CNODE: u64 = 33;
const K_SPACE: u64 = 34;
const K_TABLES: u64 = 35;
const K_CODE: u64 = 38;
const K_CODE_RX: u64 = 39;
const K_STACK: u64 = 40;
const K_THREAD: u64 = 41;
const K_TOLD: u64 = 42;
const K_WAITS: u64 = 43;
/// Where the child's code and stack go in its space, and where root writes
/// the code in its own (next to the thread checks' stack page).
const K_CODE_AT: u64 = 0x40_0000;
const K_STACK_AT: u64 = 0x40_1000;
const WRITE_AT: u64 = CHILD_STACK + PAGE;

/// A task of root's own making (ADR 0023 step 5): built from one child
/// Untyped with its own CNode, address space and Thread, it runs code root
/// wrote; revoking the Untyped stops it and takes all of it back.
fn task_checks() -> bool {
    let mut ok = true;
    let split = sys::invoke(UNTYPED, label::UNTYPED_SPLIT, &[48 * 1024, BUDGET]);
    ok &= check("split 48 KiB for a child task", split, Ok(()));
    let from = |ut: u64, k, at| sys::invoke(ut, label::UNTYPED_RETYPE, &[kind_code(k), 1, at]);
    let cnode = sys::invoke(
        BUDGET,
        label::UNTYPED_RETYPE,
        &[kind_code(ObjectKind::CNode), 1, K_CNODE, 4],
    );
    let mut made = cnode.map(|_| ());
    for (k, at) in [
        (ObjectKind::AddressSpace, K_SPACE),
        (ObjectKind::PageTable, K_TABLES),
        (ObjectKind::PageTable, K_TABLES + 1),
        (ObjectKind::PageTable, K_TABLES + 2),
        (ObjectKind::Frame, K_CODE),
        (ObjectKind::Frame, K_STACK),
        (ObjectKind::Thread, K_THREAD),
    ] {
        made = made.and(from(BUDGET, k, at).map(|_| ()));
    }
    ok &= check(
        "retype its CNode, space, tables, frames and Thread",
        made,
        Ok(()),
    );
    let notes = from(UNTYPED, ObjectKind::Notification, K_TOLD).and(from(
        UNTYPED,
        ObjectKind::Notification,
        K_WAITS,
    ));
    ok &= check(
        "retype root's Notifications for it",
        notes.map(|_| ()),
        Ok(()),
    );
    // Root writes the code through a mapping of its own, then gives the
    // child a copy of the frame capability, mapped read and execute.
    let (rw, rx, rws) = (
        u64::from((sys::Rights::READ | sys::Rights::WRITE).bits()),
        u64::from((sys::Rights::READ | sys::Rights::EXECUTE).bits()),
        u64::from(sys::Rights::ALL.bits()),
    );
    let mine = sys::invoke(
        sys::SPACE,
        label::ADDRESS_SPACE_MAP_FRAME,
        &[K_CODE, WRITE_AT, rw],
    );
    ok &= check("map the code frame into root's space", mine, Ok(()));
    sys::debug::write_bytes(WRITE_AT, CHILD_CODE);
    let _ = sys::invoke(K_CODE, label::FRAME_UNMAP, &[]);
    let copy = sys::invoke(sys::CNODE, label::CNODE_COPY, &[K_CODE, K_CODE_RX, rws]);
    ok &= check("copy the code frame capability", copy, Ok(()));
    let mut built = Ok(());
    for t in 0..3 {
        let table = [K_TABLES + t, K_CODE_AT];
        built = built.and(sys::invoke(K_SPACE, label::ADDRESS_SPACE_MAP_TABLE, &table).map(|_| ()));
    }
    let map = |f, at, r| sys::invoke(K_SPACE, label::ADDRESS_SPACE_MAP_FRAME, &[f, at, r]);
    built = built
        .and(map(K_CODE_RX, K_CODE_AT, rx).map(|_| ()))
        .and(map(K_STACK, K_STACK_AT, rw).map(|_| ()));
    ok &= check("build its address space", built, Ok(()));
    // Its CNode: slot 1 signals root, slot 2 is what it waits on.
    let send = u64::from(sys::Rights::SEND.bits());
    let recv = u64::from(sys::Rights::RECV.bits());
    let caps = sys::invoke(K_CNODE, label::CNODE_COPY, &[K_TOLD, 1, send]).and(sys::invoke(
        K_CNODE,
        label::CNODE_COPY,
        &[K_WAITS, 2, recv],
    ));
    ok &= check(
        "give it two Notification capabilities",
        caps.map(|_| ()),
        Ok(()),
    );
    let config = [K_CNODE, K_SPACE, K_CODE_AT, K_STACK_AT + PAGE];
    let started = sys::invoke(K_THREAD, label::THREAD_CONFIGURE, &config).and(sys::invoke(
        K_THREAD,
        label::THREAD_RESUME,
        &[],
    ));
    ok &= check("configure and start it", started.map(|_| ()), Ok(()));
    ok &= bits("the child task signals 5", K_TOLD, 5);
    settle();
    // Revoking its Untyped stops it and takes every object back.
    ok &= check(
        "revoke its Untyped",
        sys::revoke(sys::CNODE, BUDGET),
        Ok(()),
    );
    let gone = sys::invoke(K_THREAD, label::THREAD_RESUME, &[]);
    ok &= check("its Thread is gone", gone, Err(SysError::InvalidCap));
    ok &= check("signal what it waited on", signal(K_WAITS, 1), Ok(()));
    ok &= bits("no one took it", K_WAITS, 1);
    ok &= check("signal root", signal(K_TOLD, 0x1000), Ok(()));
    ok &= bits("the child never woke", K_TOLD, 0x1000);
    let again = from(BUDGET, ObjectKind::Thread, K_THREAD);
    ok &= check("retype a Thread from its Untyped again", again, Ok(()));
    ok
}

/// The programs loaded here (ADR 0024), embedded by `build.rs`.
const HELLO: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/hello.elf"));
const EDU: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/edu.elf"));
const DEVMGR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/devmgr.elf"));
const SERIAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/serial.elf"));
const SERIAL_FAULT: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/serial-fault.elf"));

/// Slots for it: its Untyped, CNode, space, Thread and the Notification it
/// signals; its frames and tables take the slots from `H_FREE` on.
const H_BUDGET: u64 = 44;
const H_CNODE: u64 = 45;
const H_SPACE: u64 = 46;
const H_THREAD: u64 = 47;
const H_DONE: u64 = 48;
/// The endpoint it serves on.
const H_SERVE: u64 = 49;
/// Use the upper half of the CNode for frames and tables. The range below
/// the hardware slots had only 11 free slots, all used by the device manager.
const H_FREE: u64 = 64;
/// Where a frame is filled before the program gets it.
const FILL_AT: u64 = CHILD_STACK + 2 * PAGE;

/// The program as a server: it doubles what it is sent, until its endpoint
/// is taken away, and then says so.
fn server_checks() -> bool {
    let mut ok = true;
    for word in [21, 100] {
        let info = MessageInfo::new(0, 1, 0);
        let got = sys::call(H_SERVE, info, [word, 0, 0, 0], sys::NO_SLOT);
        let doubled = got.and_then(|r| match r.mr[0] == 2 * word {
            true => Ok(()),
            false => Err(SysError::InvalidSyscall),
        });
        ok &= check("call the server", doubled, Ok(()));
    }
    // Revoking takes its capability; deleting the last one destroys it.
    ok &= check(
        "revoke the endpoint",
        sys::revoke(sys::CNODE, H_SERVE),
        Ok(()),
    );
    let del = sys::invoke(sys::CNODE, label::CNODE_DELETE, &[H_SERVE]);
    ok &= check("delete it", del, Ok(()));
    ok &= bits("the server's loop ended with Revoked", H_DONE, 0x100);
    ok
}

/// Split the program Untyped.
fn program_budget() -> bool {
    let split = sys::invoke(UNTYPED, label::UNTYPED_SPLIT, &[80 * 1024, H_BUDGET]);
    check("split 80 KiB for a program", split, Ok(()))
}

const PROGRAM: Layout = Layout {
    untyped: H_BUDGET,
    cnode: H_CNODE,
    space: H_SPACE,
    thread: H_THREAD,
    slots: server::CNODE_SLOTS,
};

/// Build the program in `image` from the program Untyped and start it.
fn start(image: &[u8], caps: &[(u64, u64, sys::Rights)]) -> bool {
    let mut slots = Slots::new(H_FREE, sys::ROOT_SLOTS);
    let kernel = &mut Syscalls;
    let started = server::start(
        kernel,
        &mut slots,
        PROGRAM,
        sys::SPACE,
        FILL_AT,
        image,
        caps,
    );
    let started = started.map_err(|e| {
        say(format_args!("checks: start: {e:?}"));
        SysError::InvalidSyscall
    });
    check("start the program", started, Ok(()))
}

/// Take back everything the program was built from.
fn stop_program() -> bool {
    check(
        "revoke the program's Untyped",
        sys::revoke(sys::CNODE, H_BUDGET),
        Ok(()),
    )
}

/// A real program, loaded and started by root from its own memory
/// (ADR 0024), then taken back.
fn program_checks() -> bool {
    let mut ok = program_budget();
    let from = |k, at| sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[kind_code(k), 1, at]);
    let made = from(ObjectKind::Notification, H_DONE).and(from(ObjectKind::Endpoint, H_SERVE));
    ok &= check("make its Notification and Endpoint", made, Ok(()));
    let started = start(
        HELLO,
        &[
            (H_DONE, 1, sys::Rights::SEND),
            (H_SERVE, 2, sys::Rights::RECV),
            (CONSOLE, CONSOLE, sys::Rights::SEND),
        ],
    );
    ok &= started;
    if started {
        ok &= bits("it found its data and bss", H_DONE, 6);
        settle();
        ok &= server_checks();
    }
    ok & stop_program()
}

/// The device manager (ADR 0025): given the configuration space, its own
/// space and CNode, and nothing else that reaches hardware. It lists the
/// devices, then answers which is which until its endpoint is taken.
fn devmgr_checks() -> bool {
    let endpoint = [kind_code(ObjectKind::Endpoint), 1, H_SERVE];
    let made = sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &endpoint);
    let mut ok = check("an endpoint for the device manager", made, Ok(()));
    let started = start(
        DEVMGR,
        &[
            (H_DONE, 1, sys::Rights::SEND),
            (H_SERVE, 2, sys::Rights::RECV),
            (CONSOLE, CONSOLE, sys::Rights::SEND),
            (sys::DEVICES, 4, sys::Rights::MAP),
            (H_SPACE, 5, sys::Rights::MAP),
            (H_CNODE, 6, sys::Rights::WRITE),
        ],
    );
    ok &= started;
    if started {
        // QEMU's q35 has at least its host bridge, ISA bridge and SATA.
        let found = sys::wait(H_DONE).and_then(|n| match n {
            3..=pci::MAX_FUNCTIONS => Ok(n),
            _ => Err(SysError::InvalidSyscall),
        });
        ok &= check("the device manager found the devices", found, Ok(()));
        if let Ok(count) = found {
            ok &= ask_for_devices(count);
        }
        settle();
    }
    ok & stop_program()
}

/// Query the device manager by number, then take its endpoint.
fn ask_for_devices(count: u64) -> bool {
    let ask = |i| {
        let info = MessageInfo::new(0, 1, 0);
        sys::call(H_SERVE, info, [i, 0, 0, 0], sys::NO_SLOT).map(|r| r.mr)
    };
    let first = ask(0).and_then(|words| match pci::Function::from_words(words) {
        Some(f) if f.vendor == 0x8086 => Ok(()),
        _ => Err(SysError::InvalidSyscall),
    });
    let mut ok = check("its first device is Intel's", first, Ok(()));
    let last = ask(count - 1)
        .and_then(|words| pci::Function::from_words(words).ok_or(SysError::InvalidSyscall));
    ok &= check("it serves the last device", last, Ok(()));
    let none = ask(count).and_then(|words| match words {
        [0, 0, 0, 0] => Ok(()),
        _ => Err(SysError::InvalidSyscall),
    });
    ok &= check("it reports the end of the list", none, Ok(()));
    let taken = sys::revoke(sys::CNODE, H_SERVE)
        .and_then(|()| sys::invoke(sys::CNODE, label::CNODE_DELETE, &[H_SERVE]).map(|_| ()));
    ok &= check("take its endpoint", taken, Ok(()));
    ok &= bits("its loop ended with Revoked", H_DONE, 0x100);
    ok
}

/// The serial driver (ADR 0038). The first image faults after taking the
/// probe. The replacement must reuse the revoked budget and send once.
fn serial_checks() -> bool {
    let driver = server::serial::Driver {
        layout: PROGRAM,
        requests: H_SERVE,
        fill_at: FILL_AT,
        stopped: Some(H_DONE),
    };
    let mut slots = Slots::new(H_FREE, sys::ROOT_SLOTS);
    let available = driver
        .start(&mut Syscalls, &mut slots, SERIAL_FAULT, SERIAL)
        .and_then(|s| {
            if s.restarted {
                Ok(s.available)
            } else {
                Err(SysError::InvalidSyscall)
            }
        });
    if !check(
        "restart the serial driver after PeerExited",
        available,
        Ok(()),
    ) {
        return false;
    }
    if available == Ok(false) {
        say(format_args!("checks: no COM2; the serial driver left"));
        return true;
    }
    if !check(
        "send a line through the replacement",
        driver.write(&mut Syscalls, b"serial: checks line\n"),
        Ok(()),
    ) {
        return false;
    }
    let taken = sys::revoke(sys::CNODE, H_SERVE)
        .and_then(|()| sys::invoke(sys::CNODE, label::CNODE_DELETE, &[H_SERVE]).map(|_| ()));
    if !check("take its endpoint", taken, Ok(())) {
        return false;
    }
    let ok = bits("its loop ended with Revoked", H_DONE, 0x100);
    settle();
    ok & stop_program()
}

/// A free slot for a copy of the port capability.
const PORT_COPY: u64 = 50;

/// The port capability's limits (ADR 0026).
fn port_checks() -> bool {
    let read = |slot, offset| sys::invoke(slot, label::IO_PORT_READ, &[offset]);
    let mut ok = check(
        "read past the port range",
        read(sys::COM2, 8),
        Err(SysError::Unsupported),
    );
    let only_read = u64::from(sys::Rights::READ.bits());
    let args = [sys::COM2, PORT_COPY, only_read];
    let copy = sys::invoke(sys::CNODE, label::CNODE_COPY, &args);
    ok &= check("copy the ports to read only", copy, Ok(()));
    let write = sys::invoke(PORT_COPY, label::IO_PORT_WRITE, &[7, 0]);
    ok &= check(
        "write through the copy",
        write,
        Err(SysError::InsufficientRights),
    );
    ok &= check("read through it", read(PORT_COPY, 5), Ok(()));
    let gone = sys::revoke(sys::CNODE, sys::COM2);
    ok &= check("revoke the ports", gone, Ok(()));
    let after = read(PORT_COPY, 5);
    ok &= check(
        "read through the revoked copy",
        after,
        Err(SysError::InvalidCap),
    );
    ok
}

/// Slots for claiming a device: its memory, the PciDevice, a copy of it, and
/// a page of its registers.
const PCI_BUDGET: u64 = 55;
const PCI: u64 = 56;
const PCI_COPY: u64 = 57;
const PCI_REGISTERS: u64 = 58;
const PCI_CONFIG: u64 = 59;
const PCI_AT: u64 = FILL_AT + PAGE;

/// The function number of QEMU's `edu` device on bus 0, if it is there.
fn find_edu() -> Option<u64> {
    for device in 0..32u64 {
        let args = [device << 15, PCI_CONFIG];
        sys::invoke(sys::DEVICES, label::DEVICE_REGION_FRAME, &args).ok()?;
        let read = u64::from(sys::Rights::READ.bits());
        let args = [PCI_CONFIG, PCI_AT, read];
        sys::invoke(sys::SPACE, label::ADDRESS_SPACE_MAP_FRAME, &args).ok()?;
        let ids = sys::read_device(PCI_AT);
        sys::invoke(sys::CNODE, label::CNODE_DELETE, &[PCI_CONFIG]).ok()?;
        if ids == 0x11e8_1234 {
            return Some(device * 8);
        }
    }
    None
}

/// Frames the device transfers between, and the copies it maps.
const SOURCE: u64 = 50;
const SINK: u64 = 51;
const SOURCE_DMA: u64 = 52;
const SINK_DMA: u64 = 53;
/// Where the checks see those frames, and where the device does.
const SOURCE_AT: u64 = PCI_AT + PAGE;
const SINK_AT: u64 = PCI_AT + 2 * PAGE;
const SOURCE_IOVA: u64 = 0x1000;
const SINK_IOVA: u64 = 0x2000;
/// `edu`'s own buffer, as its transfer registers name it.
const EDU_BUFFER: u64 = 0x4_0000;
const ORIGINAL: u64 = 0x1122_3344_5566_7788;
const CHANGED: u64 = 0x99aa_bbcc_ddee_ff00;

/// Have `edu` copy 8 bytes and wait until it says it is done.
fn transfer(from: u64, to: u64, to_memory: bool) -> Result<(), SysError> {
    sys::write_device(PCI_AT + 0x80, from as u32);
    sys::write_device(PCI_AT + 0x88, to as u32);
    sys::write_device(PCI_AT + 0x90, 8);
    sys::write_device(PCI_AT + 0x98, if to_memory { 3 } else { 1 });
    (0..50_000_000)
        .any(|_| sys::read_device(PCI_AT + 0x98) & 1 == 0)
        .then_some(())
        .ok_or(SysError::Again)
}

/// DMA (ADR 0030): the claimed, switched-on device, with its registers mapped,
/// reaches exactly the frames mapped for it, as they are mapped.
fn dma_checks() -> bool {
    let mut ok = true;
    let rights = |r: sys::Rights| u64::from(r.bits());
    let read = sys::Rights::READ;
    let both = sys::Rights::READ | sys::Rights::WRITE;
    for (frame, copy, at, value) in [
        (SOURCE, SOURCE_DMA, SOURCE_AT, ORIGINAL),
        (SINK, SINK_DMA, SINK_AT, 0),
    ] {
        let args = [kind_code(ObjectKind::Frame), 1, frame];
        let made = sys::invoke(PCI_BUDGET, label::UNTYPED_RETYPE, &args);
        ok &= check("a frame for the device", made, Ok(()));
        let args = [frame, copy, rights(both | sys::Rights::MAP)];
        let copied = sys::invoke(sys::CNODE, label::CNODE_COPY, &args);
        ok &= check("a copy to give it", copied, Ok(()));
        let args = [frame, at, rights(both)];
        let mapped = sys::invoke(sys::SPACE, label::ADDRESS_SPACE_MAP_FRAME, &args);
        ok &= check("see the frame", mapped, Ok(()));
        sys::debug::write_bytes(at, &value.to_le_bytes());
    }
    let give =
        |frame, iova, r| sys::invoke(PCI, label::PCI_DEVICE_MAP_DMA, &[frame, iova, rights(r)]);
    for (frame, iova, r, want, what) in [
        (
            SOURCE,
            0,
            read,
            SysError::AlreadyMapped,
            "give a mapped capability",
        ),
        (
            SOURCE_DMA,
            1,
            read,
            SysError::Unsupported,
            "an unaligned address",
        ),
        (
            SOURCE_DMA,
            1 << 21,
            read,
            SysError::Unsupported,
            "past the window",
        ),
        (
            SOURCE_DMA,
            0,
            read | sys::Rights::EXECUTE,
            SysError::CapNotPermitted,
            "give it for executing",
        ),
        (
            PCI_REGISTERS,
            0,
            read,
            SysError::WrongObject,
            "give device registers",
        ),
    ] {
        ok &= check(what, give(frame, iova, r), Err(want));
    }
    ok &= check(
        "give the source to read",
        give(SOURCE_DMA, SOURCE_IOVA, read),
        Ok(()),
    );
    ok &= check(
        "two frames at one address",
        give(SINK_DMA, SOURCE_IOVA, both),
        Err(SysError::AlreadyMapped),
    );
    ok &= check(
        "give the sink to write",
        give(SINK_DMA, SINK_IOVA, both),
        Ok(()),
    );
    if !ok {
        return false;
    }
    let holds = |at, value| {
        (sys::debug::read_u64(at) == value)
            .then_some(())
            .ok_or(SysError::InvalidSyscall)
    };
    let mut run = |what, from, to, to_memory| {
        ok &= check(what, transfer(from, to, to_memory), Ok(()));
    };
    run("read the source", SOURCE_IOVA, EDU_BUFFER, false);
    run("write it to the sink", EDU_BUFFER, SINK_IOVA, true);
    let mut ok2 = check("the sink received it", holds(SINK_AT, ORIGINAL), Ok(()));
    // Writing where it may only read.
    sys::debug::write_bytes(SINK_AT, &CHANGED.to_le_bytes());
    run("read the sink", SINK_IOVA, EDU_BUFFER, false);
    run("write to the source", EDU_BUFFER, SOURCE_IOVA, true);
    ok2 &= check(
        "the source is unchanged",
        holds(SOURCE_AT, ORIGINAL),
        Ok(()),
    );
    // Writing where nothing is mapped, then where something was.
    run("write to nothing", EDU_BUFFER, 0x5000, true);
    // Revoke takes the copy the device was given, and its mapping with it.
    let gone = sys::revoke(sys::CNODE, SINK);
    ok2 &= check("revoke what was given from the sink", gone, Ok(()));
    run("read the source again", SOURCE_IOVA, EDU_BUFFER, false);
    run("write to the old address", EDU_BUFFER, SINK_IOVA, true);
    ok2 &= check("the sink is unchanged", holds(SINK_AT, CHANGED), Ok(()));
    let unmapped = sys::invoke(SOURCE_DMA, label::FRAME_UNMAP, &[]);
    ok2 &= check("unmap the source from the device", unmapped, Ok(()));
    ok2 &= check("give it again", give(SOURCE_DMA, SOURCE_IOVA, read), Ok(()));
    ok && ok2
}

/// Give the driver only a private interrupt, a reporting Notification, a
/// handshake endpoint and one mapped register page. No DMA is mapped yet.
fn interrupt_checks() -> Result<(), SysError> {
    const GRANT: u64 = 54;
    const START: u64 = 60;
    const IRQ: u64 = 3;
    const REGISTERS: u64 = 0x5f_f000;
    const BAR: u64 = PCI_CONFIG; // vacant since find_edu
    let args = [kind_code(ObjectKind::Endpoint), 1, START];
    sys::invoke(H_BUDGET, label::UNTYPED_RETYPE, &args)?;
    if !start(
        EDU,
        &[
            (H_DONE, 1, sys::Rights::SEND),
            (START, 2, sys::Rights::RECV),
        ],
    ) {
        return Err(SysError::InvalidSyscall);
    }
    let rw = sys::Rights::READ | sys::Rights::WRITE;
    let args = [
        PCI_REGISTERS,
        BAR,
        u64::from((rw | sys::Rights::MAP).bits()),
    ];
    sys::invoke(sys::CNODE, label::CNODE_COPY, &args)?;
    sys::invoke(
        H_SPACE,
        label::ADDRESS_SPACE_MAP_FRAME,
        &[BAR, REGISTERS, u64::from(rw.bits())],
    )?;

    let grant = |device, cnode, dst| {
        let args = [device, H_THREAD, cnode, dst];
        sys::invoke(sys::DEVICE_CONTROL, label::DEVICE_GRANT_INTERRUPT, &args)
    };
    if grant(PCI_COPY, H_CNODE, IRQ) != Err(SysError::InsufficientRights)
        || grant(PCI, sys::CNODE, IRQ) != Err(SysError::Unsupported)
    {
        return Err(SysError::InvalidSyscall);
    }
    // Revoke this branch of the claim without losing the parent's registers.
    let args = [PCI, GRANT, u64::from(sys::Rights::WRITE.bits())];
    sys::invoke(sys::CNODE, label::CNODE_COPY, &args)?;
    grant(GRANT, H_CNODE, IRQ)?;
    // An Interrupt and a DeviceFrame separate this copy from the others
    // in the derivation list. Deleting it must leave the claim and IRQ live.
    sys::invoke(sys::CNODE, label::CNODE_DELETE, &[PCI_COPY])?;
    if grant(PCI, H_CNODE, IRQ + 1) != Err(SysError::Unsupported) {
        return Err(SysError::InvalidSyscall);
    }
    // The driver must be unable to send its interrupt back to our empty slot.
    let reply = sys::call(START, MessageInfo::new(0, 0, 0), [0; 4], SOURCE)?;
    if reply.info.caps() != 0 {
        return Err(SysError::InvalidSyscall);
    }
    for cause in [1, 2] {
        settle();
        sys::write_device(PCI_AT + 0x60, cause);
        if sys::wait(H_DONE)? != u64::from(cause) {
            return Err(SysError::InvalidSyscall);
        }
    }
    say(format_args!(
        "checks: edu driver acknowledged and rearmed two interrupts"
    ));
    settle();
    sys::revoke(sys::CNODE, GRANT)?;
    if sys::wait(H_DONE)? != 4 {
        return Err(SysError::InvalidSyscall);
    }
    sys::invoke(sys::CNODE, label::CNODE_DELETE, &[GRANT])?;
    sys::invoke(sys::CNODE, label::CNODE_DELETE, &[BAR])?;
    Ok(())
}

/// Claiming a device and reaching its registers (ADR 0030), on QEMU's `edu`.
fn claim_checks() -> bool {
    let Some(edu) = find_edu() else {
        say(format_args!("checks: no test device to claim"));
        return true;
    };
    let split = sys::invoke(UNTYPED, label::UNTYPED_SPLIT, &[64 * 1024, PCI_BUDGET]);
    let mut ok = check("memory for claiming", split, Ok(()));
    let claim = |function, at| {
        let args = [PCI_BUDGET, function, at];
        sys::invoke(sys::DEVICE_CONTROL, label::DEVICE_CLAIM, &args)
    };
    match claim(edu, PCI) {
        // Devices are not confined here; the kernel says so.
        Err(SysError::Unsupported) => {
            say(format_args!("checks: the test device was not given out"));
            return ok;
        }
        got => ok &= check("claim the test device", got, Ok(())),
    }
    for (function, what) in [
        (edu, "claim it again"),
        (0, "claim the host bridge"),
        (256, "claim a function on bus 1"),
    ] {
        ok &= check(what, claim(function, PCI_COPY), Err(SysError::Unsupported));
    }
    let frame = |bar, offset, at| sys::invoke(PCI, label::PCI_DEVICE_FRAME, &[bar, offset, at]);
    for (bar, offset, what) in [
        (0, 1, "an unaligned register page"),
        (0, 1 << 20, "a page past the registers"),
        (1, 0, "a register it does not have"),
        (6, 0, "a register no function has"),
    ] {
        let got = frame(bar, offset, PCI_REGISTERS);
        ok &= check(what, got, Err(SysError::Unsupported));
    }
    ok &= check(
        "its first register page",
        frame(0, 0, PCI_REGISTERS),
        Ok(()),
    );
    let rights = |r: sys::Rights| u64::from(r.bits());
    let both = rights(sys::Rights::READ | sys::Rights::WRITE);
    let args = [PCI_REGISTERS, PCI_AT, both];
    let map = sys::invoke(sys::SPACE, label::ADDRESS_SPACE_MAP_FRAME, &args);
    ok &= check("map the registers", map, Ok(()));
    let map_only = [PCI, PCI_COPY, rights(sys::Rights::MAP)];
    let copy = sys::invoke(sys::CNODE, label::CNODE_COPY, &map_only);
    ok &= check("copy the device without WRITE", copy, Ok(()));
    let denied = sys::invoke(PCI_COPY, label::PCI_DEVICE_SET, &[1]);
    ok &= check(
        "switch it on through the copy",
        denied,
        Err(SysError::InsufficientRights),
    );
    let on = sys::invoke(PCI, label::PCI_DEVICE_SET, &[1]);
    ok &= check("switch it on", on, Ok(()));
    if ok {
        // Its identification, then a register that returns the complement.
        let id = sys::read_device(PCI_AT);
        sys::write_device(PCI_AT + 4, 0x1234_5678);
        let live = sys::read_device(PCI_AT + 4);
        let answers = match (id & 0xff, live) {
            (0xed, 0xedcb_a987) => Ok(()),
            _ => Err(SysError::InvalidSyscall),
        };
        ok &= check("drive its registers", answers, Ok(()));
    }
    if ok {
        ok &= check(
            "revoked the edu driver's interrupt while waiting",
            interrupt_checks(),
            Ok(()),
        );
        ok &= stop_program();
        if !ok {
            return false;
        }
    }
    ok &= dma_checks();
    // Deleting the device while a register page of it lives: the page stays
    // with its holder, so nobody else gets the device.
    let gone = sys::invoke(sys::CNODE, label::CNODE_DELETE, &[PCI]);
    ok &= check("delete the device", gone, Ok(()));
    ok &= check(
        "claim it while its registers are held",
        claim(edu, PCI),
        Err(SysError::Unsupported),
    );
    let gone = sys::invoke(sys::CNODE, label::CNODE_DELETE, &[PCI_REGISTERS]);
    ok &= check("delete the register page", gone, Ok(()));
    ok &= check("claim it once they are gone", claim(edu, PCI), Ok(()));
    ok &= check("its registers again", frame(0, 0, PCI_REGISTERS), Ok(()));
    let revoked = sys::revoke(sys::CNODE, PCI_BUDGET);
    ok &= check("revoke the memory it was claimed with", revoked, Ok(()));
    let after = sys::invoke(PCI_REGISTERS, label::FRAME_UNMAP, &[]);
    ok &= check(
        "the register page is gone",
        after,
        Err(SysError::InvalidCap),
    );
    ok
}

/// Device frame slots and the mapping one page beyond the fill window.
const DEV: u64 = 50;
const DEV_COPY: u64 = 51;
const DEV_KEPT: u64 = 52;
const DEV_AT: u64 = FILL_AT + PAGE;

/// Device pages (ADR 0025): one at a time out of the region, only readable,
/// and taken back by revoking the region.
fn device_checks() -> bool {
    let mut ok = true;
    let frame = |offset, at| sys::invoke(sys::DEVICES, label::DEVICE_REGION_FRAME, &[offset, at]);
    ok &= check("a device frame for the first page", frame(0, DEV), Ok(()));
    ok &= check(
        "into that slot again",
        frame(0, DEV),
        Err(SysError::CapOccupied),
    );
    for (offset, what) in [
        (1, "an unaligned page"),
        (1 << 40, "a page past the region"),
    ] {
        ok &= check(what, frame(offset, DEV_COPY), Err(SysError::Unsupported));
    }
    let rights = |r: sys::Rights| u64::from(r.bits());
    let map = |f, r| {
        sys::invoke(
            sys::SPACE,
            label::ADDRESS_SPACE_MAP_FRAME,
            &[f, DEV_AT, rights(r)],
        )
    };
    let read = sys::Rights::READ;
    for (extra, what) in [
        (sys::Rights::WRITE, "map it writable"),
        (sys::Rights::EXECUTE, "map it executable"),
    ] {
        ok &= check(what, map(DEV, read | extra), Err(SysError::CapNotPermitted));
    }
    let mint = sys::invoke(
        sys::CNODE,
        label::CNODE_MINT,
        &[DEV, DEV_COPY, rights(read), 7],
    );
    ok &= check("mint it", mint, Err(SysError::CapNotPermitted));
    ok &= check("map it for reading", map(DEV, read), Ok(()));
    if ok {
        let vendor = sys::read_device(DEV_AT) & 0xffff;
        let intel = match vendor {
            0x8086 => Ok(()),
            _ => Err(SysError::InvalidSyscall),
        };
        ok &= check("the host bridge is Intel's", intel, Ok(()));
    }
    let copy = |r| sys::invoke(sys::CNODE, label::CNODE_COPY, &[DEV, DEV_COPY, rights(r)]);
    let wide = copy(read | sys::Rights::WRITE);
    ok &= check(
        "widen a copy to write",
        wide,
        Err(SysError::CapNotPermitted),
    );
    ok &= check(
        "copy the device frame",
        copy(read | sys::Rights::MAP),
        Ok(()),
    );
    ok &= check(
        "revoke the region",
        sys::revoke(sys::CNODE, sys::DEVICES),
        Ok(()),
    );
    let gone = sys::invoke(DEV, label::FRAME_UNMAP, &[]);
    ok &= check("the frame is gone", gone, Err(SysError::InvalidCap));
    // The address is free again, so the revoke unmapped it. Left mapped for
    // the kernel to look at.
    ok &= check("another frame", frame(0, DEV_KEPT), Ok(()));
    ok &= check("map it where the first was", map(DEV_KEPT, read), Ok(()));
    ok
}

fn address_space_checks() -> bool {
    let mut ok = true;
    let kind = |k| kind_code(k);
    let retype = |k, at| sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[kind(k), 1, at]);
    ok &= check(
        "retype an AddressSpace into slot 11",
        retype(ObjectKind::AddressSpace, SPACE),
        Ok(()),
    );
    let mut made = Ok(());
    for at in [12, 13, 14, 17] {
        made = made.and(retype(ObjectKind::PageTable, at).map(|_| ()));
    }
    ok &= check("retype four PageTables", made, Ok(()));
    ok &= check(
        "retype a Frame into slot 15",
        retype(ObjectKind::Frame, 15),
        Ok(()),
    );
    ok &= check(
        "retype a Frame into slot 18",
        retype(ObjectKind::Frame, 18),
        Ok(()),
    );
    let (r, rw, rx) = (
        u64::from(sys::Rights::READ.bits()),
        u64::from((sys::Rights::READ | sys::Rights::WRITE).bits()),
        u64::from((sys::Rights::READ | sys::Rights::EXECUTE).bits()),
    );
    let base = MAPPED - PAGE;
    let map = |f: u64, v: u64, rights: u64| {
        sys::invoke(SPACE, label::ADDRESS_SPACE_MAP_FRAME, &[f, v, rights])
    };
    let table = |t: u64| sys::invoke(SPACE, label::ADDRESS_SPACE_MAP_TABLE, &[t, base]);
    ok &= check(
        "map a frame with no tables",
        map(15, base, rw),
        Err(SysError::MissingTable),
    );
    let mut installed = Ok(());
    for t in [12, 13, 14] {
        installed = installed.and(table(t).map(|_| ()));
    }
    ok &= check(
        "install a PDPT, a page directory and a page table",
        installed,
        Ok(()),
    );
    ok &= check(
        "install a fourth table there",
        table(17),
        Err(SysError::AlreadyMapped),
    );
    ok &= check("map the frame in slot 15", map(15, base, rw), Ok(()));
    ok &= check(
        "map that capability again",
        map(15, MAPPED, rw),
        Err(SysError::AlreadyMapped),
    );
    let copy = |src: u64, dst: u64| {
        sys::invoke(
            sys::CNODE,
            label::CNODE_COPY,
            &[src, dst, u64::from(sys::Rights::ALL.bits())],
        )
    };
    ok &= check(
        "copy the frame capability into slot 16",
        copy(15, 16),
        Ok(()),
    );
    ok &= check(
        "map the copy at the same address",
        map(16, base, r),
        Err(SysError::AlreadyMapped),
    );
    ok &= check(
        "map the copy, read and execute",
        map(16, MAPPED, rx),
        Ok(()),
    );
    let wx = u64::from((sys::Rights::READ | sys::Rights::WRITE | sys::Rights::EXECUTE).bits());
    ok &= check(
        "map a frame writable and executable",
        map(18, MAPPED + PAGE, wx),
        Err(SysError::CapNotPermitted),
    );
    ok &= check(
        "map a frame unreadable",
        map(18, MAPPED + PAGE, u64::from(sys::Rights::WRITE.bits())),
        Err(SysError::CapNotPermitted),
    );
    ok &= check(
        "map the frame in slot 18",
        map(18, MAPPED + PAGE, r),
        Ok(()),
    );
    ok &= check("unmap it", sys::invoke(18, label::FRAME_UNMAP, &[]), Ok(()));
    ok &= check(
        "unmap it again",
        sys::invoke(18, label::FRAME_UNMAP, &[]),
        Ok(()),
    );
    ok &= check(
        "copy a PageTable capability",
        copy(12, 19),
        Err(SysError::CapNotPermitted),
    );
    let mint = sys::invoke(sys::CNODE, label::CNODE_MINT, &[15, 19, r, 7]);
    ok &= check(
        "mint a frame capability",
        mint,
        Err(SysError::CapNotPermitted),
    );
    let del = sys::invoke(sys::CNODE, label::CNODE_DELETE, &[15]);
    ok &= check("delete the frame capability in slot 15", del, Ok(()));
    ok
}

fn main() -> ! {
    say(format_args!(
        "checks: hello from ring 3; slots 0 null, 1 CNode, 2 Untyped 512 KiB, 3 console, 5 its address space, 62 COM2, 63 PCI configuration"
    ));
    let mut ok = true;

    // A refused retype has no effect: sixteen 4 KiB frames into its occupied
    // CNode slot would use up all 64 KiB if a refusal still took the memory.
    let frame = kind_code(ObjectKind::Frame);
    let mut refused = true;
    for _ in 0..16 {
        let r = sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[frame, 1, sys::CNODE]);
        refused &= r == Err(SysError::CapOccupied);
    }
    let r: Result<(), SysError> = if refused {
        Err(SysError::CapOccupied)
    } else {
        Ok(())
    };
    ok &= check(
        "retype 16 frames into occupied slot 1",
        r,
        Err(SysError::CapOccupied),
    );

    // A kernel object it may create and use: a Notification from its Untyped.
    let note = kind_code(ObjectKind::Notification);
    let retype = sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[note, 1, NOTE]);
    ok &= check("retype a Notification into slot 4", retype, Ok(()));
    // Waiting with bits pending returns them at once, and takes them all.
    let signal = sys::invoke(NOTE, label::NOTIFICATION_SIGNAL, &[0b11]);
    ok &= check("signal it", signal, Ok(()));
    let bits = sys::wait(NOTE);
    let got = match bits {
        Ok(0b11) => Ok(()),
        Ok(other) => {
            say(format_args!("checks: wait gave {other:#b}"));
            Err(SysError::InvalidSyscall)
        }
        Err(e) => Err(e),
    };
    ok &= check("wait on it: bits 0b11", got, Ok(()));
    // Left pending for the kernel to find after root exits.
    let signal = sys::invoke(NOTE, label::NOTIFICATION_SIGNAL, &[0b101]);
    ok &= check("signal it again", signal, Ok(()));
    // An Endpoint too; the kernel grants it to a server once root exits,
    // and reaping root must take it back (#105).
    let endpoint = kind_code(ObjectKind::Endpoint);
    let retype = sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[endpoint, 1, ENDPOINT]);
    ok &= check("retype an Endpoint into slot 7", retype, Ok(()));
    // A child Untyped is a bounded budget (#162): 8 KiB split off holds one
    // page-aligned frame after its control block, and no more. Revoking the
    // child takes the frame back and frees its whole region again.
    let split = sys::invoke(UNTYPED, label::UNTYPED_SPLIT, &[0x2000, CHILD]);
    ok &= check("split an 8 KiB Untyped into slot 8", split, Ok(()));
    let first = sys::invoke(CHILD, label::UNTYPED_RETYPE, &[frame, 1, CHILD_FRAME]);
    ok &= check("retype a frame from it into slot 9", first, Ok(()));
    let more = sys::invoke(CHILD, label::UNTYPED_RETYPE, &[frame, 1, CHILD_FRAME + 1]);
    ok &= check(
        "retype a second frame from it",
        more,
        Err(SysError::OutOfMemory),
    );
    ok &= check("revoke slot 8", sys::revoke(sys::CNODE, CHILD), Ok(()));
    let again = sys::invoke(CHILD, label::UNTYPED_RETYPE, &[frame, 1, CHILD_FRAME]);
    ok &= check("retype a frame into slot 9 again", again, Ok(()));
    ok &= address_space_checks();
    ok &= thread_checks();
    ok &= task_checks();
    ok &= program_checks();
    ok &= devmgr_checks();
    ok &= serial_checks();
    ok &= port_checks();
    ok &= claim_checks();
    ok &= device_checks();

    // More arguments than the ABI carries are refused, not truncated (#135).
    let five = sys::invoke(NOTE, label::NOTIFICATION_SIGNAL, &[0b10, 0, 0, 0, 0]);
    ok &= check(
        "invoke with five arguments",
        five,
        Err(SysError::InvalidSyscall),
    );

    // Slots it does not hold: the null slot, an empty one, one past its CNode.
    for (slot, what) in [
        (0, "invoke slot 0"),
        (30, "invoke empty slot 30"),
        (128, "invoke slot 128"),
    ] {
        let r = sys::invoke(slot, label::NOTIFICATION_SIGNAL, &[1]);
        ok &= check(what, r, Err(SysError::InvalidCap));
    }

    // Its console capability has no GRANT: it cannot pass capabilities on.
    let with_cap = MessageInfo::new(0, 0, 1);
    let grant = sys::send(CONSOLE, with_cap, [0; 4], NOTE);
    ok &= check(
        "send a capability to the console",
        grant,
        Err(SysError::NoGrant),
    );

    // Revoke takes back what was derived (ADR 0020): a copy of the console
    // capability goes, and the capability it was copied from stays.
    let send = u64::from(sys::Rights::SEND.bits());
    let copy = sys::invoke(sys::CNODE, label::CNODE_COPY, &[CONSOLE, COPY, send]);
    ok &= check("copy the console capability into slot 6", copy, Ok(()));
    ok &= check("revoke slot 3", sys::revoke(sys::CNODE, CONSOLE), Ok(()));
    let plain = MessageInfo::new(0, 0, 0);
    let gone = sys::send(COPY, plain, [0; 4], sys::NULL);
    ok &= check(
        "send through the revoked copy",
        gone,
        Err(SysError::InvalidCap),
    );
    let empty = sys::revoke(sys::CNODE, COPY);
    ok &= check("revoke empty slot 6", empty, Err(SysError::CapEmpty));

    // A CNode of its own making (ADR 0023): copies into it land there, not
    // in root's space, and destroying it with a capability inside is fine.
    let cnode = kind_code(ObjectKind::CNode);
    let odd = sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[cnode, 1, KID, 12]);
    ok &= check("retype a 12-slot CNode", odd, Err(SysError::Unsupported));
    let kid = sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[cnode, 1, KID, 16]);
    ok &= check("retype a 16-slot CNode into slot 10", kid, Ok(()));
    let into = [CONSOLE, 6, send];
    ok &= check(
        "copy the console capability into its slot 6",
        sys::invoke(KID, label::CNODE_COPY, &into),
        Ok(()),
    );
    let mine = sys::invoke(6, label::NOTIFICATION_SIGNAL, &[1]);
    ok &= check(
        "root's own slot 6 stays empty",
        mine,
        Err(SysError::InvalidCap),
    );
    let twice = sys::invoke(KID, label::CNODE_COPY, &into);
    ok &= check(
        "copy into its slot 6 again",
        twice,
        Err(SysError::CapOccupied),
    );
    let del = sys::invoke(KID, label::CNODE_DELETE, &[6]);
    ok &= check("delete its slot 6", del, Ok(()));
    let del = sys::invoke(KID, label::CNODE_DELETE, &[6]);
    ok &= check("delete its slot 6 again", del, Err(SysError::CapEmpty));
    let refill = sys::invoke(KID, label::CNODE_COPY, &into);
    ok &= check("copy into its slot 6 once more", refill, Ok(()));
    let gone = sys::invoke(sys::CNODE, label::CNODE_DELETE, &[KID]);
    ok &= check("delete the CNode, a capability still inside", gone, Ok(()));

    // Malformed console messages are clamped and repaired, never fatal: a
    // label of 200 (32 bytes are taken) and a byte that is not UTF-8.
    let mut words = [0u64; 4];
    for (i, b) in b"checks: label 200 clamp to 32 b\n".iter().enumerate() {
        words[i / 8] |= u64::from(*b) << (8 * (i % 8));
    }
    let long = sys::call(CONSOLE, MessageInfo::new(200, 4, 0), words, sys::NO_SLOT);
    ok &= check("console message with label 200", long, Ok(()));
    let bad = sys::write(CONSOLE, b"checks: invalid byte \xff replaced\n");
    ok &= check("console message with an invalid byte", bad, Ok(()));

    if ok {
        say(format_args!("checks: confinement checks passed"));
    }
    sys::exit()
}

sys::entry!(main);
