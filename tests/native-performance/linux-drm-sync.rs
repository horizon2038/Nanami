//! Exercise the production wait queue, descriptor allocator and DRM syncobjs.
use super::*;

fn open(r: &mut Runtime) -> Word {
    let drm = poll_objects::Object::Drm(poll_objects::drm::Device::new(1, false));
    eventfd::allocate(r, 1, LinuxFileKind::Drm, drm, 0).unwrap()
}

pub(super) fn ioctl(
    r: &mut Runtime,
    fd: Word,
    nr: Word,
    data: &mut [u64],
) -> Result<Option<Word>, i32> {
    let code = 0xc0006400 | nr | (data.len() << 19);
    assert!(drm_sync::is_request(code));
    let ctx = LinuxSyscallContext {
        number: 16,
        args: [fd, code, data.as_mut_ptr() as Word, 0, 0, 0],
    };
    drm_sync::ioctl(r, 1, ctx)
}

pub(super) fn create(r: &mut Runtime, fd: Word, signaled: bool) -> u32 {
    let mut arg = [(signaled as u64) << 32];
    assert_eq!(ioctl(r, fd, 0xbf, &mut arg), Ok(Some(0)));
    arg[0] as u32
}

#[test]
fn opaque_fd_and_timeline_wait_hold_independent_references() {
    let mut r = runtime();
    let a = open(&mut r);
    let b = open(&mut r);
    let mut handle = create(&mut r, a, false);
    let mut share = [handle as u64, 0];
    ioctl(&mut r, a, 0xc1, &mut share).unwrap();
    let fd = share[1] as Word;
    assert_eq!(r.files[fd].flags & LINUX_FD_CLOEXEC, LINUX_FD_CLOEXEC);
    ioctl(&mut r, b, 0xc2, &mut share).unwrap();
    close_linux_fd(&mut r, 1, fd).unwrap();
    let imported = share[0] as u32;
    let mut target = 7u64;
    let mut wait = [
        (&raw mut handle) as u64,
        (&raw mut target) as u64,
        i64::MAX as u64,
        1 | (2 << 32),
        0xffff,
    ];
    assert_eq!(ioctl(&mut r, a, 0xca, &mut wait), Ok(None));
    assert!(r.managed[0].readiness_wait.is_some());
    ioctl(&mut r, a, 0xc0, &mut [handle as u64]).unwrap();
    // Neither a mutated caller array nor destroying the handle retargets this wait.
    handle = 0;
    target = 1;
    assert_eq!((handle, target), (0, 1));
    for point in [6u64, 7] {
        let mut signal = [(&raw const imported) as u64, (&raw const point) as u64, 1];
        ioctl(&mut r, b, 0xcd, &mut signal).unwrap();
        assert_ne!(r.readiness_changes & READY_DRM_SYNC, 0);
        wake_readiness_waiters(&mut r, READY_DRM_SYNC);
        assert_eq!(r.managed[0].readiness_wait.is_some(), point == 6);
    }
    assert_eq!(wait[4], 0);
    assert!(r.readiness_waiters.drm_sync.is_empty());
    RETURNS.with_borrow(|v| assert_eq!(v.last().unwrap().1, 0));
    let mut current = 0u64;
    let mut query = [(&raw const imported) as u64, (&raw mut current) as u64, 1];
    assert_eq!(ioctl(&mut r, b, 0xcb, &mut query), Ok(Some(0)));
    assert_eq!(current, 7);
}

#[test]
fn binary_wait_any_all_signal_reset_and_validation_are_atomic() {
    let mut r = runtime();
    let fd = open(&mut r);
    let handles = [create(&mut r, fd, false), create(&mut r, fd, true)];
    let mut arg = [handles.as_ptr() as u64, 0, 2 | (2 << 32), 0];
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut arg), Ok(Some(0)));
    assert_eq!(arg[3], 1);
    arg[2] |= 1 << 32;
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut arg), Err(62));
    let bad = [handles[0], u32::MAX];
    assert_eq!(
        ioctl(&mut r, fd, 0xc5, &mut [bad.as_ptr() as u64, 2]),
        Err(ENOENT)
    );
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut arg), Err(62));
    ioctl(&mut r, fd, 0xc5, &mut [handles.as_ptr() as u64, 2]).unwrap();
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut arg), Ok(Some(0)));
    ioctl(&mut r, fd, 0xc4, &mut [handles.as_ptr() as u64, 2]).unwrap();
    arg[2] = 2;
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut arg), Err(EINVAL));
    assert_eq!(
        ioctl(&mut r, fd, 0xc1, &mut [handles[0] as u64 | (1 << 32), 0]),
        Err(EINVAL)
    );
}

#[test]
fn timer_expiry_cancellation_and_alarm_failure_retire_all_holds() {
    let mut r = runtime();
    let fd = open(&mut r);
    let handle = create(&mut r, fd, false);
    let mut wait = [(&raw const handle) as u64, 101_000_001, 1 | (2 << 32), 0, 0];
    r.alarm_error = true;
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut wait), Err(EIO));
    assert!(r.readiness_waiters.drm_sync.is_empty());
    r.alarm_error = false;
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut wait), Ok(None));
    r.clear_readiness_wait(1);
    assert!(r.readiness_waiters.drm_sync.is_empty());
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut wait), Ok(None));
    assert_eq!(r.arms.last(), Some(&Some(102)));
    r.monotonic_ticks = 101;
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert!(r.managed[0].readiness_wait.is_some());
    r.monotonic_ticks = 102;
    wake_readiness_waiters(&mut r, READY_TIMER);
    RETURNS.with_borrow(|v| assert_eq!(v.last().unwrap().1, -62));
    assert!(r.readiness_waiters.drm_sync.is_empty());
}

#[test]
fn exported_sync_file_pins_the_fence_across_reset_and_reimport() {
    let mut r = runtime();
    let fd = open(&mut r);
    let handle = create(&mut r, fd, true);
    let mut export = [handle as u64 | 1 << 32, 0, 0];
    ioctl(&mut r, fd, 0xc1, &mut export).unwrap();
    let snapshot = export[1] as usize;
    let file = r.files[snapshot];
    assert!(file.kind == LinuxFileKind::DrmFence);
    assert_eq!(file.flags & LINUX_FD_CLOEXEC, LINUX_FD_CLOEXEC);
    ioctl(&mut r, fd, 0xc4, &mut [(&raw const handle) as u64, 1]).unwrap();
    let mut wait = [(&raw const handle) as u64, 0, 1, 0];
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut wait), Err(EINVAL));
    assert_ne!(
        readiness::fd_readiness(&mut r, 1, snapshot, file, LINUX_POLLIN, &mut false).unwrap()
            & LINUX_POLLIN,
        0
    );
    assert_eq!(
        ioctl(&mut r, fd, 0xc2, &mut [0, snapshot as u64]),
        Err(EINVAL)
    );
    assert_eq!(
        ioctl(&mut r, fd, 0xc2, &mut [export[0], fd as u64]),
        Err(EINVAL)
    );
    assert_eq!(ioctl(&mut r, fd, 0xc2, &mut export), Ok(Some(0)));
    close_linux_fd(&mut r, 1, snapshot).unwrap();
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut wait), Ok(Some(0)));
}

#[test]
fn a_pending_sync_file_is_available_before_completion_and_waits_survive_replacement() {
    let mut r = runtime();
    let fd = open(&mut r);
    let handle = create(&mut r, fd, false);
    let producer = poll_objects::virtgpu::Fence::default();
    let snapshot = eventfd::allocate(
        &mut r,
        1,
        LinuxFileKind::DrmFence,
        poll_objects::Object::DrmFence(
            poll_objects::syncobj::Snapshot::Single(producer.clone()).into(),
        ),
        0,
    )
    .unwrap();
    let mut import = [handle as u64 | (1 << 32), snapshot as u64];
    ioctl(&mut r, fd, 0xc2, &mut import).unwrap();
    close_linux_fd(&mut r, 1, snapshot).unwrap();
    let zero = 0u64;
    let mut query = [
        (&raw const handle) as u64,
        (&raw const zero) as u64,
        0,
        1 | (4 << 32),
        0,
    ];
    assert_eq!(ioctl(&mut r, fd, 0xca, &mut query), Ok(Some(0)));
    let mut wait = [(&raw const handle) as u64, 0, 1, 0];
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut wait), Err(62));
    wait[1] = i64::MAX as u64;
    assert_eq!(ioctl(&mut r, fd, 0xc3, &mut wait), Ok(None));
    ioctl(&mut r, fd, 0xc5, &mut [(&raw const handle) as u64, 1]).unwrap();
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    assert!(r.managed[0].readiness_wait.is_some());
    producer.set(Some(poll_objects::virtgpu::Signal {
        status: 0,
        time_ns: 9,
    }));
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    assert!(r.managed[0].readiness_wait.is_none());
    RETURNS.with_borrow(|v| assert_eq!(v.last().unwrap().1, 0));
}

#[test]
fn transfer_and_sync_file_hold_a_timeline_prefix_through_reset_and_handle_close() {
    use poll_objects::{syncobj::Snapshot, virtgpu::Fence, Object};
    let mut r = runtime();
    let fd = open(&mut r);
    let src = create(&mut r, fd, false);
    let dest = create(&mut r, fd, false);
    let first = Fence::default();
    let second = Fence::default();
    let later = Fence::default();
    for (point, cell) in [(4, &first), (12, &second), (20, &later)] {
        let snapshot = eventfd::allocate(
            &mut r,
            1,
            LinuxFileKind::DrmFence,
            Object::DrmFence(Snapshot::Single(cell.clone()).into()),
            0,
        )
        .unwrap();
        let mut import = [src as u64 | (3 << 32), snapshot as u64, point];
        ioctl(&mut r, fd, 0xc2, &mut import).unwrap();
        close_linux_fd(&mut r, 1, snapshot).unwrap();
    }
    let mut transfer = [src as u64 | ((dest as u64) << 32), 21, 7, 0];
    assert_eq!(ioctl(&mut r, fd, 0xcc, &mut transfer), Err(EINVAL));
    transfer[1] = 9;
    ioctl(&mut r, fd, 0xcc, &mut transfer).unwrap();
    let mut export = [dest as u64 | (3 << 32), 0, 7];
    ioctl(&mut r, fd, 0xc1, &mut export).unwrap();
    let snapshot = export[1] as usize;
    let file = r.files[snapshot];
    let target = 7u64;
    let mut wait = [
        (&raw const dest) as u64,
        (&raw const target) as u64,
        i64::MAX as u64,
        1,
        0,
    ];
    assert_eq!(ioctl(&mut r, fd, 0xca, &mut wait), Ok(None));
    ioctl(&mut r, fd, 0xc4, &mut [(&raw const dest) as u64, 1]).unwrap();
    ioctl(&mut r, fd, 0xc0, &mut [src as u64]).unwrap();
    second.set(Some(poll_objects::virtgpu::Signal {
        status: 0,
        time_ns: 9,
    }));
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    assert!(r.managed[0].readiness_wait.is_some());
    let poll = |r: &mut Runtime| {
        readiness::fd_readiness(r, 1, snapshot, file, LINUX_POLLIN, &mut false).unwrap()
    };
    assert_eq!(poll(&mut r), 0);
    first.set(Some(poll_objects::virtgpu::Signal {
        status: 0,
        time_ns: 9,
    }));
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    assert!(r.managed[0].readiness_wait.is_none());
    assert_ne!(poll(&mut r) & LINUX_POLLIN, 0);
    assert!(later.get().is_none());
}

#[test]
fn merge_keeps_both_independent_producers_and_deduplicates_repeated_fds() {
    use poll_objects::{syncobj::Snapshot, virtgpu::Fence, Object};
    let mut r = runtime();
    let cells = [
        Fence::default(),
        Fence::default(),
    ];
    let [first, second] = cells.each_ref().map(|cell| {
        eventfd::allocate(
            &mut r,
            1,
            LinuxFileKind::DrmFence,
            Object::DrmFence(Snapshot::Single(cell.clone()).into()),
            0,
        )
        .unwrap()
    });
    let merge = |r: &mut Runtime, src: Word, data: &mut [u64; 6]| {
        let code = 0xc0303e03;
        assert!(drm_sync::is_request(code));
        drm_sync::ioctl(
            r,
            1,
            LinuxSyscallContext {
                number: 16,
                args: [src, code, data.as_mut_ptr() as Word, 0, 0, 0],
            },
        )
    };
    let mut data = [0, 0, 0, u64::MAX, second as u64, 1];
    assert_eq!(merge(&mut r, first, &mut data), Err(EINVAL));
    data[5] = 0;
    let card = open(&mut r);
    assert_eq!(merge(&mut r, card, &mut data), Err(ENOTTY));
    data[4] = card as u64;
    assert_eq!(merge(&mut r, first, &mut data), Err(ENOENT));
    data[4] = second as u64;
    assert_eq!(merge(&mut r, first, &mut data), Ok(Some(0)));
    assert_eq!(data[3] >> 56, 0);
    let mut output = (data[4] >> 32) as Word;
    assert_ne!(output, first);
    assert_ne!(output, second);
    close_linux_fd(&mut r, 1, first).unwrap();
    close_linux_fd(&mut r, 1, second).unwrap();
    for _ in 0..10 {
        data[4] = output as u64;
        merge(&mut r, output, &mut data).unwrap();
        close_linux_fd(&mut r, 1, output).unwrap();
        output = (data[4] >> 32) as Word;
    }
    let file = r.files[output];
    assert_eq!(file.flags & LINUX_FD_CLOEXEC, LINUX_FD_CLOEXEC);
    let Some(Object::DrmFence(fence)) = r.poll_objects.get(file.resource) else {
        panic!()
    };
    assert_eq!(fence.snapshot.width(), 2);
    cells[1].set(Some(poll_objects::virtgpu::Signal {
        status: 0,
        time_ns: 9,
    }));
    let poll = |r: &mut Runtime| {
        readiness::fd_readiness(r, 1, output, file, LINUX_POLLIN, &mut false).unwrap()
    };
    assert_eq!(poll(&mut r), 0);
    cells[0].set(Some(poll_objects::virtgpu::Signal {
        status: EIO,
        time_ns: 9,
    }));
    assert_ne!(poll(&mut r) & LINUX_POLLERR, 0);
    close_linux_fd(&mut r, 1, output).unwrap();
    assert!(cells
        .iter()
        .all(|cell| alloc::rc::Rc::strong_count(cell) == 1));
}

#[test]
fn eventfd_registration_tracks_the_description_and_signals_once() {
    let mut r = runtime();
    let fd = open(&mut r);
    let handle = create(&mut r, fd, false);
    let event = eventfd::create(&mut r, 1, 0, LINUX_O_NONBLOCK).unwrap();
    let register = |r: &mut Runtime, flags: u64, dest| {
        ioctl(r, fd, 0xcf, &mut [handle as u64 | flags << 32, 0, dest])
    };
    assert_eq!(register(&mut r, 1, event as u64), Err(EINVAL));
    assert_eq!(register(&mut r, 0, 1 << 32), Err(EINVAL));
    assert_eq!(register(&mut r, 0, fd as u64), Err(EINVAL));
    assert_eq!(register(&mut r, 0, u32::MAX as u64), Err(EBADF));
    register(&mut r, 0, event as u64).unwrap();
    assert_eq!(counter_read(&mut r, event), Err(EAGAIN));
    close_linux_fd(&mut r, 1, event).unwrap();
    let next = eventfd::create(&mut r, 1, 0, LINUX_O_NONBLOCK).unwrap();
    assert_eq!(next, event);
    let mut array = [(&raw const handle) as u64, 1];
    ioctl(&mut r, fd, 0xc5, &mut array).unwrap();
    assert_eq!(counter_read(&mut r, next), Err(EAGAIN));
    register(&mut r, 0, next as u64).unwrap();
    register(&mut r, 4, next as u64).unwrap();
    assert_eq!(counter_read(&mut r, next), Ok(2));
    ioctl(&mut r, fd, 0xc4, &mut array).unwrap();
    register(&mut r, 0, next as u64).unwrap();
    ioctl(&mut r, fd, 0xc5, &mut array).unwrap();
    ioctl(&mut r, fd, 0xc5, &mut array).unwrap();
    assert_eq!(counter_read(&mut r, next), Ok(1));
    counter_write(&mut r, next, u64::MAX - 1).unwrap();
    register(&mut r, 0, next as u64).unwrap();
    assert_ne!(
        eventfd::readiness(&r, counter_file(&r, next)) & LINUX_POLLERR,
        0
    );
    assert_eq!(counter_read(&mut r, next), Ok(u64::MAX));
    assert_eq!(
        eventfd::readiness(&r, counter_file(&r, next)) & LINUX_POLLERR,
        0
    );
}

#[test]
fn abandoned_eventfd_requests_release_their_quota() {
    let mut r = runtime();
    let fd = open(&mut r);
    let handle = create(&mut r, fd, false) as u64;
    let event = eventfd::create(&mut r, 1, 0, LINUX_O_NONBLOCK).unwrap();
    for point in 1..=256 {
        ioctl(&mut r, fd, 0xcf, &mut [handle, point, event as u64]).unwrap();
    }
    assert_eq!(
        ioctl(&mut r, fd, 0xcf, &mut [handle, 257, event as u64]),
        Err(ENOSPC)
    );
    ioctl(&mut r, fd, 0xc0, &mut [handle]).unwrap();
    let handle = create(&mut r, fd, false) as u64;
    ioctl(&mut r, fd, 0xcf, &mut [handle, 1, event as u64]).unwrap();
    assert_eq!(r.poll_objects.sync_events.len(), 1);
    close_linux_fd(&mut r, 1, event).unwrap();
    assert!(r.poll_objects.sync_events.is_empty());
}

fn file_info(r: &mut Runtime, fd: Word, data: &mut [u64; 7]) -> Result<Option<Word>, i32> {
    let code = 0xc0383e04;
    assert!(drm_sync::is_request(code));
    drm_sync::ioctl(
        r,
        1,
        LinuxSyscallContext {
            number: 16,
            args: [fd, code, data.as_mut_ptr() as Word, 0, 0, 0],
        },
    )
}

#[test]
fn sync_file_info_sizes_from_the_snapshot_and_preserves_individual_signals() {
    use poll_objects::{
        syncobj::Snapshot,
        virtgpu::{Fence, Signal},
        Object,
    };
    let mut r = runtime();
    let card = open(&mut r);
    assert_eq!(file_info(&mut r, card, &mut [0; 7]), Err(ENOTTY));
    let a = Fence::default();
    let b = Fence::default();
    let snapshot = Snapshot::Single(a.clone())
        .merge(&Snapshot::Single(b.clone()))
        .unwrap();
    let fd = eventfd::allocate(
        &mut r,
        1,
        LinuxFileKind::DrmFence,
        Object::DrmFence(snapshot.into()),
        0,
    )
    .unwrap();
    let mut info = [0; 7];
    for index in [4, 5] {
        info[index] = 1 << 32;
        assert_eq!(file_info(&mut r, fd, &mut info), Err(EINVAL));
        info[index] = 0;
    }
    info[6] = u64::MAX; // No array access allowed on the query pass.
    assert_eq!(file_info(&mut r, fd, &mut info), Ok(Some(0)));
    assert_eq!((info[4], info[5]), (0, 2));
    info[5] = 1;
    assert_eq!(file_info(&mut r, fd, &mut info), Err(EINVAL));
    info[5] = 2;
    info[6] = 0;
    assert_eq!(file_info(&mut r, fd, &mut info), Err(EFAULT));
    let mut detail = [[u64::MAX; 10]; 3];
    info[5] = u32::MAX as u64;
    info[6] = detail.as_mut_ptr() as u64;
    a.set(Some(Signal {
        status: 0,
        time_ns: 1357,
    }));
    file_info(&mut r, fd, &mut info).unwrap();
    assert_eq!((info[4], info[5]), (0, 2));
    let mut rows = [(detail[0][8], detail[0][9]), (detail[1][8], detail[1][9])];
    rows.sort_unstable();
    assert_eq!(rows, [(0, 0), (1, 1357)]);
    assert_eq!(detail[2], [u64::MAX; 10]);
    b.set(Some(Signal {
        status: EIO,
        time_ns: 2100,
    }));
    file_info(&mut r, fd, &mut info).unwrap();
    assert_eq!(info[4] as i32, -EIO);
    assert!(detail
        .iter()
        .any(|row| row[8] as i32 == -EIO && row[9] == 2100));
}

#[test]
fn sync_file_info_retains_monotonic_signal_time_after_reset() {
    let mut r = runtime();
    let card = open(&mut r);
    let handle = create(&mut r, card, false);
    let mut command = [(&raw const handle) as u64, 1];
    r.monotonic_tick_hz = 1000;
    r.monotonic_ticks = 312;
    ioctl(&mut r, card, 0xc5, &mut command).unwrap();
    let mut export = [handle as u64 | (1 << 32), 0];
    ioctl(&mut r, card, 0xc1, &mut export).unwrap();
    ioctl(&mut r, card, 0xc4, &mut command).unwrap();
    r.monotonic_ticks += 100;
    let mut detail = [0u64; 10];
    let mut info = [0, 0, 0, 0, 0, 1, detail.as_mut_ptr() as u64];
    file_info(&mut r, export[1] as Word, &mut info).unwrap();
    assert_eq!((info[4], detail[8], detail[9]), (1, 1, 312_000_000));
}

#[test]
fn transfer_wait_count_tracks_only_blocked_consumers_across_shared_fences() {
    use poll_objects::{syncobj::{Snapshot, Waiting}, virtgpu::Fence};
    let first = Fence::default();
    let other = Fence::default();
    let a = Snapshot::Single(first.clone());
    let b = Snapshot::Single(other.clone());
    let merged = a.merge(&b).unwrap();
    assert!(!first.has_waiter() && !other.has_waiter());
    let one = Waiting::new(a.clone());
    let two = Waiting::new(merged);
    assert!(first.has_waiter() && other.has_waiter());
    drop(two);
    assert!(first.has_waiter() && !other.has_waiter());
    drop(one);
    assert!(!first.has_waiter() && !other.has_waiter());
    assert!(a.get().is_none() && b.get().is_none());
}
