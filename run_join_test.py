#!/usr/bin/env python3
"""Run thread_join_test under QEMU and capture all output continuously."""
import socket
import subprocess
import sys
import tempfile
import threading
import time
from pathlib import Path

ROOT = Path(__file__).resolve().parent
UEFI_DIR = ROOT / "build" / "uefi"
KERNEL_ISO = UEFI_DIR / "systemes-os-1.0.iso"
DISK = UEFI_DIR / "sysfs-join.img"
FIRMWARE_CODE = UEFI_DIR / "OVMF_CODE.fd"
FIRMWARE_VARS = UEFI_DIR / "OVMF_VARS.fd"


def main():
    vars_tmp = tempfile.NamedTemporaryFile(suffix=".fd", delete=False)
    vars_tmp.write(FIRMWARE_VARS.read_bytes())
    vars_tmp.close()

    serial_port = 4577
    monitor_port = 4578

    cmd = [
        "qemu-system-x86_64",
        "-cpu", "max",
        "-machine", "q35",
        "-m", "512M",
        "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={FIRMWARE_CODE}",
        "-drive", f"if=pflash,format=raw,unit=1,file={vars_tmp.name}",
        "-drive", f"file={KERNEL_ISO},media=cdrom,if=ide,readonly=on",
        "-boot", "order=d",
        "-drive", f"if=none,id=virtio-disk,file={DISK},format=raw",
        "-device", "virtio-blk-pci,drive=virtio-disk,disable-modern=on",
        "-serial", f"tcp:127.0.0.1:{serial_port},server,nowait",
        "-monitor", f"tcp:127.0.0.1:{monitor_port},server,nowait",
        "-debugcon", f"file:{UEFI_DIR}/qemu-join-debug2.log",
        "-global", "isa-debugcon.iobase=0xe9",
        "-display", "none",
        "-no-reboot",
        "-no-shutdown",
    ]

    qemu_log = open(UEFI_DIR / "qemu-join-host2.log", "wb")
    proc = subprocess.Popen(cmd, cwd=ROOT, stdin=subprocess.DEVNULL,
                            stdout=qemu_log, stderr=subprocess.STDOUT)

    chunks = []
    reader_active = True
    serial_conn = None

    def reader_loop():
        nonlocal serial_conn
        conn = None
        deadline = time.time() + 15
        while time.time() < deadline and conn is None:
            try:
                conn = socket.create_connection(("127.0.0.1", serial_port), timeout=2)
            except OSError:
                time.sleep(0.2)
        if conn is None:
            return
        serial_conn = conn
        conn.settimeout(0.5)
        while reader_active:
            try:
                data = conn.recv(4096)
                if not data:
                    break
                chunks.append(data)
            except socket.timeout:
                if proc.poll() is not None:
                    break
                continue
            except OSError:
                break

    reader_thread = threading.Thread(target=reader_loop, daemon=True)
    reader_thread.start()

    time.sleep(2.0)

    def get_output():
        return b"".join(chunks).decode("latin1", errors="replace").replace("\r", "")

    def wait_for_prompt(timeout=30):
        deadline = time.time() + timeout
        while time.time() < deadline:
            if "systemes>" in get_output():
                return True
            time.sleep(0.1)
        return False

    def send_command_and_wait(cmd_str, wait_seconds=30):
        """Send command and capture ALL output for wait_seconds."""
        before = get_output()
        if serial_conn:
            serial_conn.sendall((cmd_str + "\r").encode("latin1"))
        # Wait and capture all output
        time.sleep(wait_seconds)
        after = get_output()
        return after[len(before):]

    try:
        if not wait_for_prompt(30):
            print("FAIL: Shell prompt not reached")
            print(f"Output: {repr(get_output())}")
            sys.exit(1)
        print("SHELL PROMPT: PASS")

        output = send_command_and_wait("run /bin/thread_join_test.elf", wait_seconds=30)
        print(f"OUTPUT:\n{output}")
        print(f"---END OUTPUT---")

        # Strict validation: a program launch is only evidence of success when
        # the shell reports an exit status of 0. A PASS marker in the program's
        # own output is NOT sufficient (the WP1.3b false-positive defect).
        sys.path.insert(0, str(ROOT / "scripts"))
        from qemu_test_harness import verify_command_exit_status
        ok, message = verify_command_exit_status("run /bin/thread_join_test.elf", output)
        print(message)
        if not ok:
            sys.exit(1)
        if "thread_join_test: PASS" not in output:
            print("THREAD_JOIN_TEST: FAIL (program did not report all sub-tests PASS)")
            sys.exit(1)
        print("THREAD_JOIN_TEST: PASS (exit status 0)")

    finally:
        reader_active = False
        if serial_conn:
            serial_conn.close()
        proc.terminate()
        try:
            proc.wait(timeout=5)
        except subprocess.TimeoutExpired:
            proc.kill()
        import os
        os.unlink(vars_tmp.name)


if __name__ == "__main__":
    main()
