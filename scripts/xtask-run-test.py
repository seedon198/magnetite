"""Boot the CLI's default UEFI machine headless. Usage: python3 scripts/xtask-run-test.py [--kvm]"""
import os
import signal
import subprocess
import sys
import time
from contextlib import suppress
from pathlib import Path

# The root server can start without devices. Check the CLI actually attached them.
MARKERS = {
    b"[INFO] iommu: devices are confined",
    b"[INFO] console[2]: root: the disk reads and writes",
    b"[INFO] console[2]: root: ARP parser isolated",
    b"[INFO] console[2]: root: the network answered",
    b"[INFO] console[2]: root: servers running",
}


def check_boot(proc, log, timeout):
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        data = log.read_bytes()
        if b"KERNEL PANIC" in data:
            return "kernel panic"
        lines = data.splitlines()
        if b"  unrecoverable exception - halting" in lines:
            return "unrecoverable kernel exception"
        if proc.poll() is not None:
            return f"xtask exited early (status {proc.returncode})"
        if any(line.startswith(b"[INFO] ready: ") for line in lines):
            missing = MARKERS.difference(lines)
            if missing:
                return "boot finished without " + ", ".join(sorted(m.decode() for m in missing))
            return None
        time.sleep(0.25)
    return f"boot did not complete within {timeout}s"


def main():
    if sys.argv[1:] not in ([], ["--kvm"]):
        sys.exit(__doc__)
    os.chdir(Path(__file__).resolve().parents[1])
    timeout = int(os.getenv("BOOT_TEST_TIMEOUT", "180"))  # Includes the build.
    log = Path("build/serial-xtask-kvm.log" if sys.argv[1:] else "build/serial-xtask.log")
    log.parent.mkdir(exist_ok=True)
    cmd = ["cargo", "xtask", "run", *sys.argv[1:], "--", "-display", "none"]
    print(" ".join(cmd), flush=True)
    signal.signal(signal.SIGTERM, lambda signum, frame: sys.exit(128 + signum))
    with log.open("wb") as output:
        proc = subprocess.Popen(cmd, stdout=output, stderr=subprocess.STDOUT, start_new_session=True)
        try:
            failure = check_boot(proc, log, timeout)
        finally:
            # Cargo, xtask and QEMU share a process group. Even if the parent
            # exits on SIGTERM, a descendant can still hold the disk image.
            with suppress(ProcessLookupError, PermissionError):
                os.killpg(proc.pid, signal.SIGTERM)
            with suppress(subprocess.TimeoutExpired):
                proc.wait(timeout=2)
            # macOS can report EPERM for a group with only zombies left.
            with suppress(ProcessLookupError, PermissionError):
                os.killpg(proc.pid, signal.SIGKILL)
            if proc.poll() is None:
                proc.kill()
            proc.wait()
    if failure:
        sys.stderr.buffer.write(log.read_bytes() + b"\n")
        sys.exit(f"xtask-run-test: FAIL - {failure}")
    print(f"xtask-run-test: PASS - devices confined, disk and network working, servers running ({log})")


if __name__ == "__main__":
    main()
