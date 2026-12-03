//! RFC 9293 3.8.6.3: delay one in-order data ACK for piggybacking, never
//! duplicate/out-of-order/FIN/zero-window ACKs. The service's <=40-ms timer
//! flushes pending ACKs independently of whether the application responds.
use super::*;
use core::cell::Cell;

pub(super) struct Pending {
    enabled: bool,
    words: [Cell<u64>; TCP_MAX_CONNECTIONS.div_ceil(64)],
    quick: [Cell<u64>; TCP_MAX_CONNECTIONS.div_ceil(64)],
}
impl Pending {
    pub(super) const fn new(enabled: bool) -> Self {
        Self {
            enabled,
            words: [const { Cell::new(0) }; TCP_MAX_CONNECTIONS.div_ceil(64)],
            quick: [const { Cell::new(0) }; TCP_MAX_CONNECTIONS.div_ceil(64)],
        }
    }
    /// True only for the first segment since the last transmitted ACK.
    pub(super) fn defer(&self, index: usize) -> bool {
        if !self.enabled {
            return false;
        }
        let word = &self.words[index / 64];
        let bit = 1 << (index % 64);
        let quick = &self.quick[index / 64];
        if quick.get() & bit != 0 {
            quick.set(quick.get() & !bit);
            return false;
        }
        let old = word.get();
        word.set(old | bit);
        old & bit == 0
    }
    pub(super) fn clear(&self, index: usize) {
        let word = &self.words[index / 64];
        word.set(word.get() & !(1 << (index % 64)));
    }
    pub(super) fn expect_gap_fill(&self, index: usize) {
        let word = &self.quick[index / 64];
        word.set(word.get() | (1 << (index % 64)));
    }
    pub(super) fn reset(&self, index: usize) {
        self.clear(index);
        let word = &self.quick[index / 64];
        word.set(word.get() & !(1 << (index % 64)));
    }
}
pub(super) fn flush(runtime: &mut NetRuntime, stats: &mut NetStats) {
    runtime.backend_tx.begin();
    for word in 0..TCP_MAX_CONNECTIONS.div_ceil(64) {
        let mut bits = runtime.tcp_ack.words[word].get();
        while bits != 0 {
            let index = word * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            let conn = runtime.tcp_connections[index];
            if !conn.active {
                runtime.tcp_ack.clear(index);
                continue;
            }
            if let Some(mac) = arp_lookup(runtime, next_hop_ip(runtime, conn.peer_ip)) {
                tcp::emit_ack(runtime, stats, index, mac);
            }
        }
    }
    runtime.backend_tx.finish(&mut backend_tx::Device(
        runtime.net_device_port,
        runtime.backend_async,
        runtime.backend_shm_local,
    ));
}
