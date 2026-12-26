//! Exercise the real export, mapping and last-reference rules on RAM files.
use super::*;

fn request(fd: Word, flags: u32, start: u64, len: u64) -> [u8; 24] {
    let mut data = [0; 24];
    data[..4].copy_from_slice(&(fd as u32).to_le_bytes());
    data[4..8].copy_from_slice(&flags.to_le_bytes());
    data[8..16].copy_from_slice(&start.to_le_bytes());
    data[16..].copy_from_slice(&len.to_le_bytes());
    data
}

#[test]
fn export_requires_shrink_seal_and_rejects_bad_ranges_and_write_seals() {
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"buffer".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 8192).unwrap();
    let valid = request(fd, 0, 0, 4096);
    assert_eq!(dma_buf::create(&mut r, 1, &valid), Err(EINVAL));
    memfd::seals(&mut r, file, Some(2)).unwrap();
    for invalid in [
        request(fd, 2, 0, 4096),
        request(fd, 0, 0, 0),
        request(fd, 0, 1, 4096),
        request(fd, 0, 0, 4095),
        request(fd, 0, 4096, 8192),
        request(fd, 0, u64::MAX - 4095, 4096),
    ] {
        assert_eq!(dma_buf::create(&mut r, 1, &invalid), Err(EINVAL));
    }
    memfd::seals(&mut r, file, Some(8)).unwrap();
    assert_eq!(dma_buf::create(&mut r, 1, &valid), Err(EINVAL));
}

#[test]
fn independent_descriptor_pins_the_selected_pages_until_the_last_unmap() {
    let mut r = runtime();
    r.managed[1].pid = 2;
    let fd = memfd::create(&mut r, 1, c"buffer".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 3 * 4096).unwrap();
    memfd::seals(&mut r, file, Some(2)).unwrap();
    let exported = dma_buf::create(&mut r, 1, &request(fd, 1, 4096, 4096)).unwrap();
    let view = r.linux_file(1, exported).unwrap();
    assert_eq!(view.flags & LINUX_FD_CLOEXEC, LINUX_FD_CLOEXEC);
    assert_eq!(memfd::seals(&mut r, file, Some(8)), Err(EBUSY));
    assert_eq!(dma_buf::seek(&r, view, 0, 2), Ok(4096));
    assert_eq!(dma_buf::seek(&r, view, 0, 0), Ok(0));
    assert_eq!(dma_buf::seek(&r, view, 0, 1), Err(EINVAL));
    assert_eq!(dma_buf::sync(&r, view, 0), Err(EINVAL));
    assert_eq!(dma_buf::sync(&r, view, 9), Err(EINVAL));
    assert_eq!(dma_buf::sync(&r, view, 3), Ok(0));
    assert_eq!(dma_buf::sync(&r, view, 7), Ok(0));
    for (size, prot, flags, offset) in [
        (8192, 1, 1, 0),
        (4096, 4, 1, 0),
        (4096, 1, 2, 0),
        (4096, 1, 1, 4096),
    ] {
        assert_eq!(
            dma_buf::map(&mut r, 2, 0, size, prot, flags, view, offset),
            Err(EINVAL)
        );
    }
    let page = memfd::page(&r, file.resource, 1).unwrap();
    unsafe {
        (page as *mut u8).write(0xad);
    }
    r.files[fd] = LinuxFile::EMPTY;
    r.managed[0].files[fd] = LinuxFile::EMPTY;
    memfd::collect(&mut r, file.resource);
    assert!(r.poll_objects.get(file.resource).is_some());
    let alias = dma_buf::map(&mut r, 2, 0, 4096, 3, 1, view, 0).unwrap();
    r.files[exported] = LinuxFile::EMPTY;
    r.managed[0].files[exported] = LinuxFile::EMPTY;
    dma_buf::release(&mut r, view);
    assert!(r.poll_objects.get(view.resource).is_none());
    assert!(r.poll_objects.get(file.resource).is_some());
    ALIASES.with_borrow(|a| assert_eq!(a[&(2, alias)].0[0], 0xad));
    sys_munmap(&mut r, 2, alias, 4096).unwrap();
    assert!(r.poll_objects.get(file.resource).is_none());
}

#[test]
fn readonly_view_rejects_writable_mappings_and_permission_upgrade() {
    let mut r = runtime();
    let fd = memfd::create(&mut r, 1, c"buffer".as_ptr() as Word, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 4096).unwrap();
    memfd::seals(&mut r, file, Some(2)).unwrap();
    let exported = dma_buf::create(&mut r, 1, &request(fd, 0, 0, 4096)).unwrap();
    let descriptor = r.linux_file(1, exported).unwrap();
    let mut view = dma_buf::view(&r, descriptor).unwrap();
    view.writable = false;
    assert_eq!(dma_buf::map_view(&mut r, 1, 0, 4096, 3, 1, view, 0), Err(EACCES));
    let mapping = dma_buf::map_view(&mut r, 1, 0, 4096, 1, 1, view, 0).unwrap();
    assert_eq!(memfd::protect(&r, 1, mapping, 4096, 3), Err(EACCES));
    sys_munmap(&mut r, 1, mapping, 4096).unwrap();
}
