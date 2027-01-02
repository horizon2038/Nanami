use crate::Word;

pub const OS_PORT_SLOT2_DESCRIPTOR: Word = 0x0802_0000_0000_0000;

pub const OS_REQUEST_IRQ_CONTROL: Word = 0x1001;
/// arg3: CPU (0xff = caller's assigned CPU), Level bit 8, Low bit 9.
/// Reply details: notification badge and encoded receiver (receive ID / target ID).
pub const IRQ_CPU_AUTO: Word = 0xff;
/// Opaque IRQ badges use a dedicated range, not GSI/vector or service work bits.
pub const IRQ_NOTIFICATION_BASE_BIT: Word = 32;
pub const IRQ_NOTIFICATION_COUNT: Word = 8;
pub const IRQ_NOTIFICATION_MASK: Word = ((1 << IRQ_NOTIFICATION_COUNT) - 1) << IRQ_NOTIFICATION_BASE_BIT;
pub const fn irq_notification_badge(ordinal: Word) -> Option<Word> {
    if ordinal >= IRQ_NOTIFICATION_COUNT {
        return None;
    }
    Some(1 << (IRQ_NOTIFICATION_BASE_BIT + ordinal))
}
pub const IRQ_LEVEL: Word = 1 << 8;
pub const IRQ_LOW: Word = 1 << 9;

/// User-space wire format; Alpha derives these fields from Platform conventions.
pub fn encode_irq_receiver(receive_id: Word, target_id: Word) -> Option<Word> {
    if receive_id > u32::MAX as Word || target_id > u32::MAX as Word {
        return None;
    }
    Some(receive_id | (target_id << 32))
}

pub fn decode_irq_receiver(encoded: Word) -> (Word, Word) {
    (encoded & u32::MAX as Word, encoded >> 32)
}

pub const OS_REQUEST_IO_PORT_CONTROL: Word = 0x1002;

pub const OS_REQUEST_SERVICE_REGISTER: Word = 0x1003;

pub const OS_REQUEST_PAGE_ALLOC: Word = 0x1004;

pub const OS_REQUEST_SERVICE_CONNECT: Word = 0x1005;

pub const OS_REQUEST_DMA_REQUEST: Word = 0x1006;
// Optional arg1. The driver accepts any page-aligned contiguous run
// of ordinary RAM, including one spanning adjacent free buddy blocks.
pub const DMA_PAGE_ALIGNED: Word = 1;

pub const OS_REQUEST_MMIO_REQUEST: Word = 0x1007;

pub const OS_REQUEST_SHARED_MEMORY_CREATE: Word = 0x1008;
// With peer=0, nonzero arg2/arg3 specify a source prefix and its length.
// Construct owned readonly RAM after copying that prefix and zeroing the tail.

pub const OS_REQUEST_SELF_PID: Word = 0x1009;

pub const OS_REQUEST_EXIT: Word = 0x100a;

pub const OS_REQUEST_INITIAL_FRAMEBUFFER_INFORMATION: Word = 0x100b;

pub const OS_REQUEST_NOTIFICATION_PORT_CREATE: Word = 0x100c;

pub const OS_REQUEST_NOTIFICATION_PORT_COPY: Word = 0x100d;

pub const OS_REQUEST_SHARED_FRAMEBUFFER_CREATE: Word = 0x100e;

pub const OS_REQUEST_HEAP_ALLOC: Word = 0x100f;

pub const OS_REQUEST_SERVICE_LIST: Word = 0x1010;

pub const OS_REQUEST_PROCESS_SPAWN: Word = 0x1011;

pub const OS_REQUEST_PROCESS_STATUS: Word = 0x1012;

pub const OS_REQUEST_PROCESS_REAP: Word = 0x1013;

pub const OS_REQUEST_MAPPING_RELEASE: Word = 0x1014;

pub const OS_REQUEST_PROCESS_KILL: Word = 0x1015;

pub const OS_REQUEST_PROCESS_SPAWN_FAULT_HANDLER: Word = 0x1016;

pub const OS_REQUEST_PROCESS_MEMORY_READ: Word = 0x1017;

pub const OS_REQUEST_PROCESS_MEMORY_WRITE: Word = 0x1018;

pub const OS_REQUEST_PROCESS_MAP_ANONYMOUS: Word = 0x1019;

pub const OS_REQUEST_PROCESS_SPAWN_FAULT_HANDLER_SUSPENDED: Word = 0x101a;

pub const OS_REQUEST_NANAMI_CONTROL: Word = 0x101b;

pub const OS_REQUEST_PROCESS_SPAWN_MEMORY: Word = 0x101c;

pub const OS_REQUEST_PROCESS_SPAWN_MEMORY_FAULT_HANDLER_SUSPENDED: Word = 0x101d;

pub const OS_REQUEST_PROCESS_SPAWN_MEMORY_SUSPENDED: Word = 0x101e;

pub const OS_REQUEST_PROCESS_EXEC_MEMORY: Word = 0x101f;
/// Optional successful EXEC_MEMORY / SPAWN_MEMORY_FAULT_HANDLER_SUSPENDED
/// response arg1. All nonempty raw LOADs have disjoint page ranges and final
/// nonzero rights, with no stack overlap. Valid only for this stopped initial
/// image, before any main-image mutation. Older Alpha replies zero.
pub const OS_PROCESS_IMAGE_FINAL_PERMISSIONS: Word = 1;

pub const OS_REQUEST_PROCESS_MEMORY_CLONE: Word = 0x1020;

pub const OS_REQUEST_PROCESS_MEMORY_COPY_WITHIN: Word = 0x1021;

pub const OS_REQUEST_PROCESS_ALIVE: Word = 0x1022;

pub const OS_REQUEST_NANAMI_INFO: Word = 0x1023;

pub const OS_REQUEST_DRIVER_PLATFORM_INFO: Word = 0x1024;

/// Share an entire caller-owned RAM allocation, preserving the caller mapping.
/// (peer PID, page-aligned caller VA, byte length) -> (caller VA, peer VA).
pub const OS_REQUEST_MAPPING_SHARE: Word = 0x1029;

/// Change a supervised process's mapping permissions without discarding backing.
/// (target PID, page-aligned VA, byte length, R/W/X bits) -> ()
pub const OS_REQUEST_PROCESS_MAPPING_PROTECT: Word = 0x102a;
/// Atomic u32 compare/exchange on supervised RAM: (PID, VA, expected, desired) -> previous.
pub const OS_REQUEST_PROCESS_MEMORY_COMPARE_EXCHANGE: Word = 0x102b;
/// Create a suspended raw task sharing a supervised task's address space.
/// args: source PID, PCB destination slot, priority, options (zero or
/// OS_TASK_PCB_DIRECTORY).
pub const OS_REQUEST_PROCESS_THREAD_CREATE: Word = 0x102c;
/// Create a suspended raw task with a private snapshot of a supervised VM.
/// args: source PID, PCB destination slot, priority, options
/// (OS_FORK_SHARE_READONLY and/or OS_TASK_PCB_DIRECTORY).
pub const OS_REQUEST_PROCESS_FORK: Word = 0x102d;
/// Ordered, permission-checked copies using caller-owned transfer descriptors.
/// args: target PID, descriptor VA, count (1..=16), reserved (zero).
pub const OS_REQUEST_PROCESS_MEMORY_READ_VECTOR: Word = 0x102e;
pub const OS_REQUEST_PROCESS_MEMORY_WRITE_VECTOR: Word = 0x102f;
/// Replace a supervised task's native capability namespace with an empty root.
/// (target PID, zero, zero, zero) -> (CPU mask or zero, TaskPlacement).
/// Only its reaper may request this. The first successful call leaves the
/// task suspended. Repeats return the current placement without stopping it.
/// Alpha retains its management capabilities. The restriction survives exec
/// and is inherited by fork/thread.
/// Legacy supervisors can continue to ignore both reply details.
pub const OS_REQUEST_PROCESS_SEAL_CAPABILITIES: Word = 0x1030;
/// Query/detach private fork aliases: (PID, VA, bytes, mode) -> needs-detach.
/// DETACH requires the reaper to have quiesced every task sharing the VM.
/// Successful detach preserves bytes and R/W/X; only backing becomes private.
pub const OS_REQUEST_PROCESS_PRIVATE_WRITE: Word = 0x1031;
/// Borrow one sealed child's readable private RAM page at a caller-chosen VA.
/// (target PID, target page VA, local page VA, 0); no Frame descriptor is returned.
/// The trusted native supervisor retains the ordinary management Frame copy.
/// The page is pinned until MAPPING_RELEASE, not a live address-space view.
/// The supervisor must invalidate its cached view after backing/protection changes.
pub const OS_REQUEST_PROCESS_READ_VIEW: Word = 0x1032;
/// Borrow one currently writable, unshared private RAM page from a sealed child.
/// Same arguments/lifetime as READ_VIEW; the trusted supervisor must invalidate
/// before backing/protection changes. Never grants guest mapping authority.
pub const OS_REQUEST_PROCESS_WRITE_VIEW: Word = 0x1033;
/// Map native caller-owned immutable RAM into a sealed supervised task privately.
/// (target PID, destination VA, page-rounded bytes, descriptor VA) -> ().
/// Descriptor: [source VA, R/RX permissions]. Source must be owned read-only RAM;
/// it cannot be refilled while aliases live. DETACH precedes every private write.
/// On error, release any installed destination prefix; never fallback-copy over it.
pub const OS_REQUEST_PROCESS_PRIVATE_SNAPSHOT: Word = 0x1034;
/// Trusted supervisor: source VA, source bytes, final R/W/X permissions.
/// Ordinary MAP_ANONYMOUS retains its original two-word initializer contract.
// arg2 == 0 selects automatic heap placement; nonzero selects a fixed base.
// arg3 points to [source, source_bytes, permissions]; the DEFER flag adds a
// fourth word with eager prefix bytes.
pub const OS_REQUEST_PROCESS_MAP_INITIALIZED_PROTECTED: Word = 0x1035;
/// MAP_INITIALIZED_PROTECTED permission flag: a fourth descriptor word gives
/// eager prefix bytes. Only supervised sealed R mappings accept it. Every
/// byte is initialized; available huge leaves may be mapped in full, while
/// remaining small PTEs are populated by the supervisor on demand.
pub const OS_MAP_INITIALIZER_DEFER: Word = 1 << 8;
/// Fresh anonymous RW/RWX mapping under the supervisor's VM barrier. Both
/// source words must be zero. Small zero backing may be shared under COW;
/// the supervisor must mark writable-private sharing before issuing this call.
pub const OS_MAP_INITIALIZER_COW_ZERO: Word = 1 << 9;
/// Create immutable owned RAM without mapping it into the native caller.
/// (0, capacity, source VA, initialized prefix bytes) -> (source address, 0).
/// The returned address identifies backing for Alpha copies/private snapshots;
/// it is not a CPU-accessible pointer. Self MAPPING_PROTECT(R) can map it later.
/// No writable mapping/share/view of this source is permitted.
pub const OS_REQUEST_MEMORY_SOURCE_CREATE: Word = 0x1036;
/// Native streaming modes for MEMORY_SOURCE_CREATE. BEGIN uses
/// (STREAM_BEGIN, file bytes, source VA, prefix bytes) -> (identity, accepted).
/// Append uses (identity, accepted offset, source VA, bytes) with the same reply.
/// Nonfinal chunks end on a page boundary; the final append zeroes its partial
/// last page and seals the complete source. Pending/failed fills cannot be
/// shared or used as private snapshots. Ordinary MAPPING_RELEASE retires them.
/// Never retry an uncertain append or publish an unsealed fill.
/// Query (STREAM_BEGIN, 0, 0, 0) -> (STREAM_BEGIN, 1) allocates nothing;
/// older Alpha versions reject it. Clients must negotiate before beginning.
pub const OS_MEMORY_SOURCE_STREAM_BEGIN: Word = Word::MAX;
/// Populate initialized deferred snapshot backing, including a bounded cluster.
/// (supervised PID, page VA, required R/W/X bit, window) -> populated/already-present.
/// Zero window retains legacy clustering. A pure all-zero probe with the
/// version tag as window returns the tag without touching guest memory.
pub const OS_REQUEST_PROCESS_POPULATE_SNAPSHOT: Word = 0x1037;
pub const OS_SNAPSHOT_WINDOW: Word = 0x534e_1000;

/// Pages on each side of a fault, confined to the same aligned 64-page
/// window (and therefore the same leaf page table). Bounds are exclusive.
pub fn snapshot_window(page: Word, start: Word, end: Word) -> Option<Word> {
    if start == 0 || (page | start | end) & 4095 != 0 || start > page || page >= end
        || start >> 18 != (end - 1) >> 18
    { return None; }
    Some(OS_SNAPSHOT_WINDOW | ((page - start) >> 12) | ((((end - page) >> 12) - 1) << 6))
}

pub fn snapshot_window_bounds(page: Word, window: Word) -> Option<(Word, Word)> {
    let start = page.checked_sub((window & 63) << 12)?;
    let end = page.checked_add((((window >> 6) & 63) + 1) << 12)?;
    (snapshot_window(page, start, end)? == window).then_some((start, end))
}
/// Borrow a bounded vector of READ_VIEW/WRITE_VIEW pages. Arguments:
/// (supervised PID, OsPageViewEntry array VA, count, 0). Header errors install
/// no views. Otherwise OK returns (completed prefix count, first failure status),
/// with failure0 only when all entries completed. A transport/protocol error
/// leaves every requested local VA potentially installed. Release each pin
/// independently; no byte is copied and no guest permissions are elevated.
pub const OS_REQUEST_PROCESS_READ_VIEWS: Word = 0x1038;
pub const OS_REQUEST_PROCESS_WRITE_VIEWS: Word = 0x1039;
/// Release up to OS_PAGE_VIEW_VECTOR_MAX caller-local pages independently.
/// (Word array VA, count, 0, 0) -> (acknowledged-entry bitmap, echoed count).
/// Validate/copy the whole header first. A failed page does not stop later
/// releases. Missing pages acknowledge through the ordinary sparse-release
/// checks, so an uncertain reply can be retried. Unacknowledged VAs stay pinned
/// and unusable until confirmed release; no target process may be specified.
pub const OS_REQUEST_MAPPING_RELEASE_VIEWS: Word = 0x103a;
/// Read-only supervisor query: (PID, page-aligned VA, page count, 0) -> RAM bitmap.
/// Retained deferred/PROT_NONE backing is resident; querying never faults pages in.
pub const OS_REQUEST_PROCESS_MEMORY_RESIDENCY: Word = 0x103b;
/// Bounded, ordered scalar SHAREs with distinct one-page reservations.
/// (supervised PID, caller Word-array VA, count, fixed target base).
/// Copy/validate the whole header before effects. OK details are
/// (completed prefix, first failing entry's status), or (count, 0). Previous
/// successes remain installed; the failing entry has scalar SHARE's uncertain
/// rollback semantics and later entries are untouched. The supervisor keeps
/// VM peers quiescent until final permissions or rollback are acknowledged.
/// All-zero args query support without mapping: (magic, version).
pub const OS_REQUEST_MAPPING_SHARE_PAGES: Word = 0x103c;
/// Same descriptor, owner checks and prefix reply as MAPPING_SHARE_PAGES.
/// Only RAM may be mapped. Every installed alias starts with READ | WRITE
/// and no EXECUTE. Query with all zeros before relying on these rights.
pub const OS_REQUEST_MAPPING_SHARE_RW_PAGES: Word = 0x1051;
/// A native caller's existing device page -> readonly device alias. Arguments:
/// (target PID, source page VA in caller, requested target VA, zero flags).
/// Target0 means caller; target VA0 requests ordinary shared-VA placement.
/// Foreign targets must be sealed tasks supervised by this caller. No RAM
/// ownership is created. OK details are (actual target VA, one page bytes).
/// All-zero args query (magic, version) without allocating or mapping.
pub const OS_REQUEST_READONLY_DEVICE_VIEW: Word = 0x103d;
/// Ordered sparse releases of distinct one-page objects in a supervised task.
/// (target PID, page-aligned base, page count, zero). Validate shape and reaper
/// before effects; then use ordinary scalar release in ascending VA order.
/// OK details: (completed prefix, first failure status), or (count, 0).
/// The failing entry may be partially unmapped; later entries are untouched.
/// Lost/malformed replies acknowledge nothing. Keep backing and retry only
/// through the ordinary confirmed-hole/uncertain-release checks.
/// All-zero args query support without releasing anything: (magic, version).
pub const OS_REQUEST_PROCESS_MAPPING_RELEASE_PAGES: Word = 0x103e;
/// Create independently owned, zeroed RAM pages in one bounded request.
/// All-zero args query (magic, version). Otherwise arguments are
/// (caller-owned writable one-page result VA, count, nonzero cookie, zero).
/// Success writes `count` native page VAs and replies (count, cookie). Each VA
/// retains ordinary one-page SHARE/release semantics; this is not an extent.
/// Failure publishes no usable result and rolls back known created owners.
/// Unacknowledged cleanup stays pinned by Alpha. Never replay a failed create;
/// keep the result window alive and quarantine it after an uncertain reply.
pub const OS_REQUEST_MEMORY_PAGES_CREATE: Word = 0x103f;
pub const OS_MEMORY_PAGES_MAX: usize = 17;
pub const OS_MEMORY_PAGES_MAGIC: Word = 0x4d50_4743;
pub const OS_MEMORY_PAGES_VERSION: Word = 1;

/// Contiguous supervised receiver reservation. The guest and the receiver
/// use the same translations for the image (RX), fault context (R) and stack (RW).
pub const FAULT_RECEIVER_IMAGE_BYTES: Word = 4096;
pub const FAULT_RECEIVER_WINDOW_BYTES: Word = 3 * FAULT_RECEIVER_IMAGE_BYTES;
/// Private VMs can request a second RX frame before the IPC and stack pages.
/// Set this bit in arg1 only with a complete two-page image. A previous Alpha
/// rejects the non-canonical base before publishing any mapping.
pub const FAULT_RECEIVER_EXTENDED: Word = 1 << (Word::BITS - 2);
pub const FAULT_RECEIVER_PRIVATE_IMAGE_BYTES: Word = 2 * FAULT_RECEIVER_IMAGE_BYTES;
pub const FAULT_RECEIVER_PRIVATE_WINDOW_BYTES: Word = 4 * FAULT_RECEIVER_IMAGE_BYTES;
/// Optional high bit of the installation base (arg1) for all receiver types.
/// The supervisor guarantees that the receiver image never uses FPU or SIMD.
/// A stop request must still pass three zero words.
pub const FAULT_RECEIVER_NO_FPU: Word = 1 << (Word::BITS - 1);
/// Run a restricted fault receiver in the supervised task's address space.
/// Passing zero for all three payload words stops both PCBs and restores routing.
pub const OS_REQUEST_PROCESS_FAULT_RECEIVER: Word = 0x1041;
/// Install a full receiver image only if the requested target pages can
/// already be accessed without a fault. The final argument is a page VA
/// with FAULT_RECEIVER_WRITABLE set for output, clear for input. Add
/// FAULT_RECEIVER_OUTPUT_PAIR to require both adjacent writable pages.
/// No demand population or change of access rights is permitted.
pub const OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE: Word = 0x1042;
/// Hint from a supervisor about a parked child (arg0 = pid). Only a child
/// distributed by the local-fork policy can move. No CPU number is accepted.
pub const OS_REQUEST_PROCESS_PREFER_SUPERVISOR: Word = 0x1043;
/// Stackless receiver for a sealed shared VM. Only one RX page is published.
/// arg0 = thread ID, arg1 = address, arg2 = supervisor image, arg3 = image size.
pub const OS_REQUEST_PROCESS_FAULT_RECEIVER_SCALAR: Word = 0x1044;
/// Stackless identity receiver in a separate, Alpha-owned address space.
/// The image is one RX page at a fixed address. An older Alpha must reject
/// this request without publishing the page in the guest.
pub const OS_REQUEST_PROCESS_FAULT_RECEIVER_ISOLATED: Word = 0x104f;
pub const ISOLATED_RECEIVER_ADDRESS: Word = 0x0040_0000;
/// Request temporary locality for a parked task (arg0). arg1 = 1 selects
/// its supervisor, 0 restores the assigned CPU. Returns 1 while temporary.
pub const OS_REQUEST_PROCESS_BURST_PLACEMENT: Word = 0x1045;
/// Supervised sealed task (arg0). Query with arg1=0, otherwise constrain
/// the CPU set of the stopped task. The reply contains the effective mask.
pub const OS_REQUEST_PROCESS_AFFINITY: Word = 0x1050;
/// Hint for a parked worker on its supervisor's CPU. arg0 = task ID,
/// arg1 = idle online CPUs excluding the supervisor. No CPU set change.
pub const OS_REQUEST_PROCESS_BALANCE_LOCAL_WORKER: Word = 0x1052;

/// detail1 of a successful seal, placement, affinity, fork or thread
/// creation reply. Creating a thread can also move the parent off the
/// supervisor CPU. A seal reports the supervisor in source_cpu.
/// Zero in either byte means no placement was reported.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TaskPlacement {
    pub cpu: Option<Word>,
    pub source_cpu: Option<Word>,
}

impl TaskPlacement {
    pub fn encode(self) -> Word {
        let byte = |cpu: Option<Word>| cpu.filter(|&id| id < 64).map_or(0, |id| id + 1);
        byte(self.cpu) | (byte(self.source_cpu) << 8)
    }

    pub fn decode(word: Word) -> Self {
        let cpu = |byte: Word| byte.checked_sub(1).filter(|&id| id < 64);
        Self { cpu: cpu(word & 255), source_cpu: cpu((word >> 8) & 255) }
    }
}

/// Optional supervisor VM endpoint. BIND installs a badged local endpoint.
/// GRANT reserves a checked empty range. PAGE never forwards or retries.
/// Only an explicit OK with detail0=0 permits the ordinary Alpha path.
pub const OS_REQUEST_VM_WORKER_BIND: Word = 0x1046;
pub const OS_REQUEST_VM_WORKER_GRANT: Word = 0x1047;
pub const OS_REQUEST_VM_WORKER_PAGE: Word = 0x1048;
/// Private receiver only. An aligned argument admits one missing RW page.
/// Bit zero selects one checked interval of existing writable CoW aliases.
pub const OS_REQUEST_PROCESS_FAULT_RECEIVER_VM: Word = 0x1049;
pub const VM_RECEIVER_COW: Word = 1;
pub const VM_RECEIVER_SPAN: Word = OS_PRIVATE_WRITE_CLUSTER_PAGES * 4096;

/// Last complete cluster in a private anonymous RW VMA. Both the receiver
/// image and Alpha store the tagged base. No allocation or mapping is implied.
pub fn vm_cow_interval(base: Word, bytes: Word) -> Option<Word> {
    let end = base.checked_add(bytes)? & !(VM_RECEIVER_SPAN - 1);
    let start = end.checked_sub(VM_RECEIVER_SPAN)?;
    (start != 0 && start >= base && end <= 1 << 47).then_some(start)
}

pub fn vm_cow_contains(grant: Word, fault: Word) -> bool {
    let base = grant & !VM_RECEIVER_COW;
    grant & VM_RECEIVER_COW != 0 && base != 0 && base < 1 << 47
        && base & (VM_RECEIVER_SPAN - 1) == 0
        && fault & 4095 == VM_RECEIVER_COW && fault.wrapping_sub(grant) < VM_RECEIVER_SPAN
}

pub const VM_RECEIVER_FAULT: Word = 0x104a;
/// Version 8 lets a bound supervisor request a fresh page window on
/// its own worker. Version 7 was an incompatible scalar-copy experiment.
/// Version 6 added initialized maps and permission changes for sealed
/// guests. Version 5 added sparse release, version 4 fault-time snapshot
/// population, version 3 page views and batched revocation. An older
/// worker would return a definitive error for those requests. Decline the
/// optional binding on version mismatch, before any mutation is attempted.
pub const VM_WORKER_VERSION: Word = 8;
/// The worker declined before touching any state. No other reply, including
/// an IPC error, permits replaying a lifecycle operation.
pub const VM_WORKER_DECLINED: Word = 0x574b_0001;

/// Exact IPC shapes accepted on a supervisor-badged per-core endpoint.
pub const fn vm_supervisor_request(code: Word, words: u8) -> bool {
    matches!((code, words),
        (OS_REQUEST_PROCESS_STATUS | OS_REQUEST_PROCESS_ALIVE | OS_REQUEST_PROCESS_REAP, 2)
        | (OS_REQUEST_PROCESS_KILL | OS_REQUEST_VM_WORKER_GRANT, 3)
        | (OS_REQUEST_PROCESS_POPULATE_SNAPSHOT, 4 | 5)
        | (OS_REQUEST_MAPPING_RELEASE, 5)
        | (OS_REQUEST_PROCESS_MAP_INITIALIZED_PROTECTED | OS_REQUEST_PROCESS_MAPPING_PROTECT, 5)
        | (OS_REQUEST_PROCESS_PREFER_SUPERVISOR | OS_REQUEST_PROCESS_BURST_PLACEMENT
            | OS_REQUEST_PROCESS_THREAD_CREATE | OS_REQUEST_PROCESS_FORK
            | OS_REQUEST_PROCESS_READ_VIEW | OS_REQUEST_PROCESS_WRITE_VIEW
            | OS_REQUEST_PROCESS_READ_VIEWS | OS_REQUEST_PROCESS_WRITE_VIEWS
            | OS_REQUEST_MAPPING_RELEASE_VIEWS
            | OS_REQUEST_PROCESS_PRIVATE_WRITE | OS_REQUEST_PROCESS_PRIVATE_SNAPSHOT, 5))
}

/// A sparse release carries the guest PID after the address and size.
/// A zero target selects the caller on the primary and must never be
/// accepted as a supervised release by the worker.
pub const fn vm_sparse_release_target(target: Word, flags: Word) -> Option<Word> {
    if target != 0 && flags == OS_MAPPING_RELEASE_ALLOW_HOLES {
        Some(target)
    } else {
        None
    }
}

pub const VM_PAGE_NEW: Word = 1;
pub const VM_PAGE_RELEASE: Word = 2;
pub const VM_PAGE_PROTECT: Word = 3;
pub const VM_PAGE_BACKED: Word = 4;
/// Test exclusive ownership without populating or changing rights.
pub const VM_PAGE_PRIVATE: Word = 5;
/// No current backing in a grant that began with an empty VM interval.
pub const VM_PAGE_EMPTY: Word = 6;

pub const FAULT_RECEIVER_WRITABLE: Word = 2;
/// Older Alpha versions reject this bit as a misaligned page address.
pub const FAULT_RECEIVER_OUTPUT_PAIR: Word = 4;
pub const FAULT_RECEIVER_OCCUPIED: Word = 2;
pub const FAULT_RECEIVER_HAND_BACK: Word = 0x555444;
pub const FAULT_RECEIVER_BADGE: Word = 1 << (Word::BITS - 1);
pub const OS_MAPPING_RELEASE_PAGES_MAX: usize = 17;
pub const OS_MAPPING_RELEASE_PAGES_MAGIC: Word = 0x524c_5350;
pub const OS_MAPPING_RELEASE_PAGES_VERSION: Word = 1;
pub const OS_READONLY_DEVICE_VIEW_MAGIC: Word = 0x4445_5652;
pub const OS_READONLY_DEVICE_VIEW_VERSION: Word = 1;
pub const OS_MAPPING_SHARE_PAGES_MAX: usize = 17;
pub const OS_MAPPING_SHARE_PAGES_MAGIC: Word = 0x5348_5250;
pub const OS_MAPPING_SHARE_RW_PAGES_MAGIC: Word = 0x5348_5257;
pub const OS_MAPPING_SHARE_PAGES_VERSION: Word = 1;
pub const OS_MEMORY_RESIDENCY_PAGES: usize = Word::BITS as usize;
/// Supervisor-only, read-only mode of PROCESS_MEMORY_RESIDENCY (arg3).
/// Reply detail0 is 0 only for a range with no backing, ownership, device,
/// shared reservation or lazy plan; 1 means occupied. detail1 is REPLY_TAG|pages.
/// All-zero range arguments query support: (MAGIC, VERSION), without a target.
/// This is a point-in-time proof: the supervisor must keep VM users quiescent
/// until any dependent construction has completed.
pub const OS_MEMORY_RESIDENCY_FRESH_RANGE: Word = 1;
pub const OS_MEMORY_FRESH_RANGE_MAGIC: Word = 0x4652_5348;
pub const OS_MEMORY_FRESH_RANGE_VERSION: Word = 1;
pub const OS_MEMORY_FRESH_RANGE_REPLY_TAG: Word = 0x4652_0100;
pub const OS_PAGE_VIEW_VECTOR_MAX: usize = 17;
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct OsPageViewEntry {
    pub target: Word,
    pub local: Word,
}
/// PRIVATE_SNAPSHOT permission flag: descriptor adds page-aligned eager bytes.
/// Only R and RX snapshots accept it. Deferred pages retain their requested rights
/// while their PTE is deferred. A matching supervisor handles missing faults.
pub const OS_PRIVATE_SNAPSHOT_DEFER: Word = 1 << 8;
pub const OS_PRIVATE_WRITE_QUERY: Word = 0;
pub const OS_PRIVATE_WRITE_DETACH: Word = 1;
/// Sealed target, same supervisor quiescence contract as DETACH. A copied
/// pool-backed replacement may retain its old logical rights with an absent
/// PTE, ready for the caller's following PROTECT. The supervisor must support
/// POPULATE_SNAPSHOT faults if that later protection fails or is abandoned.
pub const OS_PRIVATE_WRITE_DETACH_DEFERRED: Word = 2;
/// Sealed target write-fault repair under the same VM barrier. Publish final
/// rights even when the old initialized pool leaf was absent. Repeated COW
/// aliases of one Frame may be detached in a bounded neighboring cluster.
pub const OS_PRIVATE_WRITE_DETACH_POPULATE: Word = 3;
/// A single aligned DETACH_POPULATE, including the anonymous fault variant,
/// may change backing only within the aligned block containing the fault.
/// Supervisors can retain page views outside this block after success.
pub const OS_PRIVATE_WRITE_CLUSTER_PAGES: Word = 64;
const _: () = assert!(OS_PRIVATE_WRITE_CLUSTER_PAGES.is_power_of_two());
/// One aligned anonymous RW page under the supervisor's existing VM barrier.
/// Perform DETACH_POPULATE first; only an empty result proceeds to PROTECT RW.
/// This preserves COW population and its bounded mutation footprint, without
/// another supervisor IPC or a second guest fault. Success detail0 is exactly
/// 1, not the legacy "nonempty detach" boolean. Errors may have side effects:
/// retain ownership and never retry through another constructor on failure.
/// All-zero range arguments query support without mutation: (MAGIC, 0).
pub const OS_PRIVATE_WRITE_ANONYMOUS_POPULATE: Word = 4;
/// Includes protocol version 1; legacy Alpha rejects the pure support query.
pub const OS_PRIVATE_WRITE_ANONYMOUS_MAGIC: Word = 0x4146_0001;
/// Try one fresh anonymous RW page without stopping sealed VM users. Alpha
/// proves absence and initializes it within one non-reentrant event. Success
/// detail0=1 means initialized; 0 declines without any guest/backing mutation.
/// Existing/uncertain/lazy/shared/device/owned pages are never overwritten.
/// Every possible publication has final RW rights and initialized owned RAM;
/// post-publication errors retain it, including concurrent guest stores.
/// A failed/lost/malformed reply must NOT trigger a fallback constructor.
/// All-zero range arguments query support: (MAGIC, 0), without a guest target.
pub const OS_PRIVATE_WRITE_FRESH_ANONYMOUS: Word = 5;
pub const OS_PRIVATE_WRITE_FRESH_ANONYMOUS_MAGIC: Word = 0x4650_0001;
/// Anonymous RW write fault with stopped VM users. arg1 is the faulting
/// page and arg2 the inclusive end of a forward or reverse run. Both are
/// within the same invalidated cluster and admitted anonymous mapping.
/// Success reports either the entire fresh run or one ordinary fault repair.
/// Errors, including malformed success, never authorize replay.
pub const OS_PRIVATE_WRITE_ANONYMOUS_RUN: Word = 6;
pub const OS_PRIVATE_WRITE_ANONYMOUS_RUN_MAGIC: Word = 0x4152_0001;

/// First data fault in one aligned 2 MiB interval of an anonymous RW VMA.
/// The supervisor has quiesced VM peers and invalidated the entire interval.
/// arg1 is the faulting page, arg2 is READ (1) or WRITE (2). Only a valid
/// success with detail0=0 declines before mutation. All-zero args probe support.
pub const OS_PRIVATE_WRITE_LARGE_FAULT: Word = 7;
pub const OS_PRIVATE_WRITE_LARGE_FAULT_MAGIC: Word = 0x4c46_0001;

/// Sequential read in a fresh anonymous RW range. The supervisor has checked
/// and invalidated [arg1, end of its aligned 2 MiB interval) with VM users stopped.
/// arg1 is the faulting page and arg2 must be READ (1). As for LARGE_FAULT,
/// only an explicit successful zero reply allows a fallback before mutation.
pub const OS_PRIVATE_WRITE_ZERO_TAIL: Word = 8;
pub const OS_PRIVATE_WRITE_ZERO_TAIL_MAGIC: Word = 0x5a54_0001;

/// Descending read in a fresh anonymous RW range. With VM users stopped,
/// the supervisor checks and invalidates [start of the aligned 2 MiB
/// interval, arg1 + 4096). The faulting page is arg1 and arg2 must be READ.
/// Probe separately from ZERO_TAIL because the affected ranges differ.
pub const OS_PRIVATE_WRITE_ZERO_PREFIX: Word = 9;
pub const OS_PRIVATE_WRITE_ZERO_PREFIX_MAGIC: Word = 0x5a50_0001;

/// Fresh anonymous RW cluster with potentially running VM peers. arg1 is
/// the aligned base, arg2 is OS_PRIVATE_WRITE_POPULATE_WINDOW. The supervisor
/// checks and invalidates the whole interval. Alpha never detaches existing
/// backing here or reclaims a possibly published leaf. A valid zero reply
/// declines without publication, one confirms the whole cluster. All-zero
/// arguments probe support. Never replay a failed or malformed reply.
pub const OS_PRIVATE_WRITE_FRESH_CLUSTER: Word = 10;
pub const OS_PRIVATE_WRITE_FRESH_CLUSTER_MAGIC: Word = 0x4643_0001;

/// Fresh RW run of 3 to 64 pages in one window with potentially running peers.
/// Like ANONYMOUS_RUN, arg1 and arg2 name the first and last fault pages
/// in either direction. Unlike that operation, this never detaches or
/// retries a scalar publication. Probing and replies follow FRESH_CLUSTER.
pub const OS_PRIVATE_WRITE_FRESH_RUN: Word = 11;
pub const OS_PRIVATE_WRITE_FRESH_RUN_MAGIC: Word = 0x4652_0001;

// Shorter writes use the existing single-page or stopped-VM path.
// Live publication requires the range operation for the entire run.
pub fn fresh_fault_run(page: Word, last: Word) -> Option<(Word, Word)> {
    anonymous_fault_run(page, last).filter(|&(_, pages)| pages >= 3)
}

pub fn anonymous_fault_run(page: Word, last: Word) -> Option<(Word, Word)> {
    let base = page.min(last);
    let high = page.max(last);
    if base == 0 || base == high || (base | high) & 4095 != 0
        || base / OS_PRIVATE_WRITE_POPULATE_WINDOW != high / OS_PRIVATE_WRITE_POPULATE_WINDOW
    {
        return None;
    }
    Some((base, (high.checked_add(4096)? - base) / 4096))
}

/// A one-page POPULATE may also repair matching COW aliases inside this aligned
/// window, but must not change any page outside it. Supervisors must invalidate
/// the whole window, not just the faulting page, before issuing that request.
/// Widening this footprint requires a different operation contract.
pub const OS_PRIVATE_WRITE_POPULATE_WINDOW: Word = 64 * 4096;
// Legacy PRIVATE_WRITE modes 0..3 return a boolean: QUERY found shared private pages,
// or DETACH successfully repaired a nonempty set. No shared pages returns 0.
/// PROCESS_FORK arg3 opt-in (legacy name). Sealed tasks share eligible private
/// backing with read-only hardware leaves, including logically writable COW.
/// Their reaper must quiesce all source VM users and revoke writable views
/// before this fork, handle COW write faults, and DETACH before privileged
/// writes or granting hardware write access. Zero retains eager fork.
pub const OS_FORK_SHARE_READONLY: Word = 1;

/// THREAD_CREATE and FORK can copy the suspended PCB into an Alpha-created
/// node in the supervisor's own root. Without the flag the destination is
/// always a root slot. Older servers reject the nonzero option.
pub const OS_TASK_PCB_DIRECTORY: Word = 2;
pub const TASK_PCB_DIRECTORY_SLOT: Word = 232;
pub const TASK_PCB_DIRECTORY_RADIX: usize = 8;
pub const TASK_PCB_DIRECTORY_SIZE: Word = 1 << TASK_PCB_DIRECTORY_RADIX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TaskPcbSlot {
    Root(Word),
    Directory(Word),
}

impl From<Word> for TaskPcbSlot {
    fn from(slot: Word) -> Self {
        Self::Root(slot)
    }
}

impl TaskPcbSlot {
    pub fn request(self) -> (Word, Word) {
        match self {
            Self::Root(index) => (index, 0),
            Self::Directory(index) => (index, OS_TASK_PCB_DIRECTORY),
        }
    }

    /// Only decode destinations in the calling supervisor. The directory
    /// selector never accepts an arbitrary node capability from a client.
    pub fn decode(index: Word, options: Word, shared_vm: bool) -> Option<Self> {
        let allowed = OS_TASK_PCB_DIRECTORY | if shared_vm { 0 } else { OS_FORK_SHARE_READONLY };
        if options & !allowed != 0 {
            return None;
        }
        if options & OS_TASK_PCB_DIRECTORY != 0 {
            (index < TASK_PCB_DIRECTORY_SIZE).then_some(Self::Directory(index))
        } else {
            ((8..256).contains(&index) && !(20..=22).contains(&index)).then_some(Self::Root(index))
        }
    }

    /// Supervisor-relative descriptor. Never truncate an out-of-range
    /// directory index into another capability.
    pub fn descriptor(self) -> Option<Word> {
        let (index, options) = self.request();
        Self::decode(index, options, true)?;
        Some(match self {
            Self::Root(_) => (8 << 56) | (index << 48),
            Self::Directory(_) => {
                let depth = 8 + TASK_PCB_DIRECTORY_RADIX;
                (depth << 56) | (TASK_PCB_DIRECTORY_SLOT << 48) | (index << (56 - depth))
            }
        })
    }
}

pub const OS_MEMORY_COPY_VECTOR_MAX: usize = 16;

/// Native-Word wire record; addresses refer to target and caller respectively.
/// A failure stops at that record; preceding records have already completed.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProcessMemoryTransfer {
    pub target: Word,
    pub local: Word,
    pub bytes: Word,
}

/// MAP_ANONYMOUS arg3 may point to two caller Words: source VA and initialized
/// byte count. Copy that prefix once and zero only the rest, before publishing
/// each destination page. Zero arg3 retains ordinary anonymous zero fill.
pub const OS_MAP_INITIALIZER_WORDS: usize = 2;
/// High bit of MEMORY_READ/WRITE byte count: enforce guest read/write access.
/// Clear retains the supervisor's privileged image/debugging-copy semantics.
pub const OS_MEMORY_COPY_USER_ACCESS: Word = 1 << (Word::BITS - 1);
/// MAPPING_RELEASE arg3: ignore pages without allocated backing (virtual reservations).
pub const OS_MAPPING_RELEASE_ALLOW_HOLES: Word = 1;
/// MAPPING_PROTECT arg3: update backed pages only; the sealed-task supervisor
/// retains permissions for holes and populates them on demand.
pub const OS_MAPPING_PROTECT_BACKED_ONLY: Word = 8;

pub const OS_REQUEST_DEBUG_PING: Word = 0x10ff;

pub const DRIVER_PLATFORM_INFO_RSDP_ADDRESS: Word = 1;

pub const OS_RESPONSE_OK: Word = 0;

pub const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;

pub const OS_RESPONSE_PERMISSION_DENIED: Word = 2;

pub const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 3;

pub const OS_RESPONSE_ILLEGAL_OPERATION: Word = 4;

pub const OS_RESPONSE_FATAL: Word = 5;

/// DMA_PAGE_ALIGNED only. No physical memory, heap range or frame
/// slots were committed. A smaller request may succeed.
pub const OS_RESPONSE_DMA_UNAVAILABLE: Word = 6;

pub const OS_RESPONSE_PONG_MAGIC: Word = 0x504f_4e47;

pub const PROCESS_SLOT_NOTIFICATION: Word = 21;

pub const FRAMEBUFFER_INFORMATION_REGION: Word = 0;

pub const FRAMEBUFFER_INFORMATION_GEOMETRY: Word = 1;

pub const FRAMEBUFFER_INFORMATION_FORMAT: Word = 2;

pub const FRAMEBUFFER_INFORMATION_COLOR_AND_ID: Word = 3;

pub const NANAMI_INFO_MEMORY: Word = 1;

pub const NANAMI_INFO_PROCESS: Word = 2;

pub const NANAMI_INFO_SMP: Word = 3;
pub const NANAMI_INFO_ARCHITECTURE_NAME: Word = 4;
pub const NANAMI_INFO_PLATFORM_NAME: Word = 5;
pub const NANAMI_INFO_KERNEL_VERSION: Word = 6;
pub const NANAMI_INFO_OS_VERSION: Word = 7;
/// Remaining heap backed by unused frame slots for the caller, and free
/// physical memory, in bytes. Neither value reserves a contiguous run.
pub const NANAMI_INFO_DMA_CAPACITY: Word = 8;
/// Candidate invariant TSC frequency after a cross-core startup check.
/// Zero if unavailable. No epoch or timer rights, second word reserved.
pub const NANAMI_INFO_TSC_HZ: Word = 9;

#[cfg(test)]
#[test]
fn task_placement_preserves_cpu_zero_and_missing_legacy_details() {
    assert_eq!(TaskPlacement::decode(0), TaskPlacement::default());
    for cpu in [None, Some(0), Some(31), Some(63)] {
        for source_cpu in [None, Some(0), Some(63)] {
            let pair = TaskPlacement { cpu, source_cpu };
            assert_eq!(TaskPlacement::decode(pair.encode()), pair);
        }
    }
    assert_eq!(TaskPlacement::decode(0x41ff), TaskPlacement::default());
}

#[cfg(test)]
mod irq_tests {
    use super::*;
    #[test]
    fn irq_badges_are_distinct_from_service_timer_and_network_notifications() {
        let reserved = crate::service::SERVICE_WORK_NOTIFICATION
            | crate::service::BINDING_NOTIFICATION | crate::service::SERVICE_RESOURCE_NOTIFICATION
            | crate::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT
            | crate::net::NET_NOTIFICATION_RX | crate::net::NET_NOTIFICATION_TX
            | crate::input::INPUT_NOTIFICATION_IDENTIFIER
            | crate::input::INPUT_DRIVER_NOTIFICATION_IDENTIFIER;
        let mut combined = 0;
        for ordinal in 0..IRQ_NOTIFICATION_COUNT {
            let badge = irq_notification_badge(ordinal).unwrap();
            assert!(badge.is_power_of_two());
            assert_eq!(badge & (reserved | combined), 0);
            combined |= badge;
        }
        assert_eq!(combined, IRQ_NOTIFICATION_MASK);
        assert_eq!(irq_notification_badge(IRQ_NOTIFICATION_COUNT), None);
        assert_eq!(irq_notification_badge(Word::MAX), None);
    }

    #[test]
    fn irq_receiver_wire_format_preserves_both_kernel_results() {
        for (receive, target) in [(0, 0), (0x71, 6), (255, 128), (u32::MAX as Word, u32::MAX as Word)] {
            assert_eq!(decode_irq_receiver(encode_irq_receiver(receive, target).unwrap()), (receive, target));
        }
        assert_eq!(encode_irq_receiver(Word::MAX, 0), None);
        assert_eq!(encode_irq_receiver(0, Word::MAX), None);
    }
}

/// Lend one original device page to a native peer (RW, NX, no inheritance).
/// Arguments are peer PID, source page, zero for a new mapping or the
/// returned peer address to revoke it, and protocol version.
pub const OS_REQUEST_DEVICE_PAGE_LEASE: Word = 0x104b;
pub const OS_DEVICE_PAGE_LEASE_VERSION: Word = 1;
/// With a zero destination, confirm absence of the canonical page in
/// this peer after an interrupted grant. Never create or revoke a view.
pub const OS_DEVICE_PAGE_LEASE_ABSENT: Word = OS_DEVICE_PAGE_LEASE_VERSION | (1 << 16);

/// Exclusive whole-allocation DMA loans. The owner supplies a native peer,
/// its own VA, page-aligned byte count and zero or the peer VA to revoke.
/// Peer zero and VA zero only check that no other RAM reference remains.
pub const OS_REQUEST_DMA_LEASE: Word = 0x104c;
/// A render supervisor may install non-executable, separately counted
/// pages in its *own sealed* children. Uses the DMA lease word layout.
/// With peer and revoke both zero, validate exclusive ownership and
/// prepare individual page references without granting a mapping.
pub const OS_REQUEST_RENDER_LEASE: Word = 0x104d;
pub const OS_DEVICE_PAGE_LEASE_SUPERVISED: Word = OS_DEVICE_PAGE_LEASE_VERSION | (2 << 16);

/// A bounded run of ordinary device-page leases. The peer, first source,
/// and first peer address (zero to grant) follow DEVICE_PAGE_LEASE.
/// arg3 is the page count with an optional SUPERVISED bit. All-zero
/// arguments query (MAGIC, VERSION). Otherwise details are the first peer
/// VA and the completed page count, including on a partial failure.
/// Grants progress forwards and can stop at an allocator discontinuity.
/// Revokes progress backwards so a caller can drop an acknowledged suffix.
pub const OS_REQUEST_DEVICE_PAGE_LEASES: Word = 0x104e;
pub const OS_DEVICE_PAGE_LEASES_MAGIC: Word = 0x444c_5342;
pub const OS_DEVICE_PAGE_LEASES_VERSION: Word = 1;
pub const OS_DEVICE_PAGE_LEASES_MAX: usize = OS_MAPPING_SHARE_PAGES_MAX;
pub const OS_DEVICE_PAGE_LEASES_SUPERVISED: Word = 1 << 16;
