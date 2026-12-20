//! One PCI function's configuration space, for what the kernel writes on a
//! driver's behalf ([ADR 0030](../../docs/adr/0030-pci-device-capability.md)):
//! sizing its base address registers and switching it on and off.

use pci::Bar;

use crate::paging::{AddressSpace, Flags, PAGE};

const COMMAND: u16 = 0x04;
const BAR0: u16 = 0x10;
const IO_SPACE: u16 = 1;
const MEMORY_SPACE: u16 = 1 << 1;
const BUS_MASTER: u16 = 1 << 2;
const INTERRUPT_DISABLE: u16 = 1 << 10;

/// The single-vector MSI capability of the QEMU test device. Valid only
/// while its claim keeps the configuration page mapped.
pub struct EduMsi {
    config: ConfigPage,
    offset: u16,
}

impl EduMsi {
    /// Refuse an inactive function or any layout other than edu's one
    /// 64-bit MSI capability. The caller separately checks the requester ID.
    pub fn find(config: ConfigPage) -> Option<Self> {
        let offset = pci::edu_msi(|at| config.read(at))?;
        Some(Self { config, offset })
    }

    /// Keep the MSI source off until the owner rearms it.
    pub fn mask(&self) {
        self.config.write(self.offset, pci::EDU_MSI);
        assert_eq!(
            self.config.read(self.offset) & (1 << 16),
            0,
            "edu: MSI still enabled"
        );
    }

    /// Send only remappable messages, with no subhandle, to the kernel's entry.
    pub fn enable(&self, index: u8) {
        self.config
            .write(self.offset + 4, vtd::interrupt_address(index));
        self.config.write(self.offset + 8, 0);
        self.config.write(self.offset + 12, 0);
        self.config.write(self.offset, pci::EDU_MSI | (1 << 16));
    }
}

/// A function's configuration page, mapped.
#[derive(Debug, Clone, Copy)]
pub struct ConfigPage {
    virt: u64,
}

impl ConfigPage {
    /// Map the configuration page at physical `phys` at `virt`. `space` must
    /// be the active address space, `virt` an unused page of its higher half,
    /// and `phys` a page of configuration space.
    pub fn map(space: &mut AddressSpace, virt: u64, phys: u64) -> Option<Self> {
        if crate::frame::owns(phys, PAGE) {
            return None;
        }
        space
            .map(
                virt,
                phys,
                Flags::WRITABLE | Flags::NO_EXECUTE | Flags::NO_CACHE | Flags::WRITE_THROUGH,
            )
            .ok()?;
        Some(Self { virt })
    }

    /// Remove the mapping.
    pub fn unmap(self, space: &mut AddressSpace) {
        space.unmap(self.virt);
    }

    /// The 32-bit word at `offset`.
    ///
    /// # Panics
    /// If `offset` is not an aligned word of the page.
    #[must_use]
    pub fn read(&self, offset: u16) -> u32 {
        // SAFETY: `at` is an aligned word inside the mapped page.
        unsafe { (self.at(offset) as *const u32).read_volatile() }
    }

    fn at(&self, offset: u16) -> u64 {
        assert!(
            u64::from(offset) < PAGE && offset.is_multiple_of(4),
            "pci: bad configuration offset {offset:#x}"
        );
        self.virt + u64::from(offset)
    }

    fn write(&self, offset: u16, value: u32) {
        // SAFETY: as in `read`.
        unsafe { (self.at(offset) as *mut u32).write_volatile(value) }
    }

    fn command(&self) -> u16 {
        self.read(COMMAND) as u16
    }

    fn set_command(&self, value: u16) {
        // SAFETY: the command register is the aligned half-word at 4; writing
        // only it leaves the status register's write-to-clear bits alone.
        unsafe { (self.at(COMMAND) as *mut u16).write_volatile(value) }
    }

    /// Switch decoding and bus mastering off, and legacy interrupts off for
    /// good.
    pub fn quiet(&self) {
        let off = IO_SPACE | MEMORY_SPACE | BUS_MASTER;
        self.set_command((self.command() & !off) | INTERRUPT_DISABLE);
    }

    /// Switch memory decoding and bus mastering on or off. A device switched
    /// on makes whatever DMA its holder tells it to, so the caller must know
    /// the IOMMU confines it.
    pub fn set(&self, on: bool) {
        let bits = MEMORY_SPACE | BUS_MASTER;
        let command = self.command() & !bits;
        self.set_command(command | INTERRUPT_DISABLE | if on { bits } else { 0 });
    }

    /// The six base address registers, sized as the specification describes.
    /// The function must be [`quiet`](Self::quiet).
    #[must_use]
    pub fn bars(&self) -> [Bar; 6] {
        let probe = |i: u16| {
            let at = BAR0 + i * 4;
            let value = self.read(at);
            self.write(at, u32::MAX);
            let mask = self.read(at);
            self.write(at, value);
            (value, mask)
        };
        let mut bars = [Bar::Other; 6];
        let mut i = 0;
        while i < 6 {
            let (low, low_mask) = probe(i);
            let wide = low & 0b111 == 0b100 && i < 5;
            let (high, high_mask) = if wide { probe(i + 1) } else { (0, 0) };
            // A 64-bit register in the last place has no upper half.
            if low & 0b111 != 0b100 || wide {
                bars[usize::from(i)] = pci::bar(low, high, low_mask, high_mask);
            }
            i += if wide { 2 } else { 1 };
        }
        bars
    }
}
