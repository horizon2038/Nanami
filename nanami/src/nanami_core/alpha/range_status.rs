//! Shared acknowledgement rules for MAP_RANGE and UNMAP_RANGE.
use super::CapabilityError;
use crate::nanami_core::vm_space::FRAME_WORD_PAGES;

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
