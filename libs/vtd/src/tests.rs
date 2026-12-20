use super::*;

/// What QEMU's intel-iommu reports.
const QEMU: Capabilities = Capabilities::new(0x00d2_008c_222f_0686, 0x00f0_0f4a);

#[test]
fn locates_the_registers_the_capabilities_place() {
    assert_eq!(QEMU.fault_records(), (0x220, 1));
    assert_eq!(QEMU.iotlb_register(), 0xf8);
    assert_eq!(QEMU.register_bytes(), 0x1000);
    // The largest offsets the fields can name.
    let far = Capabilities::new((0x3ff << 24) | (0xff << 40), 0x3ff << 8);
    assert_eq!(far.fault_records(), (0x3ff0, 256));
    assert_eq!(far.register_bytes(), 0x5000);
}

#[test]
fn fault_drain_accepts_a_full_log_but_bounds_continuous_refills() {
    let fault = Fault::decode(0, 1 << 63).unwrap();
    for unit in [QEMU, Capabilities::new(0xff << 40, 0)] {
        let (_, count) = unit.fault_records();
        let mut full = (0..count).map(|_| fault);
        assert!(unit.drain_faults(|| full.next()));
        assert_eq!(full.next(), None);
        let mut calls = 0;
        assert!(!unit.drain_faults(|| {
            calls += 1;
            Some(fault)
        }));
        assert_eq!(calls, count + 1);
    }
}

#[test]
fn reads_what_the_unit_needs() {
    assert!(!QEMU.needs_write_buffer_flush());
    assert!(!QEMU.coherent());
    let other = Capabilities::new(1 << 4, 1);
    assert!(other.needs_write_buffer_flush());
    assert!(other.coherent());
}

#[test]
fn a_command_keeps_the_state_and_drops_one_shot_bits() {
    // Translation and queued invalidation on, root pointer already latched.
    let status = TRANSLATION | QUEUED_INVALIDATION | ROOT_POINTER;
    assert_eq!(
        command(status, SET_ROOT_POINTER, 0),
        TRANSLATION | QUEUED_INVALIDATION | ROOT_POINTER
    );
    assert_eq!(command(status, 0, QUEUED_INVALIDATION), TRANSLATION);
    assert_eq!(command(0, TRANSLATION, 0), TRANSLATION);
}

#[test]
fn decodes_a_fault_record() {
    // Source 00:03.0, reason 1, a write to 0x1234000.
    let high = (1 << 63) | (1 << 32) | 0x0018;
    assert_eq!(
        Fault::decode(0x0123_4abc, high),
        Some(Fault {
            source: 0x0018,
            address: 0x0123_4000,
            write: true,
            reason: 1,
        })
    );
    assert!(!Fault::decode(0, high | (1 << 62)).unwrap().write);
    assert_eq!(Fault::decode(0x1000, high & !(1 << 63)), None);
}

#[test]
fn reads_which_features_the_unit_has() {
    let both = Capabilities::new(0, (1 << 1) | (1 << 3));
    assert!(both.queued_invalidation() && both.interrupt_remapping());
    let neither = Capabilities::new(0, 0);
    assert!(!neither.queued_invalidation() && !neither.interrupt_remapping());
}

#[test]
fn encodes_the_invalidation_descriptors() {
    assert_eq!(Descriptor::CONTEXTS, Descriptor { low: 0x11, high: 0 });
    assert_eq!(Descriptor::IOTLB, Descriptor { low: 0xd2, high: 0 });
    assert_eq!(Descriptor::INTERRUPTS, Descriptor { low: 0x4, high: 0 });
    assert_eq!(
        Descriptor::wait(0x1234_5000, 7),
        Descriptor {
            low: (7 << 32) | 0x25,
            high: 0x1234_5000,
        }
    );
}

#[test]
fn enabling_interrupt_remapping_leaves_the_old_format_off() {
    let status = TRANSLATION | COMPATIBILITY_FORMAT;
    assert_eq!(
        command(status, INTERRUPT_REMAPPING, COMPATIBILITY_FORMAT),
        TRANSLATION | INTERRUPT_REMAPPING
    );
}

#[test]
fn picks_the_narrowest_table_depth_the_unit_walks() {
    let sagaw = |bits: u64| Capabilities::new(bits << 8, 0);
    assert_eq!(QEMU.levels(), Some(3));
    assert_eq!(sagaw(0b0100).levels(), Some(4));
    assert_eq!(sagaw(0b0110).levels(), Some(3));
    assert_eq!(sagaw(0).levels(), None);
}

#[test]
fn interrupt_targets_one_xapic_and_checks_every_source_bit() {
    assert_eq!(interrupt_address(0), 0xfee0_0010);
    assert_eq!(interrupt_address(1), 0xfee0_0030);
    assert_eq!(interrupt_address(255), 0xfee0_1ff0);
    let words = |sid| InterruptEntry::new(sid, 0xab, 0x40).unwrap().words();
    assert_eq!(words(0x0018), (0x0000_ab00_0040_0001, 0x4_0018));
    assert_eq!(words(0x0019).1, 0x4_0019);
    assert_eq!(words(0xfffe).1, 0x4_fffe);
}

#[test]
fn interrupt_rejects_broadcast_and_reserved_vectors() {
    assert_eq!(InterruptEntry::new(0x18, 0xff, 0x40), None);
    for vector in [0, 0x1f, 0xff] {
        assert_eq!(InterruptEntry::new(0x18, 0, vector), None);
    }
}

#[test]
fn encodes_the_entries_that_give_a_device_memory() {
    assert_eq!(root_entry(0x5000), 0x5001);
    assert_eq!(context_entry(0x7000, 3, 2), (0x7001, (2 << 8) | 1));
    assert_eq!(context_entry(0x7000, 4, 2).1 & 7, 2);
    assert_eq!(page_entry(0x9000, false), 0x9001);
    assert_eq!(page_entry(0x9000, true), 0x9003);
}
