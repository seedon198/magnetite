#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The disk driver
//! ([ADR 0031](../../../docs/adr/0031-virtio-blk-server.md)): a server for one
//! virtio block device. It signals 1 once the device is up (2 if it will not
//! drive it), then moves one sector per request between the disk and the start
//! of the page it shares with its client. When its endpoint is taken away it
//! signals 0x100 and exits.

use driver::{Failed, Window, DONE, OWN_DMA, PAGE, REQUESTS, SHARED};
use server::{serve, Port, Reply};
use sys::{label, SysError, MSG_REGISTERS};
use virtio::{protocol, Blk, Error};

/// Where the device finds the shared page: after the driver's own.
const SHARED_DMA: u64 = OWN_DMA + PAGE;

fn start() -> Result<(Window, Blk), Failed> {
    let (layout, mut bus) = driver::open()?;
    driver::own_pages(1)?;
    // The device moves sectors straight to and from the shared page.
    driver::give(SHARED, SHARED_DMA)?;
    let blk = Blk::start(&mut bus, &layout, OWN_DMA, SHARED_DMA)?;
    Ok((bus, blk))
}

fn main() -> ! {
    let signal = |bits| sys::invoke(DONE, label::NOTIFICATION_SIGNAL, &[bits]);
    let (mut bus, mut blk) = match start() {
        Ok(up) => up,
        Err(e) => {
            driver::report("disk", e);
            let _ = signal(2);
            sys::exit()
        }
    };
    let _ = signal(1);
    let why = serve(&mut Port(REQUESTS), |request| {
        let sector = request.mr[0];
        let done = match request.info.label() {
            protocol::CAPACITY => Ok(()),
            protocol::READ => blk.read(&mut bus, sector),
            protocol::WRITE => blk.write(&mut bus, sector),
            _ => Err(Error::Device),
        };
        let outcome = match done {
            Ok(()) => protocol::DONE,
            Err(Error::Range) => protocol::OUT_OF_RANGE,
            Err(_) => protocol::FAILED,
        };
        let mut reply = [0; MSG_REGISTERS];
        reply[0] = outcome;
        reply[1] = blk.capacity();
        Reply::words(reply)
    });
    // The device may not be left able to reach memory.
    driver::close();
    if why == SysError::Revoked {
        let _ = signal(0x100);
    }
    sys::exit()
}

sys::entry!(main);
