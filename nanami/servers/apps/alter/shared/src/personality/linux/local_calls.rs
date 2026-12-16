//! Linux operations with no externally visible effects beyond the return
//! register. A view supplies values, never a pointer to the controller.
//! None means the original fault must still be pending when control returns.
use super::*;

pub const IMAGE_OFFSET: usize = 3072;
pub const UNKNOWN: Word = Word::MAX;
const FD_COUNT: usize = 512;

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
}

// This is a wire image shared by two independently linked Rust binaries.
// No padding, pointers, native capabilities, or data owned by another task.
#[repr(C)]
pub struct Snapshot {
    pid: Word,
    brk: Word,
    ids: [Word; 4],
    files: [Descriptor; FD_COUNT],
}
const _: () = assert!(core::mem::size_of::<Snapshot>() == 6 * 8 + FD_COUNT);

pub const CREDENTIALS: [Word; 4] = [SYS_GETUID, SYS_GETEUID, SYS_GETGID, SYS_GETEGID];
pub const GETFD: Word = 1;

impl Snapshot {
    pub fn capture(view: &impl View) -> Self {
        Self {
            pid: view.pid(),
            brk: view.program_break(),
            ids: CREDENTIALS.map(|nr| view.credential(nr).unwrap_or(UNKNOWN)),
            files: core::array::from_fn(|fd| view.descriptor(fd).unwrap_or_default()),
        }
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
