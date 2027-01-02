//! Constant Linux responses shared by the controller and the local receiver.
#[cfg(target_arch = "x86_64")]
const UNAME_MACHINE: &[u8] = b"x86_64";
#[cfg(target_arch = "aarch64")]
const UNAME_MACHINE: &[u8] = b"aarch64";

// The receiver expands the zero padding on copyout. Keep just the
// non-padding part in its two-page image and fail to build on truncation.
pub const UTS_WIDTH: usize = 65;
pub const UTS_FIELDS: [[u8; 18]; 6] = {
    let fields: [&[u8]; 6] = [
        b"Nanami Alter/Linux",
        b"nanami",
        b"0.1.0",
        b"#1 Nanami/A9N",
        UNAME_MACHINE,
        b"(none)",
    ];
    let mut output = [[0; 18]; 6];
    let mut field = 0;
    while field < fields.len() {
        let mut byte = 0;
        assert!(fields[field].len() <= output[field].len());
        while byte < fields[field].len() {
            output[field][byte] = fields[field][byte];
            byte += 1;
        }
        field += 1;
    }
    output
};

pub static UTS: [u8; UTS_WIDTH * 6] = {
    let mut output = [0; UTS_WIDTH * 6];
    let mut field = 0;
    while field < UTS_FIELDS.len() {
        let mut byte = 0;
        while byte < UTS_FIELDS[field].len() {
            output[field * UTS_WIDTH + byte] = UTS_FIELDS[field][byte];
            byte += 1;
        }
        field += 1;
    }
    output
};

/// The emulated scheduler reports the same normal policy to both dispatchers.
pub const NORMAL_PRIORITY: i32 = 0;

/// Per-thread snapshots are valid only while the thread is the sole VM user.
/// prlimit64 may change these limits only from the same thread group.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Limits {
    pub data: [usize; 2],
    pub core: [usize; 2],
    pub nofile: [usize; 2],
}

impl Limits {
    pub const DATA: usize = 2;
    pub const CORE: usize = 4;
    pub const NOFILE: usize = 7;
    pub const COUNT: usize = 16;

    pub fn get(&self, resource: usize) -> Option<[usize; 2]> {
        Some(match resource {
            Self::DATA => self.data,
            3 => [nanami_uapi::alter::LINUX_STACK_BYTES; 2],
            Self::CORE => self.core,
            Self::NOFILE => self.nofile,
            Self::COUNT.. => return None,
            _ => [usize::MAX; 2],
        })
    }
}

pub const POLICY_RESET_ON_FORK: u32 = 0x4000_0000;
pub const SCHED_ATTR_MIN: usize = 48;
pub const SCHED_ATTR_BYTES: usize = 56;

pub fn sched_attr(size: usize, reset: bool, nice: i32) -> [u8; SCHED_ATTR_BYTES] {
    let mut attr = [0; SCHED_ATTR_BYTES];
    attr[..4].copy_from_slice(&(size as u32).to_ne_bytes());
    attr[8..16].copy_from_slice(&(reset as u64).to_ne_bytes());
    attr[16..20].copy_from_slice(&nice.to_ne_bytes());
    attr
}
