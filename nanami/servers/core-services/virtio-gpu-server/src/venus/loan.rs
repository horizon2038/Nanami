//! Keep one address per acknowledged device-page loan. Batch only
//! contiguous runs and never recycle backing with an uncertain alias.
use super::{rt, RequestError, Vec, Window, Word, PAGE};

#[derive(Clone, Copy, Default)]
pub(super) struct LoanPolicy {
    supervised: bool,
    batches: bool,
}

impl LoanPolicy {
    pub(super) fn native() -> Result<Self, RequestError> {
        Ok(Self {
            supervised: false,
            batches: rt::device_page_leases_supported()?,
        })
    }

    pub(super) fn supervised() -> Result<Self, RequestError> {
        Ok(Self {
            supervised: true,
            ..Self::native()?
        })
    }

    fn limit(self) -> usize {
        if self.batches {
            rt::OS_DEVICE_PAGE_LEASES_MAX
        } else {
            1
        }
    }
}

#[derive(Default)]
pub(super) struct Loan {
    peer: Word,
    pub(super) pages: Vec<Word>,
    // Number of possibly granted pages immediately following the known
    // prefix. The sender cannot infer their addresses from an IPC failure.
    uncertain: usize,
    policy: LoanPolicy,
}

impl Loan {
    pub(super) fn lend(
        &mut self,
        peer: Word,
        window: &Window,
        bytes: Word,
        policy: LoanPolicy,
    ) -> Result<(), RequestError> {
        if peer == 0
            || window.local == 0
            || bytes == 0
            || (window.local | bytes) % PAGE != 0
            || self.peer != 0
            || window.local.checked_add(bytes).is_none()
        {
            return Err(RequestError::InvalidArgument);
        }
        let total = bytes / PAGE;
        self.pages
            .try_reserve_exact(total)
            .map_err(|_| RequestError::Unsupported)?;
        self.peer = peer;
        self.policy = policy;
        while self.pages.len() < total {
            let source = window.local + self.pages.len() * PAGE;
            let count = (total - self.pages.len()).min(policy.limit());
            self.uncertain = count;
            if count == 1 {
                let address = self.single(source, 0)?;
                self.pages.push(address);
            } else {
                let run = rt::request_device_page_leases(peer, source, 0, count, policy.supervised)?;
                self.pages.extend((0..run.completed).map(|i| run.address + i * PAGE));
                if let Some(error) = run.failure {
                    self.uncertain = 1;
                    return Err(error);
                }
            }
            self.uncertain = 0;
        }
        Ok(())
    }

    fn single(&self, source: Word, revoke: Word) -> Result<Word, RequestError> {
        if self.policy.supervised {
            rt::request_render_device_lease(self.peer, source, revoke)
        } else {
            rt::request_device_page_lease(self.peer, source, revoke)
        }
    }

    pub(super) fn revoke(&mut self, window: &Window) -> Result<(), RequestError> {
        while self.uncertain != 0 {
            let index = self.pages.len() + self.uncertain - 1;
            rt::confirm_device_page_absent(self.peer, window.local + index * PAGE)?;
            self.uncertain -= 1;
        }
        while let Some(&last) = self.pages.last() {
            let end = self.pages.len();
            let mut start = end - 1;
            while start > 0 && end - start < self.policy.limit()
                && self.pages[start - 1].checked_add(PAGE) == Some(self.pages[start])
            {
                start -= 1;
            }
            let source = window.local + start * PAGE;
            if end - start == 1 {
                self.single(source, last)?;
                self.pages.pop();
            } else {
                let run = rt::request_device_page_leases(
                    self.peer, source, self.pages[start], end - start, self.policy.supervised,
                )?;
                self.pages.truncate(end - run.completed);
                if let Some(error) = run.failure {
                    return Err(error);
                }
            }
        }
        self.peer = 0;
        Ok(())
    }
}
