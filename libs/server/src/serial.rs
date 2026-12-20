//! Starting and supervising the serial driver (ADR 0038). Only the startup
//! probe can be repeated. A write may have reached the wire before a fault.

use super::{start, Kernel, Layout, Reply, Slots, StartError};
use capability::abi::{kind_code, label, SysError};
use capability::{MessageInfo, ObjectKind, Rights, MSG_REGISTERS};

/// The driver's endpoint slot.
pub const REQUESTS: u64 = 2;
/// COM2 in the driver's CNode.
pub const PORTS: u64 = 4;
/// Optional Notification for the checks task to observe endpoint teardown.
pub const STOPPED: u64 = 1;
/// The first call requests a fresh UART initialization. No payload.
pub const PROBE: MessageInfo = MessageInfo::new(0x100, 0, 0);
/// First word of a successful probe reply.
pub const READY: u64 = 1;
/// First word if the chip did not answer its loopback test.
pub const ABSENT: u64 = 2;

/// The supervisor's additional kernel operations and bootstrap slots.
pub trait Host: Kernel {
    /// The supervisor's address space.
    const SPACE: u64;
    /// The supervisor's original COM2 capability.
    const COM2: u64;

    /// Call once with a tick budget where supported.
    ///
    /// # Errors
    /// The kernel's call error.
    fn call(
        &mut self,
        ep: u64,
        info: MessageInfo,
        mr: [u64; MSG_REGISTERS],
    ) -> Result<Reply, SysError>;

    /// Revoke every descendant of the supervisor's Untyped, including any
    /// further batches requested by the kernel.
    ///
    /// # Errors
    /// The kernel's revoke error.
    fn revoke(&mut self, untyped: u64) -> Result<(), SysError>;
}

/// Resources reserved exclusively for one serial driver at a time.
pub struct Driver {
    /// The supervisor reserves one child Untyped for the driver.
    pub layout: Layout,
    /// Slot for an endpoint retyped from that same Untyped.
    pub requests: u64,
    /// Scratch page in the supervisor's address space for the loader.
    pub fill_at: u64,
    /// A Notification to signal on endpoint destruction, for boot checks.
    pub stopped: Option<u64>,
}

/// Result of the startup handshake.
#[derive(Debug, PartialEq, Eq)]
pub struct Startup {
    /// Whether COM2 answered its loopback test.
    pub available: bool,
    /// Whether the first driver exited during its probe.
    pub restarted: bool,
}

impl Driver {
    /// Build `initial` and probe it. Only a peer exit during the probe can
    /// cause a second launch, from `replacement`. Normally these images are
    /// identical. The boot checks supply a faulting first image.
    ///
    /// # Errors
    /// A build, handshake or cleanup failure. A timeout never triggers a
    /// retry. Failed cleanup leaves consumed slots reserved.
    pub fn start<H: Host>(
        &self,
        host: &mut H,
        slots: &mut Slots,
        initial: &[u8],
        replacement: &[u8],
    ) -> Result<Startup, SysError> {
        let first = slots.next;
        for (restarted, image) in [(false, initial), (true, replacement)] {
            if let Err(error) = self.launch(host, slots, image) {
                // Resume is the final step of launch. No child can be
                // running yet, but a partially built one may own slots.
                host.revoke(self.layout.untyped)?;
                slots.next = first;
                return Err(error);
            }
            let result = host
                .call(self.requests, PROBE, [0; MSG_REGISTERS])
                .and_then(|r| {
                    if r == Reply::words([READY, 0, 0, 0]) {
                        Ok(true)
                    } else if r == Reply::words([ABSENT, 0, 0, 0]) {
                        Ok(false)
                    } else {
                        Err(SysError::InvalidSyscall)
                    }
                });
            if result == Ok(true) {
                return Ok(Startup {
                    available: true,
                    restarted,
                });
            }
            self.stop(host)?;
            // The endpoint, CNode, address space, Thread, frames and tables
            // are all descendants of this Untyped. Nothing else used slots.
            slots.next = first;
            if restarted || result != Err(SysError::PeerExited) {
                return result.map(|available| Startup {
                    available,
                    restarted,
                });
            }
        }
        unreachable!("the replacement cannot be retried")
    }

    fn launch<H: Host>(
        &self,
        host: &mut H,
        slots: &mut Slots,
        image: &[u8],
    ) -> Result<(), SysError> {
        let args = [kind_code(ObjectKind::Endpoint), 1, self.requests];
        host.invoke(self.layout.untyped, label::UNTYPED_RETYPE, &args)?;
        let caps = [
            (self.requests, REQUESTS, Rights::RECV),
            (H::COM2, PORTS, Rights::READ | Rights::WRITE),
            (self.stopped.unwrap_or(0), STOPPED, Rights::SEND),
        ];
        let count = if self.stopped.is_some() { 3 } else { 2 };
        start(
            host,
            slots,
            self.layout,
            H::SPACE,
            self.fill_at,
            image,
            &caps[..count],
        )
        .map_err(|error| match error {
            StartError::Kernel(e) | StartError::Load(loader::Error::Target(e)) => e,
            StartError::Load(loader::Error::Elf(_)) => SysError::InvalidSyscall,
        })
    }

    fn stop(&self, host: &mut impl Host) -> Result<(), SysError> {
        // A timeout can leave the server executing. Stop it before deleting
        // its port capability or unmapping any part of its image.
        host.invoke(self.layout.thread, label::THREAD_SUSPEND, &[])?;
        host.invoke(self.layout.cnode, label::CNODE_DELETE, &[PORTS])?;
        host.revoke(self.layout.untyped)
    }

    /// Send up to 32 bytes in one call. Never replay a write.
    ///
    /// # Errors
    /// A malformed request, call failure or incomplete acknowledgement.
    pub fn write(&self, host: &mut impl Host, bytes: &[u8]) -> Result<(), SysError> {
        if bytes.is_empty() || bytes.len() > 8 * MSG_REGISTERS {
            return Err(SysError::InvalidSyscall);
        }
        let mut mr = [0u64; MSG_REGISTERS];
        for (i, b) in bytes.iter().enumerate() {
            mr[i / 8] |= u64::from(*b) << (8 * (i % 8));
        }
        let info = MessageInfo::new(bytes.len() as u32, MSG_REGISTERS as u8, 0);
        let result = host.call(self.requests, info, mr);
        if result == Ok(Reply::words([bytes.len() as u64, 0, 0, 0])) {
            return Ok(());
        }
        self.stop(host)?;
        Err(result.err().unwrap_or(SysError::InvalidSyscall))
    }
}
