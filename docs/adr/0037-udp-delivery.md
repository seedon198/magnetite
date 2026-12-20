# 0037: Deliver one bounded UDP payload during the gateway check

- **Status:** Accepted
- **Date:** 2026-12-20

## Context

The [IPv4 header check](0034-ipv4-headers.md) identifies a protocol and a
length. Delivering data requires deciding who may read it and when the
driver can reuse its receive buffer. The [threat model](../architecture/threat-model.md)
treats the driver, packet bytes and parser replies as untrusted.

## Options considered

1. Let the parser read the shared driver page. This exposes unrelated
   bytes and the driver can change the page during validation.
2. Copy a bounded datagram into the existing read-only snapshot. Return
   the payload by value in a single reply. This limits payload size but
   requires no new mappings or capability transfers.

## Decision

Use option 2 for a receive-only diagnostic on the QEMU test interface.
Root is the sole client of the network driver and the packet server.
It finishes the current frame before requesting another one.

1. Keep the 34-byte Ethernet and IPv4 prefix private to root after the
   label 2 call. For a UDP result, check that the saved header validates
   to the same packet, including addressing, flags and length. Only IPv4
   lengths of 28 through 44 bytes qualify.
2. Read the next eight bytes. Require destination port 4242, a nonzero
   source port and checksum field, and a UDP length equal to the IPv4
   payload length. Copy only the declared payload, at most 16 bytes.
   Ethernet padding stays out of the snapshot.
3. Pass the 42 to 58 bytes to the [packet server](../../user/packet/src/main.rs)
   with label 3 and the [same three request words](0034-ipv4-headers.md#ipc-contract).
   The [validator](../../libs/ipv4/src/udp.rs) checks the headers again and
   verifies the UDP checksum over the IPv4 pseudo-header, UDP header and
   payload. An odd last byte is padded with zero only for the sum.
4. Check the [four-word reply](../../libs/ipv4/src/udp/protocol.rs).
   Word 0 is 1 for delivery. Word 1 contains the sender IPv4 octets in
   its low four bytes, the source port in bits 32 to 47, the byte count
   in bits 48 to 55 and zero in the high byte. Words 2 and 3 contain
   payload bytes in little-endian order with unused bytes zero. Ignore
   an all-zero reply. Reject malformed messages, including status 2.
   Root compares the returned address, port, length and data with its copy.

Root clears the entire snapshot window after each completed call. On
a [timeout](0036-bounded-ipc-calls.md) it abandons the exchange and
leaves the page untouched. The worker has no device access. It cannot
request the next receive or write to the snapshot.

## Consequences

Only the first accepted datagram is consumed. The boot check reports
length and port information when its bytes equal `magnetite`. It never
prints arbitrary input or sends UDP. A compromised parser can suppress
a delivery or lie about checksum verification. Checksums cannot authenticate
a sender. No decisions about access depend on these bytes.

The [private QEMU link](../development-environment.md#boot-regression-tests)
checks malformed traffic, the known payload and the subsequent ARP reply.
Socket ownership, multi-client delivery, transmit and larger messages
remain open design work.
