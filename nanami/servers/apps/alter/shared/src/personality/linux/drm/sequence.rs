//! Virtual vertical blanking, phase locked to the session framebuffer clock.
//! Nothing polls the CRTC when no application has queued an event.
use super::*;
use drm_refresh::{current, time_ns};

const RELATIVE: u32 = 1;
const NEXT_ON_MISS: u32 = 2;

pub(super) fn reserve(device: &mut Device) -> Result<(), i32> {
    let reserved = device.commit.as_ref().is_some_and(|c| c.plan.cookie.is_some());
    let pending = device.pending_events() + usize::from(reserved);
    if device.events.len() + pending >= EVENT_LIMIT {
        return Err(EBUSY);
    }
    // No allocation or event loss in the timer callback.
    device.events.try_reserve(pending + 1).map_err(|_| ENOMEM)
}

fn active(runtime: &Runtime, id: Word) -> Result<bool, i32> {
    let file = device(runtime, id)?;
    // The master owns the framebuffer. Another description of this
    // session can listen to the same clock without acquiring master.
    let active = file.current != 0 || (!file.master && runtime.poll_objects.iter().any(|(_, obj)| {
        matches!(obj, Object::Drm(other) if other.master && other.session == file.session && other.current != 0)
    }));
    Ok(active)
}

pub(super) fn ioctl(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    number: Word,
    address: Word,
    data: &mut [u8],
) -> Result<Word, i32> {
    if get32(data, 0) != CRTC {
        return Err(ENOENT);
    }
    let active = active(runtime, id)?;
    refresh_clock(runtime)?;
    let now = current(runtime);
    if number == 0x3b {
        put32(data, 4, u32::from(active));
        put64(data, 8, now);
        put64(data, 16, time_ns(now)?);
        output(runtime, pid, address, data)?;
        return Ok(0);
    }

    let flags = get32(data, 4);
    if !active || flags & !(RELATIVE | NEXT_ON_MISS) != 0 {
        return Err(EINVAL);
    }
    let mut target = get64(data, 8);
    if flags & RELATIVE != 0 {
        target = now.checked_add(target).ok_or(EINVAL)?;
    }
    if target <= now {
        target = now
            .checked_add(Word::from(flags & NEXT_ON_MISS != 0))
            .ok_or(EINVAL)?;
    }
    let mut event = [0; EVENT_BYTES];
    put32(&mut event, 0, 3); // DRM_EVENT_CRTC_SEQUENCE
    put32(&mut event, 4, EVENT_BYTES as u32);
    put64(&mut event, 8, get64(data, 16));
    put64(&mut event, 16, time_ns(target)?);
    put64(&mut event, 24, target);
    put64(data, 8, target);
    queue(
        runtime,
        pid,
        id,
        address,
        data,
        event,
        (target > now).then_some(target),
    )
}

fn queue(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    address: Word,
    data: &[u8],
    event: [u8; EVENT_BYTES],
    future: Option<Word>,
) -> Result<Word, i32> {
    reserve(device_mut(runtime, id)?)?;
    if let Some(target) = future {
        let deadline = drm_refresh::deadline(runtime, target)?;
        let pos = runtime
            .poll_objects
            .schedule_drm_event(id, deadline, event)
            .ok_or(ENOMEM)?;
        if let Err(error) =
            arm_clock_timer(runtime).and_then(|_| output(runtime, pid, address, data))
        {
            runtime.poll_objects.cancel_drm_event(id, pos);
            let _ = arm_clock_timer(runtime);
            return Err(error);
        }
    } else {
        output(runtime, pid, address, data)?;
        device_mut(runtime, id)?.events.push_back(event);
        runtime.readiness_changes |= crate::state::readiness::object_readable(id);
    }
    Ok(0)
}

// Return an absolute deadline only for blocking calls. The guest request
// is copied exactly once, before the task can sleep or another thread can
// close its descriptor. The event path retains the open description.
pub(in super::super) fn wait_vblank(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    address: Word,
) -> Result<Option<Word>, i32> {
    const EVENT: u32 = 0x0400_0000;
    const NEXT: u32 = 0x1000_0000;
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if file.kind != LinuxFileKind::Drm {
        return Err(ENOTTY);
    }
    let id = file.resource;
    if device(runtime, id)?.render.is_some() {
        return Err(EACCES);
    }
    let mut data = [0; 24];
    copyin_bytes(runtime, pid, address, &mut data)?;
    let flags = get32(&data, 0);
    // CRTC index 0 only. Signal delivery and scheduled flips are unsupported.
    if flags & !(RELATIVE | EVENT | NEXT) != 0 || !active(runtime, id)? {
        return Err(EINVAL);
    }
    refresh_clock(runtime)?;
    let now = current(runtime);
    let request = get32(&data, 4);
    let ahead = if flags & RELATIVE != 0 {
        request as Word
    } else {
        // The absolute 32-bit counter wraps. Pick the closest epoch.
        (request.wrapping_sub(now as u32) as i32).max(0) as Word
    };
    let delta = if ahead == 0 && flags & NEXT != 0 {
        1
    } else {
        ahead
    };
    let target = now.checked_add(delta).ok_or(EINVAL)?;
    let micros = time_ns(target)? / 1000;
    if flags & EVENT == 0 {
        if target > now {
            return drm_refresh::deadline(runtime, target).map(Some);
        }
        drm_refresh::reply(runtime, pid, address)?;
        return Ok(None);
    }
    let mut event = [0; EVENT_BYTES];
    put32(&mut event, 0, 1); // DRM_EVENT_VBLANK
    put32(&mut event, 4, EVENT_BYTES as u32);
    put64(&mut event, 8, get64(&data, 8));
    put32(&mut event, 16, (micros / 1_000_000) as u32);
    put32(&mut event, 20, (micros % 1_000_000) as u32);
    put32(&mut event, 24, target as u32);
    put32(&mut event, 28, CRTC);
    put32(
        &mut data,
        0,
        EVENT | if ahead == 0 { 0 } else { flags & NEXT },
    );
    put32(&mut data, 4, target as u32);
    queue(
        runtime,
        pid,
        id,
        address,
        &data,
        event,
        (target > now).then_some(target),
    )?;
    Ok(None)
}
