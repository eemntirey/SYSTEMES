#!/usr/bin/env python3
"""Send PS/2 key presses through the QEMU monitor and capture the serial console."""
from __future__ import annotations

import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(ROOT / "scripts"))
from qemu_drive import find_firmware  # noqa: E402

SERIAL_PORT = 4555
MONITOR_PORT = 4556


def rel(path: Path) -> str:
    import os
    return os.path.relpath(path, ROOT).replace("\\", "/")


def main() -> None:
    out = ROOT / "build/uefi"
    code, vars_src = find_firmware()
    (out / "OVMF_CODE.fd").write_bytes(code.read_bytes())
    (out / "OVMF_VARS.fd").write_bytes(vars_src.read_bytes())
    debug = out / "debug.log"
    if debug.exists():
        debug.unlink()
    cmd = [
        "qemu-system-x86_64", "-cpu", "max", "-machine", "q35", "-m", "512M",
        "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={rel(out / 'OVMF_CODE.fd')}",
        "-drive", f"if=pflash,format=raw,unit=1,file={rel(out / 'OVMF_VARS.fd')}",
        "-drive", f"file={rel(out / 'esp.img')},format=raw,if=ide",
        "-boot", "order=c",
        "-serial", f"tcp:127.0.0.1:{SERIAL_PORT},server,nowait",
        "-monitor", f"tcp:127.0.0.1:{MONITOR_PORT},server,nowait",
        "-debugcon", f"file:{rel(debug)}", "-global", "isa-debugcon.iobase=0xe9",
        "-display", "none", "-no-reboot", "-no-shutdown",
    ]
    proc = subprocess.Popen(cmd, cwd=ROOT, stdin=subprocess.DEVNULL, stdout=subprocess.DEVNULL,
                            stderr=subprocess.DEVNULL)

    def connect(port: int):
        deadline = time.time() + 10
        while time.time() < deadline:
            try:
                return socket.create_connection(("127.0.0.1", port), timeout=1)
            except OSError:
                time.sleep(0.1)
        raise SystemExit(f"cannot connect to port {port}")

    serial = connect(SERIAL_PORT)
    monitor = connect(MONITOR_PORT)
    chunks: list[bytes] = []

    def reader():
        serial.settimeout(0.5)
        while True:
            try:
                data = serial.recv(4096)
            except socket.timeout:
                if proc.poll() is not None:
                    break
                continue
            except OSError:
                break
            if not data:
                break
            chunks.append(data)

    thread = threading.Thread(target=reader, daemon=True)
    thread.start()
    time.sleep(7.0)
    for key in sys.argv[1:] or ["v", "e", "r", "s", "i", "o", "n", "ret"]:
        monitor.sendall(f"sendkey {key}\n".encode())
        time.sleep(0.15)
    time.sleep(2.0)
    proc.terminate()
    try:
        proc.wait(timeout=5)
    except subprocess.TimeoutExpired:
        proc.kill()
    thread.join(timeout=2)
    data = b"".join(chunks)
    (out / "serial.log").write_bytes(data)
    print(data.decode("latin1")[-800:])


if __name__ == "__main__":
    main()
