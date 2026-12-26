//! Virtual vertical blanking, phase locked to the session framebuffer clock.
//! Nothing polls the CRTC when no application has queued an event.
use super::*;

const RELATIVE: u32 = 1;
const NEXT_ON_MISS: u32 = 2;

pub(super) fn current(runtime: &Runtime) -> Word {
    (runtime.monotonic_ticks as u128 * ALTER_FB_PRESENT_HZ as u128
        / runtime.monotonic_tick_hz.max(1) as u128)
        .min(Word::MAX as u128) as Word
}

fn time_ns(frame: Word) -> Result<Word, i32> {
    let ns = frame as u128 * 1_000_000_000 / ALTER_FB_PRESENT_HZ as u128;
    i64::try_from(ns)
        .map(|value| value as Word)
        .map_err(|_| EINVAL)
}

pub(super) fn reserve(device: &mut Device) -> Result<(), i32> {
    let pending = device.pending_events();
    if device.events.len() + pending >= EVENT_LIMIT {
        return Err(EBUSY);
    }
    // No allocation or event loss in the timer callback.
    device.events.try_reserve(pending + 1).map_err(|_| ENOMEM)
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
    let file = device(runtime, id)?;
    // The master owns the framebuffer. Another description of this
    // session can listen to the same clock without acquiring master.
    let active = file.current != 0 || (!file.master && runtime.poll_objects.iter().any(|(_, obj)| {
        matches!(obj, Object::Drm(other) if other.master && other.session == file.session && other.current != 0)
    }));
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
    reserve(device_mut(runtime, id)?)?;
    if target == now {
        output(runtime, pid, address, data)?;
        device_mut(runtime, id)?.events.push_back(event);
        runtime.readiness_changes |= crate::state::readiness::READY_OBJECT;
    } else {
        let tick = (target as u128 * runtime.monotonic_tick_hz as u128)
            .div_ceil(ALTER_FB_PRESENT_HZ as u128);
        let deadline = Word::try_from(tick).map_err(|_| EINVAL)?;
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
    }
    Ok(0)
}
