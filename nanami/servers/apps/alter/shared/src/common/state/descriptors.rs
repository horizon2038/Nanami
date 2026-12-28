use super::*;

impl Runtime {
    pub fn fd_table_len(&self, pid: Word) -> Word {
        self.managed_process(pid).map_or(0, |process| process.files.len())
    }

    pub fn nofile_limit(&self, pid: Word) -> Word {
        self.managed_process(pid).map_or(0, |process| process.nofile[0])
    }

    pub fn files_generation(&self, pid: Word) -> Word {
        self.managed_process(pid).map_or(0, |process| process.files.generation())
    }

    pub fn linux_file(&self, pid: Word, fd: Word) -> Option<LinuxFile> {
        if fd as usize >= LINUX_FD_MAX {
            return None;
        }
        let file = *self.managed_process(pid)?.files.get(fd)?;
        file.is_open().then_some(file)
    }

    /// Borrow the description set for an already-known managed task slot.
    /// The borrow prevents mutation, and CLONE_FILES aliases share its epoch.
    pub fn linux_files_at(&self, index: usize) -> Option<(&[LinuxFile], Word)> {
        let process = self.managed.get(index)?;
        if process.pid == 0 || process.pcb == 0 { return None; }
        Some((&process.files, process.files.generation()))
    }

    pub fn terminal_id(&self, pid: Word) -> Option<Word> {
        Some(self.managed_process(pid)?.terminal_id)
    }

    pub fn terminal_canonical(&self, pid: Word) -> Option<bool> {
        Some(self.managed_process(pid)?.terminal_canonical)
    }

    pub fn set_linux_file(&mut self, pid: Word, fd: Word, file: LinuxFile) -> bool {
        if fd as usize >= LINUX_FD_MAX {
            return false;
        }
        let Some(process) = self.managed_process_mut(pid) else {
            return false;
        };
        if !process.files.ensure_len(fd + 1) { return false; }
        process.files[fd] = file;
        true
    }

    /// Publish bind, listen and connect transitions to existing TCP aliases.
    /// CLONE_FILES already shares the slot. A socket newer than every dup or
    /// fork copy cannot have another slot, so the common case is one store.
    pub fn update_socket_file(&mut self, pid: Word, fd: Word, file: LinuxFile) -> bool {
        if !self.set_linux_file(pid, fd, file) {
            return false;
        }
        if !matches!(file.kind, LinuxFileKind::SocketTcp | LinuxFileKind::SocketTcpListener)
            || file.resource == 0 || file.resource > self.highest_duplicated_tcp
        {
            return true;
        }
        for process in &mut self.managed {
            if process.pid == 0 { continue; }
            for index in 0..process.files.len() {
                let other = process.files[index];
                if poll_objects::same_description(other, file)
                    && (other.kind != file.kind || other.posix_fd != file.posix_fd
                        || other.local_port != file.local_port || other.peer_ip != file.peer_ip
                        || other.peer_port != file.peer_port)
                {
                    // Keep per-FD flags and avoid invalidating unrelated tables.
                    process.files[index] = LinuxFile { flags: other.flags, ..file };
                }
            }
        }
        true
    }

    pub fn clear_linux_file(&mut self, pid: Word, fd: Word) -> Option<LinuxFile> {
        if fd as usize >= LINUX_FD_MAX {
            return None;
        }
        self.managed_process_mut(pid)?.files.clear(fd)
    }

    pub fn prepare_linux_file(&mut self, pid: Word) -> Option<Word> {
        let process = self.managed_process_mut(pid)?;
        process.files.prepare_slot(0, process.nofile[0])
    }

    pub fn allocate_linux_file(
        &mut self,
        pid: Word,
        file: LinuxFile,
        min_fd: Word,
    ) -> Option<Word> {
        let process = self.managed_process_mut(pid)?;
        process.files.allocate(file, min_fd, process.nofile[0])
    }

    pub fn set_cwd(&mut self, pid: Word, path: &[u8]) -> bool {
        if path.is_empty() || path.len() >= LINUX_CWD_MAX || path[0] != b'/' {
            return false;
        }
        let Some(group) = self.managed_process(pid).map(|process| process.fs_group) else {
            return false;
        };
        for process in &mut self.managed {
            if process.pid != 0 && process.fs_group == group {
                process.cwd = [0; LINUX_CWD_MAX];
                process.cwd[..path.len()].copy_from_slice(path);
                process.cwd_len = path.len();
            }
        }
        true
    }

    pub fn inherit_process_files(&mut self, parent_pid: Word, child_pid: Word) -> bool {
        let Some(parent) = self.managed_process(parent_pid) else {
            return false;
        };
        let (cwd, cwd_len, files) = (parent.cwd, parent.cwd_len, parent.files);
        let Some(child) = self.managed_process_mut(child_pid) else {
            return false;
        };
        child.cwd = cwd;
        child.cwd_len = cwd_len;
        if child.files.same_storage(files) { return true; }
        if !child.files.ensure_len(files.len()) { return false; }
        child.files[..files.len()].copy_from_slice(&files);
        child.files[files.len()..].fill(LinuxFile::EMPTY);
        true
    }

    pub fn allocate_pipe(&mut self) -> Option<Word> {
        let i = self.pipes.iter().position(|pipe| !pipe.active).unwrap_or(self.pipes.len());
        if i == self.pipes.len() {
            if i == LINUX_PIPE_MAX { return None; }
            self.pipes.try_reserve(1).ok()?;
            self.pipes.push(LinuxPipe::EMPTY);
        }
        let layout = ::core::alloc::Layout::new::<[u8; LINUX_PIPE_BYTES]>();
        // len starts at zero. copy_in initializes bytes before making
        // them readable, so unused capacity need not be zeroed.
        let buffer = unsafe { alloc::alloc::alloc(layout) };
        if buffer.is_null() {
            return None;
        }
        self.pipes[i] = LinuxPipe {
            active: true,
            readers: 1,
            writers: 1,
            buffer: buffer as Word,
            read: 0,
            write: 0,
            len: 0,
        };
        Some(i)
    }

    pub fn release_pipe(&mut self, pipe_id: Word) {
        let Some(pipe) = self.pipes.get_mut(pipe_id as usize) else {
            return;
        };
        if pipe.active {
            let layout = ::core::alloc::Layout::new::<[u8; LINUX_PIPE_BYTES]>();
            unsafe {
                alloc::alloc::dealloc(pipe.buffer as *mut u8, layout);
            }
            *pipe = LinuxPipe::EMPTY;
        }
    }

    pub fn pipe(&self, pipe_id: Word) -> Option<LinuxPipe> {
        let index = pipe_id as usize;
        if index >= self.pipes.len() || !self.pipes[index].active {
            return None;
        }
        Some(self.pipes[index])
    }

    pub fn pipe_mut(&mut self, pipe_id: Word) -> Option<&mut LinuxPipe> {
        let index = pipe_id as usize;
        if index >= self.pipes.len() || !self.pipes[index].active {
            return None;
        }
        Some(&mut self.pipes[index])
    }
}
