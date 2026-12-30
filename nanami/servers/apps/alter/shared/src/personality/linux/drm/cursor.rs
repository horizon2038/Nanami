//! Legacy KMS positions the top left on the XRGB canvas. A nested
//! desktop may instead delegate its cursor image to the native pointer.
use super::*;
use crate::state::poll_objects::drm::Cursor;
use crate::state::CursorMode;

pub(super) const SIDE: Word = 64;
const BO: u32 = 1;
const MOVE: u32 = 2;
const BYTES: Word = SIDE * SIDE * 4;
const _: () = assert!(SIDE == honoka::HONOKA_CURSOR_SIDE);

pub(super) fn validate(packet: &[u8]) -> Result<u32, i32> {
    let flags = get32(packet, 0);
    if flags == 0 || flags & !(BO | MOVE) != 0 || get32(packet, 4) != CRTC {
        return Err(EINVAL);
    }
    if flags & BO == 0 {
        return Ok(0);
    }
    let handle = get32(packet, 24);
    if handle != 0 && (get32(packet, 16) as Word != SIDE || get32(packet, 20) as Word != SIDE) {
        return Err(EINVAL);
    }
    Ok(handle)
}

pub(super) fn view(d: &Device, packet: &[u8]) -> Result<DmaBuf, i32> {
    let mut view = d
        .buffers
        .get(&get32(packet, 24))
        .filter(|b| b.open)
        .ok_or(ENOENT)?
        .view;
    if view.bytes < BYTES || view.offset.checked_add(BYTES).is_none() {
        return Err(EINVAL);
    }
    view.bytes = BYTES;
    Ok(view)
}

// Acquire the entire premultiplied ARGB8888 image before touching the
// visible cursor. Moves need no GEM handle, page lookups or new storage.
fn snapshot(r: &mut Runtime, view: DmaBuf, pixels: &mut [u32]) -> Result<(), i32> {
    if pixels.len() != SIDE * SIDE {
        return Err(EINVAL);
    }
    let mut done = 0;
    while done < BYTES {
        let offset = view.offset + done;
        let page = super::super::memfd::page(r, view.memory, offset / LINUX_PAGE_SIZE)?;
        let within = offset % LINUX_PAGE_SIZE;
        let bytes = (BYTES - done).min(LINUX_PAGE_SIZE - within);
        unsafe {
            core::ptr::copy_nonoverlapping(
                (page + within) as *const u8,
                pixels.as_mut_ptr().cast::<u8>().add(done),
                bytes,
            );
        }
        done += bytes;
    }
    Ok(())
}

// Xorg pads small images to the advertised size. Find the nonzero
// alpha bounds once per upload. A move only touches the visible extent.
fn extent(image: &[u32]) -> [Word; 4] {
    let mut rect = [SIDE, SIDE, 0, 0];
    for (i, pixel) in image.iter().enumerate() {
        if pixel >> 24 != 0 {
            let (x, y) = (i % SIDE, i / SIDE);
            rect = [
                rect[0].min(x),
                rect[1].min(y),
                rect[2].max(x + 1),
                rect[3].max(y + 1),
            ];
        }
    }
    rect
}

fn bounds(c: &Cursor, clip: [Word; 4]) -> Option<[Word; 4]> {
    if c.image.is_empty() {
        return None;
    }
    let [l, t, r, b] = clip;
    let (x, y) = (i64::from(c.x), i64::from(c.y));
    let [x1, y1, x2, y2] = c.ink;
    let left = l.max((x + x1 as i64).max(0) as Word);
    let top = t.max((y + y1 as i64).max(0) as Word);
    let right = r.min((x + x2 as i64).max(0) as Word);
    let bottom = b.min((y + y2 as i64).max(0) as Word);
    (left < right && top < bottom).then_some([left, top, right, bottom])
}

fn over(src: u32, dst: u32) -> u32 {
    let inv = 255 - (src >> 24);
    if inv == 0 {
        return (dst & 0xff00_0000) | (src & 0xffffff);
    }
    if inv == 255 {
        return dst;
    }
    let channel = |shift: u32| {
        let s = (src >> shift) & 255;
        let d = (dst >> shift) & 255;
        (s + (d * inv + 127) / 255).min(255) << shift
    };
    (dst & 0xff00_0000) | channel(16) | channel(8) | channel(0)
}

// The clip lies within the mapped session. Index the saved background
// relative to the unclipped sprite, including for negative positions.
fn visit(
    (cx, cy): (i32, i32),
    base: Word,
    stride: Word,
    rect: [Word; 4],
    mut pixel: impl FnMut(Word, *mut u32),
) {
    let [left, top, right, bottom] = rect;
    for y in top..bottom {
        let row = (y as i64 - i64::from(cy)) as Word * SIDE;
        for x in left..right {
            let index = row + (x as i64 - i64::from(cx)) as Word;
            pixel(index, (base + (y * stride + x) * 4) as *mut u32);
        }
    }
}

pub(super) fn paint(
    c: &mut Cursor,
    base: Word,
    stride: Word,
    clip: [Word; 4],
) -> Option<[Word; 4]> {
    let rect = bounds(c, clip)?;
    visit((c.x, c.y), base, stride, rect, |index, ptr| unsafe {
        let dst = ptr.read_unaligned();
        c.saved[index] = dst;
        ptr.write_unaligned(over(c.image[index], dst));
    });
    Some(rect)
}

fn restore(c: &Cursor, base: Word, stride: Word, clip: [Word; 4]) -> Option<[Word; 4]> {
    let rect = bounds(c, clip)?;
    visit((c.x, c.y), base, stride, rect, |index, ptr| unsafe {
        ptr.write_unaligned(c.saved[index]);
    });
    Some(rect)
}

pub(super) fn erase(r: &mut Runtime, session: Word, c: &Cursor) -> Result<(), i32> {
    let surface = graphics_session(r, session)?;
    if let CursorMode::Window(_) = surface.cursor {
        let _ = honoka::honoka_set_window_cursor(surface.honoka_port, surface.window_id, None);
        return Ok(());
    }
    let clip = [0, 0, surface.width, surface.height];
    let base = super::super::drm_surface::ensure(r, session, core::iter::empty())?;
    if let Some(rect) = restore(c, base, surface.width, clip) {
        super::super::drm_surface::damage(r, session, core::iter::once(rect), false)?;
    }
    Ok(())
}

pub(super) fn disable(r: &mut Runtime, id: Word) -> Result<(), i32> {
    let d = device_mut(r, id)?;
    if let Some(c) = d.cursor.take() {
        if d.current != 0 {
            let session = d.session;
            return erase(r, session, &c);
        }
    }
    Ok(())
}

// A short move usually exposes adjacent strips. Merge the old and
// new rectangles only if that does not increase the compositor work.
fn damage(old: Option<[Word; 4]>, new: Option<[Word; 4]>) -> [Option<[Word; 4]>; 2] {
    if let (Some(a), Some(b)) = (old, new) {
        let union = [
            a[0].min(b[0]),
            a[1].min(b[1]),
            a[2].max(b[2]),
            a[3].max(b[3]),
        ];
        let area = |r: [Word; 4]| (r[2] - r[0]) * (r[3] - r[1]);
        if area(union) <= area(a) + area(b) {
            return [Some(union), None];
        }
    }
    [old, new]
}

// The guest can be arbitrarily far behind during a long repaint. It
// never supplies a position in this mode. A legacy BO has no hotspot,
// so retain the native arrow rather than guessing a click target.
fn window_image(
    r: &mut Runtime, id: Word, packet: &[u8], address: Word, port: Word, window: Word,
) -> Result<(), i32> {
    if get32(packet, 0) & BO == 0 {
        return Ok(());
    }
    let d = device(r, id)?;
    if d.current == 0 {
        return Ok(());
    }
    let hotspot = if get32(packet, 24) != 0 && packet.len() >= 36 {
        let hot = [get32(packet, 28) as Word, get32(packet, 32) as Word];
        hot.iter().all(|&v| v < SIDE).then_some(hot)
    } else {
        None
    };
    if hotspot.is_some() {
        let source = view(d, packet)?;
        // SAFETY: the window owns a validated four-page mapping. Honoka
        // only reads it during SET and never retains a reference to it.
        let pixels = unsafe { core::slice::from_raw_parts_mut(address as *mut u32, SIDE * SIDE) };
        snapshot(r, source, pixels)?;
        // An empty canvas cursor records the master responsible for
        // resetting the shape on close, drop-master or mode disable.
        device_mut(r, id)?.cursor.get_or_insert_with(Default::default);
    } else if device_mut(r, id)?.cursor.take().is_none() {
        return Ok(());
    }
    // Optional shape delivery must not trigger an Xorg software cursor
    // in the framebuffer, even if the compositor cannot accept the image.
    let _ = honoka::honoka_set_window_cursor(port, window, hotspot);
    Ok(())
}

pub(super) fn update(r: &mut Runtime, id: Word, packet: &[u8]) -> Result<(), i32> {
    let flags = get32(packet, 0);
    let d = device(r, id)?;
    let session = d.session;
    let active = d.current != 0;
    // Borrow only the cursor metadata. A position update needs neither
    // the canvas nor a copy of the session's input queues.
    let surface = r.graphics.get(session.checked_sub(1).ok_or(ENODEV)?)
        .filter(|surface| surface.active).ok_or(ENODEV)?;
    match surface.cursor {
        CursorMode::Window(address) => {
            return window_image(r, id, packet, address, surface.honoka_port, surface.window_id);
        }
        CursorMode::Native => return Ok(()),
        CursorMode::Framebuffer => {}
    }
    if flags == MOVE
        && d.cursor
            .as_ref()
            .is_some_and(|c| c.x == get32(packet, 8) as i32 && c.y == get32(packet, 12) as i32)
    {
        return Ok(());
    }
    let image = if flags & BO == 0 {
        None
    } else if get32(packet, 24) == 0 {
        Some(Vec::new())
    } else {
        let view = view(d, packet)?;
        let mut pixels = alloc::vec![0u32; SIDE * SIDE];
        snapshot(r, view, &mut pixels)?;
        Some(pixels)
    };
    let surface = graphics_session(r, session)?;
    let clip = [0, 0, surface.width, surface.height];
    let base = if active {
        super::super::drm_surface::ensure(r, session, core::iter::empty())?
    } else {
        0
    };
    let c = device_mut(r, id)?
        .cursor
        .get_or_insert_with(Default::default);
    let old = if active {
        restore(c, base, surface.width, clip)
    } else {
        None
    };
    if let Some(image) = image {
        c.ink = extent(&image);
        c.saved.resize(image.len(), 0);
        c.image = image;
    }
    if flags & MOVE != 0 {
        c.x = get32(packet, 8) as i32;
        c.y = get32(packet, 12) as i32;
    }
    if active {
        let new = paint(c, base, surface.width, clip);
        if old.is_some() || new.is_some() {
            let areas = damage(old, new).into_iter().flatten();
            if let Err(error) = super::super::drm_surface::damage(r, session, areas, false) {
                device_mut(r, id)?.full_update = true;
                return Err(error);
            }
        }
    }
    Ok(())
}
