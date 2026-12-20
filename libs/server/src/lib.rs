#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! The server runtime (M5): the receive loop every server runs, slot
//! allocation, and building a program's address space from Untyped memory.
//!
//! The logic reaches the kernel only through [`Endpoint`] and [`Kernel`], so
//! it is host-tested; on bare metal, `Port` and `Syscalls` implement them
//! with real system calls.

pub mod serial;

#[cfg(test)]
mod tests;

#[cfg(target_os = "none")]
mod real;
#[cfg(target_os = "none")]
pub use real::{Port, Syscalls};

use capability::abi::{kind_code, label, SysError};
use capability::{MessageInfo, ObjectKind, Rights, MSG_REGISTERS};

/// A message a server received.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Request {
    /// The sender's badge: who is asking.
    pub badge: u64,
    /// Label, length and capability count.
    pub info: MessageInfo,
    /// The message registers.
    pub mr: [u64; MSG_REGISTERS],
}

/// A server's answer.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Reply {
    /// Label and length.
    pub info: MessageInfo,
    /// The message registers.
    pub mr: [u64; MSG_REGISTERS],
}

impl Reply {
    /// A reply of four words, with label 0.
    #[must_use]
    pub fn words(mr: [u64; MSG_REGISTERS]) -> Self {
        Self {
            info: MessageInfo::new(0, MSG_REGISTERS as u8, 0),
            mr,
        }
    }
}

/// The endpoint a server receives on.
pub trait Endpoint {
    /// Wait for a request.
    ///
    /// # Errors
    /// The kernel's.
    fn recv(&mut self) -> Result<Request, SysError>;

    /// Answer the waiting caller, if any, then wait for the next request.
    ///
    /// # Errors
    /// The kernel's.
    fn reply_recv(&mut self, reply: Reply) -> Result<Request, SysError>;
}

/// Answer every request on `endpoint` with `handle`, until receiving fails;
/// returns why. [`SysError::Revoked`] means the endpoint was taken away: the
/// normal way for a server to be told to stop.
///
/// A request sent without waiting for a reply is handled the same way, and
/// its reply goes nowhere.
pub fn serve<E: Endpoint>(endpoint: &mut E, mut handle: impl FnMut(&Request) -> Reply) -> SysError {
    let mut next = endpoint.recv();
    loop {
        match next {
            Ok(request) => next = endpoint.reply_recv(handle(&request)),
            Err(why) => return why,
        }
    }
}

/// Hands out the empty capability slots of a range, in order.
#[derive(Debug)]
pub struct Slots {
    next: u64,
    end: u64,
}

impl Slots {
    /// The slots from `first` up to, not including, `end`; all must be empty.
    #[must_use]
    pub fn new(first: u64, end: u64) -> Self {
        Self { next: first, end }
    }

    /// The next slot.
    ///
    /// # Errors
    /// [`SysError::OutOfMemory`] when the range is used up.
    pub fn take(&mut self) -> Result<u64, SysError> {
        if self.next >= self.end {
            return Err(SysError::OutOfMemory);
        }
        self.next += 1;
        Ok(self.next - 1)
    }
}

/// Where a started program's stack goes, and its size.
const STACK_TOP: u64 = 0x80_0000;
const STACK_PAGES: u64 = 2;
/// Slots in a started program's CNode, unless it asks for more.
pub const CNODE_SLOTS: u64 = 8;

/// The slots a program is built in.
#[derive(Debug, Clone, Copy)]
pub struct Layout {
    /// The Untyped that pays for it; revoking it takes the program back.
    pub untyped: u64,
    /// Empty, for its CNode.
    pub cnode: u64,
    /// Empty, for its address space.
    pub space: u64,
    /// Empty, for its Thread.
    pub thread: u64,
    /// How many slots its CNode has, a power of two ([`CNODE_SLOTS`] will do
    /// for most).
    pub slots: u64,
}

/// Why a program did not start.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StartError {
    /// The image or its pages.
    Load(loader::Error<SysError>),
    /// Its objects, capabilities or Thread.
    Kernel(SysError),
}

/// Build the program in `image` and start it, holding `caps`: for each, a
/// copy of the caller's slot, in its slot, with these rights. Its frames and
/// tables take slots from `slots`; `own_space` and `fill_at` are as in
/// [`Builder`].
///
/// # Errors
/// The first failure; what was already built stays until the Untyped is
/// revoked.
pub fn start<K: Kernel>(
    kernel: &mut K,
    slots: &mut Slots,
    layout: Layout,
    own_space: u64,
    fill_at: u64,
    image: &[u8],
    caps: &[(u64, u64, Rights)],
) -> Result<(), StartError> {
    let Layout {
        untyped,
        cnode,
        space,
        thread,
        slots: cnode_slots,
    } = layout;
    let invoke =
        |k: &mut K, slot, l, args: &[u64]| k.invoke(slot, l, args).map_err(StartError::Kernel);
    for (kind, at, size) in [
        (ObjectKind::CNode, cnode, Some(cnode_slots)),
        (ObjectKind::AddressSpace, space, None),
        (ObjectKind::Thread, thread, None),
    ] {
        let args = [kind_code(kind), 1, at, size.unwrap_or(0)];
        let used = if size.is_some() { 4 } else { 3 };
        invoke(kernel, untyped, label::UNTYPED_RETYPE, &args[..used])?;
    }
    let mut builder = Builder {
        kernel: &mut *kernel,
        slots,
        untyped,
        space,
        own_space,
        fill_at,
    };
    let entry = loader::load(image, 1 << 47, STACK_TOP, STACK_PAGES, &mut builder)
        .map_err(StartError::Load)?;
    for &(src, dst, rights) in caps {
        let args = [src, dst, u64::from(rights.bits())];
        invoke(kernel, cnode, label::CNODE_COPY, &args)?;
    }
    // As `_start` expects: it aligns the stack itself.
    let config = [cnode, space, entry, STACK_TOP];
    invoke(kernel, thread, label::THREAD_CONFIGURE, &config)?;
    invoke(kernel, thread, label::THREAD_RESUME, &[])
}

/// What building an address space needs from the kernel.
pub trait Kernel {
    /// Invoke method `label` on the object in `slot`.
    ///
    /// # Errors
    /// The kernel's.
    fn invoke(&mut self, slot: u64, label: u32, args: &[u64]) -> Result<(), SysError>;

    /// Write `bytes` at `addr` in the caller's own memory.
    fn write(&mut self, addr: u64, bytes: &[u8]);
}

/// Fills another task's address space for [`loader::load`], paying for every
/// frame and page table from one Untyped, so revoking it takes them all back.
pub struct Builder<'a, K> {
    /// The system calls.
    pub kernel: &'a mut K,
    /// Where new capabilities go.
    pub slots: &'a mut Slots,
    /// The slot of the Untyped that pays.
    pub untyped: u64,
    /// The slot of the address space being built.
    pub space: u64,
    /// The slot of the caller's own address space.
    pub own_space: u64,
    /// A free page of the caller's, with its page tables installed, where
    /// frames are filled.
    pub fill_at: u64,
}

impl<K: Kernel> Builder<'_, K> {
    fn retype(&mut self, kind: ObjectKind) -> Result<u64, SysError> {
        let at = self.slots.take()?;
        let args = [kind_code(kind), 1, at];
        self.kernel
            .invoke(self.untyped, label::UNTYPED_RETYPE, &args)?;
        Ok(at)
    }
}

impl<K: Kernel> loader::Target for Builder<'_, K> {
    type Error = SysError;

    fn map(
        &mut self,
        page: u64,
        access: loader::Access,
        at: u64,
        bytes: &[u8],
    ) -> Result<(), SysError> {
        let frame = self.retype(ObjectKind::Frame)?;
        let rw = Rights::READ | Rights::WRITE;
        if !bytes.is_empty() {
            let mine = [frame, self.fill_at, u64::from(rw.bits())];
            self.kernel
                .invoke(self.own_space, label::ADDRESS_SPACE_MAP_FRAME, &mine)?;
            self.kernel.write(self.fill_at + at, bytes);
            // A capability maps once: free it for the other space.
            self.kernel.invoke(frame, label::FRAME_UNMAP, &[])?;
        }
        let rights = match access {
            loader::Access::Read => Rights::READ,
            loader::Access::Write => rw,
            loader::Access::Execute => Rights::READ | Rights::EXECUTE,
        };
        let theirs = [frame, page, u64::from(rights.bits())];
        // Install tables, one level at a time, until the frame maps.
        loop {
            match self
                .kernel
                .invoke(self.space, label::ADDRESS_SPACE_MAP_FRAME, &theirs)
            {
                Err(SysError::MissingTable) => {
                    let table = self.retype(ObjectKind::PageTable)?;
                    let args = [table, page];
                    self.kernel
                        .invoke(self.space, label::ADDRESS_SPACE_MAP_TABLE, &args)?;
                }
                done => return done,
            }
        }
    }
}
