//! Cold private-backing mutations. Never stop/replay an already handled wait.
use super::{map_request_error, Runtime, Word, EIO};
#[path = "vm_peers.rs"]
mod peers;
use nanami_runtime::{OS_PRIVATE_WRITE_DETACH, OS_PRIVATE_WRITE_QUERY, OS_PRIVATE_WRITE_DETACH_DEFERRED, OS_PRIVATE_WRITE_DETACH_POPULATE};

// Discover once per native supervisor runtime, not once per guest task. A pure
// query rejection/lost/malformed reply safely retains the legacy operations.
fn fused_anonymous_fault_supported(runtime: &Runtime) -> bool {
    if option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") == Some("0") {
        return false;
    }
    match runtime.anonymous_fault_support.get() {
        1 => false,
        2 => true,
        _ => {
            let supported = nanami_runtime::request_process_anonymous_fault_supported() == Ok(true);
            runtime.anonymous_fault_support.set(if supported { 2 } else { 1 });
            supported
        }
    }
}

const CLUSTER: Word = nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES * 4096;
const _: () = assert!(nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES == u64::BITS as Word);

// Bound the proposal before the nearest previous store. Stale bits can
// shorten a hint but cannot suppress the fault or authorize a mapping.
// A miss on a previously repaired page suggests VA reuse. Forget the row.
fn recent_writes(runtime: &Runtime, group: Word, base: Word, page: Word) -> u64 {
    let history = &runtime.anonymous_write_history;
    let (owner, cluster, bits) = history[base / CLUSTER % history.len()].get();
    if (group, base) == (owner, cluster) && bits & (1 << ((page - base) / 4096)) == 0 {
        bits
    } else {
        0
    }
}

fn remember_run(runtime: &Runtime, group: Word, base: Word, page: Word, last: Word) {
    let start = (page.min(last) - base) / 4096;
    let end = (page.max(last) - base) / 4096;
    let written = (u64::MAX << start) & (u64::MAX >> (63 - end));
    let bits = recent_writes(runtime, group, base, page) | written;
    let history = &runtime.anonymous_write_history;
    history[base / CLUSTER % history.len()].set((group, base, bits));
}

/// A neighboring miss predicts a direction, never permission or backing.
/// Restrict speculation to one ordinary RW VMA in the invalidated cluster.
/// Alpha checks the complete interval again for existing ownership.
fn anonymous_run_tip(
    runtime: &Runtime, pid: Word, page: Word, base: Word, checked: bool,
) -> Option<Word> {
    const PAGE: Word = 4096;
    let group = runtime.vm_group(pid);
    let tip = runtime.anonymous_writes.get(pid, group)?;
    let previous = tip.page;
    // A scalar acknowledgement means this window did not admit the run.
    // Do not ask Alpha to prove absence again at every neighboring fault.
    // This suppresses speculation only. The scalar request still repairs CoW.
    if tip.declined_for(page) || page.abs_diff(previous) != PAGE {
        return None;
    }
    let mapping = runtime.mapping_at(pid, page)?;
    let limit = mapping.base.checked_add(mapping.size)?;
    if !mapping.anonymous || mapping.prot != 3 || previous < mapping.base || previous >= limit {
        return None;
    }
    // Start with eight pages for smaller reservations. A sequential writer
    // that reaches the end of that run (e.g. a video plane just under 2 MiB)
    // can use the rest of this cluster. Count only consecutive pages behind
    // the fault and stop before any repaired page in front of it.
    const SHORT_RUN: u32 = 8;
    let pages = if !checked || mapping.size >= 1 << 20 {
        let bits = recent_writes(runtime, group, base, page);
        let index = (page - base) / PAGE;
        let upper = bits >> index;
        let lower = bits << (63 - index);
        let (gap, behind) = if previous < page {
            (upper.trailing_zeros(), (lower << 1).leading_ones())
        } else {
            (lower.leading_zeros(), (upper >> 1).trailing_ones())
        };
        // Newly enabled subranges often touch just the first two pages.
        // Wait for a third consecutive miss before speculating on unshared RAM.
        if !checked && behind < 2 { return None; }
        if mapping.size >= 1 << 21 || (mapping.size >= 1 << 20 && behind >= SHORT_RUN) {
            gap
        } else {
            gap.min(SHORT_RUN)
        }
    } else { SHORT_RUN };
    let ahead = pages.saturating_sub(1) as Word * PAGE;
    let last = if previous < page {
        page.saturating_add(ahead).min(base.checked_add(CLUSTER)?.min(limit).checked_sub(PAGE)?)
    } else {
        page.saturating_sub(ahead).max(base).max(mapping.base)
    };
    let start = page.min(last);
    let end = page.max(last).checked_add(PAGE)?;
    if start == 0 || last == page || (start | end) & (PAGE - 1) != 0
        || end > limit || start < mapping.base
        || runtime.managed_process(pid)?.mappings.any_checked_overlap(start, end,
            |m| !m.anonymous || m.prot != 3)
    {
        return None;
    }
    let supported = runtime.anonymous_run_support.get().unwrap_or_else(|| {
        let yes = nanami_runtime::request_process_anonymous_run_supported() == Ok(true);
        runtime.anonymous_run_support.set(Some(yes));
        yes
    });
    supported.then_some(last)
}

pub(super) fn needs_checked_write_preparation(runtime: &Runtime, pid: Word) -> bool {
    runtime.managed_process(pid).is_some_and(|process| process.vm_writable_private_shared)
}

/// A delivered fault keeps this target stopped until the current handler
/// replies. No other VM user may run while a cold lease is proved and used.
/// Alpha still checks each page's current RW rights, COW state and Frame;
/// this permits no backing mutation or permission upgrade. A failed view must
/// store nothing and return to the ordinary preparation/barrier path.
pub(super) fn can_try_cold_write_view(runtime: &Runtime, pid: Word) -> bool {
    if option_env!("NANAMI_COLD_WRITE_VIEWS") == Some("0") || pid == 0
        || runtime.current_fault_pid != pid { return false; }
    let Some(process) = runtime.managed_process(pid).filter(|process|
        !process.exited && process.vm_group != 0) else { return false; };
    !has_active_peer(runtime, pid, process.vm_group)
}

pub(super) fn has_active_peer(runtime: &Runtime, pid: Word, group: Word) -> bool {
    runtime.vm_member_indices(pid).any(|index| active_vm_user(runtime, index, group))
}

pub(super) fn invalidate_write_origin(runtime: &Runtime, pid: Word) {
    runtime.readonly_mapping.set(runtime.vm_group(pid), crate::state::ReadonlyMapping::EMPTY);
}

/// Only for permission-checked guest writes. An ordinary writable guest VA
/// cannot be a mutable alias of the retained private readonly file snapshot.
pub(super) fn invalidate_checked_write_origin(
    runtime: &Runtime, pid: Word, address: Word, bytes: Word,
) {
    let origin = runtime.readonly_mapping.get(runtime.vm_group(pid));
    if origin.generation == 0 || bytes == 0 { return; }
    if runtime.managed_process(pid).is_some_and(|process| {
        let generation = process.mappings.generation();
        let keep = !process.exited && origin.checked_write_preserves(process.vm_group, generation, address, bytes);
        #[cfg(target_os = "none")]
        if option_env!("NANAMI_READONLY_PROTECT_DIAG") == Some("1")
            && keep && !origin.disjoint_write(generation,address,bytes)
        {
            use core::sync::atomic::{AtomicUsize,Ordering};
            static REPORTS: AtomicUsize = AtomicUsize::new(0);
            if REPORTS.fetch_add(1,Ordering::Relaxed) < 8 {
                nanami_runtime::println!("[linux.mmap] preserved-foreign-write writer={} writer-generation={} origin-generation={} bytes={}",pid,generation,origin.generation,bytes);
            }
        }
        keep
    }) { return; }
    invalidate_write_origin(runtime, pid);
}

pub(super) fn mark_shared(runtime: &mut Runtime, pid: Word) {
    let group = runtime.vm_group(pid);
    for index in runtime.vm_member_indices(pid) {
        let process = &mut runtime.managed[index];
        if process.pid != 0 && process.vm_group == group {
            process.vm_private_shared = true;
            process.vm_writable_private_shared = true;
        }
    }
}

/// Snapshot admission only aliases R/RX pages. Writable protection upgrades
/// still detach them before publishing WRITE. Never clear a prior fork marker.
pub(super) fn mark_readonly_shared(runtime: &mut Runtime, pid: Word) {
    let group = runtime.vm_group(pid);
    for index in runtime.vm_member_indices(pid) {
        let process = &mut runtime.managed[index];
        if process.pid != 0 && process.vm_group == group {
            process.vm_private_shared = true;
        }
    }
}

// Alpha must be able to initialize the entire run before publishing
// any of it to a live VM. A shorter run has a separate version probe.
// Never extend a hint past the checked RW interval or retry a lost reply.
fn try_fresh_run(
    runtime: &Runtime, pid: Word, page: Word, last: Word,
) -> Result<bool, i32> {
    let Some((start, pages)) = nanami_uapi::os::fresh_fault_run(page, last) else { return Ok(false); };
    let bytes = pages * 4096;
    if !has_active_peer(runtime, pid, runtime.vm_group(pid))
        || !runtime.memory_access_allowed(pid, start, bytes, 3)
    {
        return Ok(false);
    }
    let supported = if bytes == CLUSTER {
        runtime.fresh_cluster_support.get().unwrap_or_else(|| {
            let yes = nanami_runtime::request_process_fresh_cluster_supported() == Ok(true);
            runtime.fresh_cluster_support.set(Some(yes));
            yes
        })
    } else {
        runtime.fresh_run_support.get().unwrap_or_else(|| {
            let yes = nanami_runtime::request_process_fresh_run_supported() == Ok(true);
            runtime.fresh_run_support.set(Some(yes));
            yes
        })
    };
    if !supported { return Ok(false); }
    super::guest_views::invalidate_range(runtime, pid, start, bytes);
    runtime.managed_process(pid).ok_or(super::EFAULT)?.mappings.invalidate_views();
    if bytes == CLUSTER {
        nanami_runtime::request_process_try_fresh_cluster(pid, start).map_err(map_request_error)
    } else {
        nanami_runtime::request_process_try_fresh_run(pid, page, last).map_err(map_request_error)
    }
}

/// Repair an ordinary present or missing write fault on logically writable
/// private memory. Alpha is authoritative about sharing; unrelated faults must
/// keep their signal behavior. DETACH restores Alpha's tracked logical rights
/// before clearing COW. Changes to existing backing require stopped peers.
pub(crate) fn materialize_private_write_fault(
    runtime: &Runtime, pid: Word, address: Word, architecture_code: Word,
) -> Option<bool> {
    const PAGE: Word = 4096;
    if !cfg!(target_arch = "x86_64") || architecture_code & !7 != 0 || architecture_code & 2 == 0 {
        return None;
    }
    let page = address & !(PAGE - 1);
    if page.checked_add(PAGE).is_none() { return None; }
    let checked = needs_checked_write_preparation(runtime, pid);
    let anonymous = option_env!("NANAMI_COMBINED_ANONYMOUS_FAULT") != Some("0")
        && architecture_code & 1 == 0
        && runtime.mapping_at(pid, page).is_some_and(|m| m.anonymous
            && (checked || (m.prot == 3 && m.size > PAGE && !m.data_exempt)));
    // A fork or writable zero alias may require detachment. Without either
    // we can still batch missing writes in an ordinary RW reservation.
    // Keep present faults, initial stacks and single-page sampling on their
    // original paths. Never use DETACH alone to allocate an unshared page.
    if !checked && !anonymous { return None; }
    let Some(permissions) = runtime.mapping_prot(pid, page, PAGE) else { return None; };
    if permissions & !7 != 0 || permissions & 2 == 0
        || !runtime.memory_access_allowed(pid, page, PAGE, 2)
    { return None; }
    let fused = anonymous && permissions == 3 && page != 0 && fused_anonymous_fault_supported(runtime);
    if !checked && !fused { return None; }
    runtime.readonly_mapping.set(runtime.vm_group(pid), crate::state::ReadonlyMapping::EMPTY);
    // DETACH_POPULATE can repair adjacent aliases of the same zero frame.
    // Invalidate the entire possible cluster, even for a one-byte write.
    let base = page & !(CLUSTER - 1);
    let tip = if fused { anonymous_run_tip(runtime, pid, page, base, checked) } else { None };
    let mut repaired = page;
    let views = super::guest_views::BeforeMmap::capture(runtime, pid);
    let live = match tip {
        Some(last) => Some(try_fresh_run(runtime, pid, page, last).map(|ok| (last, ok))),
        None if fused && has_active_peer(runtime, pid, runtime.vm_group(pid))
            && runtime.memory_access_allowed(pid, page, PAGE, 3)
            && super::large_fault::fresh_page_supported(runtime) =>
        {
            // A non-present write can also be a deferred fork page.
            // Only Alpha can prove that no backing exists. Invalidate
            // before publication, and never retry a lost MAP reply.
            super::guest_views::invalidate_range(runtime, pid, page, PAGE);
            runtime.managed_process(pid)?.mappings.invalidate_views();
            Some(nanami_runtime::request_process_try_fresh_anonymous_fault(pid, page)
                .map(|ok| (page, ok)).map_err(map_request_error))
        }
        None => None,
    };
    let mut stopped = || with_vm_quiescence(runtime, pid, || {
        super::guest_views::invalidate_range(runtime, pid, base, CLUSTER);
        if fused {
            runtime.managed_process(pid).ok_or(super::EFAULT)?.mappings.invalidate_views();
            if let Some(last) = tip {
                repaired = nanami_runtime::request_process_anonymous_run(pid, page, last)
                    .map_err(map_request_error)?;
            } else {
                nanami_runtime::request_process_anonymous_fault(pid, page).map_err(map_request_error)?;
            }
            return Ok(true);
        }
        // Both the sole-owner repair and a copied replacement already install
        // the final logical rights. A second PROTECT only repeats validation
        // and copy-window invalidation after that authoritative commit.
        // The commit result distinguishes an unrelated fault without QUERY.
        if nanami_runtime::request_process_private_write(pid, page, PAGE, OS_PRIVATE_WRITE_DETACH_POPULATE)
            .map_err(map_request_error)?
        {
            return Ok(true);
        }
        if anonymous {
            super::anonymous_fault::materialize_stopped(runtime, pid, page, permissions)?;
            return Ok(true);
        }
        Ok(false)
    });
    let result = match live {
        Some(Ok((last, true))) => {
            repaired = last;
            Ok(true)
        }
        Some(Err(error)) => Err(error),
        _ => stopped(),
    };
    match result {
        Ok(true) => {
            if anonymous && permissions == 3 {
                if let Some(process) = runtime.managed_process(pid) {
                    process.mappings.record_anonymous_write(page);
                    if fused {
                        runtime.anonymous_writes.record(pid, process.vm_group, repaired,
                            tip.is_some() && repaired == page);
                        remember_run(runtime, process.vm_group, base, page, repaired);
                    }
                }
            }
            if let Some(before) = views {
                before.completed_fault(runtime, pid, base, CLUSTER);
            }
            Some(true)
        }
        Ok(false) => None,
        // An attempted COW/backing transaction is not an unrelated fault.
        // Do not retry it as file/snapshot/anonymous initialization after a
        // failed stop, detach, constructor, or uncertain cleanup.
        Err(_) => Some(false),
    }
}

pub(super) fn with_private_write<T>(
    runtime: &Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    operation: impl FnOnce() -> Result<T, i32>,
) -> Result<T, i32> {
    with_private_write_inner(runtime, pid, address, bytes, Preparation::Guarded, operation)
}

/// Only after the caller's logical WRITE permission check. Readonly image/file
/// aliases cannot back this range; a fork marker keeps the full COW protocol.
pub(super) fn with_checked_private_write<T>(
    runtime: &Runtime, pid: Word, address: Word, bytes: Word,
    operation: impl FnOnce() -> Result<T, i32>,
) -> Result<T, i32> {
    with_private_write_inner(runtime, pid, address, bytes, Preparation::Checked, operation)
}

/// With no runnable VM peer or cached alias, an empty DETACH costs the same
/// request as QUERY(false). Shared backing needs only DETACH, not both requests.
pub(super) fn with_private_protect<T>(
    runtime: &Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    operation: impl FnOnce() -> Result<T, i32>,
) -> Result<T, i32> {
    with_private_write_inner(runtime, pid, address, bytes, Preparation::Protect, operation)
}

enum Preparation { Snapshot, Guarded, Protect, Checked }

/// Fresh zero-COW construction internally replaces its hot prefix and grants
/// logical WRITE. Keep every VM peer stopped and revoke views until completion.
pub(super) fn with_anonymous_cow<T>(runtime: &Runtime, pid: Word, _address: Word, _bytes: Word,
    operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
    with_vm_quiescence(runtime, pid, || {
        super::guest_views::invalidate(runtime, pid);
        operation()
    })
}

/// An undivided huge leaf is wholly contained in one logical VMA. A prior
/// partial mutation would have split that leaf before splitting this metadata.
fn may_have_large_backing(runtime: &Runtime, pid: Word, address: Word, bytes: Word) -> bool {
    if bytes == 0 { return false; }
    let Some(end) = address.checked_add(bytes) else { return false; };
    runtime.managed_process(pid).is_some_and(|process| process.mappings.any_checked_overlap(
        address, end, |mapping| mapping.size >= 1 << 21))
}

// Readonly constructors may use shared zero backing without a fork/snapshot
// marker. A nonwritable VMA therefore does not prove exclusive physical RAM.
// Include PROT_NONE: it can retain a formerly readonly page's backing.
fn may_have_readonly_backing(runtime: &Runtime, pid: Word, address: Word, bytes: Word) -> bool {
    if !cfg!(any(target_arch = "x86_64", test)) { return false; }
    let Some(end) = address.checked_add(bytes) else { return true; };
    runtime.managed_process(pid).is_some_and(|process| process.mappings.any_checked_overlap(
        address, end, |mapping| mapping.prot & 2 == 0))
}

/// Only the synchronous Alpha mutation belongs inside this barrier. Callers
/// publish mutable personality metadata after it returns. Existing COW/write
/// guards use their own combined barrier below, without nesting this helper.
pub(super) fn with_mapping_mutation<T>(runtime: &Runtime, pid: Word,
    address: Word, bytes: Word, creating: bool,
    operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
    let large = if creating { bytes >= 1 << 21 }
        else { may_have_large_backing(runtime, pid, address, bytes) };
    if !large {
        return operation();
    }
    with_vm_quiescence(runtime, pid, || {
        super::guest_views::invalidate_range(runtime, pid, address, bytes);
        operation()
    })
}

/// The caller already validated a live immutable-snapshot extent. Its pages
/// can be detached directly; never omit quiescence, view invalidation or DETACH.
pub(super) fn with_snapshot_write<T>(
    runtime: &Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    operation: impl FnOnce() -> Result<T, i32>,
) -> Result<T, i32> {
    with_private_write_inner(runtime, pid, address, bytes, Preparation::Snapshot, operation)
}

fn with_private_write_inner<T>(
    runtime: &Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    preparation: Preparation,
    operation: impl FnOnce() -> Result<T, i32>,
) -> Result<T, i32> {
    if bytes != 0 {
        // Privileged copies can change readonly bytes without a VMA mutation.
        // Independent of optional guest-view flags and of the COW query result.
        match preparation {
            Preparation::Checked => invalidate_checked_write_origin(runtime, pid, address, bytes),
            _ => invalidate_write_origin(runtime, pid),
        }
    }
    let shared = match preparation {
        Preparation::Snapshot => true,
        Preparation::Guarded | Preparation::Protect => runtime.managed_process(pid).is_some_and(|p| p.vm_private_shared)
            || may_have_readonly_backing(runtime, pid, address, bytes),
        Preparation::Checked => needs_checked_write_preparation(runtime, pid),
    };
    let large = matches!(preparation, Preparation::Guarded | Preparation::Protect)
        && may_have_large_backing(runtime, pid, address, bytes);
    if bytes == 0 || (!shared && !large) {
        return operation();
    }
    let query = shared && match preparation {
        Preparation::Snapshot => false,
        Preparation::Guarded | Preparation::Protect | Preparation::Checked => {
            // Also applies to ordinary copyout: without a runnable peer or
            // cached view, DETACH itself can answer an empty preparation.
            // Never skip the authoritative operation or its VM barrier.
            let group = runtime.vm_group(pid);
            runtime.vm_member_indices(pid).any(|index| active_vm_user(runtime, index, group))
                || super::guest_views::has_cached_owner(runtime, pid)
        }
    };
    if shared && query && matches!(preparation, Preparation::Checked) {
        report_checked_preparation(pid, address, bytes, true);
    }
    let detach = shared && (!query || nanami_runtime::request_process_private_write(pid, address, bytes, OS_PRIVATE_WRITE_QUERY)
        .map_err(map_request_error)?);
    if !detach && !large {
        return operation();
    }
    with_vm_quiescence(runtime, pid, || {
        // An immutable file extent uses DETACH_DEFERRED and a bounded
        // protection change. Neither operation can populate a COW cluster
        // outside the requested pages. Only the successful outer commit
        // can make disjoint leases visible under the new generation.
        if matches!(preparation, Preparation::Snapshot) {
            super::guest_views::invalidate_range(runtime, pid, address, bytes);
        } else {
            super::guest_views::invalidate(runtime, pid);
        }
        if detach {
            if matches!(preparation, Preparation::Checked) {
                report_checked_preparation(pid, address, bytes, false);
            }
            // This caller follows with protection while every peer remains
            // stopped. Avoid an intermediate old-rights PTE; failed protection
            // leaves initialized old-rights backing handled by snapshot faults.
            let mode = if matches!(preparation, Preparation::Snapshot | Preparation::Protect) {
                OS_PRIVATE_WRITE_DETACH_DEFERRED
            } else { OS_PRIVATE_WRITE_DETACH };
            nanami_runtime::request_process_private_write(pid, address, bytes, mode)
                .map_err(map_request_error)?;
        }
        operation()
    })
}

#[inline]
fn report_checked_preparation(_pid: Word, _address: Word, _bytes: Word, _query: bool) {
    #[cfg(target_os = "none")]
    if option_env!("NANAMI_COLD_WRITE_VIEWS_DIAG") == Some("1") {
        nanami_runtime::println!("[linux.write-prep] pid={} address={:#x} bytes={} query={}",
            _pid, _address, _bytes, usize::from(_query));
    }
}

/// Fork also needs this barrier: an earlier permission downgrade may still
/// have a writable TLB entry on a running peer even when the PTE is read-only.
/// With no active peer, the current delivered fault needs no additional IPC.
pub(super) fn with_vm_quiescence<T>(
    runtime: &Runtime,
    pid: Word,
    operation: impl FnOnce() -> Result<T, i32>,
) -> Result<T, i32> {
    let group = runtime.vm_group(pid);
    let mut stopped = peers::StopList::new();
    for index in runtime.vm_member_indices(pid) {
        if !active_vm_user(runtime, index, group) {
            continue;
        }
        let process = &runtime.managed[index];
        // Complete all fallible scratch growth before the first suspension.
        // Allocation failure must not strand an acknowledged stopped peer.
        stopped.try_push((process.pid, process.pcb))?;
    }
    let stopped = stopped.as_slice();
    for (index, &(_, pcb)) in stopped.iter().enumerate() {
        // An unaccepted fault may be cancelled/replayed: emulation has not run.
        // Do not resume a failed stop whose remote state is not acknowledged.
        // Stop a local responder as well. A queued local reply must not
        // resume a task while the supervisor is changing its translations.
        #[cfg(all(target_arch = "x86_64", target_os = "none"))]
        let result = super::fault_peer::suspend(runtime, stopped[index].0, pcb);
        #[cfg(not(all(target_arch = "x86_64", target_os = "none")))]
        let result = a9n_abi::arch::process_control_block::suspend(pcb);
        if result.is_err() {
            resume(&stopped[..index]);
            return Err(EIO);
        }
    }
    let result = operation();
    resume(stopped);
    result
}

pub(super) fn active_vm_user(runtime: &Runtime, index: usize, group: Word) -> bool {
    let process = &runtime.managed[index];
    !(process.pid == 0
            || process.exited
            || process.vm_group != group
            || process.pid == runtime.current_fault_pid
            || process.rootfs.prepared
            || process.mmap_waiting
            // A queued job owns the saved syscall, outside parked_context().
            // Even the copyout target can be here on a completion notification.
            || process.file_io_waiting
            || process.parked_context().is_some()
            || process
                .signals()
                .is_some_and(|state| state.stopped || state.stopped_context.is_some()))
}

fn resume(stopped: &[(Word, Word)]) {
    for &(pid, pcb) in stopped.iter().rev() {
        if a9n_abi::arch::process_control_block::resume(pcb).is_err() {
            nanami_runtime::println!("[alter/linux] private VM resume failed pid={}", pid);
            // Match the signal pump's failed-resume policy; exit processing
            // updates managed state through the existing Alpha event path.
            let _ = nanami_runtime::request_process_kill(pid, 11);
        }
    }
}
