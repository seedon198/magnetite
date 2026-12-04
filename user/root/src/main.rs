#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The root server ([ADR 0027](../../../docs/adr/0027-root-server.md)): starts
//! the device manager and the serial driver, each from its own Untyped and
//! with only what it needs, reports that they are running, and stays.

use core::fmt::{self, Write};

use server::{start, Layout, Slots, Syscalls};
use sys::{kind_code, label, MessageInfo, ObjectKind, Rights, SysError, CONSOLE, UNTYPED};

const DEVMGR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/devmgr.elf"));
const SERIAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/serial.elf"));

/// What one server is built from and spoken to through.
#[derive(Clone, Copy)]
struct Server {
    layout: Layout,
    /// The Notification it reports on, and the endpoint it serves.
    ready: u64,
    requests: u64,
}

/// A server's slots, six from `first`.
const fn server_at(first: u64) -> Server {
    Server {
        layout: Layout {
            untyped: first,
            cnode: first + 1,
            space: first + 2,
            thread: first + 3,
        },
        ready: first + 4,
        requests: first + 5,
    }
}

const DEVICE_MANAGER: Server = server_at(10);
const SERIAL_DRIVER: Server = server_at(16);
/// A Notification nobody signals, to wait on for good.
const FOREVER: u64 = 22;
/// The servers' frames and page tables, up to the hardware slots.
const FREE: u64 = 23;
/// Where a frame is filled before a server gets it: under the same page table
/// as this image.
const FILL_AT: u64 = 0x5f_f000;
/// Each server's memory.
const BUDGET: u64 = 64 * 1024;

fn say(args: fmt::Arguments) {
    let mut line = Line {
        buf: [0; 128],
        len: 0,
    };
    let _ = line.write_fmt(args);
    let _ = line.write_str("\n");
    let _ = sys::write(CONSOLE, &line.buf[..line.len]);
}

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

fn retype(kind: ObjectKind, at: u64) -> Result<(), SysError> {
    sys::invoke(UNTYPED, label::UNTYPED_RETYPE, &[kind_code(kind), 1, at]).map(|_| ())
}

/// Build and start `server` from `image`, with `caps` besides what every
/// server gets: slot 1 to report on, slot 2 to serve and the console.
fn launch(
    server: Server,
    slots: &mut Slots,
    image: &[u8],
    caps: &[(u64, u64, Rights)],
) -> Result<u64, SysError> {
    let split = [BUDGET, server.layout.untyped];
    sys::invoke(UNTYPED, label::UNTYPED_SPLIT, &split)?;
    retype(ObjectKind::Notification, server.ready)?;
    retype(ObjectKind::Endpoint, server.requests)?;
    let mut given = [(0, 0, Rights::READ); 8];
    let common = [
        (server.ready, 1, Rights::SEND),
        (server.requests, 2, Rights::RECV),
        (CONSOLE, CONSOLE, Rights::SEND),
    ];
    let n = common.len() + caps.len();
    given[..common.len()].copy_from_slice(&common);
    given[common.len()..n].copy_from_slice(caps);
    start(
        &mut Syscalls,
        slots,
        server.layout,
        sys::SPACE,
        FILL_AT,
        image,
        &given[..n],
    )
    .map_err(|e| {
        say(format_args!("root: start: {e:?}"));
        SysError::InvalidSyscall
    })?;
    // Its first signal says how it came up.
    sys::wait(server.ready)
}

fn device_manager(slots: &mut Slots) -> Result<(), SysError> {
    let layout = DEVICE_MANAGER.layout;
    let found = launch(
        DEVICE_MANAGER,
        slots,
        DEVMGR,
        &[
            (sys::DEVICES, 4, Rights::MAP),
            (layout.space, 5, Rights::MAP),
            (layout.cnode, 6, Rights::WRITE),
        ],
    )?;
    // Ask it for the first function, to see that it answers.
    let info = MessageInfo::new(0, 1, 0);
    let reply = sys::call(DEVICE_MANAGER.requests, info, [0; 4], sys::NO_SLOT)?;
    let first = pci::Function::from_words(reply.mr).ok_or(SysError::InvalidSyscall)?;
    say(format_args!(
        "root: the device manager serves {found} devices, first {:04x}:{:04x}",
        first.vendor, first.device_id
    ));
    Ok(())
}

fn serial_driver(slots: &mut Slots) -> Result<(), SysError> {
    let ports = [(sys::COM2, 4, Rights::READ | Rights::WRITE)];
    // 1 when it is ready, 2 if the machine has no COM2.
    match launch(SERIAL_DRIVER, slots, SERIAL, &ports)? {
        1 => {}
        2 => {
            say(format_args!("root: no COM2; no serial driver"));
            return Ok(());
        }
        _ => return Err(SysError::InvalidSyscall),
    }
    let line = b"serial: hello from user space\n";
    let mut mr = [0u64; 4];
    for (i, b) in line.iter().enumerate() {
        mr[i / 8] |= u64::from(*b) << (8 * (i % 8));
    }
    let info = MessageInfo::new(line.len() as u32, 4, 0);
    let reply = sys::call(SERIAL_DRIVER.requests, info, mr, sys::NO_SLOT)?;
    if reply.mr[0] != line.len() as u64 {
        return Err(SysError::InvalidSyscall);
    }
    say(format_args!("root: the serial driver sends"));
    Ok(())
}

fn main() -> ! {
    let mut slots = Slots::new(FREE, sys::DEVICE_CONTROL);
    let devices = device_manager(&mut slots);
    let serial = serial_driver(&mut slots);
    match devices
        .and(serial)
        .and(retype(ObjectKind::Notification, FOREVER))
    {
        Ok(()) => say(format_args!("root: servers running")),
        Err(e) => {
            say(format_args!("root: could not start the servers: {e:?}"));
            sys::exit()
        }
    }
    loop {
        let _ = sys::wait(FOREVER);
    }
}

sys::entry!(main);
