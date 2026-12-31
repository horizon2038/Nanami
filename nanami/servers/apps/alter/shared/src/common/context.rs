//! Per-process backing root. This is an Alter execution mechanism, not OCI policy.
use super::abi::ALTER_PATH_MAX;
#[path = "user_ids.rs"]
mod user_ids;
pub use user_ids::UserIds;
#[path = "pid_namespace.rs"]
mod pid_namespace;
pub use pid_namespace::PidNamespace;
#[path = "namespace_caps.rs"]
mod namespace_caps;
pub use namespace_caps::NamespaceCaps;

#[derive(Clone, Copy)]
pub struct RootfsContext {
    pub leader: usize,
    /// Filesystem identity of this process tree. Never put this in the
    /// shared POSIX session or a mutable global on the syscall receiver.
    pub user_ids: UserIds,
    pub pid_namespace: PidNamespace,
    pub ns_caps: NamespaceCaps,
    // Rooted at a virtual proc directory owned by this non-recycled task.
    pub proc_root: usize,
    /// Effective IDs authorize filesystem requests. Real and saved IDs
    /// belong to this task and follow it across fork, even during setuid.
    pub credentials: nanami_client::vfs::PathCredentials,
    pub real_credentials: nanami_client::vfs::PathCredentials,
    pub saved_credentials: nanami_client::vfs::PathCredentials,
    pub groups: [u32; 16],
    pub group_count: u8,
    pub root: [u8; ALTER_PATH_MAX],
    pub root_len: usize,
    pub executable: [u8; ALTER_PATH_MAX],
    pub executable_len: usize,
    /// Versioned identity from the descriptor used to load this executable.
    /// Inherited by fork. A pathname alone cannot identify /proc/self/exe.
    pub executable_identity: usize,
    pub readonly: bool,
    pub prepared: bool,
}

impl RootfsContext {
    pub const DEFAULT: Self = Self {
        leader: 0,
        user_ids: UserIds::INITIAL,
        pid_namespace: PidNamespace::INITIAL,
        ns_caps: NamespaceCaps::NONE,
        proc_root: 0,
        credentials: nanami_client::vfs::PathCredentials { uid: 0, gid: 0 },
        real_credentials: nanami_client::vfs::PathCredentials { uid: 0, gid: 0 },
        saved_credentials: nanami_client::vfs::PathCredentials { uid: 0, gid: 0 },
        groups: [0; 16],
        group_count: 0,
        root: [0; ALTER_PATH_MAX],
        root_len: 0,
        executable: [0; ALTER_PATH_MAX],
        executable_len: 0,
        executable_identity: 0,
        readonly: false,
        prepared: false,
    };

    pub fn new(root: &[u8], executable: &[u8], readonly: bool) -> Option<Self> {
        if root == b"/" || root.len() >= ALTER_PATH_MAX || !normalized(root) {
            return None;
        }
        let mut result = Self::DEFAULT;
        result.root[..root.len()].copy_from_slice(root);
        result.root_len = root.len();
        result.set_executable(executable)?;
        result.readonly = readonly;
        result.prepared = true;
        Some(result)
    }

    pub fn set_executable(&mut self, path: &[u8]) -> Option<()> {
        if path.len() >= ALTER_PATH_MAX || !normalized(path) {
            return None;
        }
        self.executable[..path.len()].copy_from_slice(path);
        self.executable_len = path.len();
        self.executable_identity = 0;
        Some(())
    }

    pub fn host_path(&self, guest: &[u8], out: &mut [u8]) -> Option<usize> {
        if !normalized(guest) {
            return None;
        }
        let suffix = if guest == b"/" { &[][..] } else { guest };
        let len = self.root_len.checked_add(suffix.len())?;
        if len > out.len() {
            return None;
        }
        out[..self.root_len].copy_from_slice(&self.root[..self.root_len]);
        out[self.root_len..len].copy_from_slice(suffix);
        Some(len)
    }
}

pub fn normalized(path: &[u8]) -> bool {
    path.first() == Some(&b'/')
        && !path.contains(&0)
        && (path.len() == 1 || !path.ends_with(b"/"))
        && (path.len() == 1
            || !path[1..]
                .split(|&byte| byte == b'/')
                .any(|part| part.is_empty() || part == b"." || part == b".."))
}
