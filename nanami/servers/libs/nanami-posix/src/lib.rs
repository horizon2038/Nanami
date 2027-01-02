//! In-process POSIX state for a single native owner. Personalities multiplex
//! guest descriptors over one table. Only filesystem operations cross into VFS.
#![no_std]
extern crate alloc;

use alloc::{boxed::Box, vec::Vec};
use core::cell::RefCell;
use nanami_client::{registry, vfs};
use nanami_runtime::{RequestError, Word};

mod api;
mod constants;
mod environment;
mod fd;
mod filesystem;
mod flock;
mod io;
mod mapping;
mod memory;
mod metadata;
mod namespace;
mod path;
mod process;
mod queued_io;
mod read_window;
mod spawn;
mod state;
mod sync;
mod truncate;

pub use api::*;
pub use constants::*;
pub use memory::*;
pub use process::*;
pub use spawn::Child;

use fd::{alloc_open_file_and_fd, can_allocate_open_file_and_fd};
use state::*;

/// Owned by the caller's event loop. No process-wide handle or global table.
/// The local scratch area and the VFS control and data windows are distinct.
pub struct Posix {
    state: RefCell<Runtime>,
    queue: RefCell<queued_io::Queue>,
    _scratch: Vec<Word>,
}

impl Posix {
    pub fn connect(slot: Word, scratch_bytes: Word) -> Result<Self, RequestError> {
        let provider = registry::connect_service_with_pid(registry::VFS_SERVICE, slot)?;
        let port = nanami_runtime::ipc::process_slot_descriptor(slot);
        let features = vfs::vfs_features(port).unwrap_or(0);
        let tracked = features & vfs::VFS_FEATURE_METADATA_REVISION != 0;
        let attach = if tracked { vfs::vfs_attach_tracked_memory } else { vfs::vfs_attach_shared_memory };
        let (address, bytes) = attach(port, VFS_SHM_BYTES)?;
        let mut context = Self::with_features(port, provider, address, bytes, scratch_bytes, features)?;
        if tracked {
            // SAFETY: tracked attachment validated the mapping and size.
            // This process owns the extra page until its VFS session ends.
            unsafe { context.state.get_mut().metadata.track(address + bytes); }
        }
        Ok(context)
    }

    /// Reuse an existing VFS attachment. A second attach replaces the original
    /// control window for the entire native PID.
    ///
    /// # Safety
    /// The caller owns this VFS mapping, keeps it live and serializes access
    /// to the window with all calls made through this object.
    pub unsafe fn from_vfs(
        port: Word,
        provider: Word,
        address: Word,
        bytes: Word,
        scratch_bytes: Word,
    ) -> Result<Self, RequestError> {
        if port == 0 || provider == 0 { return Err(RequestError::InvalidArgument); }
        let features = vfs::vfs_features(port).unwrap_or(0);
        Self::with_features(port, provider, address, bytes, scratch_bytes, features)
    }

    fn with_features(
        port: Word, provider: Word, address: Word, bytes: Word, scratch_bytes: Word, features: Word,
    ) -> Result<Self, RequestError> {
        if port == 0
            || provider == 0
            || address == 0
            || bytes < VFS_IO_OFFSET + 4096
            || address.checked_add(bytes).is_none()
            || scratch_bytes == 0
        {
            return Err(RequestError::InvalidArgument);
        }
        let pid = nanami_runtime::get_self_pid()?;
        let words = scratch_bytes.div_ceil(core::mem::size_of::<Word>());
        let mut scratch = Vec::new();
        scratch
            .try_reserve_exact(words)
            .map_err(|_| RequestError::InvalidArgument)?;
        scratch.resize(words, 0);
        let mut session = Box::new(Session::EMPTY);
        session.owner_pid = pid;
        session.posix_pid = pid;
        session.posix_ppid = POSIX_PROCESS_ROOT_PID;
        session.posix_pgid = pid;
        session.posix_sid = POSIX_PROCESS_ROOT_PID;
        session.cwd[0] = b'/';
        session.cwd_len = 1;
        session.shm_local = scratch.as_mut_ptr() as Word;
        session.shm_size = scratch_bytes;
        environment::init_default_environment(&mut session);
        Ok(Self {
            state: RefCell::new(Runtime {
                vfs_port: port,
                vfs_provider_pid: provider,
                vfs_features: features,
                metadata: Default::default(),
                read_window: Default::default(),
                vfs_shm: address,
                vfs_shm_size: bytes,
                session,
                open_files: Vec::new(),
                first_open: 0,
                locks_changed: false,
            }),
            _scratch: scratch,
            queue: Default::default(),
        })
    }

    pub fn scratch(&self) -> (Word, Word) {
        let s = self.state.borrow();
        (s.session.shm_local, s.session.shm_size)
    }

    pub fn vfs_endpoint(&self) -> (Word, Word) {
        let s = self.state.borrow();
        (s.vfs_port, s.vfs_provider_pid)
    }

    /// Use the open description directly for short transfers, even when
    /// a separate grant exists for asynchronous or large positioned reads.
    pub fn reusable_read(&self, output: Word, bytes: Word) -> bool {
        self.state.borrow().read_window.accepts(output, bytes)
    }

    pub fn attach_direct_io(&self, bytes: Word) -> Result<(Word, Word), RequestError> {
        let mut s = self.state.borrow_mut();
        if s.session.direct_vfs_delegate != 0 || bytes == 0 {
            return Err(RequestError::InvalidArgument);
        }
        let (base, len, delegate) =
            vfs::vfs_attach_delegated_shared_memory(s.vfs_port, s.session.owner_pid, bytes)?;
        if base == 0 || len == 0 || delegate == 0 || base.checked_add(len).is_none() {
            return Err(RequestError::Protocol);
        }
        s.session.direct_vfs_delegate = delegate;
        s.session.direct_io_size = len;
        if s.vfs_features & vfs::VFS_FEATURE_READ_REVISION != 0 {
            if let Some(word) = s.metadata.read_word() {
                // SAFETY: both mappings belong to this native session.
                unsafe { s.read_window.attach(word, base, len); }
            }
        }
        Ok((base, len))
    }

    pub fn watch_path(
        &self,
        path: &[u8],
        cookie: Word,
        mask: u32,
    ) -> Result<(Word, bool), vfs::PathError> {
        let s = self.state.borrow();
        if path.is_empty() || path.len() > s.vfs_shm_size {
            return Err(vfs::PathError::Filesystem(vfs::VFS_PATH_ERROR_INVALID));
        }
        unsafe {
            core::ptr::copy_nonoverlapping(path.as_ptr(), s.vfs_shm as *mut u8, path.len());
        }
        vfs::vfs_watch_add(s.vfs_port, 0, path.len(), cookie, mask)
    }

    /// Consume lock releases before the event loop goes back to sleep.
    pub fn take_lock_change(&self) -> bool {
        core::mem::take(&mut self.state.borrow_mut().locks_changed)
    }
}

impl Drop for Posix {
    fn drop(&mut self) {
        fd::release_session_fds(self.state.get_mut());
    }
}
