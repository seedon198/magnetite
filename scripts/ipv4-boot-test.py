"""Supply an isolated Ethernet peer to the IPv4 and UDP boot tests."""
import signal
import socket
import struct
import subprocess
import sys

CARD = bytes.fromhex("52 54 00 4d 41 47")
PEER = bytes.fromhex("52 55 0a 00 02 02")
LOCAL = bytes([10, 0, 2, 77])
GATEWAY = bytes([10, 0, 2, 2])


def checksum(data):
    data += bytes(len(data) % 2)
    total = sum(word for word, in struct.iter_unpack("!H", data))
    while total >> 16:
        total = (total & 0xffff) + (total >> 16)
    return total ^ 0xffff


def datagram(protocol, length=24, flags=0, corrupt=False, payload=b"test"):
    """A fixed IPv4 header followed by the payload and Ethernet padding."""
    header = struct.pack("!BBHHHBBH4s4s", 0x45, 0, length, 0, flags, 64, protocol, 0, GATEWAY, LOCAL)
    check = struct.pack("!H", checksum(header) ^ int(corrupt))
    ip = header[:10] + check + header[12:]
    return (CARD + PEER + b"\x08\x00" + ip + payload).ljust(60, b"\0")


def udp_frame(source, payload, port=4242, delta=0, corrupt=False, omit=False):
    length = 8 + len(payload)
    header = struct.pack("!HHHH", source, port, length + delta, 0)
    pseudo = GATEWAY + LOCAL + struct.pack("!BBH", 0, 17, length)
    check = checksum(pseudo + header + payload) or 0xffff
    if corrupt:
        check ^= 1
    udp = header[:6] + struct.pack("!H", 0 if omit else check) + payload
    return datagram(17, 20 + length, payload=udp)


def exchange(link, udp):
    # QEMU's stream socket backend prefixes each Ethernet frame with its
    # length. The guest's one ARP request means the receive queue is ready.
    with link.makefile("rb") as reader:
        size = reader.read(4)
        if len(size) != 4 or not 42 <= int.from_bytes(size, "big") <= 1514:
            sys.exit("ipv4-boot-test: missing or invalid request")
        request = reader.read(int.from_bytes(size, "big"))
    if request[6:14] != CARD + b"\x08\x06" or request[38:42] != GATEWAY:
        sys.exit("ipv4-boot-test: expected the gateway ARP request")

    # Only the first accepted header and first delivered payload can be
    # reported. Give each bad fixture a distinct protocol or source port.
    if udp:
        frames = [
            udp_frame(4001, b"misrouted", port=4243),
            udp_frame(4002, b"wrong length", delta=-1),
            udp_frame(4003, b"x" * 17),
            udp_frame(4004, b"no checksum", omit=True),
            udp_frame(4005, b"x" * 16, corrupt=True),
            udp_frame(4000, b"magnetite"),
        ]
    else:
        frames = [
            datagram(249)[:33],
            datagram(250, length=47),  # 46 bytes available after Ethernet.
            datagram(251, corrupt=True),
            datagram(252, flags=0x2000),
            datagram(253, flags=0x4000),
        ]
    frames.append(CARD + PEER + request[12:20] + b"\0\2" + PEER + GATEWAY + CARD + LOCAL)
    link.sendall(b"".join(struct.pack("!I", len(frame)) + frame for frame in frames))


def main():
    # No host interface, listening port or external network is involved.
    peer, nic = socket.socketpair()
    with peer, nic:
        args = ["qemu-system-x86_64", *sys.argv[1:]]
        udp = args[1:2] == ["--udp"]
        if udp:
            del args[1]
        backend = args.index("socket,id=net0")
        args[backend] += f",fd={nic.fileno()}"
        proc = subprocess.Popen(args, pass_fds=(nic.fileno(),))
        try:
            # boot-test.sh owns the timeout and signals this wrapper on exit.
            signal.signal(signal.SIGTERM, lambda *_: sys.exit(0))
            nic.close()
            exchange(peer, udp)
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
