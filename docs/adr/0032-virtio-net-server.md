# 0032: A virtio-net driver as a server

- **Status:** Accepted
- **Date:** 2026-12-04

## Context

A disk driver runs as a server ([ADR 0031](0031-virtio-blk-server.md)). The
next driver (#21) is a network card. Unlike a disk, it gets data nobody asked
for, and every device interrupt is blocked
([ADR 0029](0029-interrupt-remapping.md)). A thread that waits for a message
cannot also poll.

## Options considered

**How received frames reach the client**

A. **The client asks.** The card fills buffers set out in advance; a request
   returns the next frame, or none.
   - Pros: no kernel changes; the shape of the disk driver.
   - Cons: the client must keep asking, which wastes processor time.
B. **The driver pushes.**
   - Cons: the driver must poll the card and take requests at once, which
     needs a second thread or a new kernel call.
C. **Interrupts first.**
   - Pros: the long-term answer.
   - Cons: a security design of its own, ahead of the driver.

**Room in the root server's CNode** (64 slots, two spare)

i. **A bigger root CNode**: 128 slots.
   - Pros: simple; the hardware slots keep their places.
   - Cons: a kernel change, as the CNode may no longer fit one page.
ii. **The root server builds each server's frames in a CNode of its own.**
    - Cons: the server library would have to address a second CNode.

## Decision

Options A and i.

**Starting it** follows ADR 0031: the root server finds the card, claims it
from the driver's own memory, and gives the driver that device, a read-only
frame of its configuration page, a shared page and its endpoint. With no card,
or devices not confined, it says so and carries on.

**Driving it**
- Modern virtio only, requiring `VIRTIO_F_VERSION_1` and
  `VIRTIO_F_ACCESS_PLATFORM`. It takes no offload features.
- One receive and one transmit queue, by polling. No control queue.
- Eight receive buffers, in pages only the driver holds, given back to the
  card as they are used. With all full, the card drops frames.
- What the card says is untrusted: buffer numbers and lengths are checked.
  After nonsense the card is not used again.
- The virtio layout and queue code is shared with the disk driver, in the
  host-tested library.

**Interface**
- Requests: hardware address, send a frame, receive a frame.
- A frame is a whole Ethernet frame of 14 to 1514 bytes, at the start of the
  shared page; its length is in the message.
- Receive copies the next frame into the shared page, or says there is none.
  It does not wait.

**Authority.** The client can send any frame, with any source address, and
sees every frame the card delivers. For now that is the root server alone. Who
may do this is decided with the network stack and the raw-packet capability,
before there is a second client.

**Kernel.** The first programs get a 128-slot CNode.

**Tests.** The boot tests attach a card on QEMU's user network. The client
sends an ARP request for the gateway and waits, a bounded time, for the reply.
Only the boot tests' network is used this way: elsewhere the root server
reads the hardware address and sends nothing. The test checks a packet capture
from outside the machine. One mode boots without a card.

## Consequences

- Real frames in and out, entirely in user space.
- A waiting client uses processor time. **Revisit** with interrupts, before
  the network stack depends on polling.
- One client and one frame at a time; throughput is poor.
- QEMU only.

*As built:*
- The root server sends only on a card with the address `52:54:00:4d:41:47`,
  the one the boot tests attach. It asks as `10.0.2.77`.
- The card sees six pages of the driver's own and not the shared page: frames
  are copied both ways, so a client cannot change one in flight.
- A received frame of a size the driver does not move (over 1514 bytes, say)
  is dropped, and the card goes on being used.
- The two drivers share their setup code in `libs/driver`.
- The root server's slots for servers' frames now start at 64.
