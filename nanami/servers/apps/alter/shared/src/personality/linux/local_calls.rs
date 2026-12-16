//! Linux operations with no externally visible effects beyond the return
//! register. A view supplies values, never a pointer to the controller.
//! None means the original fault must still be pending when control returns.
use super::*;

pub const IMAGE_OFFSET: usize = 3072;
pub const UNKNOWN: Word = Word::MAX;
const FD_COUNT: usize = 512;
pub const PAGE: Word = 4096;
const IOV_BYTES: Word = 2 * core::mem::size_of::<Word>();

/// Only fields private to the task's descriptor table are stable. Never cache
/// the offset, O_NONBLOCK, a lock or readiness from an open file description.
#[derive(Clone, Copy, Default)]
#[repr(transparent)]
pub struct Descriptor(u8);

impl Descriptor {
    const OPEN: u8 = 1;
    const CLOEXEC: u8 = 2;
    const EOF: u8 = 4;
    const DISCARD: u8 = 8;

    pub fn new(cloexec: bool, eof: bool, discard: bool) -> Self {
        Self(
            Self::OPEN
                | u8::from(cloexec) * Self::CLOEXEC
                | u8::from(eof) * Self::EOF
                | u8::from(discard) * Self::DISCARD,
        )
    }

    fn handles_vector(self, write: bool) -> bool {
        self.0 & if write { Self::DISCARD } else { Self::EOF } != 0
    }
}

pub trait View {
    fn pid(&self) -> Word;
    fn credential(&self, number: Word) -> Option<Word>;
    fn program_break(&self) -> Word;
    fn descriptor(&self, fd: Word) -> Option<Descriptor>;
}

/// Decode register arguments before consulting task state. Most faults
/// cannot be answered locally even with a fully populated snapshot.
#[derive(Clone, Copy)]
pub enum Call {
    TaskId,
    Credential(Word),
    ProgramBreak,
    Constant(Word),
    DescriptorFlags(Word),
    ReadEof(Word),
    Discard(Word, Word),
    // Keep the decoded call as small as the scalar discard case. The
    // original argument registers already hold the address and count.
    ReadVector { fd: Word, page: Word },
    DiscardVector { fd: Word, page: Word },
}

impl Call {
    #[inline]
    pub fn decode(number: Word, [a, b, c]: [Word; 3]) -> Option<Self> {
        match number {
            SYS_GETPID | SYS_GETTID => Some(Self::TaskId),
            SYS_GETUID | SYS_GETEUID | SYS_GETGID | SYS_GETEGID => Some(Self::Credential(number)),
            SYS_BRK if a == 0 => Some(Self::ProgramBreak),
            SYS_GETGROUPS if (a as i32) >= 0 => Some(Self::Constant(0)),
            SYS_SCHED_GETSCHEDULER if a == 0 => Some(Self::Constant(0)),
            SYS_SCHED_GET_PRIORITY_MAX | SYS_SCHED_GET_PRIORITY_MIN => {
                priority_bound(a as i32, number == SYS_SCHED_GET_PRIORITY_MAX).map(Self::Constant)
            }
            SYS_FCNTL if a < FD_COUNT && b == GETFD => Some(Self::DescriptorFlags(a)),
            SYS_READV | SYS_WRITEV
                if a < FD_COUNT && (1..=8).contains(&c) && b >= PAGE
                    && b % core::mem::size_of::<Word>() == 0
                    && b % PAGE + c * IOV_BYTES <= PAGE && b.checked_add(c * IOV_BYTES).is_some() =>
            {
                let page = b & !(PAGE - 1);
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
                    Self::ReadEof(a)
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
            Self::ReadVector { .. } | Self::DiscardVector { .. } => None,
            Self::TaskId => Some(view.pid()),
            Self::Credential(nr) => view.credential(nr),
            Self::ProgramBreak => Some(view.program_break()).filter(|&addr| addr != 0),
            Self::Constant(value) => Some(value),
            Self::DescriptorFlags(fd) => Some(Word::from(
                view.descriptor(fd)?.0 & Descriptor::CLOEXEC != 0,
            )),
            Self::ReadEof(fd) => (view.descriptor(fd)?.0 & Descriptor::EOF != 0).then_some(0),
            Self::Discard(fd, count) => {
                (view.descriptor(fd)?.0 & Descriptor::DISCARD != 0).then_some(count)
            }
        }
    }

    /// Admission runs after the controller completed the call. Never read
    /// user memory a second time to predict the result of a future call.
    pub fn admits(self, view: &impl View, result: Word) -> bool {
        match self {
            Self::ReadVector { fd, .. } =>
                result == 0 && view.descriptor(fd).is_some_and(|d| d.handles_vector(false)),
            Self::DiscardVector { fd, .. } =>
                view.descriptor(fd).is_some_and(|d| d.handles_vector(true)),
            _ => self.resolve(view) == Some(result),
        }
    }

    pub fn input_page(self) -> Option<Word> {
        match self {
            Self::ReadVector { page, .. } | Self::DiscardVector { page, .. } => Some(page),
            _ => None,
        }
    }
}

// This is a wire image shared by two independently linked Rust binaries.
// No padding, pointers, native capabilities, or data owned by another task.
#[repr(C)]
pub struct Snapshot {
    pid: Word,
    brk: Word,
    ids: [Word; 4],
    // Guest VA only. This is never an alias in the controller's address space.
    input_page: Word,
    files: [Descriptor; FD_COUNT],
}
const _: () = assert!(core::mem::size_of::<Snapshot>() == 7 * 8 + FD_COUNT);

pub const CREDENTIALS: [Word; 4] = [SYS_GETUID, SYS_GETEUID, SYS_GETGID, SYS_GETEGID];
pub const GETFD: Word = 1;

impl Snapshot {
    pub fn capture(view: &impl View) -> Self {
        Self {
            pid: view.pid(),
            brk: view.program_break(),
            ids: CREDENTIALS.map(|nr| view.credential(nr).unwrap_or(UNKNOWN)),
            input_page: 0,
            files: core::array::from_fn(|fd| view.descriptor(fd).unwrap_or_default()),
        }
    }

    pub fn authorize_input(&mut self, page: Word) {
        self.input_page = page;
    }

    pub fn required_input(&self) -> Option<Word> {
        (self.input_page != 0).then_some(self.input_page)
    }

    /// Only decoded, register-bounded vectors on the admitted page reach the
    /// reader. Neither the payload nor any pointer from a vector is followed.
    #[inline]
    pub fn execute(&self, number: Word, args: [Word; 3], load: impl FnMut(Word) -> Word) -> Option<Word> {
        let call = Call::decode(number, args)?;
        let (fd, page, write) = match call {
            Call::ReadVector { fd, page } => (fd, page, false),
            Call::DiscardVector { fd, page } => (fd, page, true),
            _ => return call.resolve(self),
        };
        if page != self.input_page || !self.descriptor(fd)?.handles_vector(write) {
            return None;
        }
        let total = Self::vector_length(args[1], args[2], load)?;
        Some(if write { total } else { 0 })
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
    fn program_break(&self) -> Word {
        self.brk
    }
    fn credential(&self, number: Word) -> Option<Word> {
        let index = CREDENTIALS.iter().position(|&nr| nr == number)?;
        self.ids.get(index).copied().filter(|&v| v != UNKNOWN)
    }
    fn descriptor(&self, fd: Word) -> Option<Descriptor> {
        self.files
            .get(fd)
            .copied()
            .filter(|entry| entry.0 & Descriptor::OPEN != 0)
    }
}
