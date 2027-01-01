#!/usr/bin/env python3
"""Drive SYSTEMES in QEMU over a TCP serial console (works on Windows and Linux)."""
from __future__ import annotations

import argparse
import os
import socket
import subprocess
import sys
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def find_firmware() -> tuple[Path, Path]:
    candidates = [
        Path(r"C:\Program Files\qemu\share"),
        Path("/usr/share/OVMF"),
        Path("/usr/share/edk2-ovmf/x64"),
    ]
    for base in candidates:
        if not base.exists():
            continue
        code = sorted(base.glob("edk2-x86_64-code.fd")) or sorted(base.glob("OVMF_CODE*.fd"))
        vars_files = sorted(base.glob("edk2-i386-vars.fd")) or sorted(base.glob("OVMF_VARS*.fd"))
        if code and vars_files:
            return code[0], vars_files[0]
    raise SystemExit("UEFI firmware not found")


def run_qemu(esp: Path, disk: Path | None, commands: list[bytes], boot_delay: float,
             timeout: float, debug_log: Path, firmware: tuple[Path, Path],
             port: int = 4555, iso: Path | None = None,
             wait_prompt: bool = False, extra_args: list[str] | None = None) -> tuple[int, bytes]:
    code, vars_src = firmware
    out_dir = debug_log.parent
    out_dir.mkdir(parents=True, exist_ok=True)
    # QEMU on Windows rejects absolute drive paths with a colon inside a
    # char backend option, so use paths relative to the project root.
    code_local = out_dir / "OVMF_CODE.fd"
    code_local.write_bytes(code.read_bytes())
    vars_copy = out_dir / "OVMF_VARS.fd"
    vars_copy.write_bytes(vars_src.read_bytes())
    if debug_log.exists():
        debug_log.unlink()

    def rel(path: Path) -> str:
        return os.path.relpath(path, ROOT).replace("\\", "/")

    cmd = [
        "qemu-system-x86_64", "-cpu", "max", "-machine", "q35", "-m", "512M",
        "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={rel(code_local)}",
        "-drive", f"if=pflash,format=raw,unit=1,file={rel(vars_copy)}",
        *(("-drive", f"file={rel(iso)},media=cdrom,if=ide,readonly=on", "-boot", "order=d")
          if iso is not None else
          ("-drive", f"file={rel(esp)},format=raw,if=ide", "-boot", "order=c")),
        "-serial", f"tcp:127.0.0.1:{port},server,nowait", "-monitor", "none",
        "-debugcon", f"file:{rel(debug_log)}", "-global", "isa-debugcon.iobase=0xe9",
        "-display", "none", "-no-reboot", "-no-shutdown",
        *(extra_args or []),
    ]
    if disk is not None:
        cmd += [
            "-drive", f"if=none,id=virtio-disk,file={rel(disk)},format=raw",
            "-device", "virtio-blk-pci,drive=virtio-disk",
        ]
    qemu_log = open(debug_log.parent / "qemu-host.log", "wb")
    proc = subprocess.Popen(cmd, cwd=ROOT, stdin=subprocess.DEVNULL, stdout=qemu_log,
                            stderr=subprocess.STDOUT)
    connection = None
    deadline = time.time() + 10
    while time.time() < deadline and connection is None:
        try:
            connection = socket.create_connection(("127.0.0.1", port), timeout=1)
        except OSError:
            time.sleep(0.1)
    if connection is None:
        proc.kill()
        raise SystemExit("could not connect to QEMU serial port")
    chunks: list[bytes] = []

    def reader():
        connection.settimeout(0.5)
        while True:
            try:
                data = connection.recv(4096)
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
    if wait_prompt:
        deadline = time.time() + 25
        while time.time() < deadline and proc.poll() is None:
            if b"systemes>" in b"".join(chunks):
                break
            time.sleep(0.1)
        time.sleep(0.3)
    else:
        time.sleep(boot_delay)
    for raw in commands:
        if raw.startswith(b"SLEEP "):
            time.sleep(float(raw.split()[1]))
            continue
        seen = b"".join(chunks).count(b"systemes>")
        connection.sendall(raw)
        if wait_prompt:
            # Wait for the next shell prompt so serial input is never sent
            # while a command or a Ring 3 program still owns the console.
            deadline = time.time() + 10
            while time.time() < deadline and proc.poll() is None:
                if b"".join(chunks).count(b"systemes>") > seen:
                    break
                time.sleep(0.05)
            time.sleep(0.1)
        else:
            time.sleep(0.4)
    deadline = time.time() + timeout
    while time.time() < deadline and proc.poll() is None:
        time.sleep(0.1)
    if proc.poll() is None:
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
    thread.join(timeout=2)
    try:
        connection.close()
    except OSError:
        pass
    return proc.returncode if proc.returncode is not None else -1, b"".join(chunks)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--esp", type=Path, default=ROOT / "build/uefi/esp.img")
    parser.add_argument("--disk", type=Path, default=None)
    parser.add_argument("--line", action="append", default=[], help="command line to send")
    parser.add_argument("--raw", default="", help="raw bytes to send (\\r, \\n escapes)")
    parser.add_argument("--boot-delay", type=float, default=6.0)
    parser.add_argument("--timeout", type=float, default=4.0)
    parser.add_argument("--serial-out", type=Path, default=ROOT / "build/uefi/serial.log")
    parser.add_argument("--debug-out", type=Path, default=ROOT / "build/uefi/debug.log")
    parser.add_argument("--port", type=int, default=4555)
    args = parser.parse_args()
    commands: list[bytes] = []
    if args.raw:
        commands.append(args.raw.encode().decode("unicode_escape").encode("latin1"))
    for line in args.line:
        commands.append(line.encode() + b"\r")
    status, output = run_qemu(args.esp, args.disk, commands, args.boot_delay, args.timeout,
                              args.debug_out, find_firmware(), args.port)
    args.serial_out.write_bytes(output)
    print(f"QEMU_STATUS={status}")
    sys.stdout.buffer.write(output)


if __name__ == "__main__":
    main()
