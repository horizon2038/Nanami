use nanami_runtime::ipc::ServiceRequest;
use nanami_client::uapi::alter::ExecutionMode;
use nanami_runtime::Word;

#[path = "launch/stack.rs"]
mod stack;
use stack::prepare_initial_stack;

use super::context::RootfsContext;
use super::framebuffer_size::{
    FramebufferSize, ALTER_LAUNCH_FLAG_FB_SIZE, ALTER_LAUNCH_FLAG_RENDER_ONLY,
};
use crate::abi::*;
use crate::arch::PLATFORM_NUL;
use crate::elf::ElfMetadata;
use crate::loader::{load_checked_linux_elf, map_request_error_to_status};
use crate::personality;
use crate::process::{read_register_value, write_exec_registers, REG_PC, REG_RSP};
use crate::state::{OsPersonality, ReplyAction, Runtime};

struct PreparedContext {
    rootfs: RootfsContext,
    cwd: [u8; crate::state::LINUX_CWD_MAX],
    cwd_len: usize,
    executable_offset: usize,
    executable_len: usize,
}

pub struct LaunchInfo {
    pub image_name: [u8; ALTER_IMAGE_NAME_MAX],
    pub image_name_len: usize,
    context: Option<PreparedContext>,
    mode: ExecutionMode,
    graphics: bool,
    render_only: bool,
    window_cursor: bool,
    framebuffer_size: FramebufferSize,
    argc: usize,
    envc: usize,
    argv_offsets: [usize; ALTER_LAUNCH_MAX_ARGS],
    argv_lens: [usize; ALTER_LAUNCH_MAX_ARGS],
    env_offsets: [usize; ALTER_LAUNCH_MAX_ENVS],
    env_lens: [usize; ALTER_LAUNCH_MAX_ENVS],
}

impl LaunchInfo {
    const EMPTY: Self = Self {
        image_name: [0; ALTER_IMAGE_NAME_MAX],
        image_name_len: 0,
        context: None,
        mode: ExecutionMode::Isolated,
        graphics: false,
        render_only: false,
        window_cursor: false,
        framebuffer_size: FramebufferSize::DEFAULT,
        argc: 0,
        envc: 0,
        argv_offsets: [0; ALTER_LAUNCH_MAX_ARGS],
        argv_lens: [0; ALTER_LAUNCH_MAX_ARGS],
        env_offsets: [0; ALTER_LAUNCH_MAX_ENVS],
        env_lens: [0; ALTER_LAUNCH_MAX_ENVS],
    };
}

/// Prepare a real process and initial stack, without executing guest code.
pub fn handle_prepare_context(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    use nanami_client::uapi::alter::*;
    let prepare = (|| {
        let offset = request.arg0;
        let len = request.arg1;
        let end = offset
            .checked_add(len)
            .filter(|end| *end <= runtime.client_shm_size)?;
        if runtime.client_shm == 0 {
            return None;
        }
        let bytes =
            unsafe { core::slice::from_raw_parts((runtime.client_shm + offset) as *const u8, len) };
        let input = ExecutionRequest::decode(bytes)?;
        if !super::context::normalized(input.cwd) || input.cwd.len() >= crate::state::LINUX_CWD_MAX
        {
            return None;
        }
        let mut rootfs = RootfsContext::new(
            input.root,
            input.executable,
            input.flags & ALTER_CONTEXT_READONLY != 0,
        )?;
        rootfs.credentials = input.credentials;
        rootfs.real_credentials = input.credentials;
        rootfs.saved_credentials = input.credentials;
        let launch_offset = offset
            + ALTER_CONTEXT_HEADER_BYTES
            + input.root.len()
            + input.cwd.len()
            + input.executable.len();
        let mut launch_flags = ExecutionMode::from_flags(input.flags).flags();
        if input.flags & ALTER_CONTEXT_GRAPHICS != 0 {
            launch_flags |= ALTER_LAUNCH_FLAG_GRAPHICS;
        }
        if input.flags & ALTER_CONTEXT_FB_SIZE != 0 {
            launch_flags |= ALTER_LAUNCH_FLAG_FB_SIZE;
        }
        if input.flags & ALTER_CONTEXT_RENDER_ONLY != 0 {
            launch_flags |= ALTER_LAUNCH_FLAG_RENDER_ONLY;
        }
        let mut info =
            parse_launch_arguments(runtime, launch_offset, input.launch.len(), launch_flags)?;
        // Process labels are bounded metadata, not the guest's argv[0].
        let name = core::str::from_utf8(input.executable)
            .ok()?
            .rsplit('/')
            .next()?;
        let mut name_len = name.len().min(ALTER_IMAGE_NAME_MAX);
        while !name.is_char_boundary(name_len) {
            name_len -= 1;
        }
        info.image_name[..name_len].copy_from_slice(&name.as_bytes()[..name_len]);
        info.image_name_len = name_len;
        let mut cwd = [0; crate::state::LINUX_CWD_MAX];
        cwd[..input.cwd.len()].copy_from_slice(input.cwd);
        let mut host = [0; ALTER_PATH_MAX];
        let host_len = rootfs.host_path(input.executable, &mut host)?;
        if end.checked_add(host_len)? > runtime.client_shm_size {
            return None;
        }
        unsafe {
            core::ptr::copy_nonoverlapping(
                host.as_ptr(),
                (runtime.client_shm + end) as *mut u8,
                host_len,
            );
        }
        info.context = Some(PreparedContext {
            rootfs,
            cwd,
            cwd_len: input.cwd.len(),
            executable_offset: end,
            executable_len: host_len,
        });
        Some(info)
    })();
    let Some(info) = prepare else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Some(slot) = runtime.next_pcb_slot() else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    };
    let Ok(name) = core::str::from_utf8(&info.image_name[..info.image_name_len]) else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    if request.arg2 != 0 {
        if let Err(status) = ensure_terminal_client(runtime, request.arg2) {
            return ReplyAction::Reply(status, 0, 0);
        }
    }
    spawn_rootfs_linux_image(runtime, request, &info, name, slot, OsPersonality::Linux)
}

pub fn handle_spawn_linux(runtime: &mut Runtime, request: ServiceRequest) -> ReplyAction {
    if runtime.client_shm == 0 {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    }
    let Some(info) = parse_launch_info(
        runtime,
        request.arg0 as usize,
        request.arg1 as usize,
        request.arg3,
    ) else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let Ok(image_name) = ::core::str::from_utf8(&info.image_name[..info.image_name_len]) else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    if request.arg2 != 0 {
        if let Err(status) = ensure_terminal_client(runtime, request.arg2) {
            return ReplyAction::Reply(status, 0, 0);
        }
        crate::cleanup_exited_processes(runtime);
    }
    let Some(pcb_slot) = runtime.next_pcb_slot() else {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    };
    let personality = personality_from_flags(request.arg3);
    let diagnostics = (request.arg3 & ALTER_LAUNCH_FLAG_DIAGNOSTICS) != 0;

    if is_path_launch(runtime, &info) {
        return spawn_rootfs_linux_image(
            runtime,
            request,
            &info,
            image_name,
            pcb_slot,
            personality,
        );
    }

    match nanami_runtime::request_process_spawn_fault_handler_suspended(image_name, pcb_slot) {
        Ok(pid) => {
            let (cpu_mask, cpu) = match seal_guest_capabilities(runtime, pid) {
                Ok(placement) => placement,
                Err(status) => {
                    discard_spawned_process(pid);
                    return ReplyAction::Reply(status, 0, 0);
                }
            };
            let pcb = nanami_runtime::ipc::process_slot_descriptor(pcb_slot);
            let (vdso, argument_bounds) = match prepare_initial_stack(
                runtime,
                pid,
                pcb,
                &info,
                personality,
                diagnostics,
                None,
                None,
            ) {
                Ok(pointer) => pointer,
                Err(status) => {
                    nanami_runtime::println!(
                        "[alter] spawn failed stage=stack image={} pid={} status={}",
                        image_name,
                        pid,
                        status
                    );
                    discard_spawned_process(pid);
                    return ReplyAction::Reply(status, 0, 0);
                }
            };
            if !runtime.install_managed_process(
                pid,
                request.identifier,
                pcb,
                request.arg2,
                &info.image_name[..info.image_name_len],
            ) {
                nanami_runtime::println!(
                    "[alter] spawn failed stage=install image={} pid={}",
                    image_name,
                    pid
                );
                discard_spawned_process(pid);
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            if let Some(process) = runtime.managed_process_mut(pid) {
                process.mode = info.mode;
                process.cpu_mask = cpu_mask;
                process.argument_bounds = argument_bounds;
            }
            if !register_linux_stack_mappings(runtime, pid)
                || !crate::common::vdso::track(runtime, pid, vdso) {
                nanami_runtime::println!(
                    "[alter] spawn failed stage=stack-track image={} pid={}",
                    image_name,
                    pid
                );
                discard_spawned_process(pid);
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            let trace_enabled = (request.arg3 & ALTER_LAUNCH_FLAG_STRACE) != 0;
            let _ = runtime.set_trace_enabled(pid, trace_enabled);
            let _ = runtime.set_diagnostics_enabled(pid, diagnostics);
            let _ = runtime.configure_graphics(
                pid, info.graphics, info.framebuffer_size, info.render_only, info.window_cursor,
            );
            let _ = runtime.set_personality(pid, personality);
            runtime.note_guest_cpu(pid, cpu);
            if runtime.resume_guest(pid, pcb).is_err() {
                nanami_runtime::println!(
                    "[alter] spawn failed stage=resume image={} pid={} pcb={:#x}",
                    image_name,
                    pid,
                    pcb
                );
                runtime.remove_process(pid);
                discard_spawned_process(pid);
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
            }
            nanami_runtime::println!(
                "[alter] managed process image={} pid={} pcb={:#x}",
                image_name,
                pid,
                pcb
            );
            ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, pid, pcb)
        }
        Err(e) => {
            nanami_runtime::println!(
                "[alter] spawn failed stage=kernel-spawn image={} err={:?}",
                image_name,
                e
            );
            ReplyAction::Reply(map_request_error_to_status(e), 0, 0)
        }
    }
}

fn spawn_rootfs_linux_image(
    runtime: &mut Runtime,
    request: ServiceRequest,
    info: &LaunchInfo,
    image_name: &str,
    pcb_slot: Word,
    personality: OsPersonality,
) -> ReplyAction {
    let (executable_offset, executable_len) = info
        .context
        .as_ref()
        .map(|context| (context.executable_offset, context.executable_len))
        .unwrap_or((info.argv_offsets[0], info.argv_lens[0]));
    let root = info
        .context
        .as_ref()
        .map(|context| &context.rootfs.root[..context.rootfs.root_len])
        .unwrap_or(b"/alter/linux");
    let ids = info.context.as_ref().map(|context| context.rootfs.credentials);
    let access = ids.map(|ids| (root, ids));
    let loaded =
        match load_checked_linux_elf(runtime, executable_offset as Word, executable_len as Word, None, access) {
            Ok(loaded) => loaded,
            Err(error) => {
                return ReplyAction::Reply(crate::loader::map_load_error_to_status(error), 0, 0);
            }
        };

    if loaded.metadata.has_interpreter && personality != OsPersonality::Linux {
        return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
    }
    let interpreter = match crate::common::dynamic::prepare_as(runtime, &loaded, root, ids) {
        Ok(image) => image,
        Err(error) => {
            return ReplyAction::Reply(crate::loader::map_load_error_to_status(error), 0, 0)
        }
    };
    match nanami_runtime::request_process_spawn_memory_fault_handler_suspended_with_permissions(
        loaded.address,
        loaded.size,
        4,
        pcb_slot,
    ) {
        Ok((pid, initial_permissions)) => {
            let (cpu_mask, cpu) = match seal_guest_capabilities(runtime, pid) {
                Ok(placement) => placement,
                Err(status) => {
                    discard_spawned_process(pid);
                    return ReplyAction::Reply(status, 0, 0);
                }
            };
            let pcb = nanami_runtime::ipc::process_slot_descriptor(pcb_slot);
            let diagnostics = (request.arg3 & ALTER_LAUNCH_FLAG_DIAGNOSTICS) != 0;
            if let Some(interpreter) = interpreter.as_ref() {
                if let Err(error) = crate::common::dynamic::install(pid, interpreter) {
                    discard_spawned_process(pid);
                    return ReplyAction::Reply(
                        crate::loader::map_load_error_to_status(error),
                        0,
                        0,
                    );
                }
            }
            let (vdso, argument_bounds) = match prepare_initial_stack(
                runtime,
                pid,
                pcb,
                info,
                personality,
                diagnostics,
                Some(&loaded.metadata),
                interpreter.as_ref(),
            ) {
                Ok(pointer) => pointer,
                Err(status) => {
                    nanami_runtime::println!(
                        "[alter] spawn failed stage=rootfs-stack image={} pid={} status={}",
                        image_name,
                        pid,
                        status
                    );
                    discard_spawned_process(pid);
                    return ReplyAction::Reply(status, 0, 0);
                }
            };
            if !runtime.install_managed_process(
                pid,
                request.identifier,
                pcb,
                request.arg2,
                &info.image_name[..info.image_name_len],
            ) {
                nanami_runtime::println!(
                    "[alter] spawn failed stage=rootfs-install image={} pid={}",
                    image_name,
                    pid
                );
                discard_spawned_process(pid);
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            if let Some(process) = runtime.managed_process_mut(pid) {
                process.mode = info.mode;
                process.cpu_mask = cpu_mask;
                process.argument_bounds = argument_bounds;
            }
            if !register_linux_stack_mappings(runtime, pid)
                || !crate::common::vdso::track(runtime, pid, vdso)
                || !crate::common::dynamic::track(
                    runtime,
                    pid,
                    &loaded.metadata,
                    interpreter.as_ref(),
                    initial_permissions,
                )
            {
                nanami_runtime::println!(
                    "[alter] spawn failed stage=rootfs-stack-track image={} pid={}",
                    image_name,
                    pid
                );
                runtime.remove_process(pid);
                discard_spawned_process(pid);
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION, 0, 0);
            }
            let trace_enabled = (request.arg3 & ALTER_LAUNCH_FLAG_STRACE) != 0;
            let _ = runtime.set_trace_enabled(pid, trace_enabled);
            let _ = runtime.set_diagnostics_enabled(pid, diagnostics);
            let _ = runtime.configure_graphics(
                pid, info.graphics, info.framebuffer_size, info.render_only, info.window_cursor,
            );
            let _ = runtime.set_personality(pid, personality);
            runtime.note_guest_cpu(pid, cpu);
            if let Some(context) = info.context.as_ref() {
                let Some(process) = runtime.managed_process_mut(pid) else {
                    discard_spawned_process(pid);
                    return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
                };
                process.rootfs = context.rootfs;
                process.rootfs.executable_identity = loaded.identity;
                process.rootfs.leader = pid;
                process.cwd[..context.cwd_len].copy_from_slice(&context.cwd[..context.cwd_len]);
                process.cwd_len = context.cwd_len;
                if request.arg2 == 0 {
                    let null = crate::state::LinuxFile::virtual_node(
                        crate::state::LinuxFileKind::VirtualFile,
                        super::virtual_fs::VirtualNode::DevNull.id(),
                        0,
                    );
                    process.files[..3].fill(null);
                }
                nanami_runtime::println!(
                    "[alter/linux] context prepared pid={} image={}",
                    pid,
                    image_name
                );
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, pid, pcb);
            }
            if runtime.resume_guest(pid, pcb).is_err() {
                nanami_runtime::println!(
                    "[alter] spawn failed stage=rootfs-resume image={} pid={} pcb={:#x}",
                    image_name,
                    pid,
                    pcb
                );
                runtime.remove_process(pid);
                discard_spawned_process(pid);
                return ReplyAction::Reply(nanami_runtime::OS_RESPONSE_FATAL, 0, 0);
            }
            nanami_runtime::println!(
                "[alter/{}] managed rootfs process image={} pid={} pcb={:#x} entry={:#x} bytes={:#x}",
                personality::name(personality),
                image_name,
                pid,
                pcb,
                loaded.metadata.entry_point,
                loaded.size
            );
            ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, pid, pcb)
        }
        Err(error) => {
            nanami_runtime::println!(
                "[alter] spawn failed stage=rootfs-kernel image={} err={:?}",
                image_name,
                error
            );
            ReplyAction::Reply(map_request_error_to_status(error), 0, 0)
        }
    }
}

fn personality_from_flags(_flags: Word) -> OsPersonality {
    crate::launch_personality_from_flags(_flags)
}

fn discard_spawned_process(pid: Word) {
    let _ = nanami_runtime::request_process_kill(pid, 1);
    let _ = nanami_runtime::request_process_reap(pid);
}

// Both personalities execute unprivileged guest code, including
// anonymous COW mappings that require a sealed, supervised process.
fn seal_guest_capabilities(
    runtime: &mut Runtime, pid: Word,
) -> Result<(Word, Option<Word>), Word> {
    let (mask, placement) = nanami_runtime::supervised::seal_with_placement(pid)
        .map_err(map_request_error_to_status)?;
    runtime.note_supervisor_cpu(placement.source_cpu);
    Ok((mask, placement.cpu))
}

fn ensure_terminal_client(runtime: &mut Runtime, terminal_id: Word) -> Result<(), Word> {
    if runtime.terminal_port == 0 || runtime.terminal_shm == 0 || runtime.terminal_shm_size == 0 {
        nanami_client::registry::connect_terminal_service(SLOT_TERMINAL_SERVICE)
            .map_err(map_request_error_to_status)?;
        let terminal_port = nanami_runtime::ipc::process_slot_descriptor(SLOT_TERMINAL_SERVICE);
        let (terminal_shm, terminal_shm_size) =
            nanami_client::terminal::terminal_attach_shared_memory(
                terminal_port,
                ALTER_DEFAULT_SHM_BYTES,
            )
            .map_err(map_request_error_to_status)?;
        runtime.terminal_port = terminal_port;
        runtime.terminal_shm = terminal_shm;
        runtime.terminal_shm_size = terminal_shm_size;
    }
    if runtime.terminal_input_notification_id != terminal_id {
        nanami_client::terminal::terminal_attach_input_notification(
            runtime.terminal_port,
            terminal_id,
            nanami_runtime::PROCESS_SLOT_NOTIFICATION,
        )
        .map_err(map_request_error_to_status)?;
        runtime.terminal_input_notification_id = terminal_id;
    }
    Ok(())
}

fn parse_launch_info(
    runtime: &Runtime,
    offset: usize,
    len: usize,
    flags: Word,
) -> Option<LaunchInfo> {
    let mut info = parse_launch_arguments(runtime, offset, len, flags)?;
    let image = basename(runtime, info.argv_offsets[0], info.argv_lens[0])?;
    if image.1 == 0 || image.1 > ALTER_IMAGE_NAME_MAX {
        return None;
    }
    copy_client_bytes(runtime, image.0, image.1, &mut info.image_name);
    info.image_name_len = image.1;
    Some(info)
}

fn parse_launch_arguments(
    runtime: &Runtime,
    offset: usize,
    len: usize,
    flags: Word,
) -> Option<LaunchInfo> {
    // Legacy callers keep the 16-byte argc/envc header. The optional third
    // word carries width/height, not guest argv or environment variables.
    if ExecutionMode::from_flags(flags) == ExecutionMode::UnderTheDesk
        && (!cfg!(target_arch = "x86_64") || personality_from_flags(flags) != OsPersonality::Linux)
    {
        return None;
    }
    let has_size = flags & ALTER_LAUNCH_FLAG_FB_SIZE != 0;
    if flags & ALTER_LAUNCH_FLAG_RENDER_ONLY != 0 && (has_size
        || flags & ALTER_LAUNCH_FLAG_GRAPHICS == 0
        || personality_from_flags(flags) != OsPersonality::Linux)
    {
        return None;
    }
    let header_bytes = if has_size { 24 } else { 16 };
    if len < header_bytes
        || offset.checked_add(len)? > runtime.client_shm_size as usize
        || (has_size && flags & ALTER_LAUNCH_FLAG_GRAPHICS == 0)
    {
        return None;
    }
    let argc = read_client_word(runtime, offset)? as usize;
    let envc = read_client_word(runtime, offset + 8)? as usize;
    if argc == 0 || argc > ALTER_LAUNCH_MAX_ARGS || envc > ALTER_LAUNCH_MAX_ENVS {
        return None;
    }

    let mut info = LaunchInfo::EMPTY;
    info.mode = ExecutionMode::from_flags(flags);
    info.graphics = flags & ALTER_LAUNCH_FLAG_GRAPHICS != 0;
    info.render_only = flags & ALTER_LAUNCH_FLAG_RENDER_ONLY != 0;
    if has_size {
        info.framebuffer_size =
            FramebufferSize::from_packed(read_client_word(runtime, offset + 16)?)?;
    }
    info.argc = argc;
    info.envc = envc;
    let mut cursor = offset + header_bytes;
    let end = offset + len;
    let mut index = 0usize;
    while index < argc {
        let (start, string_len, next) = read_nul_string(runtime, cursor, end)?;
        if string_len == 0 && index == 0 {
            return None;
        }
        info.argv_offsets[index] = start;
        info.argv_lens[index] = string_len;
        cursor = next;
        index += 1;
    }
    index = 0;
    while index < envc {
        let (start, string_len, next) = read_nul_string(runtime, cursor, end)?;
        if string_len == 0 {
            return None;
        }
        info.env_offsets[index] = start;
        info.env_lens[index] = string_len;
        // Only a launcher can opt the window into native pointer placement.
        // Later guest execs cannot change the convention for a shared CRTC.
        const WINDOW_CURSOR: &[u8] = b"NANAMI_WINDOW_CURSOR=1";
        if info.graphics && !info.render_only && string_len == WINDOW_CURSOR.len()
            && WINDOW_CURSOR.iter().enumerate().all(|(i, &b)| read_client_byte(runtime, start + i) == b)
        {
            info.window_cursor = true;
        }
        cursor = next;
        index += 1;
    }

    if cursor != end {
        return None;
    }
    Some(info)
}

fn read_client_word(runtime: &Runtime, offset: usize) -> Option<Word> {
    if offset.checked_add(8)? > runtime.client_shm_size as usize {
        return None;
    }
    Some(unsafe {
        ::core::ptr::read_unaligned((runtime.client_shm as usize + offset) as *const Word)
    })
}

fn read_nul_string(runtime: &Runtime, offset: usize, end: usize) -> Option<(usize, usize, usize)> {
    let mut cursor = offset;
    while cursor < end {
        let byte =
            unsafe { ::core::ptr::read((runtime.client_shm as usize + cursor) as *const u8) };
        if byte == 0 {
            return Some((offset, cursor - offset, cursor + 1));
        }
        cursor += 1;
    }
    None
}

fn basename(runtime: &Runtime, offset: usize, len: usize) -> Option<(usize, usize)> {
    let mut start = offset;
    let mut i = 0usize;
    while i < len {
        let byte =
            unsafe { ::core::ptr::read((runtime.client_shm as usize + offset + i) as *const u8) };
        if byte == b'/' {
            start = offset + i + 1;
        }
        i += 1;
    }
    Some((start, offset + len - start))
}

fn is_path_launch(runtime: &Runtime, info: &LaunchInfo) -> bool {
    contains_slash(runtime, info.argv_offsets[0], info.argv_lens[0])
}

fn contains_slash(runtime: &Runtime, offset: usize, len: usize) -> bool {
    let mut i = 0usize;
    while i < len {
        if read_client_byte(runtime, offset + i) == b'/' {
            return true;
        }
        i += 1;
    }
    false
}

fn linux_argv0(runtime: &Runtime, info: &LaunchInfo) -> Result<(usize, usize), Word> {
    if info.context.is_some() {
        return Ok((info.argv_offsets[0], info.argv_lens[0]));
    }
    let (offset, mut len) = basename(runtime, info.argv_offsets[0], info.argv_lens[0])
        .ok_or(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT)?;
    if len == 0 {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }

    if len > 4
        && read_client_byte(runtime, offset + len - 4) == b'.'
        && read_client_byte(runtime, offset + len - 3) == b'e'
        && read_client_byte(runtime, offset + len - 2) == b'l'
        && read_client_byte(runtime, offset + len - 1) == b'f'
    {
        len -= 4;
    }
    if len == 0 {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }
    Ok((offset, len))
}

fn read_client_byte(runtime: &Runtime, offset: usize) -> u8 {
    unsafe { ::core::ptr::read((runtime.client_shm as usize + offset) as *const u8) }
}

fn copy_client_bytes(runtime: &Runtime, offset: usize, len: usize, dst: &mut [u8]) {
    unsafe {
        ::core::ptr::copy_nonoverlapping(
            (runtime.client_shm as usize + offset) as *const u8,
            dst.as_mut_ptr(),
            len,
        );
    }
}

#[derive(Clone, Copy)]
struct TargetElfMetadata {
    entry_point: Word,
    program_header_vaddr: Word,
    program_header_entry_size: Word,
    program_header_count: Word,
    has_interpreter: bool,
    tls_vaddr: Word,
    tls_file_size: Word,
    tls_memory_size: Word,
    tls_align: Word,
}

fn target_elf_metadata_from_loaded(metadata: &ElfMetadata) -> TargetElfMetadata {
    let load_bias = metadata.load_bias();
    TargetElfMetadata {
        entry_point: metadata.entry_point.saturating_add(load_bias),
        program_header_vaddr: if metadata.program_header_vaddr == 0 {
            0
        } else {
            metadata.program_header_vaddr.saturating_add(load_bias)
        },
        program_header_entry_size: metadata.program_header_entry_size,
        program_header_count: metadata.program_header_count,
        has_interpreter: metadata.has_interpreter,
        tls_vaddr: if metadata.tls_memory_size == 0 {
            0
        } else {
            metadata.tls_vaddr.saturating_add(load_bias)
        },
        tls_file_size: metadata.tls_file_size,
        tls_memory_size: metadata.tls_memory_size,
        tls_align: metadata.tls_align,
    }
}

impl TargetElfMetadata {
    const EMPTY: Self = Self {
        entry_point: 0,
        program_header_vaddr: 0,
        program_header_entry_size: 0,
        program_header_count: 0,
        has_interpreter: false,
        tls_vaddr: 0,
        tls_file_size: 0,
        tls_memory_size: 0,
        tls_align: 0,
    };
}

fn read_target_elf_metadata(runtime: &mut Runtime, pid: Word) -> TargetElfMetadata {
    let candidates = [
        LINUX_DEFAULT_IMAGE_BASE,
        FREEBSD_DEFAULT_IMAGE_BASE,
        NANAMI_DEFAULT_IMAGE_BASE,
    ];
    let mut i = 0usize;
    while i < candidates.len() {
        if let Some(metadata) = read_target_elf_metadata_at(runtime, pid, candidates[i]) {
            return metadata;
        }
        i += 1;
    }
    TargetElfMetadata::EMPTY
}

fn read_target_elf_metadata_at(
    runtime: &mut Runtime,
    pid: Word,
    image_base: Word,
) -> Option<TargetElfMetadata> {
    let mut out = TargetElfMetadata {
        ..TargetElfMetadata::EMPTY
    };
    if nanami_runtime::request_process_memory_read(
        pid,
        image_base,
        runtime.posix_scratch,
        LINUX_ELF_PROBE_BYTES,
    )
    .is_err()
    {
        return None;
    }
    if read_probe_u8(runtime, 0) != 0x7f
        || read_probe_u8(runtime, 1) != b'E'
        || read_probe_u8(runtime, 2) != b'L'
        || read_probe_u8(runtime, 3) != b'F'
        || read_probe_u8(runtime, 4) != 2
        || read_probe_u8(runtime, 5) != 1
    {
        return None;
    }

    let phoff = read_probe_u64(runtime, 32) as usize;
    let phentsize = read_probe_u16(runtime, 54) as usize;
    let phnum = read_probe_u16(runtime, 56) as usize;
    if phentsize < 56 || phnum == 0 {
        return None;
    }

    let elf_type = read_probe_u16(runtime, 16);
    let load_bias = if elf_type == 3 { image_base } else { 0 };
    out.entry_point = read_probe_u64(runtime, 24) + load_bias;
    out.program_header_entry_size = phentsize as Word;
    out.program_header_count = phnum as Word;
    out.program_header_vaddr = image_base + phoff as Word;

    let mut i = 0usize;
    while i < phnum {
        let base = phoff + i * phentsize;
        if base + 56 > LINUX_ELF_PROBE_BYTES as usize {
            break;
        }
        let p_type = read_probe_u32(runtime, base);
        if p_type == PT_INTERP {
            out.has_interpreter = true;
        }
        if p_type == PT_TLS {
            out.tls_vaddr = read_probe_u64(runtime, base + 16) + load_bias;
            out.tls_file_size = read_probe_u64(runtime, base + 32);
            out.tls_memory_size = read_probe_u64(runtime, base + 40);
            out.tls_align = read_probe_u64(runtime, base + 48);
        }
        if p_type == 1 {
            let p_offset = read_probe_u64(runtime, base + 8) as usize;
            let p_vaddr = read_probe_u64(runtime, base + 16);
            let p_filesz = read_probe_u64(runtime, base + 32) as usize;
            if phoff >= p_offset && phoff < p_offset.saturating_add(p_filesz) {
                out.program_header_vaddr = p_vaddr + load_bias + (phoff - p_offset) as Word;
            }
        }
        i += 1;
    }

    Some(out)
}

fn install_freebsd_initial_tls(
    runtime: &mut Runtime,
    pid: Word,
    elf: &TargetElfMetadata,
) -> Result<Word, ()> {
    if elf.tls_memory_size == 0 {
        return Ok(0);
    }
    if elf.tls_file_size > elf.tls_memory_size {
        return Err(());
    }
    let total = align_up_word(elf.tls_memory_size + 16, 16);
    if total == 0 || total > runtime.posix_scratch_size {
        return Err(());
    }
    let (tls_base, mapped) =
        nanami_runtime::request_process_map_anonymous(pid, total).map_err(|_| ())?;
    if mapped < total {
        return Err(());
    }
    unsafe {
        ::core::ptr::write_bytes(runtime.posix_scratch as *mut u8, 0, total as usize);
    }
    if elf.tls_file_size != 0 {
        nanami_runtime::request_process_memory_read(
            pid,
            elf.tls_vaddr,
            runtime.posix_scratch,
            elf.tls_file_size,
        )
        .map_err(|_| ())?;
    }
    let fs_base = tls_base + elf.tls_memory_size;
    unsafe {
        ::core::ptr::write_unaligned(
            (runtime.posix_scratch + elf.tls_memory_size) as *mut Word,
            fs_base,
        );
    }
    nanami_runtime::request_process_memory_write(pid, tls_base, runtime.posix_scratch, total)
        .map_err(|_| ())?;
    nanami_runtime::println!(
        "[alter/freebsd] tls pid={} base={:#x} fs={:#x} file={:#x} mem={:#x}",
        pid,
        tls_base,
        fs_base,
        elf.tls_file_size,
        elf.tls_memory_size
    );
    Ok(fs_base)
}

fn align_up_word(value: Word, align: Word) -> Word {
    if align == 0 {
        return value;
    }
    (value + align - 1) & !(align - 1)
}

fn read_probe_u8(runtime: &Runtime, offset: usize) -> u8 {
    unsafe { ::core::ptr::read((runtime.posix_scratch as usize + offset) as *const u8) }
}

fn read_probe_u16(runtime: &Runtime, offset: usize) -> u16 {
    unsafe { ::core::ptr::read_unaligned((runtime.posix_scratch as usize + offset) as *const u16) }
}

fn read_probe_u32(runtime: &Runtime, offset: usize) -> u32 {
    unsafe { ::core::ptr::read_unaligned((runtime.posix_scratch as usize + offset) as *const u32) }
}

fn read_probe_u64(runtime: &Runtime, offset: usize) -> Word {
    unsafe { ::core::ptr::read_unaligned((runtime.posix_scratch as usize + offset) as *const Word) }
}

fn register_linux_stack_mappings(runtime: &mut Runtime, pid: Word) -> bool {
    let stack_base = LINUX_STACK_TOP - LINUX_STACK_BYTES;
    runtime.reset_stack_mapping(
        pid,
        stack_base,
        LINUX_STACK_BYTES,
        LINUX_PROT_READ | LINUX_PROT_WRITE,
    ) && runtime.add_mapping(
        pid,
        LINUX_STACK_TOP,
        LINUX_STACK_GUARD_BYTES,
        LINUX_PROT_NONE,
    )
}

const fn align_down_usize(value: usize, align: usize) -> usize {
    value & !(align - 1)
}

const LINUX_STACK_TOP: Word = nanami_client::uapi::alter::LINUX_STACK_TOP;
const LINUX_STACK_BYTES: Word = nanami_client::uapi::alter::LINUX_STACK_BYTES;
const LINUX_STACK_GUARD_BYTES: Word = 0x3000;
const LINUX_INITIAL_STACK_BYTES: usize = 0x4000;
const LINUX_DEFAULT_IMAGE_BASE: Word = 0x400000;
const FREEBSD_DEFAULT_IMAGE_BASE: Word = 0x200000;
const NANAMI_DEFAULT_IMAGE_BASE: Word = 0x1000000;
const LINUX_ELF_PROBE_BYTES: Word = 0x1000;
const LINUX_PROT_NONE: Word = 0x0;
const LINUX_PROT_READ: Word = 0x1;
const LINUX_PROT_WRITE: Word = 0x2;
const PT_INTERP: u32 = 3;
const PT_TLS: u32 = 7;

const AT_NULL: Word = 0;
const AT_PHDR: Word = 3;
const AT_PHENT: Word = 4;
const AT_PHNUM: Word = 5;
const AT_PAGESZ: Word = 6;
const AT_BASE: Word = 7;
const AT_FLAGS: Word = 8;
const AT_ENTRY: Word = 9;
const AT_UID: Word = 11;
const AT_EUID: Word = 12;
const AT_GID: Word = 13;
const AT_EGID: Word = 14;
const AT_PLATFORM: Word = 15;
const AT_HWCAP: Word = 16;
const AT_CLKTCK: Word = 17;
const AT_SECURE: Word = 23;
const AT_RANDOM: Word = 25;
const AT_EXECFN: Word = 31;
