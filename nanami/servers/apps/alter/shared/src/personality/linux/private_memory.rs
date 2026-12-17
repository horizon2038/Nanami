//! Cold private-backing mutations. Never stop/replay an already handled wait.
use super::{map_request_error, Runtime, Word, EIO};
#[path = "vm_peers.rs"]
mod peers;
use nanami_runtime::{OS_PRIVATE_WRITE_DETACH, OS_PRIVATE_WRITE_QUERY, OS_PRIVATE_WRITE_DETACH_DEFERRED, OS_PRIVATE_WRITE_DETACH_POPULATE};

// Discover once per native supervisor runtime, not once per guest task. A pure
// query rejection/lost/malformed reply safely retains the legacy operations.
fn supports(cache: &core::cell::Cell<Option<bool>>, query: impl FnOnce() -> bool) -> bool {
    cache.get().unwrap_or_else(|| {
        let supported = query();
        cache.set(Some(supported));
        supported
    })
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
    !runtime.vm_member_indices(pid).any(|index| active_vm_user(runtime, index, process.vm_group))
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

const PAGE: Word = 4096;

/// An adjacent fault predicts a run, never ownership. Confine optional
/// first touches to the same private RW mapping and recheck its permissions.
fn fault_run(runtime: &Runtime, pid: Word, group: Word, page: Word) -> (Word, Word) {
    let single = (page, PAGE);
    let Some((owner, prev)) = runtime.last_anon_write.replace(Some((group, page))) else {
        return single;
    };
    if owner != group || prev.abs_diff(page) != PAGE { return single; }
    let Some(m) = runtime.mapping_at(pid, page) else { return single; };
    let Some(end) = m.base.checked_add(m.size) else { return single; };
    if !m.anonymous || m.prot != 3 || prev < m.base || prev >= end { return single; }
    let (base, bytes) = if prev < page {
        (page, (end - page).min(4 * PAGE))
    } else {
        let extra = (page - m.base.max(PAGE)).min(3 * PAGE);
        (page - extra, PAGE + extra)
    };
    if bytes <= PAGE || bytes % PAGE != 0 || runtime.mapping_prot(pid, base, bytes) != Some(3)
        || !runtime.memory_access_allowed(pid, base, bytes, 2)
    { return single; }
    (base, bytes)
}

/// Repair an ordinary present or missing write fault on logically writable
/// private memory. Alpha is authoritative about sharing; unrelated faults must
/// keep their signal behavior. DETACH restores Alpha's tracked logical rights
/// before clearing COW. Only proven fresh pages can bypass VM suspension.
pub(crate) fn materialize_private_write_fault(
    runtime: &Runtime, pid: Word, address: Word, architecture_code: Word,
) -> Option<bool> {
    if !cfg!(target_arch = "x86_64") || architecture_code & !7 != 0
        || architecture_code & 2 == 0
        // Readonly image/file aliases cannot cover a logically writable VMA.
        // As with permission-checked copyout, only a fork or writable zero-COW
        // construction can require detachment here. Those paths mark all VM
        // peers; a WRITE upgrade of readonly backing already detaches it.
        || !needs_checked_write_preparation(runtime, pid)
    { return None; }
    let page = address & !(PAGE - 1);
    if page.checked_add(PAGE).is_none() { return None; }
    let Some(permissions) = runtime.mapping_prot(pid, page, PAGE) else { return None; };
    if permissions & !7 != 0 || permissions & 2 == 0
        || !runtime.memory_access_allowed(pid, page, PAGE, 2)
    { return None; }
    let group = runtime.vm_group(pid);
    runtime.readonly_mapping.set(group, crate::state::ReadonlyMapping::EMPTY);
    // A missing anonymous write often has no shared backing to detach. Keep
    // the same acknowledged barrier across the empty DETACH and initialized
    // population instead of resuming peers only to stop them again. File and
    // protection faults retain their existing ordered fallback paths.
    let anonymous = option_env!("NANAMI_COMBINED_ANONYMOUS_FAULT") != Some("0")
        && architecture_code & 1 == 0
        && runtime.mapping_at(pid, page).is_some_and(|mapping| mapping.anonymous);
    let ordinary_rw = anonymous && permissions == 3 && page != 0;
    let views = super::guest_views::BeforeMmap::capture(runtime, pid);
    // Publish the faulting page first. Each optional neighbor uses the
    // same atomic absence check and publication, never DETACH or PROTECT.
    if ordinary_rw && runtime.current_fault_pid == pid
        && option_env!("NANAMI_FRESH_ANONYMOUS_FAULT") != Some("0")
    {
        let (base, bytes) = fault_run(runtime, pid, group, page);
        let active = || runtime.vm_member_indices(pid).any(|i| active_vm_user(runtime, i, group));
        if (bytes > PAGE || active()) && supports(&runtime.fresh_anonymous_fault_support, ||
            nanami_runtime::request_process_fresh_anonymous_fault_supported() == Ok(true))
        {
            super::guest_views::invalidate_range(runtime, pid, base, bytes);
            runtime.managed_process(pid)?.mappings.invalidate_views();
            match nanami_runtime::request_process_try_fresh_anonymous_fault(pid, page) {
                Ok(true) => {
                    for offset in (PAGE..bytes).step_by(PAGE) {
                        let next = if base == page { page + offset } else { page - offset };
                        match nanami_runtime::request_process_try_fresh_anonymous_fault(pid, next) {
                            Ok(true) => runtime.last_anon_write.set(Some((group, next))),
                            Ok(false) => break,
                            // The demanded page is complete. On an uncertain
                            // optional publication, don't replay or rebase.
                            Err(_) => return Some(true),
                        }
                    }
                    if let Some(before) = views {
                        before.completed_fault(runtime, pid, base, bytes);
                    }
                    return Some(true);
                }
                // Only an explicit decline proves that nothing was published.
                Ok(false) => {}
                Err(_) => return Some(false),
            }
        }
    }
    let fused = ordinary_rw && option_env!("NANAMI_FUSED_ANONYMOUS_FAULT") != Some("0")
        && supports(&runtime.anonymous_fault_support, ||
            nanami_runtime::request_process_anonymous_fault_supported() == Ok(true));
    // DETACH_POPULATE can repair adjacent aliases of the same zero frame.
    // Invalidate the entire possible cluster, even for a one-byte write.
    const CLUSTER: Word = nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES * PAGE;
    let base = page & !(CLUSTER - 1);
    let result = with_vm_quiescence(runtime, pid, || {
        super::guest_views::invalidate_range(runtime, pid, base, CLUSTER);
        if fused {
            runtime.managed_process(pid).ok_or(super::EFAULT)?.mappings.invalidate_views();
            nanami_runtime::request_process_anonymous_fault(pid, page).map_err(map_request_error)?;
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
    match result {
        Ok(true) => {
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
        if a9n_abi::arch::process_control_block::suspend(pcb).is_err() {
            resume(&stopped[..index]);
            return Err(EIO);
        }
    }
    let result = operation();
    resume(stopped);
    result
}

fn active_vm_user(runtime: &Runtime, index: usize, group: Word) -> bool {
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
