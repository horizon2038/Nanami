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
                "type" => continue,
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
    for (flags, expected) in [(0, Err(EINVAL)), (0x501, Err(EINVAL)), (0x500, Ok(0))] {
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
