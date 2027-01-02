pub use nanami_uapi::posix::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileIoQueue {
    Disabled,
    Sync,
    Transfers,
}

impl FileIoQueue {
    /// Enable transfer staging only when explicitly requested. Sync-only
    /// mode needs neither a delegated suffix nor ownership of a file cursor.
    pub fn from_setting(setting: Option<&str>) -> Self {
        match setting {
            Some("1") => Self::Transfers,
            Some("sync") => Self::Sync,
            None if cfg!(target_arch = "x86_64") => Self::Sync,
            _ => Self::Disabled,
        }
    }

    pub fn configured() -> Self {
        Self::from_setting(option_env!("NANAMI_POSIX_QUEUED_IO"))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOp {
    Read,
    ReadBatch,
    Pread,
    Write,
    Pwrite,
    Seek,
    Sync,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FileResult {
    Complete(usize),
    Error(usize),
    BatchDeclined,
    /// The provider may still be accessing the window. Retain its pin.
    Unfenced,
}
