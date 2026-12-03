//! Bounded, nonblocking command callbacks. A stalled write completes AGAIN;
//! unrelated reads/writes still run, and only stalled IDs await writability.
use nanami_client::net::{tcp_channel::*, NET_SERVICE_RESPONSE_WOULD_BLOCK};
use nanami_runtime::{RequestError, Word};

pub trait Io {
    fn begin(&mut self);
    fn finish(&mut self) -> Result<(), RequestError>;
    fn send(&mut self, id: Word, offset: Word, bytes: Word, flags: Word) -> (Word, Word);
    fn receive(&mut self, id: Word, meta: Word, payload: Word) -> (Word, Word, Word, bool);
    fn writable(&self, id: Word) -> bool;
    fn notify(&mut self, descriptor: Word) -> Result<(), RequestError>;
}
#[derive(Clone, Copy, Default)]
struct Command {
    id: u32,
    len: u32,
    flags: u32,
    op: u32,
    epoch: u32,
}
pub struct State {
    channel: Option<Channel>,
    base: usize,
    completion: Word,
    writable: Word,
    faulted: bool,
    blocked: [Word; CAPACITY],
    blocked_count: usize,
}
impl State {
    pub const EMPTY: Self = Self {
        channel: None,
        base: 0,
        completion: 0,
        writable: 0,
        faulted: false,
        blocked: [0; CAPACITY],
        blocked_count: 0,
    };
    pub fn installed(&self) -> bool {
        self.channel.is_some()
    }
    pub unsafe fn enable(
        &mut self,
        base: usize,
        bytes: usize,
        completion: Word,
        writable: Word,
    ) -> Result<(), RequestError> {
        if self.installed() {
            if self.base != base || self.faulted {
                return Err(RequestError::Protocol);
            }
            return Ok(());
        }
        let channel = Channel::at(base, bytes)?;
        channel.initialize();
        self.base = base;
        self.channel = Some(channel);
        self.completion = completion;
        self.writable = writable;
        Ok(())
    }
    pub fn reset_configuration(&mut self) {
        if let Some(channel) = self.channel {
            unsafe {
                channel.reset_epoch();
            }
        }
        self.blocked_count = 0;
    }
    pub fn completion_descriptor(&self) -> Word {
        self.completion
    }
    pub fn reset_wake_descriptor(&self) -> Word {
        self.writable
    }
    fn blocked(&mut self, id: Word) {
        if !self.blocked[..self.blocked_count].contains(&id) && self.blocked_count < CAPACITY {
            self.blocked[self.blocked_count] = id;
            self.blocked_count += 1;
        }
    }
    pub fn progress(&mut self, io: &mut impl Io) -> Result<(), RequestError> {
        if self.faulted {
            return Ok(());
        }
        let mut notify = false;
        let mut i = 0;
        while i < self.blocked_count {
            if io.writable(self.blocked[i]) {
                self.blocked_count -= 1;
                self.blocked[i] = self.blocked[self.blocked_count];
                notify = true;
            } else {
                i += 1;
            }
        }
        if notify {
            io.notify(self.writable)?;
        }
        Ok(())
    }
    pub fn pump(&mut self, io: &mut impl Io) -> Result<bool, RequestError> {
        let Some(channel) = self.channel else {
            return Ok(false);
        };
        if self.faulted {
            return Ok(false);
        }
        io.begin();
        let result = unsafe { self.commands(channel, io) };
        let finished = io.finish();
        let result = result.and_then(|work| finished.map(|_| work));
        match result {
            Ok(work) => {
                if work {
                    io.notify(self.completion)?;
                }
                Ok(work)
            }
            Err(error) => {
                self.faulted = true;
                unsafe {
                    channel.fail();
                }
                let _ = io.notify(self.completion);
                Err(error)
            }
        }
    }
    unsafe fn commands(
        &mut self,
        channel: Channel,
        io: &mut impl Io,
    ) -> Result<bool, RequestError> {
        let mut work = false;
        let mut budget = CAPACITY;
        let mut receive_budget = CAPACITY;
        while budget != 0 {
            let span = channel.pending()?;
            let count = span.count().min(budget);
            if count == 0 {
                break;
            }
            let mut commands = [Command::default(); CAPACITY];
            // Snapshot and validate the whole prefix before its side effects.
            for (i, cmd) in commands.iter_mut().take(count).enumerate() {
                let p = span.address() + i * COMMAND_STRIDE;
                *cmd = Command {
                    id: read(p, 0),
                    len: read(p, 1),
                    flags: read(p, 2),
                    op: read(p, 3),
                    epoch: read(p, 6),
                };
                let valid = match cmd.op {
                    WRITE => {
                        cmd.id != 0 && cmd.len as usize <= PAYLOAD_MAX && cmd.flags & !0xff == 0
                    }
                    READ => {
                        (1..=CAPACITY as u32).contains(&cmd.len)
                            && (cmd.id == 0 || cmd.len == 1)
                            && cmd.flags == 0
                    }
                    _ => false,
                };
                if !valid || read(p, 4) != 0 || read(p, 5) != 0 || read(p, 7) != 0 {
                    return Err(RequestError::Protocol);
                }
            }
            for (i, cmd) in commands.iter().take(count).enumerate() {
                let p = span.address() + i * COMMAND_STRIDE;
                let (status, result) = if cmd.epoch != channel.epoch() {
                    (nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0)
                } else if cmd.op == WRITE {
                    let result = io.send(
                        cmd.id as Word,
                        p + COMMAND_HEADER - self.base,
                        cmd.len as Word,
                        cmd.flags as Word,
                    );
                    if result.1 > cmd.len as usize || (result.0 != 0 && result.1 != 0) {
                        return Err(RequestError::Protocol);
                    }
                    if result.0 == NET_SERVICE_RESPONSE_WOULD_BLOCK {
                        self.blocked(cmd.id as Word);
                    }
                    result
                } else {
                    self.receive(channel, cmd, &mut receive_budget, io)?
                };
                let status = u32::try_from(status).map_err(|_| RequestError::Protocol)?;
                for (field, value) in [
                    cmd.id,
                    cmd.len,
                    cmd.flags,
                    cmd.op,
                    status,
                    result as u32,
                    cmd.epoch,
                    0,
                ]
                .iter()
                .enumerate()
                {
                    write(p, field, *value);
                }
            }
            // WRITE data is owned by the backend before publishing completion.
            // READ data records are published before this release as well.
            channel.complete(span, count)?;
            budget -= count;
            work = true;
        }
        Ok(work)
    }
    unsafe fn receive(
        &self,
        channel: Channel,
        cmd: &Command,
        budget: &mut usize,
        io: &mut impl Io,
    ) -> Result<(Word, Word), RequestError> {
        let mut received = 0;
        let mut empty = false;
        while received < cmd.len as usize && *budget != 0 {
            let span = channel.data.writable()?;
            let slots = span.count().min(cmd.len as usize - received).min(*budget);
            if slots == 0 {
                break;
            }
            let mut written = 0;
            for index in 0..slots {
                let p = span.address() + index * DATA_STRIDE;
                let (status, len, id, local_fin) =
                    io.receive(cmd.id as Word, p - self.base, p + DATA_HEADER - self.base);
                if status != 0 {
                    return Err(RequestError::Protocol);
                }
                if id == 0 {
                    empty = true;
                    break;
                }
                if len > PAYLOAD_MAX
                    || (cmd.id != 0 && id != cmd.id as Word)
                    || (local_fin && len != 0)
                    || id > u32::MAX as usize
                {
                    return Err(RequestError::Protocol);
                }
                for (field, value) in [id as u32, len as u32, local_fin as u32, cmd.epoch]
                    .iter()
                    .enumerate()
                {
                    write(p, field, *value);
                }
                written += 1;
            }
            channel.data.produce(span, written)?;
            received += written;
            *budget -= written;
            if empty {
                break;
            }
        }
        let status = if received < cmd.len as usize && !empty {
            NET_SERVICE_RESPONSE_WOULD_BLOCK
        } else {
            0
        };
        Ok((status, received))
    }
}
