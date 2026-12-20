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
fn inventory_preserves_scan_order_across_the_cache_and_sparse_buses() {
    let mut s = space(256, &[]);
    for device in 0..32 {
        s.present
            .insert(at(0, device, 0), header(1, 1, device == 31));
    }
    s.present
        .insert(at(0, 31, 7), header(0x1af4, 0x1042, false));
    s.present.insert(at(255, 1, 0), header(2, 3, true));
    s.present.insert(at(255, 1, 4), header(2, 4, false));
    let mut ordered = vec![];
    let index = Inventory::scan(&mut s, |f| ordered.push(f)).unwrap();
    assert_eq!(index.count(), 35);
    for (i, f) in (0..).zip(ordered) {
        assert_eq!(index.get(&mut s, i), Ok(Some(f)));
    }
    assert_eq!(index.get(&mut s, 32).unwrap().unwrap().device_id, 0x1042);
    assert_eq!(index.get(&mut s, 35), Ok(None));
    assert_eq!(index.get(&mut s, u64::MAX), Ok(None));

    // Cached requests make no reads. Later requests skip unrelated buses
    // and stop as soon as the requested function has been found.
    s.broken = Some(at(0, 0, 0));
    assert!(index.get(&mut s, 31).unwrap().is_some());
    assert_eq!(index.get(&mut s, 32), Err(()));
    assert!(index.get(&mut s, 33).unwrap().is_some());
    s.broken = Some(at(255, 1, 3));
    assert!(index.get(&mut s, 33).unwrap().is_some());
    assert_eq!(index.get(&mut s, 34), Err(()));
    assert!(Inventory::scan(&mut s, |_| {}).is_err());
}

#[test]
fn inventory_covers_the_whole_segment_with_bounded_storage() {
    struct Full;
    impl Config for Full {
        type Error = ();
        fn header(&mut self, offset: u64) -> Result<Option<Header>, ()> {
            let id = u16::try_from(offset >> 12).unwrap();
            Ok(Some(header(1, id, true)))
        }
    }
    let index = Inventory::scan(&mut Full, |_| {}).unwrap();
    assert!(core::mem::size_of_val(&index) <= 1024);
    assert_eq!(u64::from(index.count()), MAX_FUNCTIONS);
    for i in [0, 31, 32, 255, 256, MAX_FUNCTIONS - 1] {
        let f = index.get(&mut Full, i).unwrap().unwrap();
        assert_eq!(f.to_words()[1], i);
        assert_eq!(u64::from(f.device_id), i);
    }
    assert_eq!(index.get(&mut Full, MAX_FUNCTIONS), Ok(None));
}

#[test]
fn an_empty_inventory_has_no_first_function() {
    let mut s = space(0, &[]);
    let index = Inventory::scan(&mut s, |_| panic!("empty space")).unwrap();
    assert_eq!(index.count(), 0);
    s.broken = Some(0);
    assert_eq!(index.get(&mut s, 0), Ok(None));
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

/// A function's configuration space as an array of words.
fn config(words: &[(u16, u32)]) -> impl Fn(u16) -> u32 + '_ {
    move |at| words.iter().find(|(o, _)| *o == at).map_or(0, |(_, v)| *v)
}

#[test]
fn reads_memory_bars_from_their_values_and_masks() {
    // 32-bit, 1 MiB.
    assert_eq!(
        bar(0xfea0_0000, 0, 0xfff0_0000, 0),
        Bar::Memory {
            base: 0xfea0_0000,
            size: 0x10_0000,
            wide: false
        }
    );
    // 64-bit prefetchable, 16 KiB, above 4 GiB.
    assert_eq!(
        bar(0x0000_400c, 0x8, 0xffff_c00c, 0xffff_ffff),
        Bar::Memory {
            base: 0x8_0000_4000,
            size: 0x4000,
            wide: true
        }
    );
    assert_eq!(bar(0xc001, 0, 0xffff_ffe1, 0), Bar::Other);
    // Not implemented, and never assigned.
    assert_eq!(bar(0, 0, 0, 0), Bar::Other);
    assert_eq!(bar(0, 0, 0xffff_f000, 0), Bar::Other);
}

#[test]
fn finds_the_msi_x_table_and_pending_bits() {
    let words = [
        (0x04, 0x0010_0000),
        (0x34, 0x40),
        (0x40, 0x0000_5005),
        // MSI-X, 65 entries: table in BAR 1 at 0, bits in BAR 1 at 0x800.
        (0x50, 0x0040_0011),
        (0x54, 0x0000_0001),
        (0x58, 0x0000_0801),
    ];
    assert_eq!(
        msix(config(&words)),
        Ok(Some([
            Span {
                bar: 1,
                offset: 0,
                len: 65 * 16
            },
            Span {
                bar: 1,
                offset: 0x800,
                len: 16
            },
        ]))
    );
    assert_eq!(msix(config(&[])), Ok(None));
    // A list that never ends is refused, not followed.
    let looped = [(0x04, 0x0010_0000), (0x34, 0x40), (0x40, 0x4005)];
    assert_eq!(msix(config(&looped)), Err(BadCapabilities));
}

#[test]
fn gives_out_only_pages_that_are_the_devices_registers() {
    let mut bars = [Bar::Other; 6];
    bars[1] = Bar::Memory {
        base: 0x1000_0000,
        size: 0x4000,
        wide: false,
    };
    bars[2] = Bar::Memory {
        base: 0x2000_0000,
        size: 0x100,
        wide: false,
    };
    let hidden = Some([
        Span {
            bar: 1,
            offset: 0x1000,
            len: 0x410,
        },
        Span {
            bar: 1,
            offset: 0x2ff8,
            len: 16,
        },
    ]);
    let page = |b, o| register_page(&bars, hidden, b, o);
    assert_eq!(page(1, 0), Some(0x1000_0000));
    // The table's page, and both pages the pending bits touch.
    assert_eq!(page(1, 0x1000), None);
    assert_eq!(page(1, 0x2000), None);
    assert_eq!(page(1, 0x3000), None);
    // Unaligned, past the end, smaller than a page, not memory, no such BAR.
    assert_eq!(page(1, 8), None);
    assert_eq!(page(1, 0x4000), None);
    assert_eq!(page(2, 0), None);
    assert_eq!(page(0, 0), None);
    assert_eq!(page(6, 0), None);
}

#[test]
fn only_an_active_edu_with_the_exact_disabled_msi_layout_is_eligible() {
    let find = |id, command, pointer, header| {
        edu_msi(|at| match at {
            0 => id,
            4 => command,
            0x34 => pointer,
            0x40 => header,
            _ => panic!("unexpected capability read"),
        })
    };
    const ID: u32 = 0x11e8_1234;
    const ON: u32 = 0x0010_0406;
    assert_eq!(find(ID, ON, 0x40, 0x0080_0005), Some(0x40));
    assert_eq!(find(ID ^ 1, ON, 0x40, EDU_MSI), None);
    for bit in [1, 2, 10, 20] {
        assert_eq!(find(ID, ON ^ (1 << bit), 0x40, EDU_MSI), None);
    }
    for pointer in [0, 0x3c, 0x41, 0xf4, 0xfc] {
        assert_eq!(find(ID, ON, pointer, EDU_MSI), None);
    }
    for header in [0x0081_0005, 0x0080_5005, 0x0000_0005, 0x0080_0011] {
        assert_eq!(find(ID, ON, 0x40, header), None);
    }
}
