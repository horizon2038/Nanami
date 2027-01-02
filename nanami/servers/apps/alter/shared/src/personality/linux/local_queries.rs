//! Stable task properties for a private receiver. The controller revokes
//! the route before a remote affinity, nice, or scheduler policy change.
//! Every pointer here is a guest value. A pointer is never dereferenced
//! merely because it appeared in the snapshot.
use super::*;

#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Settings {
    pub cpu: Word,
    pub priority: Word,
    pub policy: Word,
    pub blocked: Word,
    pub robust: Word,
    pub dumpable: Word,
    pub keep_caps: Word,
    pub no_new_privs: Word,
    pub comm: [u8; 16],
    pub limits: fixed_abi::Limits,
}

const _: () = assert!(core::mem::size_of::<Settings>() == 16 * WORD);

#[derive(Clone, Copy)]
pub enum Value {
    Priority,
    Policy,
    Dumpable,
    KeepCaps,
    NoNewPrivs,
}

impl Value {
    #[inline]
    pub(super) fn get(self, settings: &Settings) -> Word {
        match self {
            Self::Priority => settings.priority,
            Self::Policy => settings.policy,
            Self::Dumpable => settings.dumpable,
            Self::KeepCaps => settings.keep_caps,
            Self::NoNewPrivs => settings.no_new_privs,
        }
    }
}

#[derive(Clone, Copy)]
pub enum Record {
    Cpu,
    Comm,
    Mask,
    Robust,
    Limit,
    Prlimit(Word),
    Attr,
}

fn pair(first: Word, second: Word, size: Word) -> Option<Word> {
    let page = byte_page(first, size)?;
    (byte_page(second, size)? == page).then_some(page)
}

fn attr_size(bytes: Word) -> Word {
    (bytes as u32 as Word).min(fixed_abi::SCHED_ATTR_BYTES)
}

impl Record {
    pub(super) fn page(self, [a, b, c]: [Word; 3]) -> Option<Word> {
        match self {
            Self::Cpu if a == 0 || b == 0 => byte_page(a | b, 4),
            Self::Cpu => pair(a, b, 4),
            Self::Comm => byte_page(b, 16),
            Self::Mask => word_page(c, WORD),
            Self::Robust => pair(b, c, WORD),
            Self::Limit => word_page(b, 2 * WORD),
            Self::Prlimit(address) => word_page(address, 2 * WORD),
            Self::Attr => byte_page(b, attr_size(c)),
        }
    }

    // The caller has already proved every destination in this record lies
    // in one admitted guest page. Finish all fallible lookups before storing.
    #[inline(never)]
    pub(super) fn write(self, settings: &Settings, [a, b, c]: [Word; 3], memory: &mut impl UserMemory) -> Option<Word> {
        match self {
            Self::Cpu => {
                if a != 0 {
                    if settings.cpu == UNKNOWN { return None; }
                    memory.store_bytes(a, &(settings.cpu as u32).to_ne_bytes());
                }
                if b != 0 { memory.store_bytes(b, &[0; 4]); }
            }
            Self::Comm => memory.store_bytes(b, &settings.comm),
            Self::Mask => memory.store(c, settings.blocked),
            Self::Robust => {
                memory.store_bytes(b, &settings.robust.to_ne_bytes());
                memory.store_bytes(c, &24usize.to_ne_bytes());
            }
            Self::Limit | Self::Prlimit(_) => {
                let (selector, address) = if let Self::Prlimit(addr) = self { (b, addr) } else { (a, b) };
                let [soft, hard] = settings.limits.get(selector)?;
                memory.store(address, soft);
                memory.store(address + WORD, hard);
            }
            Self::Attr => {
                let size = attr_size(c);
                let attr = fixed_abi::sched_attr(size, settings.policy != 0, 20 - settings.priority as i32);
                memory.store_bytes(b, attr.get(..size)?);
            }
        }
        Some(0)
    }
}
