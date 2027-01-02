use nanami_client::vfs;
use crate::posix;
use nanami_runtime::{RequestError, Word};

use crate::abi::{ALTER_IO_OFFSET, ALTER_PATH_MAX};
use crate::elf::{parse_elf64_header, parse_elf64_image, ElfError, ElfMetadata};
use crate::state::Runtime;

const PAGE_BYTES: Word = 4096;
#[path = "loader_stream.rs"]
mod stream;
pub(crate) use stream::Builder as SourceBuilder;
#[cfg(test)]
pub(crate) use stream::Builder as TestSourceBuilder;
#[path = "loader_profile.rs"]
mod profile;
pub(crate) use profile::stage as profile_stage;

#[derive(Clone, Copy)]
pub enum LoadError {
    InvalidArgument,
    NotFound,
    PermissionDenied,
    Io,
    InvalidElf,
    UnsupportedElf,
}

pub struct LoadedElfImage {
    pub identity: Word,
    pub mode: Word,
    pub owner: vfs::PathCredentials,
    pub address: Word,
    pub size: Word,
    pub metadata: ElfMetadata,
}

struct FileSnapshot {
    address: Word,
    metadata: Option<ElfMetadata>,
}

struct ImmutableSnapshot {
    address: Word,
    capacity: Word,
    copied: Word,
    readonly: bool,
    source_only: bool,
    metadata: Option<ElfMetadata>,
    version_verified: bool,
}

/// Proof of a fully populated, sealed source. It is not a native CPU mapping.
/// The builder remains its owner until cache transfer or acknowledged release.
pub(crate) struct CompletedSource {
    address: Word,
    capacity: Word,
    size: Word,
    metadata: Option<ElfMetadata>,
}

impl CompletedSource {
    pub(crate) fn address(&self) -> Word { self.address }
    pub(crate) fn size(&self) -> Word { self.size }
    pub(crate) fn owner(&self) -> (Word, Word) { (self.address, self.capacity) }
    pub(crate) fn prefix(&self, bytes: Word) -> Option<Word> {
        super::image_cache::deferred_elf_prefix(self.metadata.as_ref()?, bytes)
    }
}

pub(crate) fn continuation_sources_supported() -> Result<bool, LoadError> {
    if option_env!("NANAMI_ASYNC_FILE_SOURCES") == Some("0")
        || !cfg!(target_arch = "x86_64") || !super::image_cache::IMMUTABLE_STORAGE
        || !super::image_cache::UNMAPPED_SOURCES { return Ok(false); }
    stream::supported()
}

/// Optional ownership transfer, after the caller rechecked its pinned file's
/// content identity. Never evict a slot while a source is being constructed.
pub(crate) fn retain_completed_source(runtime: &mut Runtime, identity: Word, source: &CompletedSource) -> bool {
    if identity >> 32 == 0 || runtime.image_cache.contains(identity, source.size) { return false; }
    let Some(plan) = runtime.image_cache.completed_mapping_replacement(source.size, identity) else { return false; };
    for index in plan.victims.indices() {
        if retire_cached_image(runtime, index).is_err() { return false; }
    }
    runtime.image_cache.insert(plan.slot, identity, source.address, source.size, source.capacity, source.metadata);
    runtime.image_cache.mark_source_only(plan.slot);
    #[cfg(target_os = "none")]
    if option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("1")
        || option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("all") {
        nanami_runtime::println!("[loader.cache] reason=completed identity={:#x} size={} retained={}",
            identity, source.size, runtime.image_cache.retained_bytes());
    }
    true
}

/// mmap uses a fresh identity from its own FD. Writable cold mappings fill
/// only on a whole-file read. Alter owns the snapshots:
/// guests receive copies, or private readonly aliases of immutable RAM.
pub fn file_mapping_source(
    runtime: &mut Runtime,
    fd: Word,
    identity: Word,
    size: Word,
    offset: Word,
    bytes: Word,
) -> Result<Option<Word>, LoadError> {
    mapping_source(runtime, fd, identity, size, offset, bytes, false)
}

/// A readonly mapping can amortize a larger immutable snapshot through aliases.
/// An almost-whole aligned prefix may include one partial trailing file page;
/// writable cold mappings retain whole-file admission and the ordinary cap.
pub fn readonly_file_mapping_source(
    runtime: &mut Runtime, fd: Word, identity: Word, size: Word, offset: Word, bytes: Word,
) -> Result<Option<Word>, LoadError> {
    mapping_source(runtime, fd, identity, size, offset, bytes, true)
}

fn mapping_source(
    runtime: &mut Runtime, fd: Word, identity: Word, size: Word, offset: Word, bytes: Word,
    readonly_alias: bool,
) -> Result<Option<Word>, LoadError> {
    if offset.checked_add(bytes).is_none_or(|end| end > size) {
        return Err(LoadError::InvalidArgument);
    }
    if let Some(cached) = runtime.image_cache.get(identity, size) {
        #[cfg(target_os = "none")]
        if (size >= 2 * 1024 * 1024 && option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("1"))
            || option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("all") {
            nanami_runtime::println!("[loader.cache] reason=hit identity={:#x} size={} offset={} bytes={}", identity, size, offset, bytes);
        }
        return Ok(Some(cached.address + offset));
    }
    // DSO LOAD spans can end a few bytes before nonloaded file metadata.
    // Admit at most one partial trailing page, only for immutable readonly
    // aliases. Keep offset mappings, small probes and writable fills unchanged.
    let readonly_tail = readonly_alias && super::image_cache::IMMUTABLE_STORAGE
        && bytes >= 4096 && bytes & 4095 == 0
        && size.saturating_sub(bytes) < 4096;
    if identity >> 32 == 0
        || size == 0
        || offset != 0
        || (bytes != size && !readonly_tail)
    {
        return Ok(None);
    }
    // Keep scarce owner slots for expensive readonly dependencies. Small
    // cold mappings use the ordinary positioned-read constructor; existing
    // hits (including executable/interpreter owners) remain reusable above.
    if readonly_alias && !runtime.image_cache.admit_readonly_mapping(size) {
        return Ok(None);
    }
    let Some(slot) = mapping_cache_slot(runtime, size, readonly_alias, identity)? else {
        return Ok(None);
    };
    // All selected owners have retired before filling. Reuse the vacant slot
    // without repeating either the miss lookup or the replacement selection.
    let file = fill_file_snapshot(runtime, fd, identity, size,
        ImageBuffer::Mapping { readonly_alias }, Some(slot))?;
    #[cfg(target_os = "none")]
    if (size >= 2 * 1024 * 1024 && option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("1"))
        || option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("all") {
        nanami_runtime::println!("[loader.cache] reason=filled identity={:#x} size={} retained={}", identity, size, runtime.image_cache.retained_bytes());
    }
    #[cfg(target_os = "none")]
    if bytes != size && option_env!("NANAMI_READONLY_TAIL_DIAG") == Some("1") {
        nanami_runtime::println!("[loader] readonly-tail-snapshot fd={} size={} prefix={} extra={}",
            fd, size, bytes, size - bytes);
    }
    Ok(Some(file.address))
}

fn mapping_cache_slot(
    runtime: &mut Runtime, size: Word, readonly_alias: bool, identity: Word,
) -> Result<Option<usize>, LoadError> {
    let plan = runtime.image_cache.mapping_replacement(size, readonly_alias, identity);
    admit_snapshot(runtime, size, identity, plan)
}

fn admit_snapshot(
    runtime: &mut Runtime, size: Word, identity: Word,
    plan: Option<super::image_cache::MappingReplacement>,
) -> Result<Option<usize>, LoadError> {
    let Some(plan) = plan else {
        return Ok(None);
    };
    #[cfg(not(target_os = "none"))]
    let _ = (size, identity);
    #[cfg(target_os = "none")]
    if (size >= 2 * 1024 * 1024 && option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("1"))
        || option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("all") {
        nanami_runtime::println!("[loader.cache] reason=admit identity={:#x} size={} victims={} retained={}", identity, size, plan.victims.indices().count(), runtime.image_cache.retained_bytes());
    }
    for index in plan.victims.indices() {
        retire_cached_image(runtime, index)?;
    }
    Ok(Some(plan.slot))
}

fn retire_cached_image(runtime: &mut Runtime, index: usize) -> Result<(), LoadError> {
    let owner = runtime.image_cache.entry(index).copied().ok_or(LoadError::Io)?;
    if !owner.can_retire() { return Err(LoadError::Io); }
    // Even a negative ACK may have unmapped a prefix. Its source can no longer
    // supply cache hits or an in-place legacy refill, but remains releasable.
    if !runtime.image_cache.begin_retirement(index) { return Err(LoadError::Io); }
    match profile_stage("evict", owner.capacity, ||
        nanami_runtime::request_mapping_release(owner.address, owner.capacity)) {
        Ok(()) => runtime.image_cache.remove(index),
        Err(error) => {
            if matches!(error, RequestError::Transport | RequestError::Protocol) {
                runtime.image_cache.quarantine_retirement(index);
                #[cfg(target_os = "none")]
                nanami_runtime::println!("[loader] snapshot retirement uncertain va={:#x} bytes={}; not retried", owner.address, owner.capacity);
            }
            return Err(LoadError::Io);
        }
    }
    Ok(())
}

#[derive(Clone, Copy)]
enum ImageBuffer {
    Reusable,
    Interpreter { main_address: Word },
    Mapping { readonly_alias: bool },
}

pub fn load_interpreter_elf_image(
    runtime: &mut Runtime,
    path: &[u8],
    main_address: Word,
) -> Result<LoadedElfImage, LoadError> {
    load_interpreter_as(runtime, path, main_address, None)
}

pub(crate) fn load_interpreter_as(
    runtime: &mut Runtime, path: &[u8], main_address: Word, access: ImageAccess<'_>,
) -> Result<LoadedElfImage, LoadError> {
    load_elf_image(runtime, path, ImageBuffer::Interpreter { main_address }, None, access)
}

pub fn load_linux_elf_image(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
) -> Result<LoadedElfImage, LoadError> {
    load_checked_linux_elf(runtime, path_offset, path_len, None, None)
}

pub(crate) fn load_checked_linux_elf(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
    expected: Option<Word>,
    access: ImageAccess<'_>,
) -> Result<LoadedElfImage, LoadError> {
    let (path, path_len) = read_client_path(runtime, path_offset, path_len)?;
    load_elf_image(runtime, &path[..path_len], ImageBuffer::Reusable, expected, access)
}

pub fn validate_linux_elf(
    runtime: &mut Runtime,
    path_offset: Word,
    path_len: Word,
) -> Result<ElfMetadata, LoadError> {
    let (path, path_len) = read_client_path(runtime, path_offset, path_len)?;
    let path = &path[..path_len];
    if runtime.posix_scratch_size < path.len() as Word
        || runtime.posix_read_buffer_size() < (ALTER_IO_OFFSET + 1024) as Word
    {
        return Err(LoadError::InvalidArgument);
    }

    copy_path_to_posix_scratch(runtime, path);
    let fd = posix::posix_open(&runtime.posix, 0, path.len() as Word, 0)
        .map_err(map_load_request_error)?;
    let (read, source) = match runtime.read_posix(fd, ALTER_IO_OFFSET as Word, 1024) {
        Ok(result) => result,
        Err(_) => {
            let _ = posix::posix_close(&runtime.posix, fd);
            return Err(LoadError::Io);
        }
    };
    posix::posix_close(&runtime.posix, fd).map_err(|_| LoadError::Io)?;
    if read < 64 {
        return Err(LoadError::InvalidElf);
    }
    let header = unsafe { ::core::slice::from_raw_parts(source as *const u8, read as usize) };
    parse_elf64_header(header).map_err(map_elf_error)
}

/// Prepared trees use a rooted open for every identity, including root.
/// A nested namespace can change visible IDs but never these backing IDs.
pub(crate) type ImageAccess<'a> = Option<(&'a [u8], vfs::PathCredentials)>;

pub(crate) fn open_script(
    runtime: &Runtime, path_len: Word, access: ImageAccess<'_>,
) -> Result<Word, LoadError> {
    let (path, len) = read_client_path(runtime, 0, path_len)?;
    open_image(runtime, &path[..len], access).map(|(fd, _)| fd)
}

fn open_image(
    runtime: &Runtime, native: &[u8], access: ImageAccess<'_>,
) -> Result<(Word, vfs::PathImageStat), LoadError> {
    use core::mem::size_of;
    use vfs::*;
    if native.is_empty() || native.len() > runtime.posix_scratch_size {
        return Err(LoadError::InvalidArgument);
    }
    let Some((root, ids)) = access else {
        copy_path_to_posix_scratch(runtime, native);
        let fd = posix::posix_open(&runtime.posix, 0, native.len(), 0)
            .map_err(map_load_request_error)?;
        return stat_open_image(runtime, fd);
    };
    let guest = native.strip_prefix(root).filter(|path| path.starts_with(b"/"))
        .ok_or(LoadError::PermissionDenied)?;
    let root_offset = size_of::<PathRequest>() + size_of::<PathCredentials>();
    // The input is one prefixed pathname. Keep both slices in that copy.
    let target = root_offset.checked_add(native.len()).ok_or(LoadError::InvalidArgument)?;
    let output = target.checked_add(size_of::<Word>()).ok_or(LoadError::InvalidArgument)?;
    if root.is_empty() || output.checked_add(size_of::<PathImageStat>()).is_none_or(|end| end > runtime.posix_scratch_size) {
        return Err(LoadError::InvalidArgument);
    }
    let request = PathRequest {
        operation: VFS_PATH_OPEN_EXECUTABLE,
        directory: VFS_PATH_DIRECTORY_ROOT,
        root_offset, root_bytes: root.len(),
        path_offset: root_offset + root.len(), path_bytes: guest.len(),
        target_offset: target, target_bytes: size_of::<Word>(),
        output_offset: output, output_bytes: size_of::<PathImageStat>(),
        flags: VFS_PATH_WITH_CREDENTIALS | VFS_PATH_FOLLOW_FINAL,
    };
    let shm = runtime.posix_scratch as *mut u8;
    unsafe {
        shm.cast::<PathRequest>().write_unaligned(request);
        shm.add(size_of::<PathRequest>()).cast::<PathCredentials>().write_unaligned(ids);
        core::ptr::copy_nonoverlapping(native.as_ptr(), shm.add(root_offset), native.len());
        shm.add(target).cast::<Word>().write_unaligned(0);
        shm.add(output).cast::<PathImageStat>().write_unaligned(PathImageStat::default());
    }
    // Older POSIX and ext2 servers reject nonzero output_bytes before
    // opening anything. Keep exactly the same rooted execute request and
    // IDs. Never retry a transport error or use an unrestricted open.
    let mut opened = crate::posix::posix_rooted_open_request(&runtime.posix, 0);
    let separate_stat = matches!(opened, Err(PathError::Filesystem(VFS_PATH_ERROR_INVALID)));
    if separate_stat {
        let legacy = PathRequest { output_offset: 0, output_bytes: 0, ..request };
        unsafe { shm.cast::<PathRequest>().write_unaligned(legacy); }
        opened = crate::posix::posix_rooted_open_request(&runtime.posix, 0);
    }
    match opened {
        Ok((fd, VFS_FILE_TYPE_REGULAR)) if fd != VFS_PATH_OPEN_NONE => {
            if separate_stat {
                return stat_open_image(runtime, fd);
            }
            let stat = unsafe { shm.add(output).cast::<PathImageStat>().read_unaligned() };
            if !stat.valid() {
                let _ = posix::posix_close(&runtime.posix, fd);
                return Err(LoadError::Io);
            }
            Ok((fd, stat))
        }
        Ok((fd, _)) => {
            if fd != VFS_PATH_OPEN_NONE { let _ = posix::posix_close(&runtime.posix, fd); }
            Err(LoadError::PermissionDenied)
        }
        Err(PathError::Filesystem(VFS_PATH_ERROR_MISSING | VFS_PATH_ERROR_NOT_DIRECTORY)) =>
            Err(LoadError::NotFound),
        Err(PathError::Filesystem(VFS_PATH_ERROR_ACCESS | VFS_PATH_ERROR_PERMISSION |
            VFS_PATH_ERROR_IS_DIRECTORY | VFS_PATH_ERROR_UNSUPPORTED)) => Err(LoadError::PermissionDenied),
        Err(_) => Err(LoadError::Io),
    }
}

fn stat_open_image(runtime: &Runtime, fd: Word) -> Result<(Word, vfs::PathImageStat), LoadError> {
    executable_identity(runtime, fd).map(|info| (fd, info)).inspect_err(|_| {
        let _ = posix::posix_close(&runtime.posix, fd);
    })
}

/// Legacy opens still need the execute check with the cache key.
fn executable_identity(runtime: &Runtime, fd: Word) -> Result<vfs::PathImageStat, LoadError> {
    let (identity, size, kind, _, _) = posix::posix_fstat_flags(
        &runtime.posix, fd,
        posix::POSIX_STAT_INCLUDE_VERSION | posix::POSIX_STAT_REQUIRE_EXECUTABLE,
    ).map_err(|error| match error {
        RequestError::Status(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED) => LoadError::PermissionDenied,
        _ => LoadError::Io,
    })?;
    if kind != posix::POSIX_FILE_TYPE_REGULAR {
        return Err(LoadError::PermissionDenied);
    }
    Ok(vfs::PathImageStat { identity, size, ..Default::default() })
}

fn load_elf_image(
    runtime: &mut Runtime,
    path: &[u8],
    buffer: ImageBuffer,
    expected: Option<Word>,
    access: ImageAccess<'_>,
) -> Result<LoadedElfImage, LoadError> {
    if runtime.posix_scratch_size < path.len() as Word
        || runtime.posix_read_buffer_size() <= ALTER_IO_OFFSET as Word
    {
        return Err(LoadError::InvalidArgument);
    }

    // Size and content identity belong to this open file even if another
    // client renames or replaces the pathname during loading.
    let (fd, stat) = open_image(runtime, path, access)?;
    let result = (|| {
        // Reopening a proc link must never select a replacement file. Check
        // the opened descriptor before reading bytes or consulting the cache.
        if expected.is_some_and(|key| key >> 32 == 0 || key != stat.identity) {
            return Err(LoadError::NotFound);
        }
        load_opened_image(runtime, fd, stat, buffer)
    })();
    let closed = posix::posix_close(&runtime.posix, fd);
    let loaded = result?;
    closed.map_err(|_| LoadError::Io)?;
    Ok(loaded)
}

fn load_opened_image(
    runtime: &mut Runtime,
    fd: Word,
    stat: vfs::PathImageStat,
    buffer: ImageBuffer,
) -> Result<LoadedElfImage, LoadError> {
    let vfs::PathImageStat { identity, size, mode, owner } = stat;
    if size < 64 {
        return Err(LoadError::InvalidElf);
    }
    let file = load_file_snapshot(runtime, fd, identity, size, buffer)?;
    let metadata = if let Some(metadata) = file.metadata {
        metadata
    } else {
        let bytes = unsafe { core::slice::from_raw_parts(file.address as *const u8, size) };
        parse_elf64_image(bytes).map_err(map_elf_error)?
    };
    if matches!(buffer, ImageBuffer::Reusable) {
        runtime.image_cache.note_executable(identity, size, file.address);
    }
    Ok(LoadedElfImage {
        identity,
        mode,
        owner,
        address: file.address,
        size,
        metadata,
    })
}

fn load_file_snapshot(
    runtime: &mut Runtime,
    fd: Word,
    identity: Word,
    size: Word,
    buffer: ImageBuffer,
) -> Result<FileSnapshot, LoadError> {
    if let Some((cached, metadata)) = runtime.image_cache.get_snapshot(identity, size) {
        // mmap constructors only pass this backing identity back to Alpha.
        // Exec/interpreter consumers also read bytes on the native CPU.
        if cached.source_only {
            let owner = image_cache_owner(runtime)?;
            nanami_runtime::request_process_mapping_protect(owner, cached.address, cached.capacity, 1)
                .map_err(|_| LoadError::Io)?;
            runtime.image_cache.mark_source_mapped(identity, size, cached.address);
        }
        return Ok(FileSnapshot {
            address: cached.address,
            metadata,
        });
    }
    let protected_address = match buffer {
        ImageBuffer::Reusable | ImageBuffer::Mapping { .. } => None,
        ImageBuffer::Interpreter { main_address } => Some(main_address),
    };
    let cache_slot = if identity >> 32 != 0 {
        if let ImageBuffer::Mapping { readonly_alias } = buffer {
            mapping_cache_slot(runtime, size, readonly_alias, identity)?
        } else if matches!(buffer, ImageBuffer::Reusable) && size > super::image_cache::MAX_IMAGE_BYTES {
            // A large main can occupy one separate slot within the same
            // owner table. Account for the allocation even on a late failure.
            if let Some(slot) = runtime.image_cache.separate_main_slot(identity, size, || {
                nanami_runtime::request_nanami_info_memory().ok()
                    .map(|info| (info.total_bytes, info.free_bytes))
            }) {
                if runtime.image_cache.entry(slot).is_some() {
                    retire_cached_image(runtime, slot)?;
                }
                let file = fill_file_snapshot(runtime, fd, identity, size, buffer, Some(slot));
                runtime.image_cache.account_main(slot);
                return file;
            }
            // Smaller mains and machines under pressure use ordinary
            // replacement, retiring all victims before filling.
            let plan = runtime.image_cache.completed_mapping_replacement(size, identity);
            admit_snapshot(runtime, size, identity, plan)?
        } else {
            runtime.image_cache.replacement(size, protected_address, identity)
        }
    } else {
        None
    };
    fill_file_snapshot(runtime, fd, identity, size, buffer, cache_slot)
}

fn fill_file_snapshot(
    runtime: &mut Runtime,
    fd: Word,
    identity: Word,
    size: Word,
    buffer: ImageBuffer,
    cache_slot: Option<usize>,
) -> Result<FileSnapshot, LoadError> {
    let mut filled = 0;
    let mut sealed = false;
    let mut source_only = false;
    let mut source_metadata = None;
    let mut version_verified = false;
    let (image, allocation_size) = if let Some(slot) = cache_slot {
        if super::image_cache::IMMUTABLE_STORAGE {
            let unmapped = super::image_cache::UNMAPPED_SOURCES
                && matches!(buffer, ImageBuffer::Mapping { readonly_alias: true });
            let snapshot = create_immutable_snapshot(runtime, slot, size, fd, identity, unmapped)?;
            filled = snapshot.copied;
            sealed = snapshot.readonly;
            source_only = snapshot.source_only;
            source_metadata = snapshot.metadata;
            version_verified = snapshot.version_verified;
            (snapshot.address, snapshot.capacity)
        } else {
            let previous = runtime.image_cache.entry(slot).copied();
            let allocation = match previous.filter(|entry| !entry.retiring() && entry.capacity >= size) {
                Some(entry) => (entry.address, entry.capacity),
                None => {
                    // Alpha may defer physical-page reuse after mapping release.
                    // Reuse each cache buffer in place, and grow geometrically so
                    // eviction and failed reads cannot accumulate unbounded RAM.
                    let capacity = runtime.image_cache.allocation_capacity(slot, size);
                    let allocation =
                        nanami_runtime::request_heap(capacity).map_err(|_| LoadError::Io)?;
                    if allocation.1 < size {
                        let _ = nanami_runtime::request_mapping_release(allocation.0, allocation.1);
                        return Err(LoadError::Io);
                    }
                    if previous.is_some() {
                        if retire_cached_image(runtime, slot).is_err() {
                            let _ =
                                nanami_runtime::request_mapping_release(allocation.0, allocation.1);
                            return Err(LoadError::Io);
                        }
                    }
                    allocation
                }
            };
            // Retain allocation ownership on I/O/parse failure without allowing
            // the partially overwritten buffer to be used as a content hit.
            runtime
                .image_cache
                .insert(slot, 0, allocation.0, 0, allocation.1, None);
            allocation
        }
    } else {
        // Mapping admission was preflighted without yielding. Do not silently
        // add an uncached whole-file copy if that invariant ever changes.
        if matches!(buffer, ImageBuffer::Mapping { .. }) {
            return Err(LoadError::Io);
        }
        let (address, capacity) = if matches!(buffer, ImageBuffer::Interpreter { .. }) {
            (
                &mut runtime.interpreter_image_buffer,
                &mut runtime.interpreter_image_buffer_size,
            )
        } else {
            (
                &mut runtime.exec_image_buffer,
                &mut runtime.exec_image_buffer_size,
            )
        };
        if *address == 0 || *capacity < size {
            let (image, image_size) =
                nanami_runtime::request_heap(size).map_err(|_| LoadError::Io)?;
            if image_size < size {
                let _ = nanami_runtime::request_mapping_release(image, image_size);
                return Err(LoadError::Io);
            }
            if *address != 0 {
                let previous = (*address, *capacity);
                // An unsuccessful release can already have invalidated PTEs
                // or recycled this VA. Do not keep it as a writable buffer.
                *address = 0;
                *capacity = 0;
                if nanami_runtime::request_mapping_release(previous.0, previous.1).is_err() {
                    let _ = nanami_runtime::request_mapping_release(image, image_size);
                    return Err(LoadError::Io);
                }
            }
            *address = image;
            *capacity = image_size;
        }
        (*address, *capacity)
    };
    let result = (|| {
        profile_stage("populate", size, || read_image(runtime, fd, image, size, filled))?;
        if cache_slot.is_none() || !super::image_cache::IMMUTABLE_STORAGE {
            // Reused heap buffers can retain the previous file's final page.
            let padding = (PAGE_BYTES - size % PAGE_BYTES) % PAGE_BYTES;
            let padding = padding.min(allocation_size - size);
            unsafe {
                core::ptr::write_bytes((image as *mut u8).add(size), 0, padding);
            }
        }
        if identity >> 32 != 0 && !version_verified {
            let current =
                posix::posix_fstat_flags(&runtime.posix, fd, posix::POSIX_STAT_INCLUDE_VERSION)
                    .map_err(|_| LoadError::Io)?;
            if current.0 != identity || current.1 != size {
                return Err(LoadError::Io);
            }
        }
        if source_only {
            // Parsed from the stable read window, never from the unmapped
            // backing identity. None also records a non-ELF file accurately.
            Ok(source_metadata)
        } else {
            let bytes = unsafe { core::slice::from_raw_parts(image as *const u8, size) };
            Ok(parse_elf64_image(bytes).ok())
        }
    })();
    let metadata = result?;
    if let Some(slot) = cache_slot {
        if super::image_cache::IMMUTABLE_STORAGE && !sealed {
            // Publish only after a complete fill/version recheck and readonly
            // protection. A failed/partial protection leaves identity zero
            // and its exact allocation owned, but unusable as a cache hit.
            let owner = image_cache_owner(runtime)?;
            profile_stage("seal", allocation_size, || nanami_runtime::request_process_mapping_protect(owner, image, allocation_size, 1))
                .map_err(|_| LoadError::Io)?;
        }
        runtime
            .image_cache
            .insert(slot, identity, image, size, allocation_size, metadata);
        if source_only { runtime.image_cache.mark_source_only(slot); }
    }
    Ok(FileSnapshot {
        address: image,
        metadata,
    })
}

fn image_cache_owner(runtime: &mut Runtime) -> Result<Word, LoadError> {
    if let Some(owner) = runtime.image_cache.owner_pid { return Ok(owner); }
    let owner = nanami_runtime::get_self_pid().map_err(|_| LoadError::Io)?;
    runtime.image_cache.owner_pid = Some(owner);
    Ok(owner)
}

fn create_immutable_snapshot(
    runtime: &mut Runtime,
    slot: usize,
    size: Word,
    fd: Word,
    identity: Word,
    source_only: bool,
) -> Result<ImmutableSnapshot, LoadError> {
    let capacity = runtime.image_cache.allocation_capacity(slot, size);
    if runtime.image_cache.entry(slot).is_some() {
        // Negative ACKs retain a retryable owner but forbid refill. Lost or
        // malformed ACKs quarantine the address instead of risking release of
        // a new owner after VA recycling. PT_INTERP's live main entry was
        // excluded by replacement(), so it cannot be retired here.
        retire_cached_image(runtime, slot)?;
    }
    // Negotiate before the first read. Once a prefix is owned by Alpha,
    // an append failure must leave that owner intact for retirement.
    if source_only && super::image_cache::STREAMED_SOURCES
        && size > runtime.posix_image_read_buffer_size() && stream::supported()? {
        return stream::create(runtime, slot, fd, size, capacity);
    }
    // A complete positioned read fits in one stable service window. Build
    // owned readonly RAM directly from it instead of zeroing the whole image,
    // copying in Alter, then changing every leaf's permissions. A short read
    // keeps its prefix and continues through the ordinary owned-RAM path.
    let verified = runtime.pread_versioned_image(fd, size, identity).map_err(|_| LoadError::Io)?;
    let prefix = if let Some(source) = verified {
        Some((size, source))
    } else if size <= runtime.posix_image_read_buffer_size() {
        let (read, source) = runtime.pread_posix(fd, 0, size, 0).map_err(|_| LoadError::Io)?;
        if read == 0 || read > size { return Err(LoadError::Io); }
        Some((read, source))
    } else { None };
    if let Some((read, source)) = prefix.filter(|&(read, _)| read == size) {
        let constructor = if source_only { nanami_runtime::request_memory_create_source }
            else { nanami_runtime::request_memory_create_readonly };
        let address = profile_stage("readonly-create", capacity, || constructor(capacity, source, read))
            .map_err(|_| LoadError::Io)?;
        // Retain exact ownership before version checking/parsing can fail.
        runtime.image_cache.insert(slot, 0, address, 0, capacity, None);
        let metadata = if source_only {
            runtime.image_cache.mark_source_only(slot);
            let bytes = unsafe { core::slice::from_raw_parts(source as *const u8, read) };
            parse_elf64_image(bytes).ok()
        } else { None };
        return Ok(ImmutableSnapshot { address, capacity, copied: read, readonly: true, source_only,
            metadata, version_verified: verified.is_some() });
    }
    // Unlike request_heap, this RAM object's release drops our physical
    // reference immediately. Future readonly aliases must hold independent
    // references; they may outlive this cache entry without permitting refill
    // of their backing. No guest alias is introduced by this constructor.
    let address = profile_stage("zero-create", capacity, || nanami_runtime::request_memory_create(capacity)).map_err(|_| LoadError::Io)?;
    // request_memory_create returns zeroed, page-aligned storage. In particular
    // the partial final file page cannot expose an earlier snapshot's suffix.
    runtime
        .image_cache
        .insert(slot, 0, address, 0, capacity, None);
    let filled = if let Some((read, source)) = prefix {
        copy_image_prefix(address, source, read);
        read
    } else { 0 };
    Ok(ImmutableSnapshot { address, capacity, copied: filled, readonly: false,
        source_only: false, metadata: None, version_verified: false })
}

fn copy_image_prefix(destination: Word, source: Word, bytes: Word) {
    profile_stage("copy", bytes, || unsafe {
        ::core::ptr::copy_nonoverlapping(source as *const u8, destination as *mut u8, bytes);
    })
}

fn read_image(runtime: &mut Runtime, fd: Word, image: Word, size: Word, mut copied: Word) -> Result<(), LoadError> {
    if copied == size { return Ok(()); }
    // The FD is already open and the caller owns its path bytes separately.
    // No pathname needs to survive in the read window during a snapshot fill.
    let chunk_limit = runtime.posix_image_read_buffer_size();
    if chunk_limit == 0 {
        return Err(LoadError::InvalidArgument);
    }

    while copied < size {
        let chunk = (size - copied).min(chunk_limit);
        // Positioned reads make direct-buffer fallback idempotent: a failed
        // transport cannot silently advance the descriptor's sequential offset.
        let (read, source) = match profile_stage("pread", chunk, || runtime.pread_posix(fd, 0, chunk, copied)) {
            Ok((read, source)) if read != 0 && read <= chunk => (read, source),
            _ => {
                return Err(LoadError::Io);
            }
        };
        copy_image_prefix(image + copied, source, read);
        copied += read;
    }
    Ok(())
}

fn read_client_path(
    runtime: &Runtime,
    path_offset: Word,
    path_len: Word,
) -> Result<([u8; ALTER_PATH_MAX], usize), LoadError> {
    if path_len == 0 || path_len as usize > ALTER_PATH_MAX {
        return Err(LoadError::InvalidArgument);
    }
    if path_offset
        .checked_add(path_len)
        .filter(|end| *end <= runtime.client_shm_size)
        .is_none()
    {
        return Err(LoadError::InvalidArgument);
    }
    let path_len = path_len as usize;
    let mut path = [0; ALTER_PATH_MAX];
    unsafe {
        ::core::ptr::copy_nonoverlapping(
            (runtime.client_shm + path_offset) as *const u8,
            path.as_mut_ptr(),
            path_len,
        );
    }
    Ok((path, path_len))
}

fn copy_path_to_posix_scratch(runtime: &Runtime, path: &[u8]) {
    unsafe {
        ::core::ptr::copy_nonoverlapping(path.as_ptr(), runtime.posix_scratch as *mut u8, path.len());
    }
}

fn map_elf_error(error: ElfError) -> LoadError {
    match error {
        ElfError::Invalid => LoadError::InvalidElf,
        ElfError::Unsupported => LoadError::UnsupportedElf,
    }
}

fn map_load_request_error(error: RequestError) -> LoadError {
    match error {
        RequestError::Status(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT)
        | RequestError::Status(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR) => {
            LoadError::NotFound
        }
        _ => LoadError::Io,
    }
}

pub fn map_load_error_to_status(error: LoadError) -> Word {
    match error {
        LoadError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        LoadError::NotFound => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        LoadError::PermissionDenied => nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
        LoadError::Io => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        LoadError::InvalidElf => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        LoadError::UnsupportedElf => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
    }
}

pub fn map_request_error_to_status(error: RequestError) -> Word {
    match error {
        RequestError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        RequestError::Unsupported => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        RequestError::Transport => nanami_runtime::OS_RESPONSE_FATAL,
        RequestError::Protocol => nanami_runtime::OS_RESPONSE_FATAL,
        RequestError::Status(status) => status,
    }
}
