//! Bounded per-port FIFOs. The packet buffers live in the service's BSS.
//! Looking up a socket must never rotate packets queued for other ports.
use super::{Word, CLIENT_SESSION_MAX, UDP_PAYLOAD_MAX};

const PORTS_PER_CLIENT: usize = 64;
const PORTS: usize = CLIENT_SESSION_MAX * PORTS_PER_CLIENT;
// Keep room for one datagram on every port, even while a bulk transfer
// consumes the entire shared allowance.
const BURST: usize = 128;
pub(super) const CAPACITY: usize = PORTS + BURST;
const NONE: usize = CAPACITY;

pub(super) struct Datagram {
    next: usize,
    pub src_ip: [u8; 4],
    pub dst_ip: [u8; 4],
    pub src_port: u16,
    pub dst_port: u16,
    len: usize,
    payload: [u8; UDP_PAYLOAD_MAX],
}

impl Datagram {
    pub const EMPTY: Self = Self {
        next: 0,
        src_ip: [0; 4],
        dst_ip: [0; 4],
        src_port: 0,
        dst_port: 0,
        len: 0,
        payload: [0; UDP_PAYLOAD_MAX],
    };

    pub fn bytes(&self) -> &[u8] {
        &self.payload[..self.len]
    }
}

#[derive(Clone, Copy)]
struct Binding {
    owner: Word,
    port: u16,
    first: usize,
    last: usize,
}

impl Binding {
    const EMPTY: Self = Self {
        owner: 0,
        port: 0,
        first: NONE,
        last: NONE,
    };
}

pub(super) struct Queue<'a> {
    bindings: [Binding; PORTS],
    end: usize,
    buffers: &'a mut [Datagram; CAPACITY],
    free: usize,
    nonempty: usize,
    pub count: usize,
}

impl<'a> Queue<'a> {
    pub fn new(buffers: &'a mut [Datagram; CAPACITY]) -> Self {
        for (index, buffer) in buffers.iter_mut().enumerate() {
            buffer.next = index + 1;
        }
        Self {
            bindings: [Binding::EMPTY; PORTS],
            end: 0,
            buffers,
            free: 0,
            nonempty: 0,
            count: 0,
        }
    }

    pub fn bind(&mut self, owner: Word, port: u16) -> bool {
        if port == 0 || owner == 0 {
            return false;
        }
        let mut index = self.end;
        let mut used = 0;
        for (i, binding) in self.bindings[..self.end].iter().enumerate() {
            if binding.port == port {
                return binding.owner == owner;
            }
            if binding.owner == owner {
                used += 1;
            } else if binding.port == 0 && index == self.end {
                index = i;
            }
        }
        if used >= PORTS_PER_CLIENT || index == PORTS {
            return false;
        }
        self.bindings[index] = Binding {
            owner,
            port,
            ..Binding::EMPTY
        };
        self.end = self.end.max(index + 1);
        true
    }

    fn find(&self, owner: Word, port: u16) -> Option<usize> {
        // Port zero in the legacy receive operation selects the first
        // binding, even if some other socket already has data.
        self.bindings[..self.end]
            .iter()
            .position(|b| b.owner == owner && b.port != 0 && (port == 0 || b.port == port))
    }

    pub fn readable(&self, owner: Word, port: Word) -> bool {
        u16::try_from(port)
            .ok()
            .and_then(|p| self.find(owner, p))
            .is_some_and(|index| self.bindings[index].first != NONE)
    }

    pub fn push(
        &mut self,
        src_ip: [u8; 4],
        dst_ip: [u8; 4],
        src_port: u16,
        dst_port: u16,
        payload: &[u8],
    ) -> bool {
        if dst_port == 0 || payload.len() > UDP_PAYLOAD_MAX {
            return false;
        }
        let Some(binding) = self.bindings[..self.end]
            .iter_mut()
            .find(|b| b.port == dst_port)
        else {
            return false;
        };
        if binding.first != NONE && self.count - self.nonempty >= BURST {
            return false;
        }
        // Each nonempty FIFO accounts for one reserved slot. A new FIFO
        // therefore always has a free slot, even at the shared limit.
        let index = self.free;
        let entry = &mut self.buffers[index];
        self.free = entry.next;
        entry.next = NONE;
        entry.src_ip = src_ip;
        entry.dst_ip = dst_ip;
        entry.src_port = src_port;
        entry.dst_port = dst_port;
        entry.len = payload.len();
        entry.payload[..payload.len()].copy_from_slice(payload);
        if binding.first == NONE {
            binding.first = index;
            self.nonempty += 1;
        } else {
            self.buffers[binding.last].next = index;
        }
        binding.last = index;
        self.count += 1;
        true
    }

    fn pop(&mut self, index: usize) -> Option<&Datagram> {
        let binding = &mut self.bindings[index];
        let first = binding.first;
        let packet = self.buffers.get_mut(first)?;
        binding.first = packet.next;
        if binding.first == NONE {
            binding.last = NONE;
            self.nonempty -= 1;
        }
        self.count -= 1;
        packet.next = self.free;
        self.free = first;
        // The exclusive borrow prevents reuse until the caller finishes
        // copying the requested bytes into the client's transfer window.
        Some(packet)
    }

    pub fn pop_for(&mut self, owner: Word, port: u16) -> Option<&Datagram> {
        let index = self.find(owner, port)?;
        self.pop(index)
    }

    fn remove(&mut self, index: usize) {
        while self.pop(index).is_some() {}
        self.bindings[index] = Binding::EMPTY;
        while self.end != 0 && self.bindings[self.end - 1].port == 0 {
            self.end -= 1;
        }
    }

    pub fn unbind(&mut self, owner: Word, port: u16) -> bool {
        if port == 0 {
            return false;
        }
        let Some(index) = self.find(owner, port) else {
            return false;
        };
        self.remove(index);
        true
    }

    pub fn remove_owner(&mut self, owner: Word) {
        for index in 0..self.end {
            if self.bindings[index].owner == owner {
                self.remove(index);
            }
        }
    }

    pub fn clear_pending(&mut self) {
        for index in 0..self.end {
            while self.pop(index).is_some() {}
        }
    }
}
