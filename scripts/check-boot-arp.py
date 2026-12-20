"""Compare QEMU's Ethernet capture with the root server's gateway report."""
import struct
import sys
from pathlib import Path

CARD = bytes.fromhex("52 54 00 4d 41 47")
LOCAL = bytes([10, 0, 2, 77])
GATEWAY = bytes([10, 0, 2, 2])
HEADER = bytes.fromhex("08 06 00 01 08 00 06 04")
REQUEST = b"\xff" * 6 + CARD + HEADER + b"\0\1" + CARD + LOCAL + bytes(6) + GATEWAY


def frames(data):
    """Read classic Ethernet pcap records from QEMU's filter-dump."""
    order = {b"\xd4\xc3\xb2\xa1": "<", b"\xa1\xb2\xc3\xd4": ">"}.get(data[:4])
    if not order or len(data) < 24:
        sys.exit("boot-test: missing or invalid Ethernet capture header")
    major, minor, snaplen, link = struct.unpack_from(order + "HH8xII", data, 4)
    if (major, minor) != (2, 4) or snaplen < 14 or link != 1:
        sys.exit("boot-test: missing or invalid Ethernet capture header")
    at = 24
    while at < len(data):
        if at + 16 > len(data):
            sys.exit("boot-test: truncated capture record")
        length, original = struct.unpack_from(order + "II", data, at + 8)
        at += 16
        if length != original or not 14 <= length <= snaplen or at + length > len(data):
            sys.exit("boot-test: incomplete Ethernet frame")
        yield data[at:at + length]
        at += length


def check_ipv4(records, serial):
    """The private link carries one ARP request, five test frames and one reply."""
    if len(records) != 7 or not records[0].startswith(REQUEST):
        sys.exit("boot-test: unexpected traffic on the private IPv4 link")
    for frame, protocol in zip(records[1:6], range(249, 254)):
        size = 33 if protocol == 249 else 60
        if (len(frame) != size or frame[:6] != CARD or frame[12:14] != b"\x08\x00"
                or frame[23] != protocol):
            sys.exit(f"boot-test: missing IPv4 fixture for protocol {protocol}")
    prefix = "[INFO] console[2]: root: IPv4 from "
    reports = [line for line in serial if line.startswith(prefix)]
    if reports != [prefix + "10.0.2.2 protocol 253 length 24"]:
        sys.exit(f"boot-test: unexpected IPv4 reports {reports!r}")


def check(capture, serial, expected):
    requested = False
    answered = False
    records = frames(capture)
    if expected == "ipv4":
        records = list(records)
        check_ipv4(records, serial)
        expected = "exchange"
    for frame in records:
        if expected == "silent":
            sys.exit("boot-test: unexpected Ethernet traffic on the non-test interface")
        if frame[12:14] != b"\x08\x06":
            continue
        if CARD not in (frame[:6], frame[6:12]) and LOCAL not in (frame[28:32], frame[38:42]):
            continue
        if expected == "none":
            sys.exit("boot-test: unexpected ARP traffic for the test interface")
        if frame.startswith(REQUEST):
            requested = True
            continue
        sender = frame[6:12]
        reply = CARD + sender + HEADER + b"\0\2" + sender + GATEWAY + CARD + LOCAL
        if requested and frame.startswith(reply):
            mac = ", ".join(f"{byte:02x}" for byte in sender)
            if f"[INFO] console[2]: root: gateway MAC [{mac}]" in serial:
                answered = True
    if expected == "exchange" and not (requested and answered):
        sys.exit("boot-test: missing ARP request or no reply matching the reported gateway MAC")


if __name__ == "__main__":
    capture, log, expected = sys.argv[1:]
    if expected not in ("exchange", "none", "silent", "ipv4"):
        sys.exit("usage: check-boot-arp.py <capture> <serial log> <exchange|none|silent|ipv4>")
    check(Path(capture).read_bytes(), Path(log).read_text(errors="replace").splitlines(), expected)
