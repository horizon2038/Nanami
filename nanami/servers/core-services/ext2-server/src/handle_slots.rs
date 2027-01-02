//! Handle zero is reserved. A create can preflight the same slot several
//! times before publishing a handle. A frozen close keeps its slot until thaw.
use super::FileHandle;

pub(super) struct Slots {
    first: usize,
}

impl Slots {
    pub(super) const fn new() -> Self {
        Self { first: 1 }
    }

    pub(super) fn candidate(&mut self, handles: &[FileHandle]) -> usize {
        while self.first < handles.len() {
            let file = &handles[self.first];
            if !file.active && !file.close_pending {
                break;
            }
            self.first += 1;
        }
        self.first
    }

    pub(super) fn released(&mut self, index: usize) {
        self.first = self.first.min(index.max(1));
    }
}

// Mark all aliases before the write that drops the last link. On a failed
// write we conservatively recheck the real inode on last close. A linked
// file never needs an inode lookup or an alias scan on routine close.
pub(super) fn removing_last_link(handles: &mut [FileHandle], inode: u32) {
    for file in handles {
        if (file.active || file.close_pending) && file.inode == inode {
            file.may_be_unlinked = true;
        }
    }
}
