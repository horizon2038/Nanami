//! Production VFS page leases; only Alpha and disk I/O are mocked.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
use std::{cell::RefCell, collections::BTreeMap, ptr};
type Word = usize;
const EXT2_S_IFMT: u16 = 0xf000;
const EXT2_S_IFREG: u16 = 0x8000;
const OS_RESPONSE_OK: Word = 0;
const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 3;
const OS_RESPONSE_ILLEGAL_OPERATION: Word = 4;
const OS_RESPONSE_FATAL: Word = 5;
#[path = "../../nanami/servers/uapi/src/vfs.rs"]
mod vfs;
#[derive(Clone, Copy, Debug, PartialEq)]
enum RequestError {
    InvalidArgument,
    Unsupported,
    Protocol,
    Status(Word),
}
fn map_request_error_to_status(error: RequestError) -> Word {
    match error {
        RequestError::InvalidArgument => OS_RESPONSE_INVALID_ARGUMENT,
        RequestError::Unsupported => OS_RESPONSE_ILLEGAL_OPERATION,
        RequestError::Protocol => OS_RESPONSE_FATAL,
        RequestError::Status(status) => status,
    }
}
#[derive(Clone, Copy)]
struct ServiceRequest {
    identifier: Word,
    code: Word,
    arg0: Word,
    arg1: Word,
    arg2: Word,
    arg3: Word,
}
#[derive(Clone, Copy)]
struct FileHandle {
    active: bool,
    owner_pid: Word,
    inode: u32,
    mode: u16,
}
#[derive(Clone, Copy)]
struct Ext2Inode {
    links_count: u16,
    size: u32,
}
struct ClientSession {
    active: bool,
    pid: Word,
    shm_local: Word,
    shm_size: Word,
}
#[path = "../../nanami/servers/core-services/ext2-server/src/file_versions.rs"]
mod file_versions;
struct Ext2Runtime {
    file_versions: file_versions::Versions,
    handles: Vec<FileHandle>,
    mapped_pages: mapped_pages::Pages,
    frozen_by: Option<Word>,
    data: Vec<u8>,
    fail_read: bool,
    fail_write: bool,
    links: u16,
}
#[path = "../../nanami/servers/core-services/ext2-server/src/mapped_pages.rs"]
mod mapped_pages;
#[repr(align(4096))]
struct Page([u8; 4096]);
#[derive(Default)]
struct Alpha {
    pages: BTreeMap<Word, Box<Page>>,
    shares: Vec<(Word, Word)>,
    fail_share: bool,
    fail_release: bool,
}
thread_local! { static ALPHA: RefCell<Alpha> = RefCell::new(Alpha::default()); }
fn request_memory_create(bytes: Word) -> Result<Word, RequestError> {
    assert_eq!(bytes, 4096);
    let mut page = Box::new(Page([0; 4096]));
    let address = page.0.as_mut_ptr() as Word;
    ALPHA.with(|alpha| alpha.borrow_mut().pages.insert(address, page));
    Ok(address)
}
fn request_mapping_share(peer: Word, address: Word, bytes: Word) -> Result<Word, RequestError> {
    assert_eq!(bytes, 4096);
    ALPHA.with(|alpha| {
        let mut alpha = alpha.borrow_mut();
        if alpha.fail_share {
            return Err(RequestError::Protocol);
        }
        alpha.shares.push((peer, address));
        // Tests dereference the very same RAM; no private data snapshots.
        Ok(address)
    })
}
fn request_mapping_release(address: Word, bytes: Word) -> Result<(), RequestError> {
    assert_eq!(bytes, 4096);
    ALPHA.with(|alpha| {
        let mut alpha = alpha.borrow_mut();
        if alpha.fail_release {
            return Err(RequestError::Protocol);
        }
        assert!(alpha.pages.remove(&address).is_some());
        Ok(())
    })
}
fn read_inode(runtime: &mut Ext2Runtime, inode: u32) -> Result<Ext2Inode, RequestError> {
    assert_eq!(inode, 7);
    Ok(Ext2Inode {
        links_count: runtime.links,
        size: runtime.data.len() as u32,
    })
}
fn read_file(
    runtime: &mut Ext2Runtime,
    session: ClientSession,
    _: Ext2Inode,
    offset: usize,
    bytes: usize,
    output: usize,
) -> Result<usize, Word> {
    if runtime.fail_read {
        return Err(OS_RESPONSE_FATAL);
    }
    let count = bytes.min(runtime.data.len() - offset);
    unsafe {
        ptr::copy_nonoverlapping(
            runtime.data[offset..].as_ptr(),
            (session.shm_local + output) as *mut u8,
            count,
        );
    }
    Ok(count)
}
fn runtime() -> Ext2Runtime {
    ALPHA.with(|alpha| *alpha.borrow_mut() = Alpha::default());
    Ext2Runtime {
        // Each native owner has two independent handles on the same inode.
        handles: (0..4116 * 2).map(|slot| FileHandle {
            active: true,
            owner_pid: slot / 2,
            inode: 7,
            mode: EXT2_S_IFREG,
        }).collect(),
        mapped_pages: mapped_pages::Pages::new(),
        file_versions: file_versions::Versions::new(),
        frozen_by: None,
        data: vec![0x35; 5000],
        fail_read: false,
        fail_write: false,
        links: 1,
    }
}

#[test]
fn indexed_write_updates_preserve_every_alias_byte_and_large_range_fallback() {
    let mut r = runtime();
    r.data.resize(1024 * 4096, 0x35);
    let mut addresses = Vec::new();
    // Reverse the slots so indexed writes must preserve the old copy order.
    for page in (0..1024).rev() {
        let (status, address, _) = mapped_pages::handle(request(0, 20, page * 4096, false), &mut r);
        assert_eq!(status, OS_RESPONSE_OK);
        addresses.push(address);
    }
    addresses.reverse();
    let mut expected = r.data.clone();
    let mut checks = Vec::new();
    for (offset, bytes) in [(17, 1), (4090, 16), (1024 * 4096 - 19, 19), (0, 0), (47 * 4096 + 13, 16 * 4096), (0, 33 * 4096)] {
        let input: Vec<u8> = (0..bytes).map(|i| (i * 53 + 17) as u8).collect();
        r.mapped_pages.take_update_page_checks();
        r.mapped_pages.take_page_key_checks();
        unsafe { r.mapped_pages.update(7, offset, input.as_ptr() as Word, bytes); }
        checks.push(r.mapped_pages.take_update_page_checks() + r.mapped_pages.take_page_key_checks());
        expected[offset..offset + bytes].copy_from_slice(&input);
        for (page, &address) in addresses.iter().enumerate() {
            let actual = unsafe { std::slice::from_raw_parts(address as *const u8, 4096) };
            assert_eq!(actual, &expected[page * 4096..(page + 1) * 4096]);
        }
    }
    println!("MAPPED-PAGE-UPDATE-INDEX pages=1024 inspected-page-keys={checks:?}");
    assert_eq!(checks, [1, 2, 4, 0, 17, 1024]);
}

#[test]
fn lease_lookup_at_capacity_and_permuted_removal_preserve_counts() {
    let mut r = runtime();
    assert_eq!(r.mapped_pages.lease_record_bytes(), 32);
    for peer in 20..4116 {
        assert_eq!(mapped_pages::handle(request(0, peer, 0, false), &mut r).0, OS_RESPONSE_OK);
    }
    r.mapped_pages.take_lease_key_checks();
    for peer in (20..4116).rev() {
        assert_eq!(mapped_pages::handle(request(0, peer, 0, true), &mut r).0, OS_RESPONSE_OK);
    }
    let checks = r.mapped_pages.take_lease_key_checks();
    println!("MAPPED-LEASE-BUCKETS leases=4096 reverse-unmap-key-checks={checks}");
    assert_eq!(checks, 4096);
    assert!(!r.mapped_pages.pins(7));
    for peer in 20..4116 {
        assert_eq!(mapped_pages::handle(request(0, peer, 0, false), &mut r).0, OS_RESPONSE_OK);
    }
    for step in 0..4096 {
        let peer = 20 + step * 1597 % 4096;
        assert_eq!(mapped_pages::handle(request(0, peer, 0, true), &mut r).0, OS_RESPONSE_OK);
        if step % 512 == 0 {
            r.mapped_pages.assert_consistent();
        }
    }
    r.mapped_pages.assert_consistent();
    assert!(!r.mapped_pages.pins(7));
}

#[test]
fn page_lookup_and_swapped_slot_reuse_preserve_alias_identity() {
    let mut r = runtime();
    r.data.resize(1024 * 4096, 0x35);
    r.mapped_pages.take_page_key_checks();
    let mut addresses = Vec::new();
    for page in 0..1024 {
        let (status, address, _) = mapped_pages::handle(request(0, 20, page * 4096, false), &mut r);
        assert_eq!(status, OS_RESPONSE_OK);
        addresses.push(address);
    }
    let cold = r.mapped_pages.take_page_key_checks();
    for (page, &address) in addresses.iter().enumerate() {
        assert_eq!(mapped_pages::handle(request(1, 21, page * 4096, false), &mut r), (OS_RESPONSE_OK, address, 0));
    }
    let warm = r.mapped_pages.take_page_key_checks();
    println!("MAPPED-PAGE-BUCKETS pages=1024 cold-key-checks={cold} warm-key-checks={warm}");
    assert_eq!((cold, warm), (1536, 2560));
    assert_eq!(r.mapped_pages.page_record_bytes(), 24);
    r.mapped_pages.assert_consistent();
    for step in 0..1024 {
        let page = step * 405 % 1024;
        assert_eq!(mapped_pages::handle(request(0, 20, page * 4096, true), &mut r).0, OS_RESPONSE_OK);
        assert_eq!(mapped_pages::handle(request(1, 21, page * 4096, true), &mut r).0, OS_RESPONSE_OK);
        if step % 128 == 0 {
            r.mapped_pages.assert_consistent();
        }
    }
    r.mapped_pages.assert_consistent();
    assert!(!r.mapped_pages.pins(7));
    for page in (0..32).rev() {
        assert_eq!(mapped_pages::handle(request(0, 22, page * 4096, false), &mut r).0, OS_RESPONSE_OK);
    }
    r.mapped_pages.assert_consistent();
    ALPHA.with(|alpha| {
        let mut alpha = alpha.borrow_mut();
        alpha.fail_share = true;
        alpha.fail_release = true;
    });
    assert_ne!(mapped_pages::handle(request(0, 22, 64 * 4096, false), &mut r).0, OS_RESPONSE_OK);
    ALPHA.with(|alpha| {
        let mut alpha = alpha.borrow_mut();
        alpha.fail_share = false;
        alpha.fail_release = false;
    });
    let next = mapped_pages::handle(request(0, 22, 65 * 4096, false), &mut r);
    assert_eq!(next.0, OS_RESPONSE_OK);
    ALPHA.with(|alpha| alpha.borrow_mut().fail_share = true);
    // Clean up the earlier orphan in the middle, shifting a live page's slot.
    assert_ne!(mapped_pages::handle(request(0, 22, 64 * 4096, false), &mut r).0, OS_RESPONSE_OK);
    ALPHA.with(|alpha| alpha.borrow_mut().fail_share = false);
    assert_eq!(mapped_pages::handle(request(1, 23, 65 * 4096, false), &mut r), next);
    r.mapped_pages.assert_consistent();
}

#[test]
fn more_than_1024_resident_pages_can_have_more_than_4096_live_leases() {
    let mut r = runtime();
    let count = 1025;
    r.data.resize(count * 4096, 0x35);
    for page in 0..count {
        let mut first = None;
        for peer in 20..24 {
            let (status, address, _) = mapped_pages::handle(request(0, peer, page * 4096, false), &mut r);
            assert_eq!(status, OS_RESPONSE_OK);
            assert_eq!(*first.get_or_insert(address), address);
        }
    }
    ALPHA.with(|alpha| assert_eq!(alpha.borrow().pages.len(), count));
    r.mapped_pages.assert_consistent();
    for page in 0..count {
        for peer in 20..24 {
            assert_eq!(mapped_pages::handle(request(0, peer, page * 4096, true), &mut r).0, OS_RESPONSE_OK);
        }
    }
    assert!(!r.mapped_pages.pins(7));
    ALPHA.with(|alpha| assert!(alpha.borrow().pages.is_empty()));
    r.mapped_pages.assert_consistent();
}

#[test]
fn last_page_release_does_not_scan_unrelated_leases() {
    let mut runtime = runtime();
    runtime.data.resize(4 * 4096, 0x35);
    for _ in 0..4093 {
        assert_eq!(mapped_pages::handle(request(0, 20, 0, false), &mut runtime).0, OS_RESPONSE_OK);
    }
    for page in 1..4 {
        assert_eq!(mapped_pages::handle(request(0, 20 + page, page * 4096, false), &mut runtime).0, OS_RESPONSE_OK);
    }
    assert_eq!(mapped_pages::handle(request(0, 30, 0, false), &mut runtime).0, OS_RESPONSE_OK);
    assert_eq!(mapped_pages::handle(request(0, 30, 0, true), &mut runtime).0, OS_RESPONSE_OK);
    assert_eq!(runtime.mapped_pages.page_record_bytes(), 24);
    runtime.mapped_pages.assert_consistent();
    runtime.mapped_pages.take_last_lease_checks();
    assert_eq!(mapped_pages::handle(request(0, 23, 3 * 4096, true), &mut runtime).0, OS_RESPONSE_OK);
    let checks = runtime.mapped_pages.take_last_lease_checks();
    println!("MAPPED-PAGE-LEASE-COUNT leases=4096 unrelated-last-lease-checks={checks}");
    assert_eq!(checks, 0);
    runtime.mapped_pages.assert_consistent();
    assert_eq!(ALPHA.with(|alpha| alpha.borrow().pages.len()), 3);
    for page in 1..3 {
        assert_eq!(mapped_pages::handle(request(0, 20 + page, page * 4096, true), &mut runtime).0, OS_RESPONSE_OK);
    }
    for _ in 0..4093 {
        assert_eq!(mapped_pages::handle(request(0, 20, 0, true), &mut runtime).0, OS_RESPONSE_OK);
    }
    assert!(!runtime.mapped_pages.pins(7));
    ALPHA.with(|alpha| assert!(alpha.borrow().pages.is_empty()));
    runtime.mapped_pages.assert_consistent();
}
fn request(fd: Word, owner: Word, offset: Word, unmap: bool) -> ServiceRequest {
    ServiceRequest {
        identifier: owner,
        code: if unmap {
            vfs::VFS_REQUEST_UNMAP_READ_PAGE
        } else {
            vfs::VFS_REQUEST_MAP_READ_PAGE
        },
        arg0: owner * 2 + fd,
        arg1: offset,
        arg2: 0,
        arg3: 0,
    }
}

#[test]
fn aliases_share_one_inode_page_and_native_writes_are_immediately_visible() {
    let mut runtime = runtime();
    let (_, first, _) = mapped_pages::handle(request(0, 20, 0, false), &mut runtime);
    let (_, other, _) = mapped_pages::handle(request(1, 21, 0, false), &mut runtime);
    assert_eq!(first, other);
    let changed = b"visible";
    unsafe {
        runtime
            .mapped_pages
            .update(7, 11, changed.as_ptr() as Word, changed.len());
        assert_eq!(
            std::slice::from_raw_parts((other + 11) as *const u8, changed.len()),
            changed
        );
    }
    assert!(runtime.mapped_pages.pins(7));
    assert_eq!(
        mapped_pages::handle(request(0, 20, 0, true), &mut runtime).0,
        OS_RESPONSE_OK
    );
    assert!(runtime.mapped_pages.pins(7));
    assert_eq!(
        mapped_pages::handle(request(1, 21, 0, true), &mut runtime).0,
        OS_RESPONSE_OK
    );
    assert!(!runtime.mapped_pages.pins(7));
    ALPHA.with(|alpha| assert!(alpha.borrow().pages.is_empty()));
}

#[test]
fn partial_eof_is_zero_and_cross_page_updates_only_touch_intersections() {
    let mut runtime = runtime();
    let (_, first, _) = mapped_pages::handle(request(0, 20, 0, false), &mut runtime);
    let (_, last, _) = mapped_pages::handle(request(0, 20, 4096, false), &mut runtime);
    unsafe {
        assert!(
            std::slice::from_raw_parts((last + 904) as *const u8, 4096 - 904)
                .iter()
                .all(|b| *b == 0)
        );
    }
    let changed = [0x71u8; 16];
    unsafe {
        runtime
            .mapped_pages
            .update(7, 4090, changed.as_ptr() as Word, changed.len());
        assert_eq!(
            std::slice::from_raw_parts((first + 4090) as *const u8, 6),
            &[0x71; 6]
        );
        assert_eq!(
            std::slice::from_raw_parts(last as *const u8, 10),
            &[0x71; 10]
        );
        assert_eq!(*(last as *const u8).add(10), 0x35);
    }
}

#[test]
fn leases_validate_owner_handle_and_offset_before_allocation_or_release() {
    let mut runtime = runtime();
    for bad in [
        request(2, 20, 0, false),
        request(0, 0, 0, false),
        request(0, 20, 1, false),
        request(0, 20, 8192, false),
    ] {
        assert_ne!(mapped_pages::handle(bad, &mut runtime).0, OS_RESPONSE_OK);
    }
    let mut bad = request(0, 20, 0, false);
    bad.arg2 = 99;
    assert_ne!(mapped_pages::handle(bad, &mut runtime).0, OS_RESPONSE_OK);
    ALPHA.with_borrow(|alpha| assert!(alpha.shares.is_empty()));
    bad.arg2 = 0;
    bad.identifier = 99;
    assert_eq!(
        mapped_pages::handle(bad, &mut runtime).0,
        OS_RESPONSE_INVALID_DESCRIPTOR
    );
    assert!(!runtime.mapped_pages.pins(7));
    assert_eq!(
        mapped_pages::handle(request(0, 20, 0, false), &mut runtime).0,
        OS_RESPONSE_OK
    );
    ALPHA.with_borrow(|alpha| {
        assert_eq!(alpha.shares.len(), 1);
        assert_eq!(alpha.shares[0].0, 20);
    });
    for bad in [
        ServiceRequest { arg2: 20, ..request(0, 20, 0, true) },
        request(1, 20, 0, true),
        request(0, 21, 0, true),
        request(0, 20, 4096, true),
    ] {
        assert_ne!(mapped_pages::handle(bad, &mut runtime).0, OS_RESPONSE_OK);
    }
    assert!(runtime.mapped_pages.pins(7));
}

#[test]
fn failures_do_not_publish_leases_or_discard_live_storage_and_release_is_retryable() {
    let mut runtime = runtime();
    runtime.fail_read = true;
    assert_ne!(
        mapped_pages::handle(request(0, 20, 0, false), &mut runtime).0,
        OS_RESPONSE_OK
    );
    assert!(!runtime.mapped_pages.pins(7));
    runtime.fail_read = false;
    ALPHA.with(|alpha| alpha.borrow_mut().fail_share = true);
    assert_ne!(
        mapped_pages::handle(request(0, 20, 0, false), &mut runtime).0,
        OS_RESPONSE_OK
    );
    assert!(!runtime.mapped_pages.pins(7));
    ALPHA.with(|alpha| {
        let mut alpha = alpha.borrow_mut();
        assert!(alpha.pages.is_empty());
        alpha.fail_share = false;
    });
    assert_eq!(
        mapped_pages::handle(request(0, 20, 0, false), &mut runtime).0,
        OS_RESPONSE_OK
    );
    ALPHA.with(|alpha| alpha.borrow_mut().fail_share = true);
    assert_ne!(mapped_pages::handle(request(1, 21, 0, false), &mut runtime).0, OS_RESPONSE_OK);
    runtime.mapped_pages.assert_consistent();
    assert_eq!(ALPHA.with(|alpha| alpha.borrow().pages.len()), 1);
    ALPHA.with(|alpha| {
        let mut alpha = alpha.borrow_mut();
        alpha.fail_share = false;
        alpha.fail_release = true;
    });
    assert_ne!(
        mapped_pages::handle(request(0, 20, 0, true), &mut runtime).0,
        OS_RESPONSE_OK
    );
    assert!(runtime.mapped_pages.pins(7));
    runtime.mapped_pages.assert_consistent();
    ALPHA.with(|alpha| alpha.borrow_mut().fail_release = false);
    assert_eq!(
        mapped_pages::handle(request(0, 20, 0, true), &mut runtime).0,
        OS_RESPONSE_OK
    );
    ALPHA.with(|alpha| assert!(alpha.borrow().pages.is_empty()));
    runtime.mapped_pages.assert_consistent();
    ALPHA.with(|alpha| {
        let mut alpha = alpha.borrow_mut();
        alpha.fail_share = true;
        alpha.fail_release = true;
    });
    assert_ne!(mapped_pages::handle(request(0, 20, 0, false), &mut runtime).0, OS_RESPONSE_OK);
    assert!(runtime.mapped_pages.pins(7));
    runtime.mapped_pages.assert_consistent();
    ALPHA.with(|alpha| {
        let mut alpha = alpha.borrow_mut();
        alpha.fail_share = false;
        alpha.fail_release = false;
    });
    assert_eq!(mapped_pages::handle(request(0, 20, 0, false), &mut runtime).0, OS_RESPONSE_OK);
    runtime.mapped_pages.assert_consistent();
    assert_eq!(ALPHA.with(|alpha| alpha.borrow().pages.len()), 1);
    assert_eq!(mapped_pages::handle(request(0, 20, 0, true), &mut runtime).0, OS_RESPONSE_OK);
    assert!(!runtime.mapped_pages.pins(7));
    runtime.mapped_pages.assert_consistent();
    ALPHA.with(|alpha| assert!(alpha.borrow().pages.is_empty()));
}

mod writeback {
    use super::*;
    pub(super) fn check_writable(r: &Ext2Runtime) -> Result<(), RequestError> {
        if r.frozen_by.is_some() { Err(RequestError::Unsupported) } else { Ok(()) }
    }
}

fn write_file(r: &mut Ext2Runtime, session: ClientSession, _: &mut Ext2Inode, id: u32,
    offset: usize, bytes: usize, input: usize) -> Result<usize, Word>
{
    if r.fail_write { return Err(OS_RESPONSE_FATAL); }
    assert_eq!(id, 7);
    unsafe {
        let source = session.shm_local + input;
        r.data[offset..offset + bytes].copy_from_slice(std::slice::from_raw_parts(source as *const u8, bytes));
        r.mapped_pages.update(id, offset, source, bytes);
    }
    Ok(bytes)
}

#[test]
fn scratch_uses_live_inode_and_overlay_persists_until_the_last_reader() {
    let mut r = runtime();
    let mut req = request(0, 20, 4096, false);
    req.code = vfs::VFS_REQUEST_MAP_SCRATCH_PAGE;
    assert_ne!(mapped_pages::handle(req, &mut r).0, OS_RESPONSE_OK);
    r.links = 0;
    r.frozen_by = Some(10);
    assert_ne!(mapped_pages::handle(req, &mut r).0, OS_RESPONSE_OK);
    r.frozen_by = None;
    ALPHA.with_borrow_mut(|a| a.fail_share = true);
    assert_ne!(mapped_pages::handle(req, &mut r).0, OS_RESPONSE_OK);
    assert!(!r.mapped_pages.has_writers());
    ALPHA.with_borrow_mut(|a| a.fail_share = false);
    let (status, address, _) = mapped_pages::handle(req, &mut r);
    assert_eq!(status, OS_RESPONSE_OK);
    let peer = request(1, 21, 4096, false);
    assert_eq!(mapped_pages::handle(peer, &mut r).1, address);
    assert!(r.mapped_pages.has_writers());
    let mut data = [0u8; 6];
    unsafe {
        *(address as *mut u8) = 99;
        *((address + 903) as *mut u8) = 77;
        *((address + 904) as *mut u8) = 55;
        r.mapped_pages.overlay(7, 4094, data.as_mut_ptr() as Word, 5);
    }
    assert_eq!(data, [0, 0, 99, 0x35, 0x35, 0]);
    mapped_pages::submit(&mut r, Some(8), 0, usize::MAX).unwrap();
    mapped_pages::submit(&mut r, Some(7), 0, 4096).unwrap();
    assert_eq!(r.data[4096], 0x35);
    mapped_pages::submit(&mut r, Some(7), 4096, 4097).unwrap();
    assert_eq!(r.data[4096], 99);
    assert_eq!(r.data[4999], 77);
    assert_eq!(r.data.len(), 5000);
    assert_eq!(mapped_pages::handle(request(0, 20, 4096, true), &mut r).0, OS_RESPONSE_OK);
    unsafe { *(address as *mut u8) = 88; }
    r.fail_write = true;
    let release = request(1, 21, 4096, true);
    assert_eq!(mapped_pages::handle(release, &mut r).0, OS_RESPONSE_FATAL);
    r.mapped_pages.assert_consistent();
    assert!(r.mapped_pages.pins(7));
    assert!(r.mapped_pages.has_writers());
    r.fail_write = false;
    assert_eq!(mapped_pages::handle(release, &mut r).0, OS_RESPONSE_OK);
    assert_eq!(r.data[4096], 88);
    assert!(!r.mapped_pages.has_writers());
    assert!(!r.mapped_pages.pins(7));
}

#[test]
fn named_writer_validates_current_size_and_keeps_the_inode_across_unlink() {
    let mut r = runtime();
    assert_ne!(r.links, 0);
    let mut req = request(0, 20, 4096, false);
    req.code = vfs::VFS_REQUEST_MAP_WRITE_PAGE;
    req.arg3 = 5001;
    assert_ne!(mapped_pages::handle(req, &mut r).0, OS_RESPONSE_OK);
    req.arg3 = 5000;
    r.frozen_by = Some(10);
    assert_ne!(mapped_pages::handle(req, &mut r).0, OS_RESPONSE_OK);
    r.frozen_by = None;
    assert!(!r.mapped_pages.pins(7));
    let (status, address, _) = mapped_pages::handle(req, &mut r);
    assert_eq!(status, OS_RESPONSE_OK);
    assert!(r.mapped_pages.has_writers());
    unsafe {
        *((address + 903) as *mut u8) = 88;
        *((address + 904) as *mut u8) = 77;
    }
    mapped_pages::submit(&mut r, Some(7), 0, usize::MAX).unwrap();
    assert_eq!(r.data.len(), 5000);
    assert_eq!(r.data[4999], 88);
    r.links = 0;
    unsafe { *(address as *mut u8) = 17; }
    let release = request(0, 20, 4096, true);
    r.fail_write = true;
    assert_ne!(mapped_pages::handle(release, &mut r).0, OS_RESPONSE_OK);
    assert!(r.mapped_pages.pins(7));
    r.fail_write = false;
    assert_eq!(mapped_pages::handle(release, &mut r).0, OS_RESPONSE_OK);
    assert_eq!(r.data[4096], 17);
    assert!(!r.mapped_pages.pins(7));
    r.mapped_pages.assert_consistent();
}

#[test]
fn writable_lease_retires_only_the_mapped_inode_version_even_after_final_unmap() {
    let mut r = runtime();
    let revision = std::sync::atomic::AtomicUsize::new(0);
    unsafe { r.file_versions.replace_reader(0, 10, revision.as_ptr() as usize); }
    assert_ne!(r.file_versions.offer_read(10, 7), 0);
    let prior = r.file_versions.get(7);
    let other = r.file_versions.get(8);
    let mut req = request(0, 20, 0, false);
    req.code = vfs::VFS_REQUEST_MAP_WRITE_PAGE;
    req.arg3 = r.data.len();
    ALPHA.with(|alpha| alpha.borrow_mut().fail_share = true);
    assert_ne!(mapped_pages::handle(req, &mut r).0, OS_RESPONSE_OK);
    assert_eq!(r.file_versions.get(7), prior);
    assert_eq!(revision.load(std::sync::atomic::Ordering::Acquire), 0);
    assert_ne!(r.file_versions.offer_read(10, 7), 0);
    ALPHA.with(|alpha| alpha.borrow_mut().fail_share = false);
    let (status, address, _) = mapped_pages::handle(req, &mut r);
    assert_eq!(status, OS_RESPONSE_OK);
    assert!(r.mapped_pages.pins(7));
    assert_eq!(revision.load(std::sync::atomic::Ordering::Acquire), 0);
    assert!(!r.mapped_pages.pins(8));
    unsafe { *(address as *mut u8) = 42; }
    let mut byte = 0u8;
    unsafe {
        assert!(r.mapped_pages.overlay(7, 0, &mut byte as *mut u8 as Word, 1));
        assert!(!r.mapped_pages.overlay(8, 0, &mut byte as *mut u8 as Word, 1));
        assert!(!r.mapped_pages.overlay(7, 4096, &mut byte as *mut u8 as Word, 1));
    }
    assert_eq!(byte, 42);
    assert_eq!(mapped_pages::handle(request(0, 20, 0, true), &mut r).0, OS_RESPONSE_OK);
    assert!(!r.mapped_pages.pins(7));
    assert_ne!(r.file_versions.get(7), prior);
    assert_eq!(r.file_versions.get(8), other);
    assert_eq!(r.data[0], 42);
}

#[test]
fn only_the_last_partial_page_blocks_growth_until_its_last_alias_is_gone() {
    let mut r = runtime();
    let first = request(0, 20, 0, false);
    let end = request(0, 20, 4096, false);
    let alias = request(1, 21, 4096, false);
    assert_eq!(mapped_pages::handle(first, &mut r).0, OS_RESPONSE_OK);
    assert!(r.mapped_pages.pins(7));
    assert!(!r.mapped_pages.pins_tail(7, 5000));
    assert_eq!(mapped_pages::handle(end, &mut r).0, OS_RESPONSE_OK);
    assert_eq!(mapped_pages::handle(alias, &mut r).0, OS_RESPONSE_OK);
    assert!(r.mapped_pages.pins_tail(7, 5000));
    assert!(!r.mapped_pages.pins_tail(8, 5000));
    assert!(!r.mapped_pages.pins_tail(7, 8192));
    assert_eq!(mapped_pages::handle(request(0, 20, 4096, true), &mut r).0, OS_RESPONSE_OK);
    assert!(r.mapped_pages.pins_tail(7, 5000));
    assert_eq!(mapped_pages::handle(request(1, 21, 4096, true), &mut r).0, OS_RESPONSE_OK);
    assert!(!r.mapped_pages.pins_tail(7, 5000));
    assert_eq!(mapped_pages::handle(request(0, 20, 0, true), &mut r).0, OS_RESPONSE_OK);
    r.mapped_pages.assert_consistent();
}

#[test]
fn deferred_writer_accepts_growth_only_for_offsets_inside_the_original_file() {
    let mut r = runtime();
    r.data.resize(8192, 0);
    let mut req = request(0, 20, 0, false);
    req.code = vfs::VFS_REQUEST_MAP_WRITE_PAGE;
    req.arg3 = r.data.len();
    let (status, first, _) = mapped_pages::handle(req, &mut r);
    assert_eq!(status, OS_RESPONSE_OK);
    unsafe { *(first as *mut u8) = 41; }
    r.data.resize(16384, 0);
    req.arg1 = 8192;
    assert_ne!(mapped_pages::handle(req, &mut r).0, OS_RESPONSE_OK);
    req.arg1 = 4096;
    let (status, second, _) = mapped_pages::handle(req, &mut r);
    assert_eq!(status, OS_RESPONSE_OK);
    unsafe { *(second as *mut u8) = 42; }
    for offset in [0, 4096] {
        assert_eq!(mapped_pages::handle(request(0, 20, offset, true), &mut r).0, OS_RESPONSE_OK);
    }
    assert_eq!((r.data[0], r.data[4096], r.data[8192]), (41, 42, 0));
    assert_eq!(r.data.len(), 16384);
    r.mapped_pages.assert_consistent();
}

#[test]
fn a_dead_owner_releases_all_its_aliases_and_retries_dirty_pages_on_failure() {
    let mut r = runtime();
    let mut writer = request(0, 20, 4096, false);
    writer.code = vfs::VFS_REQUEST_MAP_WRITE_PAGE;
    writer.arg3 = r.data.len();
    let (status, address, _) = mapped_pages::handle(writer, &mut r);
    assert_eq!(status, OS_RESPONSE_OK);
    unsafe { *(address as *mut u8) = 77; }
    for owner in [21, 20, 21, 20, 20] {
        assert_eq!(mapped_pages::handle(request(1, owner, 0, false), &mut r).0, OS_RESPONSE_OK);
    }
    r.fail_write = true;
    assert!(mapped_pages::release_owner(&mut r, 20).is_err());
    r.mapped_pages.assert_consistent();
    assert!(r.mapped_pages.has_writers());
    r.fail_write = false;
    mapped_pages::release_owner(&mut r, 20).unwrap();
    mapped_pages::release_owner(&mut r, 20).unwrap();
    r.mapped_pages.assert_consistent();
    assert!(!r.mapped_pages.has_writers());
    assert_eq!(r.data[4096], 77);
    assert_ne!(mapped_pages::handle(request(1, 20, 0, true), &mut r).0, OS_RESPONSE_OK);
    for _ in 0..2 {
        assert!(r.mapped_pages.pins(7));
        assert_eq!(mapped_pages::handle(request(1, 21, 0, true), &mut r).0, OS_RESPONSE_OK);
    }
    assert!(!r.mapped_pages.pins(7));
}
