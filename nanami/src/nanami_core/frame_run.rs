//! Form runs only from validated slots in one Frame node. Adjacent physical
//! addresses alone do not imply consecutive capabilities.
use nun::CapabilityError;

const PAGE_SIZE: usize = 4096;

#[derive(Clone, Copy)]
pub(crate) struct FrameSlot {
    pub descriptor: usize,
    location: Option<(usize, usize)>,
}

impl FrameSlot {
    pub fn single(descriptor: usize) -> Self {
        Self {
            descriptor,
            location: None,
        }
    }

    pub fn pooled(descriptor: usize, node: usize, offset: usize) -> Self {
        Self {
            descriptor,
            location: Some((node, offset)),
        }
    }
}

/// One pending run per operation. Holes, aliases and rights changes start
/// another run. No descriptor array or extra page-count limit is needed.
pub(crate) struct FrameRun<A> {
    pub base: usize,
    pub attributes: A,
    first: FrameSlot,
    count: usize,
}

impl<A: PartialEq> FrameRun<A> {
    fn extend(&mut self, va: usize, slot: FrameSlot) -> bool {
        let (Some((node, start)), Some((next_node, offset))) = (self.first.location, slot.location)
        else {
            return false;
        };
        if node != next_node
            || start + self.count != offset
            || va.checked_sub(self.base) != Some(self.count * PAGE_SIZE)
        {
            return false;
        }
        self.count += 1;
        true
    }

    pub fn push(
        pending: &mut Option<Self>,
        va: usize,
        slot: FrameSlot,
        attributes: A,
    ) -> Option<Self> {
        if let Some(run) = pending {
            if run.attributes == attributes && run.extend(va, slot) {
                return None;
            }
        }
        pending.replace(Self {
            base: va,
            attributes,
            first: slot,
            count: 1,
        })
    }

    /// Return the contiguous prefix of an already validated descriptor list.
    pub fn prefix(
        base: usize,
        first: FrameSlot,
        attributes: A,
        following: impl Iterator<Item = (usize, FrameSlot)>,
    ) -> Self {
        let mut run = Self {
            base,
            first,
            attributes,
            count: 1,
        };
        if first.location.is_some() {
            for (va, slot) in following {
                if !run.extend(va, slot) {
                    break;
                }
            }
        }
        run
    }

    pub fn len(&self) -> usize {
        self.count
    }

    /// Invoke exactly once. MR2 is a completed prefix, not a fence. A fatal
    /// error can mean a failed shootdown even after all PTE writes. The
    /// failing leaf itself can also be live. Keep those leaves pinned until
    /// a later acknowledged cleanup. An early rejection may leave VA in MR2.
    pub fn submit(
        &self,
        single: impl FnOnce(usize) -> Result<(), CapabilityError>,
        range: impl FnOnce(usize, usize, usize) -> (Result<(), CapabilityError>, usize),
        mut record: impl FnMut(usize, bool),
    ) -> Result<(), CapabilityError> {
        let (result, done) = match self.first.location {
            Some((node, offset)) if self.count > 1 => range(node, offset, self.count),
            _ => {
                let status = single(self.first.descriptor);
                let done = usize::from(status.is_ok());
                (status, done)
            }
        };
        let (confirmed, attempted, result) = match result {
            Ok(()) if done == self.count => (done, done, Ok(())),
            Err(error) if done < self.count => {
                let confirmed = if matches!(error, CapabilityError::Fatal) {
                    0
                } else {
                    done
                };
                (confirmed, done + 1, Err(error))
            }
            // A successful short count is not a valid ABI result.
            other => (
                0,
                self.count,
                Err(other.err().unwrap_or(CapabilityError::Fatal)),
            ),
        };
        for index in 0..attempted {
            record(self.base + index * PAGE_SIZE, index < confirmed);
        }
        result
    }
}
