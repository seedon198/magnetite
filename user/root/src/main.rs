#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The root server ([ADR 0027](../../../docs/adr/0027-root-server.md)): starts
//! the device manager, the serial driver and the disk driver, each from its
//! own Untyped and with only what it needs, reports that they are running, and
//! stays. It is the disk's one client
//! ([ADR 0031](../../../docs/adr/0031-virtio-blk-server.md)).

use core::fmt::{self, Write};

use server::{start, Layout, Slots, Syscalls};
use sys::{kind_code, label, MessageInfo, ObjectKind, Rights, SysError, CONSOLE, UNTYPED};
use virtio::protocol;

const DEVMGR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/devmgr.elf"));
const SERIAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/serial.elf"));
const DISK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/disk.elf"));

/// What one server is built from and spoken to through.
#[derive(Clone, Copy)]
struct Server {
    layout: Layout,
    /// The Notification it reports on, and the endpoint it serves.
    ready: u64,
    requests: u64,
}

/// A server's slots, six from `first`, and the size of its CNode.
const fn server_at(first: u64, slots: u64) -> Server {
    Server {
        layout: Layout {
            untyped: first,
            cnode: first + 1,
            space: first + 2,
            thread: first + 3,
            slots,
        },
        ready: first + 4,
        requests: first + 5,
    }
}

const DEVICE_MANAGER: Server = server_at(6, server::CNODE_SLOTS);
const SERIAL_DRIVER: Server = server_at(12, server::CNODE_SLOTS);
const DISK_DRIVER: Server = server_at(18, 32);
/// The disk driver's own memory, its device, that function's configuration
/// page, and the page it shares with its client.
const DISK_MEMORY: u64 = 24;
const DISK_DEVICE: u64 = 25;
const DISK_CONFIG: u64 = 26;
const SHARED: u64 = 27;
/// A Notification nobody signals, to wait on for good.
const FOREVER: u64 = 28;
/// The servers' frames and page tables, up to the hardware slots.
const FREE: u64 = 29;
/// Where the shared page is mapped here, next to `FILL_AT`.
const SHARED_AT: u64 = 0x5f_e000;
/// What starts the first sector of the disk the boot tests attach. Only such a
/// disk is written to.
const TEST_DISK: &[u8; 16] = b"MAGNETITE-DISK-0";
/// What is written to its second sector.
const WRITTEN: &[u8; 16] = b"written-by-root\n";
/// Where a frame is filled before a server gets it: under the same page table
/// as this image.
const FILL_AT: u64 = 0x5f_f000;
/// Each server's memory.
const BUDGET: u64 = 64 * 1024;
/// The disk driver's, which also pays for its claim and its own memory.
const DISK_BUDGET: u64 = 128 * 1024;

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

/// A server's memory and what it reports and serves on.
fn prepare(server: Server, budget: u64) -> Result<(), SysError> {
    let split = [budget, server.layout.untyped];
    sys::invoke(UNTYPED, label::UNTYPED_SPLIT, &split)?;
    retype(ObjectKind::Notification, server.ready)?;
    retype(ObjectKind::Endpoint, server.requests)
}

/// Build and start the prepared `server` from `image`, with `caps` besides
/// what every server gets: slot 1 to report on, slot 2 to serve and the
/// console.
fn launch(
    server: Server,
    slots: &mut Slots,
    image: &[u8],
    caps: &[(u64, u64, Rights)],
) -> Result<u64, SysError> {
    let mut given = [(0, 0, Rights::READ); 10];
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
    prepare(DEVICE_MANAGER, BUDGET)?;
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
    prepare(SERIAL_DRIVER, BUDGET)?;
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

/// The first virtio block device on bus 0, as the device manager knows it:
/// its function number there.
fn find_disk() -> Result<Option<u64>, SysError> {
    for i in 0.. {
        let info = MessageInfo::new(0, 1, 0);
        let mr = [i, 0, 0, 0];
        let reply = sys::call(DEVICE_MANAGER.requests, info, mr, sys::NO_SLOT)?;
        let Some(f) = pci::Function::from_words(reply.mr) else {
            break;
        };
        if f.bus == 0 && f.vendor == 0x1af4 && f.device_id == 0x1042 {
            return Ok(Some(u64::from(f.device) << 3 | u64::from(f.function)));
        }
    }
    Ok(None)
}

fn disk_driver(slots: &mut Slots) -> Result<(), SysError> {
    let Some(function) = find_disk()? else {
        say(format_args!("root: no disk; no disk driver"));
        return Ok(());
    };
    let layout = DISK_DRIVER.layout;
    prepare(DISK_DRIVER, DISK_BUDGET)?;
    // Claimed from the driver's memory: revoking that takes the disk back.
    let claim = [layout.untyped, function, DISK_DEVICE];
    match sys::invoke(sys::DEVICE_CONTROL, label::DEVICE_CLAIM, &claim) {
        Ok(_) => {}
        Err(SysError::Unsupported) => {
            say(format_args!(
                "root: the disk cannot be claimed; no disk driver"
            ));
            return Ok(());
        }
        Err(e) => return Err(e),
    }
    let split = [16 * 1024, DISK_MEMORY];
    sys::invoke(layout.untyped, label::UNTYPED_SPLIT, &split)?;
    let page = [function << 12, DISK_CONFIG];
    sys::invoke(sys::DEVICES, label::DEVICE_REGION_FRAME, &page)?;
    retype(ObjectKind::Frame, SHARED)?;
    let rw = Rights::READ | Rights::WRITE;
    let map = [SHARED, SHARED_AT, u64::from(rw.bits())];
    sys::invoke(sys::SPACE, label::ADDRESS_SPACE_MAP_FRAME, &map)?;
    let own = [
        (DISK_DEVICE, 4, Rights::MAP | Rights::WRITE),
        (DISK_CONFIG, 5, Rights::READ | Rights::MAP),
        (layout.space, 6, Rights::MAP),
        (layout.cnode, 7, Rights::WRITE),
        (DISK_MEMORY, 8, Rights::RETYPE),
        (SHARED, 9, rw | Rights::MAP),
    ];
    let state = launch(DISK_DRIVER, slots, DISK, &own)?;
    // The driver holds its own copies now.
    for slot in [DISK_DEVICE, DISK_CONFIG] {
        sys::invoke(sys::CNODE, label::CNODE_DELETE, &[slot])?;
    }
    match state {
        1 => use_disk(),
        _ => {
            say(format_args!("root: the disk driver refused the disk"));
            Ok(())
        }
    }
}

/// Ask the disk driver; returns the outcome and the capacity.
fn ask(request: u32, sector: u64) -> Result<(u64, u64), SysError> {
    let info = MessageInfo::new(request, 1, 0);
    let mr = [sector, 0, 0, 0];
    let reply = sys::call(DISK_DRIVER.requests, info, mr, sys::NO_SLOT)?;
    Ok((reply.mr[0], reply.mr[1]))
}

fn shared_starts_with(want: &[u8; 16]) -> bool {
    let word = |i: u64| sys::read_device(SHARED_AT + 4 * i).to_le_bytes();
    (0..4u8).all(|i| word(u64::from(i)) == want[usize::from(i) * 4..][..4])
}

fn fill_shared(bytes: &[u8; 16]) {
    for (i, word) in (0u64..).zip(bytes.as_chunks::<4>().0) {
        sys::write_device(SHARED_AT + 4 * i, u32::from_le_bytes(*word));
    }
}

/// Read the disk and, if it is the test disk, write to it and read that back.
fn use_disk() -> Result<(), SysError> {
    let done = |got: (u64, u64)| match got.0 {
        protocol::DONE => Ok(got.1),
        _ => Err(SysError::InvalidSyscall),
    };
    let capacity = done(ask(protocol::CAPACITY, 0)?)?;
    done(ask(protocol::READ, 0)?)?;
    say(format_args!(
        "root: the disk has {capacity} sectors and reads"
    ));
    if !shared_starts_with(TEST_DISK) {
        return Ok(());
    }
    fill_shared(WRITTEN);
    done(ask(protocol::WRITE, 1)?)?;
    fill_shared(&[0; 16]);
    done(ask(protocol::READ, 1)?)?;
    let past = ask(protocol::READ, capacity)?.0;
    if !shared_starts_with(WRITTEN) || past != protocol::OUT_OF_RANGE {
        return Err(SysError::InvalidSyscall);
    }
    say(format_args!("root: the disk reads and writes"));
    Ok(())
}

fn main() -> ! {
    let mut slots = Slots::new(FREE, sys::DEVICE_CONTROL);
    let devices = device_manager(&mut slots);
    let serial = serial_driver(&mut slots);
    let disk = disk_driver(&mut slots);
    match devices
        .and(serial)
        .and(disk)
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
