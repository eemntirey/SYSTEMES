#!/usr/bin/env python3
"""
QEMU/OVMF Test Harness for SYSTEMES OS 1.0 — Phase H.

Provides robust, reusable infrastructure for automated end-to-end testing:
- QEMU process management with proper cleanup
- Serial/TCP console interaction with command/response protocol
- Debug port (0xE9) capture for kernel boot markers
- Deterministic boot sequence validation
- Shell command execution with response verification
- Reboot/persistence testing
- Cross-platform (Windows/Linux) with QEMU availability detection
"""

from __future__ import annotations

import argparse
import atexit
import os
import re
import signal
import socket
import subprocess
import sys
import tempfile
import threading
import time
from dataclasses import dataclass, field
from pathlib import Path
from typing import Optional, List, Dict, Any, Tuple

# Add scripts to path for imports
ROOT = Path(__file__).resolve().parent.parent
SCRIPTS_DIR = ROOT / "scripts"
sys.path.insert(0, str(SCRIPTS_DIR))

from qemu_drive import find_firmware  # noqa: E402

UEFI_DIR = ROOT / "build" / "uefi"
USERLAND_DIR = ROOT / "build" / "userland"
ESP = UEFI_DIR / "esp.img"
ISO = UEFI_DIR / "systemes-os-1.0.iso"
KERNEL_BIN = UEFI_DIR / "KERNEL.BIN"

# Boot validation markers (must match kernel/src/boot.rs)
BOOT_MARKERS = {
    "kernel_entry": b"SYSTEMES: kernel entry reached",
    "uefi_memory_map": b"SYSTEMES: UEFI memory map accepted",
    "frame_allocator": b"SYSTEMES: physical frame allocator initialized",
    "cpu_nx": b"SYSTEMES: CPU NX capability detected",
    "gdt_initialized": b"SYSTEMES: GDT initialized",
    "tss_verified": b"SYSTEMES: TSS TR=0x18 verified",
    "paging_active": b"SYSTEMES: kernel code RX, rodata R-NX",
    "cr0_wp": b"SYSTEMES: CR0.WP supervisor write protection",
    "wx_verified": b"SYSTEMES: W^X 4 KiB page permissions verified",
    "smep_smap": b"SYSTEMES: supervisor access protection smep=",
    "kernel_heap": b"SYSTEMES: 1 MiB dynamic kernel heap initialized",
    "framebuffer": b"SYSTEMES: GOP framebuffer console initialized",
    "apic_timer": b"SYSTEMES: Local APIC timer calibrated",
    "scheduler": b"SYSTEMES: BSP scheduler initialized",
    "serial_uart": b"SYSTEMES: serial UART initialized",
    "rootfs_mount": b"SYSTEMES: root filesystem mounted",
    "no_rootfs": b"SYSTEMES: no virtio-blk disk found",
    "kernel_ok": b"SYSTEMES_KERNEL_OK",
    "kernel_fail": b"SYSTEMES_KERNEL_FAIL",
    "shell_ready": b"SYSTEMES: userland shell ready",
    "shell_starting": b"SYSTEMES: starting interactive shell",
    "apic_unavailable": b"SYSTEMES: Local APIC unavailable",
    "smp_unavailable": b"SYSTEMES: SMP unavailable",
}

SHELL_PROMPT = b"systemes>"

EXIT_STATUS_PATTERN = re.compile(r"(?:\[run\]|\[exec\]) exited with status (-?\d+)")


def is_program_command(command: str) -> bool:
    """True when the shell command launches a Ring 3 program (reports a status)."""
    stripped = command.strip()
    return stripped.startswith("run ") or stripped.startswith("exec ")


def command_exit_statuses(output: str) -> List[int]:
    """Parse every program exit status line emitted by the kernel shell."""
    return [int(match.group(1)) for match in EXIT_STATUS_PATTERN.finditer(output)]


def verify_command_exit_status(command: str, output: str) -> Tuple[bool, str]:
    """Evaluate whether a shell command is evidence of a clean (status 0) run.

    Program launches (`run`/`exec`) MUST report an exit status and it must be 0.
    A missing status line is a failure: absence of evidence is not success.
    Non-program shell commands have no exit-status line and are not judged here.
    """
    statuses = command_exit_statuses(output)
    if not statuses:
        if is_program_command(command):
            return False, f"FAIL: no exit status reported for command: {command}"
        return True, f"PASS: shell command without program exit status: {command}"
    nonzero = [status for status in statuses if status != 0]
    if nonzero:
        return False, (
            f"FAIL: command '{command}' exited with status {nonzero[-1]} (expected 0)"
        )
    return True, f"PASS: command '{command}' exited with status 0"


@dataclass
class BootValidationResult:
    """Result of boot sequence validation."""
    passed: bool
    markers_found: List[str]
    markers_missing: List[str]
    kernel_failures: List[str]
    debug_log: str
    serial_output: str


@dataclass
class QEMUProcess:
    """Managed QEMU process with cleanup."""
    proc: subprocess.Popen
    serial_port: int
    monitor_port: int
    debug_log: Path
    temp_files: List[Path] = field(default_factory=list)

    def terminate(self) -> None:
        """Terminate QEMU and clean up temp files."""
        if self.proc.poll() is None:
            self.proc.terminate()
            try:
                self.proc.wait(timeout=5)
            except subprocess.TimeoutExpired:
                self.proc.kill()
                self.proc.wait()
        for tf in self.temp_files:
            try:
                tf.unlink()
            except OSError:
                pass


class QEMUTestHarness:
    """
    Main test harness for QEMU/OVMF automated testing.
    
    Usage:
        harness = QEMUTestHarness()
        result = harness.boot_and_validate(iso=True, disk=my_disk)
        if result.passed:
            harness.run_commands(["version", "ls", "run /bin/hello.elf"])
        harness.shutdown()
    """

    def __init__(
        self,
        iso_path: Optional[Path] = None,
        esp_path: Optional[Path] = None,
        kernel_bin: Optional[Path] = None,
        memory_mb: int = 512,
        cpu_model: str = "max",
        machine: str = "q35",
        debug: bool = False,
    ):
        self.iso_path = iso_path or ISO
        self.esp_path = esp_path or ESP
        self.kernel_bin = kernel_bin or KERNEL_BIN
        self.memory_mb = memory_mb
        self.cpu_model = cpu_model
        self.machine = machine
        self.debug = debug

        self.qemu_proc: Optional[QEMUProcess] = None
        self.serial_conn: Optional[socket.socket] = None
        self.monitor_conn: Optional[socket.socket] = None
        self.debug_log: Optional[Path] = None
        self.serial_port = 4555
        self.monitor_port = 4556
        self._chunks: List[bytes] = []
        self._reader_thread: Optional[threading.Thread] = None
        self._reader_active = False

        # Register cleanup
        atexit.register(self.cleanup)

    def _find_free_port(self, start: int) -> int:
        """Find a free TCP port starting from `start`."""
        port = start
        while port < start + 100:
            try:
                with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
                    s.bind(("127.0.0.1", port))
                    return port
            except OSError:
                port += 1
        raise RuntimeError(f"No free port found in range {start}-{start+100}")

    def _create_temp_firmware(self, code: bytes, vars_: bytes) -> Tuple[Path, Path]:
        """Create temporary firmware files for QEMU."""
        # Use NamedTemporaryFile with delete=False for explicit cleanup control
        code_fd, code_path_str = tempfile.mkstemp(prefix="OVMF_CODE_", suffix=".fd")
        vars_fd, vars_path_str = tempfile.mkstemp(prefix="OVMF_VARS_", suffix=".fd")
        try:
            with os.fdopen(code_fd, 'wb') as f:
                f.write(code)
            with os.fdopen(vars_fd, 'wb') as f:
                f.write(vars_)
        except Exception:
            # Cleanup on failure
            for p in (code_path_str, vars_path_str):
                try:
                    os.unlink(p)
                except OSError:
                    pass
            raise
        return Path(code_path_str), Path(vars_path_str)

    def start(
        self,
        disk: Optional[Path] = None,
        iso: bool = False,
        extra_args: Optional[List[str]] = None,
        label: str = "test",
    ) -> None:
        """
        Start QEMU with the configured configuration.
        
        Args:
            disk: Optional disk image (SYSFS2/FAT32) to attach as virtio-blk
            iso: If True, boot from ISO (El Torito); else boot from ESP
            extra_args: Additional QEMU command-line arguments
            label: Label for debug log files
        """
        # Find firmware
        code, vars_src = find_firmware()
        code_path, vars_path = self._create_temp_firmware(code.read_bytes(), vars_src.read_bytes())

        # Find free ports
        self.serial_port = self._find_free_port(4555)
        self.monitor_port = self._find_free_port(4556)

        # Debug log
        UEFI_DIR.mkdir(parents=True, exist_ok=True)
        self.debug_log = UEFI_DIR / f"qemu-debug-{label}-{int(time.time())}.log"
        if self.debug_log.exists():
            self.debug_log.unlink()

        def rel(path: Path) -> str:
            return os.path.relpath(path, ROOT).replace("\\", "/")

        # Build QEMU command
        cmd = [
            "qemu-system-x86_64",
            "-cpu", self.cpu_model,
            "-machine", self.machine,
            "-m", f"{self.memory_mb}M",
            "-drive", f"if=pflash,format=raw,unit=0,readonly=on,file={rel(code_path)}",
            "-drive", f"if=pflash,format=raw,unit=1,file={rel(vars_path)}",
        ]

        if iso:
            if not self.iso_path.exists():
                raise FileNotFoundError(f"ISO not found: {self.iso_path}")
            cmd += [
                "-drive", f"file={rel(self.iso_path)},media=cdrom,if=ide,readonly=on",
                "-boot", "order=d",
            ]
        else:
            cmd += [
                "-drive", f"file={rel(self.esp_path)},format=raw,if=ide",
                "-boot", "order=c",
            ]

        if disk:
            if not disk.exists():
                raise FileNotFoundError(f"Disk image not found: {disk}")
            cmd += [
                "-drive", f"if=none,id=virtio-disk,file={rel(disk)},format=raw",
                "-device", "virtio-blk-pci,drive=virtio-disk,disable-modern=on",
            ]

        cmd += [
            "-serial", f"tcp:127.0.0.1:{self.serial_port},server,nowait",
            "-monitor", f"tcp:127.0.0.1:{self.monitor_port},server,nowait",
            "-debugcon", f"file:{rel(self.debug_log)}",
            "-global", "isa-debugcon.iobase=0xe9",
            "-display", "none",
            "-no-reboot",
            "-no-shutdown",
        ]

        if extra_args:
            cmd += extra_args

        if self.debug:
            print(f"QEMU CMD: {' '.join(cmd)}", file=sys.stderr)

        qemu_log = UEFI_DIR / f"qemu-host-{label}.log"
        qemu_log_handle = qemu_log.open("wb")

        self.qemu_proc = QEMUProcess(
            proc=subprocess.Popen(
                cmd,
                cwd=ROOT,
                stdin=subprocess.DEVNULL,
                stdout=qemu_log_handle,
                stderr=subprocess.STDOUT,
            ),
            serial_port=self.serial_port,
            monitor_port=self.monitor_port,
            debug_log=self.debug_log,
            temp_files=[code_path, vars_path, qemu_log],
        )

        # Wait for serial port to be ready
        self._connect_serial()
        self._connect_monitor()

        # Start reader thread
        self._chunks = []
        self._reader_active = True
        self._reader_thread = threading.Thread(target=self._reader_loop, daemon=True)
        self._reader_thread.start()

        # Wait a bit for boot to start
        time.sleep(1.0)

    def _connect_serial(self, timeout: float = 15.0) -> None:
        """Connect to QEMU serial TCP port."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                self.serial_conn = socket.create_connection(("127.0.0.1", self.serial_port), timeout=2)
                self.serial_conn.settimeout(0.5)
                return
            except OSError:
                time.sleep(0.2)
        raise RuntimeError(f"Could not connect to QEMU serial port {self.serial_port} after {timeout}s")

    def _connect_monitor(self, timeout: float = 10.0) -> None:
        """Connect to QEMU monitor TCP port."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            try:
                self.monitor_conn = socket.create_connection(("127.0.0.1", self.monitor_port), timeout=2)
                self.monitor_conn.settimeout(1.0)
                # Read initial monitor prompt
                self._read_monitor()
                return
            except OSError:
                time.sleep(0.2)
        raise RuntimeError(f"Could not connect to QEMU monitor port {self.monitor_port} after {timeout}s")

    def _read_monitor(self) -> str:
        """Read available data from monitor connection."""
        if not self.monitor_conn:
            return ""
        try:
            data = self.monitor_conn.recv(4096)
            return data.decode("latin1", errors="replace")
        except (socket.timeout, OSError):
            return ""

    def _reader_loop(self) -> None:
        """Background thread reading from serial connection."""
        if not self.serial_conn:
            return
        self.serial_conn.settimeout(0.5)
        while self._reader_active:
            try:
                data = self.serial_conn.recv(4096)
                if not data:
                    break
                self._chunks.append(data)
            except socket.timeout:
                if self.qemu_proc and self.qemu_proc.proc.poll() is not None:
                    break
                continue
            except OSError:
                break

    def get_serial_output(self) -> str:
        """Get accumulated serial output as string."""
        return b"".join(self._chunks).decode("latin1", errors="replace").replace("\r", "")

    def get_debug_log(self) -> str:
        """Read debug log file."""
        if self.debug_log and self.debug_log.exists():
            return self.debug_log.read_bytes().decode("latin1", errors="replace")
        return ""

    def wait_for_prompt(self, timeout: float = 30.0) -> bool:
        """Wait for shell prompt to appear."""
        deadline = time.time() + timeout
        while time.time() < deadline:
            output = self.get_serial_output()
            if SHELL_PROMPT in output.encode("latin1", errors="replace"):
                return True
            time.sleep(0.1)
        return False

    def send_command(self, command: str, wait_prompt: bool = True, timeout: float = 10.0) -> str:
        """
        Send a command to the shell and optionally wait for next prompt.
        
        Returns the new serial output since the command was sent.
        """
        if not self.serial_conn:
            raise RuntimeError("Serial connection not established")

        # Count prompts before sending
        before_output = self.get_serial_output()
        before_prompts = before_output.count("systemes>")

        # Send command
        self.serial_conn.sendall((command + "\r").encode("latin1"))

        if not wait_prompt:
            time.sleep(0.3)
            return self.get_serial_output()

        # Wait for next prompt
        deadline = time.time() + timeout
        while time.time() < deadline:
            current_output = self.get_serial_output()
            current_prompts = current_output.count("systemes>")
            if current_prompts > before_prompts:
                # Return only the new output
                new_output = current_output[len(before_output):]
                return new_output
            time.sleep(0.05)

        # Timeout - return whatever we have
        return self.get_serial_output()[len(before_output):]

    def send_keys(self, keys: List[str]) -> None:
        """Send keystrokes via QEMU monitor sendkey."""
        if not self.monitor_conn:
            raise RuntimeError("Monitor connection not established")
        for key in keys:
            self.monitor_conn.sendall(f"sendkey {key}\n".encode())
            time.sleep(0.15)

    def validate_boot(
        self,
        required_markers: Optional[List[str]] = None,
        timeout: float = 30.0,
        poll_interval: float = 0.1,
    ) -> BootValidationResult:
        """
        Validate boot markers, waiting for asynchronous QEMU boot completion.

        QEMU is started in a separate process; reading the debug file immediately
        after start() races firmware/kernel startup and can observe an empty or
        incomplete file. Poll until all required markers appear, a kernel failure
        is reported, or the bounded timeout expires.
        """
        if required_markers is None:
            required_markers = [
                "kernel_entry", "uefi_memory_map", "frame_allocator",
                "cpu_nx", "gdt_initialized", "tss_verified",
                "paging_active", "cr0_wp", "wx_verified",
                "smep_smap", "kernel_heap", "apic_timer",
                "scheduler", "serial_uart", "kernel_ok",
                "shell_starting",
            ]

        deadline = time.monotonic() + max(0.0, timeout)
        while True:
            debug = self.get_debug_log()
            debug_bytes = debug.encode("latin1", errors="replace")
            markers_missing = [
                marker for marker in required_markers
                if marker not in BOOT_MARKERS or BOOT_MARKERS[marker] not in debug_bytes
            ]
            kernel_failures = [
                line.strip()
                for line in debug.split("\n")
                if "SYSTEMES_KERNEL_FAIL" in line
            ]
            if not markers_missing or kernel_failures or time.monotonic() >= deadline:
                break
            if self.qemu_proc and self.qemu_proc.proc.poll() is not None:
                break
            time.sleep(max(0.01, poll_interval))

        markers_found = [
            marker for marker in required_markers
            if marker in BOOT_MARKERS and BOOT_MARKERS[marker] in debug_bytes
        ]
        serial = self.get_serial_output()
        return BootValidationResult(
            passed=not markers_missing and not kernel_failures,
            markers_found=markers_found,
            markers_missing=markers_missing,
            kernel_failures=kernel_failures,
            debug_log=debug,
            serial_output=serial,
        )

    def check_command_exit_status(self, command: str, output: str) -> bool:
        """
        Verify that a program command exited with status 0.

        Parses the '[run] exited with status N' / '[exec] exited with status N'
        line emitted by the kernel shell. For `run`/`exec` a missing status line
        is a failure (no evidence of success); any non-zero status is a failure.
        Plain shell commands do not emit a status line and are not judged here.
        """
        ok, message = verify_command_exit_status(command, output)
        print(message)
        return ok

    def reboot(self, disk: Optional[Path] = None, iso: bool = False) -> None:
        """Reboot QEMU by terminating and restarting."""
        self.cleanup_qemu()
        time.sleep(1.0)
        self.start(disk=disk, iso=iso, label="reboot")

    def cleanup_qemu(self) -> None:
        """Clean up QEMU process and connections."""
        self._reader_active = False
        if self._reader_thread:
            self._reader_thread.join(timeout=2)
            self._reader_thread = None

        for conn in [self.serial_conn, self.monitor_conn]:
            if conn:
                try:
                    conn.close()
                except OSError:
                    pass
        self.serial_conn = None
        self.monitor_conn = None

        if self.qemu_proc:
            self.qemu_proc.terminate()
            self.qemu_proc = None

    def cleanup(self) -> None:
        """Full cleanup on exit."""
        self.cleanup_qemu()


def build_test_disk(path: Path, program_names: Tuple[str, ...] = ("hello", "sysinfo", "fs_test", "proc_test", "fork_test")) -> None:
    """Build a fresh SYSFS2 test disk with specified programs."""
    import importlib.util
    _spec = importlib.util.spec_from_file_location("make_sysfs2", ROOT / "scripts" / "make-sysfs2.py")
    _make_sysfs2 = importlib.util.module_from_spec(_spec)
    _spec.loader.exec_module(_make_sysfs2)
    make_image = _make_sysfs2.make_image

    additions = []
    for name in program_names:
        source = USERLAND_DIR / f"{name}.elf"
        if not source.exists():
            raise FileNotFoundError(f"missing userland ELF: {source} (run scripts/build-userland.py)")
        additions.append((f"bin/{name}.elf", source))
    image = make_image(32, 96, additions)
    path.write_bytes(image)
    print(f"INFO: test disk {path} ({len(image)} bytes)")


# Convenience function for simple test scripts
def run_qemu_test(
    commands: List[str],
    disk: Optional[Path] = None,
    iso: bool = False,
    required_markers: Optional[List[str]] = None,
    label: str = "test",
    timeout: float = 60.0,
) -> Tuple[bool, str, str]:
    """
    Run a complete QEMU test: boot, validate, run commands, shutdown.
    
    Returns:
        (success, serial_output, debug_log)
    """
    harness = QEMUTestHarness()
    try:
        harness.start(disk=disk, iso=iso, label=label)

        # Validate boot
        result = harness.validate_boot(required_markers)
        if not result.passed:
            return False, result.serial_output, result.debug_log

        # Run commands
        serial_parts = []
        for cmd in commands:
            output = harness.send_command(cmd)
            serial_parts.append(output)
            if not harness.check_command_exit_status(cmd, output):
                return False, "".join(serial_parts), harness.get_debug_log()

        return True, "".join(serial_parts), harness.get_debug_log()

    except Exception as e:
        return False, str(e), harness.get_debug_log()
    finally:
        harness.cleanup()


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description="QEMU Test Harness for SYSTEMES OS")
    parser.add_argument("--iso", action="store_true", help="Boot from ISO instead of ESP")
    parser.add_argument("--disk", type=Path, help="Disk image to attach")
    parser.add_argument("--cmd", action="append", help="Command to run in shell")
    parser.add_argument("--label", default="test", help="Test label for logs")
    parser.add_argument("--debug", action="store_true", help="Print QEMU command")
    parser.add_argument("--no-validate", action="store_true", help="Skip boot validation")
    args = parser.parse_args()

    harness = QEMUTestHarness(debug=args.debug)
    try:
        harness.start(disk=args.disk, iso=args.iso, label=args.label)
        
        if not args.no_validate:
            result = harness.validate_boot()
            if result.passed:
                print("BOOT VALIDATION: PASS")
            else:
                print(f"BOOT VALIDATION: FAIL - missing: {result.markers_missing}")
                print(f"Kernel failures: {result.kernel_failures}")
                sys.exit(1)
        
        if args.cmd:
            all_ok = True
            for cmd in args.cmd:
                output = harness.send_command(cmd)
                print(f"$ {cmd}")
                print(output)
                if not harness.check_command_exit_status(cmd, output):
                    all_ok = False
            if not all_ok:
                print("TEST RESULT: FAIL - one or more commands exited non-zero")
                sys.exit(1)

        print("TEST RESULT: PASS")
    except Exception as e:
        print(f"TEST RESULT: FAIL - {e}")
        sys.exit(1)
    finally:
        harness.cleanup()