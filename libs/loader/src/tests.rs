extern crate std;

use std::vec;
use std::vec::Vec;

use super::*;

const LIMIT: u64 = 0x80_0000;
const STACK_TOP: u64 = 0x80_2000;

#[derive(Default)]
struct Pages {
    mapped: Vec<(u64, Access, u64, Vec<u8>)>,
    fail_at: Option<u64>,
}

impl Target for Pages {
    type Error = &'static str;

    fn map(&mut self, page: u64, access: Access, at: u64, bytes: &[u8]) -> Result<(), Self::Error> {
        if self.fail_at == Some(page) {
            return Err("full");
        }
        self.mapped.push((page, access, at, bytes.to_vec()));
        Ok(())
    }
}

/// An ELF with one segment per (vaddr, flags, file bytes, memory size).
fn image(entry: u64, segments: &[(u64, u32, &[u8], u64)]) -> Vec<u8> {
    let mut b = vec![0u8; 0x1000];
    b[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
    b[16..18].copy_from_slice(&2u16.to_le_bytes());
    b[18..20].copy_from_slice(&62u16.to_le_bytes());
    b[20..24].copy_from_slice(&1u32.to_le_bytes());
    b[24..32].copy_from_slice(&entry.to_le_bytes());
    b[32..40].copy_from_slice(&64u64.to_le_bytes());
    b[54..56].copy_from_slice(&56u16.to_le_bytes());
    b[56..58].copy_from_slice(&(segments.len() as u16).to_le_bytes());
    for (i, &(vaddr, flags, bytes, mem)) in segments.iter().enumerate() {
        let offset = b.len() as u64;
        b.extend_from_slice(bytes);
        b.resize(b.len().next_multiple_of(0x1000), 0);
        let p = 64 + i * 56;
        b[p..p + 4].copy_from_slice(&1u32.to_le_bytes());
        b[p + 4..p + 8].copy_from_slice(&flags.to_le_bytes());
        for (at, v) in [
            (8, offset),
            (16, vaddr),
            (32, bytes.len() as u64),
            (40, mem),
        ] {
            b[p + at..p + at + 8].copy_from_slice(&v.to_le_bytes());
        }
    }
    b
}

#[test]
fn maps_each_segment_with_its_access_then_the_stack() {
    let elf = image(
        0x40_0000,
        &[(0x40_0000, 5, b"code", 4), (0x40_1000, 6, b"data", 0x1004)],
    );
    let mut t = Pages::default();
    assert_eq!(load(&elf, LIMIT, STACK_TOP, 2, &mut t), Ok(0x40_0000));
    assert_eq!(
        t.mapped,
        vec![
            (0x40_0000, Access::Execute, 0, b"code".to_vec()),
            (0x40_1000, Access::Write, 0, b"data".to_vec()),
            (0x40_2000, Access::Write, 0, vec![]),
            (0x80_0000, Access::Write, 0, vec![]),
            (0x80_1000, Access::Write, 0, vec![]),
        ]
    );
}

#[test]
fn read_only_segment_is_mapped_read_only() {
    let elf = image(
        0x40_0000,
        &[(0x40_0000, 5, b"c", 1), (0x40_1000, 4, b"r", 1)],
    );
    let mut t = Pages::default();
    load(&elf, LIMIT, STACK_TOP, 0, &mut t).unwrap();
    assert_eq!(t.mapped[1].1, Access::Read);
}

#[test]
fn refused_image_maps_nothing() {
    let mut t = Pages::default();
    assert_eq!(
        load(b"not an elf", LIMIT, STACK_TOP, 1, &mut t),
        Err(Error::Elf(elf::ElfError::Truncated))
    );
    assert!(t.mapped.is_empty());
}

#[test]
fn segment_reaching_the_stack_is_refused() {
    // One guard page stays unmapped below the stack.
    let elf = image(0x7f_f000, &[(0x7f_f000, 5, b"c", 1)]);
    let mut t = Pages::default();
    assert_eq!(
        load(&elf, 0x100_0000, STACK_TOP, 2, &mut t),
        Err(Error::Elf(elf::ElfError::OutOfUserRange))
    );
}

#[test]
fn target_failure_stops_the_load() {
    let elf = image(0x40_0000, &[(0x40_0000, 5, b"c", 0x2000)]);
    let mut t = Pages {
        fail_at: Some(0x40_1000),
        ..Pages::default()
    };
    assert_eq!(
        load(&elf, LIMIT, STACK_TOP, 1, &mut t),
        Err(Error::Target("full"))
    );
    assert_eq!(t.mapped.len(), 1);
}
