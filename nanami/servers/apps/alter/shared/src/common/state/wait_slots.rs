//! Live hints for the common prefix of the task table. Slots beyond it
//! are always inspected, including when a task appeared during a wake pass.

const WORDS: usize = 7;
const BITS: usize = usize::BITS as usize;

#[derive(Default)]
pub(crate) struct WaitSlots {
    words: [usize; WORDS],
}

impl WaitSlots {
    pub const PREFIX: usize = WORDS * BITS;

    pub const fn new() -> Self { Self { words: [0; WORDS] } }

    pub fn insert(&mut self, slot: usize) {
        if slot < Self::PREFIX {
            self.words[slot / BITS] |= 1 << (slot % BITS);
        }
    }

    pub fn remove(&mut self, slot: usize) {
        if slot < Self::PREFIX {
            self.words[slot / BITS] &= !(1 << (slot % BITS));
        }
    }

    /// Start at or after `from` and preserve ascending process-table order.
    pub fn next(&self, from: usize, limit: usize) -> Option<usize> {
        if from >= Self::PREFIX {
            return (from < limit).then_some(from);
        }
        let mut word = from / BITS;
        let mut bits = self.words[word] & (usize::MAX << (from % BITS));
        loop {
            if bits != 0 {
                let slot = word * BITS + bits.trailing_zeros() as usize;
                return (slot < limit).then_some(slot);
            }
            word += 1;
            if word == self.words.len() || word * BITS >= limit {
                return (Self::PREFIX < limit).then_some(Self::PREFIX);
            }
            bits = self.words[word];
        }
    }
}
