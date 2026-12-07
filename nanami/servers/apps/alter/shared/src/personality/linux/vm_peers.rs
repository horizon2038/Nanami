//! Common VM barriers need no temporary heap allocation. Grow before any STOP.
use super::{Word, EIO};
use alloc::vec::Vec;
use core::mem::MaybeUninit;

pub(super) struct StopList {
    inline: [MaybeUninit<(Word, Word)>; 8],
    len: usize,
    overflow: Vec<(Word, Word)>,
}

impl StopList {
    pub(super) fn new() -> Self {
        Self {
            inline: [MaybeUninit::uninit(); 8],
            len: 0,
            overflow: Vec::new(),
        }
    }

    pub(super) fn try_push(&mut self, value: (Word, Word)) -> Result<(), i32> {
        if self.overflow.is_empty() && self.len < self.inline.len() {
            self.inline[self.len].write(value);
        } else {
            if self.overflow.is_empty() {
                self.overflow.try_reserve(self.len + 1).map_err(|_| EIO)?;
                // Only the initialized prefix is copied, once on overflow.
                let prefix =
                    unsafe { core::slice::from_raw_parts(self.inline.as_ptr().cast(), self.len) };
                self.overflow.extend_from_slice(prefix);
            } else {
                self.overflow.try_reserve(1).map_err(|_| EIO)?;
            }
            self.overflow.push(value);
        }
        self.len += 1;
        Ok(())
    }

    pub(super) fn as_slice(&self) -> &[(Word, Word)] {
        if self.overflow.is_empty() {
            // Every element below len was initialized by a successful push.
            unsafe { core::slice::from_raw_parts(self.inline.as_ptr().cast(), self.len) }
        } else {
            &self.overflow
        }
    }
}
