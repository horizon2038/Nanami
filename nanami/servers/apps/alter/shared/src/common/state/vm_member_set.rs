//! Slot membership, not PID bits. No lookup allocation and stable slot order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VmMembers([u64; 3]);

impl VmMembers {
    pub const CAPACITY: usize = 192;
    pub const EMPTY: Self = Self([0; 3]);

    pub const fn singleton(index: usize) -> Self {
        Self::EMPTY.with(index)
    }

    pub fn is_empty(self) -> bool {
        self == Self::EMPTY
    }

    /// A new row starts with a singleton even when later joins are not
    /// indexed. Only trust the mask if the whole table is maintained.
    pub fn confirms_private(self, slot: usize, table_len: usize) -> bool {
        option_env!("NANAMI_VM_MEMBER_INDEX") != Some("0")
            && table_len <= Self::CAPACITY
            && slot < table_len
            && self == Self::singleton(slot)
    }

    pub const fn with(mut self, index: usize) -> Self {
        if index < Self::CAPACITY {
            self.0[index / 64] |= 1u64 << (index % 64);
        }
        self
    }

    pub fn without(mut self, index: usize) -> Self {
        if index < Self::CAPACITY {
            self.0[index / 64] &= !(1u64 << (index % 64));
        }
        self
    }

    pub fn bounded(mut self, len: usize) -> Self {
        if len < Self::CAPACITY {
            let word = len / 64;
            self.0[word] &= (1u64 << (len % 64)) - 1;
            self.0[word + 1..].fill(0);
        }
        self
    }

    pub fn indices(self) -> MemberIndices {
        MemberIndices::Indexed(self)
    }
}

pub enum MemberIndices {
    Indexed(VmMembers),
    // Larger tables keep the original semantics, never a new slot limit.
    Linear(core::ops::Range<usize>),
}

impl Iterator for MemberIndices {
    type Item = usize;
    fn next(&mut self) -> Option<usize> {
        match self {
            Self::Linear(range) => range.next(),
            Self::Indexed(bits) => {
                for (word, value) in bits.0.iter_mut().enumerate() {
                    if *value != 0 {
                        let bit = value.trailing_zeros() as usize;
                        *value &= *value - 1;
                        return Some(word * 64 + bit);
                    }
                }
                None
            }
        }
    }
}
