//! Operations on stable values and admitted private memory only. A view
//! supplies values, never a pointer to the controller.
//! None means the original fault must still be pending when control returns.
use super::*;

#[path = "local_queries.rs"]
mod queries;
pub use queries::{Record, Settings, Value};
#[path = "local_clock.rs"]
mod clock;
pub use clock::{Clock, ClockCall};

// receiver.ld reserves a hole after the stackless entry. Scalar peers
// need just the entry and thread state, private peers also get the Rust code.
pub const ENTRY_BYTES: usize = 512;
pub const IMAGE_OFFSET: usize = 7296;
pub const UNKNOWN: Word = Word::MAX;
pub const AGAIN: Word = (-11isize) as Word;
pub const POLL_ALWAYS: u16 = 0x38; // POLLERR | POLLHUP | POLLNVAL
const WAIT_PRIVATE: Word = 128;
const WAKE_PRIVATE: Word = 129;
const DONTWAIT: Word = 0x40;
const MSG_HEADER_BYTES: Word = 7 * WORD;
const FD_COUNT: usize = 512;
const FD_BYTES: usize = FD_COUNT / 2;
pub const PAGE: Word = 4096;
pub const STAT_WORDS: usize = 18;
const RECORD_BYTES: usize = STAT_WORDS * WORD;
const WORD: usize = core::mem::size_of::<Word>();

/// Native implementations access bytes or aligned words only after validation.
/// User pointers are integers and never become Rust references.
pub trait UserMemory {
    fn stamp(&mut self) -> Option<Word> { None }
    fn load(&mut self, address: Word) -> Word;
    fn load_u32(&mut self, address: Word) -> u32 {
        // The dispatcher checks 4-byte alignment and the whole page.
        (self.load(address & !(WORD - 1)) >> ((address % WORD) * 8)) as u32
    }
    fn store(&mut self, address: Word, value: Word);
    fn store_byte(&mut self, address: Word, value: u8);

    fn store_array<const N: usize>(&mut self, address: Word, bytes: &[u8; N]) {
        self.store_bytes(address, bytes);
    }

    fn zero(&mut self, address: Word, bytes: Word) {
        for offset in 0..bytes { self.store_byte(address + offset, 0); }
    }

    fn store_bytes(&mut self, address: Word, bytes: &[u8]) {
        for (offset, &byte) in bytes.iter().enumerate() {
            self.store_byte(address + offset, byte);
        }
    }
}

fn word_page(address: Word, bytes: Word) -> Option<Word> {
    if (address | bytes) % WORD != 0 { return None; }
    byte_page(address, bytes)
}

fn byte_page(address: Word, bytes: Word) -> Option<Word> {
    if address < PAGE || bytes == 0 || bytes > PAGE
        || address % PAGE + bytes > PAGE || address.checked_add(bytes).is_none()
    {
        return None;
    }
    Some(address & !(PAGE - 1))
}

pub const IOV_MAX: Word = 16;
const IOV_BYTES: Word = 2 * core::mem::size_of::<Word>();

/// Only per-descriptor fields are stable across aliases. A separate
/// selected description needs exclusive ownership for flags or position.
#[derive(Clone, Copy)]
#[repr(transparent)]
pub struct Descriptor(u8);

impl Descriptor {
    // Two descriptors per byte. EOF and ZERO are mutually exclusive,
    // leaving 0xf for missing FDs (including external CLONE_FILES tables).
    const CLOSED: u8 = 0xf;
    const CLOEXEC: u8 = 1;
    const EOF: u8 = 2;
    const DISCARD: u8 = 4;
    const ZERO: u8 = 8;

    pub fn new(cloexec: bool, eof: bool, discard: bool) -> Self {
        Self(
            u8::from(cloexec) * Self::CLOEXEC
                | u8::from(eof) * Self::EOF
                | u8::from(discard) * Self::DISCARD,
        )
    }

    pub fn with_zero_reads(mut self) -> Self {
        self.0 = (self.0 & !Self::EOF) | Self::ZERO;
        self
    }

    fn handles_vector(self, write: bool) -> bool {
        self.0 & if write { Self::DISCARD } else { Self::EOF } != 0
    }
}

pub trait View {
    fn pid(&self) -> Word;
    fn cpu_mask(&self) -> Word;
    fn identity(&self, number: Word) -> Option<Word>;
    fn program_break(&self) -> Word;
    fn session(&self) -> Word;
    fn descriptor(&self, fd: Word) -> Option<Descriptor>;
    fn private_file(&self, fd: Word) -> Option<(Word, Option<Word>)>;
    fn groups(&self) -> &[u32];
    fn settings(&self) -> Settings;
    fn clock(&self) -> Clock;
    fn res_ids(&self, number: Word) -> Option<[Word; 3]>;
}

/// Decode register arguments before consulting task state. Most faults
/// cannot be answered locally even with a fully populated snapshot.
#[derive(Clone, Copy)]
pub enum Call {
    TaskId,
    Identity(Word),
    ProgramBreak,
    Job { target: Word, session: bool },
    Constant(Word),
    Value(Value),
    Record(Record),
    Clock(ClockCall),
    DescriptorFlags(Word),
    FileStatus(Word),
    FilePosition(Word),
    FutexCompare(Word),
    Poll,
    EmptyEpoll(Word),
    TryReceive { fd: Word, page: Word },
    Read(Word),
    Stored(Word),
    Uname,
    ResIds(Word),
    Groups(Word),
    Priority,
    Affinity,
    Discard(Word, Word),
    // Keep the decoded call as small as the scalar discard case. The
    // original argument registers already hold the address and count.
    ReadVector { fd: Word, page: Word },
    DiscardVector { fd: Word, page: Word },
}

impl Call {
    /// The saved frame contains R10 and R8 as well as the first three
    /// arguments. Never infer a query from a missing update pointer or flag.
    #[inline]
    pub fn decode_for(pid: Word, number: Word, [a, b, c, d, e]: [Word; 5]) -> Option<Self> {
        let own = a == 0 || a == pid;
        match number {
            // Only the private receiver reaches Rust. With one VM user a
            // private wake cannot find a waiter, regardless of the count.
            SYS_FUTEX if b == WAKE_PRIVATE && a & 3 == 0 => Some(Self::Constant(0)),
            SYS_FUTEX if b == WAIT_PRIVATE && a & 3 == 0 && d == 0 =>
                Some(Self::FutexCompare(byte_page(a, 4)?)),
            SYS_RECVFROM if d == DONTWAIT && b != 0 && (c as isize) > 0 =>
                Some(Self::TryReceive { fd: a, page: 0 }),
            SYS_RECVMSG if c == DONTWAIT =>
                Some(Self::TryReceive { fd: a, page: word_page(b, MSG_HEADER_BYTES)? }),
            SYS_POLL if c as i32 == 0 && b == 0 => Some(Self::Constant(0)),
            SYS_POLL if c as i32 == 0 && b == 1 && a % 4 == 0 => Some(Self::Poll),
            SYS_EPOLL_WAIT | SYS_EPOLL_PWAIT if b != 0 && c as i32 > 0 && d as i32 == 0
                && (number == SYS_EPOLL_WAIT || e == 0) => Some(Self::EmptyEpoll(a)),
            SYS_CLOCK_GETRES if (0..=9).contains(&(a as i32)) => Some(if b == 0 {
                Self::Constant(0)
            } else { Self::Clock(ClockCall::Resolution) }),
            SYS_CLOCK_GETTIME => match a as i32 {
                0 | 5 | 8 => Some(Self::Clock(ClockCall::Realtime)),
                1 | 4 | 6 | 7 | 9 => Some(Self::Clock(ClockCall::Monotonic)),
                _ => None,
            },
            SYS_GETTIMEOFDAY if a == 0 => Some(Self::Constant(0)),
            SYS_GETTIMEOFDAY => Some(Self::Clock(ClockCall::Timeval)),
            SYS_TIME => Some(Self::Clock(ClockCall::Seconds { store: a != 0 })),
            SYS_GETPRIORITY if a as u32 == 0 && (b as u32 == 0 || b as u32 as Word == pid) =>
                Some(Self::Value(Value::Priority)),
            SYS_SCHED_GETSCHEDULER if own => Some(Self::Value(Value::Policy)),
            SYS_SCHED_GETATTR if own && d as u32 == 0
                && (fixed_abi::SCHED_ATTR_MIN..=PAGE).contains(&(c as u32 as Word)) =>
                Some(Self::Record(Record::Attr)),
            SYS_SCHED_GETPARAM if own => Some(Self::Priority),
            SYS_SCHED_GETAFFINITY if own && (WORD..=PAGE).contains(&b) && b % WORD == 0 => Some(Self::Affinity),
            SYS_PRCTL => match a {
                3 => Some(Self::Value(Value::Dumpable)),
                7 => Some(Self::Value(Value::KeepCaps)),
                16 => Some(Self::Record(Record::Comm)),
                23 if b <= nanami_uapi::alter::LINUX_CAP_LAST_CAP => Some(Self::Constant(0)),
                39 if b | c | d | e == 0 => Some(Self::Value(Value::NoNewPrivs)),
                _ => None,
            },
            SYS_GETCPU if a | b == 0 => Some(Self::Constant(0)),
            SYS_GETCPU => Some(Self::Record(Record::Cpu)),
            SYS_GET_ROBUST_LIST if own => Some(Self::Record(Record::Robust)),
            SYS_RT_SIGACTION if (1..=64).contains(&a) && b == 0 && d == WORD => Some(if c == 0 {
                Self::Constant(0)
            } else { Self::Stored(number) }),
            SYS_SIGALTSTACK | SYS_GETITIMER if a == 0 && b != 0 => Some(Self::Stored(number)),
            SYS_RT_SIGPROCMASK if b == 0 && d == WORD => Some(if c == 0 {
                Self::Constant(0)
            } else { Self::Record(Record::Mask) }),
            SYS_GETRLIMIT if a < fixed_abi::Limits::COUNT => Some(Self::Record(Record::Limit)),
            SYS_PRLIMIT64 if own && b < fixed_abi::Limits::COUNT && c == 0 => Some(if d == 0 {
                Self::Constant(0)
            } else { Self::Record(Record::Prlimit(d)) }),
            _ => Self::decode(number, [a, b, c]),
        }
    }

    #[inline]
    pub fn decode(number: Word, [a, b, c]: [Word; 3]) -> Option<Self> {
        match number {
            SYS_GETPID | SYS_GETTID => Some(Self::TaskId),
            SYS_GETUID | SYS_GETEUID | SYS_GETGID | SYS_GETEGID
            | SYS_GETPPID | SYS_GETPGRP => Some(Self::Identity(number)),
            SYS_BRK if a == 0 => Some(Self::ProgramBreak),
            SYS_SCHED_YIELD => Some(Self::Constant(0)),
            SYS_GETPGID | SYS_GETSID => Some(Self::Job { target: a, session: number == SYS_GETSID }),
            SYS_GETGROUPS if (a as i32) >= 0 => Some(Self::Groups(a as u32 as Word)),
            SYS_SCHED_GET_PRIORITY_MAX | SYS_SCHED_GET_PRIORITY_MIN => {
                priority_bound(a as i32, number == SYS_SCHED_GET_PRIORITY_MAX).map(Self::Constant)
            }
            SYS_FCNTL if a < FD_COUNT && b == GETFD => Some(Self::DescriptorFlags(a)),
            SYS_FCNTL if b == GETFL => Some(Self::FileStatus(a)),
            SYS_LSEEK if b == 0 && c == SEEK_CUR => Some(Self::FilePosition(a)),
            SYS_GETCWD if b != 0 => Some(Self::Stored(number)),
            SYS_UNAME => Some(Self::Uname),
            SYS_GETRESUID => Some(Self::ResIds(SYS_GETUID)),
            SYS_GETRESGID => Some(Self::ResIds(SYS_GETGID)),
            SYS_FSTAT if a < FD_COUNT => Some(Self::Stored(number)),
            SYS_READV | SYS_WRITEV if a < FD_COUNT && (1..=IOV_MAX).contains(&c) => {
                let page = word_page(b, c * IOV_BYTES)?;
                Some(if number == SYS_READV {
                    Self::ReadVector { fd: a, page }
                } else {
                    Self::DiscardVector { fd: a, page }
                })
            }
            SYS_READ | SYS_WRITE
                if a < FD_COUNT && (b != 0 || c == 0) && c <= isize::MAX as Word =>
            {
                Some(if number == SYS_READ {
                    Self::Read(a)
                } else {
                    Self::Discard(a, c)
                })
            }
            _ => None,
        }
    }

    #[inline]
    pub fn resolve(self, view: &impl View) -> Option<Word> {
        match self {
            Self::ReadVector { .. } | Self::DiscardVector { .. } | Self::Stored(_)
            | Self::Uname | Self::ResIds(_) | Self::Priority | Self::Affinity => None,
            Self::Groups(size) => {
                let count = view.groups().len();
                (size == 0 || count == 0).then_some(count)
            }
            Self::Record(_) | Self::Clock(_) | Self::FutexCompare(_)
            | Self::Poll | Self::EmptyEpoll(_) | Self::TryReceive { .. } => None,
            Self::Value(field) => Some(field.get(&view.settings())),
            Self::TaskId => Some(view.pid()),
            Self::Identity(nr) => view.identity(nr),
            Self::Job { target, session } => {
                if target != 0 && target != view.pid() { return None; }
                if session { Some(view.session()) } else { view.identity(SYS_GETPGRP) }
            }
            Self::ProgramBreak => Some(view.program_break()).filter(|&addr| addr != 0),
            Self::Constant(value) => Some(value),
            Self::FileStatus(fd) => Some(view.private_file(fd)?.0),
            Self::FilePosition(fd) => view.private_file(fd)?.1,
            Self::DescriptorFlags(fd) => Some(Word::from(
                view.descriptor(fd)?.0 & Descriptor::CLOEXEC != 0,
            )),
            Self::Read(fd) => (view.descriptor(fd)?.0 & Descriptor::EOF != 0).then_some(0),
            Self::Discard(fd, count) => {
                (view.descriptor(fd)?.0 & Descriptor::DISCARD != 0).then_some(count)
            }
        }
    }

    /// Admission runs after the controller completed the call. Never read
    /// user memory a second time to predict the result of a future call.
    pub fn admits(self, view: &impl View, result: Word) -> bool {
        match self {
            Self::FutexCompare(_) | Self::TryReceive { .. } => result == AGAIN,
            Self::Poll => result <= 1,
            Self::EmptyEpoll(_) => result == 0,
            Self::Clock(query) => query.admits(&view.clock(), result),
            Self::Uname | Self::Priority | Self::Record(_) => result == 0,
            Self::Affinity => result == WORD && view.cpu_mask() != 0,
            Self::ResIds(number) => result == 0 && view.res_ids(number).is_some(),
            Self::Groups(size) => result == view.groups().len() && (size == 0 || size >= result),
            Self::Stored(SYS_GETCWD) => (1..=RECORD_BYTES).contains(&result),
            Self::Stored(_) => result == 0,
            Self::Read(fd) if result != 0 =>
                view.descriptor(fd).is_some_and(|d| d.0 & Descriptor::ZERO != 0),
            Self::ReadVector { fd, .. } =>
                result == 0 && view.descriptor(fd).is_some_and(|d| d.handles_vector(false)),
            Self::DiscardVector { fd, .. } =>
                view.descriptor(fd).is_some_and(|d| d.handles_vector(true)),
            _ => self.resolve(view) == Some(result),
        }
    }

    pub fn writes_memory(self, result: Word) -> bool {
        match self {
            Self::Clock(query) => query.writes(),
            Self::Groups(size) => size != 0 && result != 0,
            Self::Read(_) => result != 0,
            Self::Poll | Self::Stored(_)
            | Self::Uname | Self::ResIds(_) | Self::Priority | Self::Affinity | Self::Record(_) => true,
            _ => false,
        }
    }

    // Installation and every subsequent fault use the same proof. Check
    // every output (including aliases) before the first observable store.
    fn output_page(self, state: &Snapshot, [a, b, c]: [Word; 3], result: Word) -> Option<Word> {
        match self {
            Self::Groups(size) if size >= result && result <= 16 => byte_page(b, result * 4),
            Self::Clock(query) => query.page([a, b, c]),
            Self::Record(record) => record.page([a, b, c]),
            Self::Poll => byte_page(a, 8),
            Self::Stored(nr) if nr == state.record_number => {
                if nr == SYS_GETCWD {
                    if b < state.record_bytes { return None; }
                } else if a != state.record_key { return None; }
                byte_page(record_address(nr, [a, b, c]), state.record_bytes)
            }
            // A page-sized zero read can start at any byte. The controller
            // checks both pages when this crosses a boundary.
            Self::Read(_) if b >= PAGE && (1..=PAGE).contains(&result)
                && b.checked_add(result).is_some() => Some(b & !(PAGE - 1)),
            Self::Uname => byte_page(a, fixed_abi::UTS.len()),
            Self::Priority => byte_page(b, 4),
            Self::Affinity => word_page(c, b),
            Self::ResIds(_) => {
                let page = byte_page(a, 4)?;
                (byte_page(b, 4)? == page && byte_page(c, 4)? == page).then_some(page)
            }
            _ => None,
        }
    }

    pub fn input_page(self) -> Option<Word> {
        match self {
            Self::TryReceive { page, .. } if page != 0 => Some(page),
            Self::FutexCompare(page) | Self::ReadVector { page, .. } | Self::DiscardVector { page, .. } => Some(page),
            _ => None,
        }
    }
}

fn record_address(number: Word, [a, b, c]: [Word; 3]) -> Word {
    match number {
        SYS_RT_SIGACTION => c,
        SYS_GETCWD => a,
        _ => b,
    }
}

// This is a wire image shared by two independently linked Rust binaries.
// No padding, pointers, native capabilities, or data owned by another task.
#[repr(C)]
pub struct Snapshot {
    pid: Word,
    brk: Word,
    session: Word,
    cpu_mask: Word,
    ids: [Word; IDENTITIES.len()],
    res_ids: [[Word; 3]; 2],
    settings: Settings,
    clock: Clock,
    group_count: Word,
    groups: [u32; 16],
    // Guest VA only. This is never an alias in the controller's address space.
    input_page: Word,
    output_page: Word,
    output_pages: Word,
    private_fd: Word,
    file_flags: Word,
    file_position: Word,
    poll_fd: Word,
    poll_mask: Word,
    empty_epoll: Word,
    empty_socket: Word,
    // Select one immutable result by syscall and FD or signal number.
    record_number: Word,
    record_key: Word,
    record_bytes: Word,
    record: [u8; RECORD_BYTES],
    files: [u8; FD_BYTES],
}
const _: () = assert!(core::mem::size_of::<Snapshot>() == (24 + IDENTITIES.len() + STAT_WORDS) * WORD + core::mem::size_of::<Settings>() + 6 * WORD + FD_BYTES + 16 * 4);

// Parent and group changes revoke affected receivers before publication.
pub const IDENTITIES: [Word; 6] = [
    SYS_GETUID, SYS_GETEUID, SYS_GETGID, SYS_GETEGID, SYS_GETPPID, SYS_GETPGRP,
];
pub const GETFD: Word = 1;
pub const GETFL: Word = 3;
pub const SEEK_CUR: Word = 1;

/// All receivers have a register-only entry. Only the private image
/// also has a validated IPC frame and stack for the Rust dispatcher.
#[cfg(target_arch = "x86_64")]
pub const THREAD_OFFSET: usize = ENTRY_BYTES;

#[cfg(target_arch = "x86_64")]
#[repr(C)]
pub struct ThreadSnapshot {
    pub tid: Word,
    pub tgid: Word,
    // Indexed by syscall number in the stackless entry. Keep holes UNKNOWN.
    pub identities: [Word; SYS_GETPGRP - SYS_GETUID + 1],
    pub private_dispatch: Word,
    pub vm_page: Word,
}

#[cfg(target_arch = "x86_64")]
const _: () = {
    assert!(IMAGE_OFFSET + core::mem::size_of::<Snapshot>() <= 2 * PAGE);
    assert!(THREAD_OFFSET + core::mem::size_of::<ThreadSnapshot>() <= 640);
};

#[cfg(target_arch = "x86_64")]
impl ThreadSnapshot {
    pub fn capture(tgid: Word, view: &impl View) -> Self {
        let mut identities = [UNKNOWN; SYS_GETPGRP - SYS_GETUID + 1];
        for nr in IDENTITIES {
            identities[nr - SYS_GETUID] = view.identity(nr).unwrap_or(UNKNOWN);
        }
        Self { tid: view.pid(), tgid, identities, private_dispatch: 0, vm_page: 0 }
    }

    pub fn private(snapshot: &Snapshot) -> Self {
        // A sole leader has equal TID and TGID. Read the already captured
        // values so both entry paths agree even for cold credential slots.
        Self { private_dispatch: 1, ..Self::capture(snapshot.pid, snapshot) }
    }

    pub fn result(&self, number: Word) -> Option<Word> {
        match number {
            SYS_GETPID => Some(self.tgid),
            SYS_GETTID => Some(self.tid),
            SYS_SCHED_YIELD => Some(0),
            _ => self.identities.get(number.checked_sub(SYS_GETUID)?)
                .copied().filter(|&value| value != UNKNOWN),
        }
    }
}

impl Snapshot {
    pub fn capture(view: &impl View) -> Self {
        Self {
            pid: view.pid(),
            brk: view.program_break(),
            session: view.session(),
            cpu_mask: view.cpu_mask(),
            ids: IDENTITIES.map(|nr| view.identity(nr).unwrap_or(UNKNOWN)),
            res_ids: [SYS_GETUID, SYS_GETGID].map(|nr| view.res_ids(nr).unwrap_or([UNKNOWN; 3])),
            settings: view.settings(),
            clock: view.clock(),
            group_count: view.groups().len(),
            groups: core::array::from_fn(|i| view.groups().get(i).copied().unwrap_or(0)),
            input_page: 0,
            output_page: 0,
            output_pages: 0,
            private_fd: UNKNOWN,
            file_flags: 0,
            file_position: UNKNOWN,
            poll_fd: UNKNOWN,
            poll_mask: 0,
            empty_epoll: UNKNOWN,
            empty_socket: UNKNOWN,
            record_number: UNKNOWN,
            record_key: 0,
            record_bytes: 0,
            record: [0; RECORD_BYTES],
            files: core::array::from_fn(|index| {
                let encode = |fd| view.descriptor(fd).map_or(Descriptor::CLOSED, |d| d.0);
                encode(2 * index) | encode(2 * index + 1) << 4
            }),
        }
    }

    pub fn authorize_input(&mut self, page: Word) {
        self.output_page = 0;
        self.output_pages = 0;
        self.input_page = page;
    }

    pub fn authorize_call(&mut self, call: Call, args: [Word; 3], result: Word) -> Option<Word> {
        let page = call.output_page(self, args, result)?;
        self.input_page = 0;
        self.output_page = page;
        self.output_pages = if matches!(call, Call::Read(_)) && args[1] % PAGE + result > PAGE {
            2
        } else { 1 };
        Some(page)
    }

    pub fn select_file(&mut self, call: Call, view: &impl View) {
        self.private_fd = UNKNOWN;
        if let Call::FileStatus(fd) | Call::FilePosition(fd) | Call::DescriptorFlags(fd) = call {
            if let Some((flags, position)) = view.private_file(fd) {
                self.private_fd = fd;
                self.file_flags = flags;
                self.file_position = position.unwrap_or(UNKNOWN);
            }
        }
    }

    pub fn set_poll(&mut self, fd: u32, mask: i16) {
        self.poll_fd = fd as Word;
        self.poll_mask = mask as u16 as Word;
    }

    pub fn set_empty_socket(&mut self, fd: Word) {
        self.empty_socket = fd;
    }

    pub fn set_empty_epoll(&mut self, fd: Word) {
        self.empty_epoll = fd;
    }

    pub fn set_stat(&mut self, fd: Word, encode: impl FnOnce(&mut [u8; RECORD_BYTES])) {
        encode(&mut self.record);
        self.record_number = SYS_FSTAT;
        self.record_key = fd;
        self.record_bytes = RECORD_BYTES;
    }

    pub fn set_cwd(&mut self, path: &[u8]) -> bool {
        if path.len() >= RECORD_BYTES { return false; }
        self.record[..path.len()].copy_from_slice(path);
        self.record[path.len()] = 0;
        self.record_number = SYS_GETCWD;
        self.record_key = 0;
        self.record_bytes = path.len() + 1;
        true
    }

    pub fn set_signal(&mut self, nr: Word, subject: Word, words: [Word; 4]) {
        for (dst, value) in self.record.chunks_exact_mut(WORD).zip(words) {
            dst.copy_from_slice(&value.to_ne_bytes());
        }
        self.record_number = nr;
        self.record_key = subject;
        self.record_bytes = if nr == SYS_SIGALTSTACK { 3 * WORD } else { 4 * WORD };
    }

    pub fn output_page_count(&self) -> Word { self.output_pages }

    pub fn required_pages(&self) -> Option<(Word, bool, Word)> {
        if self.output_page != 0 { Some((self.output_page, true, self.output_pages)) }
        else if self.input_page != 0 { Some((self.input_page, false, 1)) }
        else { None }
    }

    #[cfg(test)]
    pub fn execute(&self, number: Word, [a, b, c]: [Word; 3], memory: impl UserMemory) -> Option<Word> {
        self.dispatch(number, [a, b, c, 0, 0], memory)
    }

    #[inline]
    pub fn dispatch(&self, number: Word, args: [Word; 5], mut memory: impl UserMemory) -> Option<Word> {
        let call = Call::decode_for(self.pid, number, args)?;
        let args = [args[0], args[1], args[2]];
        if let Call::EmptyEpoll(fd) = call {
            return (fd != UNKNOWN && fd == self.empty_epoll).then_some(0);
        }
        if let Call::TryReceive { fd, page } = call {
            if fd == UNKNOWN || fd != self.empty_socket { return None; }
            // recvfrom reaches the empty queue before touching a non-null
            // buffer. recvmsg first imports the header and every iovec.
            if page != 0 {
                if page != self.input_page { return None; }
                let iov = memory.load(args[1] + 2 * WORD);
                let count = memory.load(args[1] + 3 * WORD);
                if !(1..=IOV_MAX).contains(&count) || word_page(iov, count * IOV_BYTES)? != page
                    || Self::vector_length(iov, count, |p| memory.load(p))? == 0
                {
                    return None;
                }
            }
            return Some(AGAIN);
        }
        if let Call::FutexCompare(page) = call {
            // Read the current value, never the one seen at installation.
            // A match needs a serialized compare and park in the controller.
            return (self.input_page == page && memory.load_u32(args[0]) != args[2] as u32)
                .then_some(AGAIN);
        }
        if let Call::Clock(query) = call {
            if query.writes() && query.page(args)? != self.output_page { return None; }
            return query.execute(&self.clock, args, &mut memory);
        }
        // The third argument of getgroups is unused and may contain anything.
        let count = if matches!(call, Call::Groups(_)) { self.group_count } else { args[2] };
        if self.output_page != 0 && call.writes_memory(count) {
            return self.copyout(call, args, count, &mut memory);
        }
        let (fd, page, write) = match call {
            Call::ReadVector { fd, page } => (fd, page, false),
            Call::DiscardVector { fd, page } => (fd, page, true),
            _ => return call.resolve(self),
        };
        if page != self.input_page || !self.descriptor(fd)?.handles_vector(write) {
            return None;
        }
        let total = Self::vector_length(args[1], args[2], |p| memory.load(p))?;
        Some(if write { total } else { 0 })
    }

    // All rejection points precede the first store. In particular the
    // next syscall may supply a different FD, address and length.
    #[inline(never)]
    fn copyout(&self, call: Call, args: [Word; 3], count: Word, memory: &mut impl UserMemory) -> Option<Word> {
        if call.output_page(self, args, count)? != self.output_page { return None; }
        match call {
            Call::Poll => {
                // Re-read fd and events on every invocation. revents is the
                // only field we publish, after validating the complete entry.
                if self.poll_fd == UNKNOWN || memory.load_u32(args[0]) as Word != self.poll_fd {
                    return None;
                }
                let events = memory.load_u32(args[0] + 4) as u16;
                let returned = (events | POLL_ALWAYS) & self.poll_mask as u16;
                memory.store_array(args[0] + 6, &returned.to_ne_bytes());
                return Some(Word::from(returned != 0));
            }
            Call::Record(record) => return record.write(&self.settings, args, memory),
            Call::Stored(nr) => {
                memory.store_bytes(record_address(nr, args), self.record.get(..self.record_bytes)?);
                return Some(if nr == SYS_GETCWD { self.record_bytes } else { 0 });
            }
            Call::Read(fd) => {
                let flags = self.descriptor(fd)?.0;
                if flags & Descriptor::EOF != 0 { return Some(0); }
                if flags & Descriptor::ZERO == 0 { return None; }
                if args[1] % PAGE + args[2] > self.output_pages * PAGE { return None; }
                memory.zero(args[1], args[2]);
                return Some(args[2]);
            }
            Call::Uname => {
                memory.zero(args[0], fixed_abi::UTS.len());
                for (i, field) in fixed_abi::UTS_FIELDS.iter().enumerate() {
                    memory.store_array(args[0] + i * fixed_abi::UTS_WIDTH, field);
                }
            }
            Call::Priority => memory.store_array(args[1], &fixed_abi::NORMAL_PRIORITY.to_ne_bytes()),
            Call::Affinity if self.cpu_mask != 0 => {
                memory.store(args[2], self.cpu_mask);
                return Some(WORD);
            }
            Call::ResIds(number) => {
                let ids = self.res_ids(number)?;
                for (address, id) in args.into_iter().zip(ids) {
                    memory.store_array(address, &(id as u32).to_ne_bytes());
                }
            }
            Call::Groups(_) => {
                for (index, group) in self.groups.get(..count)?.iter().enumerate() {
                    memory.store_array(args[1] + index * 4, &group.to_ne_bytes());
                }
                return Some(count);
            }
            _ => return None,
        }
        Some(0)
    }

    // Keep the guest loads and loop temporaries out of register-only calls.
    #[inline(never)]
    fn vector_length(address: Word, count: Word, mut load: impl FnMut(Word) -> Word) -> Option<Word> {
        let mut total: Word = 0;
        for i in 0..count {
            let base = address + i * IOV_BYTES;
            let pointer = load(base);
            let length = load(base + core::mem::size_of::<Word>());
            if pointer == 0 && length != 0 { return None; }
            total = total.checked_add(length)?;
        }
        (total <= isize::MAX as Word).then_some(total)
    }
}

impl View for Snapshot {
    fn pid(&self) -> Word {
        self.pid
    }
    fn cpu_mask(&self) -> Word {
        self.cpu_mask
    }
    fn session(&self) -> Word { self.session }
    fn program_break(&self) -> Word {
        self.brk
    }
    fn identity(&self, number: Word) -> Option<Word> {
        let index = IDENTITIES.iter().position(|&nr| nr == number)?;
        self.ids.get(index).copied().filter(|&v| v != UNKNOWN)
    }
    fn settings(&self) -> Settings { self.settings }
    fn clock(&self) -> Clock { self.clock }
    fn groups(&self) -> &[u32] {
        self.groups.get(..self.group_count).unwrap_or_default()
    }
    fn res_ids(&self, number: Word) -> Option<[Word; 3]> {
        let ids = self.res_ids[usize::from(number == SYS_GETGID)];
        (ids[0] != UNKNOWN).then_some(ids)
    }
    fn private_file(&self, fd: Word) -> Option<(Word, Option<Word>)> {
        (fd != UNKNOWN && fd == self.private_fd)
            .then_some((self.file_flags, (self.file_position != UNKNOWN).then_some(self.file_position)))
    }
    fn descriptor(&self, fd: Word) -> Option<Descriptor> {
        let pair = *self.files.get(fd / 2)?;
        let bits = (pair >> ((fd & 1) * 4)) & 0xf;
        (bits != Descriptor::CLOSED).then_some(Descriptor(bits))
    }
}
