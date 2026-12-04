extern crate std;

use std::vec;
use std::vec::Vec;

use super::*;

const RSDP: u64 = 0x1000;
const ROOT: u64 = 0x2000;
const OTHER: u64 = 0x3000;
const MCFG: u64 = 0x4000;

/// Physical memory holding a few tables.
struct Memory(Vec<u8>);

impl Memory {
    fn put(&mut self, at: u64, bytes: &[u8]) {
        let at = at as usize;
        self.0[at..at + bytes.len()].copy_from_slice(bytes);
    }

    fn find(&self) -> Result<Ecam, Error> {
        find_ecam(RSDP, |at, buf| {
            let at = at as usize;
            match self.0.get(at..at + buf.len()) {
                Some(src) => {
                    buf.copy_from_slice(src);
                    true
                }
                None => false,
            }
        })
    }
}

/// Make the bytes sum to zero by setting the one at `at`.
fn seal(b: &mut [u8], at: usize) {
    b[at] = 0;
    b[at] = 0u8.wrapping_sub(b.iter().fold(0u8, |a, x| a.wrapping_add(*x)));
}

fn table(signature: &[u8; 4], body: &[u8]) -> Vec<u8> {
    let mut t = vec![0u8; 36];
    t[..4].copy_from_slice(signature);
    t.extend_from_slice(body);
    let len = t.len() as u32;
    t[4..8].copy_from_slice(&len.to_le_bytes());
    seal(&mut t, 9);
    t
}

fn rsdp(revision: u8, rsdt: u32, xsdt: u64) -> Vec<u8> {
    let mut r = vec![0u8; 36];
    r[..8].copy_from_slice(b"RSD PTR ");
    r[15] = revision;
    r[16..20].copy_from_slice(&rsdt.to_le_bytes());
    seal(&mut r[..20], 8);
    r[20..24].copy_from_slice(&36u32.to_le_bytes());
    r[24..32].copy_from_slice(&xsdt.to_le_bytes());
    seal(&mut r, 32);
    r
}

fn entry(base: u64, segment: u16, first: u8, last: u8) -> Vec<u8> {
    let mut e = base.to_le_bytes().to_vec();
    e.extend(segment.to_le_bytes());
    e.extend([first, last, 0, 0, 0, 0]);
    e
}

fn mcfg(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![0u8; 8];
    entries.iter().for_each(|e| body.extend_from_slice(e));
    table(b"MCFG", &body)
}

/// An ACPI 2 machine: RSDP, XSDT naming another table and the MCFG.
fn machine(mcfg: &[u8]) -> Memory {
    let mut m = Memory(vec![0; 0x6000]);
    m.put(RSDP, &rsdp(2, 0, ROOT));
    let mut list = OTHER.to_le_bytes().to_vec();
    list.extend(MCFG.to_le_bytes());
    m.put(ROOT, &table(b"XSDT", &list));
    m.put(OTHER, &table(b"APIC", &[0; 8]));
    m.put(MCFG, mcfg);
    m
}

const Q35: Ecam = Ecam {
    base: 0xb000_0000,
    first_bus: 0,
    last_bus: 255,
};

#[test]
fn finds_ecam_through_the_xsdt() {
    let m = machine(&mcfg(&[entry(0xb000_0000, 0, 0, 255)]));
    assert_eq!(m.find(), Ok(Q35));
    assert_eq!(Q35.region(), (0xb000_0000, 0x1000_0000));
}

#[test]
fn finds_ecam_through_the_rsdt_on_acpi_1() {
    let mut m = machine(&mcfg(&[entry(0xb000_0000, 0, 0, 255)]));
    m.put(RSDP, &rsdp(0, ROOT as u32, 0));
    m.put(ROOT, &table(b"RSDT", &(MCFG as u32).to_le_bytes()));
    assert_eq!(m.find(), Ok(Q35));
}

#[test]
fn takes_the_first_segment_group_only() {
    let m = machine(&mcfg(&[
        entry(0xc000_0000, 1, 0, 255),
        entry(0xb000_0000, 0, 16, 31),
    ]));
    let found = m.find().unwrap();
    assert_eq!(found.region(), (0xb100_0000, 0x100_0000));
}

#[test]
fn refuses_bad_signatures_and_checksums() {
    let good = mcfg(&[entry(0xb000_0000, 0, 0, 255)]);
    for (at, want) in [
        (RSDP, Error::Rsdp),
        (ROOT + 36, Error::Checksum),
        (MCFG + 44, Error::Checksum),
    ] {
        let mut m = machine(&good);
        m.0[at as usize] ^= 1;
        assert_eq!(m.find(), Err(want), "flipped byte at {at:#x}");
    }
}

#[test]
fn refuses_lengths_it_cannot_trust() {
    for length in [0u32, 35, MAX_TABLE + 1, u32::MAX] {
        let mut m = machine(&mcfg(&[]));
        m.put(ROOT + 4, &length.to_le_bytes());
        assert_eq!(m.find(), Err(Error::Length), "length {length}");
    }
}

#[test]
fn refuses_entries_that_do_not_describe_a_region() {
    for e in [
        entry(0, 0, 0, 255),
        entry(0xb000_1000, 0, 0, 255),
        entry(0xb000_0000, 0, 9, 8),
        entry(u64::MAX << 20, 0, 0, 255),
    ] {
        assert_eq!(machine(&mcfg(&[e])).find(), Err(Error::Region));
    }
}

#[test]
fn reports_a_machine_without_one() {
    assert_eq!(machine(&mcfg(&[])).find(), Err(Error::NoEcam));
    let mut m = machine(&mcfg(&[]));
    m.put(MCFG, &table(b"HPET", &[0; 8]));
    assert_eq!(m.find(), Err(Error::NoEcam));
}

#[test]
fn reports_memory_it_cannot_read() {
    let mut m = machine(&mcfg(&[]));
    m.put(RSDP, &rsdp(2, 0, 0x10_0000));
    assert_eq!(m.find(), Err(Error::Unreadable));
}

fn find_dmar_in(m: &Memory) -> Result<Dmar, Error> {
    find_dmar(RSDP, |at, buf| {
        let at = at as usize;
        m.0.get(at..at + buf.len())
            .map(|src| buf.copy_from_slice(src))
            .is_some()
    })
}

fn drhd(segment: u16, registers: u64) -> Vec<u8> {
    let mut s = vec![0, 0, 16, 0, 0, 0];
    s.extend(segment.to_le_bytes());
    s.extend(registers.to_le_bytes());
    s
}

fn rmrr(segment: u16, base: u64, limit: u64) -> Vec<u8> {
    let mut s = vec![1, 0, 24, 0, 0, 0];
    s.extend(segment.to_le_bytes());
    s.extend(base.to_le_bytes());
    s.extend(limit.to_le_bytes());
    s
}

fn dmar(structures: &[Vec<u8>]) -> Vec<u8> {
    let mut body = vec![0u8; 12];
    structures.iter().for_each(|s| body.extend_from_slice(s));
    table(b"DMAR", &body)
}

#[test]
fn finds_the_remapping_units_and_reserved_ranges_of_segment_0() {
    let m = machine(&dmar(&[
        drhd(0, 0xfed9_0000),
        drhd(1, 0xfed8_0000),
        vec![2, 0, 8, 0, 0, 0, 0, 0],
        rmrr(0, 0x7000_0000, 0x70ff_ffff),
        drhd(0, 0xfed9_1000),
    ]));
    let found = find_dmar_in(&m).unwrap();
    assert_eq!(found.units(), [0xfed9_0000, 0xfed9_1000]);
    assert_eq!(found.reserved(), [(0x7000_0000, 0x70ff_ffff)]);
}

#[test]
fn reports_a_machine_without_an_iommu() {
    let m = machine(&mcfg(&[]));
    assert_eq!(find_dmar_in(&m), Err(Error::NoDmar));
    let m = machine(&dmar(&[]));
    assert_eq!(find_dmar_in(&m), Err(Error::NoDmar));
}

#[test]
fn refuses_remapping_structures_it_cannot_trust() {
    for s in [
        vec![0, 0, 0, 0],
        vec![0, 0, 3, 0],
        vec![0, 0, 200, 0],
        vec![0, 0, 8, 0, 0, 0, 0, 0],
        drhd(0, 0),
        drhd(0, 0xfed9_0008),
    ] {
        assert_eq!(find_dmar_in(&machine(&dmar(&[s]))), Err(Error::Region));
    }
}

#[test]
fn refuses_more_units_than_it_can_block() {
    let units: Vec<_> = (0..=MAX_UNITS as u64)
        .map(|i| drhd(0, 0xfed9_0000 + i * 0x1000))
        .collect();
    assert_eq!(find_dmar_in(&machine(&dmar(&units))), Err(Error::TooMany));
}

#[test]
fn reports_whether_the_platform_allows_interrupt_remapping() {
    let mut t = dmar(&[drhd(0, 0xfed9_0000)]);
    assert!(!find_dmar_in(&machine(&t)).unwrap().interrupt_remapping());
    t[37] = 1;
    seal(&mut t, 9);
    assert!(find_dmar_in(&machine(&t)).unwrap().interrupt_remapping());
}
