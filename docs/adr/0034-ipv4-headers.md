# 0034: Validate IPv4 headers in the isolated packet server

- **Status:** Accepted
- **Date:** 2026-12-20

[ADR 0037](0037-udp-delivery.md) adds a separate UDP request after
the header check and extends the snapshot window to 58 bytes.

## Context

[ADR 0033](0033-arp-parser-server.md) gives the ARP worker read-only
access to a dedicated snapshot. While waiting for the gateway, root can
also receive IPv4 frames. Their length is independent of the length
claimed by the IPv4 header. The worker has no reason to see the payload.

## Options considered

1. Map the driver's receive page into the worker. This exposes old bytes
   and lets the driver change the input while the worker reads it.
2. Copy the full Ethernet frame. This could support transport protocols
   but exposes unnecessary data before there is a consumer for it.
3. Reuse the current snapshot with a second request label. Pass the wire
   length separately and copy only the fixed headers.

## Decision

Use option 3. The [packet server](../../user/packet/src/main.rs) replaces
the ARP-only executable. It keeps the same two capabilities, read-only
page and one outstanding request. Root remains the sole network driver
client. The QEMU test MAC check and ARP exchange are unchanged.

Root checks the driver's length against 14 through 1514 bytes, excluding
the frame check sequence. It skips frames below 34 bytes and uses the
EtherType only to choose which header to copy. For IPv4, root writes
14 Ethernet bytes and 20 IP bytes, zeroing the remaining eight bytes
of the 42-byte snapshot. It reads the extra eight bytes from the driver
only for ARP and only when the reported length is at least 42.

### IPC contract

Label 1 still means [ARP](0033-arp-parser-server.md#ipc-contract).
The [IPv4 request](../../libs/ipv4/src/protocol.rs) uses label 2, badge
zero and three words. They hold the receiving MAC, the local IPv4
address and the original Ethernet frame length. Addresses use wire order
in the low bytes of a little-endian word. Unused bits and registers are
zero. Neither direction transfers capabilities.

The reply has label zero and four words.

| Words | Meaning |
|---|---|
| `[1, source_ip, protocol, total_len]` | Valid IPv4 header |
| `[0, 0, 0, 0]` | Ignore this frame |
| `[2, 0, 0, 0]` | Invalid request |

The [validator](../../libs/ipv4/src/lib.rs) checks both link addresses,
EtherType, version, header size, TTL, flags, fragment offset, destination
IP and the IPv4 header checksum. The source MAC must be an individual
address distinct from the receiver's. The first octet of either IP address
must be in 1-126 or 128-223. No subnet mask is assumed. A packet may set
Don't Fragment. Options, fragments and VLAN tags are unsupported.

Both processes require `20 <= total_len <= frame_len - 14`. Ethernet
padding is excluded from the IP length. Root checks the returned address
and field widths independently. It reports the first accepted header
during the bounded gateway check. It sends no IPv4 traffic.

## Verification

The [private QEMU test](../development-environment.md#boot-regression-tests)
supplies a short frame, excessive length, bad checksum, fragment and valid
padded datagram through the virtio card. The host checks their capture
order, the single IPv4 report and the ARP exchange.

## Consequences

The worker receives no additional authority. A valid checksum cannot
authenticate a peer. A compromised worker can lie about metadata. Root
uses it only for a boot diagnostic. There is no routing, reassembly,
transport processing or packet delivery after the gateway check. Any
payload consumer will need its own bounds and ownership rules.
