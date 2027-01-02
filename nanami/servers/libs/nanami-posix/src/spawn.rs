//! Native launches with inherited read-only regular files. Linux fork and
//! exec already keep both sides in one personality and never use this path.
use super::*;
use alloc::string::String;
use core::fmt::Write;
use nanami_runtime as os;

/// Owns the native child and pins its shared cursors until it is reaped.
/// Dropping a still-running child cancels it and revokes its grants.
#[must_use]
pub struct Child<'a> {
    owner: &'a Posix,
    pid: Word,
    loans: Vec<(usize, Word)>,
    exited: Option<Word>,
}

impl Posix {
    /// Spawn a native executable from the attached filesystem. The caller
    /// supplies a spare PCB slot. Reject unsupported inheritance before launch.
    pub fn spawn_readonly(&self, path: &[u8], pcb_slot: Word) -> Result<Child<'_>, RequestError> {
        let (scratch, bytes) = self.scratch();
        if path.is_empty() || path.len() > bytes || path.len() >= PATH_MAX || path.contains(&0) {
            return Err(RequestError::InvalidArgument);
        }
        let count = {
            let s = self.state.borrow();
            let mut count = 0;
            for fd in s.session.fds.iter().filter(|fd| inheritable(fd)) {
                let file = &s.open_files[fd.open_file];
                if file.kind != FdKind::Regular
                    || file.cursor_busy
                    || file.vfs_cursor
                    || file.status_flags & POSIX_O_WRITABLE != 0
                {
                    return Err(RequestError::Unsupported);
                }
                count += 1;
            }
            count
        };
        let mut loans = Vec::new();
        loans
            .try_reserve_exact(count)
            .map_err(|_| RequestError::InvalidArgument)?;
        unsafe { core::ptr::copy(path.as_ptr(), scratch as *mut u8, path.len()) };
        let fd = posix_open(self, 0, path.len(), 0)?;
        let image = load_image(self, fd);
        posix_close(self, fd)?;
        let image = image?;
        let pid = os::request_process_spawn_memory_suspended(
            image.as_ptr() as Word,
            image.len(),
            16,
            pcb_slot,
        )?;
        drop(image);
        let mut child = Child {
            owner: self,
            pid,
            loans,
            exited: None,
        };
        let grants = child.lend()?;
        start(pid, pcb_slot, path, grants.as_bytes())?;
        Ok(child)
    }

    /// Import the native launcher's descriptor list once into an empty table.
    /// VFS checks the receiving PID and the live grant on every operation.
    pub fn inherit_readonly(&self) -> Result<(), RequestError> {
        let Some(data) = os::process_env_value(b"NANAMI_POSIX_READ") else {
            return Ok(());
        };
        let data = core::str::from_utf8(data).map_err(|_| RequestError::InvalidArgument)?;
        let mut fields = data.split(',');
        let parent = parse(fields.next())?;
        let mut state = self.state.borrow_mut();
        if parent == 0 || !state.session.fds.is_empty() || !state.open_files.is_empty() {
            return Err(RequestError::InvalidArgument);
        }
        // Validate the complete list before installing any descriptors.
        let mut fds = Vec::new();
        let mut files: Vec<OpenFile> = Vec::new();
        for field in fields {
            let mut parts = field.split(':');
            let fd = parse(parts.next())?;
            let grant = parse(parts.next())?;
            let flags = parse(parts.next())?;
            if fd >= MAX_FDS
                || grant == 0
                || flags & !POSIX_ROOTED_READ_STATUS != 0
                || parts.next().is_some()
                || fd < fds.len()
            {
                return Err(RequestError::InvalidArgument);
            }
            let open_file = match files.iter().position(|file| file.vfs_handle == grant) {
                Some(index) => {
                    files[index].ref_count += 1;
                    index
                }
                None => {
                    let (_, _, kind) = vfs::vfs_fstat_granted(state.vfs_port, grant, 0)?;
                    if kind != vfs::VFS_FILE_TYPE_REGULAR {
                        return Err(RequestError::Protocol);
                    }
                    files.push(OpenFile {
                        active: true,
                        vfs_cursor: true,
                        kind: FdKind::Inherited,
                        vfs_handle: grant,
                        status_flags: flags,
                        ref_count: 1,
                        ..OpenFile::EMPTY
                    });
                    files.len() - 1
                }
            };
            fds.try_reserve(fd + 1 - fds.len())
                .map_err(|_| RequestError::InvalidArgument)?;
            fds.resize(fd, FileDescriptor::EMPTY);
            fds.push(FileDescriptor {
                active: true,
                open_file,
                flags: 0,
            });
        }
        state.session.posix_ppid = parent;
        state.session.fds = fds;
        state.open_files = files;
        Ok(())
    }
}

fn parse(value: Option<&str>) -> Result<Word, RequestError> {
    value
        .and_then(|s| s.parse().ok())
        .ok_or(RequestError::InvalidArgument)
}

fn inheritable(fd: &FileDescriptor) -> bool {
    fd.active && Word::from(fd.flags) & POSIX_FD_CLOEXEC == 0
}

fn load_image(posix: &Posix, fd: Word) -> Result<Vec<u8>, RequestError> {
    let (_, size, kind, _, _) = posix_fstat(posix, fd)?;
    if size == 0 || kind != POSIX_FILE_TYPE_REGULAR {
        return Err(RequestError::InvalidArgument);
    }
    let mut image = Vec::new();
    image
        .try_reserve_exact(size)
        .map_err(|_| RequestError::InvalidArgument)?;
    let (src, capacity) = posix.scratch();
    while image.len() < size {
        let bytes = posix_read(posix, fd, 0, capacity.min(size - image.len()))?;
        if bytes == 0 || bytes > capacity.min(size - image.len()) {
            return Err(RequestError::Protocol);
        }
        image.extend_from_slice(unsafe { core::slice::from_raw_parts(src as *const u8, bytes) });
    }
    Ok(image)
}

impl Child<'_> {
    pub fn pid(&self) -> Word {
        self.pid
    }

    fn lend(&mut self) -> Result<String, RequestError> {
        let mut s = self.owner.state.borrow_mut();
        let mut value = alloc::format!("NANAMI_POSIX_READ={}", s.session.posix_pid);
        for fd in 0..s.session.fds.len() {
            let descriptor = s.session.fds[fd];
            if !inheritable(&descriptor) {
                continue;
            }
            let index = descriptor.open_file;
            let file = s.open_files[index];
            let token = if let Some((_, token)) = self.loans.iter().find(|(i, _)| *i == index) {
                *token
            } else {
                let token =
                    vfs::vfs_lend_read_cursor(s.vfs_port, file.vfs_handle, self.pid, file.offset)?;
                self.loans.push((index, token));
                s.open_files[index].ref_count += 1;
                s.open_files[index].pins += 1;
                s.open_files[index].vfs_cursor = true;
                token
            };
            let flags = file.status_flags & POSIX_ROOTED_READ_STATUS;
            write!(value, ",{fd}:{token}:{flags}").map_err(|_| RequestError::InvalidArgument)?;
            if value.len() >= 4096 {
                return Err(RequestError::InvalidArgument);
            }
        }
        Ok(value)
    }

    fn reclaim(&mut self) -> Result<(), RequestError> {
        let mut runtime = self.owner.state.borrow_mut();
        let mut result = Ok(());
        for (index, token) in self.loans.drain(..) {
            let handle = runtime.open_files[index].vfs_handle;
            match vfs::vfs_reclaim_read_cursor(runtime.vfs_port, handle, token) {
                Ok(offset) => {
                    runtime.open_files[index].offset = offset;
                    runtime.open_files[index].vfs_cursor = false;
                }
                // Never guess the new position after a lost reply.
                Err(error) => result = Err(error),
            }
            fd::release_pin(&mut runtime, index);
        }
        result
    }

    pub fn try_wait(&mut self) -> Result<Option<Word>, RequestError> {
        if self.exited.is_none() {
            let (done, status) = os::request_process_status(self.pid)?;
            if !done {
                return Ok(None);
            }
            os::request_process_reap(self.pid)?;
            self.exited = Some(status);
            self.reclaim()?;
        }
        Ok(self.exited)
    }
}

impl Drop for Child<'_> {
    fn drop(&mut self) {
        if self.exited.is_none() {
            let _ = os::request_process_kill(self.pid, 9);
            let _ = self.reclaim();
            let _ = os::request_process_reap(self.pid);
        }
    }
}

fn start(pid: Word, slot: Word, path: &[u8], env: &[u8]) -> Result<(), RequestError> {
    use a9n_abi::arch::{ipc_buffer, process_control_block as pcb};
    #[cfg(target_arch = "x86_64")]
    const SP: Word = 18;
    #[cfg(target_arch = "aarch64")]
    const SP: Word = 31;
    let descriptor = os::ipc::process_slot_descriptor(slot);
    pcb::read_register(descriptor, SP + 1).map_err(|_| RequestError::Transport)?;
    let top = ipc_buffer::get_ipc_buffer().get_message(3 + SP);
    // Use the suspended task's actual stack and the normal native argc/argv/envp ABI.
    let header = 5 * core::mem::size_of::<Word>();
    let len = header + path.len() + 1 + env.len() + 1;
    let base = top.checked_sub(len).ok_or(RequestError::Protocol)? & !15;
    let mut data = Vec::with_capacity(len);
    for word in [1, base + header, 0, base + header + path.len() + 1, 0] {
        data.extend_from_slice(&word.to_ne_bytes());
    }
    data.extend_from_slice(path);
    data.push(0);
    data.extend_from_slice(env);
    data.push(0);
    os::request_process_memory_write(pid, base, data.as_ptr() as Word, data.len())?;
    pcb::read_register(descriptor, SP + 1).map_err(|_| RequestError::Transport)?;
    ipc_buffer::get_ipc_buffer().configure_message(3 + SP, base);
    pcb::write_register(descriptor, SP + 1).map_err(|_| RequestError::Transport)?;
    pcb::resume(descriptor).map_err(|_| RequestError::Transport)
}
