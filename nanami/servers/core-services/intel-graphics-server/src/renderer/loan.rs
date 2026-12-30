//! Each physical extent is a separate DMA loan. Keep progress in the
//! resource until revocation succeeds, including a grant with a lost reply.
extern crate alloc;

use super::{rt, Mapping, Pages, RequestError, Word};
use alloc::vec::Vec;
use crate::gen9::PAGE_BYTES as PAGE;

#[derive(Default)]
pub(super) enum Loan {
    #[default]
    Free,
    Linear(Part),
    Scatter(Vec<Part>, Vec<Word>),
}

pub(super) struct Part {
    peer: Word,
    local: Word,
    bytes: Word,
    supervised: bool,
    remote: Word,
}

impl Part {
    fn request(&self, revoke: Word) -> Result<Word, RequestError> {
        if self.supervised {
            rt::request_render_dma_lease(self.peer, self.local, self.bytes, revoke)
        } else {
            rt::request_dma_lease(self.peer, self.local, self.bytes, revoke)
        }
    }

    fn revoke(&self) -> Result<(), RequestError> {
        if self.remote == 0 {
            // A missing acknowledgement can leave an unknown peer VA.
            rt::confirm_dma_exclusive(self.local, self.bytes)?;
        } else if let Err(error) = self.request(self.remote) {
            // The peer may have dropped the mapping and reused the VA.
            rt::confirm_dma_exclusive(self.local, self.bytes).map_err(|_| error)?;
        }
        Ok(())
    }
}

pub(super) fn confirm(pin: Option<&Mapping>, local: Word, bytes: Word) -> Result<(), RequestError> {
    if let Some(pin) = pin {
        for (base, size) in pin.dma_ranges(local, bytes)? {
            rt::confirm_dma_exclusive(base, size)?;
        }
        Ok(())
    } else {
        // Command streams are always allocated as a single extent.
        rt::confirm_dma_exclusive(local, bytes)
    }
}

impl Loan {
    pub(super) fn lend(
        &mut self, peer: Word, local: Word, bytes: Word, supervised: bool,
    ) -> Result<Word, RequestError> {
        if !matches!(self, Self::Free) || peer == 0 {
            return Err(RequestError::Protocol);
        }
        *self = Self::Linear(Part { peer, local, bytes, supervised, remote: 0 });
        let Self::Linear(part) = self else { unreachable!() };
        part.remote = part.request(0)?;
        Ok(part.remote)
    }

    pub(super) fn lend_buffer(
        &mut self, peer: Word, local: Word, bytes: Word, pin: Option<&Mapping>, supervised: bool,
    ) -> Result<Pages<'_>, RequestError> {
        let Some(pin) = pin else {
            return self.lend(peer, local, bytes, supervised).map(Pages::Linear);
        };
        let runs = pin.dma_ranges(local, bytes)?;
        if runs.len() == 1 {
            return self.lend(peer, local, bytes, supervised).map(Pages::Linear);
        }
        if !matches!(self, Self::Free) || peer == 0 {
            return Err(RequestError::Protocol);
        }
        // Reserve the complete reply before the first IPC. Only peer
        // addresses, in buffer order, belong in the Venus page directory.
        let mut parts = Vec::new();
        let mut pages = Vec::new();
        parts.try_reserve_exact(runs.len()).map_err(|_| RequestError::Unsupported)?;
        pages.try_reserve_exact(bytes / PAGE).map_err(|_| RequestError::Unsupported)?;
        *self = Self::Scatter(parts, pages);
        let Self::Scatter(parts, pages) = self else { unreachable!() };
        for (local, bytes) in runs {
            parts.push(Part { peer, local, bytes, supervised, remote: 0 });
            let part = parts.last_mut().unwrap();
            part.remote = part.request(0)?;
            for offset in (0..bytes).step_by(PAGE) {
                pages.push(part.remote + offset);
            }
        }
        Ok(Pages::Scatter(pages))
    }

    pub(super) fn revoke(&mut self) -> Result<(), RequestError> {
        match self {
            Self::Free => return Ok(()),
            Self::Linear(part) => part.revoke()?,
            Self::Scatter(parts, _) => {
                while let Some(last) = parts.last() {
                    last.revoke()?;
                    parts.pop();
                }
            }
        }
        *self = Self::Free;
        Ok(())
    }
}
