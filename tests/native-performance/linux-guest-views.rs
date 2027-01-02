//! Actual native adapter: unsupported personalities never issue view requests.
#![allow(dead_code)]
extern crate self as nanami_runtime;
use std::cell::Cell;
pub type Word = usize;

const fn views_enabled(value: Option<&str>) -> bool {
    match value {
        Some(v) => matches!(v.as_bytes(), b"1"),
        None => cfg!(target_arch = "x86_64"),
    }
}
const READ_VIEWS: bool = views_enabled(option_env!("NANAMI_GUEST_READ_VIEWS"));
const WRITE_VIEWS: bool = views_enabled(option_env!("NANAMI_GUEST_WRITE_VIEWS"));

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum OsPersonality {
    Linux,
    FreeBsd,
}
#[derive(Clone, Copy)]
pub enum RequestError {
    Status(Word),
    Transport,
    Protocol,
}
pub use nanami_uapi::os::{OsPageViewEntry, OS_PAGE_VIEW_VECTOR_MAX,
    OS_RESPONSE_INVALID_ARGUMENT, OS_RESPONSE_PERMISSION_DENIED,
    OS_RESPONSE_INVALID_DESCRIPTOR, OS_RESPONSE_ILLEGAL_OPERATION, OS_RESPONSE_FATAL};
fn request_process_read_views(pid: Word, entries: &[OsPageViewEntry]) -> Result<(Word, Word), RequestError> {
    BATCH_REQUESTS.with(|count| count.set(count.get() + 1));
    for (index, entry) in entries.iter().enumerate() {
        match request_process_read_view(pid, entry.target, entry.local) {
            Ok(()) => {},
            Err(RequestError::Status(status)) => return Ok((index, status)),
            Err(error) => return Err(error),
        }
    }
    VECTOR_REPLY.with(Cell::get).unwrap_or(Ok((entries.len(), 0)))
}
fn request_process_write_views(pid: Word, entries: &[OsPageViewEntry]) -> Result<(Word, Word), RequestError> {
    BATCH_REQUESTS.with(|count| count.set(count.get() + 1));
    for (index, entry) in entries.iter().enumerate() {
        match request_process_write_view(pid, entry.target, entry.local) {
            Ok(()) => {},
            Err(RequestError::Status(status)) => return Ok((index, status)),
            Err(error) => return Err(error),
        }
    }
    VECTOR_REPLY.with(Cell::get).unwrap_or(Ok((entries.len(), 0)))
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/page_window.rs"]
pub mod page_window;
mod state {
    pub use super::{page_window, OsPersonality};
}
#[derive(Clone, Copy)]
struct Mapping { anonymous: bool, data_exempt: bool, prot: Word }
struct Mappings { generation: Cell<Word>, regions: Vec<Mapping> }
impl Mappings {
    fn any_checked_overlap(&self, _: Word, _: Word, test: impl FnMut(Mapping) -> bool) -> bool {
        self.regions.iter().copied().any(test)
    }
    fn generation(&self) -> Word {
        self.generation.get()
    }
    fn invalidate_views(&self) { self.generation.set(self.generation.get() + 1); }
}
struct Process {
    personality: OsPersonality,
    exited: bool,
    vm_group: Word,
    mappings: Mappings,
}
struct Runtime {
    large_support: bool,
    first_touch: Option<(Word, Word)>,
    fail_metadata: bool,
    committed: bool,
    posix_scratch: Word,
    posix_scratch_size: Word,
    posix_direct_shm: Word,
    posix_direct_shm_size: Word,
    network_shm: Word,
    network_shm_size: Word,
    terminal_shm: Word,
    terminal_shm_size: Word,
    read_window: page_window::ReadWindow,
    write_window: page_window::WriteWindow,
    process: Process,
}
impl Runtime {
    fn managed_process(&self, pid: Word) -> Option<&Process> {
        (pid == 7).then_some(&self.process)
    }
    fn mapping_protection_needed(&self, pid: Word, _: Word, _: Word, _: Word) -> Option<bool> {
        self.managed_process(pid).map(|_| true)
    }
    fn protect_mapping(&mut self, _: Word, _: Word, _: Word, _: Word) -> bool {
        if self.fail_metadata { return false; }
        self.committed = true;
        self.process.mappings.invalidate_views();
        true
    }
}
const LINUX_PAGE_SIZE: Word = 4096;
const LINUX_PROT_ALL: Word = 7;
const LINUX_PROT_WRITE: Word = 2;
const LINUX_PROT_READ: Word = 1;
const LINUX_PROT_NONE: Word = 0;
mod large_fault {
    use super::*;
    pub(super) const LARGE_PAGE: Word = 2 << 20;
    pub(super) fn supported(r: &Runtime) -> bool { r.large_support }
    pub(super) fn remember(r: &mut Runtime, pid: Word, base: Word, end: Word) -> Result<(), i32> {
        assert_eq!(pid, 7);
        assert_eq!(PROTECT_CALLS.get(), 1);
        assert!(r.committed);
        assert!(r.first_touch.replace((base, end)).is_none());
        Ok(())
    }
}
const EINVAL: i32 = 22;
const ENOMEM: i32 = 12;
mod guest_views {
    pub(super) use super::production::BeforeMmap;
}
mod file_remap {
    use super::*;
    pub(super) fn snapshot_write(_: &Runtime, _: Word, _: Word, _: Word, prot: Word) -> bool {
        prot & LINUX_PROT_WRITE != 0 && SNAPSHOT.with(Cell::get)
    }
    pub(super) fn before_protect(_: &Runtime, _: Word, _: Word) {}
    pub(super) fn after_protect(_: &Runtime, _: Word, _: ()) {}
}
thread_local! {
    static SNAPSHOT: Cell<bool> = const { Cell::new(false) };
    static PROTECT_FAIL: Cell<bool> = const { Cell::new(false) };
    static PROTECT_CALLS: Cell<usize> = const { Cell::new(0) };
}
mod memfd {
    use super::*;
    pub(super) fn protect(_: &Runtime, _: Word, _: Word, _: Word, _: Word) -> Result<(), i32> {
        PROTECT_CALLS.with(|n| n.set(n.get() + 1));
        if PROTECT_FAIL.with(Cell::get) { Err(5) } else { Ok(()) }
    }
}
mod private_memory {
    use super::*;
    pub(super) fn with_mapping_mutation<T>(r: &Runtime, pid: Word, base: Word, bytes: Word, _: bool,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
        // Model the mutation boundary; the separate quiescence harness uses
        // the real guard and checks stop ACKs before this range invalidation.
        production::invalidate_range(r, pid, base, bytes);
        operation()
    }
    pub(super) fn with_private_protect<T>(r: &Runtime, pid: Word, _: Word, _: Word,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
        production::invalidate(r, pid);
        operation()
    }
    pub(super) fn with_snapshot_write<T>(r: &Runtime, pid: Word, base: Word, bytes: Word,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> {
        production::invalidate_range(r, pid, base, bytes);
        operation()
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/memory_protection.rs"]
mod protection;
thread_local! {
    static REQUESTS: Cell<usize> = const { Cell::new(0) };
    static BATCH_REQUESTS: Cell<usize> = const { Cell::new(0) };
    static VECTOR_REPLY: Cell<Option<Result<(Word, Word), RequestError>>> = const { Cell::new(None) };
    static RELEASE_BATCHES: Cell<usize> = const { Cell::new(0) };
    static RELEASE_REPLY: Cell<Option<Result<Word, RequestError>>> = const { Cell::new(None) };
}
#[cfg(target_os = "linux")]
thread_local! {
    static INSTALL_VIEWS: Cell<bool> = const { Cell::new(false) };
    static INSTALL_READ_VIEWS: Cell<bool> = const { Cell::new(false) };
    static VIEWS: std::cell::RefCell<Vec<(Word, Word)>> = const { std::cell::RefCell::new(Vec::new()) };
}
#[cfg(target_os = "linux")]
extern "C" {
    fn mmap(address: *mut core::ffi::c_void, bytes: usize, prot: i32, flags: i32, fd: i32, offset: isize)
        -> *mut core::ffi::c_void;
    fn munmap(address: *mut core::ffi::c_void, bytes: usize) -> i32;
    fn mprotect(address: *mut core::ffi::c_void, bytes: usize, prot: i32) -> i32;
}
fn request_process_write_view(_: Word, page: Word, local: Word) -> Result<(), RequestError> {
    REQUESTS.with(|count| count.set(count.get() + 1));
    #[cfg(target_os = "linux")]
    if INSTALL_VIEWS.with(Cell::get) {
        let mapped = unsafe { mmap(local as *mut _, 4096, 3, 0x100022, -1, 0) };
        assert_eq!(mapped as Word, local, "{}", std::io::Error::last_os_error());
        VIEWS.with(|views| views.borrow_mut().push((page, local)));
        return Ok(());
    }
    // Refuse installation, so no synthetic fixed-VA mapping is dereferenced.
    Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED))
}
fn request_process_read_view(_: Word, page: Word, local: Word) -> Result<(), RequestError> {
    REQUESTS.with(|count| count.set(count.get() + 1));
    #[cfg(target_os = "linux")]
    if INSTALL_READ_VIEWS.with(Cell::get) {
        let mapped = unsafe { mmap(local as *mut _,4096,3,0x100022,-1,0) };
        assert_eq!(mapped as Word,local,"{}",std::io::Error::last_os_error());
        unsafe {
            for offset in 0..4096 { (local as *mut u8).add(offset).write(read_sample(page+offset,0)); }
            assert_eq!(mprotect(local as *mut _,4096,1),0);
        }
        VIEWS.with(|views|views.borrow_mut().push((page,local)));
        return Ok(());
    }
    Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED))
}
#[cfg(target_os = "linux")]
fn read_sample(address: Word, epoch: usize) -> u8 {
    (address.wrapping_mul(37) ^ (address >> 12) ^ epoch) as u8
}
fn request_mapping_release(local: Word, bytes: Word) -> Result<(), RequestError> {
    #[cfg(target_os = "linux")]
    if INSTALL_VIEWS.with(Cell::get) || INSTALL_READ_VIEWS.with(Cell::get) {
        assert_eq!(bytes, 4096);
        VIEWS.with(|views| {
            let mut views = views.borrow_mut();
            let index = views.iter().position(|(_, address)| *address == local).unwrap();
            views.remove(index);
        });
        assert_eq!(unsafe { munmap(local as *mut _, bytes) }, 0);
        return Ok(());
    }
    panic!("a denied installation owns no mapping to release");
}
thread_local! { static BOUND: Cell<bool> = const { Cell::new(false) }; }
fn vm_worker_bound() -> bool { BOUND.with(Cell::get) }

#[test]
#[cfg(target_os = "linux")]
fn single_worker_release_requires_explicit_ack_without_scalar_replay() {
    if option_env!("NANAMI_BATCH_PAGE_RELEASE") == Some("0") { return; }
    BOUND.with(|flag| flag.set(true));
    RELEASE_BATCHES.with(|count| count.set(0));
    // An unoccupied slot simulates a retry of an already unmapped page.
    // A scalar replay in this mock would panic.
    for (i, reply) in [Err(RequestError::Transport), Err(RequestError::Protocol),
            Err(RequestError::Status(OS_RESPONSE_FATAL)), Ok(0), Ok(2), Ok(1)].into_iter().enumerate() {
        RELEASE_REPLY.with(|cell| cell.set(Some(reply)));
        assert_eq!(production::release_one_for_test(0x4000).is_ok(), matches!(reply, Ok(1)));
        RELEASE_BATCHES.with(|count| assert_eq!(count.get(), i + 1));
    }
    BOUND.with(|flag| flag.set(false));
    RELEASE_REPLY.with(|cell| cell.set(None));
}
fn request_mapping_release_views(locals: &[Word]) -> Result<Word, RequestError> {
    RELEASE_BATCHES.with(|count| count.set(count.get() + 1));
    let mut acknowledged = 0;
    for (index, &local) in locals.iter().enumerate() {
        #[cfg(target_os = "linux")]
        let present = VIEWS.with(|views| views.borrow().iter().any(|&(_, address)| address == local));
        #[cfg(not(target_os = "linux"))]
        let present = true;
        if !present || request_mapping_release(local, 4096).is_ok() { acknowledged |= 1 << index; }
    }
    RELEASE_REPLY.with(Cell::get).unwrap_or(Ok(acknowledged))
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/guest_views.rs"]
mod production;

#[test]
#[cfg(target_os = "linux")]
fn large_direct_write_inputs_use_readonly_native_aliases_and_fresh_samples() {
    let control = [0u8; 32];
    let mut direct = vec![0xabu8; 16391];
    let mut runtime = runtime(&control, OsPersonality::Linux);
    runtime.posix_direct_shm = direct.as_mut_ptr() as Word;
    runtime.posix_direct_shm_size = direct.len();
    if !READ_VIEWS { return; }
    INSTALL_READ_VIEWS.with(|mode| mode.set(true));
    for epoch in 0..20 {
        if epoch != 0 {
            VIEWS.with(|views| for &(page, local) in views.borrow().iter() {
                unsafe {
                    assert_eq!(mprotect(local as *mut _, 4096, 3), 0);
                    for offset in 0..4096 { (local as *mut u8).add(offset).write(read_sample(page + offset, epoch)); }
                    assert_eq!(mprotect(local as *mut _, 4096, 1), 0);
                }
            });
        }
        let len = [16384, 4097, 8192, 12289, 16383][epoch % 5];
        direct.fill(0xab);
        assert!(production::copy_into_scratch(&runtime, 7, 0x5013, runtime.posix_direct_shm + 7, len));
        for offset in 0..len { assert_eq!(direct[7 + offset], read_sample(0x5013 + offset, epoch)); }
        assert!(direct[..7].iter().chain(&direct[7 + len..]).all(|b| *b == 0xab));
        REQUESTS.with(|count| assert_eq!(count.get(), 5));
    }
    production::invalidate(&runtime, 7);
    VIEWS.with(|views| assert!(views.borrow().is_empty()));
    INSTALL_READ_VIEWS.with(|mode| mode.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn repeated_direct_write_inputs_reuse_readonly_cross_page_views_and_current_samples() {
    let control = [0u8;32];
    let mut direct = vec![0xabu8;4119];
    let mut runtime = runtime(&control,OsPersonality::Linux);
    runtime.posix_direct_shm=direct.as_mut_ptr() as Word;
    runtime.posix_direct_shm_size=direct.len();
    if !READ_VIEWS {
        assert!(!production::copy_into_scratch(&runtime,7,0x5013,runtime.posix_direct_shm+7,4096));
        REQUESTS.with(|count|assert_eq!(count.get(),0));
        return;
    }
    INSTALL_READ_VIEWS.with(|mode|mode.set(true));
    for epoch in 0..100 {
        if epoch != 0 {
            VIEWS.with(|views|for &(page,local) in views.borrow().iter() {
                // Simulate producer changes between samples. NativeEffects
                // sees a read-only alias again for the entire actual copy.
                unsafe {
                    assert_eq!(mprotect(local as *mut _,4096,3),0);
                    for offset in 0..4096 { (local as *mut u8).add(offset).write(read_sample(page+offset,epoch)); }
                    assert_eq!(mprotect(local as *mut _,4096,1),0);
                }
            });
        }
        let len=if epoch==0 {4096} else {[1,8,17,127,1024,4095,4096][epoch%7]};
        direct.fill(0xab);
        assert!(production::copy_into_scratch(&runtime,7,0x5013,runtime.posix_direct_shm+7,len));
        for offset in 0..len { assert_eq!(direct[7+offset],read_sample(0x5013+offset,epoch)); }
        assert!(direct[..7].iter().chain(&direct[7+len..]).all(|byte|*byte==0xab));
        REQUESTS.with(|count|assert_eq!(count.get(),2));
    }
    production::invalidate(&runtime,7);
    VIEWS.with(|views|assert!(views.borrow().is_empty()));
    INSTALL_READ_VIEWS.with(|mode|mode.set(false));
    println!("POSIX-WRITE-NATIVE read-grants=2 copies=100 warm-extra-grants=0 guards=ok readonly-during-copy=true");
}

#[test]
fn delegated_write_destination_bounds_and_failed_read_lease_preserve_bytes() {
    let control = [0u8; 32];
    let mut direct = vec![0xa5u8;128];
    let mut runtime = runtime(&control,OsPersonality::Linux);
    runtime.posix_direct_shm = direct.as_mut_ptr() as Word;
    runtime.posix_direct_shm_size = direct.len();
    let base = runtime.posix_direct_shm;
    assert!(!production::copy_into_scratch(&runtime,7,4096,base+120,8));
    REQUESTS.with(|count|assert_eq!(count.replace(0),usize::from(READ_VIEWS)));
    for (destination,bytes) in [(base-1,1),(base+127,2),(base+128,1),(Word::MAX-3,8),(base,4097)] {
        assert!(!production::copy_into_scratch(&runtime,7,4096,destination,bytes));
    }
    runtime.posix_direct_shm_size=0;
    assert!(!production::copy_into_scratch(&runtime,7,4096,base,8));
    runtime.posix_direct_shm_size=128; runtime.posix_direct_shm=0;
    assert!(!production::copy_into_scratch(&runtime,7,4096,base,8));
    runtime.posix_direct_shm=base; runtime.process.exited=true;
    assert!(!production::copy_into_scratch(&runtime,7,4096,base,8));
    REQUESTS.with(|count|assert_eq!(count.get(),0));
    assert_eq!(direct,vec![0xa5;128]);
}

#[test]
fn network_scratch_admission_is_bounded_and_failed_leases_preserve_payload() {
    let mut network = vec![0xa5u8; 128];
    let mut runtime = runtime(&[0u8; 32], OsPersonality::Linux);
    runtime.network_shm = network.as_mut_ptr() as Word;
    runtime.network_shm_size = network.len();
    let base = runtime.network_shm;
    assert!(!production::copy_into_scratch(&runtime, 7, 4096, base + 120, 8));
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, base + 120, 8));
    REQUESTS.with(|count| {
        assert_eq!(count.replace(0), usize::from(READ_VIEWS) + usize::from(WRITE_VIEWS));
    });
    for (address, bytes) in [
        (base - 1, 1), (base + 127, 2), (base + 128, 1), (Word::MAX - 3, 8),
    ] {
        assert!(!production::copy_into_scratch(&runtime, 7, 4096, address, bytes));
        assert!(!production::copy_from_scratch(&runtime, 7, 4096, address, bytes));
    }
    runtime.network_shm_size = 0;
    assert!(!production::copy_into_scratch(&runtime, 7, 4096, base, 8));
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, base, 8));
    runtime.network_shm_size = network.len();
    runtime.process.exited = true;
    assert!(!production::copy_into_scratch(&runtime, 7, 4096, base, 8));
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, base, 8));
    REQUESTS.with(|count| assert_eq!(count.get(), 0));
    assert_eq!(network, vec![0xa5; 128]);
}

#[test]
#[cfg(target_os = "linux")]
fn network_copies_reuse_authorized_guest_pages_and_sample_current_payloads() {
    check_io_window(false);
}

#[test]
#[cfg(target_os = "linux")]
fn terminal_copies_reuse_authorized_guest_pages_and_sample_current_payloads() {
    check_io_window(true);
}

#[cfg(target_os = "linux")]
fn check_io_window(terminal: bool) {
    if !READ_VIEWS || !WRITE_VIEWS {
        return;
    }
    let mut window = vec![0xa5u8; 4119];
    let mut runtime = runtime(&[0u8; 32], OsPersonality::Linux);
    let base = window.as_mut_ptr() as Word;
    if terminal {
        runtime.terminal_shm = base;
        runtime.terminal_shm_size = window.len();
    } else {
        runtime.network_shm = base;
        runtime.network_shm_size = window.len();
    }
    for ptr in [base - 1, base + window.len() - 7, Word::MAX - 3] {
        assert!(!production::copy_into_scratch(&runtime, 7, 4096, ptr, 8));
        assert!(!production::copy_from_scratch(&runtime, 7, 4096, ptr, 8));
    }
    INSTALL_READ_VIEWS.with(|mode| mode.set(true));
    INSTALL_VIEWS.with(|mode| mode.set(true));
    assert!(production::copy_into_scratch(&runtime, 7, 0x5013, base + 7, 4096));
    for offset in 0..4096 {
        assert_eq!(window[7 + offset], read_sample(0x5013 + offset, 0));
    }
    assert!(window[..7].iter().chain(&window[4103..]).all(|byte| *byte == 0xa5));
    for epoch in 0..64 {
        let bytes = [4096, 5, 163, 1024, 4095][epoch % 5];
        window[7..7 + bytes].fill(epoch as u8);
        assert!(production::copy_from_scratch(&runtime, 7, 0x9013,
            base + 7, bytes));
        VIEWS.with(|views| {
            for &(page, local) in views.borrow().iter().filter(|(page, _)| *page >= 0x9000) {
                let begin = page.max(0x9013);
                let end = (page + 4096).min(0x9013 + bytes);
                if begin < end {
                    let actual = unsafe {
                        core::slice::from_raw_parts((local + begin - page) as *const u8, end - begin)
                    };
                    assert!(actual.iter().all(|byte| *byte == epoch as u8));
                }
            }
        });
        REQUESTS.with(|count| assert_eq!(count.get(), 4));
    }
    production::invalidate(&runtime, 7);
    assert!(!production::copy_from_scratch_cached(&runtime, 7, 0x9013, base + 7, 5));
    VIEWS.with(|views| assert!(views.borrow().is_empty()));
    INSTALL_READ_VIEWS.with(|mode| mode.set(false));
    INSTALL_VIEWS.with(|mode| mode.set(false));
}

#[test]
fn actual_native_copy_preserves_every_alignment_tail_and_output_guard() {
    use std::mem::MaybeUninit;
    let lengths: Vec<_> = (0..80).chain([127,128,129,255,256,257,263,264,511,512,513,1023,1024,2047,2048,2049,2055,2056,4095,4096]).collect();
    for input_alignment in 0..8 {
        for output_alignment in 0..8 {
            for &len in &lengths {
                let mut input = vec![0x39; len + 32];
                let start = 8 + input_alignment;
                for (i,b) in input[start..start + len].iter_mut().enumerate() { *b = i.wrapping_mul(71) as u8; }
                let before = input.clone();
                let offset = 8 + output_alignment;
                let mut captured = vec![MaybeUninit::new(0xa5u8); len + 32];
                unsafe {
                    production::read_native_for_test(input.as_ptr().add(start) as Word,
                        &mut captured[offset..offset + len]);
                }
                let captured: Vec<_> = captured.iter().map(|b| unsafe { b.assume_init() }).collect();
                assert_eq!(&captured[offset..offset + len], &input[start..start + len]);
                assert!(captured[..offset].iter().chain(&captured[offset + len..]).all(|b| *b == 0xa5));
                assert_eq!(input,before);

                let mut destination = vec![0xa5u8; len + 32];
                unsafe {
                    production::write_native_for_test(destination.as_mut_ptr().add(offset) as Word,
                        &input[start..start + len]);
                }
                assert_eq!(&destination[offset..offset + len], &input[start..start + len]);
                assert!(destination[..offset].iter().chain(&destination[offset + len..]).all(|b| *b == 0xa5));
                assert_eq!(input,before);
            }
        }
    }
}

#[test]
#[cfg(target_os = "linux")]
fn long_native_copies_stop_exactly_at_an_inaccessible_page() {
    use std::mem::MaybeUninit;
    let allocation = unsafe { mmap(std::ptr::null_mut(), 3 * 4096, 0, 0x22, -1, 0) };
    assert_ne!(allocation as Word, Word::MAX);
    let page = allocation as Word + 4096;
    assert_eq!(unsafe { mprotect(page as *mut _, 4096, 3) }, 0);
    for len in [2047, 2048, 2049, 2055, 2056, 4095, 4096] {
        unsafe { std::ptr::write_bytes(page as *mut u8, 0x39, 4096); }
        assert_eq!(unsafe { mprotect(page as *mut _, 4096, 1) }, 0);
        let start = page + 4096 - len;
        let mut output = vec![MaybeUninit::new(0xa5u8); len + 16];
        unsafe { production::read_native_for_test(start, &mut output[7..7 + len]); }
        for (i, byte) in output.iter().enumerate() {
            assert_eq!(unsafe { byte.assume_init() }, if (7..7 + len).contains(&i) { 0x39 } else { 0xa5 });
        }
        assert_eq!(unsafe { mprotect(page as *mut _, 4096, 3) }, 0);
        let input = vec![0x71; len];
        unsafe { production::write_native_for_test(start, &input); }
        let bytes = unsafe { std::slice::from_raw_parts(page as *const u8, 4096) };
        assert!(bytes[..4096 - len].iter().all(|byte| *byte == 0x39));
        assert!(bytes[4096 - len..].iter().all(|byte| *byte == 0x71));
    }
    assert_eq!(unsafe { munmap(allocation, 3 * 4096) }, 0);
}

fn runtime(scratch: &[u8], personality: OsPersonality) -> Runtime {
    REQUESTS.with(|count| count.set(0));
    BATCH_REQUESTS.with(|count| count.set(0));
    VECTOR_REPLY.with(|reply| reply.set(None));
    RELEASE_BATCHES.with(|count| count.set(0));
    RELEASE_REPLY.with(|reply| reply.set(None));
    PROTECT_FAIL.with(|fail| fail.set(false));
    PROTECT_CALLS.with(|n| n.set(0));
    Runtime {
        large_support: true,
        first_touch: None,
        fail_metadata: false,
        committed: false,
        posix_scratch: scratch.as_ptr() as Word,
        posix_scratch_size: scratch.len(),
        posix_direct_shm: 0,
        posix_direct_shm_size: 0,
        network_shm: 0,
        network_shm_size: 0,
        terminal_shm: 0,
        terminal_shm_size: 0,
        read_window: page_window::ReadWindow::new(),
        write_window: page_window::WriteWindow::new(),
        process: Process {
            personality,
            exited: false,
            vm_group: 7,
            mappings: Mappings { generation: Cell::new(1), regions: Vec::new() },
        },
    }
}

#[cfg(target_os = "linux")]
fn capture_views(runtime: &Runtime) -> Option<production::BeforeMmap> {
    let before = production::BeforeMmap::capture(runtime, 7);
    assert_eq!(before.is_some(), READ_VIEWS || WRITE_VIEWS);
    before
}

#[test]
#[cfg(target_os = "linux")]
fn protection_preflight_errors_leave_current_native_views_and_generation_untouched() {
    let mut r = runtime(&[0u8; 32], OsPersonality::Linux);
    INSTALL_VIEWS.with(|n| n.set(true));
    assert_eq!(production::copy_from_owned(&r, 7, 8192, &[19; 8]), WRITE_VIEWS);
    let generation = r.process.mappings.generation();
    for (pid, base, bytes, prot, error) in [(7, 0, 1, 1, EINVAL), (7, 1, 1, 1, EINVAL),
        (7, 4096, 0, 1, EINVAL), (7, 4096, 4096, 8, EINVAL),
        (7, 4096, Word::MAX, 1, ENOMEM), (99, 4096, 4096, 1, ENOMEM)] {
        assert_eq!(protection::protect(&mut r, pid, base, bytes, prot), Err(error));
        assert_eq!(r.process.mappings.generation(), generation);
        assert_eq!(production::copy_from_owned_cached(&r, 7, 8192, &[21; 8]), WRITE_VIEWS);
    }
    assert_eq!(PROTECT_CALLS.with(Cell::get), 0);
    assert_eq!(REQUESTS.with(Cell::get), usize::from(WRITE_VIEWS));
    production::invalidate(&r, 7);
    INSTALL_VIEWS.with(|n| n.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn readonly_protection_commits_keep_disjoint_native_aliases_and_withdraw_touched_pages() {
    let mut r = runtime(&[0u8; 32], OsPersonality::Linux);
    INSTALL_READ_VIEWS.with(|n| n.set(true));
    INSTALL_VIEWS.with(|n| n.set(true));
    let mut output = [core::mem::MaybeUninit::uninit(); 8];
    assert_eq!(production::copy_into_owned(&r, 7, 4096, &mut output), READ_VIEWS);
    assert_eq!(production::copy_from_owned(&r, 7, 8192, &[19; 8]), WRITE_VIEWS);
    assert_eq!(production::copy_into_owned(&r, 7, 0x401000, &mut output), READ_VIEWS);
    assert_eq!(production::copy_from_owned(&r, 7, 0x401000, &[21; 8]), WRITE_VIEWS);
    let grants = 2 * (usize::from(READ_VIEWS) + usize::from(WRITE_VIEWS));
    assert_eq!(REQUESTS.with(Cell::get), grants);
    for round in 0..128 {
        assert_eq!(protection::protect(&mut r, 7, 0x401000, 4096, round & 1), Ok(0));
        assert_eq!(production::copy_into_owned(&r, 7, 4096, &mut output), READ_VIEWS);
        assert_eq!(production::copy_from_owned_cached(&r, 7, 8192, &[round as u8; 8]), WRITE_VIEWS);
        assert!(!production::copy_from_owned_cached(&r, 7, 0x401000, &[99; 8]));
    }
    assert_eq!(REQUESTS.with(Cell::get), grants);
    VIEWS.with(|v| assert_eq!(v.borrow().len(), usize::from(READ_VIEWS) + usize::from(WRITE_VIEWS)));
    production::invalidate(&r, 7);
    INSTALL_READ_VIEWS.with(|n| n.set(false));
    INSTALL_VIEWS.with(|n| n.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn owned_header_read_can_borrow_the_current_output_page_without_another_mapping() {
    if !READ_VIEWS || !WRITE_VIEWS { return; }
    let r = runtime(&[0; 32], OsPersonality::Linux);
    INSTALL_VIEWS.with(|n| n.set(true));
    let mut header = [core::mem::MaybeUninit::uninit(); 56];
    for value in [1, 7, 11] {
        assert!(production::copy_from_owned(&r, 7, 0x4013, &[value; 56]));
        assert!(production::copy_into_owned(&r, 7, 0x4013, &mut header));
        assert!(header.iter().all(|b| unsafe { b.assume_init() } == value));
        assert_eq!(REQUESTS.with(Cell::get), 1);
    }
    production::invalidate_range(&r, 7, 0x4000, 4096);
    assert!(!production::copy_into_owned(&r, 7, 0x4013, &mut header));
    assert_eq!(REQUESTS.with(Cell::get), 2);
    INSTALL_VIEWS.with(|n| n.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn snapshot_write_keeps_only_disjoint_views_after_both_commits() {
    SNAPSHOT.with(|enabled| enabled.set(true));
    for failure in [None, Some(5), Some(ENOMEM)] {
        let mut r = runtime(&[0u8; 32], OsPersonality::Linux);
        INSTALL_READ_VIEWS.with(|n| n.set(true));
        INSTALL_VIEWS.with(|n| n.set(true));
        let mut output = [core::mem::MaybeUninit::uninit(); 8];
        assert_eq!(production::copy_into_owned(&r, 7, 4096, &mut output), READ_VIEWS);
        assert_eq!(production::copy_from_owned(&r, 7, 8192, &[19; 8]), WRITE_VIEWS);
        assert_eq!(production::copy_into_owned(&r, 7, 0x401000, &mut output), READ_VIEWS);
        PROTECT_FAIL.with(|fail| fail.set(failure == Some(5)));
        r.fail_metadata = failure == Some(ENOMEM);
        assert_eq!(protection::protect(&mut r, 7, 0x401000, 4096, 3), failure.map_or(Ok(0), Err));
        assert_eq!(production::copy_from_owned_cached(&r, 7, 8192, &[41; 8]),
            WRITE_VIEWS && failure.is_none());
        let grants = REQUESTS.with(Cell::get);
        assert_eq!(production::copy_into_owned(&r, 7, 4096, &mut output), READ_VIEWS);
        assert_eq!(REQUESTS.with(Cell::get), grants + usize::from(READ_VIEWS && failure.is_some()));
        assert_eq!(production::copy_into_owned(&r, 7, 0x401000, &mut output), READ_VIEWS);
        assert_eq!(REQUESTS.with(Cell::get),
            grants + usize::from(READ_VIEWS) * (1 + usize::from(failure.is_some())));
        production::invalidate(&r, 7);
        INSTALL_READ_VIEWS.with(|n| n.set(false));
        INSTALL_VIEWS.with(|n| n.set(false));
    }
    SNAPSHOT.with(|enabled| enabled.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn populated_fault_drops_the_whole_cow_cluster_but_keeps_adjacent_pages() {
    let r = runtime(&[0u8; 32], OsPersonality::Linux);
    INSTALL_VIEWS.with(|n| n.set(true));
    let bytes = nanami_uapi::os::OS_PRIVATE_WRITE_CLUSTER_PAGES * 4096;
    let base = 4 * bytes;
    let pages = [base - 4096, base, base + bytes - 4096, base + bytes];
    for page in pages {
        assert_eq!(production::copy_from_owned(&r, 7, page, &[11; 8]), WRITE_VIEWS);
    }
    let before = capture_views(&r);
    production::invalidate_range(&r, 7, base, bytes);
    for page in pages {
        assert!(!production::copy_from_owned_cached(&r, 7, page, &[12; 8]));
    }
    if let Some(before) = before {
        before.completed_fault(&r, 7, base, bytes);
    }
    for page in pages {
        assert_eq!(production::copy_from_owned_cached(&r, 7, page, &[13; 8]),
            WRITE_VIEWS && !(base..base + bytes).contains(&page));
    }
    assert_eq!(REQUESTS.with(Cell::get), pages.len() * usize::from(WRITE_VIEWS));
    production::invalidate(&r, 7);
    INSTALL_VIEWS.with(|n| n.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn failed_protection_and_write_upgrades_never_reactivate_retained_aliases() {
    for failure in 0..3 {
        let mut r = runtime(&[0u8; 32], OsPersonality::Linux);
        INSTALL_VIEWS.with(|n| n.set(true));
        assert_eq!(production::copy_from_owned(&r, 7, 8192, &[19; 8]), WRITE_VIEWS);
        PROTECT_FAIL.with(|fail| fail.set(failure == 0));
        r.fail_metadata = failure == 1;
        let (prot, expected) = match failure { 0 => (1, Err(5)), 1 => (1, Err(ENOMEM)), _ => (3, Ok(0)) };
        assert_eq!(protection::protect(&mut r, 7, 0x401000, 4096, prot), expected);
        assert!(!production::copy_from_owned_cached(&r, 7, 8192, &[99; 8]));
        let before = capture_views(&r);
        r.process.mappings.invalidate_views();
        if let Some(before) = before { before.completed(&r, 7, 0x800000, 4096); }
        assert!(!production::copy_from_owned_cached(&r, 7, 8192, &[99; 8]));
        assert_eq!(REQUESTS.with(Cell::get), usize::from(WRITE_VIEWS));
        production::invalidate(&r, 7);
        VIEWS.with(|v| assert!(v.borrow().is_empty()));
        INSTALL_VIEWS.with(|n| n.set(false));
    }
}

#[test]
#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn large_first_touch_only_after_a_committed_private_reservation_upgrade() {
    let base = 0x401000;
    let large = large_fault::LARGE_PAGE;
    let reserved = Mapping { anonymous: true, data_exempt: false, prot: 0 };
    for i in 0..12 {
        let mut r = runtime(&[0u8; 32], OsPersonality::Linux);
        let mut last = reserved;
        let mut len = large;
        let mut prot = 3;
        match i {
            0 => len = large + 1,
            1 => len -= 1,
            2 => len -= 4096,
            3 => prot = 1,
            4 => prot = 7,
            5 => last.anonymous = false,
            6 => last.prot = 1,
            7 => last.data_exempt = true,
            8 => r.large_support = false,
            9 => PROTECT_FAIL.set(true),
            10 => r.fail_metadata = true,
            _ => (),
        }
        r.process.mappings.regions.extend([reserved, last]);
        let result = protection::protect(&mut r, 7, base, len, prot);
        assert_eq!(result, match i { 9 => Err(5), 10 => Err(ENOMEM), _ => Ok(0) });
        let expected = match i {
            0 => Some((base, base + large + 4096)),
            1 | 11 => Some((base, base + large)),
            _ => None,
        };
        assert_eq!(r.first_touch, expected, "case {i}");
    }
}

#[test]
#[cfg(target_os = "linux")]
fn completed_private_mmap_preserves_disjoint_native_views_and_replacement_revalidates() {
    let runtime = runtime(&[0u8; 32], OsPersonality::Linux);
    INSTALL_READ_VIEWS.with(|mode|mode.set(true));
    INSTALL_VIEWS.with(|mode|mode.set(true));
    let mut output=[core::mem::MaybeUninit::uninit();8];
    assert_eq!(production::copy_into_owned(&runtime,7,4096,&mut output), READ_VIEWS);
    assert_eq!(production::copy_from_owned(&runtime,7,8192,&[19;8]), WRITE_VIEWS);
    let first = usize::from(READ_VIEWS) + usize::from(WRITE_VIEWS);
    assert_eq!(REQUESTS.with(Cell::get), first);
    for next in 2..130 {
        let before = capture_views(&runtime);
        runtime.process.mappings.generation.set(next);
        if let Some(before) = before { before.completed(&runtime,7,0x100000,8192); }
        assert_eq!(production::copy_into_owned(&runtime,7,4096,&mut output), READ_VIEWS);
        assert_eq!(production::copy_from_owned_cached(&runtime,7,8192,&[next as u8;8]), WRITE_VIEWS);
    }
    assert_eq!(REQUESTS.with(Cell::get),first);
    let before = capture_views(&runtime);
    runtime.process.mappings.generation.set(130);
    if let Some(before) = before { before.completed(&runtime,7,8192,4096); }
    assert!(!production::copy_from_owned_cached(&runtime,7,8192,&[88;8]));
    assert_eq!(REQUESTS.with(Cell::get),first);
    assert_eq!(production::copy_from_owned(&runtime,7,8192,&[88;8]), WRITE_VIEWS);
    assert_eq!(REQUESTS.with(Cell::get), first + usize::from(WRITE_VIEWS));
    // A full COW/fork/exec invalidation releases aliases and cannot be undone
    // by the older saved generation, even for a disjoint completion range.
    let before = capture_views(&runtime);
    production::invalidate(&runtime,7);
    if let Some(before) = before { before.completed(&runtime,7,0x100000,8192); }
    assert!(!production::copy_from_owned_cached(&runtime,7,8192,&[99;8]));
    assert_eq!(production::copy_into_owned(&runtime,7,4096,&mut output), READ_VIEWS);
    assert_eq!(REQUESTS.with(Cell::get), first * 2);
    production::invalidate(&runtime,7);
    INSTALL_READ_VIEWS.with(|mode|mode.set(false));
    INSTALL_VIEWS.with(|mode|mode.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn mmap_view_snapshot_cannot_rebase_exited_changed_owner_or_personality() {
    for case in 0..3 {
        let mut runtime = runtime(&[0u8; 32], OsPersonality::Linux);
        INSTALL_VIEWS.with(|mode| mode.set(true));
        INSTALL_READ_VIEWS.with(|mode| mode.set(true));
        let mut output = [core::mem::MaybeUninit::uninit(); 8];
        assert_eq!(production::copy_from_owned(&runtime, 7, 4096, &[19; 8]), WRITE_VIEWS);
        assert_eq!(production::copy_into_owned(&runtime, 7, 8192, &mut output), READ_VIEWS);
        let before = capture_views(&runtime);
        runtime.process.mappings.generation.set(2);
        match case {
            0 => runtime.process.exited = true,
            1 => runtime.process.vm_group = 8,
            _ => runtime.process.personality = OsPersonality::FreeBsd,
        }
        if let Some(before) = before { before.completed(&runtime, 7, 0x100000, 8192); }
        runtime.process.exited = false;
        runtime.process.vm_group = 7;
        runtime.process.personality = OsPersonality::Linux;
        assert!(!production::copy_from_owned_cached(&runtime, 7, 4096, &[99; 8]));
        // Reacquire the readable page. A stale rebase would skip this grant.
        assert_eq!(production::copy_into_owned(&runtime, 7, 8192, &mut output), READ_VIEWS);
        assert_eq!(REQUESTS.with(Cell::get), usize::from(WRITE_VIEWS) + 2 * usize::from(READ_VIEWS));
        production::invalidate(&runtime, 7);
        INSTALL_READ_VIEWS.with(|mode| mode.set(false));
        INSTALL_VIEWS.with(|mode| mode.set(false));
    }
}

#[test]
fn freebsd_translation_never_attempts_a_writable_linux_view() {
    let scratch = [17u8; 32];
    let runtime = runtime(&scratch, OsPersonality::FreeBsd);
    assert!(!production::copy_from_owned(&runtime, 7, 4096, &[1; 8]));
    assert!(!production::copy_from_owned_many(
        &runtime,
        7,
        &[(4096, &[1; 8])]
    ));
    assert!(!production::copy_from_scratch(
        &runtime,
        7,
        4096,
        runtime.posix_scratch,
        8
    ));
    REQUESTS.with(|count| assert_eq!(count.get(), 0));
}

#[test]
fn live_linux_can_attempt_the_optional_request_and_decline_without_storing() {
    let scratch = [17u8; 32];
    let runtime = runtime(&scratch, OsPersonality::Linux);
    assert!(!production::copy_from_owned(&runtime, 7, 4096, &[1; 8]));
    REQUESTS.with(|count| assert_eq!(count.get(), usize::from(WRITE_VIEWS)));
    assert!(!production::copy_from_owned_many(
        &runtime,
        7,
        &[(4096, &[1; 8])]
    ));
    REQUESTS.with(|count| assert_eq!(count.get(), 2 * usize::from(WRITE_VIEWS)));
    assert_eq!(scratch, [17; 32]);
}

#[test]
fn bounds_exited_and_unknown_tasks_are_rejected_before_any_native_request() {
    let scratch = [17u8; 32];
    let mut runtime = runtime(&scratch, OsPersonality::Linux);
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, 0, 8));
    assert!(!production::copy_from_scratch(
        &runtime,
        7,
        4096,
        runtime.posix_scratch + 25,
        8
    ));
    assert!(!production::copy_from_scratch(
        &runtime,
        7,
        4096,
        Word::MAX - 3,
        8
    ));
    assert!(!production::copy_from_owned(&runtime, 99, 4096, &[1; 8]));
    assert!(!production::copy_from_owned(&runtime, 7, 4096, &[1; page_window::MAX_CONTIGUOUS_WRITE_BYTES + 1]));
    runtime.process.exited = true;
    assert!(!production::copy_from_owned(&runtime, 7, 4096, &[1; 8]));
    REQUESTS.with(|count| assert_eq!(count.get(), 0));
}

#[test]
fn direct_read_source_bounds_and_disabled_buffers_reject_before_grant() {
    let control = [0u8; 32];
    let direct = vec![0x39u8; 128];
    let mut runtime = runtime(&control, OsPersonality::Linux);
    runtime.posix_direct_shm = direct.as_ptr() as Word;
    runtime.posix_direct_shm_size = direct.len();
    // A refused lease must leave the original checked-copy fallback possible.
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, runtime.posix_direct_shm + 120, 8));
    REQUESTS.with(|count| assert_eq!(count.replace(0), usize::from(WRITE_VIEWS)));
    for (source, bytes) in [(runtime.posix_direct_shm - 1, 1),
        (runtime.posix_direct_shm + 127, 2), (runtime.posix_direct_shm + 128, 1),
        (Word::MAX - 3, 8), (runtime.posix_direct_shm, 4097)] {
        assert!(!production::copy_from_scratch(&runtime, 7, 4096, source, bytes));
    }
    let source = runtime.posix_direct_shm;
    runtime.posix_direct_shm_size = 0;
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, source, 8));
    runtime.posix_direct_shm_size = direct.len();
    runtime.posix_direct_shm = 0;
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, source, 8));
    runtime.posix_direct_shm = Word::MAX - 4095;
    runtime.posix_direct_shm_size = Word::MAX;
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, Word::MAX - 3, 8));
    runtime.posix_direct_shm = source;
    runtime.posix_direct_shm_size = direct.len();
    runtime.process.personality = OsPersonality::FreeBsd;
    assert!(!production::copy_from_scratch(&runtime, 7, 4096, source, 8));
    REQUESTS.with(|count| assert_eq!(count.get(), 0));
    assert_eq!(direct, vec![0x39; 128]);
}

#[test]
#[cfg(target_os = "linux")]
fn cached_copyout_adapter_never_installs_and_rejects_unowned_scratch() {
    let control = [37u8; 32];
    let unowned = [99u8; 32];
    let runtime = runtime(&control, OsPersonality::Linux);
    assert!(!production::copy_from_owned_cached(&runtime, 7, 0x5013, &control));
    REQUESTS.with(|n| assert_eq!(n.get(), 0));
    if !WRITE_VIEWS { return; }
    INSTALL_VIEWS.with(|mode| mode.set(true));
    assert!(production::copy_from_owned(&runtime, 7, 0x5013, &control));
    assert!(!production::copy_from_owned_many_cached(&runtime, 7,
        &[(0x5013, &unowned), (0x6000, &unowned)]));
    for _ in 0..2048 {
        assert!(production::copy_from_owned_many_cached(&runtime, 7,
            &[(0x5013, &control), (0x5017, &control[..8])]));
    }
    assert!(!production::copy_from_scratch_cached(&runtime, 7, 0x5013, unowned.as_ptr() as Word, 32));
    for _ in 0..2048 {
        assert!(production::copy_from_scratch_cached(&runtime, 7, 0x5013, runtime.posix_scratch, 32));
    }
    REQUESTS.with(|n| assert_eq!(n.get(), 1));
    VIEWS.with(|views| {
        let views = views.borrow();
        assert_eq!(unsafe { core::slice::from_raw_parts((views[0].1 + 19) as *const u8, 32) }, &control);
    });
    production::invalidate(&runtime, 7);
    assert!(!production::copy_from_owned_cached(&runtime, 7, 0x5013, &control));
    REQUESTS.with(|n| assert_eq!(n.get(), 1));
    INSTALL_VIEWS.with(|mode| mode.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn large_direct_copyouts_prepare_five_native_pages_then_need_no_more_grants() {
    let control = [0u8; 32];
    let mut direct = vec![0u8; 16391];
    let mut runtime = runtime(&control, OsPersonality::Linux);
    runtime.posix_direct_shm = direct.as_ptr() as Word;
    runtime.posix_direct_shm_size = direct.len();
    if !WRITE_VIEWS { return; }
    INSTALL_VIEWS.with(|mode| mode.set(true));
    let mut expected = vec![0u8; 5 * 4096];
    for epoch in 0..20 {
        let len = [16384, 4097, 8192, 12289, 16383][epoch % 5];
        for (i, byte) in direct.iter_mut().enumerate() { *byte = (i * 37 + epoch * 11) as u8; }
        let before = direct.clone();
        assert!(production::copy_from_scratch(&runtime, 7, 0x5013, runtime.posix_direct_shm + 7, len));
        expected[19..19 + len].copy_from_slice(&direct[7..7 + len]);
        VIEWS.with(|views| {
            let views = views.borrow(); assert_eq!(views.len(), 5);
            for &(page, local) in views.iter() {
                let offset = page - 0x5000;
                assert_eq!(unsafe { core::slice::from_raw_parts(local as *const u8, 4096) }, &expected[offset..offset + 4096]);
            }
        });
        assert_eq!(direct, before);
        REQUESTS.with(|count| assert_eq!(count.get(), 5));
    }
    production::invalidate(&runtime, 7);
    VIEWS.with(|views| assert!(views.borrow().is_empty()));
    INSTALL_VIEWS.with(|mode| mode.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn repeated_direct_read_copyouts_use_two_cross_page_leases_without_more_requests() {
    let control = [0u8; 32];
    let mut direct = vec![0u8; 4103];
    let mut runtime = runtime(&control, OsPersonality::Linux);
    runtime.posix_direct_shm = direct.as_ptr() as Word;
    runtime.posix_direct_shm_size = direct.len();
    if !WRITE_VIEWS {
        assert!(!production::copy_from_scratch(&runtime, 7, 0x5013, runtime.posix_direct_shm + 7, 4096));
        REQUESTS.with(|count| assert_eq!(count.get(), 0));
        return;
    }
    INSTALL_VIEWS.with(|mode| mode.set(true));
    let mut expected = vec![0u8; 8192];
    for index in 0usize..100 {
        let len = if index == 0 { 4096 } else { [1, 8, 17, 127, 1024, 4095, 4096][index % 7] };
        for (i, byte) in direct.iter_mut().enumerate() { *byte = (i * 37 + index * 11) as u8; }
        let before = direct.clone();
        assert!(production::copy_from_scratch(&runtime, 7, 0x5013, runtime.posix_direct_shm + 7, len));
        expected[19..19 + len].copy_from_slice(&direct[7..7 + len]);
        VIEWS.with(|views| {
            let views = views.borrow();
            assert_eq!(views.len(), 2);
            for &(page, local) in views.iter() {
                let offset = page - 0x5000;
                let actual = unsafe { core::slice::from_raw_parts(local as *const u8, 4096) };
                assert_eq!(actual, &expected[offset..offset + 4096]);
            }
        });
        assert_eq!(direct, before);
        REQUESTS.with(|count| assert_eq!(count.get(), 2));
    }
    production::invalidate(&runtime, 7);
    VIEWS.with(|views| assert!(views.borrow().is_empty()));
    INSTALL_VIEWS.with(|mode| mode.set(false));
}

#[test]
#[cfg(target_os = "linux")]
fn native_vector_fatal_transport_and_malformed_replies_keep_every_uncertain_pin() {
    if !WRITE_VIEWS || option_env!("NANAMI_BATCH_PAGE_VIEWS") == Some("0") { return; }
    for reply in [Err(RequestError::Status(OS_RESPONSE_FATAL)), Err(RequestError::Transport),
        Err(RequestError::Protocol), Ok((99, 0))] {
        let scratch = vec![0x57; 4096];
        let runtime = runtime(&scratch, OsPersonality::Linux);
        INSTALL_VIEWS.with(|mode| mode.set(true));
        // The fake server installs both pages, then loses/corrupts its reply.
        // In particular actual FATAL=5 must never become NotInstalled.
        VECTOR_REPLY.with(|value| value.set(Some(reply)));
        assert!(!production::copy_from_scratch(&runtime, 7, 0x5013, runtime.posix_scratch, 4096));
        VIEWS.with(|views| {
            assert_eq!(views.borrow().len(), 2);
            for &(_, local) in views.borrow().iter() {
                assert!(unsafe { core::slice::from_raw_parts(local as *const u8, 4096) }.iter().all(|&byte| byte==0));
            }
        });
        assert!(!production::copy_from_scratch_cached(&runtime, 7, 0x5013, runtime.posix_scratch, 4096));
        REQUESTS.with(|count| assert_eq!(count.get(), 2));
        production::invalidate(&runtime, 7);
        VIEWS.with(|views| assert!(views.borrow().is_empty()));
        INSTALL_VIEWS.with(|mode| mode.set(false));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn native_release_vectors_keep_unknown_acks_unready_and_retry_already_released_pages() {
    if !WRITE_VIEWS || option_env!("NANAMI_BATCH_PAGE_RELEASE") == Some("0") { return; }
    for reply in [Err(RequestError::Transport), Err(RequestError::Protocol),
        Err(RequestError::Status(OS_RESPONSE_FATAL)), Ok(1 << 8)] {
        let scratch = vec![0x57; 4096];
        let runtime = runtime(&scratch, OsPersonality::Linux);
        INSTALL_VIEWS.with(|mode| mode.set(true));
        assert!(production::copy_from_scratch(&runtime, 7, 0x5013, runtime.posix_scratch, 4096));
        RELEASE_REPLY.with(|value| value.set(Some(reply)));
        production::invalidate(&runtime, 7);
        VIEWS.with(|views| assert!(views.borrow().is_empty()));
        assert!(runtime.write_window.has_owner(7));
        assert!(!production::copy_from_scratch_cached(&runtime, 7, 0x5013, runtime.posix_scratch, 4096));
        RELEASE_REPLY.with(|value| value.set(None));
        production::invalidate(&runtime, 7);
        assert!(!runtime.write_window.has_owner(7));
        RELEASE_BATCHES.with(|count| assert_eq!(count.get(), 2));
        INSTALL_VIEWS.with(|mode| mode.set(false));
    }
}

#[test]
#[cfg(target_os = "linux")]
fn full_io_quantum_copyouts_use_seventeen_native_aliases_and_cached_only_reuse() {
    let control = [0u8; 32];
    let mut direct = vec![0u8; 64 * 1024 + 7];
    let mut runtime = runtime(&control, OsPersonality::Linux);
    runtime.posix_direct_shm = direct.as_ptr() as Word;
    runtime.posix_direct_shm_size = direct.len();
    if !WRITE_VIEWS { return; }
    INSTALL_VIEWS.with(|mode| mode.set(true));
    let mut expected = vec![0u8; 17 * 4096];
    let batched = option_env!("NANAMI_BATCH_PAGE_VIEWS") != Some("0");
    assert_eq!(production::copy_from_scratch(&runtime, 7, 0x5013, runtime.posix_direct_shm + 7, 65536), batched);
    REQUESTS.with(|count| assert_eq!(count.get(), if batched { 17 } else { 0 }));
    BATCH_REQUESTS.with(|count| assert_eq!(count.get(), usize::from(batched)));
    for epoch in 0..32 {
        let len = [65536, 32769, 16385, 65535][epoch % 4];
        for (i, byte) in direct.iter_mut().enumerate() { *byte = (i * 37 + epoch * 11) as u8; }
        let before = direct.clone();
        let copied = if epoch == 0 {
            production::copy_from_scratch(&runtime, 7, 0x5013, runtime.posix_direct_shm + 7, len)
        } else {
            production::copy_from_scratch_cached(&runtime, 7, 0x5013, runtime.posix_direct_shm + 7, len)
        };
        assert!(copied);
        expected[19..19 + len].copy_from_slice(&direct[7..7 + len]);
        VIEWS.with(|views| {
            let views = views.borrow();
            assert_eq!(views.len(), 17);
            for &(page, local) in views.iter() {
                let offset = page - 0x5000;
                assert_eq!(unsafe { core::slice::from_raw_parts(local as *const u8, 4096) }, &expected[offset..offset + 4096]);
            }
        });
        assert_eq!(direct, before);
        REQUESTS.with(|count| assert_eq!(count.get(), 17));
        BATCH_REQUESTS.with(|count| assert_eq!(count.get(), usize::from(batched)));
    }
    production::invalidate(&runtime, 7);
    VIEWS.with(|views| assert!(views.borrow().is_empty()));
    INSTALL_VIEWS.with(|mode| mode.set(false));
}
