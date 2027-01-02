use super::{
    basename_in_bytes, close_cloexec_files, copy_current_path_to_client_shm,
    current_elf_metadata_from_loaded, log_execve_load_error, map_load_error,
    preferred_exec_image_base, rewrite_linux_stack, snapshot_exec_strings,
    translate_guest_path_for_vfs, ExecError, OsPersonality, Runtime, Word, ENAMETOOLONG, ENOEXEC,
    ESRCH, LINUX_EXEC_PATH_MAX,
};

include!("io_scope_macros.rs");

pub(super) fn sys_execve(
    runtime: &mut Runtime,
    pid: Word,
    path_ptr: Word,
    argv_ptr: Word,
    envp_ptr: Word,
) -> Result<(), ExecError> {
    let process = runtime.managed_process(pid).ok_or(ESRCH)?;
    if runtime.has_live_threads(pid) || runtime.files_shared_with_live_task(pid)
        || (process.pid == process.vm_group && runtime.vm_member_indices(pid)
            .any(|index| {
                let other = &runtime.managed[index];
                other.pid != 0 && other.pid != pid && other.vm_group == process.vm_group
            }))
    {
        return Err(ExecError::Errno(super::EOPNOTSUPP));
    }
    // AT_EXECFN and the first script argument use the supplied name. Keep
    // the same snapshot even if resolution follows a symlink or a proc link.
    let execfn_len = super::read_c_string(runtime, pid, path_ptr)?;
    let mut execfn = [0u8; LINUX_EXEC_PATH_MAX];
    if execfn_len > execfn.len() {
        return Err(ExecError::Errno(ENAMETOOLONG));
    }
    unsafe {
        core::ptr::copy_nonoverlapping(
            runtime.posix_scratch as *const u8, execfn.as_mut_ptr(), execfn_len,
        );
    }
    // Keep /proc/self/exe intact until the executable identity check.
    let len = super::namespace::resolve_for_check(
        runtime, pid, super::LINUX_AT_FDCWD, execfn_len, true,
    ).map(|path| path.bytes).map_err(|errno| {
        log_execve_stage_error(runtime, pid, "resolve-path", 0, errno);
        errno
    })?;
    if len as usize > LINUX_EXEC_PATH_MAX {
        return Err(ExecError::Errno(ENAMETOOLONG));
    }
    let mut exec_path = [0u8; LINUX_EXEC_PATH_MAX];
    let mut path_len = len as usize;
    unsafe {
        ::core::ptr::copy_nonoverlapping(
            runtime.posix_scratch as *const u8,
            exec_path.as_mut_ptr(),
            path_len,
        );
    }
    let mut snapshot =
        io_stage!(runtime, ExecStrings, snapshot_exec_strings(runtime, pid, argv_ptr, envp_ptr)).map_err(|errno| {
            log_execve_stage_error(runtime, pid, "snapshot-strings", len, errno);
            errno
        })?;
    let mut script_path = execfn;
    let mut script_len = execfn_len;
    let rootfs = runtime.managed_process(pid).ok_or(ESRCH)?.rootfs;
    let root = if rootfs.root_len != 0 {
        &rootfs.root[..rootfs.root_len]
    } else {
        b"/alter/linux"
    };
    let ids = (rootfs.root_len != 0 || rootfs.credentials != Default::default())
        .then_some(rootfs.credentials);
    let access = ids.map(|ids| (root, ids));
    let mut depth = 0;
    let loaded = loop {
        // Keep the requested name for AT_EXECFN, and the actual executable
        // path for the new image and subsequent readlink / exec operations.
        let expected = if &exec_path[..path_len] == b"/proc/self/exe" {
            let root = &rootfs;
            if root.proc_root != 0 || root.root_len == 0 || root.executable_identity == 0 {
                return Err(ExecError::Errno(super::ENOENT));
            }
            path_len = root.executable_len;
            exec_path[..path_len].copy_from_slice(&root.executable[..path_len]);
            Some(root.executable_identity)
        } else {
            None
        };
        unsafe {
            core::ptr::copy_nonoverlapping(
                exec_path.as_ptr(),
                runtime.posix_scratch as *mut u8,
                path_len,
            );
        }
        let vfs_len = translate_guest_path_for_vfs(runtime, pid, path_len)?;
        copy_current_path_to_client_shm(runtime, vfs_len)?;
        match io_stage!(runtime, ExecImage, crate::loader::load_checked_linux_elf(runtime, 0, vfs_len, expected, access)) {
            Ok(loaded) => break loaded,
            Err(super::LoadError::InvalidElf) if expected.is_none() => {
                if depth == super::exec_script::MAX_INTERPRETERS {
                    return Err(ExecError::Errno(super::ELOOP));
                }
                let (header, bytes) = read_script_header(runtime, vfs_len, access)?;
                let script = super::exec_script::parse(&header[..bytes]).map_err(|errno| {
                    log_execve_load_error(runtime, pid, vfs_len, super::LoadError::InvalidElf);
                    errno
                })?;
                super::exec_script::prepend(&mut snapshot, &script, &script_path[..script_len])?;
                script_len = script.interpreter.len();
                script_path[..script_len].copy_from_slice(script.interpreter);
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        script.interpreter.as_ptr(),
                        runtime.posix_scratch as *mut u8,
                        script_len,
                    );
                }
                path_len = super::paths::resolve_current_shm_path(runtime, pid, script_len)?;
                if path_len > exec_path.len() {
                    return Err(ExecError::Errno(ENAMETOOLONG));
                }
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        runtime.posix_scratch as *const u8,
                        exec_path.as_mut_ptr(),
                        path_len,
                    );
                }
                depth += 1;
            }
            Err(error) => {
                log_execve_load_error(runtime, pid, vfs_len, error);
                return Err(ExecError::Errno(map_load_error(error)));
            }
        }
    };
    let personality = runtime
        .managed_process(pid)
        .map(|process| process.personality)
        .ok_or(ESRCH)?;
    super::exec_stack::validate_stack(&snapshot, execfn_len, personality)?;
    if loaded.metadata.has_interpreter && personality != OsPersonality::Linux {
        return Err(ExecError::Errno(ENOEXEC));
    }
    let interpreter =
        io_stage!(runtime, ExecInterpreter, crate::common::dynamic::prepare_as(runtime, &loaded, root, ids)).map_err(map_load_error)?;
    let preferred_image_base = preferred_exec_image_base(personality, &loaded.metadata);
    let exec_elf = current_elf_metadata_from_loaded(&loaded.metadata, preferred_image_base);
    let main_may_share = personality == OsPersonality::Linux
        && runtime.image_cache.immutable_range(loaded.address, loaded.size);
    super::guest_views::invalidate(runtime, pid);
    // Distinguish eligibility for immutable sharing from proof that Alpha
    // actually aliased a particular page. The interval includes the RPC.
    #[cfg(feature = "syscall-scope")]
    let phase = if main_may_share {
        crate::common::scope_io::IoPhase::ExecReplaceShareable
    } else {
        crate::common::scope_io::IoPhase::ExecReplacePrivate
    };
    let initial_permissions = match io_stage!(runtime, @body phase,
        nanami_runtime::request_process_exec_memory_with_permissions(pid, loaded.address, loaded.size, 4)
    ) {
        Ok((_, installed)) => installed,
        Err(error) => {
            let error = ExecError::from(error);
            let ExecError::Errno(errno) = error else {
                return Err(error);
            };
            nanami_runtime::println!(
                "[alter/linux] execve exec-memory failed pid={} image_base={:#x} bytes={:#x} errno={}",
                pid,
                preferred_image_base,
                loaded.size,
                errno
            );
            return Err(ExecError::Errno(errno));
        }
    };
    close_cloexec_files(runtime, pid);
    runtime.tasks.remove(pid);
    super::sysv_shm::leaving_vm(runtime, pid);
    super::memfd::forget_replaced_vm(runtime, pid);
    if !runtime.detach_exec_mappings(pid) {
        return Err(ExecError::ImageReplaced);
    }
    if !runtime.reset_process_runtime_for_exec(pid) {
        return Err(ExecError::ImageReplaced);
    }
    if main_may_share {
        // Alpha may alias complete readonly main pages from this immutable
        // cache entry. Keep unchecked writes and protection changes on the COW
        // path. Permission-checked copyout into writable pages is independent.
        super::private_memory::mark_readonly_shared(runtime, pid);
    }
    if let Some(interpreter) = interpreter.as_ref() {
        if io_stage!(runtime, ExecInstall, crate::common::dynamic::install(pid, interpreter)).is_err() {
            return Err(ExecError::ImageReplaced);
        }
    }
    if !io_stage!(runtime, ExecTrack, crate::common::dynamic::track(
        runtime, pid, &loaded.metadata, interpreter.as_ref(), initial_permissions,
    )) {
        return Err(ExecError::ImageReplaced);
    }
    // The replacement VM now contains the actual writable ELF segments
    // and interpreter. Enforce the inherited limit before entering it.
    let task = runtime.managed_process(pid).ok_or(ExecError::ImageReplaced)?;
    if !task.mappings.within_data_limit(task.data_limit, 0) {
        return Err(ExecError::ImageReplaced);
    }
    let (base, base_len) = basename_in_bytes(&exec_path, path_len);
    if !runtime.set_process_image_name(pid, &exec_path[base..base + base_len]) {
        return Err(ExecError::ImageReplaced);
    }
    if rootfs.root_len != 0 {
        let process = runtime.managed_process_mut(pid).ok_or(ExecError::ImageReplaced)?;
        let context = &mut process.rootfs;
        if personality == OsPersonality::Linux {
            // Only a directly executed, versioned ELF in the original tree
            // may change guest IDs. In particular ignore script mode bits.
            if depth == 0 && !process.no_new_privs && context.proc_root == 0
                && context.user_ids.serial == 0
            {
                context.credentials = super::process_ids::exec(
                    context.credentials, loaded.identity, loaded.mode, loaded.owner,
                );
            }
            context.saved_credentials = context.credentials;
            if context.credentials != context.real_credentials || context.credentials != rootfs.credentials {
                process.dumpable = false;
            }
        }
        context.set_executable(&exec_path[..path_len]).ok_or(ExecError::ImageReplaced)?;
        context.executable_identity = loaded.identity;
    }
    if let Err(errno) = io_stage!(runtime, ExecStack, rewrite_linux_stack(
        runtime,
        pid,
        &execfn,
        execfn_len,
        &snapshot,
        preferred_image_base,
        Some(exec_elf),
        interpreter.as_ref(),
    )) {
        nanami_runtime::println!(
            "[alter/linux] execve stack rewrite failed pid={} image_base={:#x} errno={}",
            pid,
            preferred_image_base,
            errno
        );
        return Err(ExecError::ImageReplaced);
    }
    super::wake_waiter_for_child(runtime, pid);
    Ok(())
}

fn read_script_header(
    runtime: &mut Runtime,
    path_len: Word,
    access: crate::loader::ImageAccess<'_>,
) -> Result<([u8; super::exec_script::HEADER_BYTES], usize), i32> {
    let fd = crate::loader::open_script(runtime, path_len, access).map_err(map_load_error)?;
    let result = (|| {
        let mut header = [0; super::exec_script::HEADER_BYTES];
        let mut copied = 0;
        while copied < header.len() {
            let (bytes, source) = runtime
                .pread_posix(fd, 0, header.len() - copied, copied)
                .map_err(super::map_request_error)?;
            if bytes == 0 {
                break;
            }
            if bytes > header.len() - copied {
                return Err(super::EIO);
            }
            unsafe {
                core::ptr::copy_nonoverlapping(
                    source as *const u8,
                    header[copied..].as_mut_ptr(),
                    bytes,
                );
            }
            copied += bytes;
        }
        Ok((header, copied))
    })();
    let closed =
        super::posix::posix_close(&runtime.posix, fd).map_err(super::map_request_error);
    let header = result?;
    closed?;
    Ok(header)
}

pub(super) fn log_execve_stage_error(
    runtime: &Runtime,
    pid: Word,
    stage: &str,
    path_len: Word,
    errno: i32,
) {
    // PATH search routinely probes missing candidates. Keep failures visible
    // under strace, but do not serialize normal shell startup on UART output.
    if errno == super::ENOENT && !super::process_trace_enabled(runtime, pid) {
        return;
    }
    nanami_runtime::println!(
        "[alter/linux] execve failed pid={} stage={} path-len={} client-shm={:#x} posix-shm={:#x} errno={}",
        pid,
        stage,
        path_len,
        runtime.client_shm_size,
        runtime.posix_scratch_size,
        errno
    );
}
