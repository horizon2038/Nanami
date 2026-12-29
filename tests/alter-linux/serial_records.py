"""Match bounded diagnostic records in the interleaved serial log."""
import re

# A serial read can end between two digits. A word boundary at the
# current EOF is not evidence that the last value has arrived.
DISPLAY_BENCH = re.compile(
    r"\[ *display\.bench\] samples=[1-9]\d* local-clock=(?:true|false) "
    r"info-ns=\d+ sleep-ns=[1-9]\d* private-ns=[1-9]\d*(?=\r?\n)")


def serial_record(text, record):
    return serial_record_end(text, record) is not None


def serial_record_end(text, record):
    # Other vCPUs can insert bytes even inside a tag. Match the complete
    # record in order within a short serial burst, allowing tag padding.
    # nanami-runtime/debug.rs right-aligns the tag in a 20-byte field.
    # A compositor child can print its spawn and Linux image records in
    # the middle of the shell tag, even when preempting a single vCPU.
    # Keep a bounded search including both intervening records.
    tag, message = record[1:].split("]", 1)
    padded = f"[{tag:>20}]{message}"
    for exact in (record, padded):
        offset = text.find(exact)
        if offset >= 0:
            return offset + len(exact)
    # Appending a second record as corroboration must not increase the
    # search window for the first one.
    window = 8 * len(padded.splitlines(keepends=True)[0])
    for start in (m.start() for m in re.finditer(r"\[", text)):
        end = start + window
        cursor = start
        for byte in padded:
            pos = text.find(byte, cursor, end)
            if pos == -1:
                break
            cursor = pos + 1
        else:
            return cursor
    return None


def boot_record(text, record, *, intact_tail=None):
    """Check a full registration or session summary, including the newline."""
    tag, message = record[1:].split("]", 1)
    if record + "\n" in text or f"[{tag:>20}]{message}\n" in text:
        return True
    # Nearby service names and registrations can spell the requested line
    # as a subsequence of unrelated startup messages. A writer can be
    # interrupted more than once. Stop at the next tag in column zero.
    # Usually an embedded tag identifies an interleaved burst. A second
    # writer may already be inside its line when the burst starts. Then
    # require the caller's uninterrupted suffix and the full ordered
    # record within the byte limit imposed by serial_record.
    for burst in re.split(r"(?<=\n)(?=\[)", text):
        mixed = "[" in burst[1:] or (intact_tail is not None and intact_tail + "\n" in burst)
        if mixed and serial_record(burst, record + "\n"):
            return True
    return False


def headless_session_ready(text):
    if boot_record(text, "[system-manager] session summary ok=0 failed=0"):
        return True

    # On AArch64 the summary can start in column zero halfway through
    # Alter's file-window line. A plain subsequence match across tags
    # could take a zero from another message. Accept only an exact merge
    # of both complete streams, with no missing or unaccounted bytes.
    manager = ("[      system-manager] loaded /nanami/session-list\n"
               "[      system-manager] session summary ok=0 failed=0\n")
    alter = ("[               alter] service registered: alter-linux\n"
             "[               alter] file-window-bytes=4194304 io-quantum=65536\n")
    size = len(manager) + len(alter)
    for match in re.finditer(r"^\[", text, re.M):
        start = match.start()
        if start + size > len(text):
            break
        if text[start + size - 1] != "\n":
            continue
        # After i bytes, each possible prefix length j for the manager
        # implies exactly i - j bytes from Alter. Preserve both choices
        # when the next characters coincide.
        lengths = {0}
        for i, char in enumerate(text[start:start + size]):
            following = set()
            for j in lengths:
                if j < len(manager) and manager[j] == char:
                    following.add(j + 1)
                if i - j < len(alter) and alter[i - j] == char:
                    following.add(j)
            lengths = following
            if not lengths:
                break
        if lengths:
            return True
    return False


def display_ready(text, kind):
    """Recognize Honoka's selected backend during concurrent service startup."""
    tags = (("honoka", "ready"), ("honoka.perf", "presented"))
    backends = ("virtual", "framebuffer", "native", "unknown")
    # The tail of a concurrent decimal value may land inside " kind=".
    # Prefer a complete tag and value to any subsequence matching.
    key = r"[0-9\r\n]{0,20}".join(" kind=")
    for tag, verb in tags:
        prefix = rf"\[ *{re.escape(tag)}\] display transactions {verb}"
        # Another CPU can start a right-aligned tag just before Honoka's
        # newline. Only allow its opening bracket and tag padding here.
        value = re.search(prefix + key + r"(\w+)(\[ {0,20})?\r?\n", text)
        if value and value[1] in backends:
            return value[1] == kind
        # The bracket alone would otherwise let boot_record accept an
        # invalid value like "virtual2" as an interleaved "virtual".
        if value and value[2]:
            return False

    # A later "framebuffer ready" can share a burst with "kind=virtual"
    # and supply all the letters of a second, incorrect backend.
    matches = set()
    for tag, verb in tags:
        for backend in backends:
            tail = f" transactions {verb} kind={backend}"
            if boot_record(text, f"[{tag}] display{tail}", intact_tail=tail):
                matches.add(backend)
    if len(matches) == 1:
        return kind in matches

    # Two Alter registrations can interrupt a single Honoka line across
    # multiple column-zero tags. In that case require Honoka's subsequent
    # surface confirmation in the same bounded window, in order. Never
    # infer a second backend from an intact value or an ambiguous merge.
    if re.search(r"\[ *honoka\] display transactions ready kind=\S+\r?\n", text):
        return False
    surface = "[              honoka] GPU surface ready (shared CPU/GPU canvas)\n"
    matches = {backend for backend in backends
               if serial_record(text, f"[honoka] display transactions ready kind={backend}\n" + surface)}
    return matches == {kind}


def shell_ready(text):
    if "shell] input-ready" in text:
        return True
    # An unordered choice of lines can spell input-ready from "input-init"
    # followed by e.g. "memory" and "ready". For the interleaved case,
    # start at the compositor's handoff, after early boot logging.
    marker = re.search(r"honoka\] (?:initial render done|online)", text)
    return marker is not None and serial_record(text[marker.end():], "[shell] input-ready")


def honoka_ready(text):
    if "[              honoka] online" in text or "[              honoka] initial render done" in text:
        return True
    # The first Venus query can overlap both compositor messages. Require
    # the whole completion after render start and a separate input handoff.
    if not shell_ready(text):
        return False
    start = serial_record_end(text, "[honoka] initial render start")
    return start is not None and serial_record(text[start:], "[honoka] initial render done")
