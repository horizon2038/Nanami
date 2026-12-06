use super::*;

const REORDER_RANGES: usize = 4;
const _: () = assert!(4 + REORDER_RANGES * 8 <= TCP_OPTIONS_MAX);

#[derive(Clone, Copy)]
struct Range {
    start: u16,
    end: u16,
}

impl Range {
    const EMPTY: Self = Self { start: 0, end: 0 };
}

fn append_range(ranges: &mut [Range; REORDER_RANGES + 1], count: &mut usize, range: Range) {
    if *count != 0 && ranges[*count - 1].end >= range.start {
        ranges[*count - 1].end = ranges[*count - 1].end.max(range.end);
    } else {
        ranges[*count] = range;
        *count += 1;
    }
}

// Each live connection owns the capacity it advertises. A slow reader must
// not consume another connection's receive credit (or stop the NIC/ARP pump).
pub(super) struct TcpRxBuffer {
    data: [u8; TCP_RX_CAPACITY],
    head: usize,
    len: usize,
    window: u16,
    eof: bool,
    // Offsets from the contiguous tail, not an extra payload queue. Read-side
    // consumption leaves that tail unchanged; only ACK progress shifts ranges.
    ranges: [Range; REORDER_RANGES],
    reordered: usize,
    recent: u16,
}

impl TcpRxBuffer {
    pub(super) const EMPTY: Self = Self {
        data: [0; TCP_RX_CAPACITY],
        head: 0,
        len: 0,
        window: 0,
        eof: false,
        ranges: [Range::EMPTY; REORDER_RANGES],
        reordered: 0,
        recent: 0,
    };

    fn write(&mut self, offset: usize, payload: &[u8]) {
        let tail = (self.head + self.len + offset) % TCP_RX_CAPACITY;
        let first = min(payload.len(), TCP_RX_CAPACITY - tail);
        self.data[tail..tail + first].copy_from_slice(&payload[..first]);
        self.data[..payload.len() - first].copy_from_slice(&payload[first..]);
    }
}

pub(super) struct TcpRxQueue {
    buffers: &'static mut [TcpRxBuffer; TCP_MAX_CONNECTIONS],
    ready: [usize; TCP_MAX_CONNECTIONS],
    head: usize,
    pub(super) count: usize,
}

impl TcpRxQueue {
    pub(super) fn new(buffers: &'static mut [TcpRxBuffer; TCP_MAX_CONNECTIONS]) -> Self {
        for buffer in buffers.iter_mut() {
            buffer.window = TCP_RX_CAPACITY as u16;
        }
        Self {
            buffers,
            ready: [0; TCP_MAX_CONNECTIONS],
            head: 0,
            count: 0,
        }
    }

    pub(super) fn window(&self, index: usize) -> u16 {
        self.buffers[index].window
    }

    pub(super) fn readable(&self, index: usize) -> bool {
        self.buffers[index].len != 0
    }

    // Report only retained bytes, with the most recently received block first
    // (RFC 2018). Offsets share the receive ring's contiguous sequence tail.
    pub(super) fn sack_options(
        &self,
        index: usize,
        ack: u32,
        options: &mut [u8; TCP_OPTIONS_MAX],
    ) -> usize {
        let buffer = &self.buffers[index];
        let ranges = &buffer.ranges[..buffer.reordered];
        if ranges.is_empty() {
            return 0;
        }
        let first = ranges
            .iter()
            .position(|range| range.start <= buffer.recent && buffer.recent < range.end)
            .unwrap_or(0);
        let length = 4 + ranges.len() * 8;
        options[..4].copy_from_slice(&[1, 1, 5, (length - 2) as u8]);
        for (slot, range) in core::iter::once(&ranges[first])
            .chain(
                ranges.iter().enumerate()
                    .filter_map(|(i, range)| (i != first).then_some(range)),
            )
            .enumerate()
        {
            let offset = 4 + slot * 8;
            write_u32_be(
                &mut options[offset..offset + 4], ack.wrapping_add(range.start as u32),
            );
            write_u32_be(
                &mut options[offset + 4..offset + 8], ack.wrapping_add(range.end as u32),
            );
        }
        length
    }

    pub(super) fn push(&mut self, index: usize, offset: usize, payload: &[u8]) -> usize {
        let buffer = &mut self.buffers[index];
        if buffer.eof || offset >= buffer.window as usize {
            return 0;
        }
        let len = min(payload.len(), buffer.window as usize - offset);
        if len == 0 {
            return 0;
        }
        // Ordinary ordered traffic does not need interval merging or copies
        // of reorder metadata. Keep the existing one-copy receive path.
        if offset == 0 && buffer.reordered == 0 {
            buffer.write(0, &payload[..len]);
            if buffer.len == 0 {
                self.ready[(self.head + self.count) % TCP_MAX_CONNECTIONS] = index;
                self.count += 1;
            }
            buffer.len += len;
            buffer.window -= len as u16;
            return len;
        }
        let incoming = Range {
            start: offset as u16,
            end: (offset + len) as u16,
        };
        let previous = buffer.ranges;
        let mut ranges = [Range::EMPTY; REORDER_RANGES + 1];
        let mut count = 0;
        let mut inserted = false;
        for &range in &previous[..buffer.reordered] {
            if !inserted && incoming.start <= range.start {
                append_range(&mut ranges, &mut count, incoming);
                inserted = true;
            }
            append_range(&mut ranges, &mut count, range);
        }
        if !inserted {
            append_range(&mut ranges, &mut count, incoming);
        }
        let advanced = if ranges[0].start == 0 {
            ranges[0].end as usize
        } else {
            0
        };
        let consumed = usize::from(advanced != 0);
        if count - consumed > REORDER_RANGES {
            return 0;
        }
        // Preserve the first received copy of overlapping bytes. Only holes
        // are written, and a rejected range never modifies buffered data.
        let end = offset + len;
        let mut cursor = offset;
        for range in &previous[..buffer.reordered] {
            if range.start as usize >= end {
                break;
            }
            let next = min(range.start as usize, end);
            if cursor < next {
                buffer.write(cursor, &payload[cursor - offset..next - offset]);
            }
            cursor = cursor.max(range.end as usize);
        }
        if cursor < end {
            buffer.write(cursor, &payload[cursor - offset..len]);
        }
        if buffer.len == 0 && advanced != 0 {
            self.ready[(self.head + self.count) % TCP_MAX_CONNECTIONS] = index;
            self.count += 1;
        }
        buffer.len += advanced;
        buffer.window -= advanced as u16;
        buffer.reordered = count - consumed;
        buffer.recent = if end > advanced {
            (end - advanced - 1) as u16
        } else {
            buffer.recent.saturating_sub(advanced as u16)
        };
        for (target, range) in buffer.ranges.iter_mut().zip(&ranges[consumed..count]) {
            *target = Range {
                start: range.start - advanced as u16,
                end: range.end - advanced as u16,
            };
        }
        advanced
    }

    pub(super) fn mark_eof(&mut self, index: usize) {
        let buffer = &mut self.buffers[index];
        if !buffer.eof && buffer.len == 0 {
            self.ready[(self.head + self.count) % TCP_MAX_CONNECTIONS] = index;
            self.count += 1;
        }
        buffer.eof = true;
    }

    // Rotate indices, not packet-sized entries. Keep unread stream bytes and
    // return whether enough space opened to advertise a new window (SWS avoidance).
    pub(super) fn read_for(
        &mut self,
        connections: &[TcpConnection],
        owner_id: Word,
        connection_id: Word,
        dst: &mut [u8],
    ) -> Option<(usize, usize, bool)> {
        if dst.is_empty() {
            return None;
        }
        for _ in 0..self.count {
            let index = self.ready[self.head];
            self.head = (self.head + 1) % TCP_MAX_CONNECTIONS;
            self.count -= 1;
            let conn = &connections[index];
            let matches = conn.owner_id == owner_id
                && (connection_id == 0 || conn.connection_id == connection_id);
            let buffer = &mut self.buffers[index];
            let mut len = 0;
            let mut window_updated = false;
            if matches {
                len = min(dst.len(), buffer.len);
                let first = min(len, TCP_RX_CAPACITY - buffer.head);
                dst[..first].copy_from_slice(&buffer.data[buffer.head..buffer.head + first]);
                dst[first..len].copy_from_slice(&buffer.data[..len - first]);
                buffer.head = (buffer.head + len) % TCP_RX_CAPACITY;
                buffer.len -= len;
                let free = TCP_RX_CAPACITY - buffer.len;
                if free - buffer.window as usize >= min(TCP_RX_CAPACITY / 2, TCP_PAYLOAD_MAX) {
                    buffer.window = free as u16;
                    window_updated = true;
                }
                // Multiplexed reads consume EOF once. Explicit connection
                // reads retain EOF, so another reader can still observe it.
                if len == 0 && connection_id == 0 {
                    buffer.eof = false;
                }
            }
            if buffer.len != 0 || buffer.eof {
                self.ready[(self.head + self.count) % TCP_MAX_CONNECTIONS] = index;
                self.count += 1;
            }
            if matches {
                return Some((index, len, window_updated));
            }
        }
        None
    }

    pub(super) fn reset(&mut self, index: usize) {
        let buffer = &mut self.buffers[index];
        if buffer.len != 0 || buffer.eof {
            for _ in 0..self.count {
                let queued = self.ready[self.head];
                self.head = (self.head + 1) % TCP_MAX_CONNECTIONS;
                self.count -= 1;
                if queued != index {
                    self.ready[(self.head + self.count) % TCP_MAX_CONNECTIONS] = queued;
                    self.count += 1;
                }
            }
        }
        // Bytes outside len are never exposed, so no packet-sized clearing.
        buffer.head = 0;
        buffer.len = 0;
        buffer.window = TCP_RX_CAPACITY as u16;
        buffer.eof = false;
        buffer.reordered = 0;
        buffer.recent = 0;
    }
    pub(super) fn consume_channel_eof(&mut self, index: usize) {
        if self.buffers[index].len == 0 && self.buffers[index].eof {
            self.reset(index);
        }
    }
}

pub(super) fn handle_tcp_recv_request(
    runtime: &mut NetRuntime,
    request: nanami_runtime::ipc::ServiceRequest,
    stats: &mut NetStats,
) -> (Word, Word, Word) {
    let Some(session) = session_for(runtime, request.identifier) else {
        return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    };
    let meta_offset = request.arg0;
    let payload_offset = request.arg1;
    let max_len = min(request.arg2, TCP_RX_CAPACITY);
    if meta_offset > session.shm_size
        || TCP_RX_META_LEN > session.shm_size - meta_offset
        || payload_offset > session.shm_size
        || max_len > session.shm_size - payload_offset
    {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    if max_len == 0 {
        return (nanami_runtime::OS_RESPONSE_OK, 0, 0);
    }
    let payload = unsafe {
        core::slice::from_raw_parts_mut((session.shm_local + payload_offset) as *mut u8, max_len)
    };
    if let Some((index, len, window_updated)) = runtime.tcp_rx.read_for(
        &runtime.tcp_connections,
        request.identifier,
        request.arg3,
        payload,
    ) {
        let conn = runtime.tcp_connections[index];
        if len == 0 && request.arg3 == 0 {
            runtime.tcp_connections[index].eof_pending = false;
        }
        unsafe {
            let meta = core::slice::from_raw_parts_mut(
                (session.shm_local + meta_offset) as *mut u8,
                TCP_RX_META_LEN,
            );
            meta[..4].copy_from_slice(&conn.peer_ip);
            write_u16_be(&mut meta[4..6], conn.peer_port);
            write_u16_be(&mut meta[6..8], len as u16);
            write_u32_be(&mut meta[8..12], conn.connection_id as u32);
        }
        if window_updated {
            if let Some(mac) = arp_lookup(runtime, next_hop_ip(runtime, conn.peer_ip)) {
                tcp::emit_ack(runtime, stats, index, mac);
            }
            // If ARP or this ACK is lost, the peer's zero-window probe receives
            // the current window as well; it is not dependent on new app TX.
        }
        return (nanami_runtime::OS_RESPONSE_OK, len, conn.connection_id);
    }
    // All first-time EOFs are indexed in the ready queue, alongside payload.
    // Only explicit reads of an already-consumed EOF need the O(1) ID lookup.
    if request.arg3 != 0 {
        if let Some(index) = active_tcp_connection_index(runtime, request.identifier, request.arg3)
        {
            let conn = &runtime.tcp_connections[index];
            if conn.state == TCP_STATE_CLOSE_WAIT {
                return (nanami_runtime::OS_RESPONSE_OK, 0, conn.connection_id);
            }
        }
    }
    (nanami_runtime::OS_RESPONSE_OK, 0, 0)
}
