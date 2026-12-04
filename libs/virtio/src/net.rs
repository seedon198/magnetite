//! A virtio 1.x network card
//! ([ADR 0032](../../docs/adr/0032-virtio-net-server.md)): bringing it up and
//! moving one Ethernet frame at a time, by polling. Frames to and from the
//! client are in the shared page; the card sees only the driver's own pages.
//! Nothing the card says is trusted.

use crate::{
    bring_up, describe, driver_ok, negotiate, offer, set_up_queue, wait, Area, Bus, Error, Layout,
    DEVICE_WRITES, QUEUE, RINGS, USED,
};

#[cfg(test)]
mod tests;

/// The network server's requests: the label says which, the first message
/// register a frame's length. The reply is an outcome, then a value.
pub mod protocol {
    /// The card's hardware address, in the value, low byte first.
    pub const ADDRESS: u32 = 1;
    /// Send the frame at the start of the shared page.
    pub const SEND: u32 = 2;
    /// Put the next received frame in the shared page; the value is its
    /// length.
    pub const RECEIVE: u32 = 3;

    /// Done.
    pub const DONE: u64 = 0;
    /// There is no frame to receive.
    pub const NOTHING: u64 = 1;
    /// Not done.
    pub const FAILED: u64 = 2;
}

/// The shortest and longest Ethernet frame moved.
pub const FRAME: core::ops::RangeInclusive<u32> = 14..=1514;
/// Receive buffers: as many as a queue has entries.
const BUFFERS: u16 = QUEUE;
/// Pages the driver's own memory takes: the queues, the receive buffers and
/// the transmit buffer.
pub const PAGES: u64 = 6;

/// The card has a hardware address.
const MAC: u64 = 1 << 5;
/// Bytes the card puts before each frame, and wants before one to send.
const HEADER: u32 = 12;
/// Where the receive buffers and the transmit buffer are in the driver's
/// pages, and a buffer's size.
const RECEIVE_AT: u32 = 0x1000;
const TRANSMIT_AT: u32 = 0x5000;
const BUFFER: u32 = 2048;
/// The queues, by number, and where their rings are.
const RX: u16 = 0;
const TX: u16 = 1;
const RX_RINGS: u32 = 0;
const TX_RINGS: u32 = RINGS;

/// A running card.
#[derive(Debug)]
pub struct Net {
    mac: [u8; 6],
    /// Where the card knows the driver's pages.
    own: u64,
    /// The queues' notify registers.
    notify: [u32; 2],
    /// Buffers offered to the receive queue and taken back, as its rings
    /// count them.
    offered: u16,
    taken: u16,
    /// A bit per receive buffer the card holds.
    with_card: u8,
    sent: u16,
    broken: bool,
}

/// Copy `len` bytes, rounded up to a word, from one area to another.
fn copy<B: Bus>(bus: &mut B, from: (Area, u32), to: (Area, u32), len: u32) {
    for at in (0..len).step_by(4) {
        let word = bus.read(from.0, from.1 + at, 4);
        bus.write(to.0, to.1 + at, 4, word);
    }
}

fn receive_buffer(id: u16) -> u32 {
    RECEIVE_AT + u32::from(id) * BUFFER
}

impl Net {
    /// Reset the card and bring it up. `own` is the address it knows the
    /// driver's [`PAGES`] pages by, which are zero; it must not be 0.
    ///
    /// # Errors
    /// [`Error::Features`], [`Error::Queue`] or [`Error::Broken`].
    pub fn start<B: Bus>(bus: &mut B, layout: &Layout, own: u64) -> Result<Self, Error> {
        bring_up(bus, |bus| Self::configure(bus, layout, own))
    }

    fn configure<B: Bus>(bus: &mut B, layout: &Layout, own: u64) -> Result<Self, Error> {
        negotiate(bus, MAC, 0)?;
        let notify = [
            set_up_queue(bus, layout, RX, RX_RINGS, own)?,
            set_up_queue(bus, layout, TX, TX_RINGS, own)?,
        ];
        driver_ok(bus);
        let mut mac = [0; 6];
        for (at, byte) in (0..).zip(mac.iter_mut()) {
            *byte = bus.read(Area::Device, at, 1) as u8;
        }
        let mut net = Self {
            mac,
            own,
            notify,
            offered: 0,
            taken: 0,
            with_card: 0,
            sent: 0,
            broken: false,
        };
        for id in 0..BUFFERS {
            let at = own + u64::from(receive_buffer(id));
            describe(bus, RX_RINGS, id, (at, BUFFER, DEVICE_WRITES), 0);
            net.give_back(bus, id);
        }
        Ok(net)
    }

    /// Offer receive buffer `id` to the card.
    fn give_back<B: Bus>(&mut self, bus: &mut B, id: u16) {
        offer(bus, RX_RINGS, &mut self.offered, id);
        self.with_card |= 1 << id;
        bus.write(Area::Notify, self.notify[0], 2, u32::from(RX));
    }

    /// Its hardware address.
    #[must_use]
    pub fn mac(&self) -> [u8; 6] {
        self.mac
    }

    /// Send the first `len` bytes of the shared page.
    ///
    /// # Errors
    /// [`Error::Range`] for a length no frame has, or [`Error::Broken`].
    pub fn send<B: Bus>(&mut self, bus: &mut B, len: u64) -> Result<(), Error> {
        if self.broken {
            return Err(Error::Broken);
        }
        let len = u32::try_from(len)
            .ok()
            .filter(|l| FRAME.contains(l))
            .ok_or(Error::Range)?;
        for at in (0..HEADER).step_by(4) {
            bus.write(Area::Queue, TRANSMIT_AT + at, 4, 0);
        }
        // A copy, so the client cannot change it while the card reads it.
        let to = (Area::Queue, TRANSMIT_AT + HEADER);
        copy(bus, (Area::Shared, 0), to, len);
        let at = self.own + u64::from(TRANSMIT_AT);
        describe(bus, TX_RINGS, 0, (at, HEADER + len, 0), 0);
        let slot = u32::from(self.sent % QUEUE);
        let before = u32::from(self.sent);
        offer(bus, TX_RINGS, &mut self.sent, 0);
        bus.write(Area::Notify, self.notify[1], 2, u32::from(TX));

        // Until it answers, the card owns the buffer.
        self.broken = true;
        let index = TX_RINGS + USED + 2;
        wait(bus, |b| b.read(Area::Queue, index, 2) != before)?;
        let id = bus.read(Area::Queue, TX_RINGS + USED + 4 + 8 * slot, 4);
        if bus.read(Area::Queue, index, 2) != u32::from(self.sent) || id != 0 {
            return Err(Error::Broken);
        }
        self.broken = false;
        Ok(())
    }

    /// Copy the next received frame to the shared page and return its length,
    /// or `None` if none has arrived. It does not wait.
    ///
    /// # Errors
    /// [`Error::Broken`].
    pub fn receive<B: Bus>(&mut self, bus: &mut B) -> Result<Option<u32>, Error> {
        if self.broken {
            return Err(Error::Broken);
        }
        // Frames of other sizes are dropped, at most a queue of them a call.
        for _ in 0..BUFFERS {
            let used = bus.read(Area::Queue, RX_RINGS + USED + 2, 2) as u16;
            let waiting = used.wrapping_sub(self.taken);
            if waiting == 0 {
                break;
            }
            let element = RX_RINGS + USED + 4 + 8 * u32::from(self.taken % QUEUE);
            let id = bus.read(Area::Queue, element, 4);
            let written = bus.read(Area::Queue, element + 4, 4);
            let held = id < u32::from(BUFFERS) && self.with_card & (1 << id) != 0;
            if u32::from(waiting) > self.with_card.count_ones()
                || !held
                || !(HEADER..=BUFFER).contains(&written)
            {
                self.broken = true;
                return Err(Error::Broken);
            }
            let id = id as u16;
            self.taken = self.taken.wrapping_add(1);
            self.with_card &= !(1 << id);
            let len = written - HEADER;
            let moved = FRAME.contains(&len);
            if moved {
                let from = (Area::Queue, receive_buffer(id) + HEADER);
                copy(bus, from, (Area::Shared, 0), len);
            }
            self.give_back(bus, id);
            if moved {
                return Ok(Some(len));
            }
        }
        Ok(None)
    }
}
