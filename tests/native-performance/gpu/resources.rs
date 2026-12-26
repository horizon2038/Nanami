use super::{
    client::{resource::*, session::*},
    mock, RequestError, Word,
};
use std::cell::RefCell;

thread_local! {
    static SUBSCRIBED: RefCell<Vec<(Word, Word, Word)>> = const { RefCell::new(Vec::new()) };
    static NOTIFIED: RefCell<Vec<Word>> = const { RefCell::new(Vec::new()) };
}

pub fn request_notification_port_copy(
    pid: Word,
    source: Word,
    slot: Word,
    badge: Word,
) -> Result<(), RequestError> {
    assert_eq!(badge, SYNC_NOTIFICATION);
    SUBSCRIBED.with_borrow_mut(|v| v.push((pid, source, slot)));
    Ok(())
}

pub mod ipc {
    use super::*;
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn notification_notify(port: Word) -> Result<(), RequestError> {
        NOTIFIED.with_borrow_mut(|v| v.push(port));
        Ok(())
    }
}

#[test]
fn transfer_is_single_use_bound_to_target_and_pinned_until_unmap() {
    mock::reset();
    assert_eq!(features(20).unwrap(), FEATURES);
    let mut first = Session::open(20).unwrap();
    let (buf, bytes) = first.buffer(4097, BUFFER_RIGHTS).unwrap();
    assert_eq!(bytes, 8192);
    let mut producer = first.map(buf, bytes).unwrap();
    unsafe {
        (producer.address() as *mut u32).write_volatile(0x12345678);
    }
    mock::caller(43);
    let mut second = Session::open(20).unwrap();
    let mut other = Session::open(20).unwrap();
    assert!(first.release(buf).is_err());
    assert!(second.map(buf, bytes).is_err());
    mock::caller(42);
    let transfer = first.export(buf, second.id(), CPU_MAPPING).unwrap();
    first.release(buf).unwrap();
    first.unmap(&mut producer).unwrap();
    assert!(first.unmap(&mut producer).is_err());
    assert_eq!(mock::live(), 1);
    mock::caller(43);
    assert!(other.import(transfer).is_err());
    let (received, rights) = second.import(transfer).unwrap();
    assert_eq!(rights, CPU_MAPPING);
    assert_eq!(second.size(received).unwrap(), bytes);
    assert!(second.import(transfer).is_err());
    assert!(second.export(received, other.id(), READ).is_err());
    assert!(second.map(received, 4096).is_err());
    let mut mapping = second.map(received, bytes).unwrap();
    mock::caller(42);
    first.close().unwrap();
    mock::caller(43);
    second.release(received).unwrap();
    assert!(second.close().is_err());
    assert!(other.unmap(&mut mapping).is_err());
    assert_eq!(
        unsafe { (mapping.address() as *const u32).read_volatile() },
        0x12345678
    );
    second.unmap(&mut mapping).unwrap();
    assert_eq!(mock::live(), 0);
    second.close().unwrap();
    other.close().unwrap();
}

#[test]
fn images_validate_plane_bounds_and_never_widen_read_only_grants() {
    mock::reset();
    let mut owner = Session::open(20).unwrap();
    let mut peer = Session::open(20).unwrap();
    let (buf, bytes) = owner.buffer(4096, BUFFER_RIGHTS).unwrap();
    let (read_only, _) = peer
        .import(owner.export(buf, peer.id(), READ | MAP | SHARE).unwrap())
        .unwrap();
    assert!(peer.map(read_only, bytes).is_err());
    assert!(peer.export(read_only, owner.id(), WRITE).is_err());
    let layout = ImageDescriptor {
        width: 15,
        height: 64,
        stride: 64,
        offset: 4,
        format: XRGB8888,
        modifier: LINEAR,
    };
    for invalid in [
        ImageDescriptor {
            offset: 8,
            ..layout
        },
        ImageDescriptor {
            stride: 56,
            ..layout
        },
        ImageDescriptor {
            stride: u32::MAX - 3,
            ..layout
        },
        ImageDescriptor {
            offset: 1,
            ..layout
        },
        ImageDescriptor {
            height: 0,
            ..layout
        },
        ImageDescriptor {
            format: 0,
            ..layout
        },
        ImageDescriptor {
            modifier: u64::MAX,
            ..layout
        },
    ] {
        assert!(peer.image(read_only, invalid).is_err());
    }
    for format in [XRGB8888, XBGR8888, ARGB8888] {
        let desc = ImageDescriptor { format, ..layout };
        let image = peer.image(read_only, desc).unwrap();
        assert_eq!(peer.layout(image).unwrap(), desc);
        assert_eq!(peer.query(image).unwrap(), (LINEAR_IMAGE, READ | SHARE));
        assert!(peer.image(image, desc).is_err());
        assert!(peer.map(image, bytes).is_err());
        assert!(peer.export(image, owner.id(), MAP).is_err());
    }
    owner.close().unwrap();
    peer.release(read_only).unwrap();
    assert_eq!(mock::live(), 1);
    peer.close().unwrap();
    assert_eq!(mock::live(), 0);
}

#[test]
fn timeline_arms_before_reply_wakes_only_ready_waiters_and_cancels() {
    mock::reset();
    SUBSCRIBED.with_borrow_mut(Vec::clear);
    NOTIFIED.with_borrow_mut(Vec::clear);
    let producer = Session::open(20).unwrap();
    let timeline = producer.timeline(3, SYNC_RIGHTS).unwrap();
    assert!(producer.signal(timeline, 3).is_err());
    let a = Session::open(20).unwrap();
    let b = Session::open(20).unwrap();
    let (first, _) = a
        .import(producer.export(timeline, a.id(), WAIT).unwrap())
        .unwrap();
    let (second, _) = b
        .import(producer.export(timeline, b.id(), WAIT).unwrap())
        .unwrap();
    assert!(a.signal(first, 4).is_err());
    assert!(a.arm(first, 3, 17).unwrap());
    assert!(!a.arm(first, 4, 17).unwrap());
    assert!(a.arm(first, 4, 19).is_err());
    assert!(!b.arm(second, 6, 18).unwrap());
    let subscribed = SUBSCRIBED.with_borrow(|v| v.clone());
    assert_eq!(subscribed.len(), 2);
    assert_ne!(subscribed[0].2, subscribed[1].2);
    producer.signal(timeline, 5).unwrap();
    assert_eq!(a.value(first).unwrap(), 5);
    assert!(b.cancel(second, 19).is_err());
    b.cancel(second, 18).unwrap();
    producer.signal(timeline, 6).unwrap();
    NOTIFIED.with_borrow(|v| assert_eq!(v, &[subscribed[0].2]));
    assert!(!b.arm(second, 7, 18).unwrap());
    b.release(second).unwrap();
    producer.signal(timeline, Word::MAX).unwrap();
    assert!(producer.signal(timeline, 0).is_err());
    NOTIFIED.with_borrow(|v| assert_eq!(v.len(), 1));
}

#[test]
fn session_reuse_revokes_escrow_and_stale_names() {
    mock::reset();
    let source = Session::open(20).unwrap();
    let mut target = Session::open(20).unwrap();
    let (handle, _) = source.buffer(1, BUFFER_RIGHTS).unwrap();
    let ticket = source.export(handle, target.id(), READ).unwrap();
    source.release(handle).unwrap();
    assert_eq!(mock::live(), 1);
    let old = target.id();
    target.close().unwrap();
    assert_eq!(mock::live(), 0);
    let fresh = Session::open(20).unwrap();
    assert_ne!(old, fresh.id());
    assert!(fresh.import(ticket).is_err());
    let (next, _) = source.buffer(4096, BUFFER_RIGHTS).unwrap();
    assert_ne!(next, handle);
    assert!(source.query(handle).is_err());
    assert!(source.release(ticket.token).is_err());
    assert!(source.export(next, old, READ).is_err());
    assert!(source.buffer(Word::MAX, BUFFER_RIGHTS).is_err());
    assert!(source.buffer(4096, BUFFER_RIGHTS | SIGNAL).is_err());
    assert!(source.buffer(64 * 1024 * 1024, BUFFER_RIGHTS).is_err());
    assert_eq!(mock::live(), 1);
}

#[test]
fn pressure_only_recovers_confirmed_dead_sessions() {
    mock::reset();
    for pid in 1..=16 {
        mock::caller(pid);
        let client = Session::open(20).unwrap();
        client.buffer(4096, BUFFER_RIGHTS).unwrap();
    }
    mock::caller(17);
    assert!(Session::open(20).is_err());
    assert_eq!(mock::live(), 16);
    mock::FAKE.with_borrow_mut(|fake| fake.dead_owners.extend([2, 4, 10]));
    let mut fresh = Session::open(20).unwrap();
    assert_eq!(mock::live(), 13);
    fresh.close().unwrap();
}

#[test]
fn failed_import_leaves_escrow_available() {
    mock::reset();
    let sender = Session::open(20).unwrap();
    mock::caller(43);
    let mut receiver = Session::open(20).unwrap();
    let mut entries = Vec::new();
    for _ in 0..64 {
        entries.push(receiver.timeline(0, SIGNAL).unwrap());
    }
    assert!(receiver.timeline(0, SIGNAL).is_err());
    mock::caller(42);
    let (buf, _) = sender.buffer(4096, BUFFER_RIGHTS).unwrap();
    let ticket = sender.export(buf, receiver.id(), READ).unwrap();
    sender.release(buf).unwrap();
    mock::caller(43);
    assert!(receiver.import(ticket).is_err());
    receiver.release(entries[0]).unwrap();
    assert!(receiver.import(ticket).is_ok());
    assert!(receiver.value(entries[0]).is_err());
    receiver.close().unwrap();
    assert_eq!(mock::live(), 0);
}

#[test]
fn packed_image_import_checks_full_allocation_owner_and_mapping_grant() {
    mock::reset();
    let mut producer = Session::open(20).unwrap();
    let (buffer, bytes) = producer.buffer(32 * 33 * 4, BUFFER_RIGHTS).unwrap();
    let desc = ImageDescriptor {
        width: 32,
        height: 33,
        stride: 128,
        offset: 0,
        format: XRGB8888,
        modifier: LINEAR,
    };
    for invalid in [
        ImageDescriptor { offset: 4, ..desc },
        ImageDescriptor {
            stride: 132,
            ..desc
        },
        ImageDescriptor { height: 32, ..desc },
    ] {
        assert!(producer.packed_image(buffer, invalid).is_err());
    }
    let (ro, _) = producer.buffer(bytes, READ | SHARE).unwrap();
    assert!(producer.packed_image(ro, desc).is_err());
    let image = producer.packed_image(buffer, desc).unwrap();
    assert_eq!(producer.layout(image).unwrap(), desc);
    mock::caller(43);
    let mut compositor = Session::open(20).unwrap();
    mock::caller(42);
    let full = producer
        .export(image, compositor.id(), CPU_MAPPING)
        .unwrap();
    let reduced = producer.export(image, compositor.id(), READ).unwrap();
    producer.release(image).unwrap();
    producer.release(buffer).unwrap();
    mock::caller(43);
    assert!(compositor.import_from(full, 0).is_err());
    assert!(compositor.import_from(full, 41).is_err());
    let (received, rights) = compositor.import_from(full, 42).unwrap();
    assert_eq!(rights, CPU_MAPPING);
    assert!(compositor.import_from(full, 42).is_err());
    let (readonly, _) = compositor.import_from(reduced, 42).unwrap();
    assert!(compositor.map(readonly, bytes).is_err());
    let mut mapping = compositor.map(received, bytes).unwrap();
    compositor.release(received).unwrap();
    compositor.release(readonly).unwrap();
    mock::caller(42);
    producer.close().unwrap();
    mock::caller(43);
    assert_eq!(mock::live(), 1);
    compositor.unmap(&mut mapping).unwrap();
    compositor.close().unwrap();
    assert_eq!(mock::live(), 0);
}

#[test]
fn mapped_images_require_a_dedicated_complete_allocation_and_full_mapping_rights() {
    mock::reset();
    let mut session = Session::open(20).unwrap();
    let desc = ImageDescriptor {
        width: 63, height: 16, stride: 256, offset: 0, format: XRGB8888, modifier: LINEAR,
    };
    assert_eq!(desc.packed_bytes(), None);
    assert_eq!(desc.mapped_bytes(), Some(4096));
    let (exact, _) = session.buffer(4096, BUFFER_RIGHTS).unwrap();
    let (oversize, _) = session.buffer(8192, BUFFER_RIGHTS).unwrap();
    let (ro, _) = session.buffer(4096, READ | SHARE).unwrap();
    assert!(session.mapped_image(oversize, desc).is_err());
    assert!(session.mapped_image(ro, desc).is_err());
    assert!(session.mapped_image(exact, ImageDescriptor { offset: 4, ..desc }).is_err());
    assert!(session.packed_image(exact, desc).is_err());
    let view = session.image(exact, desc).unwrap();
    assert!(session.map(view, 4096).is_err());
    let mapped = session.mapped_image(exact, desc).unwrap();
    assert_eq!(session.layout(mapped).unwrap(), desc);
    let mut map = session.map(mapped, 4096).unwrap();
    session.unmap(&mut map).unwrap();
    session.close().unwrap();
    assert_eq!(mock::live(), 0);
}
