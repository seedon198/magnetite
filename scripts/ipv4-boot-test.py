"""Supply an isolated Ethernet peer to the uefi-ipv4 QEMU boot test."""
import signal
import socket
import struct
import subprocess
import sys

CARD = bytes.fromhex("52 54 00 4d 41 47")
PEER = bytes.fromhex("52 55 0a 00 02 02")
LOCAL = bytes([10, 0, 2, 77])
GATEWAY = bytes([10, 0, 2, 2])


def datagram(protocol, length=24, flags=0, corrupt=False):
    """A four-byte payload and Ethernet padding, with a fixed IPv4 header."""
    header = struct.pack("!BBHHHBBH4s4s", 0x45, 0, length, 0, flags, 64, protocol, 0, GATEWAY, LOCAL)
    total = sum(struct.unpack("!10H", header))
    while total >> 16:
        total = (total & 0xffff) + (total >> 16)
    checksum = struct.pack("!H", (total ^ 0xffff) ^ int(corrupt))
    ip = header[:10] + checksum + header[12:]
    return (CARD + PEER + b"\x08\x00" + ip + b"test").ljust(60, b"\0")


def exchange(link):
    # QEMU's stream socket backend prefixes each Ethernet frame with its
    # length. The guest's one ARP request means the receive queue is ready.
    with link.makefile("rb") as reader:
        size = reader.read(4)
        if len(size) != 4 or not 42 <= int.from_bytes(size, "big") <= 1514:
            sys.exit("ipv4-boot-test: missing or invalid request")
        request = reader.read(int.from_bytes(size, "big"))
    if request[6:14] != CARD + b"\x08\x06" or request[38:42] != GATEWAY:
        sys.exit("ipv4-boot-test: expected the gateway ARP request")

    # Only the first accepted header is reported. Make each bad packet
    # distinguishable from the valid one even if a check regresses.
    reply = CARD + PEER + request[12:20] + b"\0\2" + PEER + GATEWAY + CARD + LOCAL
    frames = [
        datagram(249)[:33],
        datagram(250, length=47),  # 46 bytes available after Ethernet.
        datagram(251, corrupt=True),
        datagram(252, flags=0x2000),
        datagram(253, flags=0x4000),
        reply,
    ]
    link.sendall(b"".join(struct.pack("!I", len(frame)) + frame for frame in frames))


def main():
    # No host interface, listening port or external network is involved.
    peer, nic = socket.socketpair()
    with peer, nic:
        args = ["qemu-system-x86_64", *sys.argv[1:]]
        backend = args.index("socket,id=net0")
        args[backend] += f",fd={nic.fileno()}"
        proc = subprocess.Popen(args, pass_fds=(nic.fileno(),))
        try:
            # boot-test.sh owns the timeout and signals this wrapper on exit.
            signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
            nic.close()
            exchange(peer)
            sys.exit(proc.wait())
        finally:
            if proc.poll() is None:
                proc.terminate()
                try:
                    proc.wait(timeout=2)
                except subprocess.TimeoutExpired:
                    proc.kill()
                    proc.wait()


if __name__ == "__main__":
    main()
