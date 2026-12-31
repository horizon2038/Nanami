//! Linux KMS transfer admission. Both APIs suspend the caller on the
//! existing readiness path when the selected PRIME window has a writer.
use super::*;
use crate::state::poll_objects::drm::{DisplayCommit, LegacyCommit, LegacyUpdate};
use alloc::rc::Rc;

pub(in super::super) fn is_display_request(request: Word) -> bool {
    request == MODE_ATOMIC || matches!(request & 0xffff, 0x64a2 | 0x64a3 | 0x64b0 | 0x64b1 | 0x64bb)
}

fn rectangle(clip: &[u8]) -> [Word; 4] {
    core::array::from_fn(|index| u16::from_le_bytes([clip[index * 2], clip[index * 2 + 1]]) as Word)
}

pub(in super::super) fn submit_display(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    request: Word,
    address: Word,
) -> Result<Option<DisplayCommit>, i32> {
    if request == MODE_ATOMIC {
        return submit_commit(runtime, pid, file, address).map(|p| p.map(DisplayCommit::Atomic));
    }
    if file.kind != LinuxFileKind::Drm {
        return Err(ENOTTY);
    }
    let (number, bytes, _) = layout(request)?;
    let id = file.resource;
    let d = device(runtime, id)?;
    if d.render.is_some() {
        return Err(EACCES);
    }
    if d.commit.is_some() && !matches!(number, 0xa3 | 0xbb) {
        return Err(EBUSY);
    }
    require_master(runtime, id)?;
    let mut data = [0; CONTROL_BYTES];
    super::super::copyin_bytes(runtime, pid, address, &mut data[..bytes])?;
    let packet = &data[..bytes];
    let mut inline = [0u8; 8 * 8];
    let mut large;
    let mut clips: &[u8] = &[];
    let (update, fb) = match number {
        0xa2 => {
            if get32(packet, 12) != CRTC || get32(packet, 20) != 0 || get32(packet, 24) != 0 {
                return Err(EINVAL);
            }
            if get32(packet, 32) == 0 {
                cursor::disable(runtime, id)?;
                let d = device_mut(runtime, id)?;
                d.current = 0;
                atomic::reset_mode(d);
                output(runtime, pid, address, packet)?;
                return Ok(None);
            }
            if get32(packet, 8) != 1 || packet[36..60] != mode(runtime, id)?[..24] {
                return Err(EINVAL);
            }
            let mut connector = [0; 4];
            super::super::copyin_bytes(runtime, pid, get64(packet, 0), &mut connector)?;
            if u32::from_le_bytes(connector) != CONNECTOR {
                return Err(EINVAL);
            }
            (LegacyUpdate::SetCrtc, get32(packet, 16))
        }
        0xa3 | 0xbb => {
            let handle = cursor::validate(packet)?;
            if handle == 0 {
                cursor::update(runtime, id, packet)?;
                output(runtime, pid, address, packet)?;
                return Ok(None);
            }
            (LegacyUpdate::Cursor, 0)
        }
        0xb0 => {
            let flags = get32(packet, 8);
            if get32(packet, 0) != CRTC
                || flags & !(PAGE_FLIP_EVENT | PAGE_FLIP_ASYNC) != 0
                || get32(packet, 12) != 0
                || device(runtime, id)?.current == 0
            {
                return Err(EINVAL);
            }
            // The virtual CRTC publishes as soon as the writer is done.
            // ASYNC needs no vblank wait and still goes through the same
            // reservation, publication and event accounting below.
            let cookie = (flags & PAGE_FLIP_EVENT != 0).then(|| get64(packet, 16));
            (LegacyUpdate::Flip(cookie), get32(packet, 4))
        }
        0xb1 => {
            let fb = get32(packet, 0);
            let count = get32(packet, 12) as usize;
            if get32(packet, 4) != 0 || count > CLIP_LIMIT {
                return Err(EINVAL);
            }
            let session = graphics_session(runtime, device(runtime, id)?.session)?;
            if count != 0 {
                // Small immediate damage updates require no heap allocation.
                let size = count * 8;
                let bytes = if size <= inline.len() {
                    &mut inline[..size]
                } else {
                    large = alloc::vec![0; size];
                    large.as_mut_slice()
                };
                io_stage!(runtime, @body crate::common::scope_io::IoPhase::DrmClips, {
                    super::super::copyin_bytes(runtime, pid, get64(packet, 16), bytes)?;
                    for clip in bytes.chunks_exact(8) {
                        let [x1, y1, x2, y2] = rectangle(clip);
                        if x1 > x2 || y1 > y2 || x2 > session.width || y2 > session.height {
                            return Err(EINVAL);
                        }
                    }
                    Ok::<(), i32>(())
                })?;
                clips = bytes;
            }
            let d = device(runtime, id)?;
            if !d.framebuffers.contains_key(&fb) {
                return Err(ENOENT);
            }
            if d.current != fb {
                output(runtime, pid, address, packet)?;
                return Ok(None);
            }
            (LegacyUpdate::Dirty, fb)
        }
        _ => return Err(ENOTTY),
    };

    let d = device(runtime, id)?;
    let view = if matches!(update, LegacyUpdate::Cursor) {
        cursor::view(d, packet)?
    } else {
        let handle = d.framebuffers.get(&fb).ok_or(ENOENT)?.handle;
        d.buffers.get(&handle).ok_or(ENOENT)?.view
    };
    let input = runtime.poll_objects.dma_reservations.snapshot(view, false);
    match input.get() {
        None => {
            return Ok(Some(DisplayCommit::Legacy(LegacyCommit {
                device: id,
                epoch: d.scanout_epoch,
                input,
                update,
                fb,
                address,
                packet: Rc::from(packet),
                clips: (!clips.is_empty()).then(|| Rc::from(clips)),
            })))
        }
        Some(0) => {}
        Some(error) => return Err(error),
    }
    publish(runtime, id, update, fb, clips, packet)?;
    output(runtime, pid, address, packet)?;
    Ok(None)
}

fn publish(
    r: &mut Runtime,
    id: Word,
    update: LegacyUpdate,
    fb: u32,
    clips: &[u8],
    packet: &[u8],
) -> Result<(), i32> {
    match update {
        LegacyUpdate::Cursor => cursor::update(r, id, packet)?,
        LegacyUpdate::SetCrtc => {
            present(r, id, fb)?;
            atomic::reset_mode(device_mut(r, id)?);
        }
        LegacyUpdate::Flip(cookie) => {
            flip(r, id, fb, cookie, None)?;
            if let Some(blobs) = device_mut(r, id)?.blobs.as_mut() {
                blobs.damage = None;
            }
        }
        LegacyUpdate::Dirty if clips.is_empty() => present(r, id, fb)?,
        LegacyUpdate::Dirty => {
            let areas = clips
                .chunks_exact(8)
                .map(rectangle)
                .filter(|[x1, y1, x2, y2]| x1 < x2 && y1 < y2);
            if areas.clone().next().is_some() {
                present_regions(r, id, fb, areas)?;
            }
        }
    }
    Ok(())
}

pub(in super::super) fn resume_display(
    r: &mut Runtime,
    pid: Word,
    plan: DisplayCommit,
) -> Result<(), i32> {
    let plan = match plan {
        DisplayCommit::Atomic(plan) => return resume_commit(r, pid, plan),
        DisplayCommit::Legacy(plan) => plan,
    };
    let id = plan.device;
    require_master(r, id)?;
    let d = device(r, id)?;
    let cursor = matches!(plan.update, LegacyUpdate::Cursor);
    if (!cursor && d.commit.is_some()) || d.scanout_epoch != plan.epoch {
        return Err(EBUSY);
    }
    if !cursor && !d.framebuffers.contains_key(&plan.fb) {
        return Err(ENOENT);
    }
    match plan.input.get() {
        Some(0) => {}
        Some(error) => return Err(error),
        None => return Err(EBUSY),
    }
    publish(
        r,
        id,
        plan.update,
        plan.fb,
        plan.clips.as_deref().unwrap_or_default(),
        &plan.packet,
    )?;
    output(r, pid, plan.address, &plan.packet)
}
