//! Shared acknowledgement rules for MAP_RANGE and UNMAP_RANGE.
use super::CapabilityError;
use crate::nanami_core::vm_space::{VmSpace, VmTracker, FRAME_WORD_PAGES};

/// Only the acknowledged prefix has a known final state. Keep the rest of
/// the attempted interval pinned until an UNMAP acknowledgement.
pub(super) struct RangeFailure {
    pub(super) error: CapabilityError,
    pub(super) confirmed: usize,
    pub(super) attempted: usize,
}

impl RangeFailure {
    pub(super) fn check((status, done): (Result<(), CapabilityError>, usize)) -> Result<(), Self> {
        Self::check_count((status, done), FRAME_WORD_PAGES)
    }

    pub(super) fn check_count((status, done): (Result<(), CapabilityError>, usize), count: usize) -> Result<(), Self> {
        if status.is_ok() && done == count {
            return Ok(());
        }
        // MR2 can still hold the VA on early rejection. A fatal result can
        // also mean the range's TLB acknowledgement failed after modifying PTEs.
        // Retain ownership and never retry a possibly installed PTE.
        let failed = status.is_err();
        let error = status.err().unwrap_or(CapabilityError::Fatal);
        let confirmed = if done < count && !matches!(error, CapabilityError::Fatal) {
            done
        } else { 0 };
        let attempted = if done < count && failed {
            done + 1
        } else { count };
        Err(RangeFailure { error, confirmed, attempted })
    }
}

/// Largest prefix in one VM metadata word and one verified Frame node.
/// One or two leaves keep the single-page invalidation path. The predicate
/// must check the whole prefix, including that the conversion is still live.
pub(super) fn map_prefix(
    va: usize, pages: usize, mut slots: impl FnMut(usize) -> Option<(usize, usize)>,
) -> Option<(usize, usize, usize)> {
    let limit = pages.min(FRAME_WORD_PAGES - (va / 4096) % FRAME_WORD_PAGES);
    if limit < 3 { return None; }
    if let Some((node, slot)) = slots(limit) { return Some((node, slot, limit)); }
    let (node, slot) = slots(3)?;
    let (mut lo, mut hi) = (3, limit);
    while hi - lo > 1 {
        let mid = (lo + hi) / 2;
        if slots(mid) == Some((node, slot)) { lo = mid; } else { hi = mid; }
    }
    Some((node, slot, lo))
}


/// Publish freshly initialized RAM only after recording every owner. The
/// caller's rollback cursor includes absent records as well as live leaves.
/// No metadata insertion can fail after the kernel has installed a prefix.
pub(super) fn publish_new_frames(
    vm: &mut VmSpace, base: usize, frames: &[usize], rights: usize, recorded: &mut usize,
    publish: impl FnOnce() -> (Result<(), CapabilityError>, usize),
) -> Result<(), CapabilityError> {
    for (i, &frame) in frames.iter().enumerate() {
        let va = base + i * 4096;
        if vm.find_frame(va).is_some() || vm.mapping_is_uncertain(va)
            || !vm.frame_mapping_allowed(va, frame, rights)
        {
            return Err(CapabilityError::IllegalOperation);
        }
    }
    for (i, &frame) in frames.iter().enumerate() {
        let va = base + i * 4096;
        vm.record_frame(va, frame).map_err(|_| CapabilityError::Fatal)?;
        vm.confirm_unmapped(va);
        *recorded += 1;
    }
    let result = RangeFailure::check_count(publish(), frames.len());
    let confirmed = result.as_ref().err().map_or(frames.len(), |failure| failure.confirmed);
    if confirmed == FRAME_WORD_PAGES {
        vm.set_permission_words(base, base + confirmed * 4096, rights & 7);
    } else {
        for i in 0..confirmed { vm.set_permissions(base + i * 4096, rights & 7); }
    }
    if let Err(failure) = result {
        for i in confirmed..failure.attempted { vm.mark_mapping_uncertain(base + i * 4096); }
        return Err(failure.error);
    }
    Ok(())
}

/// Change PTE state only for the acknowledged prefix of an existing mapping.
/// A failed batch is restored from the caller's preflight snapshot.
pub(super) fn commit_existing(
    vm: &mut VmSpace, base: usize, count: usize, rights: usize,
    ack: (Result<(), CapabilityError>, usize),
) -> Result<(), CapabilityError> {
    let result = RangeFailure::check_count(ack, count);
    let confirmed = result.as_ref().err().map_or(count, |failure| failure.confirmed);
    for i in 0..confirmed {
        let va = base + i * 4096;
        if rights == 0 { vm.confirm_unmapped(va); }
        else {
            vm.complete_deferred_mapping(va);
            vm.set_permissions(va, rights);
        }
    }
    if let Err(failure) = result {
        for i in confirmed..failure.attempted { vm.mark_mapping_uncertain(base + i * 4096); }
        return Err(failure.error);
    }
    Ok(())
}
