pub use nanami_uapi::posix::*;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum FileIoQueue {
    Disabled,
    Sync,
    Transfers,
}

impl FileIoQueue {
    /// Alter and POSIX must select the same attachment protocol. The
    /// control page carries completion status only. Do not reserve a data
    /// window or change cursor ownership without an explicit opt-in.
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
