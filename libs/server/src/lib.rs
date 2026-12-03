#![no_std]
#![forbid(unsafe_code)]
#![deny(missing_docs)]

//! The server runtime (M5): the receive loop every server runs, slot
//! allocation, and building a program's address space from Untyped memory.
//!
//! The logic reaches the kernel only through [`Endpoint`] and [`Kernel`], so
//! it is host-tested; on bare metal, `Port` and `Syscalls` implement them
//! with real system calls.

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
