//! A rooted tree uses Alpha's non-recycled task numbers in every ancestor.
//! Only the leader that creates a namespace needs another number (1). A
//! fork within that namespace can therefore keep its native child number
//! through clone, SIGCHLD, wait and reaping, without another PID allocator.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct PidNamespace {
    pub init: usize,
    parent: usize,
    pub depth: u8,
}

impl PidNamespace {
    pub const INITIAL: Self = Self { init: 0, parent: 0, depth: 0 };
    pub const MAX_DEPTH: u8 = 32;

    pub fn child(self, init: usize) -> Self {
        debug_assert!(init > 1 && self.depth < Self::MAX_DEPTH);
        Self { init, parent: self.init, depth: self.depth + 1 }
    }

    pub fn local(self, id: usize) -> usize {
        if self.init != 0 && id == self.init { 1 } else { id }
    }

    // Reject the init task's outer number even when the caller knows it
    // from the proc filesystem mounted in the original PID namespace.
    pub fn native(self, id: usize) -> Option<usize> {
        if self.init == 0 { return Some(id); }
        if id == self.init { return None; }
        Some(if id == 1 { self.init } else { id })
    }

    // A namespace leader stays installed through the last thread and
    // teardown of its children. A missing link never confers visibility.
    pub fn contains(self, mut other: Self, mut namespace: impl FnMut(usize) -> Option<Self>) -> bool {
        if self.init == 0 { return true; }
        while other.depth > self.depth {
            if other.parent == self.init { return true; }
            let Some(parent) = namespace(other.parent) else { return false; };
            if parent.depth >= other.depth || parent.init != other.parent { return false; }
            other = parent;
        }
        self.init == other.init
    }
}
