// Suspended process installation and initial resource ownership.
use super::*;

impl Runtime {
    pub fn install_managed_process(
        &mut self,
        pid: Word,
        owner_pid: Word,
        pcb: Word,
        terminal_id: Word,
        image_name: &[u8],
    ) -> bool {
        self.install_managed_child_process(pid, 0, owner_pid, pcb, terminal_id, image_name)
    }

    pub fn install_managed_child_process(
        &mut self,
        pid: Word,
        parent_pid: Word,
        owner_pid: Word,
        pcb: Word,
        terminal_id: Word,
        image_name: &[u8],
    ) -> bool {
        self.install_managed_child_task(
            pid, parent_pid, owner_pid, pcb, terminal_id, image_name, false,
        )
    }

    /// The new task must remain suspended until its resources are installed.
    /// CLONE_FILES can borrow the parent's table immediately; rollback then
    /// follows the same shared-table ownership rules as a completed clone.
    pub fn install_managed_child_task(
        &mut self,
        pid: Word,
        parent_pid: Word,
        owner_pid: Word,
        pcb: Word,
        terminal_id: Word,
        image_name: &[u8],
        share_files: bool,
    ) -> bool {
        if image_name.is_empty() || image_name.len() > ALTER_IMAGE_NAME_MAX {
            return false;
        }
        // These inherited values are captured before any service request or
        // process mutation. One lookup supplies the same parent for all fields.
        let (rootfs, umask, comm, no_new_privs, keep_capabilities, argument_bounds, files, parent_group, nofile, data_limit, core_limit, mode, cpu_mask, dumpable) =
            if let Some(parent) = self.managed_process(parent_pid) {
                (parent.rootfs, parent.umask, parent.comm, parent.no_new_privs, parent.keep_capabilities,
                 parent.argument_bounds,
                 if share_files { Some(parent.files) } else { None }, parent.tgid,
                 parent.nofile, parent.data_limit, parent.core_limit, parent.mode, parent.cpu_mask, parent.dumpable)
            } else {
                if share_files {
                    return false;
                }
                let mut comm = [0; 16];
                let count = image_name.len().min(15);
                comm[..count].copy_from_slice(&image_name[..count]);
                (super::super::context::RootfsContext::DEFAULT, 0o022, comm, false, false, [0; 2], None, 0,
                 [LINUX_FD_DEFAULT, LINUX_FD_MAX], [Word::MAX; 2], [0, Word::MAX], nanami_uapi::alter::ExecutionMode::Isolated, 0, true)
            };
        // /proc starttime is a clock query. Use the same checked continuous
        // counter as clock_gettime, with a fresh service sample on fallback.
        // If the timer is unavailable, proc reports an unknown start time (0).
        if self.timer_port == 0
            && nanami_client::registry::connect_timer_service(crate::abi::SLOT_TIMER_SERVICE)
                .is_ok()
        {
            self.timer_port =
                nanami_runtime::ipc::process_slot_descriptor(crate::abi::SLOT_TIMER_SERVICE);
        }
        let started_at = if self.timer_port != 0 {
            self.clock_reader.sample_query(self.timer_port)
                .ok()
                .filter(|(_, hz)| *hz != 0)
                .map_or(0, |(ticks, hz)| (ticks as u128 * 100 / hz as u128) as Word)
        } else {
            0
        };
        let (terminal_canonical, terminal_echo, terminal_termios) = self
            .managed
            .iter()
            .find(|p| terminal_id != 0 && p.pid != 0 && !p.exited && p.terminal_id == terminal_id)
            .map(|p| (p.terminal_canonical, p.terminal_echo, p.terminal_termios))
            .unwrap_or((true, true, None));
        let mut i = 0usize;
        while i < self.managed.len() {
            if self.managed[i].pid == 0 {
                let mut stored_name = [0; ALTER_IMAGE_NAME_MAX];
                stored_name[..image_name.len()].copy_from_slice(image_name);
                self.fault_routes[i].set(FaultRoute::Central);
                self.managed[i] = ManagedProcess {
                    vm_private_shared: false,
                    vm_writable_private_shared: false,
                    pid,
                    tgid: pid,
                    vm_group: pid,
                    vm_members: VmMembers::singleton(i),
                    dumpable,
                    fs_group: pid,
                    umask,
                    nofile,
                    data_limit,
                    core_limit,
                    mode,
                    parent_pid,
                    child_subreaper: false,
                    orphaned: false,
                    children_may_exist: false,
                    reset_on_fork: false,
                    argument_bounds,
                    started_at,
                    cpu_time: cpu_time::ThreadTime::EMPTY,
                    cpu_mask,
                    job: ProcessJobControl::EMPTY,
                    owner_pid,
                    rootfs,
                    pcb,
                    program_break: 0,
                    mapped_break: 0,
                    fs_base: 0,
                    terminal_id,
                    trace_enabled: false,
                    diagnostics_enabled: false,
                    graphics_enabled: false,
                    render_only: false,
                    window_cursor: false,
                    framebuffer_size: FramebufferSize::DEFAULT,
                    graphics_session: 0,
                    exited: false,
                    exit_status: 0,
                    signal_state: 0,
                    signal_waiting: false,
                    signal_wait_target: 0,
                    signal_context: LinuxSyscallContext::EMPTY,
                    #[cfg(all(target_arch = "x86_64", target_os = "none"))]
                    parked_reply: None,
                    last_syscall: Word::MAX,
                    last_syscall_return: 0,
                    personality: OsPersonality::Linux,
                    image_name: stored_name,
                    image_name_len: image_name.len(),
                    comm,
                    no_new_privs,
                    keep_capabilities,
                    cwd: root_cwd(),
                    cwd_len: 1,
                    files: files.unwrap_or_else(|| FileTable::new(default_files(terminal_id))),
                    terminal_line: [0; LINUX_TERMINAL_LINE_MAX],
                    terminal_line_read: 0,
                    terminal_line_len: 0,
                    terminal_line_ready: false,
                    terminal_canonical,
                    terminal_echo,
                    terminal_termios,
                    terminal_read_waiting: false,
                    terminal_read_buffer: 0,
                    terminal_read_len: 0,
                    terminal_read_context: LinuxSyscallContext::EMPTY,
                    network_waiting: false,
                    network_wait_context: LinuxSyscallContext::EMPTY,
                    device_read_waiting: false,
                    device_read_fd: 0,
                    device_read_buffer: 0,
                    device_read_len: 0,
                    device_read_context: LinuxSyscallContext::EMPTY,
                    sleep_waiting: false,
                    mmap_waiting: false,
                    file_io_waiting: false,
                    sleep_deadline: 0,
                    sleep_context: LinuxSyscallContext::EMPTY,
                    readiness_wait: None,
                    #[cfg(all(target_os = "none", target_arch = "x86_64"))]
                    poll_locality: readiness::PollLocality::new(),
                    #[cfg(all(target_os = "none", target_arch = "x86_64"))]
                    deferred_leaf: 0,
                    #[cfg(all(target_os = "none", target_arch = "x86_64"))]
                    burst: fault_route::Burst::new(),
                    mappings: MappingTable::EMPTY,
                };
                self.syscall_filters.inherit(parent_pid, pid);
                self.initialize_job_control(pid, parent_pid);
                if let Some(parent) = self.managed_process_mut(parent_group) {
                    parent.children_may_exist = true;
                }
                return true;
            }
            i += 1;
        }
        false
    }

}
