use super::*;

fn setup() -> (Runtime, LinuxFile, u32) {
    let mut r = runtime();
    let file = open(&mut r);
    let (handle, pitch, _) = buffer(&mut r, file);
    let framebuffer = fb(&mut r, file, handle, pitch);
    modeset(&mut r, file, framebuffer);
    r.monotonic_tick_hz = 1001;
    r.monotonic_ticks = 1001;
    (r, file, framebuffer)
}

fn wide(data: &[u8], offset: usize) -> Word {
    Word::from_le_bytes(data[offset..offset + 8].try_into().unwrap())
}

fn queue(
    r: &mut Runtime,
    f: LinuxFile,
    flags: u32,
    target: Word,
    cookie: Word,
) -> Result<Word, i32> {
    let mut data = [0; 24];
    put(&mut data, 0, 1);
    put(&mut data, 4, flags);
    put64(&mut data, 8, target);
    put64(&mut data, 16, cookie);
    ioctl(r, f, 0x3c, &mut data)?;
    Ok(wide(&data, 8))
}

fn event(r: &mut Runtime, f: LinuxFile, expected: Word, cookie: Word) {
    let mut data = [0u8; 32];
    assert!(drm::ready(r, f.resource));
    assert_eq!(drm::read(r, 1, f, data.as_mut_ptr() as Word, 32), Ok(32));
    assert_eq!((get(&data, 0), get(&data, 4)), (3, 32));
    assert_eq!(wide(&data, 8), cookie);
    assert_eq!(wide(&data, 16), expected * 1_000_000_000 / 60);
    assert_eq!(wide(&data, 24), expected);
}

#[test]
fn session_clock_and_event_ownership_survive_slot_moves_and_late_alarms() {
    let (mut r, f, _) = setup();
    let spare = open(&mut r);
    let listener = open(&mut r);
    for file in [f, listener] {
        let mut data = [0; 24];
        put(&mut data, 0, 1);
        assert_eq!(ioctl(&mut r, file, 0x3b, &mut data), Ok(0));
        assert_eq!(
            (get(&data, 4), wide(&data, 8), wide(&data, 16)),
            (1, 60, 1_000_000_000)
        );
    }
    assert_eq!(queue(&mut r, listener, 0, 63, 9), Ok(63));
    assert_eq!(queue(&mut r, listener, 1, 1, Word::MAX), Ok(61));
    assert_eq!(queue(&mut r, listener, 2, 20, 2), Ok(61));
    assert_eq!(queue(&mut r, listener, 3, 0, 3), Ok(61));
    r.readiness_changes = 0;
    assert_eq!(queue(&mut r, listener, 0, 1, 4), Ok(60));
    assert_eq!(r.readiness_changes, state::readiness::object_readable(listener.resource));
    event(&mut r, listener, 60, 4);
    r.poll_objects.remove(spare.resource);
    assert_eq!(r.poll_objects.timer_deadline(), Some(1018));
    assert!(!r.poll_objects.expire_timers(1017).drm);
    assert!(!drm::ready(&r, listener.resource));
    assert!(r.poll_objects.expire_timers(1018).drm);
    assert!(!drm::ready(&r, f.resource));
    assert_eq!(r.poll_objects.timer_deadline(), Some(1052));
    assert!(r.poll_objects.expire_timers(5000).drm);
    for cookie in [Word::MAX, 2, 3] {
        event(&mut r, listener, 61, cookie);
    }
    event(&mut r, listener, 63, 9);
    assert_eq!(r.poll_objects.timer_deadline(), None);
    assert!(!drm::ready(&r, listener.resource));
}

#[test]
fn failed_queue_does_not_publish_or_steal_an_existing_deadline() {
    let (mut r, f, _) = setup();
    let mut data = [0; 24];
    assert_eq!(ioctl(&mut r, f, 0x3b, &mut data), Err(ENOENT));
    assert_eq!(ioctl(&mut r, f, 0x3c, &mut data), Err(ENOENT));
    assert_eq!(queue(&mut r, f, 4, 1, 1), Err(EINVAL));
    assert_eq!(queue(&mut r, f, 1, Word::MAX, 1), Err(EINVAL));
    assert_eq!(queue(&mut r, f, 0, Word::MAX, 1), Err(EINVAL));
    assert_eq!(queue(&mut r, f, 1, 60, 1), Ok(120));
    r.alarm_error = true;
    assert_eq!(queue(&mut r, f, 1, 1, 2), Err(EIO));
    r.alarm_error = false;
    r.reject_output = true;
    assert_eq!(queue(&mut r, f, 1, 2, 3), Err(EFAULT));
    assert_eq!(queue(&mut r, f, 1, 0, 4), Err(EFAULT));
    assert_eq!(r.poll_objects.timer_deadline(), Some(2002));
    assert!(!drm::ready(&r, f.resource));
    r.files[0] = LinuxFile::EMPTY;
    drm::release(&mut r, f);
    assert_eq!(r.poll_objects.timer_deadline(), None);
    assert!(!r.poll_objects.expire_timers(3000).drm);
}

#[test]
fn pending_events_share_the_flip_quota_and_capacity_is_reusable() {
    let (mut r, f, fb) = setup();
    for i in 0..64 {
        assert_eq!(queue(&mut r, f, 1, 1, i), Ok(61));
    }
    let mut flip = [0; 24];
    put(&mut flip, 0, 1);
    put(&mut flip, 4, fb);
    for flags in [1, 3] {
        put(&mut flip, 8, flags);
        assert_eq!(ioctl(&mut r, f, 0xb0, &mut flip), Err(EBUSY));
    }
    put(&mut flip, 8, 1);
    assert_eq!(queue(&mut r, f, 1, 0, 1), Err(EBUSY));
    assert!(r.poll_objects.expire_timers(1018).drm);
    assert_eq!(queue(&mut r, f, 1, 1, 1), Err(EBUSY));
    event(&mut r, f, 61, 0);
    assert_eq!(ioctl(&mut r, f, 0xb0, &mut flip), Ok(0));
    for i in 1..64 {
        event(&mut r, f, 61, i);
    }
    let mut data = [0u8; 32];
    assert_eq!(
        drm::read(&mut r, 1, f, data.as_mut_ptr() as Word, 32),
        Ok(32)
    );
    assert_eq!(get(&data, 0), 2);
}

#[test]
fn legacy_query_deadline_and_event_wrap_share_the_same_clock() {
    let (mut r, f, _) = setup();
    let mut data = [0u8; 24];
    let address = data.as_mut_ptr() as Word;
    put(&mut data, 0, 1);
    assert_eq!(drm::wait_vblank(&mut r, 1, 0, address), Ok(None));
    assert_eq!((get(&data, 4), wide(&data, 8), wide(&data, 16)), (60, 1, 0));
    put(&mut data, 0, 1);
    put(&mut data, 4, 1);
    assert_eq!(drm::wait_vblank(&mut r, 1, 0, address), Ok(Some(1018)));
    assert_eq!(r.poll_objects.timer_deadline(), None);
    for flags in [2, 0x4000_0000, 0x2000_0000, 0x0800_0000] {
        put(&mut data, 0, flags);
        assert_eq!(drm::wait_vblank(&mut r, 1, 0, address), Err(EINVAL));
    }
    r.monotonic_tick_hz = 60;
    r.monotonic_ticks = u32::MAX as Word;
    put(&mut data, 0, 0x0400_0000);
    put(&mut data, 4, 0);
    put64(&mut data, 8, Word::MAX);
    assert_eq!(drm::wait_vblank(&mut r, 1, 0, address), Ok(None));
    assert_eq!(r.poll_objects.timer_deadline(), Some(1 << 32));
    assert!(!r.poll_objects.expire_timers(r.monotonic_ticks).drm);
    assert!(r.poll_objects.expire_timers(1 << 32).drm);
    let mut data = [0u8; 32];
    assert_eq!(
        drm::read(&mut r, 1, f, data.as_mut_ptr() as Word, 32),
        Ok(32)
    );
    assert_eq!(
        (
            get(&data, 0),
            wide(&data, 8),
            get(&data, 24),
            get(&data, 28)
        ),
        (1, Word::MAX, 0, 1)
    );
}
