"""Keep the UtD placement inventory aligned with the Linux entry points."""

import collections
from pathlib import Path
import re
import unittest


ALTER = Path(__file__).resolve().parents[2] / "nanami/servers/apps/alter"
LINUX = ALTER / "shared/src/personality/linux"


def calls(source):
    return {name.lower() for name in re.findall(r"\bSYS_([A-Z0-9_]+)\b", source)}


class DispatchInventory(unittest.TestCase):
    def test_checked_transfer_rpcs_go_through_guest_memory(self):
        checked = re.compile(r"\brequest_process_memory_(?:read|write)v?_checked\b")
        sources = [LINUX.with_suffix(".rs"), *LINUX.rglob("*.rs")]
        callers = {path for path in sources if checked.search(path.read_text())}
        self.assertEqual(callers, {LINUX / "guest_memory.rs"})

    def test_all_dispatch_entries_have_one_placement(self):
        rows = collections.defaultdict(list)
        for line in (ALTER / "linux/utd.md").read_text().splitlines():
            if line.startswith(("| Local |", "| Controller |")):
                _, placement, names, *_ = line.split("|")
                rows[placement.strip()].extend(re.findall(r"`(\w+)`", names))
        counts = collections.Counter(rows["Local"] + rows["Controller"])
        self.assertEqual({name for name, count in counts.items() if count != 1}, set())
        for arch in ("x86_64", "aarch64"):
            self.assertEqual(set(counts), calls((LINUX / f"arch/{arch}.rs").read_text()))
        controller = LINUX.with_suffix(".rs").read_text().split("pub fn dispatch_syscall(", 1)[1]
        unix = (LINUX / "unix.rs").read_text()
        self.assertEqual(set(counts), calls(controller) | calls(unix))
        self.assertEqual(set(rows["Local"]), calls((LINUX / "local_calls.rs").read_text()))


if __name__ == "__main__":
    unittest.main()
