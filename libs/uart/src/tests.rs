extern crate std;

use std::collections::VecDeque;
use std::vec::Vec;

use super::*;

/// A 16550 as far as the driver sees one.
#[derive(Default)]
struct Chip {
    regs: [u8; 8],
    sent: Vec<u8>,
    looped: VecDeque<u8>,
    /// Never ready to take a byte.
    stuck: bool,
    /// No chip: every register reads as all ones.
    absent: bool,
}

impl Registers for Chip {
    type Error = ();

    fn read(&mut self, reg: u8) -> Result<u8, ()> {
        if self.absent {
            return Ok(0xff);
        }
        Ok(match reg {
            0 => self.looped.pop_front().unwrap_or(0),
            5 => u8::from(!self.looped.is_empty()) | if self.stuck { 0 } else { 0x20 },
            r => self.regs[usize::from(r)],
        })
    }

    fn write(&mut self, reg: u8, value: u8) -> Result<(), ()> {
        if reg == FIFO && value & 0x02 != 0 {
            self.looped.clear();
        }
        let divisor = self.regs[3] & 0x80 != 0;
        if reg == 0 && !divisor {
            if self.regs[4] & 0x10 != 0 {
                self.looped.push_back(value);
            } else {
                self.sent.push(value);
            }
        } else if !(divisor && reg < 2) {
            self.regs[usize::from(reg)] = value;
        }
        Ok(())
    }
}

#[test]
fn starts_a_chip_that_answers_and_leaves_loopback() {
    let mut chip = Chip::default();
    assert_eq!(init(&mut chip), Ok(()));
    assert_eq!(chip.regs[3], 0x03, "8 data bits, no parity, 1 stop");
    assert_eq!(chip.regs[4] & 0x10, 0, "still looped back");
    assert_eq!(chip.regs[1], 0, "interrupts stay off");
    assert!(chip.sent.is_empty(), "the test byte went out on the wire");
}

#[test]
fn reports_a_missing_chip() {
    let mut chip = Chip {
        absent: true,
        ..Chip::default()
    };
    assert_eq!(init(&mut chip), Err(Error::Absent));
}

#[test]
fn sends_bytes_in_order() {
    let mut chip = Chip::default();
    init(&mut chip).unwrap();
    assert_eq!(send(&mut chip, b"hi\n"), Ok(()));
    assert_eq!(chip.sent, b"hi\n");
}

#[test]
fn gives_up_on_a_chip_that_never_takes_a_byte() {
    let mut chip = Chip {
        stuck: true,
        ..Chip::default()
    };
    assert_eq!(send(&mut chip, b"x"), Err(Error::Timeout));
    assert!(chip.sent.is_empty());
}

#[test]
fn reinitialization_clears_stale_data_latch_and_interrupts() {
    let mut chip = Chip::default();
    chip.regs[LINE as usize] = DIVISOR_LATCH;
    chip.regs[MODEM as usize] = LOOPBACK;
    chip.regs[INTERRUPTS as usize] = 0x0f;
    chip.looped.push_back(0x55);
    init(&mut chip).unwrap();
    assert_eq!(chip.regs[INTERRUPTS as usize], 0);
    assert_eq!(chip.regs[LINE as usize], FORMAT);
    assert_eq!(chip.regs[MODEM as usize], NORMAL);
    send(&mut chip, b"x").unwrap();
    assert_eq!(chip.sent, b"x");
}
