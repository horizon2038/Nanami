use super::*;
use gpu::{resource::*, session::Session};
use honoka_api::{
    HONOKA_REQUEST_ATTACH_IMAGE as ATTACH, HONOKA_REQUEST_COMMIT_IMAGE as COMMIT,
    HONOKA_REQUEST_IMAGE_SESSION as OPEN,
};

const OWNER: Word = 43;
const DESKTOP: Word = 42;
const DESC: ImageDescriptor = ImageDescriptor {
    width: 128,
    height: 96,
    stride: 512,
    offset: 0,
    format: XRGB8888,
    modifier: LINEAR,
};

fn prepare(producer: &Session, destination: Word, desc: ImageDescriptor, color: u32) -> Word {
    let (buffer, bytes) = producer
        .buffer(desc.packed_bytes().unwrap(), BUFFER_RIGHTS)
        .unwrap();
    let mut map = producer.map(buffer, bytes).unwrap();
    unsafe {
        std::slice::from_raw_parts_mut(map.address() as *mut u32, bytes / 4).fill(color);
    }
    let image = producer.packed_image(buffer, desc).unwrap();
    let token = producer
        .export(image, destination, CPU_MAPPING)
        .unwrap()
        .token;
    producer.unmap(&mut map).unwrap();
    producer.release(image).unwrap();
    producer.release(buffer).unwrap();
    token
}

#[test]
fn owner_attaches_two_images_and_only_replacement_releases_the_front() {
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    let (destination, slots) = c.image_request(OWNER, OPEN, [id, 0, 0, 0]).unwrap();
    assert_eq!(slots, 2);
    gpu_mock::caller(OWNER);
    let mut producer = Session::open(20).unwrap();
    let from = producer.id();
    let timeline = producer.timeline(0, SYNC_RIGHTS).unwrap();
    let wait = producer.export(timeline, destination, WAIT).unwrap().token;
    let a = prepare(&producer, destination, DESC, 0x135792);
    let b = prepare(&producer, destination, DESC, 0x2468ab);
    gpu_mock::caller(DESKTOP);
    assert!(c.image_request(18, ATTACH, [id, from, a, wait]).is_err());
    assert_eq!(
        c.image_request(OWNER, ATTACH, [id, from, a, wait]).unwrap(),
        (1, 0)
    );
    assert!(c.attach_logical_framebuffer(OWNER, id).is_err());
    assert!(c
        .attach_logical_framebuffer_to_process(OWNER, id, OWNER)
        .is_err());
    assert_eq!(
        c.image_request(OWNER, ATTACH, [id, from, b, 0]).unwrap(),
        (2, 0)
    );
    assert_eq!(
        c.image_request(OWNER, COMMIT, [id, 1, 1, 0]).unwrap(),
        (0, 0)
    );
    gpu_mock::caller(OWNER);
    producer.signal(timeline, 2).unwrap();
    producer.close().unwrap();
    gpu_mock::caller(DESKTOP);
    assert_eq!(gpu_mock::live(), 2);
    assert!(c
        .image_request(OWNER, COMMIT, [id, 1, 1, 1 << 32 | 1 << 48])
        .is_err());
    assert_eq!(
        c.image_request(OWNER, COMMIT, [id, 1, 1, 0]).unwrap(),
        (1, 0)
    );
    while c.render_if_needed() {}
    let position = (140 + 30 + 12) * 800 + 120 + 4 + 12;
    assert_eq!(pixels[position] & 0xffffff, 0x135792);
    assert!(c.detach_logical_framebuffer(OWNER, id).is_err());
    assert!(c.image_request(OWNER, COMMIT, [id, 1, 2, 0]).is_err());
    assert!(c.image_request(OWNER, COMMIT, [id, 2, 1, 0]).is_err());
    assert!(c
        .image_request(OWNER, COMMIT, [id, 2, 2, u64::MAX as usize])
        .is_err());
    let rect = 10 | 10 << 16 | 6 << 32 | 6 << 48;
    assert_eq!(
        c.image_request(OWNER, COMMIT, [id, 2, 2, rect]).unwrap(),
        (2, 1)
    );
    while c.render_if_needed() {}
    assert_eq!(pixels[position] & 0xffffff, 0x2468ab);
    assert_eq!(pixels[position + 10] & 0xffffff, 0x135792);
    c.destroy_window(OWNER, id).unwrap();
    assert_eq!(gpu_mock::live(), 0);
    assert!(c.image_request(OWNER, COMMIT, [id, 1, 3, 0]).is_err());
}

#[test]
fn rejected_attachment_cannot_replace_a_legacy_window_or_leak_mappings() {
    gpu_mock::reset();
    let (mut c, _pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    let destination = c.image_request(OWNER, OPEN, [id, 0, 0, 0]).unwrap().0;
    gpu_mock::caller(OWNER);
    let mut producer = Session::open(20).unwrap();
    let bad = prepare(
        &producer,
        destination,
        ImageDescriptor { height: 95, ..DESC },
        0,
    );
    let wrong = prepare(
        &producer,
        destination,
        ImageDescriptor {
            format: XBGR8888,
            ..DESC
        },
        0,
    );
    let good = prepare(&producer, destination, DESC, 0);
    gpu_mock::caller(DESKTOP);
    for token in [bad, wrong] {
        assert!(c
            .image_request(OWNER, ATTACH, [id, producer.id(), token, 0])
            .is_err());
    }
    assert_eq!(gpu_mock::live(), 1);
    c.attach_logical_framebuffer(OWNER, id).unwrap();
    assert!(c
        .image_request(OWNER, ATTACH, [id, producer.id(), good, 0])
        .is_err());
    gpu_mock::caller(OWNER);
    producer.close().unwrap();
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn slots_with_different_pitches_sample_visible_pixels_and_omit_padding() {
    gpu_mock::reset();
    let (mut c, pixels) = setup();
    let id = c.create_window(OWNER, 120, 140, 128, 96).unwrap();
    let (destination, _) = c.image_request(OWNER, OPEN, [id, 0, 0, 0]).unwrap();
    gpu_mock::caller(OWNER);
    let mut producer = Session::open(20).unwrap();
    let source = producer.id();
    let packed = prepare(&producer, destination, DESC, 0x214365);
    let padded = ImageDescriptor { stride: 576, ..DESC };
    let (buffer, bytes) = producer.buffer(padded.mapped_bytes().unwrap(), BUFFER_RIGHTS).unwrap();
    let mut map = producer.map(buffer, bytes).unwrap();
    let values = unsafe { std::slice::from_raw_parts_mut(map.address() as *mut u32, bytes / 4) };
    values.fill(0xff00ff);
    for y in 0..96 {
        for x in 0..128 {
            values[y * 144 + x] = 0x800000 | (y * 256 + x) as u32;
        }
    }
    let image = producer.mapped_image(buffer, padded).unwrap();
    let token = producer.export(image, destination, CPU_MAPPING).unwrap().token;
    producer.unmap(&mut map).unwrap();
    gpu_mock::caller(DESKTOP);
    c.image_request(OWNER, ATTACH, [id, source, packed, 0]).unwrap();
    c.image_request(OWNER, ATTACH, [id, source, token, 0]).unwrap();
    gpu_mock::caller(OWNER);
    producer.close().unwrap();
    gpu_mock::caller(DESKTOP);
    for slot in [1, 2, 1, 2] {
        c.image_request(OWNER, COMMIT, [id, slot, 0, 0]).unwrap();
        while c.render_if_needed() {}
        for y in 0..96 {
            for x in 0..128 {
                let expected = if slot == 1 { 0x214365 } else { 0x800000 | (y * 256 + x) as u32 };
                assert_eq!(pixels[(170+y)*800 + 124+x] & 0xffffff, expected, "slot {slot} x={x} y={y}");
            }
        }
    }
    c.destroy_window(OWNER, id).unwrap();
    assert_eq!(gpu_mock::live(), 0);
}
