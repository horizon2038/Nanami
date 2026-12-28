use super::*;

impl Runtime {
    // Each member already has the current cwd and umask. Re-key the
    // remaining members together if the naming task leaves the group.
    pub fn unshare_fs(&mut self, pid: Word) {
        if let Some(index) = self.managed_slot(pid) {
            self.detach_fs_at(index);
        }
    }

    pub(super) fn detach_fs_at(&mut self, index: usize) {
        let pid = self.managed[index].pid;
        if self.managed[index].fs_group != pid {
            self.managed[index].fs_group = pid;
            return;
        }
        let mut successor = None;
        for member in &mut self.managed {
            if member.pid != 0 && member.pid != pid && member.fs_group == pid {
                member.fs_group = *successor.get_or_insert(member.pid);
            }
        }
    }

    pub fn set_umask(&mut self, pid: Word, mask: Word) -> Option<Word> {
        let process = self.managed_process(pid)?;
        let previous = process.umask;
        let group = process.fs_group;
        for process in &mut self.managed {
            if process.pid != 0 && process.fs_group == group {
                process.umask = mask & 0o777;
            }
        }
        Some(previous)
    }

    pub fn thread_group(&self, pid: Word) -> Word {
        self.managed_process(pid)
            .map_or(pid, |process| process.tgid)
    }

    pub fn vm_group(&self, pid: Word) -> Word {
        self.managed_process(pid)
            .map_or(pid, |process| process.vm_group)
    }

    // Dumpability belongs to the address space. A CLONE_VM child may
    // have its own thread group. The linear fallback also visits unrelated
    // slots, so check membership before updating any process record.
    pub fn set_dumpable(&mut self, pid: Word, enabled: bool) -> Option<()> {
        let group = self.managed_process(pid)?.vm_group;
        for index in self.vm_member_indices(pid) {
            let peer = &mut self.managed[index];
            if peer.pid != 0 && peer.vm_group == group {
                peer.dumpable = enabled;
            }
        }
        Some(())
    }

    pub fn has_live_threads(&self, pid: Word) -> bool {
        let group = self.thread_group(pid);
        self.managed
            .iter()
            .any(|other| other.pid != pid && other.pid != 0 && !other.exited && other.tgid == group)
    }

    /// Only a task launched by the native side owns an exit notification.
    /// Forked children inherit the terminal for I/O, but report to wait/SIGCHLD.
    /// Implicit adoption by Alter also sets parent_pid to zero.
    pub fn terminal_exit_target(&self, pid: Word) -> Option<Word> {
        let process = self.managed_process(pid)?;
        if process.parent_pid != 0
            || process.orphaned
            || process.pid != process.tgid
            || process.terminal_id == 0
            || self.has_live_threads(pid)
        {
            return None;
        }
        Some(process.terminal_id)
    }

    pub fn files_shared_with_live_task(&self, pid: Word) -> bool {
        let Some(process) = self.managed_process(pid) else {
            return false;
        };
        self.managed.iter().any(|other| {
            other.pid != pid
                && other.pid != 0
                && !other.exited
                && other.files.same_storage(process.files)
        })
    }

    pub fn share_task_resources(
        &mut self,
        parent: Word,
        child: Word,
        files: bool,
        fs: bool,
        thread: bool,
    ) -> bool {
        let Some(parent_index) = self.managed_slot(parent) else {
            return false;
        };
        let Some(child_index) = self.managed_slot(child) else {
            return false;
        };
        if parent_index == child_index {
            return false;
        }
        let parent_process = &mut self.managed[parent_index];
        if !parent_process.mappings.ensure() {
            return false;
        }
        let source = *parent_process;
        let target = &mut self.managed[child_index];
        target.mappings.release();
        target.mappings = source.mappings;
        target.dumpable = source.dumpable;
        target.vm_private_shared = source.vm_private_shared;
        target.vm_writable_private_shared = source.vm_writable_private_shared;
        if files {
            // CLONE_FILES may already have installed this borrowed handle.
            // Releasing it here would free the parent's live table.
            if !target.files.same_storage(source.files) {
                target.files.release();
            }
            target.files = source.files;
        }
        if fs {
            target.fs_group = source.fs_group;
        }
        if thread {
            target.tgid = source.tgid;
            target.parent_pid = source.parent_pid;
            target.job = source.job;
        }
        target.program_break = source.program_break;
        target.mapped_break = source.mapped_break;
        self.share_vm_members(parent_index, child_index);
        true
    }

    pub fn sync_program_break(&mut self, pid: Word) {
        let Some((group, program_break, mapped_break)) = self.managed_process(pid)
            .map(|process| (process.vm_group, process.program_break, process.mapped_break)) else {
            return;
        };
        for index in self.vm_member_indices(pid) {
            let process = &mut self.managed[index];
            if process.pid != 0 && process.vm_group == group {
                process.program_break = program_break;
                process.mapped_break = mapped_break;
            }
        }
    }

    /// EXEC_MEMORY has already detached Alpha's VM. MappingTable is a borrowed
    /// handle, so clearing it before unsharing would erase the parent's VMAs.
    pub fn detach_exec_mappings(&mut self, pid: Word) -> bool {
        let Some(process) = self.managed_process(pid) else { return false; };
        let group = process.vm_group;
        let borrowed = self.vm_member_indices(pid).any(|index| {
            let other = &self.managed[index];
            other.pid != 0 && other.pid != pid && other.vm_group == group
        });
        let Some(index) = self.managed_slot(pid) else { return false; };
        self.detach_vm_member(index);
        let process = &mut self.managed[index];
        if borrowed {
            process.mappings = MappingTable::EMPTY;
        }
        // Executing an ordinary image installs a fresh VM. The current
        // launcher does not grant set-ID or file capability transitions.
        process.dumpable = true;
        // Replacing the VM leaves an independently shared CLONE_FS group intact.
        true
    }
}
