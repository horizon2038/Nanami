//! Process-backed procfs. All access is confined to the caller's execution context.
use super::*;
use crate::state::ManagedProcess;
use core::fmt::{self, Write};

const NODE_MASK: Word = 0xffff_ffff;
const ROOT_ENTRIES: Word = virtual_fs::PROC_ROOT_ENTRIES;

#[cfg(test)]
std::thread_local! {
    static STAT_NUMERIC_FORMATS: core::cell::Cell<usize> = const { core::cell::Cell::new(0) };
}
#[cfg(test)]
pub(super) fn take_stat_numeric_formats() -> usize {
    STAT_NUMERIC_FORMATS.replace(0)
}

fn write_cpu_set(text: &mut Text<'_>, mut mask: Word) -> fmt::Result {
    // A legacy placement may have no confirmed mask. procfs can be
    // formatting directly into SHM, so never issue an IPC to discover it.
    if mask == 0 {
        return Ok(());
    }
    writeln!(text, "Cpus_allowed:\t{:08x},{:08x}", mask >> 32, mask as u32)?;
    text.write_str("Cpus_allowed_list:\t")?;
    while mask != 0 {
        let start = mask.trailing_zeros();
        let end = start + (mask >> start).trailing_ones() - 1;
        write!(text, "{start}")?;
        if end != start {
            write!(text, "-{end}")?;
        }
        mask &= Word::MAX.checked_shl(end + 1).unwrap_or(0);
        if mask != 0 {
            text.write_str(",")?;
        }
    }
    text.write_str("\n")
}

fn write_stat_field(text: &mut Text<'_>, field: isize) -> fmt::Result {
    // Most Linux stat accounting fields are currently zero. Their complete
    // representation is fixed; keep general signed formatting for other values.
    if field == 0 {
        return text.write_str(" 0");
    }
    #[cfg(test)]
    STAT_NUMERIC_FORMATS.set(STAT_NUMERIC_FORMATS.get() + 1);
    write!(text, " {field}")
}

#[cfg(test)]
pub(super) fn stat_field_for_test(field: isize, out: &mut [u8]) -> Result<usize, i32> {
    let mut text = Text::new(out);
    write_stat_field(&mut text, field).map_err(|_| EIO)?;
    Ok(text.used)
}

pub(super) fn node(resource: Word) -> Option<VirtualNode> {
    VirtualNode::from_id(resource & NODE_MASK)
}

fn resource(node: VirtualNode, pid: Word) -> Word {
    (pid << 32) | node.id()
}

fn visible(runtime: &Runtime, caller: Word, target: Word) -> Option<&ManagedProcess> {
    let current = runtime.managed_process(caller)?;
    // The caller's resolved record already establishes this exact identity.
    // Unknown PIDs still fail above; other PIDs must pass the scope check.
    if caller == target {
        return Some(current);
    }
    let process = runtime.managed_process(target)?;
    (current.rootfs.leader == process.rootfs.leader).then_some(process)
}

fn decimal(bytes: &[u8]) -> Option<Word> {
    if bytes.is_empty() || bytes[0] == b'0' {
        return None;
    }
    bytes.iter().try_fold(0usize, |number, byte| {
        if !byte.is_ascii_digit() {
            return None;
        }
        number
            .checked_mul(10)?
            .checked_add((byte - b'0') as Word)
            .filter(|number| *number <= u32::MAX as Word)
    })
}

/// Only references to this task's own file table. Do not permit traversal
/// of a descriptor as a directory or grant access to another task's table.
pub(super) fn self_fd(path: &[u8]) -> Option<Word> {
    let digits = path.strip_prefix(b"/proc/self/fd/")
        .or_else(|| path.strip_prefix(b"/proc/thread-self/fd/"))?;
    descriptor(digits)
}

/// Return guest pathname components only after checking the procfs scope.
/// Managed images have a guest /bin name. OCI bundles retain the entire
/// executable pathname, independently of the mutable thread name.
pub(super) fn executable_link<'a>(
    runtime: &'a Runtime,
    caller: Word,
    path: &[u8],
) -> Option<(&'static [u8], &'a [u8])> {
    if !path.ends_with(b"/exe") {
        return None;
    }
    let resource = lookup(runtime, caller, path)?;
    if node(resource) != Some(VirtualNode::ProcSelfExe) {
        return None;
    }
    validate(runtime, caller, resource).ok()?;
    let process = runtime.managed_process(resource >> 32)?;
    let root = &process.rootfs;
    if root.root_len == 0 {
        Some((b"/bin/", &process.image_name[..process.image_name_len]))
    } else {
        Some((b"", &root.executable[..root.executable_len]))
    }
}

fn descriptor(digits: &[u8]) -> Option<Word> {
    if digits == b"0" { Some(0) } else { decimal(digits) }
}

pub(super) fn lookup(runtime: &Runtime, caller: Word, path: &[u8]) -> Option<Word> {
    if path == b"/" {
        let root = runtime.managed_process(caller)?.rootfs.proc_root;
        return (root != 0).then(|| resource(VirtualNode::ProcFdInfo, root));
    }
    // Directory handles never carry authority to inspect another task.
    if matches!(path, b"/proc/self/fd" | b"/proc/thread-self/fd") {
        runtime.managed_process(caller)?;
        return Some(VirtualNode::ProcFd.id());
    }
    let rest = path.strip_prefix(b"/proc/")?;
    let split = rest
        .iter()
        .position(|byte| *byte == b'/')
        .unwrap_or(rest.len());
    let subject = if &rest[..split] == b"self" {
        runtime.thread_group(caller)
    } else if &rest[..split] == b"thread-self" && rest[split..].starts_with(b"/fdinfo") {
        caller
    } else {
        decimal(&rest[..split])?
    };
    visible(runtime, caller, subject)?;
    let suffix = rest.get(split + 1..).unwrap_or_default();
    if suffix == b"task" {
        return Some(resource(VirtualNode::ProcTask, subject));
    }
    let (subject, suffix) = if let Some(task_path) = suffix.strip_prefix(b"task/") {
        let split = task_path
            .iter()
            .position(|byte| *byte == b'/')
            .unwrap_or(task_path.len());
        let tid = decimal(&task_path[..split])?;
        if visible(runtime, caller, tid)?.tgid != runtime.thread_group(subject) {
            return None;
        }
        (tid, task_path.get(split + 1..).unwrap_or_default())
    } else {
        (subject, suffix)
    };
    if subject == caller || subject == runtime.thread_group(caller) {
        if suffix == b"fdinfo" {
            return Some(resource(VirtualNode::ProcFdInfo, runtime.thread_group(caller)));
        }
        if let Some(digits) = suffix.strip_prefix(b"fdinfo/") {
            let fd = descriptor(digits)?;
            runtime.linux_file(caller, fd)?;
            return Some(resource(VirtualNode::ProcFdInfoEntry, fd + 1));
        }
    }
    let node = match suffix {
        b"" => VirtualNode::ProcProcess,
        b"stat" => VirtualNode::ProcStat,
        b"status" => VirtualNode::ProcStatus,
        b"cmdline" => VirtualNode::ProcCmdline,
        b"comm" => VirtualNode::ProcComm,
        b"statm" => VirtualNode::ProcStatm,
        b"uid_map" => VirtualNode::ProcUidMap,
        b"gid_map" => VirtualNode::ProcGidMap,
        b"setgroups" => VirtualNode::ProcSetgroups,
        b"ns" => VirtualNode::ProcNamespaces,
        b"ns/user" => VirtualNode::ProcUserNamespace,
        b"ns/pid" => VirtualNode::ProcPidNamespace,
        b"maps" => VirtualNode::ProcMaps,
        b"mountinfo" => VirtualNode::ProcMountInfo,
        b"mounts" => VirtualNode::ProcMounts,
        b"exe" => VirtualNode::ProcSelfExe,
        b"fd" if subject == caller || subject == runtime.thread_group(caller) => {
            return Some(VirtualNode::ProcFd.id());
        }
        b"net" => return Some(VirtualNode::ProcNet.id()),
        b"net/arp" => return Some(VirtualNode::ProcNetArp.id()),
        _ => return None,
    };
    Some(resource(node, subject))
}

pub(super) fn validate(runtime: &Runtime, caller: Word, value: Word) -> Result<(), i32> {
    let subject = value >> 32;
    if node(value) == Some(VirtualNode::ProcFdInfoEntry) {
        let fd = subject.checked_sub(1).ok_or(ENOENT)?;
        // The directory and entry never confer access to someone else's
        // file table. Resolve dup, close and reuse against the current task.
        return runtime.linux_file(caller, fd).map(|_| ()).ok_or(ENOENT);
    }
    // The root directory itself survives the owner, its entries do not.
    if node(value) == Some(VirtualNode::ProcFdInfo) && subject != 0
        && runtime.managed_process(caller).is_some_and(|p| p.rootfs.proc_root == subject)
    {
        return Ok(());
    }
    if subject != 0 {
        let process = visible(runtime, caller, subject).ok_or(ENOENT)?;
        // Check on open and again on access, including a descriptor passed
        // to another process. Alter grants no cross-task tracing override.
        if !process.dumpable && matches!(node(value), Some(VirtualNode::ProcMaps | VirtualNode::ProcSelfExe | VirtualNode::ProcUserNamespace | VirtualNode::ProcPidNamespace))
            && caller != subject && runtime.thread_group(caller) != process.tgid
        {
            return Err(EACCES);
        }
    }
    Ok(())
}

pub(super) fn directory_path(value: Word, out: &mut [u8]) -> Option<usize> {
    let mut text = Text::new(out);
    match node(value)? {
        VirtualNode::ProcProcess => write!(text, "/proc/{}", value >> 32).ok()?,
        VirtualNode::ProcFd => text.write_str("/proc/self/fd").ok()?,
        VirtualNode::ProcFdInfo => text.write_str("/proc/self/fdinfo").ok()?,
        VirtualNode::ProcTask => write!(text, "/proc/{}/task", value >> 32).ok()?,
        VirtualNode::ProcNamespaces => write!(text, "/proc/{}/ns", value >> 32).ok()?,
        _ => return None,
    }
    Some(text.used)
}

pub(super) struct Entry<'a> {
    pub name: &'a [u8],
    pub resource: Word,
    pub next: Word,
}

pub(super) fn directory_entry<'a>(
    runtime: &Runtime,
    caller: Word,
    value: Word,
    cookie: Word,
    name: &'a mut [u8],
) -> Result<Option<Entry<'a>>, i32> {
    validate(runtime, caller, value)?;
    let directory = node(value).ok_or(ENOTDIR)?;
    let subject = value >> 32;
    if directory == VirtualNode::ProcFdInfo && subject != 0
        && runtime.managed_process(caller).is_some_and(|p| p.rootfs.proc_root == subject)
    {
        // A retained proc root grants no access to the former owner's descriptors.
        return if runtime.managed_process(subject).is_some_and(|p| !p.exited) {
            Err(super::EOPNOTSUPP)
        } else {
            Ok(None)
        };
    }
    if directory == VirtualNode::ProcNamespaces {
        let (name, node) = match cookie {
            0 => (&b"user"[..], VirtualNode::ProcUserNamespace),
            1 => (&b"pid"[..], VirtualNode::ProcPidNamespace),
            _ => return Ok(None),
        };
        return Ok(Some(Entry { name, resource: resource(node, subject), next: cookie + 1 }));
    }
    if matches!(directory, VirtualNode::ProcFd | VirtualNode::ProcFdInfo) {
        // Resume at the next descriptor number, independent of holes and
        // closes. No table snapshot, file pin or capability is exported.
        let Some(fd) = (cookie..runtime.fd_table_len(caller)).find(|&fd| runtime.linux_file(caller, fd).is_some()) else {
            return Ok(None);
        };
        let mut text = Text::new(name);
        write!(text, "{fd}").map_err(|_| EIO)?;
        let used = text.used;
        return Ok(Some(Entry {
            name: &name[..used],
            resource: resource(if directory == VirtualNode::ProcFd {
                VirtualNode::ProcFdEntry
            } else {
                VirtualNode::ProcFdInfoEntry
            }, fd + 1),
            next: fd + 1,
        }));
    }
    if directory == VirtualNode::ProcProcess {
        let entries: &[(&[u8], VirtualNode)] = &[
            (b"stat", VirtualNode::ProcStat),
            (b"status", VirtualNode::ProcStatus),
            (b"cmdline", VirtualNode::ProcCmdline),
            (b"comm", VirtualNode::ProcComm),
            (b"statm", VirtualNode::ProcStatm),
            (b"task", VirtualNode::ProcTask),
            (b"exe", VirtualNode::ProcSelfExe),
            (b"net", VirtualNode::ProcNet),
            (b"maps", VirtualNode::ProcMaps),
            (b"mountinfo", VirtualNode::ProcMountInfo),
            (b"mounts", VirtualNode::ProcMounts),
            (b"uid_map", VirtualNode::ProcUidMap),
            (b"gid_map", VirtualNode::ProcGidMap),
            (b"setgroups", VirtualNode::ProcSetgroups),
            (b"ns", VirtualNode::ProcNamespaces),
        ];
        if cookie >= entries.len() && (subject == caller || subject == runtime.thread_group(caller)) {
            let (name, node) = match cookie - entries.len() {
                0 => (b"fd".as_slice(), VirtualNode::ProcFd),
                1 => (b"fdinfo".as_slice(), VirtualNode::ProcFdInfo),
                _ => return Ok(None),
            };
            return Ok(Some(Entry { name, resource: node.id(), next: cookie + 1 }));
        }
        return Ok(entries.get(cookie).map(|(name, node)| Entry {
            name,
            resource: if *node == VirtualNode::ProcNet {
                node.id()
            } else {
                resource(*node, subject)
            },
            next: cookie + 1,
        }));
    }
    if directory == VirtualNode::Proc && cookie < ROOT_ENTRIES {
        return Ok(
            virtual_fs::directory_entry(directory, cookie, false).map(|entry| Entry {
                name: entry.name,
                resource: entry.node.id(),
                next: cookie + 1,
            }),
        );
    }
    let first = if directory == VirtualNode::Proc {
        cookie.saturating_sub(ROOT_ENTRIES)
    } else {
        cookie
    };
    let current = runtime.managed_process(caller).ok_or(ESRCH)?;
    // Membership is stable for this enumeration request. Resolve the subject's
    // group only for a candidate that passes the cheaper PID/scope filters.
    let mut task_group = None;
    let next = runtime
        .managed
        .iter()
        .filter(|process| {
            process.pid != 0
                && process.pid >= first
                && process.rootfs.leader == current.rootfs.leader
                && if directory == VirtualNode::Proc {
                    process.pid == process.tgid
                } else {
                    process.tgid == *task_group.get_or_insert_with(|| runtime.thread_group(subject))
                }
        })
        .min_by_key(|process| process.pid);
    let Some(process) = next else {
        return Ok(None);
    };
    let mut text = Text::new(name);
    write!(text, "{}", process.pid).map_err(|_| EIO)?;
    let used = text.used;
    Ok(Some(Entry {
        name: &name[..used],
        resource: resource(VirtualNode::ProcProcess, process.pid),
        next: process.pid
            + 1
            + if directory == VirtualNode::Proc {
                ROOT_ENTRIES
            } else {
                0
            },
    }))
}

// proc stat uses zero st_size, unlike an ordinary file's current text length.
fn thread_count(runtime: &Runtime, process: &ManagedProcess) -> Word {
    runtime.managed.iter().filter(|other| {
        other.pid != 0 && !other.exited && other.tgid == process.tgid
            && other.rootfs.leader == process.rootfs.leader
    }).count().max(1)
}

/// Namespace serials are never reused. The nsfs inode fits the packed
/// stat ABI and can be retained by an open file after the task exits.
pub(super) fn namespace_inode(runtime: &Runtime, caller: Word, value: Word) -> Result<Word, i32> {
    const EOVERFLOW: i32 = 75;
    validate(runtime, caller, value)?;
    let target = runtime.managed_process(value >> 32).ok_or(ENOENT)?;
    let reader = runtime.managed_process(caller).ok_or(ESRCH)?;
    if reader.tgid != target.tgid && reader.rootfs.credentials != target.rootfs.credentials {
        return Err(EACCES);
    }
    // Disjoint odd (user) and even (pid) inode numbers in the packed ABI.
    let (serial, base) = match node(value) {
        Some(VirtualNode::ProcUserNamespace) => (target.rootfs.user_ids.serial, u32::MAX),
        Some(VirtualNode::ProcPidNamespace) => (target.rootfs.pid_namespace.init, u32::MAX - 1),
        _ => return Err(EINVAL),
    };
    (base as Word).checked_sub(serial.checked_mul(2).ok_or(EOVERFLOW)?)
        .filter(|&inode| inode != 0).ok_or(EOVERFLOW)
}

pub(super) fn read_only_stat(inode: Word) -> (Word, Word, Word, Word, Word) {
    (inode | (0o100444 << 32) | (1 << 48), 0, posix::POSIX_FILE_TYPE_REGULAR, 0, 0)
}

pub(super) fn namespace_link(inode: Word, target: &mut [u8]) -> Result<usize, i32> {
    let mut text = Text::new(target);
    let kind = if inode & 1 == 0 { "pid" } else { "user" };
    write!(text, "{kind}:[{inode}]").map_err(|_| EIO)?;
    Ok(text.used)
}

pub(super) fn stat(
    runtime: &Runtime,
    caller: Word,
    value: Word,
) -> Result<(Word, Word, Word, Word, Word), i32> {
    // Metadata lookup does not read mappings or follow the executable link.
    let subject = value >> 32;
    let retained = node(value) == Some(VirtualNode::ProcFdInfo)
        && runtime.managed_process(caller).is_some_and(|p| p.rootfs.proc_root == subject);
    let process = if node(value) == Some(VirtualNode::ProcFdInfoEntry) {
        validate(runtime, caller, value)?;
        None
    } else if subject == 0 || retained {
        None
    } else {
        Some(visible(runtime, caller, subject).ok_or(ENOENT)?)
    };
    let node = node(value).ok_or(ENOENT)?;
    let kind = if node.is_directory() {
        posix::POSIX_FILE_TYPE_DIRECTORY
    } else if node == VirtualNode::ProcSelfExe {
        posix::POSIX_FILE_TYPE_SYMLINK
    } else {
        posix::POSIX_FILE_TYPE_REGULAR
    };
    // Leave enough space for the per-process node IDs in the low 32 bits.
    const STRIDE: Word = 128;
    const _: () = assert!(VirtualNode::ProcPidNamespace.id() < STRIDE);
    let inode = (subject * STRIDE + node.id()) & NODE_MASK;
    if node.is_namespace() {
        return Ok((inode, 0, posix::POSIX_FILE_TYPE_SYMLINK, 0, 0));
    }
    if node == VirtualNode::ProcTask {
        // Linux exposes "." and ".." plus one subdirectory per thread.
        // Programs check this via both fstatat(/proc, "self/task") and fstat.
        let process = process.ok_or(ENOENT)?;
        let links = (thread_count(runtime, process) + 2).min(u16::MAX as Word);
        return Ok((inode | (0o40555 << 32) | (links << 48), 0, kind, 0, 0));
    }
    Ok((inode, 0, kind, 0, 0))
}

fn state(runtime: &Runtime, process: &ManagedProcess) -> &'static str {
    if process.exited {
        "Z (zombie)"
    } else if process.signal_stopped() {
        "T (stopped)"
    } else if process.signal_waiting
        || process.terminal_read_waiting
        || process.device_read_waiting
        || process.network_waiting
        || process.sleep_waiting
        || process.readiness_wait.is_some()
        || runtime
            .tasks
            .get(process.pid)
            .is_some_and(|task| task.wait().is_some())
    {
        "S (sleeping)"
    } else {
        "R (running)"
    }
}

fn comm_name(process: &ManagedProcess) -> &str {
    let bytes = &process.comm[..process.comm.iter().position(|byte| *byte == 0).unwrap_or(15)];
    core::str::from_utf8(bytes).unwrap_or("?")
}

pub(super) fn initial_id_map(node: VirtualNode) -> &'static [u8] {
    match node {
        VirtualNode::ProcUidMap | VirtualNode::ProcGidMap => b"         0          0 4294967295\n",
        VirtualNode::ProcSetgroups => b"allow\n",
        _ => &[],
    }
}

pub(super) fn try_read_current_shm(
    runtime: &mut Runtime, caller: Word, value: Word, offset: Word, len: Word,
) -> Option<Result<usize, i32>> {
    match node(value)? {
        VirtualNode::ProcStat | VirtualNode::ProcStatus | VirtualNode::ProcComm
        | VirtualNode::ProcStatm | VirtualNode::ProcMaps | VirtualNode::ProcUidMap
        | VirtualNode::ProcGidMap | VirtualNode::ProcSetgroups => {}
        // Resolve topology and allocate any cache before borrowing the SHM.
        VirtualNode::ProcSystemStat if runtime.online_cores != 0 => {}
        node if node.is_cpu_list() && runtime.online_cores != 0 => {}
        VirtualNode::ProcCpuInfo if runtime.online_cores != 0 && !runtime.proc_cpu_info.is_empty() => {}
        _ => return None,
    }
    // These readers inspect process records and format/copy into out;
    // they never use posix_scratch as scratch or issue guest-memory/clock IPC.
    // In particular cmdline must keep staging because it overwrites SHM.
    let limit = len.min(4096).min(runtime.posix_scratch_size);
    let out = unsafe { core::slice::from_raw_parts_mut(runtime.posix_scratch as *mut u8, limit) };
    // End this exclusive SHM borrow on return, before caller copyout/IPC.
    Some(read(runtime, caller, value, offset, out))
}

fn virtual_size(process: &ManagedProcess) -> Word {
    process.mappings.iter()
        .filter(|mapping| mapping.base != 0)
        .map(|mapping| mapping.size)
        .sum()
}

fn online_cores(runtime: &mut Runtime) -> Result<Word, i32> {
    if runtime.online_cores == 0 {
        // An initial placement query may have failed. Retry until the first
        // successful sample. Never reuse Alpha's changing active-core mask.
        runtime.online_cores = nanami_runtime::request_nanami_info_smp()
            .map_err(map_request_error)?.online_cores;
    }
    Ok(runtime.online_cores)
}

fn read_bytes(bytes: &[u8], offset: Word, out: &mut [u8]) -> usize {
    let suffix = &bytes[offset.min(bytes.len())..];
    let count = suffix.len().min(out.len());
    out[..count].copy_from_slice(&suffix[..count]);
    count
}

pub(super) fn cpu_info(
    runtime: &mut Runtime,
    bytes_per_cpu: usize,
    offset: Word,
    out: &mut [u8],
) -> Result<usize, i32> {
    let cores = online_cores(runtime)?;
    let cache = &mut runtime.proc_cpu_info;
    if cache.is_empty() {
        // The architecture prints the same boot CPU features on every read.
        // Avoid repeating CPUID and formatting the whole file for each byte.
        let size = cores.saturating_mul(bytes_per_cpu);
        if cache.try_reserve_exact(size).is_ok() {
            cache.resize(size, 0);
            let mut text = Text::new(cache);
            let used = match crate::arch::write_cpu_info(&mut text, cores) {
                Ok(()) => text.used,
                Err(_) => 0,
            };
            cache.truncate(used);
        }
        if cache.is_empty() {
            // Memory pressure or a longer architecture record must not
            // truncate the file. The original streaming path needs no heap.
            let mut window = Window { bytes: out, skip: offset, used: 0 };
            crate::arch::write_cpu_info(&mut window, cores).map_err(|_| EIO)?;
            return Ok(window.used);
        }
    }
    Ok(read_bytes(cache, offset, out))
}

pub(super) fn read(
    runtime: &mut Runtime,
    caller: Word,
    value: Word,
    offset: Word,
    out: &mut [u8],
) -> Result<usize, i32> {
    validate(runtime, caller, value)?;
    let node = node(value).ok_or(EBADF)?;
    let subject = value >> 32;
    if node == VirtualNode::ProcFdInfoEntry {
        let mut text = Window { bytes: out, skip: offset, used: 0 };
        super::fdinfo::write(runtime, caller, subject - 1, &mut text)?;
        return Ok(text.used);
    }
    if matches!(node, VirtualNode::ProcUidMap | VirtualNode::ProcGidMap | VirtualNode::ProcSetgroups) {
        let root = &visible(runtime, caller, subject).ok_or(ENOENT)?.rootfs;
        let ns = root.user_ids;
        if ns.serial == 0 {
            return Ok(read_bytes(initial_id_map(node), offset, out));
        }
        let mut text = Window { bytes: out, skip: offset, used: 0 };
        if node == VirtualNode::ProcSetgroups {
            writeln!(text, "{}", if ns.deny_groups { "deny" } else { "allow" }).map_err(|_| EIO)?;
        } else {
            // The second column is relative to the immediate parent for
            // self reads, or to the reader for cross-namespace reads.
            let reader = &runtime.managed_process(caller).ok_or(ENOENT)?.rootfs;
            let same = reader.user_ids.serial == ns.serial;
            let (inside, owner) = if node == VirtualNode::ProcUidMap {
                (ns.uid, if same { ns.parent_uid }
                    else { reader.user_ids.user(reader.credentials.uid, root.credentials.uid) })
            } else {
                (ns.gid, if same { ns.parent_gid }
                    else { reader.user_ids.group(reader.credentials.gid, root.credentials.gid) })
            };
            if inside != u32::MAX {
                writeln!(text, "{inside:10} {owner:10}          1").map_err(|_| EIO)?;
            }
        }
        return Ok(text.used);
    }
    if node == VirtualNode::ProcCpuInfo {
        // At most 32 KiB with Alpha's 64-CPU limit.
        return cpu_info(runtime, 512, offset, out);
    }
    if node.is_clocksource_file() {
        // Linux guests share one monotonic reader. No other clock is
        // selectable while applications can read an existing vDSO.
        let mut text = Window { bytes: out, skip: offset, used: 0 };
        writeln!(text, "{}", runtime.clock_reader.clocksource()).map_err(|_| EIO)?;
        return Ok(text.used);
    }
    if node.is_cpu_list() {
        // Alpha assigns consecutive IDs at boot and has no CPU hotplug.
        // These are machine-wide sets even for a caller pinned to one CPU.
        let cores = online_cores(runtime)?;
        let mut text = Window { bytes: out, skip: offset, used: 0 };
        match (node, cores) {
            (VirtualNode::SysCpuOffline, _) => text.write_str("\n"),
            (_, 1) => text.write_str("0\n"),
            _ => writeln!(text, "0-{}", cores - 1),
        }.map_err(|_| EIO)?;
        return Ok(text.used);
    }
    // The current single-user guest shares native watches and poll slots
    // with other clients. Report the ceilings even as free counts change.
    let limit = match node {
        VirtualNode::ProcCapLastCap => Some(nanami_uapi::alter::LINUX_CAP_LAST_CAP),
        VirtualNode::ProcInotifyWatches => Some(nanami_client::vfs::watch::WATCH_LIMIT),
        VirtualNode::ProcInotifyInstances => Some(crate::state::poll_objects::OBJECT_LIMIT),
        VirtualNode::ProcInotifyEvents => Some(super::inotify::PENDING_LIMIT),
        _ => None,
    };
    if let Some(limit) = limit {
        let mut text = Window { bytes: out, skip: offset, used: 0 };
        writeln!(text, "{limit}").map_err(|_| EIO)?;
        return Ok(text.used);
    }
    if node == VirtualNode::ProcMaps {
        let process = visible(runtime, caller, subject).ok_or(ENOENT)?;
        return maps(runtime, process, offset, out);
    }
    if node == VirtualNode::ProcCmdline {
        return cmdline(runtime, subject, offset, out);
    }
    if node == VirtualNode::ProcComm {
        let process = visible(runtime, caller, subject).ok_or(ENOENT)?;
        let bytes = comm_name(process).as_bytes();
        // comm is at most 15 bytes plus newline. Copy just the requested
        // window, without formatting or collecting unrelated process stats.
        let offset = offset.min(bytes.len() + 1);
        let count = (bytes.len() + 1 - offset).min(out.len());
        let name_bytes = bytes.len().saturating_sub(offset).min(count);
        if name_bytes != 0 {
            out[..name_bytes].copy_from_slice(&bytes[offset..offset + name_bytes]);
        }
        if name_bytes < count { out[name_bytes] = b'\n'; }
        return Ok(count);
    }
    if node == VirtualNode::ProcStatm {
        // A memory sample needs no parent, job or thread-group lookup.
        let process = visible(runtime, caller, subject).ok_or(ENOENT)?;
        let mut text = Window { bytes: out, skip: offset, used: 0 };
        writeln!(text, "{} 0 0 0 0 0 0", virtual_size(process) / LINUX_PAGE_SIZE)
            .map_err(|_| EIO)?;
        return Ok(text.used);
    }
    let mut buffer = [0u8; 2048];
    let mut text = Text::new(&mut buffer);
    if node == VirtualNode::ProcSystemStat {
        let cores = online_cores(runtime)?;
        // Native CPU-time counters are unavailable. Keep them zero, as for
        // per-process stat; elapsed wall time must not become CPU/idle time.
        writeln!(text, "cpu  0 0 0 0 0 0 0 0 0 0").map_err(|_| EIO)?;
        for cpu in 0..cores {
            writeln!(text, "cpu{cpu} 0 0 0 0 0 0 0 0 0 0").map_err(|_| EIO)?;
        }
        let leader = runtime.managed_process(caller).ok_or(ESRCH)?.rootfs.leader;
        let mut running = 0;
        for process in runtime.managed.iter().filter(|process| {
            process.pid != 0 && !process.exited && process.rootfs.leader == leader
        }) {
            if state(runtime, process).starts_with('R') {
                running += 1;
            }
        }
        writeln!(text, "procs_running {running}").map_err(|_| EIO)?;
    } else if node == VirtualNode::ProcUptime {
        super::clocks::refresh_clock(runtime)?;
        let hz = runtime.monotonic_tick_hz.max(1);
        write!(
            text,
            "{}.{:02} 0.00\n",
            runtime.monotonic_ticks / hz,
            ((runtime.monotonic_ticks % hz) as u128 * 100 / hz as u128) as Word
        )
        .map_err(|_| EIO)?;
    } else {
        let process = visible(runtime, caller, subject).ok_or(ENOENT)?;
        let name = comm_name(process);
        let state = state(runtime, process);
        let parent = visible(runtime, caller, process.parent_pid).map_or(0, |parent| parent.tgid);
        let threads = thread_count(runtime, process);
        let virtual_bytes = virtual_size(process);
        match node {
            VirtualNode::ProcStat => {
                let terminal = process.job.controlling_terminal;
                const LINUX_VT_MAJOR: Word = 4;
                const LINUX_PTY_MAJOR: Word = 136;
                let tty = if terminal == 0 {
                    0
                } else if terminal & crate::state::pty::TERMINAL_TAG != 0 {
                    runtime
                        .ptys
                        .get(terminal & !crate::state::pty::TERMINAL_TAG)
                        .map_or(0, |pty| (LINUX_PTY_MAJOR << 8) | pty.number as Word)
                } else {
                    (LINUX_VT_MAJOR << 8) | 1
                };
                let foreground = runtime
                    .terminal_controls
                    .iter()
                    .find(|control| terminal != 0 && control.id == terminal)
                    .map_or(-1, |control| control.foreground as isize);
                // Numeric fields 4..52, indexed relative to field 4 (ppid).
                // CPU/fault/RSS accounting is unavailable: never substitute
                // elapsed wall time or VMA size for CPU time or resident pages.
                let mut fields = [0isize; 49];
                fields[0] = parent as isize;
                fields[1] = process.job.group as isize;
                fields[2] = process.job.session as isize;
                fields[3] = tty as isize;
                fields[4] = foreground;
                fields[18 - 4] = 20 + process.job.nice as isize;
                fields[19 - 4] = process.job.nice as isize;
                fields[20 - 4] = threads as isize;
                fields[22 - 4] = process.started_at as isize;
                fields[23 - 4] = virtual_bytes as isize;
                fields[38 - 4] = LINUX_SIGCHLD as isize;
                fields[39 - 4] = runtime.guest_cpu(process.pid).unwrap_or(0) as isize;
                fields[52 - 4] = process.exit_status as isize;
                write!(
                    text,
                    "{} ({name}) {}",
                    process.pid,
                    state.as_bytes()[0] as char
                )
                .map_err(|_| EIO)?;
                for field in fields {
                    write_stat_field(&mut text, field).map_err(|_| EIO)?;
                }
                writeln!(text)
            }
            VirtualNode::ProcStatus => {
                // The rooted task owns the four fixed IDs for each class.
                // Linux namespace rights are independent of the backing IDs.
                // A task/ directory can name a peer with its own filters.
                let ids = process.rootfs.credentials;
                let real = process.rootfs.real_credentials;
                let saved = process.rootfs.saved_credentials;
                let reader = &runtime.managed_process(caller).ok_or(ENOENT)?.rootfs;
                let filters = runtime.syscall_filters.count(process.pid);
                write!(
                    text,
                    concat!(
                        "Name:\t{}\nState:\t{}\nTgid:\t{}\nPid:\t{}\nPPid:\t{}\n",
                        "TracerPid:\t0\nUid:\t{ruid}\t{uid}\t{suid}\t{uid}\n",
                        "Gid:\t{rgid}\t{gid}\t{sgid}\t{gid}\n",
                        "FDSize:\t{}\nGroups:\t",
                    ),
                    name, state, process.tgid, process.pid, parent,
                    runtime.fd_table_len(process.pid),
                    ruid = reader.user_ids.user(reader.credentials.uid, real.uid),
                    rgid = reader.user_ids.group(reader.credentials.gid, real.gid),
                    suid = reader.user_ids.user(reader.credentials.uid, saved.uid),
                    sgid = reader.user_ids.group(reader.credentials.gid, saved.gid),
                    uid = reader.user_ids.user(reader.credentials.uid, ids.uid),
                    gid = reader.user_ids.group(reader.credentials.gid, ids.gid),
                ).map_err(|_| EIO)?;
                for &group in &process.rootfs.groups[..process.rootfs.group_count as usize] {
                    write!(text, "{} ", reader.user_ids.group(reader.credentials.gid, group)).map_err(|_| EIO)?;
                }
                write!(
                    text,
                    concat!(
                        "\nThreads:\t{}\nVmSize:\t{} kB\n",
                        "CapInh:\t0000000000000000\nCapPrm:\t{permitted:016x}\n",
                        "CapEff:\t{effective:016x}\nCapBnd:\t0000000000000000\n",
                        "CapAmb:\t0000000000000000\nNoNewPrivs:\t{}\n",
                        "Seccomp:\t{}\nSeccomp_filters:\t{}\n"
                    ),
                    threads,
                    virtual_bytes / 1024,
                    u8::from(process.no_new_privs),
                    if filters == 0 { 0 } else { 2 },
                    filters,
                    permitted = process.rootfs.ns_caps.permitted,
                    effective = process.rootfs.ns_caps.effective,
                ).map_err(|_| EIO)?;
                // This proc mount uses the outer namespace. Only a new
                // namespace's own reaper has a distinct inner number.
                let ns = process.rootfs.pid_namespace;
                for (name, id) in [("NStgid", process.tgid), ("NSpid", process.pid)] {
                    write!(text, "{name}:").map_err(|_| EIO)?;
                    for _ in 0..ns.depth {
                        write!(text, "\t{id}").map_err(|_| EIO)?;
                    }
                    writeln!(text, "\t{}", ns.local(id)).map_err(|_| EIO)?;
                }
                write_cpu_set(&mut text, process.cpu_mask)
            }
            _ => return Err(EINVAL),
        }
        .map_err(|_| EIO)?;
    }
    Ok(read_bytes(&text.bytes[..text.used], offset, out))
}

// Format only the part of a row that can reach this read. The offset has
// a minimum width of eight hex digits but large objects can require more.
fn maps_row(text: &mut Window<'_>, cursor: Word, end: Word, prot: Word,
    sharing: char, file_offset: Word) -> Result<(), i32> {
    const WIDTH: usize = b"0000000000000000-0000000000000000 ---- 00000000 00:00 0\n".len();
    if text.skip >= WIDTH && file_offset <= u32::MAX as Word {
        text.skip -= WIDTH;
        return Ok(());
    }
    writeln!(text, "{cursor:016x}-{end:016x} {}{}{}{sharing} {file_offset:08x} 00:00 0",
        if prot & 1 != 0 { 'r' } else { '-' },
        if prot & 2 != 0 { 'w' } else { '-' },
        if prot & 4 != 0 { 'x' } else { '-' },
    ).map_err(|_| EIO)
}

// Rebuild the order from the live tables once per read. Overlap within
// either table needs the permission intersection and object precedence of
// the boundary walk. Decline before touching the output in that case.
fn ordered_maps(runtime: &Runtime, process: &ManagedProcess, text: &mut Window<'_>) -> Option<()> {
    let mut ranges = alloc::vec::Vec::new();
    ranges.try_reserve_exact(process.mappings.len()).ok()?;
    for m in process.mappings.iter().filter(|m| m.base != 0 && m.size != 0) {
        let end = m.base.checked_add(m.size)?;
        if end == Word::MAX { return None; }
        ranges.push((m.base, end, m.prot));
    }
    ranges.sort_unstable_by_key(|r| r.0);
    if ranges.windows(2).any(|p| p[0].1 > p[1].0) { return None; }

    let mut objects = alloc::vec::Vec::new();
    for (_, m) in super::memfd::mappings(runtime, process.pid) {
        let end = m.base.checked_add(m.bytes)?;
        m.offset.checked_add(m.bytes.checked_sub(1)?)?;
        objects.try_reserve(1).ok()?;
        objects.push((m.base, end, m.offset, m.shared));
    }
    objects.sort_unstable_by_key(|r| r.0);
    if objects.windows(2).any(|p| p[0].1 > p[1].0) { return None; }

    let mut next = 0;
    for (mut cursor, limit, prot) in ranges {
        while cursor < limit {
            while next < objects.len() && objects[next].1 <= cursor { next += 1; }
            let mut end = limit;
            let mut sharing = 'p';
            let mut offset = 0;
            if let Some(&(base, last, initial, shared)) = objects.get(next) {
                if base > cursor {
                    end = limit.min(base);
                } else {
                    end = limit.min(last);
                    offset = initial + (cursor - base);
                    if shared { sharing = 's'; }
                }
            }
            maps_row(text, cursor, end, prot, sharing, offset).ok()?;
            if text.used == text.bytes.len() { return Some(()); }
            cursor = end;
        }
    }
    Some(())
}

// Describe logical VMAs, including nonresident reservations, not just pages
// currently backed by Alpha. glibc uses this file to discover the initial
// thread's stack bounds. Private file mappings are copied into anonymous native
// backing; no source pathname/offset is retained in the VMA table.
fn maps(runtime: &Runtime, process: &ManagedProcess, offset: Word, out: &mut [u8]) -> Result<usize, i32> {
    if process.exited || out.is_empty() {
        return Ok(0);
    }
    let mut text = Window { bytes: out, skip: offset, used: 0 };
    if ordered_maps(runtime, process, &mut text).is_some() {
        return Ok(text.used);
    }
    maps_unordered(runtime, process, offset, text.bytes)
}

fn maps_unordered(runtime: &Runtime, process: &ManagedProcess, offset: Word, out: &mut [u8]) -> Result<usize, i32> {
    let mut text = Window { bytes: out, skip: offset, used: 0 };
    let mut cursor = 0;
    loop {
        let mut end = Word::MAX;
        let mut covered = false;
        let mut prot = 7;
        let mut sharing = 'p';
        let mut file_offset = 0;
        // The table is not address ordered. Walk its boundaries without a
        // whole-file allocation or a fixed row/byte ceiling. For overlapping
        // legacy entries, use the same permission intersection as guest copies.
        for mapping in process.mappings.iter().filter(|mapping| mapping.base != 0 && mapping.size != 0) {
            let limit = mapping.base.checked_add(mapping.size).ok_or(EIO)?;
            if mapping.base > cursor {
                end = end.min(mapping.base);
            } else if limit > cursor {
                end = end.min(limit);
                covered = true;
                prot &= mapping.prot;
            }
        }
        // Shared memory can be coalesced with adjacent private VMAs in the
        // permission table. Its object records supply the missing boundaries,
        // sharing flag and offset, including aliases in the same CLONE_VM group.
        for (_, mapping) in super::memfd::mappings(runtime, process.pid) {
            let limit = mapping.base.checked_add(mapping.bytes).ok_or(EIO)?;
            if mapping.base > cursor {
                end = end.min(mapping.base);
            } else if limit > cursor {
                end = end.min(limit);
                if mapping.shared {
                    sharing = 's';
                }
                file_offset = mapping.offset.checked_add(cursor - mapping.base).ok_or(EIO)?;
            }
        }
        if end == Word::MAX {
            break;
        }
        if covered {
            maps_row(&mut text, cursor, end, prot, sharing, file_offset)?;
            if text.used == text.bytes.len() {
                break;
            }
        }
        cursor = end;
    }
    Ok(text.used)
}

// A proc file read may start/end inside a row and may extend beyond the SHM
// window. Count skipped bytes without ever adding the caller's offset to them.
struct Window<'a> {
    bytes: &'a mut [u8],
    skip: usize,
    used: usize,
}
impl Write for Window<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let skip = self.skip.min(text.len());
        self.skip -= skip;
        let count = (text.len() - skip).min(self.bytes.len() - self.used);
        self.bytes[self.used..self.used + count].copy_from_slice(&text.as_bytes()[skip..skip + count]);
        self.used += count;
        Ok(())
    }
}

fn cmdline(
    runtime: &mut Runtime,
    subject: Word,
    offset: Word,
    out: &mut [u8],
) -> Result<usize, i32> {
    let process = runtime.managed_process(subject).ok_or(ENOENT)?;
    let [start, end] = process.argument_bounds;
    if process.exited || start == end || out.is_empty() { return Ok(0); }
    if start == 0 || start > end || end > LINUX_STACK_TOP { return Err(EIO); }
    // Linux arguments and environment are packed up to the top of the
    // initial stack. Never follow argv pointers a library may have changed.
    if offset >= LINUX_STACK_TOP - start { return Ok(0); }
    let mut last = [0u8];
    copyin_bytes(runtime, subject, end - 1, &mut last).map_err(|_| EIO)?;
    if last[0] == 0 {
        let count = out.len().min((end - start).saturating_sub(offset));
        if count != 0 {
            copyin_bytes(runtime, subject, start + offset, &mut out[..count]).map_err(|_| EIO)?;
        }
        return Ok(count);
    }

    // setproctitle can overwrite the final NUL and extend a single title
    // into the environment. Scan at most one page, including its first NUL.
    // Check the skipped prefix too, so a later read cannot pass that NUL.
    let limit = LINUX_PAGE_SIZE.min(LINUX_STACK_TOP - start);
    if offset >= limit { return Ok(0); }
    let stop = offset + out.len().min(limit - offset);
    let mut sample = [0u8; 128];
    let mut pos = 0;
    while pos < stop {
        let count = (stop - pos).min(sample.len());
        copyin_bytes(runtime, subject, start + pos, &mut sample[..count]).map_err(|_| EIO)?;
        let nul = sample[..count].iter().position(|&byte| byte == 0);
        let bytes = nul.map_or(count, |n| n + 1);
        let skip = offset.saturating_sub(pos).min(bytes);
        let used = pos.saturating_sub(offset);
        out[used..used + bytes - skip].copy_from_slice(&sample[skip..bytes]);
        pos += bytes;
        if nul.is_some() { break; }
    }
    Ok(pos.saturating_sub(offset))
}

struct Text<'a> {
    bytes: &'a mut [u8],
    used: usize,
}
impl<'a> Text<'a> {
    fn new(bytes: &'a mut [u8]) -> Self {
        Self { bytes, used: 0 }
    }
}
impl Write for Text<'_> {
    fn write_str(&mut self, text: &str) -> fmt::Result {
        let end = self
            .used
            .checked_add(text.len())
            .filter(|end| *end <= self.bytes.len())
            .ok_or(fmt::Error)?;
        self.bytes[self.used..end].copy_from_slice(text.as_bytes());
        self.used = end;
        Ok(())
    }
}
