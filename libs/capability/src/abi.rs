//! The system-call ABI: the message-register calling convention.
//!
//! Invoking a capability carries a packed [`MessageInfo`] word - the method
//! **label**, the number of message-register words used (**length**), and the
//! number of capabilities to transfer (**caps**) - plus the message registers
//! themselves and the invoked capability id. This mirrors seL4's IPC shape and
//! is a natural fit for the message payloads blocking IPC adds in M4
//! ([ADR 0016](../../docs/adr/0016-capability-implementation.md),
//! [ADR 0017](../../docs/adr/0017-threads-and-scheduling.md)).
//!
//! It also holds the system-call ABI of
//! [ADR 0019](../../docs/adr/0019-first-user-task.md): syscall numbers, error
//! codes, method labels and the decoding of a method from its registers. All
//! pure, so it is host-tested, and shared by the kernel and `libs/sys`.

/// Number of message-register words carried in registers.
pub const MSG_REGISTERS: usize = 4;

/// A packed message-info word: method `label`, message `length`, and capability
/// transfer `caps` count.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MessageInfo(u64);

impl MessageInfo {
    const LABEL_BITS: u64 = 32;
    const LENGTH_SHIFT: u64 = 32;
    const CAPS_SHIFT: u64 = 40;

    /// Build from a `label`, a message `length` (words), and a `caps` count.
    #[must_use]
    pub const fn new(label: u32, length: u8, caps: u8) -> Self {
        Self(
            (label as u64)
                | ((length as u64) << Self::LENGTH_SHIFT)
                | ((caps as u64) << Self::CAPS_SHIFT),
        )
    }

    /// Reinterpret a raw word (as delivered in a register).
    #[must_use]
    pub const fn from_bits(bits: u64) -> Self {
        Self(bits)
    }

    /// The raw word.
    #[must_use]
    pub const fn bits(self) -> u64 {
        self.0
    }

    /// The method label.
    #[must_use]
    pub const fn label(self) -> u32 {
        (self.0 & ((1 << Self::LABEL_BITS) - 1)) as u32
    }

    /// The number of message-register words used (clamped to [`MSG_REGISTERS`]).
    #[must_use]
    pub const fn length(self) -> u8 {
        let n = (self.0 >> Self::LENGTH_SHIFT) as u8;
        if (n as usize) > MSG_REGISTERS {
            MSG_REGISTERS as u8
        } else {
            n
        }
    }

    /// The number of capabilities to transfer with the message.
    #[must_use]
    pub const fn caps(self) -> u8 {
        (self.0 >> Self::CAPS_SHIFT) as u8
    }
}

// ------------------------------------------------------------- the syscall ABI
//
// ADR 0019 decision 6. Registers: `rax` = number in, error out (0 = success);
// `rdi` = capability slot in, badge out; `rsi` = `MessageInfo`; `rdx`, `r8`,
// `r9`, `r10` = message registers 0 to 3; `r12` = receive slot (`NO_SLOT` for
// none); `r13` = the slot of the capability to send, or the
// timeout in ticks for CallTimeout.

use crate::invoke::{InvokeError, Method};
use crate::object::ObjectKind;
use crate::space::{CapError, CapId};
use crate::Rights;

/// System-call numbers (in `rax`).
pub mod sys {
    /// Send a message through an endpoint; blocks until received.
    pub const SEND: u64 = 1;
    /// Receive a message from an endpoint; blocks until one arrives.
    pub const RECV: u64 = 2;
    /// Send, then wait for the reply; on a non-endpoint capability, invoke a
    /// kernel object method.
    pub const CALL: u64 = 3;
    /// Answer the caller in this thread's reply slot.
    pub const REPLY: u64 = 4;
    /// Reply, then receive, in one step.
    pub const REPLY_RECV: u64 = 5;
    /// Give up the processor.
    pub const YIELD: u64 = 6;
    /// End the calling thread.
    pub const EXIT: u64 = 7;
    /// Call an endpoint with a relative tick budget in r13 and no capabilities.
    pub const CALL_TIMEOUT: u64 = 8;
}

/// "No slot" in `r12` (receive slot): refuse an incoming capability.
pub const NO_SLOT: u64 = u64::MAX;

/// A system-call error, returned in `rax` as its [`code`](SysError::code).
/// One per `IpcError` and [`InvokeError`] variant, plus the syscall layer's own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u64)]
pub enum SysError {
    /// The endpoint capability lacks `SEND` or `RECV`.
    MissingRight = 1,
    /// A capability was sent through an endpoint capability without `GRANT`.
    NoGrant = 2,
    /// The message claims more capabilities than this operation accepts.
    TooManyCaps = 3,
    /// The slot naming the capability to send is empty.
    SourceEmpty = 4,
    /// A capability was sent but the receiver named no receive slot.
    NoReceiveSlot = 5,
    /// The receive slot is already occupied.
    ReceiveSlotFull = 6,
    /// `Reply` with no caller waiting in the reply slot.
    NoReplySlot = 7,
    /// `Recv` while still holding a caller in the reply slot.
    ReplySlotFull = 8,
    /// The thread this caller was waiting on for a reply exited.
    PeerExited = 9,
    /// The invoked capability is not of the method's target kind.
    WrongObject = 10,
    /// The invoked capability lacks a right the method requires.
    InsufficientRights = 11,
    /// A slot a method names is outside the capability space.
    CapOutOfRange = 12,
    /// A slot a method names is empty.
    CapEmpty = 13,
    /// A destination slot a method names is occupied.
    CapOccupied = 14,
    /// The requested rights would widen the source's.
    CapNotPermitted = 15,
    /// The Untyped region cannot satisfy a retype.
    OutOfMemory = 16,
    /// The operation is unavailable with these arguments or on this machine.
    Unsupported = 17,
    /// The slot the syscall names is null, empty, out of range or the wrong
    /// kind of capability for the operation.
    InvalidCap = 18,
    /// An unknown syscall number or method label, or malformed arguments.
    InvalidSyscall = 19,
    /// A revoke stopped after its budget of deletions with more to do; invoke
    /// it again to continue (ADR 0020).
    Again = 20,
    /// The endpoint the caller was blocked on was destroyed (ADR 0020).
    Revoked = 21,
    /// A frame or table mapping needs a page table that is not installed
    /// (ADR 0023).
    MissingTable = 22,
    /// The capability is already mapped, or the address already is.
    AlreadyMapped = 23,
    /// A bounded endpoint call ran out of ticks before a reply arrived.
    TimedOut = 24,
}

impl SysError {
    /// The value returned in `rax`.
    #[must_use]
    pub const fn code(self) -> u64 {
        self as u64
    }

    /// Decode a value from `rax` (`None` for 0, which is success, and for
    /// unknown codes).
    #[must_use]
    pub fn from_code(code: u64) -> Option<Self> {
        use SysError::*;
        Some(match code {
            1 => MissingRight,
            2 => NoGrant,
            3 => TooManyCaps,
            4 => SourceEmpty,
            5 => NoReceiveSlot,
            6 => ReceiveSlotFull,
            7 => NoReplySlot,
            8 => ReplySlotFull,
            9 => PeerExited,
            10 => WrongObject,
            11 => InsufficientRights,
            12 => CapOutOfRange,
            13 => CapEmpty,
            14 => CapOccupied,
            15 => CapNotPermitted,
            16 => OutOfMemory,
            17 => Unsupported,
            18 => InvalidCap,
            19 => InvalidSyscall,
            20 => Again,
            21 => Revoked,
            22 => MissingTable,
            23 => AlreadyMapped,
            24 => TimedOut,
            _ => return None,
        })
    }
}

impl From<CapError> for SysError {
    fn from(e: CapError) -> Self {
        match e {
            CapError::OutOfRange => SysError::CapOutOfRange,
            CapError::Empty => SysError::CapEmpty,
            CapError::Occupied => SysError::CapOccupied,
            CapError::NotPermitted => SysError::CapNotPermitted,
        }
    }
}

impl From<InvokeError> for SysError {
    fn from(e: InvokeError) -> Self {
        match e {
            InvokeError::WrongObject => SysError::WrongObject,
            InvokeError::InsufficientRights => SysError::InsufficientRights,
            InvokeError::Cap(c) => c.into(),
            InvokeError::OutOfMemory => SysError::OutOfMemory,
            InvokeError::Unsupported => SysError::Unsupported,
            InvokeError::Again => SysError::Again,
            InvokeError::MissingTable => SysError::MissingTable,
            InvokeError::AlreadyMapped => SysError::AlreadyMapped,
        }
    }
}

/// Method labels for a `Call` on a kernel object (not an endpoint).
pub mod label {
    /// CNode copy: `mr0` = src, `mr1` = dst, `mr2` = rights.
    pub const CNODE_COPY: u32 = 1;
    /// CNode mint: as copy, plus `mr3` = badge.
    pub const CNODE_MINT: u32 = 2;
    /// CNode move: `mr0` = src, `mr1` = dst.
    pub const CNODE_MOVE: u32 = 3;
    /// CNode delete: `mr0` = slot.
    pub const CNODE_DELETE: u32 = 4;
    /// Frame identify: no arguments; returns `mr0` = kind code, `mr1` = size.
    pub const FRAME_IDENTIFY: u32 = 5;
    /// Untyped retype: `mr0` = kind code, `mr1` = count (1), `mr2` = dst;
    /// for a CNode, `mr3` = its slot count (a power of two, at most 256).
    pub const UNTYPED_RETYPE: u32 = 6;
    /// Notification signal: `mr0` = bits.
    pub const NOTIFICATION_SIGNAL: u32 = 7;
    /// CNode revoke: `mr0` = slot. Fails with `Again` while descendants
    /// remain after its budget.
    pub const CNODE_REVOKE: u32 = 8;
    /// Untyped split: `mr0` = size in bytes (a whole number of pages),
    /// `mr1` = dst.
    pub const UNTYPED_SPLIT: u32 = 9;
    /// Address space map table: `mr0` = PageTable slot, `mr1` = vaddr.
    pub const ADDRESS_SPACE_MAP_TABLE: u32 = 10;
    /// Address space map frame: `mr0` = Frame slot, `mr1` = vaddr, `mr2` =
    /// rights.
    pub const ADDRESS_SPACE_MAP_FRAME: u32 = 11;
    /// Frame unmap: no arguments.
    pub const FRAME_UNMAP: u32 = 12;
    /// Thread configure: `mr0` = CNode slot, `mr1` = AddressSpace slot,
    /// `mr2` = entry, `mr3` = stack pointer.
    pub const THREAD_CONFIGURE: u32 = 13;
    /// Thread resume: no arguments.
    pub const THREAD_RESUME: u32 = 14;
    /// Thread suspend: no arguments.
    pub const THREAD_SUSPEND: u32 = 15;
    /// Make a DeviceFrame for one page of a DeviceRegion (`offset`, `dst`).
    pub const DEVICE_REGION_FRAME: u32 = 16;
    /// Read the byte at `offset` into an IoPort's range.
    pub const IO_PORT_READ: u32 = 17;
    /// Write a byte (`offset`, `value`) into an IoPort's range.
    pub const IO_PORT_WRITE: u32 = 18;
    /// Claim a PCI function (`untyped` slot, `function`, `dst`).
    pub const DEVICE_CLAIM: u32 = 19;
    /// Make a DeviceFrame for one page of a PciDevice's registers (`bar`,
    /// `offset`, `dst`).
    pub const PCI_DEVICE_FRAME: u32 = 20;
    /// Switch a PciDevice on (`mr0` = 1) or off (0).
    pub const PCI_DEVICE_SET: u32 = 21;
    /// Map the Frame in slot `mr0` at address `mr1` of a PciDevice's DMA
    /// window with `mr2` rights.
    pub const PCI_DEVICE_MAP_DMA: u32 = 22;
    /// Grant the claimed device's interrupt (`device`, `thread`, `cnode`, `dst`).
    pub const DEVICE_GRANT_INTERRUPT: u32 = 23;
    /// Rearm a consumed interrupt. No arguments.
    pub const INTERRUPT_REARM: u32 = 24;
}

/// The ABI code of an object kind.
#[must_use]
pub const fn kind_code(kind: ObjectKind) -> u64 {
    match kind {
        ObjectKind::Untyped => 0,
        ObjectKind::CNode => 1,
        ObjectKind::Frame => 2,
        ObjectKind::Endpoint => 3,
        ObjectKind::Notification => 4,
        ObjectKind::AddressSpace => 5,
        ObjectKind::Thread => 6,
        ObjectKind::PageTable => 7,
        ObjectKind::DeviceRegion => 8,
        ObjectKind::DeviceFrame => 9,
        ObjectKind::IoPort => 10,
        ObjectKind::DeviceControl => 11,
        ObjectKind::PciDevice => 12,
        ObjectKind::Interrupt => 13,
    }
}

/// The object kind for an ABI code.
#[must_use]
pub const fn kind_from_code(code: u64) -> Option<ObjectKind> {
    Some(match code {
        0 => ObjectKind::Untyped,
        1 => ObjectKind::CNode,
        2 => ObjectKind::Frame,
        3 => ObjectKind::Endpoint,
        4 => ObjectKind::Notification,
        5 => ObjectKind::AddressSpace,
        6 => ObjectKind::Thread,
        7 => ObjectKind::PageTable,
        8 => ObjectKind::DeviceRegion,
        9 => ObjectKind::DeviceFrame,
        10 => ObjectKind::IoPort,
        11 => ObjectKind::DeviceControl,
        12 => ObjectKind::PciDevice,
        13 => ObjectKind::Interrupt,
        _ => return None,
    })
}

/// A slot named by a task. Slot 0 is the null slot and is never valid, nor is
/// any id wider than a [`CapId`] ([`NO_SLOT`] included).
pub fn slot(raw: u64) -> Result<CapId, SysError> {
    match u32::try_from(raw) {
        Ok(0) | Err(_) => Err(SysError::InvalidCap),
        Ok(id) => Ok(CapId(id)),
    }
}

/// Rights named by a task: only defined bits.
fn rights(raw: u64) -> Result<Rights, SysError> {
    let bits = u32::try_from(raw).map_err(|_| SysError::InvalidSyscall)?;
    let r = Rights::from_bits_truncate(bits);
    if r.bits() == bits {
        Ok(r)
    } else {
        Err(SysError::InvalidSyscall)
    }
}

/// Decode a kernel-object method from a `Call`'s label and message registers.
/// Every slot it names passes [`slot`]; a retype must be of one Frame,
/// Endpoint or Notification.
pub fn decode_method(info: MessageInfo, mr: [u64; MSG_REGISTERS]) -> Result<Method, SysError> {
    let need = |n: u8| {
        if info.length() < n {
            Err(SysError::InvalidSyscall)
        } else {
            Ok(())
        }
    };
    Ok(match info.label() {
        label::CNODE_COPY => {
            need(3)?;
            Method::CNodeCopy {
                src: slot(mr[0])?,
                dst: slot(mr[1])?,
                rights: rights(mr[2])?,
            }
        }
        label::CNODE_MINT => {
            need(4)?;
            Method::CNodeMint {
                src: slot(mr[0])?,
                dst: slot(mr[1])?,
                rights: rights(mr[2])?,
                badge: mr[3],
            }
        }
        label::CNODE_MOVE => {
            need(2)?;
            Method::CNodeMove {
                src: slot(mr[0])?,
                dst: slot(mr[1])?,
            }
        }
        label::CNODE_DELETE => {
            need(1)?;
            Method::CNodeDelete { id: slot(mr[0])? }
        }
        label::CNODE_REVOKE => {
            need(1)?;
            Method::CNodeRevoke { id: slot(mr[0])? }
        }
        label::FRAME_IDENTIFY => Method::FrameIdentify,
        label::UNTYPED_RETYPE if mr[0] == kind_code(ObjectKind::CNode) => {
            need(4)?;
            let slots = mr[3];
            if mr[1] != 1 || !slots.is_power_of_two() || slots > crate::invoke::MAX_CNODE_SLOTS {
                return Err(SysError::Unsupported);
            }
            Method::UntypedRetypeCNode {
                slots,
                dst: slot(mr[2])?,
            }
        }
        label::UNTYPED_RETYPE => {
            need(3)?;
            let kind = kind_from_code(mr[0]).ok_or(SysError::InvalidSyscall)?;
            let fixed = matches!(
                kind,
                ObjectKind::Frame
                    | ObjectKind::Endpoint
                    | ObjectKind::Notification
                    | ObjectKind::PageTable
                    | ObjectKind::AddressSpace
                    | ObjectKind::Thread
            );
            if !fixed || mr[1] != 1 {
                return Err(SysError::Unsupported);
            }
            Method::UntypedRetype {
                kind,
                count: 1,
                dst: slot(mr[2])?,
            }
        }
        label::UNTYPED_SPLIT => {
            need(2)?;
            if mr[0] == 0 || !mr[0].is_multiple_of(crate::Untyped::CHILD_UNIT) {
                return Err(SysError::Unsupported);
            }
            Method::UntypedSplit {
                size: mr[0],
                dst: slot(mr[1])?,
            }
        }
        label::NOTIFICATION_SIGNAL => {
            need(1)?;
            Method::NotificationSignal { bits: mr[0] }
        }
        label::ADDRESS_SPACE_MAP_TABLE => {
            need(2)?;
            Method::AddressSpaceMapTable {
                table: slot(mr[0])?,
                vaddr: mr[1],
            }
        }
        label::ADDRESS_SPACE_MAP_FRAME => {
            need(3)?;
            Method::AddressSpaceMapFrame {
                frame: slot(mr[0])?,
                vaddr: mr[1],
                rights: rights(mr[2])?,
            }
        }
        label::FRAME_UNMAP => Method::FrameUnmap,
        label::THREAD_CONFIGURE => {
            need(4)?;
            Method::ThreadConfigure {
                cnode: slot(mr[0])?,
                space: slot(mr[1])?,
                entry: mr[2],
                stack: mr[3],
            }
        }
        label::THREAD_RESUME => Method::ThreadResume,
        label::THREAD_SUSPEND => Method::ThreadSuspend,
        label::IO_PORT_READ => {
            need(1)?;
            Method::IoPortRead { offset: mr[0] }
        }
        label::IO_PORT_WRITE => {
            need(2)?;
            Method::IoPortWrite {
                offset: mr[0],
                value: u8::try_from(mr[1]).map_err(|_| SysError::Unsupported)?,
            }
        }
        label::DEVICE_CLAIM => {
            need(3)?;
            Method::DeviceClaim {
                untyped: slot(mr[0])?,
                function: mr[1],
                dst: slot(mr[2])?,
            }
        }
        label::DEVICE_GRANT_INTERRUPT if info.caps() == 0 => {
            need(4)?;
            Method::DeviceGrantInterrupt {
                device: slot(mr[0])?,
                thread: slot(mr[1])?,
                cnode: slot(mr[2])?,
                dst: slot(mr[3])?,
            }
        }
        label::INTERRUPT_REARM if info.length() == 0 && info.caps() == 0 => Method::InterruptRearm,
        label::PCI_DEVICE_FRAME => {
            need(3)?;
            Method::PciDeviceFrame {
                bar: mr[0],
                offset: mr[1],
                dst: slot(mr[2])?,
            }
        }
        label::PCI_DEVICE_SET => {
            need(1)?;
            Method::PciDeviceSet {
                on: match mr[0] {
                    0 => false,
                    1 => true,
                    _ => return Err(SysError::Unsupported),
                },
            }
        }
        label::PCI_DEVICE_MAP_DMA => {
            need(3)?;
            Method::PciDeviceMapDma {
                frame: slot(mr[0])?,
                address: mr[1],
                rights: rights(mr[2])?,
            }
        }
        label::DEVICE_REGION_FRAME => {
            need(2)?;
            Method::DeviceRegionFrame {
                offset: mr[0],
                dst: slot(mr[1])?,
            }
        }
        _ => return Err(SysError::InvalidSyscall),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_fields() {
        let mi = MessageInfo::new(0xABCD, 3, 1);
        assert_eq!(mi.label(), 0xABCD);
        assert_eq!(mi.length(), 3);
        assert_eq!(mi.caps(), 1);
        assert_eq!(MessageInfo::from_bits(mi.bits()), mi);
    }

    #[test]
    fn length_is_clamped_to_capacity() {
        // A bogus over-long length is clamped, so decoders never read past the
        // register bank.
        let mi = MessageInfo::new(1, 200, 0);
        assert_eq!(mi.length() as usize, MSG_REGISTERS);
    }

    #[test]
    fn fields_are_independent() {
        let mi = MessageInfo::new(u32::MAX, 0, 0);
        assert_eq!(mi.label(), u32::MAX);
        assert_eq!(mi.length(), 0);
        assert_eq!(mi.caps(), 0);
    }

    // ---------------------------------------------------------------- syscall ABI

    const ALL_ERRORS: [SysError; 24] = [
        SysError::MissingRight,
        SysError::NoGrant,
        SysError::TooManyCaps,
        SysError::SourceEmpty,
        SysError::NoReceiveSlot,
        SysError::ReceiveSlotFull,
        SysError::NoReplySlot,
        SysError::ReplySlotFull,
        SysError::PeerExited,
        SysError::WrongObject,
        SysError::InsufficientRights,
        SysError::CapOutOfRange,
        SysError::CapEmpty,
        SysError::CapOccupied,
        SysError::CapNotPermitted,
        SysError::OutOfMemory,
        SysError::Unsupported,
        SysError::InvalidCap,
        SysError::InvalidSyscall,
        SysError::Again,
        SysError::Revoked,
        SysError::MissingTable,
        SysError::AlreadyMapped,
        SysError::TimedOut,
    ];

    fn msg(label: u32, length: u8, mr: [u64; MSG_REGISTERS]) -> Result<Method, SysError> {
        decode_method(MessageInfo::new(label, length, 0), mr)
    }

    #[test]
    fn error_codes_round_trip() {
        for (i, e) in ALL_ERRORS.iter().enumerate() {
            assert_eq!(e.code(), i as u64 + 1);
            assert_eq!(SysError::from_code(e.code()), Some(*e));
        }
        assert_eq!(SysError::from_code(0), None);
        assert_eq!(SysError::from_code(25), None);
    }

    #[test]
    fn slot_zero_and_wide_slots_are_invalid_cap() {
        assert_eq!(slot(0), Err(SysError::InvalidCap));
        assert_eq!(slot(1 << 32), Err(SysError::InvalidCap));
        assert_eq!(slot(NO_SLOT), Err(SysError::InvalidCap));
        assert_eq!(slot(5), Ok(CapId(5)));
    }

    #[test]
    fn decodes_each_method() {
        let rw = u64::from((Rights::READ | Rights::WRITE).bits());
        assert_eq!(
            msg(label::CNODE_COPY, 3, [4, 5, rw, 0]),
            Ok(Method::CNodeCopy {
                src: CapId(4),
                dst: CapId(5),
                rights: Rights::READ | Rights::WRITE
            })
        );
        assert_eq!(
            msg(label::CNODE_MINT, 4, [4, 5, rw, 9]),
            Ok(Method::CNodeMint {
                src: CapId(4),
                dst: CapId(5),
                rights: Rights::READ | Rights::WRITE,
                badge: 9
            })
        );
        assert_eq!(
            msg(label::CNODE_MOVE, 2, [4, 5, 0, 0]),
            Ok(Method::CNodeMove {
                src: CapId(4),
                dst: CapId(5)
            })
        );
        assert_eq!(
            msg(label::CNODE_DELETE, 1, [4, 0, 0, 0]),
            Ok(Method::CNodeDelete { id: CapId(4) })
        );
        assert_eq!(
            msg(label::CNODE_REVOKE, 1, [4, 0, 0, 0]),
            Ok(Method::CNodeRevoke { id: CapId(4) })
        );
        assert_eq!(
            msg(label::FRAME_IDENTIFY, 0, [0; 4]),
            Ok(Method::FrameIdentify)
        );
        assert_eq!(
            msg(
                label::UNTYPED_RETYPE,
                3,
                [kind_code(ObjectKind::Notification), 1, 4, 0]
            ),
            Ok(Method::UntypedRetype {
                kind: ObjectKind::Notification,
                count: 1,
                dst: CapId(4)
            })
        );
        assert_eq!(
            msg(label::NOTIFICATION_SIGNAL, 1, [0b101, 0, 0, 0]),
            Ok(Method::NotificationSignal { bits: 0b101 })
        );
        assert_eq!(
            msg(label::UNTYPED_SPLIT, 2, [0x2000, 4, 0, 0]),
            Ok(Method::UntypedSplit {
                size: 0x2000,
                dst: CapId(4)
            })
        );
        assert_eq!(
            msg(label::ADDRESS_SPACE_MAP_TABLE, 2, [4, 0x4000_0000, 0, 0]),
            Ok(Method::AddressSpaceMapTable {
                table: CapId(4),
                vaddr: 0x4000_0000
            })
        );
        assert_eq!(
            msg(label::ADDRESS_SPACE_MAP_FRAME, 3, [4, 0x4000_0000, rw, 0]),
            Ok(Method::AddressSpaceMapFrame {
                frame: CapId(4),
                vaddr: 0x4000_0000,
                rights: Rights::READ | Rights::WRITE
            })
        );
        assert_eq!(msg(label::FRAME_UNMAP, 0, [0; 4]), Ok(Method::FrameUnmap));
        assert_eq!(
            msg(label::THREAD_CONFIGURE, 4, [1, 5, 0x40_0000, 0x7000]),
            Ok(Method::ThreadConfigure {
                cnode: CapId(1),
                space: CapId(5),
                entry: 0x40_0000,
                stack: 0x7000
            })
        );
        assert_eq!(
            msg(label::THREAD_RESUME, 0, [0; 4]),
            Ok(Method::ThreadResume)
        );
        assert_eq!(
            msg(label::THREAD_SUSPEND, 0, [0; 4]),
            Ok(Method::ThreadSuspend)
        );
        for size in [0, 0x1800] {
            assert_eq!(
                msg(label::UNTYPED_SPLIT, 2, [size, 4, 0, 0]),
                Err(SysError::Unsupported)
            );
        }
    }

    #[test]
    fn kind_codes_round_trip() {
        for code in 0..14 {
            let kind = kind_from_code(code).unwrap();
            assert_eq!(kind_code(kind), code);
        }
        assert_eq!(kind_from_code(14), None);
    }

    #[test]
    fn interrupts_are_granted_only_by_device_control() {
        use crate::{Capability, ObjectRef, Rights};
        let grant = msg(label::DEVICE_GRANT_INTERRUPT, 4, [1, 2, 3, 4]).unwrap();
        let cap = |kind, rights| Capability::new(ObjectRef::new(kind, 0), rights);
        assert!(grant
            .authorize(&cap(ObjectKind::DeviceControl, Rights::WRITE))
            .is_ok());
        assert!(grant
            .authorize(&cap(ObjectKind::PciDevice, Rights::ALL))
            .is_err());
        assert!(grant
            .authorize(&cap(ObjectKind::DeviceControl, Rights::READ))
            .is_err());
        assert_eq!(
            msg(label::DEVICE_GRANT_INTERRUPT, 4, [1, 2, 3, 0]),
            Err(SysError::InvalidCap)
        );
        assert_eq!(
            msg(label::DEVICE_GRANT_INTERRUPT, 3, [1, 2, 3, 4]),
            Err(SysError::InvalidSyscall)
        );
        let rearm = msg(label::INTERRUPT_REARM, 0, [0; 4]).unwrap();
        assert!(rearm
            .authorize(&cap(ObjectKind::Interrupt, Rights::RECV))
            .is_ok());
        assert!(rearm
            .authorize(&cap(ObjectKind::Notification, Rights::ALL))
            .is_err());
        assert_eq!(
            msg(label::INTERRUPT_REARM, 1, [0; 4]),
            Err(SysError::InvalidSyscall)
        );
        let kind = ObjectKind::Interrupt;
        assert_eq!(kind.fixed_layout(), None);
        assert_eq!(
            msg(label::UNTYPED_RETYPE, 3, [kind_code(kind), 1, 4, 0]),
            Err(SysError::Unsupported)
        );
    }

    #[test]
    fn decodes_the_device_methods() {
        assert_eq!(
            msg(label::DEVICE_CLAIM, 3, [4, 24, 5, 0]),
            Ok(Method::DeviceClaim {
                untyped: CapId(4),
                function: 24,
                dst: CapId(5),
            })
        );
        assert_eq!(
            msg(label::PCI_DEVICE_FRAME, 3, [1, 0x1000, 6, 0]),
            Ok(Method::PciDeviceFrame {
                bar: 1,
                offset: 0x1000,
                dst: CapId(6),
            })
        );
        assert_eq!(
            msg(label::PCI_DEVICE_SET, 1, [1, 0, 0, 0]),
            Ok(Method::PciDeviceSet { on: true })
        );
        assert_eq!(
            msg(label::PCI_DEVICE_SET, 1, [2, 0, 0, 0]),
            Err(SysError::Unsupported)
        );
    }

    #[test]
    fn unknown_label_is_invalid_syscall() {
        assert_eq!(msg(0, 4, [0; 4]), Err(SysError::InvalidSyscall));
        assert_eq!(msg(25, 4, [0; 4]), Err(SysError::InvalidSyscall));
    }

    #[test]
    fn short_message_is_invalid_syscall() {
        assert_eq!(
            msg(label::CNODE_COPY, 2, [4, 5, 1, 0]),
            Err(SysError::InvalidSyscall)
        );
    }

    #[test]
    fn unknown_rights_bits_are_invalid_syscall() {
        assert_eq!(
            msg(label::CNODE_COPY, 3, [4, 5, 1 << 8, 0]),
            Err(SysError::InvalidSyscall)
        );
        assert_eq!(
            msg(label::CNODE_COPY, 3, [4, 5, 1 << 40, 0]),
            Err(SysError::InvalidSyscall)
        );
    }

    #[test]
    fn retype_decodes_a_cnode_with_its_slot_count() {
        let cnode = kind_code(ObjectKind::CNode);
        assert_eq!(
            msg(label::UNTYPED_RETYPE, 4, [cnode, 1, 4, 16]),
            Ok(Method::UntypedRetypeCNode {
                slots: 16,
                dst: CapId(4)
            })
        );
        for (count, slots) in [(1, 0), (1, 12), (1, 512), (2, 16)] {
            assert_eq!(
                msg(label::UNTYPED_RETYPE, 4, [cnode, count, 4, slots]),
                Err(SysError::Unsupported)
            );
        }
        assert_eq!(
            msg(label::UNTYPED_RETYPE, 3, [cnode, 1, 4, 16]),
            Err(SysError::InvalidSyscall),
            "a CNode needs its slot count"
        );
    }

    #[test]
    fn retype_refuses_variable_kinds_and_counts() {
        let untyped = kind_code(ObjectKind::Untyped);
        let note = kind_code(ObjectKind::Notification);
        assert_eq!(
            msg(label::UNTYPED_RETYPE, 3, [untyped, 1, 4, 0]),
            Err(SysError::Unsupported)
        );
        assert_eq!(
            msg(label::UNTYPED_RETYPE, 3, [note, 2, 4, 0]),
            Err(SysError::Unsupported)
        );
        assert_eq!(
            msg(label::UNTYPED_RETYPE, 3, [99, 1, 4, 0]),
            Err(SysError::InvalidSyscall)
        );
    }

    #[test]
    fn method_slots_refuse_null() {
        assert_eq!(
            msg(label::CNODE_COPY, 3, [0, 5, 1, 0]),
            Err(SysError::InvalidCap)
        );
        assert_eq!(
            msg(
                label::UNTYPED_RETYPE,
                3,
                [kind_code(ObjectKind::Frame), 1, 0, 0]
            ),
            Err(SysError::InvalidCap)
        );
    }

    #[test]
    fn invoke_errors_map() {
        assert_eq!(
            SysError::from(InvokeError::Cap(CapError::Empty)),
            SysError::CapEmpty
        );
        assert_eq!(
            SysError::from(InvokeError::Cap(CapError::OutOfRange)),
            SysError::CapOutOfRange
        );
        assert_eq!(
            SysError::from(InvokeError::WrongObject),
            SysError::WrongObject
        );
        assert_eq!(
            SysError::from(InvokeError::OutOfMemory),
            SysError::OutOfMemory
        );
        assert_eq!(SysError::from(InvokeError::Again), SysError::Again);
    }

    #[test]
    fn device_kinds_have_codes_and_cannot_be_retyped() {
        for (kind, code) in [(ObjectKind::DeviceRegion, 8), (ObjectKind::DeviceFrame, 9)] {
            assert_eq!(kind_code(kind), code);
            assert_eq!(kind_from_code(code), Some(kind));
            assert_eq!(kind.fixed_layout(), None);
            let retype = msg(label::UNTYPED_RETYPE, 3, [code, 1, 4, 0]);
            assert_eq!(retype, Err(SysError::Unsupported));
        }
    }

    #[test]
    fn decodes_a_device_frame_request() {
        assert_eq!(
            msg(label::DEVICE_REGION_FRAME, 2, [0x8000, 4, 0, 0]),
            Ok(Method::DeviceRegionFrame {
                offset: 0x8000,
                dst: CapId(4)
            })
        );
        assert_eq!(
            msg(label::DEVICE_REGION_FRAME, 1, [0, 0, 0, 0]),
            Err(SysError::InvalidSyscall)
        );
    }

    #[test]
    fn decodes_port_access_a_byte_at_a_time() {
        assert_eq!(
            msg(label::IO_PORT_READ, 1, [5, 0, 0, 0]),
            Ok(Method::IoPortRead { offset: 5 })
        );
        assert_eq!(
            msg(label::IO_PORT_WRITE, 2, [0, 0x41, 0, 0]),
            Ok(Method::IoPortWrite {
                offset: 0,
                value: 0x41
            })
        );
        assert_eq!(
            msg(label::IO_PORT_WRITE, 2, [0, 0x100, 0, 0]),
            Err(SysError::Unsupported)
        );
        assert_eq!(kind_code(ObjectKind::IoPort), 10);
        let retype = msg(label::UNTYPED_RETYPE, 3, [10, 1, 4, 0]);
        assert_eq!(retype, Err(SysError::Unsupported));
    }
}
