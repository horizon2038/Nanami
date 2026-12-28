//! Linux PT_INTERP loading. The Linux dynamic linker, not Alter, resolves DSOs.
use crate::elf::ElfMetadata;
use crate::loader::{load_interpreter_as, LoadError, LoadedElfImage};
use nanami_client::vfs::PathCredentials;
use crate::state::Runtime;
use nanami_runtime::Word;

const PAGE: Word = 4096;
const INTERPRETER_BASE: Word = 0x6000_0000;
const MAX_INTERPRETER_BYTES: Word = 16 * 1024 * 1024;

pub struct Interpreter {
    image: LoadedElfImage,
    pub load_bias: Word,
    pub entry: Word,
    base: Word,
    size: Word,
    shared: bool,
}

pub fn prepare(
    runtime: &mut Runtime,
    executable: &LoadedElfImage,
) -> Result<Option<Interpreter>, LoadError> {
    prepare_in_root(runtime, executable, b"/alter/linux")
}

pub fn prepare_in_root(
    runtime: &mut Runtime,
    executable: &LoadedElfImage,
    root: &[u8],
) -> Result<Option<Interpreter>, LoadError> {
    prepare_as(runtime, executable, root, PathCredentials::default())
}

pub(crate) fn prepare_as(
    runtime: &mut Runtime,
    executable: &LoadedElfImage,
    root: &[u8],
    credentials: PathCredentials,
) -> Result<Option<Interpreter>, LoadError> {
    let meta = &executable.metadata;
    if !meta.has_interpreter {
        return Ok(None);
    }
    let end = meta
        .interpreter_offset
        .checked_add(meta.interpreter_size)
        .ok_or(LoadError::InvalidElf)?;
    if end > executable.size {
        return Err(LoadError::InvalidElf);
    }
    let path = unsafe {
        core::slice::from_raw_parts(
            (executable.address + meta.interpreter_offset) as *const u8,
            meta.interpreter_size as usize,
        )
    };
    if path.last() != Some(&0) || path[..path.len() - 1].contains(&0) || path.first() != Some(&b'/')
    {
        return Err(LoadError::InvalidElf);
    }
    let path = &path[..path.len() - 1];
    // Resolve under the Linux root, never the native Nanami filesystem.
    if path
        .split(|&b| b == b'/')
        .any(|component| component == b"..")
    {
        return Err(LoadError::UnsupportedElf);
    }
    // A credentialed open resolves PT_INTERP (including absolute symlinks)
    // in one rooted walk. Only legacy native opens need a canonical name.
    let access = (credentials != PathCredentials::default()).then_some((root, credentials));
    let mut canonical = [0u8; 256];
    let path = if access.is_none() {
        let len = resolve_interpreter(runtime, root, path, &mut canonical)?;
        &canonical[..len]
    } else {
        path
    };
    let prefix = root;
    let mut host_path = [0u8; 256];
    let len = prefix
        .len()
        .checked_add(path.len())
        .filter(|&len| len <= host_path.len())
        .ok_or(LoadError::InvalidArgument)?;
    host_path[..prefix.len()].copy_from_slice(prefix);
    host_path[prefix.len()..len].copy_from_slice(path);
    let image = load_interpreter_as(runtime, &host_path[..len], executable.address, access)?;
    if image.metadata.elf_type != 3 || image.metadata.has_interpreter {
        return Err(LoadError::UnsupportedElf);
    }
    let mut low = Word::MAX;
    let mut high = 0;
    for segment in image
        .metadata
        .segments
        .iter()
        .take(image.metadata.load_segment_count)
    {
        if segment
            .offset
            .checked_add(segment.file_size)
            .filter(|&end| end <= image.size)
            .is_none()
        {
            return Err(LoadError::InvalidElf);
        }
        if segment.memory_size == 0 {
            continue;
        }
        low = low.min(segment.virtual_address & !(PAGE - 1));
        high = high.max(
            segment
                .virtual_address
                .checked_add(segment.memory_size)
                .and_then(|end| end.checked_add(PAGE - 1))
                .ok_or(LoadError::InvalidElf)?
                & !(PAGE - 1),
        );
    }
    let size = high
        .checked_sub(low)
        .filter(|&size| size != 0 && size <= MAX_INTERPRETER_BYTES)
        .ok_or(LoadError::UnsupportedElf)?;
    let main_bias = meta.load_bias();
    for segment in meta.segments.iter().take(meta.load_segment_count) {
        let start = segment
            .virtual_address
            .checked_add(main_bias)
            .ok_or(LoadError::InvalidElf)?;
        let end = start
            .checked_add(segment.memory_size)
            .ok_or(LoadError::InvalidElf)?;
        if start < INTERPRETER_BASE + size && end > INTERPRETER_BASE {
            return Err(LoadError::UnsupportedElf);
        }
    }
    let load_bias = INTERPRETER_BASE
        .checked_sub(low)
        .ok_or(LoadError::UnsupportedElf)?;
    let entry = image
        .metadata
        .entry_point
        .checked_add(load_bias)
        .ok_or(LoadError::InvalidElf)?;
    if entry < INTERPRETER_BASE || entry >= INTERPRETER_BASE + size {
        return Err(LoadError::InvalidElf);
    }
    let shared = cfg!(any(target_arch = "x86_64", test))
        && runtime.image_cache.immutable_range(image.address, image.size)
        && shareable_layout(&image);
    Ok(Some(Interpreter {
        image,
        load_bias,
        entry,
        base: INTERPRETER_BASE,
        size,
        shared,
    }))
}

/// Only complete, disjoint page ranges use the shared constructor. Preserve
/// the ordered legacy installer for overlapping LOADs, gaps and nonzero file
/// padding before an unaligned segment. No source byte may replace a zero.
fn shareable_layout(image: &LoadedElfImage) -> bool {
    if image.address & (PAGE - 1) != 0 {
        return false;
    }
    let bytes = unsafe { core::slice::from_raw_parts(image.address as *const u8, image.size) };
    let mut previous = None;
    let mut shared = false;
    for segment in image.metadata.segments.iter().take(image.metadata.load_segment_count) {
        if segment.memory_size == 0 {
            continue;
        }
        let base = segment.virtual_address & !(PAGE - 1);
        let prefix = segment.virtual_address - base;
        if previous.is_some_and(|end| end != base)
            || segment.file_size > segment.memory_size
            || segment.offset.checked_add(segment.file_size).is_none_or(|end| end > image.size)
            || segment.flags & !7 != 0 || segment.flags & 4 == 0
        {
            return false;
        }
        let Some(end) = segment.virtual_address.checked_add(segment.memory_size)
            .and_then(|end| end.checked_add(PAGE - 1)) else { return false; };
        previous = Some(end & !(PAGE - 1));
        if segment.file_size == 0 {
            continue;
        }
        let Some(offset) = segment.offset.checked_sub(prefix) else { return false; };
        if offset & (PAGE - 1) != 0
            || !bytes.get(offset..segment.offset).is_some_and(zero_filled)
        {
            return false;
        }
        shared |= segment.flags & 2 == 0 && segment.file_size >= PAGE;
    }
    shared
}

fn resolve_interpreter(
    runtime: &Runtime, root: &[u8], path: &[u8], output: &mut [u8],
) -> Result<usize, LoadError> {
    use nanami_client::vfs::*;
    let root_offset = core::mem::size_of::<PathRequest>();
    let path_offset = root_offset + root.len();
    let output_offset = path_offset.checked_add(path.len()).ok_or(LoadError::InvalidArgument)?;
    if output_offset.checked_add(output.len()).is_none_or(|end| end > runtime.posix_shm_size) {
        return Err(LoadError::InvalidArgument);
    }
    let request = PathRequest {
        operation: VFS_PATH_RESOLVE, directory: VFS_PATH_DIRECTORY_ROOT,
        root_offset, root_bytes: root.len(), path_offset, path_bytes: path.len(),
        output_offset, output_bytes: output.len(), flags: VFS_PATH_FOLLOW_FINAL,
        ..PathRequest::default()
    };
    unsafe {
        core::ptr::copy_nonoverlapping(root.as_ptr(), (runtime.posix_shm + root_offset) as *mut u8, root.len());
        core::ptr::copy_nonoverlapping(path.as_ptr(), (runtime.posix_shm + path_offset) as *mut u8, path.len());
        core::ptr::write_unaligned(runtime.posix_shm as *mut PathRequest, request);
    }
    let (bytes, kind) = posix_path_request(runtime.posix_port, 0).map_err(|_| LoadError::Io)?;
    if bytes == 0 || bytes > output.len() || kind != VFS_FILE_TYPE_REGULAR {
        return Err(LoadError::InvalidElf);
    }
    unsafe {
        core::ptr::copy_nonoverlapping((runtime.posix_shm + output_offset) as *const u8, output.as_mut_ptr(), bytes);
    }
    Ok(bytes)
}

pub fn install(pid: Word, interpreter: &Interpreter) -> Result<(), LoadError> {
    if interpreter.shared {
        for segment in interpreter.image.metadata.segments.iter()
            .take(interpreter.image.metadata.load_segment_count).filter(|segment| segment.memory_size != 0)
        {
            let base = (interpreter.load_bias + segment.virtual_address) & !(PAGE - 1);
            let prefix = segment.virtual_address & (PAGE - 1);
            let size = (prefix + segment.memory_size).next_multiple_of(PAGE);
            let copied = if segment.file_size == 0 { 0 } else { prefix + segment.file_size };
            let source = if copied == 0 { 0 } else { interpreter.image.address + segment.offset - prefix };
            let permissions = ((segment.flags & 4) >> 2) | (segment.flags & 2) | ((segment.flags & 1) << 2);
            let shared = if permissions & 2 == 0 { copied & !(PAGE - 1) } else { 0 };
            if shared != 0 {
                nanami_runtime::request_process_map_private_snapshot(pid, base, shared, source, permissions)
                    .map_err(|_| LoadError::Io)?;
            }
            if shared < size {
                nanami_runtime::request_process_map_initialized_protected_at(
                    pid, base + shared, size - shared,
                    if copied > shared { source + shared } else { 0 }, copied - shared, permissions,
                ).map_err(|_| LoadError::Io)?;
            }
        }
        return Ok(());
    }
    let bytes = unsafe {
        core::slice::from_raw_parts(interpreter.image.address as *const u8, interpreter.image.size as usize)
    };
    if let Some((offset, copied)) = linear_file_prefix(
        bytes, &interpreter.image.metadata, interpreter.base - interpreter.load_bias, interpreter.size,
    ) {
        // One constructor supplies the same zeroed span and ordered file bytes.
        // On failure the caller discards this image; never retry a partial map.
        return nanami_runtime::request_process_map_initialized_at(
            pid, interpreter.base, interpreter.size,
            if copied == 0 { 0 } else { interpreter.image.address + offset }, copied,
        ).map_err(|_| LoadError::Io);
    }
    let (base, size) =
        nanami_runtime::request_process_map_anonymous_at(pid, interpreter.base, interpreter.size)
            .map_err(|_| LoadError::Io)?;
    if base != interpreter.base || size != interpreter.size {
        return Err(LoadError::Io);
    }
    for segment in interpreter
        .image
        .metadata
        .segments
        .iter()
        .take(interpreter.image.metadata.load_segment_count)
    {
        if segment.file_size != 0 {
            nanami_runtime::request_process_memory_write(
                pid,
                interpreter.load_bias + segment.virtual_address,
                interpreter.image.address + segment.offset,
                segment.file_size,
            )
            .map_err(|_| LoadError::Io)?;
        }
    }
    Ok(())
}

/// A single file prefix is equivalent only when every LOAD uses one linear
/// translation and every byte outside its file spans is already zero. Keep
/// nonzero padding and reordered/overlapping spans on the ordered write path.
fn linear_file_prefix(
    image: &[u8], metadata: &ElfMetadata, low: Word, size: Word,
) -> Option<(Word, Word)> {
    let mut source_offset = None;
    let mut covered = 0;
    for segment in metadata.segments.iter().take(metadata.load_segment_count) {
        if segment.file_size == 0 { continue; }
        let start = segment.virtual_address.checked_sub(low)?;
        let end = start.checked_add(segment.file_size)?;
        if start < covered || end > size { return None; }
        let offset = segment.offset.checked_sub(start)?;
        if source_offset.is_some_and(|previous| previous != offset) { return None; }
        source_offset = Some(offset);
        let gap_start = offset.checked_add(covered)? as usize;
        let gap_end = offset.checked_add(start)? as usize;
        let file_end = offset.checked_add(end)? as usize;
        // Bounds are checked before reading even a zero-length gap.
        if file_end > image.len() || !zero_filled(image.get(gap_start..gap_end)?) {
            return None;
        }
        covered = end;
    }
    Some((source_offset.unwrap_or(0), covered))
}

// Only owned, initialized image bytes reach this check. Slice chunks keep all
// word loads inside the gap, including unaligned starts and a short tail.
fn zero_filled(bytes: &[u8]) -> bool {
    let mut blocks = bytes.chunks_exact(32);
    for block in &mut blocks {
        let words = u64::from_ne_bytes(block[0..8].try_into().unwrap())
            | u64::from_ne_bytes(block[8..16].try_into().unwrap())
            | u64::from_ne_bytes(block[16..24].try_into().unwrap())
            | u64::from_ne_bytes(block[24..32].try_into().unwrap());
        if words != 0 {
            return false;
        }
    }
    let mut words = blocks.remainder().chunks_exact(8);
    for word in &mut words {
        if u64::from_ne_bytes(word.try_into().unwrap()) != 0 {
            return false;
        }
    }
    words.remainder().iter().all(|byte| *byte == 0)
}

#[cfg(test)]
mod zero_tests {
    extern crate alloc;
    use self::alloc::vec;

    #[test]
    fn word_zero_scan_matches_bytes_at_all_tail_and_poison_positions() {
        for offset in 0..32 {
            for len in [0, 1, 7, 8, 9, 15, 16, 23, 24, 31, 32, 33, 63, 64, 65, 127, 128, 129, 4095, 4096] {
                let mut storage = vec![0xa5; offset + len + 32];
                storage[offset..offset + len].fill(0);
                let check = |storage: &[u8]| {
                    let input = &storage[offset..offset + len];
                    assert_eq!(super::zero_filled(input), input.iter().all(|byte| *byte == 0), "offset={offset} len={len}");
                };
                check(&storage);
                for index in 0..len {
                    storage[offset + index] = 1 << (index % 8);
                    check(&storage);
                    storage[offset + index] = 0;
                }
            }
        }
    }
}

pub fn track(
    runtime: &mut Runtime,
    pid: Word,
    main: &ElfMetadata,
    interpreter: Option<&Interpreter>,
    initial_permissions: bool,
) -> bool {
    // Alpha alone certifies the raw, disjoint, nonzero LOAD layout. Callers
    // consume that acknowledgement before the stopped main image is changed.
    // Keep the ordinary protocol with older Alpha and all exceptional images.
    let bias = main.load_bias();
    for segment in main.segments.iter().take(main.load_segment_count) {
        if segment.memory_size == 0 {
            continue;
        }
        let Some(start) = segment.virtual_address.checked_add(bias) else {
            return false;
        };
        let Some(end) = start
            .checked_add(segment.memory_size)
            .and_then(|end| end.checked_add(PAGE - 1))
        else {
            return false;
        };
        let base = start & !(PAGE - 1);
        let prot = ((segment.flags & 4) >> 2) | (segment.flags & 2) | ((segment.flags & 1) << 2);
        if !runtime.add_mapping(pid, base, (end & !(PAGE - 1)) - base, prot) {
            return false;
        }
        if !initial_permissions && nanami_runtime::request_process_mapping_protect(
            pid,
            base,
            (end & !(PAGE - 1)) - base,
            prot,
        )
        .is_err()
        {
            return false;
        }
    }
    #[cfg(target_os = "none")]
    if initial_permissions && option_env!("NANAMI_INITIAL_RIGHTS_DIAG") == Some("1") {
        use core::sync::atomic::{AtomicUsize, Ordering};
        static REPORTS: AtomicUsize = AtomicUsize::new(0);
        if REPORTS.fetch_add(1, Ordering::Relaxed) < 64 {
            nanami_runtime::println!("[elf.initial-rights] pid={} entry={:#x} loads={} protect-rpcs=0",
                pid, main.entry_point, main.segments.iter().take(main.load_segment_count)
                    .filter(|segment| segment.memory_size != 0).count());
        }
    }
    if let Some(image) = interpreter {
        if !image.shared {
            return runtime.add_mapping(pid, image.base, image.size, 7);
        }
        // Both callers install into a stopped, private VM before exposing it.
        // Readonly aliases must detach before any later WRITE upgrade.
        let Some(process) = runtime.managed_process_mut(pid) else { return false; };
        process.vm_private_shared = true;
        for segment in image.image.metadata.segments.iter()
            .take(image.image.metadata.load_segment_count).filter(|segment| segment.memory_size != 0)
        {
            let start = image.load_bias + segment.virtual_address;
            let base = start & !(PAGE - 1);
            let end = (start + segment.memory_size).next_multiple_of(PAGE);
            let permissions = ((segment.flags & 4) >> 2) | (segment.flags & 2) | ((segment.flags & 1) << 2);
            if !runtime.add_mapping(pid, base, end - base, permissions) {
                return false;
            }
        }
    }
    true
}
