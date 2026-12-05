//! Bounded copies of unacknowledged bytes. NIC completion is not a TCP ACK.
use super::{RequestError, TCP_FLAG_FIN, TCP_FLAG_SYN, TCP_MAX_CONNECTIONS, TCP_PAYLOAD_MAX, Word};

pub(super) const CAPACITY: usize = 2048;
pub(super) const PER_CONNECTION: usize = 32;
const NONE: u16 = u16::MAX;
const INITIAL_RTO_MS: u64 = 1000;
const MAX_RTO_MS: u64 = 16_000;
const MAX_RETRIES: u8 = 6;
const _: () = assert!(CAPACITY < NONE as usize);

pub(super) struct Segment {
    data: [u8; TCP_PAYLOAD_MAX],
    seq: u32,
    len: u16,
    flags: u8,
    next: u16,
}

impl Segment {
    pub(super) const EMPTY: Self = Self {
        data: [0; TCP_PAYLOAD_MAX],
        seq: 0,
        len: 0,
        flags: 0,
        next: 0,
    };

    fn end(&self) -> u32 {
        self.seq
            .wrapping_add(self.len as u32)
            .wrapping_add(u32::from(self.flags & TCP_FLAG_SYN != 0))
            .wrapping_add(u32::from(self.flags & TCP_FLAG_FIN != 0))
    }
}

#[derive(Clone, Copy)]
struct Flight {
    head: u16,
    tail: u16,
    deadline: u64,
    rto: u64,
    retries: u8,
    count: u16,
}

impl Flight {
    const EMPTY: Self = Self {
        head: NONE,
        tail: NONE,
        deadline: 0,
        rto: INITIAL_RTO_MS,
        retries: 0,
        count: 0,
    };
}

pub(super) struct Queue {
    segments: &'static mut [Segment; CAPACITY],
    flights: [Flight; TCP_MAX_CONNECTIONS],
    active: [u64; TCP_MAX_CONNECTIONS.div_ceil(64)],
    free: u16,
    now: u64,
}

impl Queue {
    pub(super) fn new(segments: &'static mut [Segment; CAPACITY]) -> Self {
        for (index, segment) in segments.iter_mut().enumerate() {
            segment.next = if index + 1 == CAPACITY {
                NONE
            } else {
                (index + 1) as u16
            };
        }
        Self {
            segments,
            flights: [Flight::EMPTY; TCP_MAX_CONNECTIONS],
            active: [0; TCP_MAX_CONNECTIONS.div_ceil(64)],
            free: 0,
            now: 0,
        }
    }

    pub(super) fn writable(&self, index: usize) -> bool {
        self.free != NONE && (self.flights[index].count as usize) < PER_CONNECTION
    }

    /// Snapshot before emission: another process may mutate the shared buffer.
    /// Failed NIC admission publishes neither sequence space nor a queue entry.
    pub(super) fn send(
        &mut self,
        index: usize,
        seq: u32,
        flags: u8,
        payload: &[u8],
        emit: impl FnOnce(&[u8]) -> Result<Word, RequestError>,
    ) -> Result<Word, RequestError> {
        if payload.len() > TCP_PAYLOAD_MAX {
            return Err(RequestError::InvalidArgument);
        }
        let flight = self.flights[index];
        // Ordinary appends are O(1); only an explicit duplicate SYN/data
        // needs to locate and reuse an already-owned segment.
        if flight.tail != NONE && self.segments[flight.tail as usize].end() != seq {
            let mut cursor = flight.head;
            while cursor != NONE {
                let segment = &self.segments[cursor as usize];
                if segment.seq == seq {
                    return emit(&segment.data[..segment.len as usize]);
                }
                cursor = segment.next;
            }
            return Err(RequestError::InvalidArgument);
        }
        if !self.writable(index) {
            return Err(RequestError::Status(
                nanami_client::net::NET_SERVICE_RESPONSE_WOULD_BLOCK,
            ));
        }
        let slot = self.free;
        let segment = &mut self.segments[slot as usize];
        segment.data[..payload.len()].copy_from_slice(payload);
        let result = emit(&segment.data[..payload.len()])?;
        self.free = segment.next;
        segment.seq = seq;
        segment.len = payload.len() as u16;
        segment.flags = flags;
        segment.next = NONE;
        if flight.tail != NONE {
            self.segments[flight.tail as usize].next = slot;
        } else {
            self.flights[index].head = slot;
            self.flights[index].deadline = self.now.saturating_add(INITIAL_RTO_MS);
            self.flights[index].rto = INITIAL_RTO_MS;
            self.flights[index].retries = 0;
            self.active[index / 64] |= 1 << (index % 64);
        }
        self.flights[index].tail = slot;
        self.flights[index].count += 1;
        Ok(result)
    }

    fn release_head(&mut self, index: usize) {
        let slot = self.flights[index].head;
        self.flights[index].head = self.segments[slot as usize].next;
        self.segments[slot as usize].next = self.free;
        self.free = slot;
        self.flights[index].count -= 1;
        if self.flights[index].head == NONE {
            self.flights[index] = Flight::EMPTY;
            self.active[index / 64] &= !(1 << (index % 64));
        }
    }

    pub(super) fn reset(&mut self, index: usize) {
        while self.flights[index].head != NONE {
            self.release_head(index);
        }
    }

    /// The caller first validates ACK against SND.UNA..SND.NXT, including wrap.
    pub(super) fn acknowledge(&mut self, index: usize, ack: u32) -> bool {
        let was_full = !self.writable(index);
        let mut advanced = false;
        while self.flights[index].head != NONE {
            let segment = &mut self.segments[self.flights[index].head as usize];
            if (ack.wrapping_sub(segment.end()) as i32) >= 0 {
                self.release_head(index);
                advanced = true;
                continue;
            }
            let consumed = ack.wrapping_sub(segment.seq);
            if consumed != 0 && consumed <= segment.len as u32 {
                segment
                    .data
                    .copy_within(consumed as usize..segment.len as usize, 0);
                segment.len -= consumed as u16;
                segment.seq = ack;
                advanced = true;
            }
            break;
        }
        if advanced && self.flights[index].head != NONE {
            let flight = &mut self.flights[index];
            flight.deadline = self.now.saturating_add(INITIAL_RTO_MS);
            flight.rto = INITIAL_RTO_MS;
            flight.retries = 0;
        }
        was_full && self.writable(index)
    }

    /// Actual monotonic milliseconds, not a count of coalesced notifications.
    /// Retries use the oldest outstanding bytes and exponential timeout backoff.
    pub(super) fn retry(
        &mut self,
        now: u64,
        mut emit: impl FnMut(usize, u32, u8, &[u8]) -> bool,
    ) -> [u64; TCP_MAX_CONNECTIONS.div_ceil(64)] {
        self.now = self.now.max(now);
        let mut failed = [0; TCP_MAX_CONNECTIONS.div_ceil(64)];
        for word in 0..self.active.len() {
            let mut bits = self.active[word];
            while bits != 0 {
                let index = word * 64 + bits.trailing_zeros() as usize;
                bits &= bits - 1;
                let flight = &mut self.flights[index];
                if flight.deadline > self.now {
                    continue;
                }
                if flight.retries == MAX_RETRIES {
                    failed[word] |= 1 << (index % 64);
                    continue;
                }
                let segment = &self.segments[flight.head as usize];
                if emit(
                    index,
                    segment.seq,
                    segment.flags,
                    &segment.data[..segment.len as usize],
                ) {
                    flight.retries += 1;
                    flight.rto = (flight.rto * 2).min(MAX_RTO_MS);
                }
                flight.deadline = self.now.saturating_add(flight.rto);
            }
        }
        failed
    }
}
