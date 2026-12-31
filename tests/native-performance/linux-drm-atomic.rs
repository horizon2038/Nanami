use super::*;

fn device(r: &Runtime, file: LinuxFile) -> &poll_objects::drm::Device {
    match r.poll_objects.get(file.resource).unwrap() {
        poll_objects::Object::Drm(device) => device,
        _ => panic!("missing DRM open"),
    }
}

fn enable(r: &mut Runtime, file: LinuxFile) -> u32 {
    let mut cap = [0; 16];
    put64(&mut cap, 0, 3);
    put64(&mut cap, 8, 1);
    assert_eq!(ioctl(r, file, 0x0d, &mut cap), Ok(0));
    let mut planes = [0; 16];
    let mut id = 0u32;
    put64(&mut planes, 0, &mut id as *mut _ as Word);
    put(&mut planes, 8, 1);
    assert_eq!(ioctl(r, file, 0xb5, &mut planes), Ok(0));
    assert_eq!(get(&planes, 8), 1);
    assert_ne!(id, 0);
    id
}

fn props(r: &mut Runtime, file: LinuxFile, object: u32) -> Vec<(String, u32, u64)> {
    let mut query = [0; 32];
    put(&mut query, 20, object);
    assert_eq!(ioctl(r, file, 0xb9, &mut query), Ok(0));
    let n = get(&query, 16) as usize;
    let mut ids = vec![0u32; n];
    let mut values = vec![0u64; n];
    put64(&mut query, 0, ids.as_mut_ptr() as Word);
    put64(&mut query, 8, values.as_mut_ptr() as Word);
    assert_eq!(ioctl(r, file, 0xb9, &mut query), Ok(0));
    ids.into_iter()
        .zip(values)
        .map(|(id, value)| {
            let mut key = [0; 64];
            put(&mut key, 16, id);
            assert_eq!(ioctl(r, file, 0xaa, &mut key), Ok(0));
            let name = key[24..56].split(|c| *c == 0).next().unwrap();
            (String::from_utf8(name.to_vec()).unwrap(), id, value)
        })
        .collect()
}

fn commit(
    r: &mut Runtime,
    file: LinuxFile,
    flags: u32,
    objects: &[u32],
    counts: &[u32],
    keys: &[u32],
    values: &[u64],
) -> Result<Word, i32> {
    let mut data = [0; 56];
    put(&mut data, 0, flags);
    put(&mut data, 4, objects.len() as u32);
    put64(&mut data, 8, objects.as_ptr() as Word);
    put64(&mut data, 16, counts.as_ptr() as Word);
    put64(&mut data, 24, keys.as_ptr() as Word);
    put64(&mut data, 32, values.as_ptr() as Word);
    put64(&mut data, 48, 0xfeed);
    ioctl(r, file, 0xbc, &mut data)
}

#[test]
fn mode_test_only_then_flip_and_disable_retain_only_live_blobs() {
    let mut r = runtime();
    let f = open(&mut r);
    let plane = enable(&mut r, f);
    let (handle, pitch, bytes) = buffer(&mut r, f);
    let image = fb(&mut r, f, handle, pitch);
    let source = drm::map(
        &mut r,
        1,
        0,
        bytes,
        3,
        1,
        f,
        handle as usize * LINUX_PAGE_SIZE,
    )
    .unwrap();
    unsafe {
        std::ptr::write_bytes(source as *mut u8, 0x6a, bytes);
    }
    let mut mode = [0u8; 68];
    let mut monitor = [0; 80];
    put(&mut monitor, 48, 3);
    put(&mut monitor, 32, 1);
    put64(&mut monitor, 8, mode.as_mut_ptr() as Word);
    assert_eq!(ioctl(&mut r, f, 0xa7, &mut monitor), Ok(0));
    assert_eq!(get(&monitor, 36), 1);
    let mut blob = [0; 16];
    put64(&mut blob, 0, mode.as_ptr() as Word);
    put(&mut blob, 8, 68);
    mode[4] ^= 1;
    assert_eq!(ioctl(&mut r, f, 0xbd, &mut blob), Err(EINVAL));
    mode[4] ^= 1;
    assert_eq!(ioctl(&mut r, f, 0xbd, &mut blob), Ok(0));
    let id = get(&blob, 12);
    let mut keys = vec![];
    let mut values = vec![];
    let mut counts = vec![];
    let objects = [1, 3, plane];
    for obj in objects {
        let start = keys.len();
        for (name, key, _) in props(&mut r, f, obj) {
            values.push(match name.as_str() {
                "type" | "FB_DAMAGE_CLIPS" | "IN_FENCE_FD" | "OUT_FENCE_PTR" => continue,
                "MODE_ID" => id as u64,
                "ACTIVE" | "CRTC_ID" => 1,
                "FB_ID" => image as u64,
                "SRC_W" => 64 << 16,
                "SRC_H" => 48 << 16,
                "CRTC_W" => 64,
                "CRTC_H" => 48,
                "CRTC_X" | "CRTC_Y" | "SRC_X" | "SRC_Y" => 0,
                _ => panic!("unexpected property"),
            });
            keys.push(key);
        }
        counts.push((keys.len() - start) as u32);
    }
    for (flags, expected) in [
        (0, Err(EINVAL)),
        (0x501, Err(EINVAL)),
        (0x502, Err(EINVAL)), // only the legacy page flip accepts ASYNC
        (0x500, Ok(0)),
    ] {
        assert_eq!(
            commit(&mut r, f, flags, &objects, &counts, &keys, &values),
            expected
        );
        assert!(r.damage.borrow().is_empty());
        assert!(device(&r, f).events.is_empty());
        assert_eq!(device(&r, f).current, 0);
        assert!(r.framebuffer.iter().all(|b| *b == 0));
    }
    assert_eq!(
        commit(&mut r, f, 0x401, &objects, &counts, &keys, &values),
        Ok(0)
    );
    assert_eq!(device(&r, f).current, image);
    assert!(r.framebuffer.iter().all(|b| *b == 0x6a));
    let event = device(&r, f).events.front().unwrap();
    assert_eq!((get(event, 8), get(event, 28)), (0xfeed, 1));
    assert_eq!(ioctl(&mut r, f, 0xbe, &mut id.to_le_bytes()), Ok(0));
    assert_eq!(ioctl(&mut r, f, 0xbe, &mut id.to_le_bytes()), Err(ENOENT));
    let mut get_blob = [0; 16];
    put(&mut get_blob, 0, id);
    assert_eq!(ioctl(&mut r, f, 0xac, &mut get_blob), Ok(0));
    assert_eq!(get(&get_blob, 4), 68);
    values.fill(0);
    assert_eq!(
        commit(&mut r, f, 0x400, &objects, &counts, &keys, &values),
        Ok(0)
    );
    assert_eq!(device(&r, f).current, 0);
    assert_eq!(ioctl(&mut r, f, 0xac, &mut get_blob), Err(ENOENT));
}

#[test]
fn capability_and_master_are_per_open_and_bad_updates_leave_scanout_unchanged() {
    let mut r = runtime();
    let f = open(&mut r);
    let other = open(&mut r);
    let plane = enable(&mut r, f);
    assert!(props(&mut r, other, 3).is_empty());
    assert_eq!(enable(&mut r, other), plane);
    let (handle, pitch, _) = buffer(&mut r, f);
    let img = fb(&mut r, f, handle, pitch);
    modeset(&mut r, f, img);
    r.damage.borrow_mut().clear();
    let properties = props(&mut r, f, plane);
    let key = |name: &str| properties.iter().find(|p| p.0 == name).unwrap().1;
    let fb = key("FB_ID");
    assert_eq!(
        commit(&mut r, other, 0, &[plane], &[1], &[fb], &[1]),
        Err(EACCES)
    );
    assert_eq!(
        commit(&mut r, f, 0, &[plane], &[1], &[key("SRC_X")], &[1]),
        Err(EINVAL)
    );
    assert_eq!(
        commit(&mut r, f, 0, &[plane], &[1], &[key("type")], &[1]),
        Err(EINVAL)
    );
    assert_eq!(
        commit(&mut r, f, 0, &[plane], &[2], &[fb, fb], &[1, 1]),
        Err(EINVAL)
    );
    assert_eq!(
        commit(&mut r, f, 0, &[plane], &[u32::MAX], &[], &[]),
        Err(EINVAL)
    );
    assert_eq!(
        commit(&mut r, f, 0, &[plane], &[1], &[fb], &[u64::MAX]),
        Err(EINVAL)
    );
    assert_eq!(
        commit(&mut r, f, 0, &[plane], &[1], &[fb], &[0x1234]),
        Err(ENOENT)
    );
    assert!(r.damage.borrow().is_empty());
    assert_eq!(device(&r, f).current, img);
    assert_eq!(
        commit(&mut r, f, 1, &[plane], &[1], &[fb], &[img as u64]),
        Ok(0)
    );
    assert_eq!(device(&r, f).events.len(), 1);
}

fn clip_blob(r: &mut Runtime, f: LinuxFile, rects: &[[i32; 4]]) -> u32 {
    let mut body = [0; 16];
    put64(&mut body, 0, rects.as_ptr() as Word);
    put(&mut body, 8, core::mem::size_of_val(rects) as u32);
    assert_eq!(ioctl(r, f, 0xbd, &mut body), Ok(0));
    get(&body, 12)
}

#[test]
fn atomic_damage_is_a_snapshot_retained_until_the_next_plane_update() {
    let mut r = runtime();
    let f = open(&mut r);
    let plane = enable(&mut r, f);
    let (handle, pitch, bytes) = buffer(&mut r, f);
    let image = fb(&mut r, f, handle, pitch);
    let source = drm::map(
        &mut r,
        1,
        0,
        bytes,
        3,
        1,
        f,
        handle as usize * LINUX_PAGE_SIZE,
    )
    .unwrap();
    modeset(&mut r, f, image);
    r.damage.borrow_mut().clear();
    let props_before = props(&mut r, f, plane);
    let key = |name: &str| props_before.iter().find(|p| p.0 == name).unwrap().1;
    let clips = key("FB_DAMAGE_CLIPS");
    let mut rects = [[1, 0, 4, 1], [63, 47, 64, 48]];
    let blob = clip_blob(&mut r, f, &rects);
    rects.fill([-1; 4]);
    unsafe {
        std::ptr::write_bytes(source as *mut u8, 0xa1, bytes);
    }
    assert_eq!(
        commit(&mut r, f, 0x100, &[plane], &[1], &[clips], &[blob as u64]),
        Ok(0)
    );
    assert!(r.damage.borrow().is_empty());
    assert!(r.framebuffer.iter().all(|b| *b == 0));
    assert_eq!(
        commit(&mut r, f, 1, &[plane], &[1], &[clips], &[blob as u64]),
        Ok(0)
    );
    assert_eq!(device(&r, f).events.len(), 1);
    assert_eq!(&*r.damage.borrow(), &[[1, 0, 3, 1], [63, 47, 1, 1]]);
    for (i, byte) in r.framebuffer.iter().enumerate() {
        assert_eq!(
            *byte,
            if (4..16).contains(&i) || i >= bytes - 4 {
                0xa1
            } else {
                0
            }
        );
    }
    assert_eq!(ioctl(&mut r, f, 0xbe, &mut blob.to_le_bytes()), Ok(0));
    assert!(props(&mut r, f, plane)
        .iter()
        .any(|p| p.1 == clips && p.2 == blob as u64));
    let mut snapshot = [[0i32; 4]; 2];
    let mut query = [0; 16];
    put(&mut query, 0, blob);
    put(&mut query, 4, 32);
    put64(&mut query, 8, snapshot.as_mut_ptr() as Word);
    assert_eq!(ioctl(&mut r, f, 0xac, &mut query), Ok(0));
    assert_eq!(snapshot, [[1, 0, 4, 1], [63, 47, 64, 48]]);
    assert_eq!(
        commit(
            &mut r,
            f,
            0,
            &[plane],
            &[1],
            &[key("FB_ID")],
            &[image as u64]
        ),
        Ok(0)
    );
    assert!(r.framebuffer.iter().all(|b| *b == 0xa1));
    assert_eq!(ioctl(&mut r, f, 0xac, &mut query), Err(ENOENT));
    assert!(props(&mut r, f, plane)
        .iter()
        .any(|p| p.1 == clips && p.2 == 0));
}

#[test]
fn atomic_damage_validates_every_clip_before_flipping_and_repairs_after_failure_or_master_change() {
    let mut r = runtime();
    let f = open(&mut r);
    let plane = enable(&mut r, f);
    let mut make_fb = || {
        let (handle, pitch, _) = buffer(&mut r, f);
        fb(&mut r, f, handle, pitch)
    };
    let first = make_fb();
    let second = make_fb();
    modeset(&mut r, f, first);
    r.damage.borrow_mut().clear();
    let properties = props(&mut r, f, plane);
    let key = |name: &str| properties.iter().find(|p| p.0 == name).unwrap().1;
    let flip = |r: &mut Runtime, blob: u32| {
        commit(
            r,
            f,
            1,
            &[plane],
            &[2],
            &[key("FB_ID"), key("FB_DAMAGE_CLIPS")],
            &[second as u64, blob as u64],
        )
    };
    for invalid in [
        [-1, 1, 2, 3],
        [1, 1, 1, 3],
        [1, 1, 65, 3],
        [1, 1, 2, 49],
        [1, 2, 2, 1],
    ] {
        let id = clip_blob(&mut r, f, &[[0, 0, 1, 1], invalid]);
        assert_eq!(flip(&mut r, id), Err(EINVAL));
    }
    assert_eq!(flip(&mut r, 1 << 31), Err(EINVAL));
    assert_eq!(flip(&mut r, 123), Err(ENOENT));
    let id = clip_blob(&mut r, f, &[[0, 0, 1, 1], [0, 47, 1, 48]]);
    let mut malformed = [0; 16];
    for size in [0, 15, 4097, 4112] {
        put(&mut malformed, 8, size);
        assert_eq!(ioctl(&mut r, f, 0xbd, &mut malformed), Err(EINVAL));
    }
    assert!(r.damage.borrow().is_empty());
    r.page_calls = 0;
    r.page_fail_at = Some(2);
    assert_eq!(flip(&mut r, id), Err(EIO));
    assert_eq!(device(&r, f).current, first);
    assert!(r.damage.borrow().is_empty());
    assert!(device(&r, f).events.is_empty());
    r.page_fail_at = None;
    assert_eq!(flip(&mut r, id), Ok(0));
    assert_eq!(&*r.damage.borrow(), &[[0, 0, 64, 48]]);
    r.damage.borrow_mut().clear();
    assert_eq!(flip(&mut r, id), Ok(0));
    assert_eq!(&*r.damage.borrow(), &[[0, 0, 1, 1], [0, 47, 1, 1]]);
    r.damage.borrow_mut().clear();
    assert_eq!(ioctl(&mut r, f, 0x1f, &mut []), Ok(0));
    assert_eq!(ioctl(&mut r, f, 0x1e, &mut []), Ok(0));
    assert_eq!(flip(&mut r, id), Ok(0));
    assert_eq!(&*r.damage.borrow(), &[[0, 0, 64, 48]]);
}

#[test]
fn overlapping_damage_cannot_multiply_one_frame_of_copy_work() {
    let mut r = runtime();
    let f = open(&mut r);
    let plane = enable(&mut r, f);
    let (handle, pitch, _) = buffer(&mut r, f);
    let image = fb(&mut r, f, handle, pitch);
    modeset(&mut r, f, image);
    let key = props(&mut r, f, plane)
        .into_iter()
        .find(|p| p.0 == "FB_DAMAGE_CLIPS")
        .unwrap()
        .1;
    let blob = clip_blob(&mut r, f, &[[0, 0, 64, 47]; 256]);
    r.page_calls = 0;
    r.damage.borrow_mut().clear();
    assert_eq!(
        commit(&mut r, f, 0, &[plane], &[1], &[key], &[blob as u64]),
        Ok(0)
    );
    assert_eq!(r.page_calls, 3);
    assert_eq!(&*r.damage.borrow(), &[[0, 0, 64, 48]]);
}

use poll_objects::{drm::AtomicCommit, syncobj::Snapshot, virtgpu::Signal, Object};
use poll_objects::virtgpu::Fence;

fn fenced(
    r: &mut Runtime,
    file: LinuxFile,
    plane: u32,
    fb: u32,
    input: i32,
    output: &mut i32,
    flags: u32,
) -> Result<Option<AtomicCommit>, i32> {
    let cursor = props(r, file, plane);
    let property = |name: &str| cursor.iter().find(|p| p.0 == name).unwrap();
    assert_eq!(property("IN_FENCE_FD").2, u64::MAX);
    let crtc = props(r, file, 1);
    let out = crtc.iter().find(|p| p.0 == "OUT_FENCE_PTR").unwrap();
    assert_eq!(out.2, 0);
    let objects = [1u32, plane];
    let counts = [1u32, 2];
    let keys = [out.1, property("FB_ID").1, property("IN_FENCE_FD").1];
    let values = [output as *mut i32 as Word, fb as Word, input as Word];
    let mut data = [0; 56];
    put(&mut data, 0, flags);
    put(&mut data, 4, 2);
    put64(&mut data, 8, objects.as_ptr() as Word);
    put64(&mut data, 16, counts.as_ptr() as Word);
    put64(&mut data, 24, keys.as_ptr() as Word);
    put64(&mut data, 32, values.as_ptr() as Word);
    put64(&mut data, 48, 0x1ff1);
    drm::submit_commit(r, 1, file, data.as_ptr() as Word)
}

#[test]
fn fenced_flip_keeps_snapshot_after_close_and_signals_only_after_publication() {
    let mut r = runtime();
    let f = open(&mut r);
    let plane = enable(&mut r, f);
    let (handle, pitch, _) = buffer(&mut r, f);
    let image = fb(&mut r, f, handle, pitch);
    modeset(&mut r, f, image);
    r.damage.borrow_mut().clear();
    let cell = Fence::default();
    let fence = Snapshot::Single(cell.clone());
    let fd = eventfd::allocate(
        &mut r,
        1,
        LinuxFileKind::DrmFence,
        Object::DrmFence(fence.into()),
        0,
    )
    .unwrap();
    let mut result = 123;
    assert!(matches!(
        fenced(&mut r, f, plane, image, 0, &mut result, 0),
        Err(EINVAL)
    ));
    assert_eq!(result, -1);
    let before = r.files.len();
    assert!(
        fenced(&mut r, f, plane, image, fd as i32, &mut result, 0x100)
            .unwrap()
            .is_none()
    );
    assert_eq!(result, -1);
    let plan = fenced(&mut r, f, plane, image, fd as i32, &mut result, 1)
        .unwrap()
        .unwrap();
    assert_eq!(r.files.len(), before);
    assert_eq!(result, -1);
    descriptors::close_linux_fd(&mut r, 1, fd).unwrap();
    assert_eq!(drm::resume_commit(&mut r, 1, plan.clone()), Err(EBUSY));
    assert!(device(&r, f).events.is_empty());
    assert!(r.damage.borrow().is_empty());
    cell.set(Some(Signal::default()));
    drm::resume_commit(&mut r, 1, plan).unwrap();
    assert_eq!(&*r.damage.borrow(), &[[0, 0, 64, 48]]);
    let event = device(&r, f).events.front().unwrap();
    assert_eq!(get(event, 8), 0x1ff1);
    let file = r.linux_file(1, result as usize).unwrap();
    assert_eq!(file.flags, LINUX_O_CLOEXEC);
    let Some(Object::DrmFence(sync)) = r.poll_objects.get(file.resource) else {
        panic!()
    };
    let signal = sync.snapshot.signal().unwrap();
    assert_eq!(signal.status, 0);
    assert_ne!(signal.time_ns, 0);
    assert_ne!(r.readiness_changes & state::readiness::READY_DRM_SYNC, 0);
    let original = result;
    r.damage_error = true;
    assert!(matches!(
        fenced(&mut r, f, plane, image, original, &mut result, 1),
        Err(EIO)
    ));
    assert_eq!(result, -1);
    assert_eq!(r.files.last().unwrap().kind, LinuxFileKind::Empty);
    assert_eq!(device(&r, f).events.len(), 1);
}

#[test]
fn implicit_commits_wait_only_for_writers_and_stale_requests_cannot_overwrite_scanout() {
    let mut r = runtime();
    let f = open(&mut r);
    let plane = enable(&mut r, f);
    let (handle, pitch, _) = buffer(&mut r, f);
    let image = fb(&mut r, f, handle, pitch);
    modeset(&mut r, f, image);
    let view = device(&r, f).buffers[&handle].view;
    let reader = Snapshot::Single(Fence::default());
    r.poll_objects
        .dma_reservations
        .prepare(view, false, &reader)
        .unwrap()
        .publish();
    let mut out = 42;
    assert!(fenced(&mut r, f, plane, image, -1, &mut out, 0)
        .unwrap()
        .is_none());
    let ready_fd = out;
    assert!(ready_fd >= 0);
    let cell = Fence::default();
    let writer = Snapshot::Single(cell.clone());
    r.poll_objects
        .dma_reservations
        .prepare(view, true, &writer)
        .unwrap()
        .publish();
    let plan = fenced(&mut r, f, plane, image, -1, &mut out, 1)
        .unwrap()
        .unwrap();
    assert_eq!(out, -1);
    // The explicit fence selects its own dependency. This newer commit
    // advances the epoch before the pending implicit request can resume.
    let mut other_fd = -1;
    assert!(fenced(&mut r, f, plane, image, ready_fd, &mut other_fd, 0)
        .unwrap()
        .is_none());
    assert!(other_fd >= 0);
    cell.set(Some(Signal::default()));
    assert_eq!(drm::resume_commit(&mut r, 1, plan), Err(EBUSY));
    assert_eq!(out, -1);
    assert!(device(&r, f).events.is_empty());
    let failed = Snapshot::Ready(Signal {
        status: EIO,
        time_ns: 1,
    });
    r.poll_objects
        .dma_reservations
        .prepare(view, true, &failed)
        .unwrap()
        .publish();
    assert!(matches!(
        fenced(&mut r, f, plane, image, -1, &mut out, 1),
        Err(EIO)
    ));
    assert_eq!(out, -1);
    assert!(device(&r, f).events.is_empty());
}

fn nonblock_fixture(r: &mut Runtime) -> (LinuxFile, u32, u32) {
    let f = open(r);
    let plane = enable(r, f);
    let (handle, pitch, _) = buffer(r, f);
    let image = fb(r, f, handle, pitch);
    modeset(r, f, image);
    r.damage.borrow_mut().clear();
    (f, plane, image)
}

fn output_sync(r: &Runtime, fd: i32) -> Snapshot {
    let file = r.linux_file(1, fd as Word).unwrap();
    assert_eq!(file.flags, LINUX_O_CLOEXEC);
    let Some(Object::DrmFence(sync)) = r.poll_objects.get(file.resource) else {
        panic!()
    };
    sync.snapshot.clone()
}

fn pending_input(r: &mut Runtime) -> (i32, Fence) {
    let input = Fence::default();
    let fd = eventfd::allocate(
        r,
        1,
        LinuxFileKind::DrmFence,
        Object::DrmFence(Snapshot::Single(input.clone()).into()),
        0,
    )
    .unwrap();
    (fd as i32, input)
}

#[test]
fn nonblock_owns_snapshot_reserves_event_and_publishes_only_after_input() {
    let mut r = runtime();
    let (f, plane, image) = nonblock_fixture(&mut r);
    let (input, producer) = pending_input(&mut r);
    let mut out = -1;
    assert!(matches!(
        fenced(&mut r, f, plane, image, input, &mut out, 0x300),
        Err(EINVAL)
    ));
    assert!(fenced(&mut r, f, plane, image, input, &mut out, 0x201)
        .unwrap()
        .is_none());
    let sync = output_sync(&r, out);
    assert_eq!(sync.get(), None);
    let card = device(&r, f);
    let view = card.buffers[&card.framebuffers[&image].handle].view;
    let writer = r.poll_objects.dma_reservations.snapshot(view, true);
    assert_eq!(writer.get(), None);
    assert_eq!(
        r.poll_objects.dma_reservations.snapshot(view, false).get(),
        Some(0)
    );
    assert_eq!(device(&r, f).commit.as_ref().unwrap().plan.output, 0);
    assert_eq!(r.poll_objects.drm_commits, [f.resource]);
    assert_ne!(r.readiness_changes & state::readiness::READY_DRM_SYNC, 0);
    descriptors::close_linux_fd(&mut r, 1, input as Word).unwrap();
    assert!(matches!(
        fenced(&mut r, f, plane, image, -1, &mut out, 0x200),
        Err(EBUSY)
    ));
    assert_eq!(out, -1);
    assert_eq!(ioctl(&mut r, f, 0xaf, &mut image.to_le_bytes()), Err(EBUSY));
    assert_eq!(ioctl(&mut r, f, 0x1f, &mut []), Err(EBUSY));
    let mut cap = [0; 16];
    put64(&mut cap, 0, 3);
    assert_eq!(ioctl(&mut r, f, 0x0d, &mut cap), Err(EBUSY));
    drm::drain_commits(&mut r);
    assert!(r.damage.borrow().is_empty());
    assert!(device(&r, f).events.is_empty());
    assert_eq!(sync.get(), None);
    producer.set(Some(Signal::default()));
    drm::drain_commits(&mut r);
    drm::drain_commits(&mut r);
    assert!(r.poll_objects.drm_commits.is_empty());
    assert_eq!(sync.get(), Some(0));
    assert_ne!(sync.signal().unwrap().time_ns, 0);
    assert_eq!(
        writer.signal().unwrap().time_ns,
        sync.signal().unwrap().time_ns
    );
    assert_eq!(out, -1);
    assert_eq!(&*r.damage.borrow(), &[[0, 0, 64, 48]]);
    let events = &device(&r, f).events;
    assert_eq!(events.len(), 1);
    assert_eq!(get(events.front().unwrap(), 8), 0x1ff1);
    assert_eq!(ioctl(&mut r, f, 0xaf, &mut image.to_le_bytes()), Ok(0));
}

#[test]
fn final_card_close_cancels_pending_output_without_touching_a_reopened_card() {
    let mut r = runtime();
    let (f, plane, image) = nonblock_fixture(&mut r);
    let (input, producer) = pending_input(&mut r);
    let mut out = -1;
    fenced(&mut r, f, plane, image, input, &mut out, 0x201).unwrap();
    let sync = output_sync(&r, out);
    drm::release(&mut r, f); // one descriptor remains
    assert_eq!(sync.get(), None);
    r.files[0] = LinuxFile::EMPTY;
    drm::release(&mut r, f);
    assert_eq!(sync.get(), Some(EIO));
    assert!(r.poll_objects.drm_commits.is_empty());
    let replacement = open(&mut r);
    producer.set(Some(Signal::default()));
    drm::drain_commits(&mut r);
    assert_eq!(sync.get(), Some(EIO));
    assert!(r.damage.borrow().is_empty());
    assert!(device(&r, replacement).events.is_empty());
}

#[test]
fn failed_producer_or_copy_reports_error_and_releases_commit_slot() {
    let mut r = runtime();
    let (f, plane, image) = nonblock_fixture(&mut r);
    for fail_input in [true, false] {
        let (input, producer) = pending_input(&mut r);
        let mut out = -1;
        fenced(&mut r, f, plane, image, input, &mut out, 0x201).unwrap();
        r.damage_error = !fail_input;
        producer.set(Some(Signal {
            status: if fail_input { EIO } else { 0 },
            time_ns: 17,
        }));
        drm::drain_commits(&mut r);
        assert_eq!(output_sync(&r, out).get(), Some(EIO));
        assert!(device(&r, f).events.is_empty());
        assert!(r.poll_objects.drm_commits.is_empty());
    }
    let mut out = -1;
    r.damage_error = false;
    fenced(&mut r, f, plane, image, -1, &mut out, 0x200).unwrap();
    assert_eq!(output_sync(&r, out).get(), None);
    drm::drain_commits(&mut r);
    assert_eq!(output_sync(&r, out).get(), Some(0));
    assert!(device(&r, f).events.is_empty());
}

#[test]
fn queued_flip_and_crtc_sequence_share_the_last_event_slot() {
    let mut r = runtime();
    let (f, plane, image) = nonblock_fixture(&mut r);
    let (input, producer) = pending_input(&mut r);
    let mut out = -1;
    fenced(&mut r, f, plane, image, input, &mut out, 0x201).unwrap();
    for index in 0..poll_objects::drm::EVENT_LIMIT {
        let mut seq = [0; 24];
        put(&mut seq, 0, 1);
        put(&mut seq, 4, 1);
        put64(&mut seq, 8, 90);
        put64(&mut seq, 16, index);
        let result = ioctl(&mut r, f, 0x3c, &mut seq);
        if index + 1 == poll_objects::drm::EVENT_LIMIT {
            assert_eq!(result, Err(EBUSY));
        } else {
            assert_eq!(result, Ok(0));
        }
    }
    producer.set(Some(Signal::default()));
    drm::drain_commits(&mut r);
    assert_eq!(output_sync(&r, out).get(), Some(0));
    let card = device(&r, f);
    assert_eq!(
        card.pending_events() + card.events.len(),
        poll_objects::drm::EVENT_LIMIT
    );
    assert_eq!(card.events.len(), 1);
    assert!(matches!(
        fenced(&mut r, f, plane, image, -1, &mut out, 0x201),
        Err(EBUSY)
    ));
    assert_eq!(out, -1);
    assert!(r.poll_objects.drm_commits.is_empty());
}

#[test]
fn nonblock_without_output_fd_still_holds_off_implicit_writers() {
    let mut r = runtime();
    let (f, plane, image) = nonblock_fixture(&mut r);
    let card = device(&r, f);
    let view = card.buffers[&card.framebuffers[&image].handle].view;
    let id = props(&mut r, f, plane)
        .into_iter()
        .find(|(n, _, _)| n == "FB_ID")
        .unwrap()
        .1;
    let files = r.files.len();
    assert_eq!(
        commit(&mut r, f, 0x200, &[plane], &[1], &[id], &[image as u64]),
        Ok(0)
    );
    assert_eq!(r.files.len(), files);
    let next_writer = r.poll_objects.dma_reservations.snapshot(view, true);
    assert_eq!(next_writer.get(), None);
    assert_eq!(
        r.poll_objects.dma_reservations.snapshot(view, false).get(),
        Some(0)
    );
    r.readiness_changes = 0;
    drm::drain_commits(&mut r);
    assert_eq!(next_writer.get(), Some(0));
    assert!(device(&r, f).events.is_empty());
    assert_eq!(r.files.len(), files);
    assert_ne!(r.readiness_changes & state::readiness::READY_OBJECT, 0);
}
