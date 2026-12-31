use super::*;
use poll_objects::{
    syncobj::Snapshot,
    virtgpu::{Fence, Signal},
};

fn pending(r: &mut Runtime) -> (LinuxFile, u32, Fence) {
    let f = open(r);
    let (handle, pitch, _) = buffer(r, f);
    let image = fb(r, f, handle, pitch);
    modeset(r, f, image);
    r.damage.borrow_mut().clear();
    let view = r.poll_objects.drm_mut(f.resource).unwrap().buffers[&handle].view;
    let writer = Fence::default();
    r.poll_objects
        .dma_reservations
        .prepare(view, true, &Snapshot::Single(writer.clone()))
        .unwrap()
        .publish();
    (f, image, writer)
}

#[test]
fn dirty_retains_coordinates_and_rechecks_the_original_writer() {
    let mut r = runtime();
    let (f, image, writer) = pending(&mut r);
    let mut clip = [2u16, 3, 7, 5];
    let mut packet = [0; 24];
    put(&mut packet, 0, image);
    put(&mut packet, 12, 1);
    put64(&mut packet, 16, clip.as_mut_ptr() as Word);
    let plan = drm::submit_display(&mut r, 1, f, 0xc01864b1, packet.as_mut_ptr() as Word)
        .unwrap()
        .unwrap();
    assert_eq!(plan.input().get(), None);
    clip.fill(0);
    packet.fill(0);
    assert_eq!(drm::resume_display(&mut r, 1, plan.clone()), Err(EBUSY));
    assert!(r.damage.borrow().is_empty());
    writer.set(Some(Signal::default()));
    drm::resume_display(&mut r, 1, plan).unwrap();
    assert_eq!(&*r.damage.borrow(), &[[2, 3, 5, 2]]);
    assert_eq!(get(&packet, 0), image);
    assert_eq!(clip, [0; 4]);
}

#[test]
fn async_flip_waits_for_its_writer_and_only_reports_requested_events() {
    for flags in [2, 3] {
        let mut r = runtime();
        let (f, image, writer) = pending(&mut r);
        let mut packet = [0; 24];
        put(&mut packet, 0, 1);
        put(&mut packet, 4, image);
        put(&mut packet, 8, flags);
        put64(&mut packet, 16, 0x1234_abcd);
        let plan = drm::submit_display(&mut r, 1, f, 0xc01864b0, packet.as_mut_ptr() as Word)
            .unwrap()
            .unwrap();
        assert_eq!(drm::resume_display(&mut r, 1, plan.clone()), Err(EBUSY));
        assert!(r.damage.borrow().is_empty());
        assert!(!drm::ready(&r, f.resource));
        packet.fill(0);
        writer.set(Some(Signal::default()));
        drm::resume_display(&mut r, 1, plan).unwrap();
        assert_eq!(r.damage.borrow().len(), 1);
        if flags == 3 {
            let mut event = [0; 32];
            assert_eq!(drm::read(&mut r, 1, f, event.as_mut_ptr() as Word, 32), Ok(32));
            assert_eq!((get(&event, 0), get(&event, 8)), (2, 0x1234_abcd));
        }
        assert!(!drm::ready(&r, f.resource));
    }
}

#[test]
fn async_flip_still_needs_a_live_crtc_and_rejects_target_flags() {
    let mut r = runtime();
    let f = open(&mut r);
    let (handle, pitch, _) = buffer(&mut r, f);
    let image = fb(&mut r, f, handle, pitch);
    let mut packet = [0; 24];
    put(&mut packet, 0, 1);
    put(&mut packet, 4, image);
    put(&mut packet, 8, 3);
    assert_eq!(ioctl(&mut r, f, 0xb0, &mut packet), Err(EINVAL));
    modeset(&mut r, f, image);
    for (flags, reserved) in [(3, 1), (6, 0), (10, 0), (0x12, 0)] {
        put(&mut packet, 8, flags);
        put(&mut packet, 12, reserved);
        assert_eq!(ioctl(&mut r, f, 0xb0, &mut packet), Err(EINVAL));
        assert!(!drm::ready(&r, f.resource));
    }
}

#[test]
fn flip_reports_no_event_on_writer_failure_or_intervening_modeset() {
    for fail in [true, false] {
        let mut r = runtime();
        let (f, image, writer) = pending(&mut r);
        let mut packet = [0; 24];
        put(&mut packet, 0, 1);
        put(&mut packet, 4, image);
        put(&mut packet, 8, 1);
        put64(&mut packet, 16, 0xfeed);
        let plan = drm::submit_display(&mut r, 1, f, 0xc01864b0, packet.as_mut_ptr() as Word)
            .unwrap()
            .unwrap();
        if !fail {
            let mut disable = [0; 104];
            put(&mut disable, 12, 1);
            assert_eq!(ioctl(&mut r, f, 0xa2, &mut disable), Ok(0));
        }
        writer.set(Some(Signal {
            status: if fail { EIO } else { 0 },
            time_ns: 5,
        }));
        assert_eq!(
            drm::resume_display(&mut r, 1, plan),
            Err(if fail { EIO } else { EBUSY })
        );
        assert!(r.damage.borrow().is_empty());
        assert!(!drm::ready(&r, f.resource));
    }
}

#[test]
fn validated_modeset_does_not_reread_connector_or_rebind_a_removed_fb() {
    for remove in [false, true] {
        let mut r = runtime();
        let (f, image, writer) = pending(&mut r);
        let mut connector = [0; 80];
        put(&mut connector, 48, 3);
        let mut packet = [0; 104];
        put64(&mut connector, 8, packet[36..].as_mut_ptr() as Word);
        put(&mut connector, 32, 1);
        ioctl(&mut r, f, 0xa7, &mut connector).unwrap();
        let mut target = [3u32];
        put64(&mut packet, 0, target.as_mut_ptr() as Word);
        for (offset, value) in [(8, 1), (12, 1), (16, image), (32, 1)] {
            put(&mut packet, offset, value);
        }
        let plan = drm::submit_display(&mut r, 1, f, 0xc06864a2, packet.as_mut_ptr() as Word)
            .unwrap()
            .unwrap();
        packet.fill(0);
        target.fill(0);
        if remove {
            ioctl(&mut r, f, 0xaf, &mut image.to_le_bytes()).unwrap();
        }
        writer.set(Some(Signal::default()));
        let result = drm::resume_display(&mut r, 1, plan);
        if remove {
            assert_eq!(result, Err(EBUSY));
            assert!(r.damage.borrow().is_empty());
        } else {
            assert_eq!(result, Ok(()));
            assert_eq!(get(&packet, 16), image);
            assert_eq!(&*r.damage.borrow(), &[[0, 0, 64, 48]]);
        }
        assert_eq!(target, [0]);
    }
}
