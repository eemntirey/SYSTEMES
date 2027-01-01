#!/usr/bin/env python3
"""Boot SYSTEMES in QEMU, send console commands and dump the GOP framebuffer to PNG."""

from __future__ import annotations

import argparse
import os
import socket
import struct
import subprocess
import sys
import time
import zlib
from pathlib import Path

from qemu_drive import ROOT, find_firmware

MONITOR_PORT = 4556
SERIAL_PORT = 4555


def write_png(path: Path, width: int, height: int, rgb: bytes) -> None:
    def chunk(kind: bytes, payload: bytes) -> bytes:
        body = kind + payload
        return struct.pack(">I", len(payload)) + body + struct.pack(">I", zlib.crc32(body) & 0xFFFFFFFF)

    raw = bytearray()
    stride = width * 3
    for row in range(height):
        raw.append(0)
        raw.extend(rgb[row * stride:(row + 1) * stride])
    header = struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0)
    png = b"\x89PNG\r\n\x1a\n" + chunk(b"IHDR", header) + chunk(b"IDAT", zlib.compress(bytes(raw), 6)) + chunk(b"IEND", b"")
    path.write_bytes(png)


def convert_ppm(ppm: Path, png: Path) -> tuple[int, int]:
    data = ppm.read_bytes()
    if not data.startswith(b"P6"):
        raise SystemExit("screendump did not produce a binary PPM (P6)")
    fields: list[int] = []
    index = 2
    while len(fields) < 3:
        while data[index:index + 1].isspace():
            index += 1
        if data[index:index + 1] == b"#":
            index = data.index(b"\n", index) + 1
            continue
        start = index
        while not data[index:index + 1].isspace():
            index += 1
        fields.append(int(data[start:index]))
    index += 1
    width, height, maxval = fields
    if maxval != 255:
        raise SystemExit(f"unsupported PPM maxval: {maxval}")
    rgb = data[index:index + width * height * 3]
    write_png(png, width, height, rgb)
    return width, height


def main() -> None:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--esp", type=Path, default=ROOT / "build/uefi/esp.img")
    parser.add_argument("--disk", type=Path, default=ROOT / "build/uefi/sysfs2.img")
    parser.add_argument("--line", action="append", default=["version", "ls", "ls /bin", "run /bin/hello.elf"])
    parser.add_argument("--out", type=Path, default=ROOT / "build/uefi/screen.png")
    parser.add_argument("--boot-delay", type=float, default=7.0)
    parser.add_argument("--wait", type=float, default=1.5)
    args = parser.parse_args()

    code, vars_src = find_firmware()
    out_dir = args.out.parent
    out_dir.mkdir(parents=True, exist_ok=True)
    code_local = out_dir / "OVMF_CODE.fd"
    code_local.write_bytes(code.read_bytes())
    vars_copy = out_dir / "OVMF_VARS.fd"
    vars_copy.write_bytes(vars_src.read_bytes())

    def rel(path: Path) -> str:
        return os.path.relpath(path, ROOT).replace("\\", "/")

    cmd = [
        "qemu-system-x86_64", "-cpu", "max", "-machine", "q35", "-m", "512M",
        "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={rel(code_local)}",
        "-drive", f"if=pflash,format=raw,unit=1,file={rel(vars_copy)}",
        "-drive", f"file={rel(args.esp)},format=raw,if=ide",
        "-boot", "order=c",
        "-serial", f"tcp:127.0.0.1:{SERIAL_PORT},server,nowait",
        "-monitor", f"tcp:127.0.0.1:{MONITOR_PORT},server,nowait",
        "-display", "none", "-no-reboot", "-no-shutdown",
    ]
    if args.disk.exists():
        cmd += [
            "-drive", f"if=none,id=virtio-disk,file={rel(args.disk)},format=raw",
            "-device", "virtio-blk-pci,drive=virtio-disk,disable-modern=on",
        ]
    log = open(out_dir / "qemu-screenshot-host.log", "wb")
    proc = subprocess.Popen(cmd, cwd=ROOT, stdin=subprocess.DEVNULL, stdout=log, stderr=subprocess.STDOUT)
    try:
        time.sleep(args.boot_delay)
        serial = socket.create_connection(("127.0.0.1", SERIAL_PORT), timeout=2)
        for line in args.line:
            serial.sendall(line.encode() + b"\r")
            time.sleep(0.6)
        time.sleep(args.wait)
        ppm = out_dir / "screen.ppm"
        if ppm.exists():
            ppm.unlink()
        monitor = socket.create_connection(("127.0.0.1", MONITOR_PORT), timeout=2)
        monitor.sendall(f"screendump {rel(ppm)}\r\n".encode())
        deadline = time.time() + 5
        while time.time() < deadline and not ppm.exists():
            time.sleep(0.1)
        time.sleep(0.5)
        monitor.sendall(b"quit\r\n")
        monitor.close()
        serial.close()
        if not ppm.exists():
            raise SystemExit("QEMU screendump was not created")
        width, height = convert_ppm(ppm, args.out)
        print(f"screenshot: {args.out} ({width}x{height})")
    finally:
        if proc.poll() is None:
            proc.terminate()
            try:
                proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                proc.kill()
        log.close()


if __name__ == "__main__":
    sys.exit(main())
