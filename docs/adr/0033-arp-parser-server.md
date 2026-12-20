# 0033: Parse ARP replies in a separate server

- **Status:** Accepted
- **Date:** 2026-12-20

## Context

The root server is the only client of the
[virtio network driver](0032-virtio-net-server.md). It can start drivers
and claim devices. It also checks the QEMU gateway's address at boot.
The reply comes from an untrusted network. The
[threat model](../architecture/threat-model.md#arp-reply-parser) calls
for limiting what the code that parses it can reach.

## Options considered

1. **Parse in root.** This saves a copy and an IPC call. A parser bug
   affects the process that manages devices.
2. **Map the driver's shared page into the parser.** A read-only mapping
   saves the copy but exposes unrelated traffic and old bytes. The driver
   could change the input during parsing.
3. **Give the parser a separate read-only page.** Root copies 42 bytes
   per candidate and waits for one reply. The parser needs no access to
   the driver.

## Decision

Use option 3. Root starts [`user/packet`](../../user/packet/src/main.rs) only
after the card reports the QEMU test MAC address. Root builds the outbound
request and keeps the network endpoint. The parser runs in its own
address space with two capabilities.

| Slot | Object | Rights |
|---|---|---|
| 1 | Startup notification | `SEND` |
| 2 | Private parser endpoint | `RECV` |

Slot 0 is null. The parser checks that slots 3 through 7 are empty before
reporting ready. Root allocates a fresh frame and maps it read-write for
itself. It keeps a second frame capability with only `READ` and `MAP`,
verifies that the kernel refuses a writable mapping with that capability,
then maps the page read-only into the parser. Neither the driver nor the
device has access to this page.

For ARP, root checks the driver-reported length against the Ethernet frame limits
and skips frames shorter than 42 bytes. It copies the 14-byte Ethernet
header and the following 28 bytes into the parser's page. It waits for
the synchronous reply before reusing the page.

[ADR 0034](0034-ipv4-headers.md) adds a second label for fixed IPv4 headers.

### IPC contract

The [request](../../libs/arp/src/protocol.rs) has badge 0, label 1 and
three words in order, containing the local MAC, local IPv4 address and
target IPv4 address. Pack each address in wire order into the low bytes
of a little-endian word. Zero all unused bytes and words. The page holds
the original wire bytes.

The parser replies with label 0 and four words. Neither direction
transfers capabilities.

| Words | Meaning |
|---|---|
| `[1, mac, 0, 0]` | Matching reply, with the sender MAC packed as above |
| `[0, 0, 0, 0]` | Ignore this frame and continue polling |
| `[2, 0, 0, 0]` | Malformed IPC request |

Root checks the reply format and independently rejects all-zero addresses,
group addresses and the requesting card's own MAC.

### Verification

The [boot tests](../../scripts/boot-test.sh) require `root: ARP parser isolated`
when the test card is in use and reject it when the card is missing or
cannot be claimed. A [different MAC address](../development-environment.md#boot-regression-tests)
must also leave the parser stopped and the capture empty even with the
driver running. A [host-side check](../../scripts/check-boot-arp.py)
compares the reported gateway MAC with the reply captured outside the guest.

## Consequences

A parser fault stays in its own address space. The parser can still lie
or stop replying. The result is diagnostic only, and ARP cannot authenticate
the gateway. [ADR 0036](0036-bounded-ipc-calls.md) bounds each call
when a periodic timer is available. On expiry, root abandons the page
and ends startup.

One page and one outstanding call suffice for the QEMU boot check.
Concurrent callers would need separate inputs or explicit ownership
of the page. The network driver and kernel interfaces stay unchanged.
