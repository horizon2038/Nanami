#!/usr/bin/env python3
"""Hold an AP before paging; release it after observing the BSP's startup state.

Only disposable copies of the Kernel ELF and disk image are modified. The
production Kernel needs no fault-injection options. QEMU's physical GDB memory
access releases the gate; serial logs prove arrival in normal Nanami userland.

Example (repeat with --stage native-state, or --expect init-error):
  python3 tests/boot/ap-startup.py --image out/boot-sync-fixed/nanami-tinycore.img \
    --kernel spencer/A9N/build/x86_64-pc99-release-ninja/src/kernel/kernel.elf \
    --logs out/boot-sync-review/ap-delay

With a pre-fix Kernel, --expect fault reproduces the early unmap;
--stage native-state --expect stale-target reproduces premature APIC ID export.
"""
import argparse
import json
import pathlib
import re
import shutil
import socket
import struct
import subprocess
import tempfile
import time

REPO = pathlib.Path(__file__).resolve().parents[2]
STUB_OFFSET = 0x700
GATE_OFFSET = 0x800
ESP_OFFSET = 1024 * 1024
HIGHER_HALF = 0xffff800000000000
BOOT_ARCH_OFFSET = 8 * (3 + 5)  # MemoryInfo and InitImageInfo in the existing boot ABI.
CPU_TARGET_COUNT = 16


def symbols(kernel):
    output = subprocess.check_output(["llvm-nm", "--numeric-sort", str(kernel)], text=True)
    return {parts[2]: int(parts[0], 16) for line in output.splitlines()
            if len(parts := line.split()) == 3}


def delayed_kernel(kernel, output, work, stage):
    names = symbols(kernel)
    source = names["__boot_ap_trampoline_original_start"]
    target = names["__boot_ap_trampoline_start"]
    data = bytearray(kernel.read_bytes())
    assert data[:7] == b"\x7fELF\x02\x01\x01"
    headers = struct.unpack_from("<Q", data, 32)[0]
    header_size, count = struct.unpack_from("<HH", data, 54)
    assert header_size == 56

    def file_offset(address):
        for index in range(count):
            fields = struct.unpack_from("<IIQQQQQQ", data, headers + index * header_size)
            kind, _, offset, virtual, _, filesz, _, _ = fields
            if kind == 1 and virtual <= address < virtual + filesz:
                return offset + address - virtual
        raise RuntimeError(f"No loaded bytes at {address:#x}")

    for index in range(count):
        header = headers + index * header_size
        kind, _, offset, _, physical, filesz, memsz, _ = struct.unpack_from("<IIQQQQQQ", data, header)
        if kind != 1 or not physical <= source < physical + filesz:
            continue
        start = offset + source - physical
        stub_address = source + STUB_OFFSET
        gate_address = source + GATE_OFFSET
        entry = names["boot_ap_32"]
        return_address = target + entry - source + 6
        native = stage == "native-state"
        if native:
            stub_address += HIGHER_HALF
            gate_address += HIGHER_HALF
        stub = work / "ap-delay.bin"
        subprocess.run(["nasm", "-f", "bin", f"-DSTUB_ADDRESS={stub_address}",
                        f"-DGATE_ADDRESS={gate_address}", f"-DRETURN_ADDRESS={return_address}",
                        f"-DAP_ENTRY={names['x86_64_ap_entry']}", f"-DNATIVE_STATE={int(native)}",
                        "-o", str(stub),
                        str(pathlib.Path(__file__).with_name("ap-delay.asm"))], check=True)
        code = stub.read_bytes()
        assert STUB_OFFSET + len(code) < GATE_OFFSET
        end = source - physical + GATE_OFFSET + 2
        assert end < 4096 and all(value in (0, 0xcc) for value in data[offset + filesz:offset + end])
        if native:
            address = file_offset(names["boot_ap_higher_half"])
            assert data[address:address + 2] == b"\x48\xb8"
            assert struct.unpack_from("<Q", data, address + 2)[0] == names["x86_64_ap_entry"]
            struct.pack_into("<Q", data, address + 2, stub_address)
        else:
            address = file_offset(entry)
            assert data[address:address + 6] == b"\x66\xb8\x10\x00\x8e\xd8"
            displacement = stub_address - (target + entry - source + 5)
            data[address:address + 6] = b"\xe9" + struct.pack("<i", displacement) + b"\x90"
        data[start + STUB_OFFSET:start + STUB_OFFSET + len(code)] = code
        data[start + GATE_OFFSET:start + GATE_OFFSET + 2] = bytes(2)
        struct.pack_into("<QQ", data, header + 32, max(filesz, end), max(memsz, end))
        output.write_bytes(data)
        counter = next(value - HIGHER_HALF for name, value in names.items()
                       if name.endswith("current_cpu_numberE"))
        guards = {name: value - HIGHER_HALF for name, value in names.items() if name.startswith("_ZGV")}
        return source + GATE_OFFSET, names["__kernel_pml4"], counter, names["boot_ap_loop"], guards
    raise RuntimeError("No loadable AP trampoline")


class Debugger:
    def __init__(self, path):
        self.connection = socket.socket(socket.AF_UNIX)
        self.connection.settimeout(5)
        self.connection.connect(str(path))
        self.command("?")
        assert self.command("Qqemu.PhyMemMode:1") == "OK"

    def receive(self):
        while (byte := self.connection.recv(1)) != b"$":
            if not byte:
                raise RuntimeError("GDB connection closed")
        data = bytearray()
        while (byte := self.connection.recv(1)) != b"#":
            if not byte:
                raise RuntimeError("GDB connection closed")
            data.extend(byte)
        checksum = self.connection.recv(2)
        assert int(checksum, 16) == sum(data) % 256
        self.connection.sendall(b"+")
        return data.decode()

    def command(self, command):
        raw = command.encode()
        self.connection.sendall(b"$" + raw + b"#" + f"{sum(raw) % 256:02x}".encode())
        return self.receive()

    def read(self, address, length):
        return bytes.fromhex(self.command(f"m{address:x},{length:x}"))

    def write(self, address, data):
        assert self.command(f"M{address:x},{len(data):x}:{data.hex()}") == "OK"

    def register(self, cpu, number):
        assert self.command(f"Hg{cpu + 1:x}") == "OK"
        return int.from_bytes(bytes.fromhex(self.command(f"p{number:x}")), "little")

    def release(self, gate):
        self.write(gate, b"\x01")
        assert self.command("D") == "OK"
        self.connection.close()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--image", type=pathlib.Path, required=True)
    parser.add_argument("--kernel", type=pathlib.Path, required=True)
    parser.add_argument("--logs", type=pathlib.Path, required=True)
    parser.add_argument("--expect", choices=["boot", "fault", "stale-target", "init-error"], default="boot")
    parser.add_argument("--stage", choices=["before-paging", "native-state"], default="before-paging")
    parser.add_argument("--memory", default="64G")
    parser.add_argument("--timeout", type=float, default=45)
    args = parser.parse_args()
    assert args.image.is_file() and args.kernel.is_file()
    args.logs.mkdir(parents=True, exist_ok=True)
    serial = args.logs.resolve() / "serial.log"
    debug = args.logs.resolve() / "cpu.log"
    firmware = REPO / "spencer/a9nloader-rs/tools"
    with tempfile.TemporaryDirectory(prefix="nanami-ap-startup-") as temporary:
        work = pathlib.Path(temporary)
        patched = work / "kernel.elf"
        gate, pml4, counter, ap_loop, guards = delayed_kernel(args.kernel, patched, work, args.stage)
        image = work / "boot.img"
        shutil.copyfile(args.image, image)
        subprocess.run(["mcopy", "-o", "-i", f"{image}@@{ESP_OFFSET}", str(patched),
                        "::/kernel/kernel.elf"], check=True)
        variables = work / "OVMF_VARS.fd"
        shutil.copyfile(firmware / "OVMF_VARS.fd", variables)
        command = ["qemu-system-x86_64", "-machine", "pc,hpet=on,i8042=off",
                   "-cpu", "max", "-smp", "2", "-m", args.memory, "-accel", "tcg,thread=multi",
                   "-display", "none", "-vga", "std", "-serial", f"file:{serial}",
                   "-qmp", "stdio", "-gdb", f"unix:{work / 'gdb.sock'},server=on,wait=off",
                   "-nic", "none", "-fw_cfg", "name=opt/ovmf/X-PciMmio64Mb,string=0",
                   "-device", "qemu-xhci,id=xhci,addr=6,msi=off,msix=off",
                   "-device", "usb-kbd,bus=xhci.0,port=1", "-device", "usb-mouse,bus=xhci.0,port=2",
                   "-drive", f"if=pflash,format=raw,readonly=on,file={firmware / 'OVMF_CODE.fd'}",
                   "-drive", f"if=pflash,format=raw,file={variables}",
                   "-drive", f"if=none,id=disk,format=raw,snapshot=on,file={image}",
                   "-device", "usb-storage,drive=disk,bus=xhci.0,port=3,bootindex=1",
                   "-d", "cpu_reset,guest_errors", "-D", str(debug), "-no-reboot", "-no-shutdown"]
        (args.logs / "command.json").write_text(json.dumps(command, indent=2) + "\n")
        with (args.logs / "qemu.log").open("w") as errors:
            process = subprocess.Popen(command, stdin=subprocess.PIPE, stdout=subprocess.PIPE,
                                       stderr=errors, text=True)
            try:
                def qmp(operation):
                    process.stdin.write(json.dumps({"execute": operation}) + "\n")
                    process.stdin.flush()
                    while (line := process.stdout.readline()):
                        response = json.loads(line)
                        if "return" in response:
                            return response["return"]
                        if "error" in response:
                            raise RuntimeError(str(response))
                    raise RuntimeError("QMP connection closed")

                qmp("qmp_capabilities")
                deadline = time.monotonic() + args.timeout
                while time.monotonic() < deadline:
                    text = serial.read_text(errors="replace") if serial.exists() else ""
                    if "IPI startup:" in text:
                        break
                    if process.poll() is not None:
                        raise RuntimeError("QEMU exited before AP startup")
                    time.sleep(0.05)
                else:
                    raise RuntimeError("AP startup was not reached")
                # Host-only delay: allow the BSP to run while the injected gate holds the AP.
                time.sleep(0.3)
                qmp("stop")
                debugger = Debugger(work / "gdb.sock")
                entered = debugger.read(gate + 1, 1)
                mapping = int.from_bytes(debugger.read(pml4, 8), "little")
                assert entered == b"\x01", "AP did not enter the injected gate"
                print(f"AP held at {args.stage}; BSP PML4[0]={mapping:#x}", flush=True)
                if args.expect == "init-error":
                    # Exhaust logical CPU allocation through the production error path.
                    debugger.write(counter, b"\xff" * 8)
                if args.stage == "native-state" and args.expect == "boot":
                    assert (debugger.register(1, 7) + 8) % 16 == 0, "AP C entry stack is misaligned"
                debugger.release(gate)
                while time.monotonic() < deadline:
                    text = serial.read_text(errors="replace")
                    cpu_log = debug.read_text(errors="replace")
                    if "Triple fault" in cpu_log:
                        assert args.expect == "fault" and mapping == 0
                        print("REPRODUCED: BSP removed the AP mapping before release; AP triple fault", flush=True)
                        result = {"outcome": "triple-fault", "identity_mapping_while_held": mapping}
                        break
                    plain = re.sub(r"\x1b\[[0-9;]*m", "", text)
                    if args.expect == "init-error" and "Failed to initialize architecture!" in plain:
                        qmp("stop")
                        debugger = Debugger(work / "gdb.sock")
                        assert debugger.register(1, 16) == ap_loop + 2, "Failed AP did not park safely"
                        debugger.connection.close()
                        print("PASS: AP initialization failure reported; failed AP halted without triple fault", flush=True)
                        result = {"outcome": "init-error", "identity_mapping_while_held": mapping}
                        break
                    if re.search(r"\[\s*honoka\] online", plain) and re.search(r"\[\s*shell\] font init end", plain):
                        qmp("stop")
                        debugger = Debugger(work / "gdb.sock")
                        info = re.search(r"Boot information: address=(0x[0-9a-fA-F]+)", plain)
                        assert info is not None
                        address = int(info[1], 16) - HIGHER_HALF + BOOT_ARCH_OFFSET + CPU_TARGET_COUNT * 8
                        targets = struct.unpack("<QQQ", debugger.read(address, 24))
                        initialized = {name: debugger.read(address, 1)[0] for name, address in guards.items()}
                        debugger.connection.close()
                        result = {"outcome": "boot", "identity_mapping_while_held": mapping,
                                  "exported_cpu_count_and_targets": targets, "constructor_guards": initialized}
                        if args.expect == "stale-target":
                            assert args.stage == "native-state" and targets == (2, 0, 0)
                            print("REPRODUCED: initialized APIC ID 1 was exported to userland as 0", flush=True)
                            result["outcome"] = "stale-target"
                        else:
                            assert args.expect == "boot" and mapping != 0 and targets == (2, 0, 1)
                            assert initialized and all(initialized.values()), "Global constructors were not called"
                            print("PASS: AP mapping and native target publication synchronized; normal desktop booted", flush=True)
                        break
                    if re.search(r"FATAL FAULT|\bPANIC\b|\bpanic(?:ked)?\b", plain, re.IGNORECASE):
                        raise RuntimeError("Guest fault; see serial.log")
                    if process.poll() is not None:
                        raise RuntimeError("QEMU exited after AP release")
                    time.sleep(0.05)
                else:
                    raise RuntimeError("No expected boot or triple fault after releasing the AP")
                (args.logs / "result.json").write_text(json.dumps(result, indent=2) + "\n")
            finally:
                if process.poll() is None:
                    process.terminate()
                try:
                    process.wait(timeout=5)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()


if __name__ == "__main__":
    main()
