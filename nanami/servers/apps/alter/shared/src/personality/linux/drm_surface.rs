//! DRM owns a supervisor-local Honoka surface. Dumb-buffer pages are already
//! shared with the guest: copying them needs neither Alpha RPCs nor fbdev scans.
use super::*;
use core::sync::atomic::{AtomicUsize, Ordering};

pub(super) fn ensure(runtime: &mut Runtime, id: Word) -> Result<Word, i32> {
    let session = graphics_session(runtime, id)?;
    if session.damage_queue != 0 {
        return Ok(session.framebuffer);
    }
    if session.guest_framebuffer != 0 {
        return Err(EBUSY);
    }
    let (base, bytes) =
        honoka::honoka_attach_logical_framebuffer(session.honoka_port, session.window_id)
            .map_err(map_request_error)?;
    if base == 0 || bytes != honoka::HONOKA_DAMAGE_QUEUE_BYTES + session.framebuffer_bytes {
        if base != 0 && bytes != 0 {
            let _ = nanami_runtime::request_mapping_release(base, bytes);
        }
        // Queue-backed surfaces belong to the window until it is destroyed;
        // Honoka's fbdev-only detach operation does not apply here.
        return Err(EIO);
    }
    let session = &mut runtime.graphics[id as usize - 1];
    session.damage_queue = base;
    session.framebuffer = base + honoka::HONOKA_DAMAGE_QUEUE_BYTES;
    Ok(session.framebuffer)
}

pub(super) fn damage(
    runtime: &Runtime,
    id: Word,
    x: Word,
    y: Word,
    width: Word,
    height: Word,
) -> Result<(), i32> {
    let session = graphics_session(runtime, id)?;
    let queue = session.damage_queue as *const AtomicUsize;
    let capacity = honoka::HONOKA_DAMAGE_QUEUE_CAPACITY;
    // Only Alter produces entries. Release publishes pixels and the rectangle
    // together; Honoka's atomic consumer owns the head.
    let (head, tail) = unsafe {
        (
            (*queue.add(2)).load(Ordering::Acquire),
            (*queue.add(3)).load(Ordering::Relaxed),
        )
    };
    let next = (tail + 1) % capacity;
    if next == head {
        // Backpressure must not lose the final update. This existing RPC marks
        // damage synchronously; ordinary frames use just the shared queue.
        return honoka::honoka_invalidate_logical_framebuffer(
            session.honoka_port,
            session.window_id,
            x,
            y,
            width,
            height,
        )
        .map_err(map_request_error);
    }
    let entry = honoka::HONOKA_DAMAGE_QUEUE_HEADER_WORDS + tail * honoka::HONOKA_DAMAGE_ENTRY_WORDS;
    unsafe {
        for (offset, value) in [x, y, width, height].into_iter().enumerate() {
            (*queue.add(entry + offset)).store(value, Ordering::Relaxed);
        }
        (*queue.add(3)).store(next, Ordering::Release);
    }
    notify_graphics_session(session)
}
