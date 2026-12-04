extern crate std;

use std::collections::BTreeMap;
use std::vec;
use std::vec::Vec;

use super::*;

/// Configuration space with `buses` buses: the functions present, by offset.
struct Space {
    buses: u64,
    present: BTreeMap<u64, Header>,
    broken: Option<u64>,
}

impl Config for Space {
    type Error = ();

    fn header(&mut self, offset: u64) -> Result<Option<Header>, ()> {
        if self.broken == Some(offset) {
            return Err(());
        }
        if offset >= self.buses << 20 {
            return Ok(None);
        }
        Ok(Some(self.present.get(&offset).copied().unwrap_or(ABSENT)))
    }
}

const ABSENT: Header = Header {
    ids: u32::MAX,
    class: u32::MAX,
    kind: u32::MAX,
};

fn at(bus: u64, device: u64, function: u64) -> u64 {
    bus << 20 | device << 15 | function << 12
}

fn header(vendor: u16, device: u16, multi: bool) -> Header {
    Header {
        ids: u32::from(device) << 16 | u32::from(vendor),
        class: 0x0601_0002,
        kind: if multi { 0x80 << 16 } else { 0 },
    }
}

fn found(space: &mut Space) -> Vec<(u8, u8, u8, u16)> {
    let mut out = vec![];
    let n = scan(space, |f| {
        out.push((f.bus, f.device, f.function, f.device_id))
    });
    assert_eq!(n, Ok(out.len() as u32));
    out
}

fn space(buses: u64, present: &[(u64, Header)]) -> Space {
    Space {
        buses,
        present: present.iter().copied().collect(),
        broken: None,
    }
}

#[test]
fn reports_what_a_function_is() {
    let mut s = space(1, &[(at(0, 0, 0), header(0x8086, 0x29c0, false))]);
    let mut seen = None;
    scan(&mut s, |f| seen = Some(f)).unwrap();
    assert_eq!(
        seen,
        Some(Function {
            bus: 0,
            device: 0,
            function: 0,
            vendor: 0x8086,
            device_id: 0x29c0,
            class: 0x06,
            subclass: 0x01,
        })
    );
}

#[test]
fn looks_past_function_0_only_on_multifunction_devices() {
    let mut s = space(
        2,
        &[
            (at(0, 1, 0), header(1, 10, false)),
            (at(0, 1, 1), header(1, 11, false)),
            (at(0, 31, 0), header(1, 20, true)),
            (at(0, 31, 3), header(1, 23, false)),
            (at(1, 0, 0), header(1, 30, false)),
        ],
    );
    assert_eq!(
        found(&mut s),
        vec![(0, 1, 0, 10), (0, 31, 0, 20), (0, 31, 3, 23), (1, 0, 0, 30)]
    );
}

#[test]
fn a_function_without_function_0_is_not_there() {
    let mut s = space(1, &[(at(0, 2, 1), header(1, 1, false))]);
    assert!(found(&mut s).is_empty());
}

#[test]
fn stops_at_the_end_of_the_space_and_on_failure() {
    let mut s = space(256, &[(at(255, 31, 0), header(1, 1, false))]);
    assert_eq!(found(&mut s), vec![(255, 31, 0, 1)]);
    s.broken = Some(at(3, 0, 0));
    assert_eq!(scan(&mut s, |_| {}), Err(()));
}

#[test]
fn a_function_survives_a_reply() {
    let f = Function {
        bus: 3,
        device: 31,
        function: 7,
        vendor: 0x8086,
        device_id: 0x2922,
        class: 0x01,
        subclass: 0x06,
    };
    assert_eq!(Function::from_words(f.to_words()), Some(f));
    assert_eq!(Function::from_words([0; 4]), None, "no such function");
}
