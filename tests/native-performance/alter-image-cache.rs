//! The production ELF loader/cache with only POSIX and Alpha requests mocked.
#![allow(dead_code)]
extern crate self as nanami_client;
extern crate self as nanami_runtime;
use std::cell::RefCell;
pub type Word = usize;
pub const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
pub const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 2;
pub const OS_RESPONSE_FATAL: Word = 3;
pub const OS_RESPONSE_PERMISSION_DENIED: Word = 5;
pub const OS_RESPONSE_ILLEGAL_OPERATION: Word = 4;
#[derive(Clone, Copy, Debug)]
pub enum RequestError {
    Status(Word),
    Transport,
    InvalidArgument,
    Unsupported,
    Protocol,
}
pub mod arch {
    pub const ELF_MACHINE: u16 = 62;
}
pub mod abi {
    pub const ALTER_PATH_MAX: usize = 512;
    pub const ALTER_IO_OFFSET: usize = 128;
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/elf.rs"]
mod elf;
#[path = "../../nanami/servers/apps/alter/shared/src/common/image_cache.rs"]
mod image_cache;
#[path = "../../nanami/servers/apps/alter/shared/src/common/loader.rs"]
mod loader;

#[path = "alter-source-window.rs"]
mod source_window;

#[derive(Default)]
struct Backend {
    memory: Option<(Word, Word)>,
    memory_calls: usize,
    bytes: Vec<u8>,
    identity: Word,
    reads: usize,
    read_ranges: Vec<(Word, Word, Word)>,
    short_read: Option<usize>,
    opens: usize,
    closes: usize,
    allocations: Vec<(Box<[u8]>, bool)>,
    change_during_read: bool,
    fail_read: bool,
    fail_stat: bool,
    legacy_rooted_open: bool,
    rooted_attempts: usize,
    lost_open_reply: bool,
    deny_exec: bool,
    fail_recheck: bool,
    stat_calls: usize,
    versioned_read: bool,
    fail_release: bool,
    fail_release_after: Option<usize>,
    release_fault: Option<(RequestError, bool)>,
    fail_create: bool,
    fail_protect: bool,
    fail_self_pid: bool,
    self_pid_calls: usize,
    reclaimable_creates: usize,
    readonly_creates: usize,
    readonly_create_attempts: usize,
    source_creates: usize,
    poison_source: bool,
    source_addresses: Vec<(Word, Word)>,
    source_progress: Vec<(Word, Word, Word)>,
    source_append_attempts: usize,
    fail_source_append: bool,
    protection_attempts: Vec<(Word, Word, Word, Word)>,
    release_attempts: Vec<(Word, Word)>,
    peak_live_bytes: usize,
}
thread_local! { static BACKEND: RefCell<Backend> = RefCell::new(Backend::default()); }
pub fn get_self_pid() -> Result<Word, RequestError> {
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        backend.self_pid_calls += 1;
        if backend.fail_self_pid {
            return Err(RequestError::Transport);
        }
        Ok(18)
    })
}
#[test]
fn uncertain_cached_retirement_never_replays_against_a_reused_native_address() {
    for error in [RequestError::Transport, RequestError::Protocol] {
        for after in [false, true] {
            let mut window = vec![0; 4096];
            let mut r = fixture(&mut window);
            let first = load(&mut r).address;
            for version in 2..=image_cache::ENTRIES {
                BACKEND.with_borrow_mut(|b| b.identity = version << 32 | 7);
                load(&mut r);
            }
            let next_size = if image_cache::IMMUTABLE_STORAGE { 8193 } else { 16385 };
            BACKEND.with_borrow_mut(|b| {
                b.identity = (image_cache::ENTRIES + 1) << 32 | 7;
                b.bytes = elf_bytes(next_size);
                b.release_fault = Some((error, after));
            });
            assert!(loader::load_interpreter_elf_image(&mut r, b"/elf", 0).is_err());
            assert!(r.image_cache.get(1 << 32 | 7, 8193).is_none());
            assert!(!r.image_cache.immutable_range(first, 1));
            // Model Alpha's acknowledged recycle followed by another native
            // allocation at exactly this VA. The cache no longer owns it.
            BACKEND.with_borrow_mut(|b| {
                b.release_fault = None;
                b.allocations[0].1 = false;
                b.allocations[0].0.fill(0x9b);
            });
            let result = loader::load_interpreter_elf_image(&mut r, b"/elf", 0).ok().unwrap();
            assert_ne!(result.address, first);
            BACKEND.with_borrow(|b| {
                assert_eq!(b.release_attempts.iter().filter(|(address, _)| *address == first).count(), 1);
                assert!(!b.allocations[0].1, "released a replacement owner through an obsolete cache record");
                assert!(b.allocations[0].0.iter().all(|byte| *byte == 0x9b));
            });
        }
    }
}

#[test]
fn quarantined_cache_owners_cannot_supply_hits_ranges_or_replacement_slots() {
    let mut cache = image_cache::ImageCache::new();
    for slot in 0..image_cache::ENTRIES {
        let address = 0x10000 + slot * 0x10000;
        let identity = (slot + 1) << 32 | 7;
        cache.insert(slot, identity, address, 4096, 4096, None);
        assert!(cache.begin_retirement(slot));
        cache.quarantine_retirement(slot);
        assert!(!cache.begin_retirement(slot));
        cache.invalidate(slot);
        assert!(cache.get(identity, 4096).is_none());
        assert!(!cache.immutable_range(address, 1));
        assert!(!cache.entry(slot).unwrap().can_retire());
    }
    assert_eq!(cache.retained_bytes(), image_cache::ENTRIES * 4096);
    assert!(cache.replacement(4096, None, 999 << 32 | 7).is_none());
    assert!(cache.replacement_mapping(4096, true, 999 << 32 | 7).is_none());
    assert!(cache.mapping_replacement(4096, true, 999 << 32 | 7).is_none());
}

#[test]
fn reusable_uncached_buffers_never_reuse_an_unacknowledged_retired_pointer() {
    for interpreter in [false, true] {
        for error in [RequestError::Transport, RequestError::Protocol,
            RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION)] {
            let mut window = vec![0; 65536];
            let mut r = fixture(&mut window);
            // Force the uncached path independently of the executable size.
            BACKEND.with_borrow_mut(|b| {
                b.identity = 7;
                b.bytes = elf_bytes(3 * 1024 * 1024 + 17);
            });
            let first = if interpreter {
                loader::load_interpreter_elf_image(&mut r, b"/elf", 0).ok().unwrap().address
            } else { load(&mut r).address };
            BACKEND.with_borrow_mut(|b| {
                b.bytes = elf_bytes(4 * 1024 * 1024 + 17);
                b.release_fault = Some((error, true));
            });
            window[..4].copy_from_slice(b"/elf");
            let failed = if interpreter { loader::load_interpreter_elf_image(&mut r, b"/elf", 0) }
                else { loader::load_linux_elf_image(&mut r, 0, 4) };
            assert!(failed.is_err());
            assert_eq!(if interpreter { (r.interpreter_image_buffer, r.interpreter_image_buffer_size) }
                else { (r.exec_image_buffer, r.exec_image_buffer_size) }, (0, 0));
            BACKEND.with_borrow_mut(|b| {
                b.release_fault = None;
                b.allocations[0].1 = false;
                b.allocations[0].0.fill(0x9b);
            });
            window[..4].copy_from_slice(b"/elf");
            let result = if interpreter { loader::load_interpreter_elf_image(&mut r, b"/elf", 0) }
                else { loader::load_linux_elf_image(&mut r, 0, 4) };
            assert_ne!(result.ok().unwrap().address, first);
            BACKEND.with_borrow(|b| {
                assert_eq!(b.release_attempts.iter().filter(|(address, _)| *address == first).count(), 1);
                assert!(!b.allocations[0].1);
                assert!(b.allocations[0].0.iter().all(|byte| *byte == 0x9b));
            });
        }
    }
}
pub fn request_process_mapping_protect(
    pid: Word,
    address: Word,
    bytes: Word,
    permissions: Word,
) -> Result<(), RequestError> {
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        backend
            .protection_attempts
            .push((pid, address, bytes, permissions));
        assert_eq!(pid, 18);
        assert_eq!(permissions, 1);
        assert!(backend.allocations.iter().any(|(buffer, released)| {
            !released && buffer.as_ptr() as Word == address && buffer.len() == bytes
        }));
        if backend.fail_protect {
            return Err(RequestError::Transport);
        }
        Ok(())
    })
}
pub struct MemoryInfo {
    pub total_bytes: Word,
    pub free_bytes: Word,
}
pub fn request_nanami_info_memory() -> Result<MemoryInfo, RequestError> {
    BACKEND.with_borrow_mut(|backend| {
        backend.memory_calls += 1;
        let (total_bytes, free_bytes) = backend.memory.ok_or(RequestError::Transport)?;
        Ok(MemoryInfo { total_bytes, free_bytes })
    })
}
pub fn request_heap(bytes: Word) -> Result<(Word, Word), RequestError> {
    BACKEND.with(|b| {
        let mut b = b.borrow_mut();
        let capacity = bytes.next_multiple_of(4096);
        let mut allocation = vec![0xa5; capacity].into_boxed_slice();
        let address = allocation.as_mut_ptr() as Word;
        b.allocations.push((allocation, false));
        Ok((address, capacity))
    })
}
pub fn request_memory_create(bytes: Word) -> Result<Word, RequestError> {
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        if backend.fail_create {
            return Err(RequestError::Transport);
        }
        assert_eq!(bytes % 4096, 0);
        let mut allocation = vec![0; bytes].into_boxed_slice();
        let address = allocation.as_mut_ptr() as Word;
        backend.allocations.push((allocation, false));
        backend.reclaimable_creates += 1;
        let live = backend
            .allocations
            .iter()
            .filter(|(_, released)| !released)
            .map(|(bytes, _)| bytes.len())
            .sum();
        backend.peak_live_bytes = backend.peak_live_bytes.max(live);
        Ok(address)
    })
}
pub fn request_memory_create_readonly(bytes: Word, source: Word, copied: Word) -> Result<Word, RequestError> {
    assert!(source != 0 && copied != 0 && copied <= bytes);
    BACKEND.with(|b| b.borrow_mut().readonly_create_attempts += 1);
    let address = request_memory_create(bytes)?;
    unsafe { std::ptr::copy_nonoverlapping(source as *const u8, address as *mut u8, copied); }
    BACKEND.with(|b| b.borrow_mut().readonly_creates += 1);
    Ok(address)
}
pub fn request_memory_create_source(bytes:Word,source:Word,copied:Word)->Result<Word,RequestError> {
    let address=request_memory_create_readonly(bytes,source,copied)?;
    BACKEND.with_borrow_mut(|b| {
        b.source_creates+=1;
        if b.poison_source {
            let opaque=0x5000_0000_0000+b.source_creates*0x1000_0000;
            b.source_addresses.push((opaque,address));
            Ok(opaque)
        } else {Ok(address)}
    })
}

pub fn request_memory_source_stream_supported() -> Result<bool, RequestError> { Ok(true) }
pub fn request_memory_source_begin(bytes: Word, source: Word, copied: Word) -> Result<Word, RequestError> {
    BACKEND.with_borrow_mut(|backend| {
        if backend.fail_create { return Err(RequestError::Transport); }
        let capacity = bytes.next_multiple_of(4096);
        let mut allocation = vec![0xa5; capacity].into_boxed_slice();
        allocation[..copied].copy_from_slice(unsafe { core::slice::from_raw_parts(source as *const u8, copied) });
        if copied == bytes { allocation[copied..].fill(0); }
        let address = allocation.as_ptr() as Word;
        backend.allocations.push((allocation, false));
        backend.source_progress.push((address, bytes, copied));
        backend.source_creates += 1;
        if backend.poison_source {
            let opaque = 0x5000_0000_0000 + backend.source_creates * 0x1000_0000;
            backend.source_addresses.push((opaque, address));
            backend.source_progress.last_mut().unwrap().0 = opaque;
            Ok(opaque)
        } else { Ok(address) }
    })
}

pub fn request_memory_source_append(address: Word, offset: Word, source: Word, bytes: Word) -> Result<(), RequestError> {
    BACKEND.with_borrow_mut(|backend| {
        backend.source_append_attempts += 1;
        if backend.fail_source_append { return Err(RequestError::Transport); }
        let actual = backend.source_addresses.iter().find(|&&(opaque, _)| opaque == address)
            .map_or(address, |&(_, actual)| actual);
        let progress = backend.source_progress.iter_mut().find(|entry| entry.0 == address).unwrap();
        assert_eq!(offset, progress.2);
        assert!(offset + bytes <= progress.1);
        progress.2 += bytes;
        let size = progress.1;
        let (allocation, released) = backend.allocations.iter_mut().find(|(allocation, _)| allocation.as_ptr() as Word == actual).unwrap();
        assert!(!*released);
        allocation[offset..offset + bytes].copy_from_slice(unsafe { core::slice::from_raw_parts(source as *const u8, bytes) });
        if offset + bytes == size { allocation[size..].fill(0); }
        Ok(())
    })
}
pub fn request_mapping_release(address: Word, size: Word) -> Result<(), RequestError> {
    BACKEND.with(|b| {
        let mut b = b.borrow_mut();
        b.release_attempts.push((address, size));
        if b.fail_release || b.fail_release_after.is_some_and(|count| b.release_attempts.len() > count) {
            return Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION));
        }
        let fault = b.release_fault;
        if let Some((error, false)) = fault { return Err(error); }
        let address=b.source_addresses.iter().find(|&&(opaque,_)|opaque==address)
            .map_or(address,|&(_,actual)|actual);
        let (buffer, released) = b
            .allocations
            .iter_mut()
            .find(|(buffer, _)| buffer.as_ptr() as Word == address)
            .unwrap();
        assert!(!*released);
        assert_eq!(buffer.len(), size);
        *released = true;
        if let Some((error, true)) = fault { return Err(error); }
        Ok(())
    })
}
pub mod vfs {
    use super::*;
    pub use nanami_uapi::vfs::*;
    pub enum PathError { Filesystem(Word), Transport }
    pub fn posix_rooted_open_request(&port: &Word, offset: Word) -> Result<(Word, Word), PathError> {
        assert_eq!(offset, 0);
        let request = unsafe { (port as *const PathRequest).read_unaligned() };
        let ids = unsafe { ((port + size_of::<PathRequest>()) as *const PathCredentials).read_unaligned() };
        assert_eq!(request.operation, VFS_PATH_OPEN_EXECUTABLE);
        assert_eq!(request.flags, VFS_PATH_FOLLOW_FINAL | VFS_PATH_WITH_CREDENTIALS);
        assert_eq!(request.directory, VFS_PATH_DIRECTORY_ROOT);
        assert_eq!(ids, PathCredentials { uid: 70001, gid: 70002 });
        let data = |start, len| unsafe { core::slice::from_raw_parts((port + start) as *const u8, len) };
        assert_eq!(data(request.root_offset, request.root_bytes), b"/root");
        assert_eq!(data(request.path_offset, request.path_bytes), b"/elf");
        assert_eq!(data(request.target_offset, request.target_bytes), &0usize.to_le_bytes());
        BACKEND.with_borrow_mut(|b| b.rooted_attempts += 1);
        if BACKEND.with_borrow(|b| b.lost_open_reply) { return Err(PathError::Transport); }
        if BACKEND.with_borrow(|b| b.legacy_rooted_open) {
            if request.output_bytes != 0 { return Err(PathError::Filesystem(VFS_PATH_ERROR_INVALID)); }
            return Ok((7, VFS_FILE_TYPE_REGULAR));
        }
        if BACKEND.with_borrow(|b| b.deny_exec) { return Err(PathError::Filesystem(VFS_PATH_ERROR_ACCESS)); }
        assert!(PathImageStat::requested(&request));
        let info = BACKEND.with_borrow(|b| PathImageStat { identity: b.identity, size: b.bytes.len(), ..Default::default() });
        let output = (port + request.output_offset) as *mut PathImageStat;
        assert_eq!(unsafe { output.read_unaligned() }, PathImageStat::default());
        if !BACKEND.with_borrow(|b| b.fail_stat) { unsafe { output.write_unaligned(info); } }
        Ok((7, VFS_FILE_TYPE_REGULAR))
    }
}
pub mod posix {
    pub use super::vfs::posix_rooted_open_request;
    use super::*;
    pub const POSIX_STAT_INCLUDE_VERSION: Word = 2;
    pub const POSIX_STAT_REQUIRE_EXECUTABLE: Word = 16;
    pub const POSIX_FILE_TYPE_REGULAR: Word = 1;
    pub fn posix_open(_: &Word, _: Word, _: Word, _: Word) -> Result<Word, RequestError> {
        BACKEND.with(|b| b.borrow_mut().opens += 1);
        Ok(7)
    }
    pub fn posix_close(_: &Word, fd: Word) -> Result<(), RequestError> {
        assert_eq!(fd, 7);
        BACKEND.with(|b| b.borrow_mut().closes += 1);
        Ok(())
    }
    pub fn posix_fstat_flags(
        _: &Word,
        fd: Word,
        flags: Word,
    ) -> Result<(Word, Word, Word, Word, Word), RequestError> {
        assert_eq!(fd, 7);
        assert_eq!(flags & !POSIX_STAT_REQUIRE_EXECUTABLE, POSIX_STAT_INCLUDE_VERSION);
        BACKEND.with(|b| {
            let mut b = b.borrow_mut();
            b.stat_calls += 1;
            if flags & POSIX_STAT_REQUIRE_EXECUTABLE != 0 && b.deny_exec {
                return Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED));
            }
            if b.fail_stat || (b.fail_recheck && b.reads != 0) {
                return Err(RequestError::Transport);
            }
            Ok((b.identity, b.bytes.len(), POSIX_FILE_TYPE_REGULAR, 0, 0))
        })
    }
}
mod state {
    use super::*;
    pub struct Runtime {
        pub posix: Word,
        pub posix_scratch: Word,
        pub posix_scratch_size: Word,
        pub client_shm: Word,
        pub client_shm_size: Word,
        pub exec_image_buffer: Word,
        pub exec_image_buffer_size: Word,
        pub interpreter_image_buffer: Word,
        pub interpreter_image_buffer_size: Word,
        pub image_cache: image_cache::ImageCache,
    }
    impl Runtime {
        pub fn posix_read_buffer_size(&self) -> Word {
            self.posix_scratch_size.min(65536)
        }
        pub fn posix_image_read_buffer_size(&self) -> Word { self.posix_scratch_size }
        pub fn pread_versioned_image(
            &self, fd: Word, size: Word, identity: Word,
        ) -> Result<Option<Word>, RequestError> {
            if !BACKEND.with(|b| b.borrow().versioned_read) || size > self.posix_scratch_size {
                return Ok(None);
            }
            if !BACKEND.with(|b| {
                let b = b.borrow();
                b.identity == identity && b.bytes.len() == size
            }) {
                return Err(RequestError::Protocol);
            }
            self.pread_posix(fd, 0, size, 0).map(|(_, source)| Some(source))
        }
        pub fn pread_posix(
            &self,
            fd: Word,
            out: Word,
            len: Word,
            offset: Word,
        ) -> Result<(Word, Word), RequestError> {
            assert_eq!(fd, 7);
            BACKEND.with(|b| {
                let mut b = b.borrow_mut();
                b.reads += 1;
                b.read_ranges.push((out, len, offset));
                if b.fail_read {
                    return Err(RequestError::Transport);
                }
                let count = len.min(b.bytes.len().saturating_sub(offset)).min(b.short_read.unwrap_or(usize::MAX));
                assert!(out + count <= self.posix_scratch_size);
                unsafe {
                    std::ptr::copy_nonoverlapping(
                        b.bytes.as_ptr().add(offset),
                        (self.posix_scratch + out) as *mut u8,
                        count,
                    );
                }
                if b.change_during_read {
                    b.identity += 1 << 32;
                }
                Ok((count, self.posix_scratch + out))
            })
        }
        pub fn read_posix(
            &self,
            fd: Word,
            out: Word,
            len: Word,
        ) -> Result<(Word, Word), RequestError> {
            self.pread_posix(fd, out, len, 0)
        }
    }
}
#[test]
fn program_header_fields_and_truncation_with_padded_strides() {
    fn signature(m: &elf::ElfMetadata) -> Vec<usize> {
        let mut out = vec![m.elf_type, m.entry_point, m.program_header_offset,
            m.program_header_entry_size, m.program_header_count, m.load_segment_count,
            m.has_interpreter as usize, m.interpreter_offset, m.interpreter_size,
            m.program_header_vaddr, m.tls_vaddr, m.tls_file_size, m.tls_memory_size, m.tls_align];
        for s in m.segments.iter().chain(core::iter::once(&m.first_load)) {
            out.extend([s.offset, s.virtual_address, s.file_size, s.memory_size, s.flags]);
        }
        out
    }
    for phoff in [64usize, 80, 4096] {
        for stride in [56usize, 57, 64, 128] {
            let end = phoff + 4 * stride;
            let mut bytes = vec![0xa5; end + 16];
            bytes[..64].fill(0);
            bytes[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
            bytes[16..18].copy_from_slice(&2u16.to_le_bytes());
            bytes[18..20].copy_from_slice(&62u16.to_le_bytes());
            bytes[24..32].copy_from_slice(&0x400080u64.to_le_bytes());
            bytes[32..40].copy_from_slice(&(phoff as u64).to_le_bytes());
            bytes[54..56].copy_from_slice(&(stride as u16).to_le_bytes());
            bytes[56..58].copy_from_slice(&4u16.to_le_bytes());
            let size = bytes.len();
            for (i, kind) in [1u32, 6, 7, 3].into_iter().enumerate() {
                let h = &mut bytes[phoff + i * stride..phoff + i * stride + 56];
                h.fill(0);
                h[..4].copy_from_slice(&kind.to_le_bytes());
                let (flags, offset, address, file, memory, align) = match kind {
                    1 => (5u32, 0u64, 0x400000u64, size as u64, (size + 128) as u64, 4096u64),
                    6 => (4, 0, 0x401234, 0, 0, 0),
                    7 => (6, 0, 0x402000, 17, 64, 32),
                    3 => (4, end as u64, 0, 7, 0, 0),
                    _ => unreachable!(),
                };
                h[4..8].copy_from_slice(&flags.to_le_bytes());
                for (at, value) in [(8, offset), (16, address), (32, file), (40, memory), (48, align)] {
                    h[at..at + 8].copy_from_slice(&value.to_le_bytes());
                }
            }
            bytes[end..end + 7].copy_from_slice(b"/ld.so\0");
            let mut expected = vec![2, 0x400080, phoff, stride, 4, 1, 1, end, 7,
                0x401234, 0x402000, 17, 64, 32];
            expected.extend([0, 0x400000, size, size + 128, 5]);
            expected.extend([0; 15 * 5]);
            expected.extend([0, 0x400000, size, size + 128, 5]);
            assert_eq!(signature(&elf::parse_elf64_header(&bytes).unwrap()), expected);
            assert_eq!(signature(&elf::parse_elf64_image(&bytes).unwrap()), expected);
            for cut in 0..end {
                assert!(elf::parse_elf64_header(&bytes[..cut]).is_err(), "phoff={phoff} stride={stride} cut={cut}");
            }
            assert_eq!(signature(&elf::parse_elf64_header(&bytes[..end]).unwrap()), expected);
        }
    }
}

fn elf_bytes(size: usize) -> Vec<u8> {
    let mut b = vec![0; size];
    b[..6].copy_from_slice(b"\x7fELF\x02\x01");
    b[16..18].copy_from_slice(&2u16.to_le_bytes());
    b[18..20].copy_from_slice(&62u16.to_le_bytes());
    b[24..32].copy_from_slice(&0x400080u64.to_le_bytes());
    b[32..40].copy_from_slice(&64u64.to_le_bytes());
    b[54..56].copy_from_slice(&56u16.to_le_bytes());
    b[56..58].copy_from_slice(&1u16.to_le_bytes());
    b[64..68].copy_from_slice(&1u32.to_le_bytes());
    b[68..72].copy_from_slice(&5u32.to_le_bytes());
    b[80..88].copy_from_slice(&0x400000u64.to_le_bytes());
    b[96..104].copy_from_slice(&(size as u64).to_le_bytes());
    b[104..112].copy_from_slice(&(size as u64).to_le_bytes());
    b
}

#[test]
fn elf_prefix_validates_complete_file_bounds_without_reading_an_absent_payload() {
    let bytes = elf_bytes(8 * 1024 * 1024);
    let prefix = &bytes[..4096];
    let metadata = elf::parse_elf64_image_prefix(prefix, bytes.len()).unwrap();
    assert_eq!(metadata.segments[0].file_size, bytes.len());
    assert!(elf::parse_elf64_image(prefix).is_err());
    assert!(elf::parse_elf64_image_prefix(prefix, bytes.len() - 1).is_err());
    assert!(elf::parse_elf64_image_prefix(prefix, prefix.len() - 1).is_err());
    assert!(elf::parse_elf64_image_prefix(&prefix[..100], bytes.len()).is_err());
}

#[test]
fn bounded_source_pieces_own_every_byte_before_the_read_window_is_reused() {
    for opaque in [false, true] {
      for short in [None, Some(17), Some(4093), Some(8193)] {
        let size: usize = 4 * 4096 + 19;
        let capacity = size.next_multiple_of(4096);
        let mut window = vec![0; 8192];
        let mut runtime = fixture(&mut window);
        let expected: Vec<_> = (0..size).map(|offset| (offset % 239) as u8).collect();
        BACKEND.with_borrow_mut(|backend| {
            backend.bytes = expected.clone(); backend.short_read = short; backend.poison_source = opaque;
        });
        let mut builder = loader::TestSourceBuilder::new(size, capacity, None).ok().unwrap();
        assert_eq!(builder.owner(), None);
        for step in 1..=5 {
            let done = builder.advance(&mut runtime, 7, 4096).ok().unwrap();
            let copied = (step * 4096).min(size);
            assert_eq!(builder.copied(), copied);
            assert_eq!(done, copied == size);
            assert_eq!(runtime.image_cache.retained_bytes(), 0);
            window.fill(0xee);
            BACKEND.with_borrow(|backend| {
                assert_eq!(backend.source_creates, 1);
                assert_eq!(backend.source_progress[0].2, copied);
                let allocation = &backend.allocations[0].0;
                assert_eq!(&allocation[..copied], &expected[..copied]);
                let tail = if done { 0 } else { 0xa5 };
                assert!(allocation[copied..].iter().all(|&byte| byte == tail));
            });
        }
        let reads = BACKEND.with_borrow(|backend| backend.reads);
        assert_eq!(builder.advance(&mut runtime, 7, 1).ok(), Some(true));
        BACKEND.with_borrow(|backend| assert_eq!(backend.reads, reads));
        let (address, bytes) = builder.owner().unwrap();
        assert_eq!(bytes, capacity);
        request_mapping_release(address, bytes).unwrap();
      }
    }
}

#[test]
fn bounded_source_failure_retains_the_exact_owner_and_never_replays_an_append() {
    let size = 4 * 4096 + 17;
    let mut window = vec![0; 4096];
    let mut runtime = fixture(&mut window);
    BACKEND.with_borrow_mut(|backend| { backend.bytes = elf_bytes(size); backend.poison_source = true; });
    let mut builder = loader::TestSourceBuilder::new(size, size.next_multiple_of(4096), None).ok().unwrap();
    assert_eq!(builder.advance(&mut runtime, 7, 4096).ok(), Some(false));
    let owner = builder.owner().unwrap();
    BACKEND.with_borrow_mut(|backend| backend.fail_source_append = true);
    assert!(builder.advance(&mut runtime, 7, 4096).is_err());
    assert_eq!(builder.owner(), Some(owner));
    assert_eq!(builder.copied(), 4096);
    let reads = BACKEND.with_borrow(|backend| backend.reads);
    BACKEND.with_borrow_mut(|backend| backend.fail_source_append = false);
    assert!(builder.advance(&mut runtime, 7, 4096).is_err());
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.reads, reads);
        assert_eq!(backend.source_append_attempts, 1);
        assert_eq!(backend.source_progress[0].2, 4096);
    });
    assert_eq!(runtime.image_cache.retained_bytes(), 0);
    request_mapping_release(owner.0, owner.1).unwrap();
}

#[test]
fn bounded_source_rejects_invalid_pieces_before_io_and_keeps_begin_failure_terminal() {
    assert!(loader::TestSourceBuilder::new(0, 0, None).is_err());
    assert!(loader::TestSourceBuilder::new(17, 17, None).is_err());
    assert!(loader::TestSourceBuilder::new(usize::MAX, 4096, None).is_err());
    for budget in [0, 4097] {
        let mut window = vec![0; 4096];
        let mut runtime = fixture(&mut window);
        let mut builder = loader::TestSourceBuilder::new(8193, 12288, None).ok().unwrap();
        assert!(builder.advance(&mut runtime, 7, budget).is_err());
        assert!(builder.advance(&mut runtime, 7, 4096).is_err());
        assert_eq!(builder.owner(), None);
        BACKEND.with_borrow(|backend| assert_eq!(backend.reads, 0));
    }
    let mut window = vec![0; 4096];
    let mut runtime = fixture(&mut window);
    BACKEND.with_borrow_mut(|backend| backend.fail_create = true);
    let mut builder = loader::TestSourceBuilder::new(8193, 12288, None).ok().unwrap();
    assert!(builder.advance(&mut runtime, 7, 4096).is_err());
    let reads = BACKEND.with_borrow(|backend| backend.reads);
    BACKEND.with_borrow_mut(|backend| backend.fail_create = false);
    assert!(builder.advance(&mut runtime, 7, 4096).is_err());
    assert_eq!(builder.owner(), None);
    BACKEND.with_borrow(|backend| { assert_eq!(backend.reads, reads); assert_eq!(backend.source_creates, 0); });
}

#[test]
fn bounded_source_eof_keeps_only_acknowledged_bytes_and_does_not_publish_a_cache_hit() {
    for available in [17, 4096 + 17] {
        let mut window = vec![0; 4096];
        let mut runtime = fixture(&mut window);
        BACKEND.with_borrow_mut(|backend| backend.bytes = vec![0x39; available]);
        let mut builder = loader::TestSourceBuilder::new(8193, 12288, None).ok().unwrap();
        assert!(builder.advance(&mut runtime, 7, 8193).is_err());
        assert_eq!(builder.copied(), available & !4095);
        assert_eq!(builder.owner().is_some(), available >= 4096);
        assert_eq!(runtime.image_cache.retained_bytes(), 0);
        let reads = BACKEND.with_borrow(|backend| backend.reads);
        assert!(builder.advance(&mut runtime, 7, 4096).is_err());
        BACKEND.with_borrow(|backend| assert_eq!(backend.reads, reads));
        if let Some((address, bytes)) = builder.owner() { request_mapping_release(address, bytes).unwrap(); }
    }
}

#[test]
fn bounded_large_source_advances_without_a_synchronous_whole_file_read_or_early_cache_entry() {
    let size = 96 * 1024 * 1024 + 17;
    let mut window = vec![0; 64 * 1024];
    let mut runtime = fixture(&mut window);
    BACKEND.with_borrow_mut(|backend| { backend.bytes = elf_bytes(size); backend.poison_source = true; });
    let mut builder = loader::TestSourceBuilder::new(size, size.next_multiple_of(4096), None).ok().unwrap();
    let mut previous = 0;
    let mut pieces = 0;
    loop {
        let done = builder.advance(&mut runtime, 7, 2 * 1024 * 1024).ok().unwrap();
        let copied = builder.copied();
        assert!(copied > previous && copied - previous <= 2 * 1024 * 1024);
        assert_eq!(runtime.image_cache.retained_bytes(), 0);
        previous = copied;
        pieces += 1;
        if done { break; }
    }
    assert_eq!(pieces, 49);
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.source_creates, 1);
        assert_eq!(&backend.allocations[0].0[..size], &backend.bytes);
        assert!(backend.allocations[0].0[size..].iter().all(|&byte| byte == 0));
        assert!(backend.read_ranges.iter().all(|&(_, bytes, _)| bytes <= 64 * 1024));
    });
    let owner = builder.owner().unwrap();
    request_mapping_release(owner.0, owner.1).unwrap();
}

#[test]
fn completed_source_reuse_avoids_a_second_large_read_without_relaxing_synchronous_admission() {
    if !image_cache::IMMUTABLE_STORAGE || image_cache::MAX_RETAINED_BYTES <= image_cache::MAX_MAPPING_BYTES { return; }
    let size = image_cache::MAX_MAPPING_BYTES + 17;
    let identity = 1 << 32 | 7;
    let mut window = vec![0; 64 * 1024];
    let mut runtime = fixture(&mut window);
    BACKEND.with_borrow_mut(|b| { b.bytes = elf_bytes(size); b.poison_source = true; });
    assert!(runtime.image_cache.mapping_replacement(size, true, identity).is_none());
    let mut builder = loader::TestSourceBuilder::new(size, size.next_multiple_of(4096), None).ok().unwrap();
    assert!(builder.completed().is_err());
    while !builder.advance(&mut runtime, 7, 2 * 1024 * 1024).ok().unwrap() {
        assert!(builder.completed().is_err());
        assert!(!runtime.image_cache.contains(identity, size));
    }
    let source = builder.completed().ok().unwrap();
    assert!(loader::retain_completed_source(&mut runtime, identity, &source));
    let reads = BACKEND.with_borrow(|b| b.reads);
    let address = loader::readonly_file_mapping_source(&mut runtime, 7, identity, size, 4096, 8192).ok().unwrap();
    assert_eq!(address, Some(source.address() + 4096));
    BACKEND.with_borrow(|b| assert_eq!(b.reads, reads));
    assert!(!loader::retain_completed_source(&mut runtime, identity, &source));
    assert_eq!(runtime.image_cache.retained_bytes(), size.next_multiple_of(4096));
    let entry = *runtime.image_cache.get(identity, size).unwrap();
    assert!(entry.source_only);
    assert!(runtime.image_cache.retained_bytes() <= image_cache::MAX_RETAINED_BYTES);
    request_mapping_release(entry.address, entry.capacity).unwrap();
}

#[test]
fn streamed_source_loader_preserves_short_read_bytes_padding_identity_and_source_ownership() {
    if !image_cache::STREAMED_SOURCES { return; }
    for short in [None, Some(17), Some(4093), Some(8193)] {
        let size = 128 * 1024 + 19;
        let mut window = vec![0; 64 * 1024];
        let mut runtime = fixture(&mut window);
        let mut expected = elf_bytes(size);
        for (offset, byte) in expected.iter_mut().enumerate().skip(4096) { *byte = (offset % 239) as u8; }
        BACKEND.with_borrow_mut(|backend| { backend.bytes = expected.clone(); backend.short_read = short; });
        let address = loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, size, 0, size).ok().unwrap().unwrap();
        assert_eq!(unsafe { core::slice::from_raw_parts(address as *const u8, size) }, expected);
        assert!(unsafe { core::slice::from_raw_parts((address + size) as *const u8, size.next_multiple_of(4096) - size) }.iter().all(|&byte| byte == 0));
        let entry = runtime.image_cache.get(1 << 32 | 7, size).unwrap();
        assert!(entry.source_only);
        assert_eq!(entry.address, address);
        BACKEND.with_borrow(|backend| {
            assert_eq!(backend.source_creates, 1);
            assert_eq!(backend.reclaimable_creates, 0);
            assert!(backend.protection_attempts.is_empty());
            assert_eq!(backend.source_progress[0].2, size);
        });
    }
}

#[test]
fn streamed_source_loader_does_not_publish_changed_file_identity_after_sealing() {
    if !image_cache::STREAMED_SOURCES { return; }
    let size = 128 * 1024 + 19;
    let mut window = vec![0; 64 * 1024];
    let mut runtime = fixture(&mut window);
    BACKEND.with_borrow_mut(|backend| { backend.bytes = elf_bytes(size); backend.change_during_read = true; });
    assert!(loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, size, 0, size).is_err());
    assert!(runtime.image_cache.get(1 << 32 | 7, size).is_none());
    assert_eq!(runtime.image_cache.retained_bytes(), size.next_multiple_of(4096));
    let failed = runtime.image_cache.entry(0).unwrap();
    assert_eq!(failed.identity, 0);
    assert!(failed.source_only);
}

#[test]
fn streamed_source_loader_retains_failed_append_without_replay_and_retires_before_replacement() {
    if !image_cache::STREAMED_SOURCES { return; }
    // This is a retirement test, not a tiny-cold-admission test. Keep the
    // failed source admissible when all small-owner slots are occupied.
    let size = 256 * 1024 + 19;
    let mut window = vec![0; 64 * 1024];
    let mut runtime = fixture(&mut window);
    BACKEND.with_borrow_mut(|backend| {
        backend.bytes = elf_bytes(size);
        backend.fail_source_append = true;
    });
    assert!(loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, size, 0, size).is_err());
    assert!(runtime.image_cache.get(1 << 32 | 7, size).is_none());
    let failed = *runtime.image_cache.entry(0).unwrap();
    assert_eq!(failed.identity, 0);
    assert_eq!(failed.size, 0);
    assert!(failed.source_only);
    BACKEND.with_borrow(|backend| assert_eq!(backend.source_append_attempts, 1));
    // Fill empty metadata slots so the next pure replacement plan must retire
    // the oldest failed owner, rather than admitting into another empty slot.
    for slot in 1..image_cache::ENTRIES {
        let address = request_memory_create(4096).unwrap();
        runtime.image_cache.insert(slot, 1 << 32 | (100 + slot), address, 4096, 4096, None);
    }
    BACKEND.with_borrow_mut(|backend| {
        backend.fail_source_append = false;
        backend.fail_release = true;
    });
    assert!(loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, size, 0, size).is_err());
    assert_eq!(runtime.image_cache.entry(0).unwrap().address, failed.address);
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.source_append_attempts, 1);
        assert_eq!(backend.source_creates, 1);
    });
    BACKEND.with_borrow_mut(|backend| backend.fail_release = false);
    let address = loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, size, 0, size)
        .ok().unwrap().unwrap();
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.source_creates, 2);
        assert!(backend.allocations.iter().any(|(bytes, released)| bytes.as_ptr() as Word == failed.address && *released));
    });
    assert_eq!(unsafe { core::slice::from_raw_parts(address as *const u8, size) }, elf_bytes(size));
}
fn fixture(shm: &mut [u8]) -> state::Runtime {
    BACKEND.with(|b| {
        *b.borrow_mut() = Backend {
            bytes: elf_bytes(8193),
            identity: 1 << 32 | 7,
            ..Backend::default()
        }
    });
    state::Runtime {
        posix: 1,
        posix_scratch: shm.as_mut_ptr() as Word,
        posix_scratch_size: shm.len(),
        client_shm: shm.as_mut_ptr() as Word,
        client_shm_size: shm.len(),
        exec_image_buffer: 0,
        exec_image_buffer_size: 0,
        interpreter_image_buffer: 0,
        interpreter_image_buffer_size: 0,
        image_cache: image_cache::ImageCache::new(),
    }
}
fn load(runtime: &mut state::Runtime) -> loader::LoadedElfImage {
    unsafe {
        std::ptr::copy_nonoverlapping(b"/elf".as_ptr(), runtime.client_shm as *mut u8, 4);
    }
    loader::load_linux_elf_image(runtime, 0, 4).unwrap_or_else(|_| panic!("ELF load failed"))
}

#[test]
fn guest_exec_checks_the_backing_ids_on_each_open_even_with_a_cached_image() {
    use loader::LoadError;
    let mut window = vec![0; 65536];
    let mut runtime = fixture(&mut window);
    runtime.posix = runtime.posix_scratch;
    let ids = vfs::PathCredentials { uid: 70001, gid: 70002 };
    let access = Some((b"/root".as_slice(), ids));
    let mut exec = |native: &[u8]| {
        window[..native.len()].copy_from_slice(native);
        loader::load_checked_linux_elf(&mut runtime, 0, native.len(), None, access)
    };
    let initial = exec(b"/root/elf").ok().unwrap();
    let reads = BACKEND.with_borrow(|b| b.reads);
    let stats = BACKEND.with_borrow(|b| b.stat_calls);
    assert_eq!(exec(b"/root/elf").ok().unwrap().identity, initial.identity);
    // A rooted open returns its own version and size. A hit still needs
    // that open, but should have no follow-up stat or read requests.
    BACKEND.with_borrow(|b| assert_eq!((b.stat_calls, b.reads), (stats, reads)));
    BACKEND.with_borrow_mut(|b| b.deny_exec = true);
    for path in [b"/root/elf".as_slice(), b"/rootfs/elf", b"/elf"] {
        assert!(matches!(exec(path), Err(LoadError::PermissionDenied)));
    }
    window[..9].copy_from_slice(b"/root/elf");
    assert!(matches!(loader::open_script(&runtime, 9, access), Err(LoadError::PermissionDenied)));
    assert!(matches!(loader::load_interpreter_as(&mut runtime, b"/root/elf", initial.address, access),
        Err(LoadError::PermissionDenied)));
    BACKEND.with_borrow(|b| {
        assert_eq!((b.opens, b.stat_calls, b.closes), (0, stats, 2));
        assert_eq!(b.reads, reads);
    });
}

#[test]
fn older_rooted_opens_keep_the_same_credentials_and_require_a_separate_stat() {
    let mut window = vec![0; 65536];
    let mut runtime = fixture(&mut window);
    runtime.posix = runtime.posix_scratch;
    let ids = vfs::PathCredentials { uid: 70001, gid: 70002 };
    let access = Some((b"/root".as_slice(), ids));
    let mut open = || {
        window[..9].copy_from_slice(b"/root/elf");
        loader::open_script(&runtime, 9, access)
    };
    BACKEND.with_borrow_mut(|b| b.legacy_rooted_open = true);
    let fd = open().ok().unwrap();
    posix::posix_close(&runtime.posix, fd).unwrap();
    BACKEND.with_borrow_mut(|b| b.deny_exec = true);
    assert!(matches!(open(), Err(loader::LoadError::PermissionDenied)));
    BACKEND.with_borrow(|b| assert_eq!((b.rooted_attempts, b.stat_calls, b.closes, b.opens), (4, 2, 2, 0)));
    BACKEND.with_borrow_mut(|b| b.lost_open_reply = true);
    assert!(matches!(open(), Err(loader::LoadError::Io)));
    BACKEND.with_borrow(|b| assert_eq!((b.rooted_attempts, b.stat_calls, b.closes, b.opens), (5, 2, 2, 0)));
}

#[test]
fn guest_open_with_missing_stat_closes_its_fd_before_any_read_or_stat() {
    let mut window = vec![0xff; 65536];
    let mut runtime = fixture(&mut window);
    runtime.posix = runtime.posix_scratch;
    window[..9].copy_from_slice(b"/root/elf");
    let ids = vfs::PathCredentials { uid: 70001, gid: 70002 };
    BACKEND.with_borrow_mut(|b| b.fail_stat = true);
    assert!(matches!(loader::load_checked_linux_elf(&mut runtime, 0, 9, None, Some((b"/root", ids))),
        Err(loader::LoadError::Io)));
    BACKEND.with_borrow(|b| assert_eq!((b.opens, b.closes, b.stat_calls, b.reads), (0, 1, 0, 0)));
}

#[test]
fn reexec_checks_the_opened_identity_and_execute_permission_before_cache_use() {
    let mut window = vec![0; 65536];
    let mut runtime = fixture(&mut window);
    let original = load(&mut runtime).identity;
    assert_eq!(original, 1 << 32 | 7);
    let mut reopen = |key| {
        window[..4].copy_from_slice(b"/elf");
        loader::load_checked_linux_elf(&mut runtime, 0, 4, Some(key), None)
    };
    assert_eq!(reopen(original).ok().unwrap().identity, original);
    let reads = BACKEND.with_borrow(|b| b.reads);
    for (old, now) in [
        (original, original + 1),
        (original, original + (1 << 32)),
        (7, 7),
    ] {
        BACKEND.with_borrow_mut(|b| b.identity = now);
        assert!(matches!(reopen(old), Err(loader::LoadError::NotFound)));
    }
    BACKEND.with_borrow_mut(|b| {
        b.identity = original;
        b.deny_exec = true;
    });
    assert!(matches!(reopen(original), Err(loader::LoadError::PermissionDenied)));
    BACKEND.with_borrow(|b| {
        assert_eq!(b.opens, 6);
        assert_eq!(b.closes, b.opens);
        assert_eq!(b.reads, reads);
    });
}

fn small_owner_slots(runtime: &mut state::Runtime, start: usize, count: usize) {
    for slot in start..start + count {
        runtime.image_cache.insert(slot, 99 << 32 | (100 + slot), 0x1000000 + slot * 4096,
            4096, 4096, None);
    }
}

#[test]
fn cold_small_readonly_mapping_bypasses_source_construction_at_the_owner_quota() {
    let mut shm = vec![0; 16384];
    let mut runtime = fixture(&mut shm);
    small_owner_slots(&mut runtime, 0, image_cache::SMALL_READONLY_OWNERS);
    let source = loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, 8193, 0, 8193).ok().unwrap();
    let bypass = image_cache::LARGE_READONLY_WORKING_SET && image_cache::IMMUTABLE_STORAGE;
    assert_eq!(source.is_none(), bypass);
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.reads, usize::from(!bypass));
        if bypass { assert!(backend.allocations.is_empty()); }
    });
    assert_eq!(runtime.image_cache.retained_bytes(), image_cache::SMALL_READONLY_OWNERS * 4096 + if bypass { 0 } else { 12288 });
}

#[test]
fn a_small_source_above_slot_127_can_be_reused_then_retired() {
    if !image_cache::LARGE_READONLY_WORKING_SET || !image_cache::IMMUTABLE_STORAGE { return; }
    let mut shm = vec![0; 16384];
    let mut runtime = fixture(&mut shm);
    small_owner_slots(&mut runtime, 0, 128);
    let key = 1 << 32 | 7;
    let read = loader::readonly_file_mapping_source;
    let source = read(&mut runtime, 7, key, 8193, 0, 8193).ok().unwrap().unwrap();
    assert_eq!(read(&mut runtime, 7, key, 8193, 4096, 17).ok().unwrap(), Some(source + 4096));
    assert!(runtime.image_cache.immutable_range(source, 12288));
    assert!(runtime.image_cache.begin_retirement(128));
    assert!(!runtime.image_cache.contains(key, 8193));
    assert!(!runtime.image_cache.immutable_range(source, 12288));
    BACKEND.with_borrow(|backend| assert_eq!(backend.reads, 1));
}

#[test]
fn small_warm_hits_and_writable_admission_survive_the_readonly_owner_quota() {
    let mut shm = vec![0; 16384];
    let mut runtime = fixture(&mut shm);
    let first = loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, 8193, 0, 8193).ok().unwrap().unwrap();
    small_owner_slots(&mut runtime, 1, image_cache::SMALL_READONLY_OWNERS);
    assert_eq!(loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, 8193, 4096, 17).ok().unwrap(), Some(first + 4096));
    BACKEND.with_borrow(|backend| assert_eq!(backend.reads, 1));
    BACKEND.with_borrow_mut(|backend| backend.identity = 2 << 32 | 7);
    assert!(loader::file_mapping_source(&mut runtime, 7, 2 << 32 | 7, 8193, 0, 8193).ok().unwrap().is_some());
}

#[test]
fn large_readonly_dependencies_remain_admissible_after_small_owner_quota() {
    let size = 512 * 1024 + 17usize;
    let mut shm = vec![0; size.next_multiple_of(4096)];
    let mut runtime = fixture(&mut shm);
    small_owner_slots(&mut runtime, 0, image_cache::SMALL_READONLY_OWNERS);
    BACKEND.with_borrow_mut(|backend| backend.bytes = elf_bytes(size));
    let source = loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, size, 0, size).ok().unwrap().unwrap();
    assert_eq!(unsafe { std::slice::from_raw_parts(source as *const u8, size) }, elf_bytes(size));
}

#[test]
fn larger_retention_never_enlarges_a_single_synchronous_mapping_fill() {
    let mut shm = vec![0; 16384];
    let mut runtime = fixture(&mut shm);
    for size in [image_cache::MAX_MAPPING_BYTES + 1, 96 * 1024 * 1024, usize::MAX] {
        assert!(runtime.image_cache.mapping_replacement(size, true, 1 << 32 | 7).is_none());
        assert!(loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, size, 0, size).ok().unwrap().is_none());
    }
    BACKEND.with_borrow(|backend| { assert_eq!(backend.reads, 0); assert!(backend.allocations.is_empty()); });
}

#[test]
fn readonly_mmap_cache_uses_opaque_unmapped_source_without_native_dereference_or_mapping() {
    if !image_cache::IMMUTABLE_STORAGE || !image_cache::UNMAPPED_SOURCES {return;}
    let size=8193;let mut shm=vec![0;16384];let mut r=fixture(&mut shm);
    BACKEND.with_borrow_mut(|b| {b.bytes=elf_bytes(size);b.poison_source=true;});
    let identity=1<<32|7;
    let source=loader::readonly_file_mapping_source(&mut r,7,identity,size,0,size).ok().unwrap().unwrap();
    assert!(source>=0x5000_0000_0000);
    let (cached, metadata)=r.image_cache.get_snapshot(identity,size).unwrap();
    assert!(cached.source_only);assert!(metadata.is_some());
    assert!(r.image_cache.immutable_range(source,3*4096));
    for readonly in [false,true] {
        let get=if readonly {loader::readonly_file_mapping_source} else {loader::file_mapping_source};
        assert_eq!(get(&mut r,7,identity,size,4096,4096).ok().unwrap(),Some(source+4096));
    }
    BACKEND.with_borrow(|b| {assert_eq!(b.source_creates,1);assert_eq!(b.reads,1);
        assert!(b.protection_attempts.is_empty());assert_eq!(b.self_pid_calls,0);});
    // A failed replacement retains this exact source identity for retirement.
    BACKEND.with_borrow_mut(|b| {b.identity+=1<<32;b.fail_recheck=true;});
    assert!(loader::readonly_file_mapping_source(&mut r,7,2<<32|7,size,0,size).is_err());
    assert!(r.image_cache.get(2<<32|7,size).is_none());
}

#[test]
fn exec_hit_maps_an_unmapped_source_once_before_cpu_use_and_retries_failed_mapping() {
    if !image_cache::IMMUTABLE_STORAGE || !image_cache::UNMAPPED_SOURCES {return;}
    for failure in [false,true] {
        let size=8193;let mut shm=vec![0;16384];let mut r=fixture(&mut shm);
        BACKEND.with_borrow_mut(|b|b.bytes=elf_bytes(size));
        let address=loader::readonly_file_mapping_source(&mut r,7,1<<32|7,size,0,size).ok().unwrap().unwrap();
        BACKEND.with_borrow_mut(|b|b.fail_protect=failure);
        if failure {
            assert!(loader::load_linux_elf_image(&mut r,0,4).is_err());
            assert!(r.image_cache.get(1<<32|7,size).unwrap().source_only);
            BACKEND.with_borrow_mut(|b|b.fail_protect=false);
        }
        let loaded=load(&mut r);assert_eq!(loaded.address,address);
        assert!(!r.image_cache.get(1<<32|7,size).unwrap().source_only);
        assert_eq!(unsafe {core::slice::from_raw_parts(loaded.address as *const u8,size)},elf_bytes(size));
        assert_eq!(load(&mut r).address,address);
        BACKEND.with_borrow(|b| {
            assert_eq!(b.source_creates,1);assert_eq!(b.reads,1);assert_eq!(b.self_pid_calls,1);
            assert_eq!(b.protection_attempts.len(),if failure {2} else {1});
        });
    }
}

#[test]
fn exec_mapping_acknowledges_the_live_snapshot_not_a_quarantined_reused_address() {
    if !image_cache::IMMUTABLE_STORAGE || !image_cache::UNMAPPED_SOURCES { return; }
    for fail_first in [false, true] {
        let size = 8193;
        let identity = 1 << 32 | 7;
        let mut shm = vec![0; 16384];
        let mut runtime = fixture(&mut shm);
        BACKEND.with_borrow_mut(|backend| backend.bytes = elf_bytes(size));
        let address = loader::readonly_file_mapping_source(&mut runtime, 7,
            identity, size, 0, size).ok().unwrap().unwrap();
        let (snapshot, metadata) = runtime.image_cache.get_snapshot(identity, size).unwrap();
        // A lost retirement reply can leave an obsolete record at a VA that
        // native allocation subsequently recycles. Only the live key may change.
        assert!(runtime.image_cache.begin_retirement(0));
        runtime.image_cache.quarantine_retirement(0);
        let live = image_cache::ENTRIES - 1;
        runtime.image_cache.insert(live, identity, address, size, snapshot.capacity, metadata);
        runtime.image_cache.mark_source_only(live);
        BACKEND.with_borrow_mut(|backend| backend.fail_protect = fail_first);
        if fail_first {
            assert!(loader::load_linux_elf_image(&mut runtime, 0, 4).is_err());
            assert!(runtime.image_cache.entry(0).unwrap().source_only);
            assert!(runtime.image_cache.entry(live).unwrap().source_only);
            BACKEND.with_borrow_mut(|backend| backend.fail_protect = false);
        }
        assert_eq!(load(&mut runtime).address, address);
        assert!(runtime.image_cache.entry(0).unwrap().source_only);
        assert!(!runtime.image_cache.entry(live).unwrap().source_only);
        assert_eq!(load(&mut runtime).address, address);
        BACKEND.with_borrow(|backend| {
            assert_eq!(backend.source_creates, 1);
            assert_eq!(backend.protection_attempts.len(), if fail_first { 2 } else { 1 });
        });
    }
}

#[test]
fn short_reads_and_nonreadonly_cold_fills_keep_native_storage() {
    if !image_cache::IMMUTABLE_STORAGE || !image_cache::UNMAPPED_SOURCES {return;}
    for readonly in [false,true] {
        let size=8193;let mut shm=vec![0;16384];let mut r=fixture(&mut shm);
        BACKEND.with_borrow_mut(|b| {b.bytes=elf_bytes(size);if readonly {b.short_read=Some(4096);}});
        let get=if readonly {loader::readonly_file_mapping_source} else {loader::file_mapping_source};
        let address=get(&mut r,7,1<<32|7,size,0,size).ok().unwrap().unwrap();
        assert!(!r.image_cache.get(1<<32|7,size).unwrap().source_only);
        assert_eq!(unsafe {core::slice::from_raw_parts(address as *const u8,size)},elf_bytes(size));
        BACKEND.with_borrow(|b|assert_eq!(b.source_creates,0));
    }
}

#[test]
fn cold_snapshot_fills_use_the_whole_transfer_window_and_resume_short_reads() {
    for capacity in [256, 4096, 65536] {
        for size in [capacity - 1, capacity, capacity + 1, 2 * capacity, 16 * capacity] {
            for limit in [None, Some(73), Some(capacity - 17)] {
                let mut shm = vec![0xa5; capacity];
                let mut r = fixture(&mut shm);
                let expected = elf_bytes(size);
                BACKEND.with(|b| {
                    let mut b = b.borrow_mut();
                    b.bytes = expected.clone();
                    b.short_read = limit;
                });
                let loaded = load(&mut r);
                assert_eq!(loaded.size, size);
                assert_eq!(unsafe { core::slice::from_raw_parts(loaded.address as *const u8, size) }, expected);
                BACKEND.with(|b| {
                    let b = b.borrow();
                    assert_eq!((b.opens, b.closes), (1, 1));
                    let effective = capacity.min(limit.unwrap_or(usize::MAX));
                    assert_eq!(b.reads, size.div_ceil(effective));
                    let mut copied = 0;
                    for &(out, requested, offset) in &b.read_ranges {
                        assert_eq!((out, requested, offset), (0, capacity.min(size - copied), copied));
                        copied += requested.min(effective);
                    }
                    assert_eq!(copied, size);
                    if limit.is_none() && size == capacity {
                        assert_eq!(b.reads, 1);
                        assert_eq!(size.div_ceil(capacity - abi::ALTER_IO_OFFSET), 2);
                    }
                });
            }
        }
    }
}

#[test]
fn large_snapshot_window_reduces_reads_and_preserves_payload_and_zero_padding() {
    for size in [1024*1024,1024*1024+17] {
        let mut shm=vec![0xa5;1024*1024];let mut r=fixture(&mut shm);let expected=elf_bytes(size);
        BACKEND.with(|b| b.borrow_mut().bytes=expected.clone());
        let loaded=load(&mut r);
        assert_eq!(unsafe { core::slice::from_raw_parts(loaded.address as *const u8,size) },expected);
        let padding=size.next_multiple_of(4096)-size;
        assert!(unsafe { core::slice::from_raw_parts((loaded.address+size) as *const u8,padding) }.iter().all(|v|*v==0));
        BACKEND.with(|b| {let b=b.borrow();assert_eq!(b.reads,size.div_ceil(1024*1024));assert_eq!(b.closes,1);std::println!("IMAGE-WINDOW bytes={size} reads={}",b.reads);});
    }
}
#[test]
fn repeated_exec_fork_and_interpreter_hits_skip_all_payload_io_and_allocation() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    let first = load(&mut r);
    let reads = BACKEND.with(|b| b.borrow().reads);
    assert_eq!(load(&mut r).address, first.address);
    assert_eq!(
        loader::load_linux_elf_image(&mut r, 0, 4)
            .ok()
            .unwrap()
            .address,
        first.address
    );
    assert_eq!(
        loader::load_interpreter_elf_image(&mut r, b"/alias", first.address)
            .ok()
            .unwrap()
            .address,
        first.address
    );
    BACKEND.with(|b| {
        let b = b.borrow();
        assert_eq!(b.reads, reads);
        assert_eq!(b.allocations.len(), 1);
        assert_eq!(b.opens, 4);
        assert_eq!(b.closes, 4);
    });
}
#[test]
fn same_size_content_update_and_path_replacement_reload() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    let first = load(&mut r);
    BACKEND.with(|b| {
        let mut b = b.borrow_mut();
        b.identity += 1 << 32;
        b.bytes[8000] = 0x42;
    });
    let changed = load(&mut r);
    assert_ne!(first.address, changed.address);
    assert_eq!(unsafe { *((changed.address + 8000) as *const u8) }, 0x42);
    BACKEND.with(|b| b.borrow_mut().identity = 3 << 32 | 9);
    assert_ne!(load(&mut r).address, changed.address);
}

#[test]
fn generation_pressure_retires_an_old_same_inode_before_an_unrelated_library() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    let library_identity = 1 << 32 | 99;
    BACKEND.with(|b| b.borrow_mut().identity = library_identity);
    let library = load(&mut r);
    for version in 1..image_cache::ENTRIES {
        BACKEND.with(|b| b.borrow_mut().identity = version << 32 | 7);
        load(&mut r);
    }
    BACKEND.with(|b| b.borrow_mut().identity = image_cache::ENTRIES << 32 | 7);
    load(&mut r);
    assert_eq!(r.image_cache.entry(0).unwrap().identity, library_identity);
    assert_eq!(r.image_cache.entry(0).unwrap().address, library.address);
    assert_eq!(r.image_cache.entry(1).unwrap().identity, image_cache::ENTRIES << 32 | 7);
    let reads = BACKEND.with(|b| b.borrow().reads);
    BACKEND.with(|b| b.borrow_mut().identity = library_identity);
    assert_eq!(load(&mut r).address, library.address);
    assert_eq!(BACKEND.with(|b| b.borrow().reads), reads);
    assert!(r.image_cache.retained_bytes() <= image_cache::MAX_RETAINED_BYTES);
}

#[test]
fn generation_victims_keep_empty_capacity_protected_main_and_lru_within_the_group() {
    let mut cache = image_cache::ImageCache::new();
    cache.insert(0, 1 << 32 | 7, 0x10000, 4096, 4096, None);
    assert_eq!(cache.replacement(4096, None, 2 << 32 | 7), Some(1));
    for index in 1..image_cache::ENTRIES {
        let identity = if index == 1 { 2 << 32 | 7 } else { 1 << 32 | (index + 100) };
        cache.insert(index, identity, 0x10000 + index * 4096, 4096, 4096, None);
    }
    cache.get(1 << 32 | 7, 4096).unwrap(); // The other same-inode entry is older.
    assert_eq!(cache.replacement(4096, None, 3 << 32 | 7), Some(1));
    assert_eq!(cache.replacement(4096, Some(0x11000), 3 << 32 | 7), Some(0));
    assert_eq!(cache.replacement(4096, None, 0), Some(1));
    assert_eq!(cache.replacement(4096, None, 4 << 32 | 999), Some(1));
    cache.invalidate(0); // A recent failed owner must not precede older victims.
    assert_eq!(cache.replacement(4096, None, 3 << 32 | 7), Some(1));
    assert_eq!(cache.replacement(4096, None, 4 << 32 | 999), Some(1));
}

#[test]
fn generation_preference_never_overrides_rounded_byte_budget() {
    let mut cache = image_cache::ImageCache::new();
    fill_small_owner_budget(&mut cache);
    assert_eq!(cache.replacement_mapping(3514168, true, 2 << 32 | 7), None);
    assert_eq!(cache.retained_bytes(), image_cache::MAX_RETAINED_BYTES);
}

// Exhaust bytes AND respect the finite owner table. Any extra budget is held
// by an unretirable source, never by invented out-of-bounds owner indices.
fn fill_small_owner_budget(cache: &mut image_cache::ImageCache) {
    let owners = (image_cache::MAX_RETAINED_BYTES / image_cache::MAX_IMAGE_BYTES)
        .min(image_cache::ENTRIES - 1);
    for index in 0..owners {
        cache.insert(index, 1 << 32 | (index + 7), 0x1000000 + index * 0x200000,
            image_cache::MAX_IMAGE_BYTES, image_cache::MAX_IMAGE_BYTES, None);
    }
    let extra = image_cache::MAX_RETAINED_BYTES - owners * image_cache::MAX_IMAGE_BYTES;
    if extra != 0 {
        cache.insert(owners, 1 << 32 | 999, 0x500000000000, extra, extra, None);
        cache.quarantine_retirement(owners);
    }
}

#[test]
fn a_large_versioned_main_leaves_the_library_budget_available_once() {
    use image_cache::{MAX_MAPPING_BYTES, MAX_RETAINED_BYTES};
    if MAX_RETAINED_BYTES <= MAX_MAPPING_BYTES { return; }
    let mut window = vec![0; 4 * 1024 * 1024];
    let mut runtime = fixture(&mut window);
    let bytes = MAX_MAPPING_BYTES + 1;
    let capacity = bytes.next_multiple_of(4096);
    BACKEND.with_borrow_mut(|b| {
        b.bytes = elf_bytes(bytes);
        b.memory = Some((4 << 30, 2 << 30));
    });
    let first = load(&mut runtime);
    assert_eq!(load(&mut runtime).address, first.address);
    let cache = &mut runtime.image_cache;
    let other = (1 << 32) | 8;
    let plan = cache.completed_mapping_replacement(MAX_RETAINED_BYTES, other).unwrap();
    assert_eq!(plan.victims.indices().count(), 0);
    assert_eq!(cache.retained_bytes(), capacity);
    cache.insert(plan.slot, other, 0x4000, MAX_RETAINED_BYTES, MAX_RETAINED_BYTES, None);
    cache.mark_source_only(plan.slot);
    assert_eq!(cache.retained_bytes(), capacity + MAX_RETAINED_BYTES);
    let replacement = cache.mapping_replacement(4096, true, other + 1).unwrap();
    assert_eq!(replacement.victims.indices().collect::<Vec<_>>(), [plan.slot]);
    assert!(cache.contains(first.identity, bytes));
    assert_eq!(cache.replacement(4096, Some(first.address), other + 1), Some(plan.slot));
    BACKEND.with_borrow(|b| {
        assert_eq!(b.memory_calls, 1);
        assert_eq!(b.allocations.len(), 1);
        assert_eq!(b.release_attempts, []);
    });
}

#[test]
fn large_main_elf_survives_small_fills_without_increasing_the_snapshot_budget() {
    use image_cache::{ImageCache, IMMUTABLE_STORAGE, MAX_MAPPING_BYTES, MAX_RETAINED_BYTES};
    if !IMMUTABLE_STORAGE || MAX_RETAINED_BYTES <= 2 * MAX_MAPPING_BYTES { return; }
    let mut cache = ImageCache::new();
    let key = (1 << 32) | 77;
    let size = MAX_RETAINED_BYTES - MAX_MAPPING_BYTES;
    let base = 0x1000000;
    let small = MAX_MAPPING_BYTES / 2;
    cache.insert(0, key, base, size, size, None);
    cache.insert(1, key + 1, base + size, small, small, None);
    cache.insert(2, key + 2, base + size + small, small, small, None);
    let victims = |cache: &ImageCache, id| {
        cache.mapping_replacement(MAX_MAPPING_BYTES, true, id).unwrap()
            .victims.indices().collect::<Vec<_>>()
    };
    // A failed lookup or the right bytes at a different address cannot
    // confer a preference. An ordinary cold library is still the LRU victim.
    cache.note_executable(key + 1, size, base);
    cache.note_executable(key, size, base + 4096);
    assert_eq!(victims(&cache, key + 3), [0]);
    cache.note_executable(key, size, base);
    assert_eq!(victims(&cache, key + 3), [1, 2]);
    assert_eq!(cache.replacement(4096, None, key + 3), Some(1));
    assert_eq!(cache.retained_bytes(), MAX_RETAINED_BYTES);
    // A superseding version or another large owner can displace this ELF.
    assert_eq!(victims(&cache, key + (1 << 32)), [0]);
    let plan = cache.completed_mapping_replacement(2 * MAX_MAPPING_BYTES, key + 3).unwrap();
    assert_eq!(plan.victims.indices().collect::<Vec<_>>(), [0]);
    // Slot reuse must not transfer the hint to an unrelated image.
    assert!(cache.begin_retirement(0));
    cache.remove(0);
    cache.insert(0, key + 4, base, size, size, None);
    for id in [key + 1, key + 2] { assert!(cache.get(id, small).is_some()); }
    assert_eq!(victims(&cache, key + 3), [0]);
}

#[test]
fn a_completed_large_library_can_coexist_with_a_larger_main_elf() {
    use image_cache::{ImageCache, IMMUTABLE_STORAGE, MAX_MAPPING_BYTES, MAX_RETAINED_BYTES};
    let unit = MAX_MAPPING_BYTES;
    if !IMMUTABLE_STORAGE || MAX_RETAINED_BYTES < 6 * unit { return; }
    let mut cache = ImageCache::new();
    let key = (1 << 32) | 77;
    let size = MAX_RETAINED_BYTES - 3 * unit;
    let base = 0x1000000;
    cache.insert(0, key, base, size, size, None);
    cache.note_executable(key, size, base);
    for i in 0..3 {
        cache.insert(i + 1, key + i + 1, base + size + i * unit, unit, unit, None);
    }
    // A completed source may exceed the synchronous read limit. The
    // replacement still needs to free only two of the three smaller owners.
    let plan = cache.completed_mapping_replacement(2 * unit, key + 4).unwrap();
    assert_eq!(plan.victims.indices().collect::<Vec<_>>(), [1, 2]);
    assert_eq!(cache.retained_bytes(), MAX_RETAINED_BYTES);
    assert!(cache.contains(key, size));
}

#[test]
fn only_the_last_reused_library_is_preferred_and_a_large_exec_takes_priority() {
    use image_cache::{ImageCache, IMMUTABLE_STORAGE, MAX_MAPPING_BYTES, MAX_RETAINED_BYTES};
    let unit = MAX_MAPPING_BYTES;
    if !IMMUTABLE_STORAGE || MAX_RETAINED_BYTES < 6 * unit { return; }
    let key = (1 << 32) | 11;
    let size = 2 * unit;
    let base = 0x1000000;
    let mut cache = ImageCache::new();
    for i in 0..2 {
        cache.insert(i, key + i, base + i * size, size, size, None);
        cache.mark_source_only(i);
    }
    let n = (MAX_RETAINED_BYTES - 2 * size) / unit;
    for i in 0..n {
        cache.insert(i + 2, key + i + 2, base + 2 * size + i * unit, unit, unit, None);
    }
    let next = key + 2 + n;
    let victim = |cache: &ImageCache| cache.replacement(4096, None, next);
    let touch_small = |cache: &mut ImageCache| {
        for i in 0..n { assert!(cache.get(key + 2 + i, unit).is_some()); }
    };
    assert!(cache.get(key + 1, size).is_some());
    assert!(cache.get(key, size).is_some());
    touch_small(&mut cache);
    assert_eq!(victim(&cache), Some(1));
    assert!(cache.get(key + 1, size).is_some());
    touch_small(&mut cache);
    assert_eq!(victim(&cache), Some(0));

    cache.mark_source_mapped(key, size, base);
    cache.note_executable(key, size, base);
    assert!(cache.get(key + 1, size).is_some());
    touch_small(&mut cache);
    assert_eq!(victim(&cache), Some(2));
    assert_eq!(cache.retained_bytes(), MAX_RETAINED_BYTES);
}

#[test]
fn a_small_program_can_reuse_a_streamed_library_across_cold_mapping_churn() {
    use image_cache::{ImageCache, IMMUTABLE_STORAGE, MAX_MAPPING_BYTES, MAX_RETAINED_BYTES};
    let unit = MAX_MAPPING_BYTES;
    if !IMMUTABLE_STORAGE || MAX_RETAINED_BYTES < 6 * unit { return; }
    let key = (1 << 32) | 74;
    let size = 2 * unit;
    let base = 0x1000000;
    let mut cache = ImageCache::new();
    cache.insert(0, key, base, size, size, None);
    cache.mark_source_only(0);
    let n = (MAX_RETAINED_BYTES - size) / unit;
    for i in 1..=n {
        cache.insert(i, key + i, base + size + (i - 1) * unit, unit, unit, None);
    }
    let touch_others = |cache: &mut ImageCache| {
        for i in 1..=n { assert!(cache.get(key + i, unit).is_some()); }
    };
    let victims = |cache: &ImageCache, bytes, id| {
        cache.completed_mapping_replacement(bytes, id).unwrap().victims.indices().collect::<Vec<_>>()
    };

    // A residency check or a stale generation is not evidence of reuse.
    assert!(cache.contains(key, size));
    assert!(cache.get(key + (1 << 32), size).is_none());
    let new = key + n + 1;
    assert_eq!(victims(&cache, unit, new), [0]);
    assert!(cache.get(key, size).is_some());
    touch_others(&mut cache);
    assert_eq!(victims(&cache, unit, new), [1]);
    assert_eq!(cache.replacement(4096, None, new), Some(1));
    assert_eq!(victims(&cache, unit + 1, new), [0]);
    assert_eq!(victims(&cache, unit, key + (1 << 32)), [0]);
    assert_eq!(cache.retained_bytes(), MAX_RETAINED_BYTES);

    // Replacing the same slot at the same address must not transfer a hit.
    assert!(cache.begin_retirement(0));
    cache.remove(0);
    cache.insert(0, new, base, size, size, None);
    cache.mark_source_only(0);
    touch_others(&mut cache);
    assert_eq!(victims(&cache, unit, new + 1), [0]);
}

#[test]
fn small_fills_preserve_one_streamed_library_only_while_it_fits_next_to_the_main_elf() {
    use image_cache::{ImageCache, IMMUTABLE_STORAGE, MAX_MAPPING_BYTES, MAX_RETAINED_BYTES};
    let unit = MAX_MAPPING_BYTES;
    if !IMMUTABLE_STORAGE || MAX_RETAINED_BYTES < 6 * unit { return; }
    let key = (1 << 32) | 88;
    let size = MAX_RETAINED_BYTES - 3 * unit;
    let base = 0x1000000;
    let mut cache = ImageCache::new();
    cache.insert(0, key, base, size, size, None);
    cache.note_executable(key, size, base);
    cache.insert(1, key + 1, base + size, 2 * unit, 2 * unit, None);
    cache.insert(2, key + 2, base + size + 2 * unit, unit, unit, None);
    let victims = |cache: &ImageCache, bytes, id| {
        cache.completed_mapping_replacement(bytes, id).unwrap().victims.indices().collect::<Vec<_>>()
    };
    assert_eq!(victims(&cache, unit, key + 3), [1]);
    cache.mark_source_only(1);
    assert_eq!(victims(&cache, unit, key + 3), [2]);
    assert_eq!(cache.replacement(4096, None, key + 3), Some(2));
    assert_eq!(cache.retained_bytes(), MAX_RETAINED_BYTES);
    // Two large sources competing for the same space, a new generation
    // or a stale owner must all allow the library to be retired.
    assert_eq!(victims(&cache, unit + 1, key + 3), [1]);
    assert_eq!(victims(&cache, unit, key + 1 + (1 << 32)), [1]);
    assert_eq!(victims(&cache, unit, key + (1 << 32)), [0]);
    cache.invalidate(1);
    assert_eq!(victims(&cache, unit, key + 3), [1]);
}

#[test]
fn mapping_plan_retires_multiple_cold_owners_instead_of_the_hot_large_library() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    let mut cache = image_cache::ImageCache::new();
    let mb = 1024 * 1024;
    let owners = FRAGMENTED_OWNERS;
    for index in 0..owners {
        let size = fragmented_owner_bytes(index);
        cache.insert(index, 1 << 32 | (100 + index), 0x1000000 + index * image_cache::MAX_MAPPING_BYTES, size, size, None);
    }
    assert_eq!(cache.retained_bytes(), image_cache::MAX_RETAINED_BYTES);
    assert_eq!(cache.replacement_mapping(7 * mb / 2, true, 1 << 32 | 7),
        (image_cache::MAX_RETAINED_BYTES > image_cache::MAX_MAPPING_BYTES).then_some(4));
    let plan = cache.mapping_replacement(7 * mb / 2, true, 1 << 32 | 7).unwrap();
    assert_eq!((plan.slot, plan.victims.indices().collect::<Vec<_>>()), (owners, vec![0, 1, 2, 3]));
    assert_eq!(cache.retained_bytes(), image_cache::MAX_RETAINED_BYTES); // Planning never mutates ownership.
    for index in 0..owners { assert!(cache.entry(index).is_some()); }
    assert!(cache.mapping_replacement(7 * mb / 2, false, 1 << 32 | 7).is_none());
    for size in [0, image_cache::MAX_RETAINED_BYTES + 1, usize::MAX] {
        assert!(cache.mapping_replacement(size, true, 1 << 32 | 7).is_none());
    }
}

#[test]
fn mapping_plan_uses_empty_room_then_lru_and_prioritizes_superseded_generations() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    let mut cache = image_cache::ImageCache::new();
    let plan = cache.mapping_replacement(4097, true, 1 << 32 | 7).unwrap();
    assert_eq!((plan.slot, plan.victims.indices().collect::<Vec<_>>()), (0, vec![]));
    for index in 0..image_cache::ENTRIES {
        cache.insert(index, 1 << 32 | (100 + index), 0x100000 + index * 4096, 4096, 4096, None);
    }
    let plan = cache.mapping_replacement(4097, true, 1 << 32 | 7).unwrap();
    assert_eq!((plan.slot, plan.victims.indices().collect::<Vec<_>>()), (0, vec![0])); // Slot pressure alone.
    let last = image_cache::ENTRIES - 1;
    let capacity = image_cache::MAX_RETAINED_BYTES / image_cache::ENTRIES;
    for index in 0..image_cache::ENTRIES {
        cache.insert(index, 1 << 32 | (100 + index), 0x100000 + index * capacity, capacity, capacity, None);
    }
    cache.insert(last, 1 << 32 | 7, 0x100000 + last * capacity, capacity, capacity, None);
    cache.invalidate(last - 1);
    let victims = image_cache::MAX_MAPPING_BYTES / capacity;
    let plan = cache.mapping_replacement(image_cache::MAX_MAPPING_BYTES - capacity, true, 2 << 32 | 7).unwrap();
    assert_eq!(plan.slot, last - 1);
    assert_eq!(plan.victims.indices().count(), victims - 1);
    assert!(plan.victims.contains(last) && plan.victims.contains(last - 1));
    assert!(!plan.victims.contains(last - 2)); // Newest unrelated owner survives.
    let rounded = cache.mapping_replacement(image_cache::MAX_MAPPING_BYTES - 1, true, 2 << 32 | 7).unwrap();
    assert_eq!(rounded.victims.indices().count(), victims);
    cache.insert(0, 1 << 32 | 100, 0x100000, 4096, image_cache::MAX_RETAINED_BYTES, None);
    assert!(cache.mapping_replacement(4096, true, 1 << 32 | 8).is_none());
}

const FRAGMENTED_OWNERS: usize = image_cache::MAX_MAPPING_BYTES / (1024 * 1024) - 2;

fn fragmented_owner_bytes(index: usize) -> usize {
    let mb = 1024 * 1024;
    let cold = if index == FRAGMENTED_OWNERS - 1 { 3 * mb } else { mb };
    // Keep the four coldest owners at 1 MiB in both policies. Additional
    // retention belongs to later, hotter owners, each still <= 64 MiB.
    let padding = if (4..8).contains(&index) {
        (image_cache::MAX_RETAINED_BYTES - image_cache::MAX_MAPPING_BYTES) / 4
    } else { 0 };
    cold + padding
}

fn fragmented_mapping_cache(runtime: &mut state::Runtime) -> Vec<(Word, Word)> {
    (0..FRAGMENTED_OWNERS).map(|index| {
        let bytes = fragmented_owner_bytes(index);
        let address = request_memory_create(bytes).unwrap();
        runtime.image_cache.insert(index, 1 << 32 | (100 + index), address, bytes, bytes, None);
        (address, bytes)
    }).collect()
}

#[test]
fn mapping_fill_acknowledges_all_cold_owners_and_reuses_the_sealed_large_snapshot() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    let mut window = vec![0xa5; 4 * 1024 * 1024];
    let mut runtime = fixture(&mut window);
    let owners = fragmented_mapping_cache(&mut runtime);
    let size = 3514168usize;
    BACKEND.with_borrow_mut(|b| b.bytes = elf_bytes(size));
    let identity = 1 << 32 | 7;
    let source = loader::readonly_file_mapping_source(&mut runtime, 7, identity, size, 0, size)
        .ok().unwrap().unwrap();
    assert_eq!(runtime.image_cache.retained_bytes(), image_cache::MAX_RETAINED_BYTES - 4 * 1024 * 1024 + size.next_multiple_of(4096));
    assert_eq!(runtime.image_cache.entry(owners.len() - 1).unwrap().address, owners.last().unwrap().0);
    assert_eq!(runtime.image_cache.entry(owners.len()).unwrap().address, source);
    assert!(runtime.image_cache.immutable_range(source, size.next_multiple_of(4096)));
    assert_eq!(unsafe { core::slice::from_raw_parts(source as *const u8, size) }, elf_bytes(size));
    BACKEND.with_borrow(|b| {
        assert_eq!(b.release_attempts, owners[..4]);
        assert_eq!((b.reads, b.reclaimable_creates, b.source_creates),
            (1, owners.len() + 1, usize::from(image_cache::UNMAPPED_SOURCES)));
        assert!(b.peak_live_bytes <= image_cache::MAX_RETAINED_BYTES);
    });
    assert_eq!(loader::readonly_file_mapping_source(&mut runtime, 7, identity, size, 4096, 65536)
        .ok().unwrap(), Some(source + 4096));
    BACKEND.with_borrow(|b| assert_eq!((b.reads, b.reclaimable_creates, b.release_attempts.len()), (1, owners.len() + 1, 4)));
}

#[test]
fn partial_mapping_retirement_keeps_the_failed_owner_and_stops_before_allocating() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    let mut window = vec![0xa5; 4 * 1024 * 1024];
    let mut runtime = fixture(&mut window);
    let owners = fragmented_mapping_cache(&mut runtime);
    let size = 3514168usize;
    BACKEND.with_borrow_mut(|b| { b.bytes = elf_bytes(size); b.fail_release_after = Some(1); });
    let identity = 1 << 32 | 7;
    for attempt in 0..2 {
        assert!(loader::readonly_file_mapping_source(&mut runtime, 7, identity, size, 0, size).is_err());
        assert!(runtime.image_cache.entry(0).is_none());
        let failed = runtime.image_cache.entry(1).unwrap();
        assert_eq!((failed.identity, failed.size, failed.address, failed.capacity), (0, 0, owners[1].0, owners[1].1));
        assert!(!runtime.image_cache.immutable_range(owners[1].0, 4096));
        for index in 2..owners.len() { assert_eq!(runtime.image_cache.entry(index).unwrap().address, owners[index].0); }
        assert_eq!(runtime.image_cache.retained_bytes(), image_cache::MAX_RETAINED_BYTES - 1024 * 1024);
        BACKEND.with_borrow(|b| {
            assert_eq!((b.reads, b.reclaimable_creates, b.release_attempts.len()), (0, owners.len(), attempt + 2));
            assert!(b.allocations[0].1);
            assert!(b.allocations[1..].iter().all(|(_, released)| !released));
        });
    }
    BACKEND.with_borrow_mut(|b| b.fail_release_after = None);
    assert!(loader::readonly_file_mapping_source(&mut runtime, 7, identity, size, 0, size).ok().unwrap().is_some());
    BACKEND.with_borrow(|b| {
        assert_eq!(&b.release_attempts[3..], &owners[1..4]);
        assert_eq!((b.reads, b.reclaimable_creates), (1, owners.len() + 1));
        assert!(b.peak_live_bytes <= image_cache::MAX_RETAINED_BYTES);
    });
}
#[test]
fn lru_eviction_keeps_the_current_main_image_alive() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    let first = load(&mut r);
    for version in 2..=image_cache::ENTRIES {
        BACKEND.with(|b| b.borrow_mut().identity = version << 32 | 7);
        load(&mut r);
    }
    BACKEND.with(|b| b.borrow_mut().identity = 1 << 32 | 7);
    assert_eq!(load(&mut r).address, first.address);
    BACKEND.with(|b| b.borrow_mut().identity = (image_cache::ENTRIES + 1) << 32 | 7);
    loader::load_interpreter_elf_image(&mut r, b"/ld", first.address)
        .ok()
        .unwrap();
    BACKEND.with(|b| {
        let b = b.borrow();
        assert!(!b.allocations[0].1);
        assert_eq!(b.allocations[1].1, image_cache::IMMUTABLE_STORAGE);
        let expected_allocations = if image_cache::IMMUTABLE_STORAGE {
            image_cache::ENTRIES + 1
        } else {
            image_cache::ENTRIES
        };
        assert_eq!(b.allocations.len(), expected_allocations);
        assert_eq!(
            b.allocations
                .iter()
                .filter(|(_, released)| !released)
                .count(),
            image_cache::ENTRIES
        );
    });
}

#[test]
fn library_working_set_above_sixty_four_entries_remains_resident() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    let mut addresses = Vec::new();
    for version in 1..=96 {
        BACKEND.with(|b| {
            let mut b = b.borrow_mut();
            b.identity = version << 32 | 7;
            b.bytes[8000] = version as u8;
        });
        addresses.push(load(&mut r).address);
    }
    let reads = BACKEND.with(|b| b.borrow().reads);
    for (index, address) in addresses.into_iter().enumerate() {
        BACKEND.with(|b| b.borrow_mut().identity = (index + 1) << 32 | 7);
        assert_eq!(load(&mut r).address, address);
        assert_eq!(
            unsafe { *((address + 8000) as *const u8) },
            (index + 1) as u8
        );
    }
    assert_eq!(BACKEND.with(|b| b.borrow().reads), reads);
    assert!(r.image_cache.retained_bytes() <= image_cache::MAX_RETAINED_BYTES);
    assert!(std::mem::size_of::<image_cache::ImageCache>() <= 128 * 1024);
}

#[test]
fn large_library_churn_cannot_expand_the_original_snapshot_byte_budget() {
    let mut shm = [0; 65536];
    let mut r = fixture(&mut shm);
    BACKEND.with(|b| b.borrow_mut().bytes = elf_bytes(image_cache::MAX_IMAGE_BYTES));
    for version in 1..=image_cache::ENTRIES + 5 {
        BACKEND.with(|b| b.borrow_mut().identity = version << 32 | 7);
        load(&mut r);
        assert!(r.image_cache.retained_bytes() <= image_cache::MAX_RETAINED_BYTES);
    }
    BACKEND.with(|b| {
        let b = b.borrow();
        let expected_allocations = if image_cache::IMMUTABLE_STORAGE {
            image_cache::ENTRIES + 5
        } else {
            (image_cache::MAX_RETAINED_BYTES / image_cache::MAX_IMAGE_BYTES).min(image_cache::ENTRIES)
        };
        assert_eq!(b.allocations.len(), expected_allocations);
        assert_eq!(
            b.allocations
                .iter()
                .filter(|(_, released)| !released)
                .count(),
            (image_cache::MAX_RETAINED_BYTES / image_cache::MAX_IMAGE_BYTES).min(image_cache::ENTRIES)
        );
        assert!(b.peak_live_bytes <= image_cache::MAX_RETAINED_BYTES);
    });
}

#[test]
fn interpreter_falls_back_instead_of_overwriting_the_only_fitting_main_buffer() {
    let mut shm = [0; 65536];
    let mut r = fixture(&mut shm);
    BACKEND.with(|b| {
        let mut b = b.borrow_mut();
        b.bytes = elf_bytes(image_cache::MAX_IMAGE_BYTES);
        b.bytes[8000] = 0x5a;
    });
    let main = load(&mut r);
    // Hold excess budget in an unretirable owner so every eligible cold
    // owner is STRICTLY smaller than the interpreter, at every cache budget.
    let quarantined = image_cache::MAX_RETAINED_BYTES.saturating_sub(image_cache::MAX_IMAGE_BYTES
        + (image_cache::ENTRIES - 2) * (image_cache::MAX_IMAGE_BYTES - 4096));
    let cold = image_cache::ENTRIES - 1 - usize::from(quarantined != 0);
    let remaining_pages = (image_cache::MAX_RETAINED_BYTES - image_cache::MAX_IMAGE_BYTES - quarantined) / 4096;
    for index in 1..=cold {
        let pages = if index == cold {
            remaining_pages
                - (cold - 1) * (remaining_pages / cold)
        } else {
            remaining_pages / cold
        };
        // Metadata-only cold entries. None can admit the largest cacheable
        // interpreter at a full budget; the live main ELF is the only fit.
        r.image_cache
            .insert(index, (index + 1) << 32 | 9, index, 1, pages * 4096, None);
    }
    if quarantined != 0 {
        let slot = image_cache::ENTRIES - 1;
        r.image_cache.insert(slot, 999 << 32 | 99, 0x100000000, quarantined, quarantined, None);
        r.image_cache.quarantine_retirement(slot);
    }
    assert_eq!(
        r.image_cache.retained_bytes(),
        image_cache::MAX_RETAINED_BYTES
    );
    assert_eq!(
        r.image_cache
            .replacement(image_cache::MAX_IMAGE_BYTES, None, 0),
        Some(0)
    );
    assert_eq!(
        r.image_cache
            .replacement(image_cache::MAX_IMAGE_BYTES, Some(main.address), 0),
        None
    );
    BACKEND.with(|b| {
        let mut b = b.borrow_mut();
        b.identity = 100 << 32 | 7;
        b.bytes[8000] = 0x42;
    });
    let interpreter = loader::load_interpreter_elf_image(&mut r, b"/ld", main.address)
        .unwrap_or_else(|_| panic!("uncached interpreter load failed"));
    assert_ne!(interpreter.address, main.address);
    assert_eq!(unsafe { *((main.address + 8000) as *const u8) }, 0x5a);
    assert_eq!(
        unsafe { *((interpreter.address + 8000) as *const u8) },
        0x42
    );
    assert_eq!(
        r.image_cache.retained_bytes(),
        image_cache::MAX_RETAINED_BYTES
    );
    BACKEND.with(|b| assert_eq!(b.borrow().allocations.len(), 2));
}
#[test]
fn uncacheable_files_use_reusable_buffers_but_never_skip_reads() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    BACKEND.with(|b| b.borrow_mut().identity = 7);
    let first = load(&mut r);
    let reads = BACKEND.with(|b| b.borrow().reads);
    assert_eq!(load(&mut r).address, first.address);
    BACKEND.with(|b| {
        let b = b.borrow();
        assert_eq!(b.reads, 2 * reads);
        assert_eq!(b.allocations.len(), 1);
    });
}
#[test]
fn changing_file_or_read_error_never_enters_cache_and_always_closes() {
    for change in [false, true] {
        let mut shm = [0; 4096];
        let mut r = fixture(&mut shm);
        BACKEND.with(|b| {
            let mut b = b.borrow_mut();
            b.change_during_read = change;
            b.fail_read = !change;
        });
        unsafe {
            std::ptr::copy_nonoverlapping(b"/elf".as_ptr(), r.client_shm as *mut u8, 4);
        }
        assert!(loader::load_linux_elf_image(&mut r, 0, 4).is_err());
        assert_eq!(r.image_cache.entry(0).unwrap().identity, 0);
        BACKEND.with(|b| {
            let b = b.borrow();
            assert_eq!(b.opens, b.closes);
            assert!(!b.allocations[0].1);
        });
    }
}

#[test]
fn repeated_cache_eviction_does_not_accumulate_released_alpha_allocations() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    let rounds = image_cache::ENTRIES + 36;
    for version in 1..=rounds {
        BACKEND.with(|b| b.borrow_mut().identity = version << 32 | 7);
        load(&mut r);
    }
    BACKEND.with(|b| {
        let b = b.borrow();
        let expected_allocations = if image_cache::IMMUTABLE_STORAGE {
            rounds
        } else {
            image_cache::ENTRIES
        };
        assert_eq!(b.allocations.len(), expected_allocations);
        assert_eq!(
            b.allocations
                .iter()
                .filter(|(_, released)| !released)
                .count(),
            image_cache::ENTRIES
        );
        assert!(b.peak_live_bytes <= image_cache::MAX_RETAINED_BYTES);
    });
}
#[test]
fn cached_interpreter_requires_current_execute_permission_without_reloading_bytes() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    assert!(loader::load_interpreter_elf_image(&mut r, b"/elf", 0).is_ok());
    let reads = BACKEND.with_borrow_mut(|b| { b.deny_exec = true; b.reads });
    assert!(matches!(loader::load_interpreter_elf_image(&mut r, b"/elf", 0),
        Err(loader::LoadError::PermissionDenied)));
    BACKEND.with_borrow_mut(|b| {
        assert_eq!(b.opens, b.closes);
        assert_eq!(b.reads, reads);
        b.deny_exec = false;
    });
    assert!(loader::load_interpreter_elf_image(&mut r, b"/elf", 0).is_ok());
    BACKEND.with_borrow(|b| assert_eq!(b.reads, reads));
}

#[test]
fn fstat_failure_closes_before_allocating() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    BACKEND.with(|b| b.borrow_mut().fail_stat = true);
    assert!(loader::load_interpreter_elf_image(&mut r, b"/elf", 0).is_err());
    BACKEND.with(|b| {
        let b = b.borrow();
        assert_eq!(b.opens, b.closes);
        assert!(b.allocations.is_empty());
    });
}

#[test]
fn whole_file_mmap_populates_snapshot_and_fixed_segment_maps_do_not_reread() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    let identity = 1 << 32 | 7;
    assert!(
        loader::file_mapping_source(&mut r, 7, identity, 8193, 4096, 4096)
            .ok()
            .unwrap()
            .is_none()
    );
    let first = loader::file_mapping_source(&mut r, 7, identity, 8193, 0, 8193)
        .ok()
        .unwrap()
        .unwrap();
    let reads = BACKEND.with(|b| b.borrow().reads);
    assert_eq!(
        loader::file_mapping_source(&mut r, 7, identity, 8193, 4096, 4096)
            .ok()
            .unwrap(),
        Some(first + 4096)
    );
    assert!(loader::file_mapping_source(&mut r, 7, identity, 8193, 8193, 1).is_err());
    BACKEND.with(|b| assert_eq!(b.borrow().reads, reads));
}

#[test]
fn cacheable_dso_snapshot_reuses_segment_reads_and_still_observes_file_versions() {
    let mut shm = [0; 65536];
    let mut runtime = fixture(&mut shm);
    let bytes = image_cache::MAX_IMAGE_BYTES - 37;
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        backend.bytes = elf_bytes(bytes);
        backend.bytes[65000] = 0x5a;
    });
    let first_identity = 1 << 32 | 7;
    assert_eq!(
        loader::file_mapping_source(&mut runtime, 7, first_identity, bytes, 4096, 65536)
            .unwrap_or_else(|_| panic!("partial mapping source failed")),
        None
    );
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.reads, 0);
        assert!(backend.allocations.is_empty());
    });
    let first = loader::file_mapping_source(&mut runtime, 7, first_identity, bytes, 0, bytes)
        .unwrap_or_else(|_| panic!("whole DSO snapshot failed"))
        .expect("whole-file snapshot within the ceiling is cacheable");
    let reads = BACKEND.with(|backend| backend.borrow().reads);
    assert_eq!(
        loader::file_mapping_source(&mut runtime, 7, first_identity, bytes, 4096, 65536)
            .unwrap_or_else(|_| panic!("warm segment failed")),
        Some(first + 4096)
    );
    assert_eq!(BACKEND.with(|backend| backend.borrow().reads), reads);
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        backend.identity = 2 << 32 | 7;
        backend.bytes[65000] = 0x42;
    });
    let next = loader::file_mapping_source(&mut runtime, 7, 2 << 32 | 7, bytes, 0, bytes)
        .unwrap_or_else(|_| panic!("changed DSO snapshot failed"))
        .expect("changed cacheable DSO remains cacheable");
    assert_ne!(next, first);
    assert!(BACKEND.with(|backend| backend.borrow().reads) > reads);
    assert_eq!(unsafe { *((first + 65000) as *const u8) }, 0x5a);
    assert_eq!(unsafe { *((next + 65000) as *const u8) }, 0x42);
    assert!(runtime.image_cache.retained_bytes() <= image_cache::MAX_RETAINED_BYTES);
}

#[test]
fn over_budget_file_mapping_bypasses_cache_without_prefetch_or_allocation() {
    let mut shm = [0; 65536];
    let mut runtime = fixture(&mut shm);
    let bytes = image_cache::MAX_IMAGE_BYTES + 1;
    let source = loader::file_mapping_source(&mut runtime, 7, 1 << 32 | 7, bytes, 0, bytes)
        .unwrap_or_else(|_| panic!("uncached mapping source failed"));
    assert_eq!(source, None);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.reads, 0);
        assert!(backend.allocations.is_empty());
    });
}

#[test]
fn whole_mapping_uses_one_lookup_and_one_selection_and_warm_ranges_only_one_lookup() {
    let mut shm = [0; 65536]; let mut runtime = fixture(&mut shm);
    let bytes = 8193; let identity = 1 << 32 | 7;
    BACKEND.with(|b| b.borrow_mut().bytes = elf_bytes(bytes));
    image_cache::take_query_counts();
    assert!(loader::file_mapping_source(&mut runtime, 7, identity, bytes, 4096, 4096).ok().unwrap().is_none());
    assert_eq!(image_cache::take_query_counts(), (1, 0));
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!(b.reads, 0); assert!(b.allocations.is_empty()); });
    let first = loader::file_mapping_source(&mut runtime, 7, identity, bytes, 0, bytes).ok().unwrap().unwrap();
    assert_eq!(image_cache::take_query_counts(), (1, 1));
    let reads = BACKEND.with(|b| b.borrow().reads);
    assert_eq!(loader::file_mapping_source(&mut runtime, 7, identity, bytes, 4096, 4096).ok().unwrap(), Some(first + 4096));
    assert_eq!(image_cache::take_query_counts(), (1, 0));
    assert_eq!(BACKEND.with(|b| b.borrow().reads), reads);
    assert!(loader::file_mapping_source(&mut runtime, 7, identity, bytes, bytes, 1).is_err());
    assert_eq!(image_cache::take_query_counts(), (0, 0));
    let next = 2 << 32 | 7;
    BACKEND.with(|b| b.borrow_mut().identity = next);
    assert!(loader::readonly_file_mapping_source(&mut runtime, 7, next, bytes, 0, bytes).ok().unwrap().is_some());
    assert_eq!(image_cache::take_query_counts(), (1, 1));
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!(b.opens, 0); assert_eq!(b.closes, 0); });
}

#[test]
fn a_preselected_mapping_fill_failure_retains_ownership_without_closing_the_callers_fd() {
    for capacity in [4096, 65536] {
    let mut shm = vec![0; capacity]; let mut runtime = fixture(&mut shm);
    let bytes = 8193; let identity = 1 << 32 | 7;
    BACKEND.with(|b| { let mut b = b.borrow_mut(); b.bytes = elf_bytes(bytes); b.fail_read = true; });
    image_cache::take_query_counts();
    assert!(loader::readonly_file_mapping_source(&mut runtime, 7, identity, bytes, 0, bytes).is_err());
    assert_eq!(image_cache::take_query_counts(), (1, 1));
    let streamed = image_cache::STREAMED_SOURCES;
    let address = if image_cache::IMMUTABLE_STORAGE && (capacity >= bytes || streamed) {
        assert!(runtime.image_cache.entry(0).is_none());
        None // The failed first read precedes owned-RAM construction.
    } else {
        let owner = runtime.image_cache.entry(0).expect("failed legacy fill remains owned");
        assert_eq!((owner.identity, owner.size), (0, 0));
        assert_eq!(owner.capacity, bytes.next_multiple_of(4096));
        Some(owner.address)
    };
    assert!(runtime.image_cache.get(identity, bytes).is_none());
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!(b.opens, 0); assert_eq!(b.closes, 0);
        if let Some(address) = address { assert!(b.allocations.iter().any(|(buffer, released)| !released && buffer.as_ptr() as Word == address)); }
        else { assert!(b.allocations.is_empty()); }
    });
    }
}

#[test]
fn full_window_snapshot_is_constructed_readonly_with_exact_bytes_and_zero_tail() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    for size in [256usize,4095,4096,4097,1547968,2*1024*1024] {
        let mut window=vec![0xa5;2*1024*1024];let mut r=fixture(&mut window);
        let mut expected=elf_bytes(size);for (i,b) in expected[128..].iter_mut().enumerate(){*b=(i%239) as u8;}
        BACKEND.with(|b|b.borrow_mut().bytes=expected.clone());
        let image=load(&mut r);let capacity=size.next_multiple_of(4096);
        assert_eq!(unsafe{core::slice::from_raw_parts(image.address as *const u8,size)},expected);
        assert!(unsafe{core::slice::from_raw_parts((image.address+size) as *const u8,capacity-size)}.iter().all(|&b|b==0));
        assert_eq!(load(&mut r).address,image.address);
        BACKEND.with(|b|{let b=b.borrow();assert_eq!((b.reads,b.readonly_creates,b.reclaimable_creates),(1,1,1));assert!(b.protection_attempts.is_empty());assert_eq!(b.self_pid_calls,0);assert_eq!(b.opens,b.closes);});
    }
}

#[test]
fn short_first_window_read_keeps_prefix_and_resumes_without_readonly_constructor() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    for limit in [1,73,4095,4096,65536] {
        let size=65537usize;let mut window=vec![0xa5;2*1024*1024];let mut r=fixture(&mut window);
        let expected=elf_bytes(size);BACKEND.with(|b|{let mut b=b.borrow_mut();b.bytes=expected.clone();b.short_read=Some(limit);});
        let image=load(&mut r);assert_eq!(unsafe{core::slice::from_raw_parts(image.address as *const u8,size)},expected);
        BACKEND.with(|b|{let b=b.borrow();assert_eq!(b.reads,size.div_ceil(limit));assert_eq!((b.readonly_creates,b.reclaimable_creates),(0,1));assert_eq!(b.protection_attempts.len(),1);assert_eq!(b.read_ranges[1].2,limit);});
    }
}

#[test]
fn readonly_constructor_failure_and_version_errors_never_publish_or_retry() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    for failure in 0..3 {
        let mut window=vec![0;65536];let mut r=fixture(&mut window);
        BACKEND.with(|b|{let mut b=b.borrow_mut();b.fail_create=failure==0;b.change_during_read=failure==1;b.fail_recheck=failure==2;});
        assert!(loader::load_interpreter_elf_image(&mut r,b"/elf",0).is_err());
        assert!(r.image_cache.get(1<<32|7,8193).is_none());
        BACKEND.with(|b|{let b=b.borrow();assert!(b.protection_attempts.is_empty());assert_eq!(b.reads,1);assert_eq!(b.opens,b.closes);
            if failure==0 {assert_eq!(b.readonly_create_attempts,1);assert!(b.allocations.is_empty());}
        });
        if failure!=0 {let owner=r.image_cache.entry(0).unwrap();assert_eq!(owner.identity,0);assert_eq!(owner.capacity,12288);}
    }
}

#[test]
fn versioned_whole_image_read_saves_the_recheck_and_rejects_a_stale_identity() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    for versioned in [false, true] {
        let mut shm = [0; 65536];
        let mut runtime = fixture(&mut shm);
        BACKEND.with(|b| b.borrow_mut().versioned_read = versioned);
        let image = load(&mut runtime);
        let actual = unsafe { core::slice::from_raw_parts(image.address as *const u8, image.size) };
        BACKEND.with(|b| {
            let b = b.borrow();
            assert_eq!(actual, b.bytes);
            assert_eq!((b.reads, b.stat_calls, b.opens, b.closes), (1, if versioned { 1 } else { 2 }, 1, 1));
        });
    }
    let mut shm = [0; 65536];
    let mut runtime = fixture(&mut shm);
    BACKEND.with(|b| b.borrow_mut().versioned_read = true);
    let stale = 2 << 32 | 7;
    assert!(loader::readonly_file_mapping_source(&mut runtime, 7, stale, 8193, 0, 8193).is_err());
    assert!(runtime.image_cache.get(stale, 8193).is_none());
    BACKEND.with(|b| {
        let b = b.borrow();
        assert_eq!(b.reads, 0);
        assert!(b.allocations.is_empty());
    });
}

#[test]
fn readonly_almost_whole_mapping_fills_one_tail_page_and_reuses_segments() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    for tail in [1, 80, 216, 752, 1440, 4095] {
        let mut shm = [0; 65536];
        let mut runtime = fixture(&mut shm);
        let prefix = 98304;
        let size = prefix + tail;
        let identity = 1 << 32 | 7;
        let bytes = elf_bytes(size);
        BACKEND.with(|b| b.borrow_mut().bytes = bytes.clone());
        let source = loader::readonly_file_mapping_source(&mut runtime, 7, identity, size, 0, prefix)
            .unwrap_or_else(|_| panic!("tail {tail} fill failed")).expect("bounded readonly tail");
        assert_eq!(unsafe { core::slice::from_raw_parts(source as *const u8, size) }, &bytes);
        let capacity = size.next_multiple_of(4096);
        assert!(unsafe { core::slice::from_raw_parts((source + size) as *const u8, capacity - size) }
            .iter().all(|byte| *byte == 0));
        assert!(runtime.image_cache.immutable_range(source, capacity));
        let reads = BACKEND.with(|b| {
            let b = b.borrow();
            assert_eq!(b.read_ranges.iter().map(|&(_, n, _)| n).sum::<usize>(), size);
            assert_eq!(b.reads, size.div_ceil(shm.len()));
            b.reads
        });
        for (offset, count) in [(4096, 65536), (prefix, tail)] {
            assert_eq!(loader::readonly_file_mapping_source(&mut runtime, 7, identity, size, offset, count)
                .unwrap_or_else(|_| panic!("warm read failed")), Some(source + offset));
        }
        BACKEND.with(|b| assert_eq!(b.borrow().reads, reads));
        assert!(runtime.image_cache.retained_bytes() <= image_cache::MAX_RETAINED_BYTES);
    }
}

#[test]
fn readonly_tail_admission_rejects_extra_pages_probes_offsets_and_unversioned_files() {
    for (size, offset, bytes, identity, readonly) in [
        (12288, 0, 8192, 1 << 32 | 7, true),
        (8193, 0, 8191, 1 << 32 | 7, true),
        (8193, 4096, 4096, 1 << 32 | 7, true),
        (4096, 0, 1, 1 << 32 | 7, true),
        (8193, 0, 8192, 7, true),
        (8193, 0, 8192, 1 << 32 | 7, false),
        (image_cache::MAX_RETAINED_BYTES + 1, 0, image_cache::MAX_RETAINED_BYTES, 1 << 32 | 7, true),
    ] {
        let mut shm = [0; 4096];
        let mut runtime = fixture(&mut shm);
        let f = if readonly { loader::readonly_file_mapping_source } else { loader::file_mapping_source };
        assert_eq!(f(&mut runtime, 7, identity, size, offset, bytes)
            .unwrap_or_else(|_| panic!("rejection failed")), None);
        BACKEND.with(|b| { let b = b.borrow(); assert_eq!(b.reads, 0); assert!(b.allocations.is_empty()); });
    }
}

#[test]
fn readonly_tail_fill_errors_and_changed_versions_never_publish() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    for change in [false, true] {
        let mut shm = [0; 4096];
        let mut runtime = fixture(&mut shm);
        let identity = 1 << 32 | 7;
        BACKEND.with(|b| {
            let mut b = b.borrow_mut(); b.bytes = elf_bytes(8193);
            b.change_during_read = change; b.fail_read = !change;
        });
        assert!(loader::readonly_file_mapping_source(&mut runtime, 7, identity, 8193, 0, 8192).is_err());
        assert!(runtime.image_cache.get(identity, 8193).is_none());
        let streamed = image_cache::STREAMED_SOURCES;
        if !change && streamed {
            assert!(runtime.image_cache.entry(0).is_none());
        } else {
            assert_eq!(runtime.image_cache.entry(0).unwrap().identity, 0);
        }
        BACKEND.with(|b| assert!(b.borrow().protection_attempts.is_empty()));
    }
}

#[test]
fn large_readonly_whole_mapping_uses_immutable_budget_without_prefetching_partial_or_writable_maps() {
    let mut shm = [0; 65536];
    let mut runtime = fixture(&mut shm);
    let bytes = 3514168;
    let identity = 1 << 32 | 7;
    BACKEND.with(|b| b.borrow_mut().bytes = elf_bytes(bytes));
    assert_eq!(loader::readonly_file_mapping_source(&mut runtime, 7, identity, bytes, 4096, 65536)
        .unwrap_or_else(|_| panic!("partial source failed")), None);
    assert_eq!(loader::file_mapping_source(&mut runtime, 7, identity, bytes, 0, bytes)
        .unwrap_or_else(|_| panic!("writable source failed")), None);
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!(b.reads, 0); assert!(b.allocations.is_empty()); });
    let source = loader::readonly_file_mapping_source(&mut runtime, 7, identity, bytes, 0, bytes)
        .unwrap_or_else(|_| panic!("readonly source failed"));
    if !image_cache::IMMUTABLE_STORAGE {
        assert_eq!(source, None);
        BACKEND.with(|b| assert_eq!(b.borrow().reads, 0));
        return;
    }
    let source = source.expect("immutable full-file mapping fits the existing total budget");
    let reads = BACKEND.with(|b| b.borrow().reads);
    assert_eq!(loader::readonly_file_mapping_source(&mut runtime, 7, identity, bytes, 4096, 65536)
        .unwrap_or_else(|_| panic!("warm segment failed")), Some(source + 4096));
    assert_eq!(loader::file_mapping_source(&mut runtime, 7, identity, bytes, 0, bytes)
        .unwrap_or_else(|_| panic!("warm writable copy source failed")), Some(source));
    BACKEND.with(|b| assert_eq!(b.borrow().reads, reads));
    assert!(runtime.image_cache.retained_bytes() <= image_cache::MAX_RETAINED_BYTES);
    let capacity = bytes.next_multiple_of(4096);
    assert!(runtime.image_cache.immutable_range(source, capacity));
    assert!(!runtime.image_cache.immutable_range(source, capacity + 4096));
    assert!(unsafe { core::slice::from_raw_parts((source + bytes) as *const u8, capacity - bytes) }
        .iter().all(|byte| *byte == 0));
}

#[test]
fn large_dso_window_uses_sealed_construction_instead_of_mutable_fill_and_protect() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    for size in [3171128usize,3514168] {
        let mut expected=elf_bytes(size);
        for (i,b) in expected[128..].iter_mut().enumerate(){*b=(i%239) as u8;}
        for window_bytes in [2*1024*1024,4*1024*1024] {
            let mut window=vec![0xa5;window_bytes];let mut r=fixture(&mut window);
            BACKEND.with(|b|b.borrow_mut().bytes=expected.clone());
            let source=loader::readonly_file_mapping_source(&mut r,7,1<<32|7,size,0,size)
                .unwrap_or_else(|_|panic!("large DSO fill failed")).unwrap();
            assert_eq!(unsafe{core::slice::from_raw_parts(source as *const u8,size)},expected);
            let capacity=size.next_multiple_of(4096);
            assert!(unsafe{core::slice::from_raw_parts((source+size) as *const u8,capacity-size)}.iter().all(|&b|b==0));
            assert_eq!(loader::readonly_file_mapping_source(&mut r,7,1<<32|7,size,4096,4096).ok().unwrap(),Some(source+4096));
            BACKEND.with(|b|{let b=b.borrow();assert_eq!(b.reads,size.div_ceil(window_bytes));
                let streamed = image_cache::STREAMED_SOURCES && window_bytes < size;
                assert_eq!(b.readonly_creates,usize::from(window_bytes>=size));
                assert_eq!(b.protection_attempts.len(),usize::from(window_bytes<size && !streamed));
                assert_eq!(b.reclaimable_creates,usize::from(!streamed));
                assert_eq!((b.opens,b.closes),(0,0));
            });
            assert_eq!(r.image_cache.retained_bytes(),capacity);
            assert!(r.image_cache.immutable_range(source,capacity));
        }
    }
}

#[test]
fn readonly_mapping_admission_never_exceeds_the_configured_total_budget() {
    let mut shm = [0; 65536];
    let mut runtime = fixture(&mut shm);
    let bytes = image_cache::MAX_RETAINED_BYTES + 1;
    assert_eq!(loader::readonly_file_mapping_source(&mut runtime, 7, 1 << 32 | 7, bytes, 0, bytes)
        .unwrap_or_else(|_| panic!("budget rejection failed")), None);
    BACKEND.with(|b| { let b = b.borrow(); assert_eq!(b.reads, 0); assert!(b.allocations.is_empty()); });
    let mut cache = image_cache::ImageCache::new();
    fill_small_owner_budget(&mut cache);
    assert_eq!(cache.retained_bytes(), image_cache::MAX_RETAINED_BYTES);
    assert_eq!(cache.replacement_mapping(3514168, true, 0), None);
    assert_eq!(cache.retained_bytes(), image_cache::MAX_RETAINED_BYTES);
}

#[test]
fn non_elf_file_mappings_cache_bytes_but_exec_still_rejects_them() {
    let mut shm = [0; 4096];
    let mut r = fixture(&mut shm);
    BACKEND.with(|b| b.borrow_mut().bytes[0] = 0);
    let identity = 1 << 32 | 7;
    assert!(
        loader::file_mapping_source(&mut r, 7, identity, 8193, 0, 8193)
            .ok()
            .unwrap()
            .is_some()
    );
    let reads = BACKEND.with(|b| b.borrow().reads);
    assert!(loader::load_interpreter_elf_image(&mut r, b"/elf", 0).is_err());
    BACKEND.with(|b| assert_eq!(b.borrow().reads, reads));
}

fn fill_small_cache(runtime: &mut state::Runtime) -> Word {
    let mut first = 0;
    for version in 1..=image_cache::ENTRIES {
        BACKEND.with(|backend| {
            let mut backend = backend.borrow_mut();
            backend.identity = version << 32 | 7;
            backend.bytes[8000] = 0x5a;
        });
        let address = load(runtime).address;
        if version == 1 {
            first = address;
        }
    }
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        backend.identity = (image_cache::ENTRIES + 1) << 32 | 7;
        backend.bytes[8000] = 0x42;
    });
    first
}

#[test]
fn published_backing_is_retired_not_overwritten_by_immutable_eviction() {
    let mut shm = [0; 4096];
    let mut runtime = fixture(&mut shm);
    let first = fill_small_cache(&mut runtime);
    let replacement = load(&mut runtime);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        let (old, retired) = &backend.allocations[0];
        assert_eq!(old.as_ptr() as Word, first);
        if image_cache::IMMUTABLE_STORAGE {
            assert!(*retired);
            // The mock retains retired bytes to model another physical owner.
            // The source VA is unmapped in production; do not read it there.
            // A later RAM object may reuse that VA with different backing.
            assert_eq!(old[8000], 0x5a);
            assert_eq!(backend.release_attempts, [(first, old.len())]);
        } else {
            // Baseline control: the legacy unshared heap buffer is refilled.
            assert!(!*retired);
            assert_eq!(replacement.address, first);
            assert_eq!(old[8000], 0x42);
            assert!(backend.release_attempts.is_empty());
        }
    });
    assert_eq!(
        unsafe { *((replacement.address + 8000) as *const u8) },
        0x42
    );
}

#[test]
fn file_padding_is_zero_and_cache_capacity_is_page_rounded() {
    let mut shm = [0; 4096];
    let mut runtime = fixture(&mut shm);
    let image = load(&mut runtime);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        let (bytes, released) = &backend.allocations[0];
        assert!(!released);
        assert_eq!(bytes.len(), image.size.next_multiple_of(4096));
        assert_eq!(bytes.len(), runtime.image_cache.entry(0).unwrap().capacity);
        let padding = &bytes[image.size..];
        assert!(padding.iter().all(|byte| *byte == 0));
        if image_cache::IMMUTABLE_STORAGE {
            assert_eq!(backend.reclaimable_creates, 1);
            assert_eq!(
                backend.protection_attempts,
                [(18, image.address, bytes.len(), 1)]
            );
        } else {
            assert_eq!(backend.reclaimable_creates, 0);
            assert!(backend.protection_attempts.is_empty());
        }
    });
}

#[test]
fn shorter_files_clear_their_last_page_when_heap_storage_is_reused() {
    const PAGE: usize = 4096;
    let size = PAGE + 907;
    for cached in [false, true] {
        let mut window = [0; PAGE];
        let mut runtime = fixture(&mut window);
        BACKEND.with_borrow_mut(|backend| {
            backend.bytes = elf_bytes(4 * PAGE);
            backend.bytes[size..].fill(0x5a);
            if !cached {
                backend.identity = 7;
            }
        });
        let first = if cached { fill_small_cache(&mut runtime) } else { load(&mut runtime).address };
        let allocations = BACKEND.with_borrow(|backend| backend.allocations.len());
        let expected = elf_bytes(size);
        BACKEND.with_borrow_mut(|backend| backend.bytes = expected.clone());
        let loaded = load(&mut runtime);
        assert_eq!(unsafe { core::slice::from_raw_parts(loaded.address as *const u8, size) }, expected);
        let end = size.next_multiple_of(PAGE);
        let padding = unsafe { core::slice::from_raw_parts((loaded.address + size) as *const u8, end - size) };
        assert!(padding.iter().all(|byte| *byte == 0));
        if !cached || !image_cache::IMMUTABLE_STORAGE {
            assert_eq!(loaded.address, first);
            BACKEND.with_borrow(|backend| assert_eq!(backend.allocations.len(), allocations));
            let unused = unsafe { core::slice::from_raw_parts((loaded.address + end) as *const u8, 4 * PAGE - end) };
            assert!(unused.iter().all(|byte| *byte == 0x5a));
        }
    }
}

#[test]
fn snapshot_owner_queries_across_fills_eviction_and_cache_hits() {
    if !image_cache::IMMUTABLE_STORAGE {
        return;
    }
    let mut shm = [0; 4096];
    let mut runtime = fixture(&mut shm);
    for index in 0..64 {
        BACKEND.with(|backend| backend.borrow_mut().identity = (1 << 32) | (1000 + index));
        let first = load(&mut runtime);
        let hit = load(&mut runtime);
        assert_eq!(first.address, hit.address);
    }
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.protection_attempts.len(), 64);
        assert_eq!(backend.opens, backend.closes);
        println!("SNAPSHOT-OWNER fills=64 hits=64 self-pid-queries={}", backend.self_pid_calls);
        assert_eq!(backend.self_pid_calls, 1);
    });
}

#[test]
fn snapshot_owner_failure_retries_and_protection_stays_mandatory() {
    if !image_cache::IMMUTABLE_STORAGE {
        return;
    }
    let mut shm = [0; 4096];
    let mut runtime = fixture(&mut shm);
    BACKEND.with(|backend| backend.borrow_mut().fail_self_pid = true);
    assert!(loader::load_interpreter_elf_image(&mut runtime, b"/elf", 0).is_err());
    assert!(runtime.image_cache.get(1 << 32 | 7, 8193).is_none());
    assert_eq!(runtime.image_cache.entry(0).unwrap().identity, 0);
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        assert!(backend.protection_attempts.is_empty());
        backend.fail_self_pid = false;
    });
    load(&mut runtime);
    BACKEND.with(|backend| {
        let mut backend = backend.borrow_mut();
        backend.identity = (2 << 32) | 7;
        backend.fail_protect = true;
    });
    assert!(loader::load_interpreter_elf_image(&mut runtime, b"/elf", 0).is_err());
    assert!(runtime.image_cache.get(2 << 32 | 7, 8193).is_none());
    BACKEND.with(|backend| backend.borrow_mut().fail_protect = false);
    load(&mut runtime);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        assert_eq!(backend.protection_attempts.len(), 3);
        assert_eq!(backend.opens, backend.closes);
        println!("SNAPSHOT-OWNER failure/retry/protect-failure/retry self-pid-queries={}",
            backend.self_pid_calls);
        assert_eq!(backend.self_pid_calls, 2);
    });
}

#[test]
fn immutable_protection_failure_keeps_an_unpublished_owned_snapshot() {
    let mut shm = [0; 4096];
    let mut runtime = fixture(&mut shm);
    BACKEND.with(|backend| backend.borrow_mut().fail_protect = true);
    let result = loader::load_interpreter_elf_image(&mut runtime, b"/elf", 0);
    if image_cache::IMMUTABLE_STORAGE {
        assert!(result.is_err());
        assert!(runtime.image_cache.get(1 << 32 | 7, 8193).is_none());
        let owner = runtime.image_cache.entry(0).unwrap();
        assert_eq!((owner.identity, owner.size, owner.capacity), (0, 0, 12288));
        BACKEND.with(|backend| {
            let backend = backend.borrow();
            assert!(!backend.allocations[0].1);
            assert_eq!(backend.protection_attempts.len(), 1);
            assert_eq!(backend.opens, backend.closes);
        });
        BACKEND.with(|backend| backend.borrow_mut().fail_protect = false);
        load(&mut runtime);
        assert!(runtime.image_cache.get(1 << 32 | 7, 8193).is_some());
    } else {
        assert!(result.is_ok());
        BACKEND.with(|backend| assert!(backend.borrow().protection_attempts.is_empty()));
    }
}

#[test]
fn failed_immutable_retirement_rejects_hits_retains_ownership_and_retries() {
    let mut shm = [0; 4096];
    let mut runtime = fixture(&mut shm);
    let first = fill_small_cache(&mut runtime);
    BACKEND.with(|backend| backend.borrow_mut().fail_release = true);
    if image_cache::IMMUTABLE_STORAGE {
        for attempt in 1..=2 {
            assert!(loader::load_interpreter_elf_image(&mut runtime, b"/elf", 0).is_err());
            assert!(runtime.image_cache.get(1 << 32 | 7, 8193).is_none());
            let owner = runtime.image_cache.entry(0).unwrap();
            assert_eq!(
                (owner.identity, owner.address, owner.capacity),
                (0, first, 12288)
            );
            BACKEND.with(|backend| {
                let backend = backend.borrow();
                assert_eq!(backend.reclaimable_creates, image_cache::ENTRIES);
                assert_eq!(backend.release_attempts.len(), attempt);
                assert!(!backend.allocations[0].1);
                assert_eq!(backend.opens, backend.closes);
            });
        }
        BACKEND.with(|backend| backend.borrow_mut().fail_release = false);
        load(&mut runtime);
        BACKEND.with(|backend| {
            let backend = backend.borrow();
            assert!(backend.allocations[0].1);
            assert_eq!(backend.release_attempts.len(), 3);
            assert_eq!(backend.reclaimable_creates, image_cache::ENTRIES + 1);
        });
    } else {
        // No retirement is attempted for a same-capacity legacy refill.
        assert_eq!(load(&mut runtime).address, first);
        BACKEND.with(|backend| assert!(backend.borrow().release_attempts.is_empty()));
    }
}

#[test]
fn failed_immutable_creation_does_not_publish_or_lose_an_owner_record() {
    let mut shm = [0; 4096];
    let mut runtime = fixture(&mut shm);
    BACKEND.with(|backend| backend.borrow_mut().fail_create = true);
    if image_cache::IMMUTABLE_STORAGE {
        assert!(loader::load_interpreter_elf_image(&mut runtime, b"/elf", 0).is_err());
        assert!(runtime.image_cache.entry(0).is_none());
        BACKEND.with(|backend| {
            let backend = backend.borrow();
            assert!(backend.allocations.is_empty());
            assert_eq!(backend.opens, backend.closes);
        });
        BACKEND.with(|backend| backend.borrow_mut().fail_create = false);
        load(&mut runtime);
        BACKEND.with(|backend| assert_eq!(backend.borrow().reclaimable_creates, 1));
    } else {
        load(&mut runtime);
        BACKEND.with(|backend| assert_eq!(backend.borrow().reclaimable_creates, 0));
    }
}

#[test]
fn failed_fill_stays_owned_until_its_entry_is_selected_for_replacement() {
    let mut shm = [0; 4096];
    let mut runtime = fixture(&mut shm);
    BACKEND.with(|backend| backend.borrow_mut().fail_read = true);
    assert!(loader::load_interpreter_elf_image(&mut runtime, b"/elf", 0).is_err());
    let failed = runtime.image_cache.entry(0).unwrap().address;
    assert_eq!(runtime.image_cache.entry(0).unwrap().identity, 0);
    BACKEND.with(|backend| backend.borrow_mut().fail_read = false);
    // Empty LRU entries can be filled first; this failed owner still counts
    // against admission. Once chosen as victim it must retire, not refill.
    for version in 2..=image_cache::ENTRIES {
        BACKEND.with(|backend| backend.borrow_mut().identity = version << 32 | 7);
        load(&mut runtime);
    }
    BACKEND.with(|backend| {
        backend.borrow_mut().identity = (image_cache::ENTRIES + 1) << 32 | 7;
    });
    let image = load(&mut runtime);
    BACKEND.with(|backend| {
        let backend = backend.borrow();
        if image_cache::IMMUTABLE_STORAGE {
            assert!(backend.allocations[0].1);
            assert_eq!(backend.reclaimable_creates, image_cache::ENTRIES + 1);
        } else {
            assert_eq!(image.address, failed);
            assert!(!backend.allocations[0].1);
        }
        assert_eq!(backend.opens, backend.closes);
    });
}

#[test]
fn immutable_mapping_admission_requires_a_live_complete_owned_range() {
    let mut cache = image_cache::ImageCache::new();
    cache.insert(0, (7 << 32) | 3, 0x10000, 5003, 8192, None);
    assert_eq!(cache.immutable_range(0x10000, 8192), image_cache::IMMUTABLE_STORAGE);
    assert_eq!(cache.immutable_range(0x11000, 4096), image_cache::IMMUTABLE_STORAGE);
    for (address, bytes) in [(0x10000, 0), (0xffff, 1), (0x10000, 8193), (usize::MAX, 2)] {
        assert!(!cache.immutable_range(address, bytes));
    }
    cache.invalidate(0);
    assert!(!cache.immutable_range(0x10000, 4096));
    cache.remove(0);
    assert!(!cache.immutable_range(0x10000, 4096));
}

fn eager_dso_header_floor() -> usize {
    if option_env!("NANAMI_EXACT_ELF_PREFIX") == Some("0") { 65536 } else { 4096 }
}

#[test]
fn deferred_elf_policy_requires_valid_dynamic_executable_whole_file_and_bounded_headers() {
    for (kind,flags,size,identity,expected) in [(3,5,524288,(1<<32)|7,true),(2,5,524288,(1<<32)|7,false),
        (3,4,524288,(1<<32)|7,false),
        (3,5,131072,(1<<32)|7,option_env!("NANAMI_EXACT_ELF_PREFIX") != Some("0")),
        (3,5,524288,7,false)] {
        let mut shm=vec![0;1024*1024];let mut r=fixture(&mut shm);
        BACKEND.with_borrow_mut(|b| {b.bytes=elf_bytes(size);b.bytes[16..18].copy_from_slice(&(kind as u16).to_le_bytes());
            b.bytes[68..72].copy_from_slice(&(flags as u32).to_le_bytes());b.identity=identity;});
        let source=loader::readonly_file_mapping_source(&mut r,7,identity,size,0,size).ok().unwrap();
        if identity >> 32 == 0 {assert!(source.is_none());continue;}
        let source=source.unwrap();
        let expected = expected && image_cache::IMMUTABLE_STORAGE;
        assert_eq!(r.image_cache.elf_snapshot_prefix(source,size),expected.then_some(eager_dso_header_floor()));
        assert_eq!(r.image_cache.elf_snapshot_prefix(source+4096,size-4096),None);
        assert_eq!(r.image_cache.elf_snapshot_prefix(source,size-8192),None);
        if expected {assert_eq!(r.image_cache.elf_snapshot_prefix(source,size-37),Some(eager_dso_header_floor()));}
    }
}

#[test]
fn deferred_cached_dso_accepts_load_complete_prefix_before_nonloaded_footer() {
    let size=512*1024;let loaded=256*1024;let mut shm=vec![0;1024*1024];let mut r=fixture(&mut shm);
    BACKEND.with_borrow_mut(|b| {b.bytes=elf_bytes(size);b.bytes[16..18].copy_from_slice(&3u16.to_le_bytes());
        b.bytes[96..104].copy_from_slice(&(loaded as u64).to_le_bytes());});
    let source=loader::readonly_file_mapping_source(&mut r,7,1<<32|7,size,0,size).ok().unwrap().unwrap();
    assert_eq!(r.image_cache.elf_snapshot_prefix(source,loaded),image_cache::IMMUTABLE_STORAGE.then_some(eager_dso_header_floor()));
    assert_eq!(r.image_cache.elf_snapshot_prefix(source,loaded-4096),None);
    assert_eq!(r.image_cache.elf_snapshot_prefix(source+4096,loaded),None);
}

#[test]
fn deferred_dso_maps_the_complete_leading_readonly_load_without_mapping_the_code_suffix() {
    for header_bytes in [4096, 65536, 65537, 144736, 1101656] {
        let size = 2 * 1024 * 1024;
        let mut metadata = elf::parse_elf64_image(&elf_bytes(size)).unwrap();
        metadata.elf_type = 3;
        metadata.load_segment_count = 2;
        metadata.segments[0].flags = 4;
        metadata.segments[0].file_size = header_bytes;
        metadata.segments[0].memory_size = header_bytes;
        let code = header_bytes.next_multiple_of(4096);
        metadata.segments[1] = elf::LoadSegment { offset: code, virtual_address: 0x400000 + code,
            file_size: size - code, memory_size: size - code, flags: 5 };
        let expected = eager_dso_header_floor().max(code);
        assert_eq!(image_cache::deferred_elf_prefix(&metadata, size), Some(expected));
        assert!(expected < size);
        let mut cache = image_cache::ImageCache::new();
        cache.insert(0, 1 << 32 | 7, 0x2000000, size, size, Some(metadata));
        assert_eq!(cache.elf_snapshot_prefix(0x2000000, size), image_cache::IMMUTABLE_STORAGE.then_some(expected));
    }
}

#[test]
fn deferred_metadata_prefix_never_expands_from_writable_executable_or_nonleading_loads() {
    for (flags, offset) in [(5, 0), (6, 0), (7, 0), (4, 4096)] {
        let mut metadata = elf::parse_elf64_image(&elf_bytes(1024 * 1024)).unwrap();
        metadata.elf_type = 3;
        metadata.load_segment_count = 2;
        metadata.segments[1] = metadata.segments[0];
        metadata.segments[0].flags = flags;
        metadata.segments[0].offset = offset;
        metadata.segments[0].file_size = 256 * 1024;
        assert_eq!(image_cache::deferred_elf_prefix(&metadata, 1024 * 1024), Some(eager_dso_header_floor()));
    }
    let mut metadata = elf::parse_elf64_image(&elf_bytes(1024 * 1024)).unwrap();
    metadata.elf_type = 3;
    metadata.load_segment_count = 2;
    metadata.segments[1] = metadata.segments[0];
    metadata.segments[0].flags = 4;
    metadata.segments[0].file_size = 2 * 1024 * 1024;
    assert_eq!(image_cache::deferred_elf_prefix(&metadata, 1024 * 1024), None);
    metadata.segments[0].file_size = usize::MAX;
    assert_eq!(image_cache::deferred_elf_prefix(&metadata, usize::MAX), None);
}

#[test]
fn exact_dso_prefix_covers_headers_and_small_files_without_an_arbitrary_eager_suffix() {
    let exact = option_env!("NANAMI_EXACT_ELF_PREFIX") != Some("0");
    for size in [8192usize, 12288, 32768, 65536, 131072, 262144, 524288] {
        let mut metadata = elf::parse_elf64_image(&elf_bytes(size)).unwrap();
        metadata.elf_type = 3;
        for offset in [64usize, 4090, 65536] {
            metadata.program_header_offset = offset;
            let headers = offset + metadata.program_header_count * metadata.program_header_entry_size;
            let expected = if size < 262144 && !exact || headers > 65536 || headers > size {
                None
            } else if exact { Some(headers.next_multiple_of(4096)) }
            else { Some(65536) };
            assert_eq!(image_cache::deferred_elf_prefix(&metadata, size), expected,
                "size={size} phoff={offset}");
            let mut cache = image_cache::ImageCache::new();
            cache.insert(0, 1 << 32 | 7, 0x2000000, size, size, Some(metadata));
            assert_eq!(cache.elf_snapshot_prefix(0x2000000, size),
                expected.filter(|_| image_cache::IMMUTABLE_STORAGE));
        }
        metadata.program_header_offset = usize::MAX;
        assert_eq!(image_cache::deferred_elf_prefix(&metadata, size), None);
    }
}

#[test]
fn main_exec_seals_a_checked_snapshot_and_reuses_only_matching_versions() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    for size in [image_cache::MAX_IMAGE_BYTES + 1, 16 * 1024 * 1024, 16 * 1024 * 1024 + 1] {
        check_versioned_exec(size);
    }
}

fn check_versioned_exec(size: usize) {
    let mut shm = vec![0; 64 * 1024];
    let mut runtime = fixture(&mut shm);
    BACKEND.with_borrow_mut(|backend| backend.bytes = elf_bytes(size));
    let first = load(&mut runtime);
    assert_eq!(runtime.exec_image_buffer, 0);
    assert!(runtime.image_cache.immutable_range(first.address, size));
    let reads = BACKEND.with_borrow(|b| b.reads);
    assert_eq!(load(&mut runtime).address, first.address);
    assert_eq!(BACKEND.with_borrow(|b| b.reads), reads);
    BACKEND.with_borrow_mut(|b| {
        b.identity += 1 << 32;
        b.bytes[size - 1] = 42;
    });
    let second = load(&mut runtime);
    assert!(runtime.image_cache.immutable_range(second.address, size));
    assert_eq!(unsafe { *((second.address + size - 1) as *const u8) }, 42);
    assert!(BACKEND.with_borrow(|b| b.reads) > reads);
    assert!(runtime.image_cache.retained_bytes() <= image_cache::MAX_RETAINED_BYTES);
}

#[test]
fn multi_window_exec_never_reuses_revoked_changed_or_incomplete_bytes() {
    if !image_cache::IMMUTABLE_STORAGE { return; }
    let size = image_cache::MAX_IMAGE_BYTES + 43;
    let mut shm = vec![0; 65536];
    let mut r = fixture(&mut shm);
    BACKEND.with_borrow_mut(|b| b.bytes = elf_bytes(size));
    let loaded = load(&mut r);
    let reads = BACKEND.with_borrow(|b| b.reads);
    assert!(reads > 1 && r.image_cache.immutable_range(loaded.address, size));
    let pad = size.next_multiple_of(4096) - size;
    let tail = unsafe { core::slice::from_raw_parts((loaded.address + size) as *const u8, pad) };
    assert!(tail.iter().all(|b| *b == 0));
    BACKEND.with_borrow_mut(|b| b.deny_exec = true);
    shm[..4].copy_from_slice(b"/elf");
    assert!(matches!(loader::load_linux_elf_image(&mut r, 0, 4), Err(loader::LoadError::PermissionDenied)));
    assert_eq!(BACKEND.with_borrow(|b| b.reads), reads);

    for changed in [true, false] {
        let mut r = fixture(&mut shm);
        BACKEND.with_borrow_mut(|b| {
            b.bytes = elf_bytes(size);
            b.change_during_read = changed;
            b.fail_protect = !changed;
        });
        shm[..4].copy_from_slice(b"/elf");
        assert!(loader::load_linux_elf_image(&mut r, 0, 4).is_err());
        assert!(!r.image_cache.contains(1 << 32 | 7, size));
        BACKEND.with_borrow(|b| assert_eq!(b.opens, b.closes));
    }
}

#[test]
fn multi_window_exec_only_retains_versioned_mains_with_immutable_storage() {
    let mut shm = vec![0; 65536];
    let size = image_cache::MAX_IMAGE_BYTES + 17;
    for versioned in [false, true] {
        let mut r = fixture(&mut shm);
        BACKEND.with_borrow_mut(|b| {
            if !versioned { b.identity = 7; }
            b.bytes = elf_bytes(size);
        });
        let interpreter = loader::load_interpreter_elf_image(&mut r, b"/elf", 0).ok().unwrap();
        assert!(!r.image_cache.immutable_range(interpreter.address, size));
        let first = load(&mut r);
        let reads = BACKEND.with_borrow(|b| b.reads);
        let next = load(&mut r);
        assert_eq!(first.address, next.address);
        let retain = versioned && image_cache::IMMUTABLE_STORAGE;
        assert_eq!(r.image_cache.immutable_range(next.address, size), retain);
        assert_eq!(BACKEND.with_borrow(|b| b.reads) == reads, retain);
    }
}
