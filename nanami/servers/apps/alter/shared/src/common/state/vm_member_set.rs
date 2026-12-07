//! Slot membership, not PID bits. No lookup allocation and stable slot order.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct VmMembers([u64; 2]);

impl VmMembers {
    pub const CAPACITY: usize = 128;
    pub const EMPTY: Self = Self([0; 2]);

    pub const fn singleton(index: usize) -> Self {
        if index < 64 {
            Self([1u64 << index, 0])
        } else if index < Self::CAPACITY {
            Self([0, 1u64 << (index - 64)])
        } else {
            Self::EMPTY
        }
    }

    pub fn is_empty(self) -> bool {
        self.0 == [0; 2]
    }

    pub fn with(self, index: usize) -> Self {
        let bit = Self::singleton(index);
        Self([self.0[0] | bit.0[0], self.0[1] | bit.0[1]])
    }

    pub fn without(self, index: usize) -> Self {
        let bit = Self::singleton(index);
        Self([self.0[0] & !bit.0[0], self.0[1] & !bit.0[1]])
    }

    pub fn bounded(mut self, len: usize) -> Self {
        if len < 64 {
            self.0[0] &= (1u64 << len) - 1;
            self.0[1] = 0;
        } else if len < Self::CAPACITY {
            self.0[1] &= (1u64 << (len - 64)) - 1;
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
