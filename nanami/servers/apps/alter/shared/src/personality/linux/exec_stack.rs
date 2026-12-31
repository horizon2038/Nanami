use super::{
    align_down_usize, install_freebsd_exec_tls, log_exec_image_entry, log_exec_stack,
    map_request_error, process_diagnostics_enabled, read_current_elf_metadata,
    register_linux_stack_mappings, write_exec_registers, CurrentElfMetadata, ExecStringSnapshot,
    OsPersonality, Runtime, Word, E2BIG, AT_BASE, AT_CLKTCK,
    AT_EGID, AT_ENTRY, AT_EUID, AT_EXECFN, AT_FLAGS, AT_GID, AT_HWCAP, AT_NULL, AT_PAGESZ, AT_PHDR,
    AT_PHENT, AT_PHNUM, AT_PLATFORM, AT_RANDOM, AT_SECURE, AT_UID, EINVAL, EIO, ENOMEM, ESRCH,
    LINUX_EXEC_PATH_MAX, LINUX_EXEC_STACK_BYTES, LINUX_PAGE_SIZE, LINUX_STACK_TOP, PLATFORM,
};

// Account for the exact string layout before irreversible image replacement.
pub(super) fn validate_stack(
    snapshot: &ExecStringSnapshot, path_len: usize, personality: OsPersonality,
) -> Result<(), i32> {
    let aligned = |len: usize| (len + 1).next_multiple_of(8);
    let space = |len: usize| if personality == OsPersonality::Linux { len + 1 } else { aligned(len) };
    let vectors = snapshot.argv_lens[..snapshot.argc].iter()
        .chain(&snapshot.env_lens[..snapshot.envc])
        .map(|&len| space(len)).sum::<usize>()
        + usize::from(snapshot.argc == 0) * space(0);
    let strings = aligned(vectors + path_len) + aligned(crate::common::random::AUX_RANDOM_BYTES)
        + aligned(PLATFORM.len());
    // Leave space for AT_SYSINFO_EHDR even if the vDSO is unavailable.
    let table = (snapshot.argc.max(1) + snapshot.envc + 3 + 19 * 2) * 8;
    if strings.next_multiple_of(16) + table + 16 > LINUX_EXEC_STACK_BYTES {
        return Err(E2BIG);
    }
    Ok(())
}

pub(super) fn rewrite_linux_stack(
    runtime: &mut Runtime,
    pid: Word,
    exec_path: &[u8; LINUX_EXEC_PATH_MAX],
    exec_path_len: usize,
    snapshot: &ExecStringSnapshot,
    preferred_image_base: Word,
    loaded_elf: Option<CurrentElfMetadata>,
    interpreter: Option<&crate::common::dynamic::Interpreter>,
) -> Result<(), i32> {
    let task = runtime.managed_process(pid).ok_or(ESRCH)?;
    let pcb = task.pcb;
    let personality = task.personality;
    let mut ids = task.rootfs.credentials;
    let real = task.rootfs.real_credentials;
    let secure = real != ids;
    let uid = task.rootfs.user_ids.user(ids.uid, real.uid);
    let gid = task.rootfs.user_ids.group(ids.gid, real.gid);
    ids.uid = task.rootfs.user_ids.user(ids.uid, ids.uid);
    ids.gid = task.rootfs.user_ids.group(ids.gid, ids.gid);
    let elf = match loaded_elf {
        Some(elf) => elf,
        None => read_current_elf_metadata(runtime, pid, preferred_image_base)?,
    };
    if runtime.exec_stack_buffer == 0
        || runtime.exec_stack_buffer_size < LINUX_EXEC_STACK_BYTES as Word
    {
        let (stack_buffer, mapped) = nanami_runtime::request_heap(LINUX_EXEC_STACK_BYTES as Word)
            .map_err(map_request_error)?;
        if mapped < LINUX_EXEC_STACK_BYTES as Word {
            return Err(ENOMEM);
        }
        runtime.exec_stack_buffer = stack_buffer;
        runtime.exec_stack_buffer_size = mapped;
    }
    let stack_buffer = runtime.exec_stack_buffer;

    let mut argc = snapshot.argc;
    let stack_base = LINUX_STACK_TOP - LINUX_EXEC_STACK_BYTES as Word;
    let mut cursor = LINUX_EXEC_STACK_BYTES;
    // Linux exposes this byte range through procfs. Build it in ascending
    // argv, envp order, independent of later edits to the pointer table.
    let packed = personality == OsPersonality::Linux;
    for index in 0..snapshot.envc {
        let i = if packed { snapshot.envc - 1 - index } else { index };
        cursor = push_snapshot_string_to_stack(
            snapshot,
            stack_buffer,
            cursor,
            snapshot.env_offsets[i],
            snapshot.env_lens[i],
            packed,
        )?;
    }

    let arg_end = stack_base + cursor;
    if argc == 0 {
        let (aligned, start) = push_bytes_to_stack(stack_buffer, cursor, b"")?;
        cursor = if packed { start } else { aligned };
        argc = 1;
    } else {
        for index in 0..argc {
            let i = if packed { argc - 1 - index } else { index };
            cursor = push_snapshot_string_to_stack(
                snapshot,
                stack_buffer,
                cursor,
                snapshot.argv_offsets[i],
                snapshot.argv_lens[i],
                packed,
            )?;
        }
    }
    let arg_start = stack_base + cursor;

    let execfn_guest;
    (cursor, execfn_guest) = push_bytes_to_stack(
        stack_buffer,
        cursor,
        &exec_path[..exec_path_len],
    )?;
    let mut random_bytes = zeroize::Zeroizing::new([0; crate::common::random::AUX_RANDOM_BYTES]);
    runtime.random.fill(random_bytes.as_mut()).map_err(|_| EIO)?;
    let random_guest;
    (cursor, random_guest) = push_bytes_to_stack(
        stack_buffer,
        cursor,
        random_bytes.as_ref(),
    )?;
    let platform_guest;
    (cursor, platform_guest) = push_bytes_to_stack(
        stack_buffer,
        cursor,
        PLATFORM,
    )?;

    let vdso = crate::common::vdso::install(runtime, pid, personality).map_err(map_request_error)?;
    if !crate::common::vdso::track(runtime, pid, vdso) { return Err(ENOMEM); }
    let aux_pairs = 18usize + usize::from(vdso != 0);
    let word_count = 1 + argc + 1 + snapshot.envc + 1 + aux_pairs * 2;
    let table_bytes = word_count * ::core::mem::size_of::<Word>();
    let aligned_cursor = align_down_usize(cursor, 16);
    if aligned_cursor < table_bytes + 16 {
        return Err(ENOMEM);
    }
    let sp_offset = if personality == OsPersonality::FreeBsd {
        align_down_usize(aligned_cursor - table_bytes, 16)
            .checked_sub(8)
            .ok_or(ENOMEM)?
    } else {
        align_down_usize(aligned_cursor - table_bytes, 16)
    };
    let mut out = sp_offset;
    write_stack_word(stack_buffer, out, argc as Word);
    out += 8;
    // Reconstruct the pointers from lengths without another allocation.
    let pointer = |cursor: &mut Word, len: usize| {
        if packed {
            let start = *cursor;
            *cursor += len + 1;
            start
        } else {
            let start = *cursor - (len + 1);
            *cursor = align_down_usize(start, 8);
            start
        }
    };
    let mut arg = if packed { arg_start } else { arg_end };
    for i in 0..argc {
        let len = if snapshot.argc == 0 { 0 } else { snapshot.argv_lens[i] };
        write_stack_word(stack_buffer, out, pointer(&mut arg, len));
        out += 8;
    }
    write_stack_word(stack_buffer, out, 0);
    out += 8;
    let mut env = if packed { arg_end } else { LINUX_STACK_TOP };
    for i in 0..snapshot.envc {
        write_stack_word(stack_buffer, out, pointer(&mut env, snapshot.env_lens[i]));
        out += 8;
    }
    write_stack_word(stack_buffer, out, 0);
    out += 8;

    out = write_aux(stack_buffer, out, AT_PHDR, elf.program_header_vaddr);
    out = write_aux(stack_buffer, out, AT_PHENT, elf.program_header_entry_size);
    out = write_aux(stack_buffer, out, AT_PHNUM, elf.program_header_count);
    out = write_aux(stack_buffer, out, AT_PAGESZ, LINUX_PAGE_SIZE);
    out = write_aux(
        stack_buffer,
        out,
        AT_BASE,
        interpreter.map_or(0, |image| image.load_bias),
    );
    out = write_aux(stack_buffer, out, AT_FLAGS, 0);
    out = write_aux(stack_buffer, out, AT_ENTRY, elf.entry_point);
    out = write_aux(stack_buffer, out, AT_HWCAP, 0);
    out = write_aux(stack_buffer, out, AT_CLKTCK, 100);
    out = write_aux(stack_buffer, out, AT_UID, uid as Word);
    out = write_aux(stack_buffer, out, AT_EUID, ids.uid as Word);
    out = write_aux(stack_buffer, out, AT_GID, gid as Word);
    out = write_aux(stack_buffer, out, AT_EGID, ids.gid as Word);
    out = write_aux(stack_buffer, out, AT_SECURE, secure as Word);
    out = write_aux(stack_buffer, out, AT_RANDOM, stack_base + random_guest);
    out = write_aux(stack_buffer, out, AT_EXECFN, stack_base + execfn_guest);
    out = write_aux(stack_buffer, out, AT_PLATFORM, stack_base + platform_guest);
    if vdso != 0 {
        out = write_aux(stack_buffer, out, crate::common::vdso::AT_SYSINFO_EHDR, vdso);
    }
    out = write_aux(stack_buffer, out, AT_NULL, 0);
    // Strings initialize their payload, terminator and alignment padding. The
    // table overwrites every word; only its gap to the strings still needs zero.
    // Bytes below sp_offset never leave this reusable private work buffer.
    unsafe {
        ::core::ptr::write_bytes((stack_buffer + out) as *mut u8, 0, cursor - out);
    }

    let guest_sp = stack_base + sp_offset as Word;
    nanami_runtime::request_process_memory_write(
        pid,
        guest_sp,
        stack_buffer + sp_offset as Word,
        (LINUX_EXEC_STACK_BYTES - sp_offset) as Word,
    )
    .map_err(map_request_error)?;
    if !register_linux_stack_mappings(runtime, pid) {
        return Err(ENOMEM);
    }
    if let Some(process) = runtime.managed_process_mut(pid) {
        process.argument_bounds = if packed { [arg_start, arg_end] } else { [0; 2] };
    }
    if process_diagnostics_enabled(runtime, pid) {
        log_exec_image_entry(runtime, pid, elf.entry_point);
        log_exec_stack(runtime, pid, guest_sp);
    }
    if personality == OsPersonality::FreeBsd {
        let fs_base = install_freebsd_exec_tls(runtime, pid, &elf)?;
        write_exec_registers(pcb, elf.entry_point, guest_sp, fs_base, 0, guest_sp, 0, 0)
            .map_err(|_| EIO)?;
        if !runtime.set_fs_base(pid, fs_base) {
            return Err(ESRCH);
        }
    } else {
        let entry = interpreter.map_or(elf.entry_point, |image| image.entry);
        write_exec_registers(pcb, entry, guest_sp, 0, 0, 0, 0, 0).map_err(|_| EIO)?;
        if !runtime.set_fs_base(pid, 0) {
            return Err(ESRCH);
        }
    }
    Ok(())
}

pub(super) fn push_snapshot_string_to_stack(
    snapshot: &ExecStringSnapshot,
    stack_buffer: Word,
    cursor: usize,
    snapshot_offset: usize,
    len: usize,
    packed: bool,
) -> Result<usize, i32> {
    if snapshot_offset
        .checked_add(len)
        .filter(|end| *end <= snapshot.used)
        .is_none()
    {
        return Err(EINVAL);
    }
    let bytes = unsafe {
        ::core::slice::from_raw_parts(
            (snapshot.buffer as usize + snapshot_offset) as *const u8,
            len,
        )
    };
    let (aligned, start) = push_bytes_to_stack(stack_buffer, cursor, bytes)?;
    Ok(if packed { start } else { aligned })
}

pub(super) fn push_bytes_to_stack(
    stack_buffer: Word,
    cursor: usize,
    bytes: &[u8],
) -> Result<(usize, usize), i32> {
    let next = cursor.checked_sub(bytes.len() + 1).ok_or(ENOMEM)?;
    unsafe {
        ::core::ptr::copy_nonoverlapping(
            bytes.as_ptr(),
            (stack_buffer as usize + next) as *mut u8,
            bytes.len(),
        );
        ::core::ptr::write((stack_buffer as usize + next + bytes.len()) as *mut u8, 0);
    }
    let aligned = align_down_usize(next, 8);
    unsafe {
        ::core::ptr::write_bytes((stack_buffer + aligned) as *mut u8, 0, next - aligned);
    }
    Ok((aligned, next))
}

pub(super) fn write_stack_word(stack_buffer: Word, offset: usize, value: Word) {
    unsafe {
        ::core::ptr::write_unaligned((stack_buffer as usize + offset) as *mut Word, value);
    }
}

pub(super) fn write_aux(stack_buffer: Word, offset: usize, key: Word, value: Word) -> usize {
    write_stack_word(stack_buffer, offset, key);
    write_stack_word(stack_buffer, offset + 8, value);
    offset + 16
}
