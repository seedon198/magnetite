#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The root server ([ADR 0027](../../../docs/adr/0027-root-server.md)): starts
//! the device manager and the serial, disk and network drivers, each from its
//! own Untyped and with only what it needs, reports that they are running, and
//! stays. It is the one client of the disk
//! ([ADR 0031](../../../docs/adr/0031-virtio-blk-server.md)) and of the card
//! ([ADR 0032](../../../docs/adr/0032-virtio-net-server.md)).

use core::fmt::{self, Write};

use server::{start, Layout, Slots, Syscalls};
use sys::{kind_code, label, MessageInfo, ObjectKind, Rights, SysError, CONSOLE, UNTYPED};
use virtio::{net, protocol};

const DEVMGR: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/devmgr.elf"));
const SERIAL: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/serial.elf"));
const DISK: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/disk.elf"));
const NET: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/net.elf"));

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

/// A virtio driver: its server and the slots for what only it is given.
#[derive(Clone, Copy)]
struct Virtio {
    name: &'static str,
    /// Its PCI device ID; the vendor is virtio's.
    device_id: u16,
    server: Server,
    /// Its own memory, its device, that function's configuration page, and
    /// the page it shares with its client.
    memory: u64,
    device: u64,
    config: u64,
    shared: u64,
    /// Where the shared page is mapped here, next to `FILL_AT`.
    shared_at: u64,
}

/// A virtio driver's slots, ten from `first`.
const fn virtio_at(name: &'static str, device_id: u16, first: u64, shared_at: u64) -> Virtio {
    Virtio {
        name,
        device_id,
        server: server_at(first, driver::CNODE_SLOTS),
        memory: first + 6,
        device: first + 7,
        config: first + 8,
        shared: first + 9,
        shared_at,
    }
}

const DISK_DRIVER: Virtio = virtio_at("disk", 0x1042, 18, 0x5f_e000);
const NET_DRIVER: Virtio = virtio_at("net", 0x1041, 28, 0x5f_d000);
const VIRTIO_VENDOR: u16 = 0x1af4;
/// A Notification nobody signals, to wait on for good.
const FOREVER: u64 = 38;
/// The servers' frames and page tables: all above the hardware slots.
const FREE: u64 = 64;
/// What starts the first sector of the disk the boot tests attach. Only such a
/// disk is written to.
const TEST_DISK: &[u8; 16] = b"MAGNETITE-DISK-0";
/// What is written to its second sector.
const WRITTEN: &[u8; 16] = b"written-by-root\n";
/// The hardware address of the card the boot tests attach. Only such a card
/// is sent on.
const TEST_CARD: [u8; 6] = [0x52, 0x54, 0x00, 0x4d, 0x41, 0x47];
/// The address the boot checks ask from, and the one they ask for: the
/// gateway of QEMU's user network.
const OUR_IP: [u8; 4] = [10, 0, 2, 77];
const GATEWAY_IP: [u8; 4] = [10, 0, 2, 2];
/// Times the card is asked for the answer.
const PATIENCE: u32 = 10_000;
/// Where a frame is filled before a server gets it: under the same page table
/// as this image.
const FILL_AT: u64 = 0x5f_f000;
/// The device manager uses 17 pages including its image, stacks, tables
/// and kernel objects. Leave three pages for growth, as in the boot checks.
const DEVMGR_BUDGET: u64 = 80 * 1024;
/// The serial driver's memory.
const SERIAL_BUDGET: u64 = 64 * 1024;
/// A virtio driver's, which also pays for its claim and its own memory.
const VIRTIO_BUDGET: u64 = 128 * 1024;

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
    prepare(DEVICE_MANAGER, DEVMGR_BUDGET)?;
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
    // An empty or failed scan signals UNAVAILABLE and exits. Calling its
    // endpoint then would leave us waiting for a server that is gone.
    if !(1..=pci::MAX_FUNCTIONS).contains(&found) {
        say(format_args!("root: PCI inventory unavailable"));
        return Err(SysError::InvalidSyscall);
    }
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
    prepare(SERIAL_DRIVER, SERIAL_BUDGET)?;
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

/// The first virtio device with `device_id` on bus 0, as the device manager
/// knows it: its function number there.
fn find(device_id: u16) -> Result<Option<u64>, SysError> {
    // Only bus 0 can be claimed. Even a full bus has 32 devices with
    // eight functions each. Bound the calls even for a bad server reply.
    for i in 0..32 * 8 {
        let info = MessageInfo::new(0, 1, 0);
        let mr = [i, 0, 0, 0];
        let reply = sys::call(DEVICE_MANAGER.requests, info, mr, sys::NO_SLOT)?;
        if reply.mr == [0; 4] {
            break;
        }
        let f = pci::Function::from_words(reply.mr).ok_or(SysError::InvalidSyscall)?;
        // Later buses cannot be claimed, and the list is in bus order.
        if f.bus != 0 {
            break;
        }
        if f.vendor == VIRTIO_VENDOR && f.device_id == device_id {
            return Ok(Some(u64::from(f.device) << 3 | u64::from(f.function)));
        }
    }
    Ok(None)
}

/// Claim `which`'s device, if there is one that may be claimed, and start its
/// driver. Returns whether the driver drives it.
fn start_virtio(slots: &mut Slots, which: Virtio, image: &[u8]) -> Result<bool, SysError> {
    let name = which.name;
    let Some(function) = find(which.device_id)? else {
        say(format_args!("root: no {name}; no {name} driver"));
        return Ok(false);
    };
    let layout = which.server.layout;
    prepare(which.server, VIRTIO_BUDGET)?;
    // Claimed from the driver's memory: revoking that takes the device back.
    let claim = [layout.untyped, function, which.device];
    match sys::invoke(sys::DEVICE_CONTROL, label::DEVICE_CLAIM, &claim) {
        Ok(_) => {}
        Err(SysError::Unsupported) => {
            say(format_args!(
                "root: the {name} cannot be claimed; no {name} driver"
            ));
            return Ok(false);
        }
        Err(e) => return Err(e),
    }
    let split = [32 * 1024, which.memory];
    sys::invoke(layout.untyped, label::UNTYPED_SPLIT, &split)?;
    let page = [function << 12, which.config];
    sys::invoke(sys::DEVICES, label::DEVICE_REGION_FRAME, &page)?;
    retype(ObjectKind::Frame, which.shared)?;
    let rw = Rights::READ | Rights::WRITE;
    let map = [which.shared, which.shared_at, u64::from(rw.bits())];
    sys::invoke(sys::SPACE, label::ADDRESS_SPACE_MAP_FRAME, &map)?;
    let own = [
        (which.device, driver::DEVICE, Rights::MAP | Rights::WRITE),
        (which.config, driver::CONFIG, Rights::READ | Rights::MAP),
        (layout.space, driver::SPACE, Rights::MAP),
        (layout.cnode, driver::CNODE, Rights::WRITE),
        (which.memory, driver::MEMORY, Rights::RETYPE),
        (which.shared, driver::SHARED, rw | Rights::MAP),
    ];
    let state = launch(which.server, slots, image, &own)?;
    // The driver holds its own copies now.
    for slot in [which.device, which.config] {
        sys::invoke(sys::CNODE, label::CNODE_DELETE, &[slot])?;
    }
    if state != 1 {
        say(format_args!("root: the {name} driver refused the {name}"));
    }
    Ok(state == 1)
}

fn disk_driver(slots: &mut Slots) -> Result<(), SysError> {
    if start_virtio(slots, DISK_DRIVER, DISK)? {
        use_disk()?;
    }
    Ok(())
}

fn net_driver(slots: &mut Slots) -> Result<(), SysError> {
    if start_virtio(slots, NET_DRIVER, NET)? {
        use_card()?;
    }
    Ok(())
}

/// Ask a driver; returns the outcome and the value.
fn ask(which: Virtio, request: u32, arg: u64) -> Result<(u64, u64), SysError> {
    let info = MessageInfo::new(request, 1, 0);
    let mr = [arg, 0, 0, 0];
    let reply = sys::call(which.server.requests, info, mr, sys::NO_SLOT)?;
    Ok((reply.mr[0], reply.mr[1]))
}

/// The start of the page shared with `which`.
fn read_shared<const N: usize>(which: Virtio) -> [u8; N] {
    let mut bytes = [0; N];
    for (i, chunk) in (0u64..).zip(bytes.chunks_mut(4)) {
        let word = sys::read_device(which.shared_at + 4 * i).to_le_bytes();
        chunk.copy_from_slice(&word[..chunk.len()]);
    }
    bytes
}

fn write_shared(which: Virtio, bytes: &[u8]) {
    for (i, chunk) in (0u64..).zip(bytes.chunks(4)) {
        let mut word = [0; 4];
        word[..chunk.len()].copy_from_slice(chunk);
        sys::write_device(which.shared_at + 4 * i, u32::from_le_bytes(word));
    }
}

/// Read the card's address and, if it is the test card, ask the gateway for
/// its address and wait for the answer.
fn use_card() -> Result<(), SysError> {
    let (outcome, word) = ask(NET_DRIVER, net::protocol::ADDRESS, 0)?;
    if outcome != net::protocol::DONE {
        return Err(SysError::InvalidSyscall);
    }
    let mut mac = [0; 6];
    mac.copy_from_slice(&word.to_le_bytes()[..6]);
    say(format_args!("root: the card's address is {mac:02x?}"));
    if mac != TEST_CARD {
        return Ok(());
    }
    let query = arp::Query {
        local_mac: mac,
        local_ip: OUR_IP,
        target_ip: GATEWAY_IP,
    };
    write_shared(NET_DRIVER, &query.request());
    if ask(NET_DRIVER, net::protocol::SEND, arp::FRAME_LEN as u64)?.0 != net::protocol::DONE {
        return Err(SysError::InvalidSyscall);
    }
    for _ in 0..PATIENCE {
        match ask(NET_DRIVER, net::protocol::RECEIVE, 0)? {
            (net::protocol::DONE, len) => {
                // Only snapshot the fixed header. A shorter frame leaves
                // stale data in the rest of the page, and padding is irrelevant.
                let len = u32::try_from(len).map_err(|_| SysError::InvalidSyscall)?;
                if !net::FRAME.contains(&len) {
                    return Err(SysError::InvalidSyscall);
                }
                if len < arp::FRAME_LEN as u32 {
                    continue;
                }
                let frame = read_shared::<{ arp::FRAME_LEN }>(NET_DRIVER);
                if let Some(gateway) = query.reply(&frame) {
                    say(format_args!("root: gateway MAC {gateway:02x?}"));
                    say(format_args!("root: the network answered"));
                    return Ok(());
                }
            }
            (net::protocol::NOTHING, _) => sys::yield_now(),
            _ => break,
        }
    }
    Err(SysError::InvalidSyscall)
}

/// Read the disk and, if it is the test disk, write to it and read that back.
fn use_disk() -> Result<(), SysError> {
    let done = |got: (u64, u64)| match got.0 {
        protocol::DONE => Ok(got.1),
        _ => Err(SysError::InvalidSyscall),
    };
    let capacity = done(ask(DISK_DRIVER, protocol::CAPACITY, 0)?)?;
    done(ask(DISK_DRIVER, protocol::READ, 0)?)?;
    say(format_args!(
        "root: the disk has {capacity} sectors and reads"
    ));
    if read_shared::<16>(DISK_DRIVER) != *TEST_DISK {
        return Ok(());
    }
    write_shared(DISK_DRIVER, WRITTEN);
    done(ask(DISK_DRIVER, protocol::WRITE, 1)?)?;
    write_shared(DISK_DRIVER, &[0; 16]);
    done(ask(DISK_DRIVER, protocol::READ, 1)?)?;
    let past = ask(DISK_DRIVER, protocol::READ, capacity)?.0;
    if read_shared::<16>(DISK_DRIVER) != *WRITTEN || past != protocol::OUT_OF_RANGE {
        return Err(SysError::InvalidSyscall);
    }
    say(format_args!("root: the disk reads and writes"));
    Ok(())
}

fn start_servers() -> Result<(), SysError> {
    let mut slots = Slots::new(FREE, sys::ROOT_SLOTS);
    device_manager(&mut slots)?;
    serial_driver(&mut slots)?;
    disk_driver(&mut slots)?;
    net_driver(&mut slots)?;
    retype(ObjectKind::Notification, FOREVER)
}

fn main() -> ! {
    match start_servers() {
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
