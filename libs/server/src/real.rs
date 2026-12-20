//! The traits, with real system calls.

use capability::abi::SysError;

use crate::{Endpoint, Kernel, Reply, Request};

/// The endpoint in a slot of the caller's.
pub struct Port(pub u64);

fn request(r: sys::Received) -> Request {
    Request {
        badge: r.badge,
        info: r.info,
        mr: r.mr,
    }
}

impl Endpoint for Port {
    fn recv(&mut self) -> Result<Request, SysError> {
        sys::recv(self.0, sys::NO_SLOT).map(request)
    }

    fn reply_recv(&mut self, reply: Reply) -> Result<Request, SysError> {
        sys::reply_recv(self.0, reply.info, reply.mr, sys::NO_SLOT).map(request)
    }
}

/// The kernel itself.
pub struct Syscalls;

impl Kernel for Syscalls {
    fn invoke(&mut self, slot: u64, label: u32, args: &[u64]) -> Result<(), SysError> {
        sys::invoke(slot, label, args).map(|_| ())
    }

    fn write(&mut self, addr: u64, bytes: &[u8]) {
        sys::debug::write_bytes(addr, bytes);
    }
}

impl crate::serial::Host for Syscalls {
    const SPACE: u64 = sys::SPACE;
    const COM2: u64 = sys::COM2;

    fn call(
        &mut self,
        ep: u64,
        info: sys::MessageInfo,
        mr: [u64; sys::MSG_REGISTERS],
    ) -> Result<Reply, SysError> {
        // As for root's other services (ADR 0036), only a refusal before
        // delivery on a timerless machine permits a blocking call.
        let received = match sys::call_timeout(ep, info, mr, 200) {
            Err(SysError::Unsupported) => sys::call(ep, info, mr, sys::NO_SLOT),
            result => result,
        }?;
        Ok(Reply {
            info: received.info,
            mr: received.mr,
        })
    }

    fn revoke(&mut self, untyped: u64) -> Result<(), SysError> {
        sys::revoke(sys::CNODE, untyped)
    }
}
