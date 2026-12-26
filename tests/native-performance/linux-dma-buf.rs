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
    assert_eq!(
        dma_buf::map_view(&mut r, 1, 0, 4096, 3, 1, view, 0),
        Err(EACCES)
    );
    let mapping = dma_buf::map_view(&mut r, 1, 0, 4096, 1, 1, view, 0).unwrap();
    assert_eq!(memfd::protect(&r, 1, mapping, 4096, 3), Err(EACCES));
    sys_munmap(&mut r, 1, mapping, 4096).unwrap();
}

pub(super) fn fence_ioctl(
    r: &mut Runtime,
    fd: Word,
    export: bool,
    flags: u32,
    source: Word,
) -> Result<Word, i32> {
    let mut data = (flags as u64) | (source as u64) << 32;
    let command = if export { 0xc0086202 } else { 0x40086203 };
    assert!(drm_sync::is_request(command));
    let ctx = LinuxSyscallContext {
        number: 16,
        args: [fd, command, (&raw mut data) as Word, 0, 0, 0],
    };
    assert_eq!(drm_sync::ioctl(r, 1, ctx)?, Some(0));
    Ok((data >> 32) as Word)
}

pub(super) fn events(r: &mut Runtime, fd: Word) -> i16 {
    let file = r.files[fd];
    let mask = LINUX_POLLIN | LINUX_POLLOUT | LINUX_POLLERR;
    assert_ne!(readiness::file_sources(file, mask) & READY_OBJECT, 0);
    readiness::fd_readiness(r, 1, fd, file, mask, &mut false).unwrap() & mask
}

#[test]
fn dma_buf_aliases_filter_readers_and_writers_and_export_immutable_snapshots() {
    use poll_objects::{syncobj::Snapshot, virtgpu::Fence, Object};
    let mut r = runtime();
    let mem = memfd::create(&mut r, 1, c"pair".as_ptr() as Word, 2).unwrap();
    let file = r.files[mem];
    memfd::truncate(&mut r, file, 8192).unwrap();
    memfd::seals(&mut r, file, Some(2)).unwrap();
    let a = dma_buf::create(&mut r, 1, &request(mem, 1, 0, 4096)).unwrap();
    let b = dma_buf::create(&mut r, 1, &request(mem, 1, 4096, 4096)).unwrap();
    let mut view = dma_buf::view(&r, r.files[a]).unwrap();
    view.writable = false;
    let alias =
        eventfd::allocate(&mut r, 1, LinuxFileKind::DmaBuf, Object::DmaBuf(view), 0).unwrap();
    let import = |r: &mut Runtime, flags| {
        let cell = Fence::new(core::cell::Cell::new(None));
        let fd = eventfd::allocate(
            r,
            1,
            LinuxFileKind::DrmFence,
            Object::DrmFence(Snapshot::Single(cell.clone()).into()),
            0,
        )
        .unwrap();
        fence_ioctl(r, a, false, flags, fd).unwrap();
        close_linux_fd(r, 1, fd).unwrap();
        cell
    };
    for flag in [0, 4, 7, u32::MAX] {
        assert_eq!(fence_ioctl(&mut r, a, true, flag, 0), Err(EINVAL));
        assert_eq!(fence_ioctl(&mut r, a, false, flag, 0), Err(EINVAL));
    }
    assert_eq!(fence_ioctl(&mut r, mem, true, 1, 0), Err(ENOTTY));
    assert_eq!(fence_ioctl(&mut r, a, false, 1, b), Err(EINVAL));
    let both = LINUX_POLLIN | LINUX_POLLOUT;
    let reader = import(&mut r, 1);
    assert_eq!(events(&mut r, alias), LINUX_POLLIN);
    let idle = fence_ioctl(&mut r, alias, true, 1, 0).unwrap();
    let previous = fence_ioctl(&mut r, alias, true, 3, 0).unwrap();
    assert_eq!(r.files[previous].flags & LINUX_FD_CLOEXEC, LINUX_FD_CLOEXEC);
    let writer = import(&mut r, 2);
    let all = fence_ioctl(&mut r, a, true, 2, 0).unwrap();
    let read = fence_ioctl(&mut r, a, true, 1, 0).unwrap();
    assert_eq!(events(&mut r, alias), 0);
    assert_eq!(events(&mut r, b), both);
    assert_eq!(events(&mut r, idle), LINUX_POLLIN);
    assert_eq!(events(&mut r, read), 0);
    assert_eq!(events(&mut r, previous), 0);
    reader.set(Some(poll_objects::virtgpu::Signal {
        status: 0,
        time_ns: 9,
    }));
    assert_eq!(events(&mut r, previous), LINUX_POLLIN);
    assert_eq!(events(&mut r, all), 0);
    for fd in [mem, a, b, alias] {
        close_linux_fd(&mut r, 1, fd).unwrap();
    }
    assert!(r.poll_objects.get(file.resource).is_none());
    writer.set(Some(poll_objects::virtgpu::Signal {
        status: EIO,
        time_ns: 9,
    }));
    assert_eq!(events(&mut r, read), LINUX_POLLERR);
    assert_eq!(events(&mut r, all), LINUX_POLLERR);
}

#[test]
fn dma_buf_range_quota_collects_completed_windows_without_evicting_active_updates() {
    use poll_objects::{
        syncobj::Snapshot,
        virtgpu::{Fence, MAX_JOBS},
        DmaBuf,
    };
    let mut r = runtime();
    let table = &mut r.poll_objects.dma_reservations;
    let window = |i| DmaBuf {
        memory: 1,
        writable: true,
        offset: i * 4096,
        bytes: 4096,
    };
    let cell = Fence::new(core::cell::Cell::new(None));
    let pending = Snapshot::Single(cell.clone());
    let update = table.prepare(window(0), true, &pending).unwrap();
    for i in 1..MAX_JOBS {
        table.prepare(window(i), true, &pending).unwrap().publish();
    }
    assert!(table.prepare(window(MAX_JOBS), true, &pending).is_none());
    update.publish();
    assert_eq!(table.snapshot(window(0), false).get(), None);
    cell.set(Some(poll_objects::virtgpu::Signal {
        status: 0,
        time_ns: 9,
    }));
    let next = Fence::new(core::cell::Cell::new(None));
    table
        .prepare(window(MAX_JOBS), true, &Snapshot::Single(next))
        .unwrap()
        .publish();
    table.forget(1);
    assert_eq!(table.snapshot(window(MAX_JOBS), false).get(), Some(0));
}
