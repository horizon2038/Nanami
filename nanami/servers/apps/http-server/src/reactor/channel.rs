//! One event loop, bounded callbacks and posted ready connections. Commands
//! own their payload until completion; EAGAIN parks only that connection.
use super::*;
use nanami_client::net::{tcp_channel as wire, NET_SERVICE_RESPONSE_WOULD_BLOCK};
const WAKE_SLOT: Word = 26;
const NONE: usize = usize::MAX;

struct Index {
    buckets: [usize; 256],
    next: [usize; HTTP_CONNECTIONS],
    ids: [Word; HTTP_CONNECTIONS],
    free: [u64; HTTP_CONNECTIONS / 64],
}
impl Index {
    fn new() -> Self {
        Self {
            buckets: [NONE; 256],
            next: [NONE; HTTP_CONNECTIONS],
            ids: [0; HTTP_CONNECTIONS],
            free: [u64::MAX; HTTP_CONNECTIONS / 64],
        }
    }
    fn bucket(id: Word) -> usize {
        id.wrapping_mul(0x9e3779b1) >> 8 & 255
    }
    fn find(&self, id: Word) -> Option<usize> {
        let mut i = self.buckets[Self::bucket(id)];
        while i != NONE {
            if self.ids[i] == id {
                return Some(i);
            }
            i = self.next[i];
        }
        None
    }
    fn acquire(&mut self, id: Word) -> Option<usize> {
        if let Some(i) = self.find(id) {
            return Some(i);
        }
        for (word, bits) in self.free.iter_mut().enumerate() {
            if *bits == 0 {
                continue;
            }
            let bit = bits.trailing_zeros() as usize;
            *bits &= !(1 << bit);
            let i = word * 64 + bit;
            let b = Self::bucket(id);
            self.ids[i] = id;
            self.next[i] = self.buckets[b];
            self.buckets[b] = i;
            return Some(i);
        }
        None
    }
    fn release(&mut self, i: usize) {
        let b = Self::bucket(self.ids[i]);
        let mut current = self.buckets[b];
        let mut previous = NONE;
        while current != NONE {
            if current == i {
                if previous == NONE {
                    self.buckets[b] = self.next[i];
                } else {
                    self.next[previous] = self.next[i];
                }
                self.ids[i] = 0;
                self.free[i / 64] |= 1 << (i % 64);
                return;
            }
            previous = current;
            current = self.next[current];
        }
    }
    fn available(&self) -> usize {
        self.free.iter().map(|n| n.count_ones() as usize).sum()
    }
}
struct Posted {
    entries: [usize; HTTP_CONNECTIONS],
    present: [bool; HTTP_CONNECTIONS],
    head: usize,
    len: usize,
}
impl Posted {
    fn new() -> Self {
        Self {
            entries: [0; HTTP_CONNECTIONS],
            present: [false; HTTP_CONNECTIONS],
            head: 0,
            len: 0,
        }
    }
    fn push(&mut self, i: usize) {
        if !self.present[i] {
            self.entries[(self.head + self.len) % HTTP_CONNECTIONS] = i;
            self.present[i] = true;
            self.len += 1;
        }
    }
    fn pop(&mut self) -> Option<usize> {
        if self.len == 0 {
            return None;
        }
        let i = self.entries[self.head];
        self.head = (self.head + 1) % HTTP_CONNECTIONS;
        self.len -= 1;
        self.present[i] = false;
        Some(i)
    }
}
#[derive(Clone, Copy)]
enum Operation {
    Write {
        index: usize,
        id: Word,
        plan: TxPlan,
    },
    Read {
        id: Word,
        slots: usize,
        serial: u64,
    },
}
#[derive(Clone, Copy)]
struct Pending {
    epoch: u32,
    writable_serial: u64,
    op: Operation,
}
struct Reactor {
    channel: wire::Channel,
    connections: Vec<HttpConnection>,
    index: Index,
    posted: Posted,
    busy: [bool; HTTP_CONNECTIONS],
    blocked: [bool; HTTP_CONNECTIONS],
    pending: [Option<Pending>; wire::CAPACITY],
    epoch: u32,
    may_read: bool,
    read_pending: bool,
    serial: u64,
    writable_serial: u64,
    probe: usize,
    timer_armed: bool,
}
impl Reactor {
    unsafe fn new(channel: wire::Channel) -> Self {
        Self {
            channel,
            connections: (0..HTTP_CONNECTIONS)
                .map(|_| HttpConnection::EMPTY)
                .collect(),
            index: Index::new(),
            posted: Posted::new(),
            busy: [false; HTTP_CONNECTIONS],
            blocked: [false; HTTP_CONNECTIONS],
            pending: [None; wire::CAPACITY],
            epoch: channel.epoch(),
            may_read: true,
            read_pending: false,
            serial: 1,
            writable_serial: 1,
            probe: 0,
            timer_armed: false,
        }
    }
    fn remove(&mut self, i: usize) {
        let was_full = self.index.available() == 0;
        self.index.release(i);
        self.connections[i] = HttpConnection::EMPTY;
        self.blocked[i] = false;
        if was_full {
            // RX might already be ready in net-server while admission was
            // paused. Reopening capacity is itself a reason to resume reads;
            // it must not depend on a second network readiness edge.
            self.may_read = true;
            self.probe = 0;
        }
    }
    fn ready(&mut self, i: usize) {
        if self.connections[i].active
            && self.connections[i].responding
            && !self.busy[i]
            && !self.blocked[i]
        {
            self.posted.push(i);
        }
    }
    fn notification(&mut self, bits: Word) {
        if bits & (1 << 20) != 0 {
            self.may_read = true;
            self.serial = self.serial.wrapping_add(1);
            self.probe = 0;
        }
        if bits & (wire::WRITABLE | nanami_client::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT) != 0 {
            self.writable_serial = self.writable_serial.wrapping_add(1);
            if bits & nanami_client::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT != 0 {
                self.timer_armed = false;
            }
            for i in 0..HTTP_CONNECTIONS {
                if self.blocked[i] {
                    self.blocked[i] = false;
                    self.ready(i);
                }
            }
        }
    }
    unsafe fn cycle(
        &mut self,
        shm: Word,
        cache: &ResponseCache,
    ) -> Result<bool, nanami_runtime::RequestError> {
        if self.channel.failed() {
            return Err(nanami_runtime::RequestError::Protocol);
        }
        let epoch = self.channel.epoch();
        if epoch != self.epoch {
            self.epoch = epoch;
            for i in 0..HTTP_CONNECTIONS {
                if self.index.ids[i] != 0 && !self.busy[i] {
                    self.remove(i);
                }
            }
            self.may_read = true;
            self.serial = self.serial.wrapping_add(1);
            self.probe = 0;
        }
        let mut work = false;
        // Reap results before recycling request storage or advancing HTTP bytes.
        for _ in 0..2 {
            let span = self.channel.completed()?;
            if span.count() == 0 {
                break;
            }
            for n in 0..span.count() {
                let p = span.address() + n * wire::COMMAND_STRIDE;
                let pending = self.pending[span.ticket(n)]
                    .take()
                    .ok_or(nanami_runtime::RequestError::Protocol)?;
                let status = wire::read(p, 4) as Word;
                let result = wire::read(p, 5) as usize;
                let (id, len, flags, opcode) = match pending.op {
                    Operation::Write { id, plan, .. } => (id, plan.len, plan.flags, wire::WRITE),
                    Operation::Read { id, slots, .. } => (id, slots, 0, wire::READ),
                };
                if wire::read(p, 0) as Word != id
                    || wire::read(p, 1) as usize != len
                    || wire::read(p, 2) as Word != flags
                    || wire::read(p, 3) != opcode
                    || wire::read(p, 6) != pending.epoch
                    || wire::read(p, 7) != 0
                    || result > len
                {
                    return Err(nanami_runtime::RequestError::Protocol);
                }
                match pending.op {
                    Operation::Write { index, plan, .. } => {
                        self.busy[index] = false;
                        if pending.epoch != self.epoch {
                            self.remove(index);
                            continue;
                        }
                        if status == 0 {
                            match commit_tx(cache, &mut self.connections[index], plan, result) {
                                Ok(_) => {}
                                Err(nanami_runtime::RequestError::Status(
                                    NET_SERVICE_RESPONSE_WOULD_BLOCK,
                                )) => {
                                    self.blocked[index] = pending.writable_serial == self.writable_serial;
                                }
                                Err(e) => return Err(e),
                            }
                        } else {
                            if result != 0 {
                                return Err(nanami_runtime::RequestError::Protocol);
                            }
                            if status == NET_SERVICE_RESPONSE_WOULD_BLOCK {
                                self.blocked[index] = pending.writable_serial == self.writable_serial;
                            } else {
                                self.connections[index].active = false;
                            }
                        }
                        if !self.connections[index].active {
                            self.remove(index);
                        } else {
                            self.ready(index);
                        }
                    }
                    Operation::Read { id, slots, serial } => {
                        self.read_pending = false;
                        if id != 0 {
                            if let Some(i) = self.index.find(id) {
                                self.busy[i] = false;
                                if pending.epoch != self.epoch {
                                    self.remove(i);
                                } else {
                                    self.ready(i);
                                }
                            }
                        }
                        if pending.epoch == self.epoch {
                            if status != 0 && status != NET_SERVICE_RESPONSE_WOULD_BLOCK {
                                return Err(nanami_runtime::RequestError::Protocol);
                            }
                            if id == 0 && status == 0 && result < slots && self.serial == serial {
                                self.may_read = false;
                            }
                        }
                    }
                }
            }
            self.channel.reclaim(span, span.count())?;
            work = true;
        }
        // Drain published receive records before advertising new capacity.
        for _ in 0..2 {
            let span = self.channel.data.readable()?;
            if span.count() == 0 {
                break;
            }
            for n in 0..span.count() {
                let p = span.address() + n * wire::DATA_STRIDE;
                let id = wire::read(p, 0) as Word;
                let len = wire::read(p, 1) as usize;
                let fin = wire::read(p, 2);
                if id == 0 || len > wire::PAYLOAD_MAX || fin > 1 || (fin != 0 && len != 0) {
                    return Err(nanami_runtime::RequestError::Protocol);
                }
                if wire::read(p, 3) != self.epoch || fin != 0 {
                    continue;
                }
                let i = self
                    .index
                    .acquire(id)
                    .ok_or(nanami_runtime::RequestError::Protocol)?;
                let bytes = core::slice::from_raw_parts((p + wire::DATA_HEADER) as *const u8, len);
                ingest_at(&mut self.connections[i], id, bytes, cache);
                self.ready(i);
            }
            self.channel.data.consume(span, span.count())?;
            work = true;
        }
        let mut submitted = false;
        for _ in 0..2 {
            let span = self.channel.writable()?;
            if span.count() == 0 {
                break;
            }
            let mut count = 0;
            while count < span.count() {
                let Some(i) = self.posted.pop() else {
                    break;
                };
                if self.busy[i] || self.blocked[i] || self.index.ids[i] == 0 {
                    continue;
                }
                let p = span.address() + count * wire::COMMAND_STRIDE;
                if let Some(plan) = stage_tx(
                    shm,
                    p + wire::COMMAND_HEADER - shm,
                    wire::PAYLOAD_MAX,
                    cache,
                    &mut self.connections[i],
                ) {
                    let id = self.connections[i].connection_id;
                    let pending = Pending {
                        epoch: self.epoch,
                        writable_serial: self.writable_serial,
                        op: Operation::Write { index: i, id, plan },
                    };
                    self.submit(p, span.ticket(count), pending);
                    self.busy[i] = true;
                    count += 1;
                } else if !self.connections[i].active {
                    self.remove(i);
                }
            }
            if count < span.count() && self.may_read && !self.read_pending {
                let slots = self.index.available().min(wire::CAPACITY);
                let filter = if slots == 0 {
                    let mut found = None;
                    while self.probe < HTTP_CONNECTIONS {
                        let i = self.probe;
                        self.probe += 1;
                        if self.index.ids[i] != 0
                            && !self.connections[i].responding
                            && !self.busy[i]
                        {
                            found = Some(i);
                            break;
                        }
                    }
                    found
                } else {
                    None
                };
                if slots != 0 || filter.is_some() {
                    let id = filter.map_or(0, |i| self.index.ids[i]);
                    let slots = slots.max(1);
                    let pending = Pending {
                        epoch: self.epoch,
                        writable_serial: self.writable_serial,
                        op: Operation::Read {
                            id,
                            slots,
                            serial: self.serial,
                        },
                    };
                    self.submit(
                        span.address() + count * wire::COMMAND_STRIDE,
                        span.ticket(count),
                        pending,
                    );
                    if let Some(i) = filter {
                        self.busy[i] = true;
                    }
                    self.read_pending = true;
                    count += 1;
                } else if self.probe == HTTP_CONNECTIONS {
                    self.may_read = false;
                }
            }
            self.channel.submit(span, count)?;
            submitted |= count != 0;
            if count < span.count() {
                break;
            }
        }
        if submitted {
            nanami_runtime::net_profile::measure(nanami_runtime::net_profile::Stage::HttpNotify,
                || nanami_runtime::ipc::notification_notify(nanami_runtime::ipc::process_slot_descriptor(WAKE_SLOT)))?;
        }
        Ok(work || submitted)
    }
    unsafe fn submit(&mut self, p: usize, ticket: usize, pending: Pending) {
        let (id, len, flags, op) = match pending.op {
            Operation::Write { id, plan, .. } => (id, plan.len, plan.flags, wire::WRITE),
            Operation::Read { id, slots, .. } => (id, slots, 0, wire::READ),
        };
        for (i, value) in [
            id as u32,
            len as u32,
            flags as u32,
            op,
            0,
            0,
            pending.epoch,
            0,
        ]
        .iter()
        .enumerate()
        {
            wire::write(p, i, *value);
        }
        self.pending[ticket] = Some(pending);
    }
}

pub(super) fn run(
    port: Word,
    network_pid: Word,
    timer: Word,
    notification: Word,
    shm: Word,
    size: Word,
    cache: ResponseCache,
) -> nanami_runtime::NanamiResult {
    nanami_runtime::request_notification_port_copy(
        network_pid,
        nanami_runtime::PROCESS_SLOT_NOTIFICATION,
        WAKE_SLOT,
        wire::WORK,
    )?;
    let (status, version, capacity) = nanami_client::net::net_service_control_ex(
        port,
        nanami_client::net::NET_SERVICE_CONTROL_ENABLE_TCP_CHANNEL,
        wire::VERSION,
        nanami_runtime::PROCESS_SLOT_NOTIFICATION,
    )?;
    if status != 0 {
        return Err(nanami_runtime::RequestError::Status(status).into());
    }
    if version != wire::VERSION || capacity != wire::CAPACITY {
        return Err(nanami_runtime::RequestError::Protocol.into());
    }
    let channel = unsafe { wire::Channel::at(shm, size)? };
    let mut reactor = unsafe { Reactor::new(channel) };
    nanami_runtime::println!("[http-server] transport=tcp-channel");
    loop {
        let bits = nanami_runtime::net_profile::measure(nanami_runtime::net_profile::Stage::HttpPoll,
            || nanami_runtime::ipc::notification_poll(notification))?;
        reactor.notification(bits);
        let work = nanami_runtime::net_profile::measure(
            nanami_runtime::net_profile::Stage::HttpCycle,
            || unsafe { reactor.cycle(shm, &cache) },
        )?;
        if !reactor.timer_armed && reactor.blocked.iter().any(|b| *b) {
            nanami_client::timer::timer_service_sleep_async_on_notification_milliseconds(
                timer,
                10,
                nanami_runtime::PROCESS_SLOT_NOTIFICATION,
            )?;
            reactor.timer_armed = true;
        }
        if !work {
            let bits = nanami_runtime::net_profile::measure(
                nanami_runtime::net_profile::Stage::HttpWait,
                || nanami_runtime::ipc::notification_wait(notification),
            )?;
            reactor.notification(bits);
        }
    }
}

#[cfg(test)]
#[path = "../../../net-server/src/app/tcp_channel/queue.rs"]
mod provider;
#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        alloc::{alloc_zeroed, dealloc, Layout},
        collections::VecDeque,
    };
    struct Memory(*mut u8);
    impl Drop for Memory {
        fn drop(&mut self) {
            unsafe {
                dealloc(
                    self.0,
                    Layout::from_size_align(wire::SHM_BYTES, 4096).unwrap(),
                );
            }
        }
    }
    struct Io {
        base: Word,
        incoming: VecDeque<(Word, Vec<u8>, bool)>,
        sent: Vec<(Word, Vec<u8>, Word)>,
        blocked: Vec<Word>,
        limit: usize,
    }
    impl provider::Io for Io {
        fn begin(&mut self) {}
        fn finish(&mut self) -> Result<(), nanami_runtime::RequestError> {
            Ok(())
        }
        fn send(&mut self, id: Word, offset: Word, len: Word, flags: Word) -> (Word, Word) {
            if self.blocked.contains(&id) {
                return (NET_SERVICE_RESPONSE_WOULD_BLOCK, 0);
            }
            let n = len.min(self.limit);
            let flags = if n < len {
                flags & !TCP_FLAG_FIN
            } else {
                flags
            };
            self.sent.push((
                id,
                unsafe {
                    std::slice::from_raw_parts((self.base + offset) as *const u8, n).to_vec()
                },
                flags,
            ));
            (0, n)
        }
        fn receive(&mut self, id: Word, _: Word, p: Word) -> (Word, Word, Word, bool) {
            let Some(i) = self.incoming.iter().position(|r| id == 0 || r.0 == id) else {
                return (0, 0, 0, false);
            };
            let (id, data, fin) = self.incoming.remove(i).unwrap();
            unsafe {
                ptr::copy_nonoverlapping(data.as_ptr(), (self.base + p) as *mut u8, data.len());
            }
            (0, data.len(), id, fin)
        }
        fn writable(&self, id: Word) -> bool {
            !self.blocked.contains(&id)
        }
        fn notify(&mut self, _: Word) -> Result<(), nanami_runtime::RequestError> {
            Ok(())
        }
    }
    fn setup() -> (Memory, Reactor, provider::State, Io) {
        let p = unsafe { alloc_zeroed(Layout::from_size_align(wire::SHM_BYTES, 4096).unwrap()) };
        assert!(!p.is_null());
        let mem = Memory(p);
        let mut provider = provider::State::EMPTY;
        unsafe {
            provider
                .enable(p as Word, wire::SHM_BYTES, wire::COMPLETE, wire::WRITABLE)
                .unwrap();
        }
        let channel = unsafe { wire::Channel::at(p as Word, wire::SHM_BYTES).unwrap() };
        let r = unsafe { Reactor::new(channel) };
        let io = Io {
            base: p as Word,
            incoming: VecDeque::new(),
            sent: Vec::new(),
            blocked: Vec::new(),
            limit: usize::MAX,
        };
        (mem, r, provider, io)
    }
    fn step(r: &mut Reactor, p: &mut provider::State, io: &mut Io, cache: &ResponseCache) -> bool {
        let work = unsafe { r.cycle(io.base, cache).unwrap() };
        p.pump(io).unwrap();
        work
    }
    #[test]
    fn no_keepalive_drains_without_packet_rpc_and_empty_completion_does_not_spin() {
        let (_mem, mut r, mut p, mut io) = setup();
        let cache = build_response_cache();
        for id in 1..=100 {
            io.incoming
                .push_back((id, b"GET / HTTP/1.0\r\n\r\n".to_vec(), false));
        }
        for _ in 0..40 {
            step(&mut r, &mut p, &mut io, &cache);
        }
        assert_eq!(io.sent.len(), 100);
        assert!(io
            .sent
            .iter()
            .all(|(_, data, flags)| data == b"headerbody" && flags & TCP_FLAG_FIN != 0));
        assert_eq!(r.index.available(), HTTP_CONNECTIONS);
        assert!(!step(&mut r, &mut p, &mut io, &cache));
    }
    #[test]
    fn blocked_writer_parks_while_other_requests_finish_then_resumes_on_credit() {
        let (_mem, mut r, mut p, mut io) = setup();
        let cache = build_response_cache();
        io.blocked.push(1);
        for id in 1..=2 {
            io.incoming
                .push_back((id, b"GET / HTTP/1.0\r\n\r\n".to_vec(), false));
        }
        for _ in 0..8 {
            step(&mut r, &mut p, &mut io, &cache);
        }
        assert_eq!(io.sent.len(), 1);
        assert_eq!(io.sent[0].0, 2);
        for _ in 0..8 {
            assert!(!step(&mut r, &mut p, &mut io, &cache));
        }
        io.blocked.clear();
        r.notification(wire::WRITABLE);
        for _ in 0..4 {
            step(&mut r, &mut p, &mut io, &cache);
        }
        assert_eq!(io.sent.len(), 2);
        assert_eq!(io.sent[1].0, 1);
    }
    #[test]
    fn accepted_prefix_is_not_replayed_and_fin_is_sent_once() {
        let (_mem, mut r, mut p, mut io) = setup();
        let cache = build_response_cache();
        io.limit = 3;
        io.incoming
            .push_back((1, b"GET / HTTP/1.0\r\n\r\n".to_vec(), false));
        for _ in 0..16 {
            step(&mut r, &mut p, &mut io, &cache);
        }
        assert_eq!(
            io.sent.iter().flat_map(|r| r.1.clone()).collect::<Vec<_>>(),
            b"headerbody"
        );
        assert_eq!(
            io.sent.iter().filter(|r| r.2 & TCP_FLAG_FIN != 0).count(),
            1
        );
    }
    #[test]
    fn full_table_partial_headers_use_filtered_reads_without_admitting_unknown_streams() {
        let (_mem, mut r, mut p, mut io) = setup();
        let cache = build_response_cache();
        for id in 1..=HTTP_CONNECTIONS {
            io.incoming
                .push_back((id, b"GET / HTTP/1.0\r\n".to_vec(), false));
        }
        for _ in 0..12 {
            step(&mut r, &mut p, &mut io, &cache);
        }
        assert_eq!(r.index.available(), 0);
        io.incoming
            .push_back((9000, b"GET / HTTP/1.0\r\n\r\n".to_vec(), false));
        for id in 1..=HTTP_CONNECTIONS {
            io.incoming.push_back((id, b"\r\n".to_vec(), false));
        }
        r.notification(1 << 20);
        for _ in 0..400 {
            step(&mut r, &mut p, &mut io, &cache);
        }
        assert_eq!(io.sent.len(), HTTP_CONNECTIONS + 1);
        assert!(io.incoming.is_empty());
    }
    #[test]
    fn configuration_reset_drops_stale_write_without_reusing_inflight_slot() {
        let (_mem, mut r, mut p, mut io) = setup();
        let cache = build_response_cache();
        io.incoming
            .push_back((1, b"GET / HTTP/1.0\r\n\r\n".to_vec(), false));
        step(&mut r, &mut p, &mut io, &cache);
        unsafe {
            r.cycle(io.base, &cache).unwrap();
        }
        p.reset_configuration();
        unsafe {
            r.cycle(io.base, &cache).unwrap();
        }
        assert!(r.index.find(1).is_some());
        p.pump(&mut io).unwrap();
        for _ in 0..4 {
            step(&mut r, &mut p, &mut io, &cache);
        }
        assert!(io.sent.is_empty());
        assert_eq!(r.index.available(), HTTP_CONNECTIONS);
    }
    #[test]
    fn readiness_arriving_after_empty_read_submission_is_not_lost() {
        let (_mem, mut r, mut p, mut io) = setup();
        let cache = build_response_cache();
        step(&mut r, &mut p, &mut io, &cache);
        r.notification(1 << 20);
        io.incoming
            .push_back((9, b"GET / HTTP/1.0\r\n\r\n".to_vec(), false));
        for _ in 0..8 {
            step(&mut r, &mut p, &mut io, &cache);
        }
        assert_eq!(io.sent.len(), 1);
    }
    #[test]
    fn write_credit_arriving_before_completion_does_not_park_the_stream() {
        let (_mem, mut r, mut p, mut io) = setup();
        let cache = build_response_cache();
        io.blocked.push(1);
        io.incoming.push_back((1, b"GET / HTTP/1.0\r\n\r\n".to_vec(), false));
        step(&mut r, &mut p, &mut io, &cache);
        step(&mut r, &mut p, &mut io, &cache);
        // Provider has published AGAIN; the NIC returns credit before the
        // application reaps it. Coalesced badges must not lose this edge.
        io.blocked.clear();
        r.notification(wire::WRITABLE);
        for _ in 0..4 { step(&mut r, &mut p, &mut io, &cache); }
        assert_eq!(io.sent.len(), 1);
        assert!(!r.blocked.iter().any(|n| *n));
    }
    #[test]
    fn reopening_full_admission_drains_preexisting_rx_without_another_edge() {
        let (_mem, mut r, mut p, mut io) = setup();
        let cache = build_response_cache();
        for id in 1..=HTTP_CONNECTIONS {
            let i = r.index.acquire(id).unwrap();
            ingest_at(&mut r.connections[i], id, b"GET / HTTP/1.0\r\n\r\n", &cache);
            r.blocked[i] = true;
        }
        io.incoming.push_back((9000, b"GET / HTTP/1.0\r\n\r\n".to_vec(), false));
        step(&mut r, &mut p, &mut io, &cache);
        assert!(!r.may_read);
        r.notification(wire::WRITABLE);
        for _ in 0..16 { step(&mut r, &mut p, &mut io, &cache); }
        assert!(io.incoming.is_empty());
        assert_eq!(io.sent.len(), HTTP_CONNECTIONS + 1);
    }
    #[test]
    fn eof_after_staging_keepalive_write_posts_separate_fin() {
        let mut conn = HttpConnection {
            active: true,
            connection_id: 7,
            responding: true,
            keep_alive: true,
            ..HttpConnection::EMPTY
        };
        let cache = build_response_cache();
        let mut data = [0u8; 1460];
        let plan = stage_tx(data.as_mut_ptr() as Word, 0, 1460, &cache, &mut conn).unwrap();
        assert_eq!(plan.flags & TCP_FLAG_FIN, 0);
        finish_peer_close(&mut conn, 7);
        commit_tx(&cache, &mut conn, plan, plan.len).unwrap();
        assert!(conn.active && conn.close_only && conn.responding);
        let fin = stage_tx(data.as_mut_ptr() as Word, 0, 1460, &cache, &mut conn).unwrap();
        assert_eq!((fin.len, fin.flags), (0, TCP_FLAG_ACK | TCP_FLAG_FIN));
        commit_tx(&cache, &mut conn, fin, 0).unwrap();
        assert!(!conn.active);
    }
}
