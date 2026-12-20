//! Kernel object invocation (#57, #82): the methods a capability names, and
//! the path a ring-3 `Call` on a non-endpoint capability takes
//! ([ADR 0016](../../docs/adr/0016-capability-implementation.md),
//! [ADR 0019](../../docs/adr/0019-first-user-task.md) decision 6).

use ::ipc::Ipc;
use capability::abi::kind_code;
use capability::{
    cnode_bytes, mdb, slot_align, CapError, CapId, InvokeError, InvokeOk, IoRange, Method,
    ObjectKind, ObjectRef, SlotStore, SysError, MSG_REGISTERS,
};
use sched::ThreadId;

use crate::cspace::{self, Registry};

/// The kernel-side capability invocation entry (#57): resolve the invoked
/// capability in CNode `cnode` of the registry, authorize it (kind + rights),
/// then perform the method's effect. Every change to a slot goes through the
/// mapping database (ADR 0020): a copy, a mint and a retyped object become
/// children of the capability they came from, and a delete or revoke
/// destroys each object whose last capability it removes. Call with `IPC`
/// and `CSPACES` held (`ipc::with_caps`).
///
/// A CNode method addresses two CNodes: a `src` slot is in the acting CNode
/// `cnode`, and a `dst` slot, or the slot a delete or revoke names, is in the
/// CNode the invoked capability names (ADR 0023).
pub fn invoke(
    ipc: &mut Ipc,
    reg: &mut Registry,
    cnode: u16,
    invoked: CapId,
    method: Method,
    hhdm: u64,
) -> Result<InvokeOk, InvokeError> {
    use capability::{Capability, Mapping, ObjectRef, Rights, Untyped};

    let slot = |reg: &Registry, id| reg.slot_in(cnode, id).map_err(InvokeError::Cap);
    let at = slot(reg, invoked)?;
    let cap = reg.cap(at).map_err(InvokeError::Cap)?;
    method.authorize(&cap)?;
    // The CNode a CNode method's destination slots are in.
    let target = |reg: &Registry, id| {
        let c = reg.index_of(cap.object).ok_or(InvokeError::Unsupported)?;
        reg.slot_in(c, id).map_err(InvokeError::Cap)
    };

    match method {
        Method::IoPortRead { offset } => {
            let port = port(cap.object, offset)?;
            Ok(InvokeOk::Byte(hal::com2::read(port)))
        }
        Method::IoPortWrite { offset, value } => {
            let port = port(cap.object, offset)?;
            hal::com2::write(port, value);
            Ok(InvokeOk::Done)
        }
        Method::DeviceClaim {
            untyped,
            function,
            dst,
        } => {
            let from = slot(reg, untyped)?;
            let ut_cap = reg
                .entry(from)
                .ok_or(InvokeError::Cap(CapError::Empty))?
                .cap;
            if ut_cap.object.kind != ObjectKind::Untyped {
                return Err(InvokeError::WrongObject);
            }
            if !ut_cap.allows(Rights::RETYPE) {
                return Err(InvokeError::InsufficientRights);
            }
            let dst = slot(reg, dst)?;
            if reg.get(dst).is_some() {
                return Err(InvokeError::Cap(CapError::Occupied));
            }
            let claim = crate::device::check(reg, function).ok_or(InvokeError::Unsupported)?;
            let mut ut = hal::object::load_untyped(ut_cap.object, hhdm);
            let page = hal::paging::PAGE;
            let size = crate::device::TABLE_PAGES * page;
            let base = hal::object::retype(&mut ut, size, page, 1, hhdm)
                .ok_or(InvokeError::OutOfMemory)?;
            let obj = ObjectRef::new(ObjectKind::PciDevice, base);
            // A refusal leaves the Untyped as it was.
            crate::device::claim(obj, claim).ok_or(InvokeError::Unsupported)?;
            hal::object::store_untyped(ut_cap.object, hhdm, ut);
            if let Err(e) = mdb::insert_child(reg, from, dst, Capability::new(obj, Rights::ALL)) {
                crate::device::release(obj);
                return Err(InvokeError::Cap(e.into()));
            }
            Ok(InvokeOk::Created(obj))
        }
        Method::PciDeviceFrame { bar, offset, dst } => {
            let dst = slot(reg, dst)?;
            if reg.get(dst).is_some() {
                return Err(InvokeError::Cap(CapError::Occupied));
            }
            let phys =
                crate::device::page(cap.object, bar, offset).ok_or(InvokeError::Unsupported)?;
            let obj = ObjectRef::new(ObjectKind::DeviceFrame, phys);
            // Registers: never executable.
            let rights = Rights::READ | Rights::WRITE | Rights::MAP;
            mdb::insert_child(reg, at, dst, Capability::new(obj, rights))
                .map_err(|e| InvokeError::Cap(e.into()))?;
            Ok(InvokeOk::Created(obj))
        }
        Method::PciDeviceSet { on } => {
            if !on {
                crate::ipc::driver_irq::destroyed(ipc, cap.object);
            }
            crate::device::set(cap.object, on).ok_or(InvokeError::Unsupported)?;
            Ok(InvokeOk::Done)
        }
        Method::PciDeviceMapDma {
            frame,
            address,
            rights,
        } => {
            let f = slot(reg, frame)?;
            let mut e = reg.entry(f).ok_or(InvokeError::Cap(CapError::Empty))?;
            if e.cap.object.kind != ObjectKind::Frame {
                return Err(InvokeError::WrongObject);
            }
            if !e.cap.allows(rights) || !crate::device::dma_rights(rights) {
                return Err(InvokeError::Cap(CapError::NotPermitted));
            }
            if mapped(&e.cap) {
                return Err(InvokeError::AlreadyMapped);
            }
            let write = rights.contains(Rights::WRITE);
            let m = crate::device::map_dma(cap.object, address, e.cap.object.phys, write).map_err(
                |e| match e {
                    crate::device::MapError::Address => InvokeError::Unsupported,
                    crate::device::MapError::Occupied => InvokeError::AlreadyMapped,
                },
            )?;
            e.cap.badge = m.pack();
            reg.set(f, Some(e));
            Ok(InvokeOk::Done)
        }
        Method::DeviceRegionFrame { offset, dst } => {
            let dst = slot(reg, dst)?;
            if reg.get(dst).is_some() {
                return Err(InvokeError::Cap(CapError::Occupied));
            }
            let phys = crate::pci::page(cap.object, offset).ok_or(InvokeError::Unsupported)?;
            let obj = ObjectRef::new(ObjectKind::DeviceFrame, phys);
            // Never more than this: copies can only narrow it (ADR 0025).
            let cap = Capability::new(obj, Rights::READ | Rights::MAP);
            mdb::insert_child(reg, at, dst, cap).map_err(|e| InvokeError::Cap(e.into()))?;
            Ok(InvokeOk::Created(obj))
        }
        Method::CNodeCopy { src, dst, rights } => {
            let (src, dst) = (slot(reg, src)?, target(reg, dst)?);
            cspace::copy(reg, src, dst, rights).map_err(InvokeError::Cap)?;
            Ok(InvokeOk::Done)
        }
        Method::CNodeMint {
            src,
            dst,
            rights,
            badge,
        } => {
            let (src, dst) = (slot(reg, src)?, target(reg, dst)?);
            cspace::mint(reg, src, dst, rights, badge).map_err(InvokeError::Cap)?;
            Ok(InvokeOk::Done)
        }
        Method::CNodeMove { src, dst } => {
            let (src, dst) = (slot(reg, src)?, target(reg, dst)?);
            if reg.cap(src).map_err(InvokeError::Cap)?.object.kind == ObjectKind::Interrupt {
                return Err(InvokeError::Cap(CapError::NotPermitted));
            }
            mdb::move_entry(reg, src, dst).map_err(|e| InvokeError::Cap(e.into()))?;
            Ok(InvokeOk::Done)
        }
        Method::CNodeDelete { id } => {
            let id = target(reg, id)?;
            cspace::delete(ipc, reg, id).map_err(InvokeError::Cap)?;
            Ok(InvokeOk::Done)
        }
        Method::CNodeRevoke { id } => {
            let id = target(reg, id)?;
            if cspace::revoke(ipc, reg, id).map_err(InvokeError::Cap)? {
                Ok(InvokeOk::Done)
            } else {
                Err(InvokeError::Again)
            }
        }
        Method::FrameIdentify => Ok(InvokeOk::Phys(cap.object.phys)),
        Method::DeviceGrantInterrupt {
            device,
            thread,
            cnode,
            dst,
        } => {
            let writable = |id, kind| {
                let at = slot(reg, id)?;
                let cap = reg.cap(at).map_err(InvokeError::Cap)?;
                if cap.object.kind != kind {
                    return Err(InvokeError::WrongObject);
                }
                if !cap.allows(Rights::WRITE) {
                    return Err(InvokeError::InsufficientRights);
                }
                Ok((at, cap.object))
            };
            let (parent, _) = writable(device, ObjectKind::PciDevice)?;
            let (_, thread) = writable(thread, ObjectKind::Thread)?;
            let (_, cnode) = writable(cnode, ObjectKind::CNode)?;
            let owner = crate::thread::of_object(thread).ok_or(InvokeError::Unsupported)?;
            let target = reg.index_of(cnode).ok_or(InvokeError::Unsupported)?;
            let dst = reg.slot_in(target, dst).map_err(InvokeError::Cap)?;
            crate::ipc::driver_irq::grant(reg, parent, owner, dst)?;
            Ok(InvokeOk::Done)
        }
        Method::InterruptRearm => {
            let me = crate::SCHED
                .lock()
                .current()
                .ok_or(InvokeError::Unsupported)?;
            crate::ipc::driver_irq::rearm(me)?;
            Ok(InvokeOk::Done)
        }
        Method::NotificationSignal { bits } => {
            crate::ipc::signal(ipc, cap.object, bits);
            Ok(InvokeOk::Done)
        }
        Method::UntypedRetype { kind, count, dst } => {
            let (size, align) = kind.fixed_layout().ok_or(InvokeError::Unsupported)?;
            // Check the destination before taking any memory: a refused retype
            // must leave the Untyped as it was.
            let dst = slot(reg, dst)?;
            if reg.get(dst).is_some() {
                return Err(InvokeError::Cap(CapError::Occupied));
            }
            let space = kind == ObjectKind::AddressSpace;
            let thread = kind == ObjectKind::Thread;
            if (space || thread) && count != 1 {
                return Err(InvokeError::Unsupported);
            }
            if (space && !crate::vspace::has_free())
                || (thread && !crate::thread::has_free_object_slot())
            {
                return Err(InvokeError::OutOfMemory);
            }
            // The Untyped capability points at its control block (an `Untyped`).
            let mut ut = hal::object::load_untyped(cap.object, hhdm);
            let base = hal::object::retype(&mut ut, size, align, count, hhdm)
                .ok_or(InvokeError::OutOfMemory)?;
            let obj = ObjectRef::new(kind, base);
            // A Thread's memory becomes a slot's kernel stack; if that fails
            // the Untyped is left as it was.
            if thread && crate::thread::bind_object(obj).is_none() {
                return Err(InvokeError::OutOfMemory);
            }
            hal::object::store_untyped(cap.object, hhdm, ut);
            if space {
                // A new address space has the kernel half, and an ASID.
                hal::cpu::without_interrupts(|| {
                    let kernel = crate::KERNEL_SPACE.lock();
                    let kernel = kernel.as_ref().expect("invoke: the kernel space");
                    hal::vspace::init_root(obj, kernel, hhdm);
                });
                crate::vspace::alloc(obj).expect("invoke: an ASID was free");
            }
            mdb::insert_child(reg, at, dst, Capability::new(obj, Rights::ALL))
                .map_err(|e| InvokeError::Cap(e.into()))?;
            Ok(InvokeOk::Created(obj))
        }
        Method::UntypedRetypeCNode { slots, dst } => {
            let dst = slot(reg, dst)?;
            if reg.get(dst).is_some() {
                return Err(InvokeError::Cap(CapError::Occupied));
            }
            // Refuse before taking memory: a full registry cannot hold it.
            if reg.is_full() {
                return Err(InvokeError::OutOfMemory);
            }
            let slots = usize::try_from(slots).map_err(|_| InvokeError::Unsupported)?;
            let mut ut = hal::object::load_untyped(cap.object, hhdm);
            let (size, align) = (cnode_bytes(slots) as u64, slot_align() as u64);
            let base = hal::object::retype(&mut ut, size, align, 1, hhdm)
                .ok_or(InvokeError::OutOfMemory)?;
            hal::object::store_untyped(cap.object, hhdm, ut);
            let obj = ObjectRef::new(ObjectKind::CNode, base);
            let space = hal::object::cnode_cap_space(obj, slots, hhdm);
            let c = reg
                .register(obj, space)
                .expect("invoke: the registry had room");
            if let Err(e) = mdb::insert_child(reg, at, dst, Capability::new(obj, Rights::ALL)) {
                cspace::clear(ipc, reg, c);
                return Err(InvokeError::Cap(e.into()));
            }
            Ok(InvokeOk::Created(obj))
        }
        Method::AddressSpaceMapTable { table, vaddr } => {
            let t = slot(reg, table)?;
            let mut e = reg.entry(t).ok_or(InvokeError::Cap(CapError::Empty))?;
            if e.cap.object.kind != ObjectKind::PageTable {
                return Err(InvokeError::WrongObject);
            }
            if crate::vspace::mapping(&e.cap).is_some() {
                return Err(InvokeError::AlreadyMapped);
            }
            let (asid, generation) =
                crate::vspace::of(cap.object).ok_or(InvokeError::Unsupported)?;
            let level = hal::vspace::install_table(cap.object, vaddr, e.cap.object, hhdm)
                .map_err(vspace_error)?;
            let m = Mapping {
                asid,
                generation,
                vpn: vaddr >> 12,
                level,
            };
            e.cap.badge = m.pack().expect("invoke: a user-half mapping packs");
            reg.set(t, Some(e));
            Ok(InvokeOk::Done)
        }
        Method::AddressSpaceMapFrame {
            frame,
            vaddr,
            rights,
        } => {
            let f = slot(reg, frame)?;
            let mut e = reg.entry(f).ok_or(InvokeError::Cap(CapError::Empty))?;
            let device = e.cap.object.kind == ObjectKind::DeviceFrame;
            if !device && e.cap.object.kind != ObjectKind::Frame {
                return Err(InvokeError::WrongObject);
            }
            // Within the frame capability's rights, readable, and never both
            // writable and executable (ADR 0012).
            let wx = Rights::WRITE | Rights::EXECUTE;
            if !e.cap.allows(rights) || !rights.contains(Rights::READ) || rights.contains(wx) {
                return Err(InvokeError::Cap(CapError::NotPermitted));
            }
            if mapped(&e.cap) {
                return Err(InvokeError::AlreadyMapped);
            }
            let (asid, generation) =
                crate::vspace::of(cap.object).ok_or(InvokeError::Unsupported)?;
            let mut flags = hal::paging::Flags::empty();
            if device {
                // Device registers are never cached.
                flags = flags
                    .union(hal::paging::Flags::NO_CACHE)
                    .union(hal::paging::Flags::WRITE_THROUGH);
            }
            if rights.contains(Rights::WRITE) {
                flags = flags.union(hal::paging::Flags::WRITABLE);
            }
            if !rights.contains(Rights::EXECUTE) {
                flags = flags.union(hal::paging::Flags::NO_EXECUTE);
            }
            hal::vspace::map_frame(cap.object, vaddr, e.cap.object, flags, hhdm)
                .map_err(vspace_error)?;
            let m = Mapping {
                asid,
                generation,
                vpn: vaddr >> 12,
                level: 0,
            };
            e.cap.badge = m.pack().expect("invoke: a user-half mapping packs");
            reg.set(f, Some(e));
            Ok(InvokeOk::Done)
        }
        Method::FrameUnmap => {
            crate::vspace::unmap(&cap, hhdm);
            crate::device::unmap_dma(&cap);
            let mut e = reg.entry(at).expect("invoke: the invoked capability");
            e.cap.badge = 0;
            reg.set(at, Some(e));
            Ok(InvokeOk::Done)
        }
        Method::ThreadConfigure {
            cnode,
            space,
            entry,
            stack,
        } => {
            let t = crate::thread::of_object(cap.object).ok_or(InvokeError::Unsupported)?;
            if crate::thread::is_running(t) {
                return Err(InvokeError::Unsupported);
            }
            let cn = reg.cap(slot(reg, cnode)?).map_err(InvokeError::Cap)?;
            let sp = reg.cap(slot(reg, space)?).map_err(InvokeError::Cap)?;
            if cn.object.kind != ObjectKind::CNode
                || sp.object.kind != ObjectKind::AddressSpace
                || crate::vspace::of(sp.object).is_none()
            {
                return Err(InvokeError::WrongObject);
            }
            let c = reg.index_of(cn.object).ok_or(InvokeError::WrongObject)?;
            // Both must be user addresses, so the first entry to ring 3 is
            // canonical.
            let top = hal::paging::USER_TOP;
            if entry >= top || stack > top {
                return Err(InvokeError::Unsupported);
            }
            reg.attach(t, c);
            crate::thread::configure(t, sp.object, entry, stack);
            Ok(InvokeOk::Done)
        }
        Method::ThreadResume => {
            let t = crate::thread::of_object(cap.object).ok_or(InvokeError::Unsupported)?;
            if crate::thread::resume(t) {
                Ok(InvokeOk::Done)
            } else {
                Err(InvokeError::Unsupported)
            }
        }
        Method::ThreadSuspend => {
            let t = crate::thread::of_object(cap.object).ok_or(InvokeError::Unsupported)?;
            crate::thread::stop(ipc, t);
            Ok(InvokeOk::Done)
        }
        Method::UntypedSplit { size, dst } => {
            let dst = slot(reg, dst)?;
            if reg.get(dst).is_some() {
                return Err(InvokeError::Cap(CapError::Occupied));
            }
            let unit = Untyped::CHILD_UNIT;
            let mut ut = hal::object::load_untyped(cap.object, hhdm);
            let base = hal::object::retype(&mut ut, size, unit, 1, hhdm)
                .ok_or(InvokeError::OutOfMemory)?;
            let child = Untyped::child(base, size).ok_or(InvokeError::Unsupported)?;
            hal::object::store_untyped(cap.object, hhdm, ut);
            // The child's control block heads its own storage.
            let obj = ObjectRef::new(ObjectKind::Untyped, base);
            hal::object::store_untyped(obj, hhdm, child);
            mdb::insert_child(reg, at, dst, Capability::new(obj, Rights::ALL))
                .map_err(|e| InvokeError::Cap(e.into()))?;
            Ok(InvokeOk::Created(obj))
        }
    }
}

/// A mapping refusal as an invocation error.
fn vspace_error(e: hal::vspace::VspaceError) -> InvokeError {
    match e {
        hal::vspace::VspaceError::MissingTable => InvokeError::MissingTable,
        hal::vspace::VspaceError::AlreadyMapped => InvokeError::AlreadyMapped,
        hal::vspace::VspaceError::BadAddress => InvokeError::Unsupported,
    }
}

/// The port `offset` into IoPort `object`'s range.
fn port(object: ObjectRef, offset: u64) -> Result<u16, InvokeError> {
    IoRange::unpack(object.phys)
        .port(offset)
        .ok_or(InvokeError::Unsupported)
}

/// Invoke `method` on the capability in slot `slot` of thread `t`'s capability
/// space, for a ring-3 `Call`. Returns the result words for the message
/// registers. No physical address is ever returned: a retype answers only
/// success, and identifying a frame gives its kind and size.
///
/// # Errors
/// [`SysError::InvalidCap`] if the slot itself is empty or out of range (as
/// for IPC); `Unsupported` for a CNode other than the task's own; otherwise
/// the method's own error.
pub fn invoke_current(
    t: ThreadId,
    slot: CapId,
    method: Method,
) -> Result<[u64; MSG_REGISTERS], SysError> {
    let hhdm = crate::ipc::hhdm();
    crate::ipc::with_caps(|ipc, reg| {
        let c = reg.of(t).ok_or(SysError::InvalidCap)?;
        let cap = reg.lookup(t, slot).map_err(|_| SysError::InvalidCap)?;
        method.authorize(&cap)?;
        Ok(match invoke(ipc, reg, c, slot, method, hhdm)? {
            InvokeOk::Done | InvokeOk::Created(_) => [0; MSG_REGISTERS],
            InvokeOk::Byte(b) => [u64::from(b), 0, 0, 0],
            InvokeOk::Phys(_) => [kind_code(ObjectKind::Frame), hal::paging::PAGE, 0, 0],
        })
    })
}

/// Whether a Frame capability is already mapped, for the CPU or for a device.
fn mapped(cap: &capability::Capability<ObjectRef>) -> bool {
    crate::vspace::mapping(cap).is_some() || crate::device::dma_mapping(cap).is_some()
}
