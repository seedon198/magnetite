#![no_std]
#![no_main]
#![forbid(unsafe_code)]

//! The network driver
//! ([ADR 0032](../../../docs/adr/0032-virtio-net-server.md)): a server for one
//! virtio network card. It signals 1 once the card is up (2 if it will not
//! drive it), then sends and receives one Ethernet frame per request, through
//! the page it shares with its client. When its endpoint is taken away it
//! signals 0x100 and exits.

use driver::{Failed, Window, DONE, OWN_DMA, REQUESTS};
use server::{serve, Port, Reply};
use sys::{label, SysError, MSG_REGISTERS};
use virtio::net::{self, protocol, Net};

fn start() -> Result<(Window, Net), Failed> {
    let (layout, mut bus) = driver::open()?;
    // The card sees only these; frames are copied to and from the shared page.
    driver::own_pages(net::PAGES)?;
    driver::map_shared()?;
    let card = Net::start(&mut bus, &layout, OWN_DMA)?;
    Ok((bus, card))
}

fn main() -> ! {
    let signal = |bits| sys::invoke(DONE, label::NOTIFICATION_SIGNAL, &[bits]);
    let (mut bus, mut card) = match start() {
        Ok(up) => up,
        Err(e) => {
            driver::report("net", e);
            let _ = signal(2);
            sys::exit()
        }
    };
    let _ = signal(1);
    let why = serve(&mut Port(REQUESTS), |request| {
        let mut reply = [0; MSG_REGISTERS];
        (reply[0], reply[1]) = match request.info.label() {
            protocol::ADDRESS => {
                let mut word = [0; 8];
                word[..6].copy_from_slice(&card.mac());
                (protocol::DONE, u64::from_le_bytes(word))
            }
            protocol::SEND => match card.send(&mut bus, request.mr[0]) {
                Ok(()) => (protocol::DONE, 0),
                Err(_) => (protocol::FAILED, 0),
            },
            protocol::RECEIVE => match card.receive(&mut bus) {
                Ok(Some(len)) => (protocol::DONE, u64::from(len)),
                Ok(None) => (protocol::NOTHING, 0),
                Err(_) => (protocol::FAILED, 0),
            },
            _ => (protocol::FAILED, 0),
        };
        Reply::words(reply)
    });
    // The card may not be left able to reach memory.
    driver::close();
    if why == SysError::Revoked {
        let _ = signal(0x100);
    }
    sys::exit()
}

sys::entry!(main);
