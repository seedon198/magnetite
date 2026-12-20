#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The device manager
//! ([ADR 0025](../../../docs/adr/0025-pci-configuration-access.md)): lists
//! the PCI functions, reading configuration space one page at a time, signals
//! how many it found, then serves them: a request's first word is a function's
//! number, and the reply is [`pci::Function::to_words`], or zeros past the
//! last. An empty or failed scan signals [`pci::UNAVAILABLE`] and exits.
//! A failed lookup sets the reply's first word to the same value. When its
//! endpoint is taken away it signals 0x100 and exits.

use core::fmt::{self, Write};

use server::{serve, Port, Reply};
use sys::{label, SysError, CONSOLE};

/// Its slots: the Notification it reports on, its endpoint, the configuration
/// space, its own address space and CNode, and an empty one for the page it is
/// reading.
const DONE: u64 = 1;
const REQUESTS: u64 = 2;
const REGION: u64 = 4;
const SPACE: u64 = 5;
const CNODE: u64 = 6;
const PAGE_CAP: u64 = 7;
/// Where it maps that page: under the same page table as its image.
const WINDOW: u64 = 0x5f_f000;

/// Configuration space, through the region capability.
struct Ecam;

impl pci::Config for Ecam {
    type Error = SysError;

    fn header(&mut self, offset: u64) -> Result<Option<pci::Header>, SysError> {
        match sys::invoke(REGION, label::DEVICE_REGION_FRAME, &[offset, PAGE_CAP]) {
            // Past the end of the region.
            Err(SysError::Unsupported) => return Ok(None),
            other => other?,
        };
        let read = u64::from(sys::Rights::READ.bits());
        let mapped = sys::invoke(
            SPACE,
            label::ADDRESS_SPACE_MAP_FRAME,
            &[PAGE_CAP, WINDOW, read],
        );
        let header = mapped.map(|_| pci::Header {
            ids: sys::read_device(WINDOW),
            class: sys::read_device(WINDOW + 8),
            kind: sys::read_device(WINDOW + 12),
        });
        // Unmap the page and free the slot even if mapping failed.
        sys::invoke(CNODE, label::CNODE_DELETE, &[PAGE_CAP])?;
        header.map(Some)
    }
}

/// A line built on the stack.
struct Line {
    buf: [u8; 64],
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
        buf: [0; 64],
        len: 0,
    };
    let _ = line.write_fmt(args);
    let _ = line.write_str("\n");
    let _ = sys::write(CONSOLE, &line.buf[..line.len]);
}

fn main() -> ! {
    let signal = |bits| sys::invoke(DONE, label::NOTIFICATION_SIGNAL, &[bits]);
    let found = pci::Inventory::scan(&mut Ecam, |f| {
        say(format_args!(
            "devmgr: {:02x}:{:02x}.{} {:04x}:{:04x} class {:02x}.{:02x}",
            f.bus, f.device, f.function, f.vendor, f.device_id, f.class, f.subclass
        ));
    });
    let functions = match found {
        Ok(index) if index.count() > 0 => index,
        Ok(_) => {
            say(format_args!("devmgr: no PCI functions"));
            let _ = signal(pci::UNAVAILABLE);
            sys::exit()
        }
        Err(e) => {
            say(format_args!("devmgr: scan failed: {e:?}"));
            let _ = signal(pci::UNAVAILABLE);
            sys::exit()
        }
    };
    let count = u64::from(functions.count());
    let _ = signal(count);
    let why = serve(&mut Port(REQUESTS), |request| {
        let asked = request.mr[0];
        match functions.get(&mut Ecam, asked) {
            Ok(Some(f)) => Reply::words(f.to_words()),
            Ok(None) if asked >= count => Reply::words([0; 4]),
            _ => {
                say(format_args!("devmgr: cannot read function {asked}"));
                Reply::words([pci::UNAVAILABLE, 0, 0, 0])
            }
        }
    });
    if why == SysError::Revoked {
        let _ = signal(0x100);
    }
    sys::exit()
}

sys::entry!(main);
