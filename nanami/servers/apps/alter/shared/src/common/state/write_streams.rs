//! Sequential anonymous writes can interleave across vCPUs. Track a small
//! working set of writers without allocating at fault time. A collision only
//! evicts a hint. Neither a hit nor a miss proves anything about backing.
use core::cell::Cell;
use nanami_runtime::Word;

const STREAMS: usize = 16;
const CLUSTER: Word = nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES * 4096;

#[derive(Clone, Copy)]
pub struct WriteTip {
    pid: Word,
    group: Word,
    pub page: Word,
    declined: bool,
}

impl WriteTip {
    // A scalar acknowledgement suppresses further speculation by this
    // writer only until it moves to another cluster.
    pub fn declined_for(self, page: Word) -> bool {
        self.declined && self.page / CLUSTER == page / CLUSTER
    }
}

pub struct WriteStreams([Cell<WriteTip>; STREAMS]);

impl WriteStreams {
    pub const fn new() -> Self {
        const EMPTY: WriteTip = WriteTip { pid: 0, group: 0, page: 0, declined: false };
        Self([const { Cell::new(EMPTY) }; STREAMS])
    }

    pub fn get(&self, pid: Word, group: Word) -> Option<WriteTip> {
        let tip = self.0[pid % STREAMS].get();
        (group != 0 && tip.pid == pid && tip.group == group).then_some(tip)
    }

    pub fn record(&self, pid: Word, group: Word, page: Word, declined: bool) {
        let declined = declined || self.get(pid, group).is_some_and(|tip| tip.declined_for(page));
        self.0[pid % STREAMS].set(WriteTip { pid, group, page, declined });
    }
}
