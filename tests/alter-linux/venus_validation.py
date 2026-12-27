"""Optional Vulkan synchronization validation on the host side of Venus."""
import contextlib
import os
import re
import subprocess


def verify(logs):
    loader = (logs / "qemu.log").read_text(errors="replace")
    report = (logs / "validation.log").read_text(errors="replace")
    # Different renderer processes can write two insertions before either
    # writes its newline. Count individual layer names, not whole lines.
    instances = len(re.findall(r'Insert instance layer "?VK_LAYER_KHRONOS_validation\b', loader))
    active = len(re.findall(r"Current Enables:.*VK_VALIDATION_FEATURE_ENABLE_SYNCHRONIZATION_VALIDATION_EXT",
                            report))
    # Recent layers list each enabled validator on a separate line. Count
    # only startup blocks, never an incidental occurrence in a diagnostic.
    for block in re.findall(r"Current Validation Enabled:\n((?:[ \t]+- [^\n]+\n?)+)", report):
        active += bool(re.search(r"^[ \t]+- Synchronization[ \t]*$", block, re.MULTILINE))
    if not instances or instances != active:
        raise RuntimeError(f"Host validation missing or incomplete ({active}/{instances}), see {logs}")
    diagnostic = re.search(r"^.*(?:Validation (?:Error|Warning)|VUID-|SYNC-HAZARD|UNASSIGNED-|"
                           r"^ERROR|^WARNING).*$", report, re.MULTILINE | re.IGNORECASE)
    if diagnostic:
        raise RuntimeError(f"Host Vulkan validation failed, see {logs / 'validation.log'}\n"
                           f"{diagnostic.group()[:256]}")
    print(f"PASS host Vulkan synchronization validation ({active} instances)", flush=True)


@contextlib.contextmanager
def capture_validation(logs):
    # Each renderer process opens the layer log independently. A regular
    # file can be truncated on the next open, and stdout belongs to HMP.
    # One reader drains all writers, including across client restarts.
    fifo = (logs / "validation.fifo").resolve()
    os.mkfifo(fifo, 0o600)
    successful_exit = None
    try:
        with (logs / "validation.log").open("wb") as report:
            keeper = fifo.open("r+b", buffering=0)
            with keeper, fifo.open("rb") as source:
                with subprocess.Popen(["cat"], stdin=source, stdout=report) as reader:
                    try:
                        yield dict(VK_INSTANCE_LAYERS="VK_LAYER_KHRONOS_validation",
                                   VK_LOADER_DEBUG="layer",
                                   VK_LAYER_ENABLES="", VK_LAYER_VALIDATE_SYNC="1",
                                   VK_LAYER_DEBUG_ACTION="VK_DBG_LAYER_ACTION_LOG_MSG",
                                   VK_LAYER_REPORT_FLAGS="info,warn,error",
                                   VK_LAYER_LOG_FILENAME=str(fifo))
                    except SystemExit as exit_request:
                        # Negoto ends a successful boot with SystemExit(0).
                        # Drain and check all instances before allowing it.
                        if exit_request.code not in (None, 0):
                            raise
                        successful_exit = exit_request
                    finally:
                        keeper.close()
                        try:
                            reader.wait(timeout=5)
                        except subprocess.TimeoutExpired:
                            reader.kill()
                            reader.wait()
                            raise RuntimeError("Host renderer kept validation log open")
                    if reader.returncode:
                        raise RuntimeError("Host validation log reader failed")
    finally:
        fifo.unlink()
    verify(logs)
    if successful_exit is not None:
        raise successful_exit
