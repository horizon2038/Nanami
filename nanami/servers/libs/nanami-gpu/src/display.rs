//! Display adapter. An imported image pins its original allocation
//! independently of the creating handle. Every commit rechecks the display
//! lease, including commits following a successful test.
use super::{Backend, Buffer, Layout, Rect, RequestError, Service, Word, CAP_PRESENT};
use nanami_uapi::gfx::display::transaction::*;

#[derive(Clone, Copy)]
pub(super) struct CursorLease {
    pub(super) id: Word,
    hotspot: [Word; 2],
    active: bool,
}

#[derive(Clone, Copy)]
pub struct Display {
    pub info: DisplayInfo,
    pub layout: Layout,
    pub owner: Word,
}

impl Display {
    pub(super) fn check_cursor(&self, owner: Word) -> Result<(), RequestError> {
        if self.info.features & HARDWARE_CURSOR == 0 {
            return Err(RequestError::Unsupported);
        }
        // The primary plane must have established the display lease.
        if self.owner != owner {
            return Err(RequestError::Status(
                nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
            ));
        }
        Ok(())
    }

    fn check(&self, owner: Word, buffer: Buffer) -> Result<(), RequestError> {
        if buffer.owner != owner || (self.owner != 0 && self.owner != owner) {
            return Err(RequestError::Status(
                nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
            ));
        }
        if buffer.layout != self.layout {
            return Err(RequestError::InvalidArgument);
        }
        Ok(())
    }
}

impl Service {
    pub(super) fn check_writable(&self, buffer: Buffer) -> Result<(), RequestError> {
        if self.front.is_some_and(|(id, _)| id == buffer.id)
            || self.queued.is_some_and(|(i, _)| self.buffers[i].unwrap().buffer.id == buffer.id)
        {
            return Err(RequestError::InvalidArgument);
        }
        Ok(())
    }

    fn finish_scanout(
        &mut self, backend: &mut impl Backend, poll: bool,
    ) -> Result<(Word, Word), RequestError> {
        let (index, point) = self.queued.ok_or(RequestError::InvalidArgument)?;
        let buffer = self.buffers[index].unwrap().buffer;
        // Keep both pins on any error, including a lost completion.
        if poll {
            if let Some(delay) = backend.poll_scanout(buffer)? {
                if !(1..=MAX_SCANOUT_WAIT_US).contains(&delay) {
                    return Err(RequestError::Protocol);
                }
                return Ok((0, delay));
            }
        } else {
            backend.wait_scanout(buffer)?;
        }
        let previous = self.front.replace((buffer.id, point));
        self.presented = point;
        self.queued = None;
        Ok((point, previous.map_or(0, |(_, point)| point)))
    }

    pub(super) fn detach_front(
        &mut self,
        index: usize,
        backend: &mut impl Backend,
    ) -> Result<(), RequestError> {
        let buffer = self.buffers[index].unwrap().buffer;
        if let Some((next, _)) = self.queued {
            if next == index || self.front.is_some_and(|(id, _)| id == buffer.id) {
                self.finish_scanout(backend, false)?;
            }
        }
        if self.front.is_some_and(|(id, _)| id == buffer.id) {
            // Preserve the name, quota and pin if retirement fails.
            backend.detach_scanout(buffer)?;
            self.front = None;
        }
        Ok(())
    }

    pub(super) fn display_request(
        &mut self,
        owner: Word,
        code: Word,
        args: [Word; 4],
        backend: &mut impl Backend,
    ) -> Result<(Word, Word), RequestError> {
        if code == RELEASE_IMAGE {
            // Teardown must still work after the device is lost.
            if args[1..] != [0; 3] {
                return Err(RequestError::InvalidArgument);
            }
            let index = self.image_index(owner, args[0])?;
            self.detach_front(index, backend)?;
            let slot = self.buffers[index].as_mut().unwrap();
            slot.image = None;
            if slot.closed {
                self.retire(index, backend)?;
            }
            return Ok((0, 0));
        }
        if backend.supported() & CAP_PRESENT == 0 {
            return Err(RequestError::Unsupported);
        }
        let display = backend.display()?;
        match code {
            TEST_CURSOR | SET_CURSOR | MOVE_CURSOR | PREPARE_CURSOR_UPDATE => {
                display.check_cursor(owner)?;
                let slot = self.buffers[self.slot_index(owner, args[0])?].unwrap();
                let x = args[1] & 0xffff_ffff;
                let y = args[1] >> 32;
                if !slot.cursor || args[3] != 0
                    || x >= display.layout.width || y >= display.layout.height
                {
                    return Err(RequestError::InvalidArgument);
                }
                if code == MOVE_CURSOR {
                    let cursor = self.cursor.filter(|c| c.id == slot.buffer.id && c.active)
                        .ok_or(RequestError::InvalidArgument)?;
                    if args[2] != 0 {
                        return Err(RequestError::InvalidArgument);
                    }
                    backend.update_cursor(slot.buffer, x, y, cursor.hotspot, false)?;
                } else {
                    let hotspot = [args[2] & 0xffff_ffff, args[2] >> 32];
                    if hotspot.iter().any(|&v| v >= CURSOR_SIDE)
                        || (args[2] != 0 && display.info.features & CURSOR_HOTSPOT == 0)
                    {
                        return Err(RequestError::InvalidArgument);
                    }
                    if code == PREPARE_CURSOR_UPDATE {
                        if display.info.features & CURSOR_REUSE == 0 {
                            return Err(RequestError::Unsupported);
                        }
                        let cursor = self.cursor.as_mut()
                            .filter(|c| c.id == slot.buffer.id && c.active)
                            .ok_or(RequestError::InvalidArgument)?;
                        // A failed disable must keep the backing pinned. No
                        // motion or further update may race its retirement.
                        cursor.active = false;
                        backend.hide_cursor(slot.buffer)?;
                        self.cursor = None;
                        return Ok((0, 0));
                    }
                    if self.cursor.is_some() {
                        return Err(RequestError::InvalidArgument);
                    }
                    if code == SET_CURSOR {
                        // The plane may be armed even if completion times
                        // out. Require a successful hide before freeing DMA.
                        let cursor = CursorLease { id: slot.buffer.id, hotspot, active: false };
                        self.cursor = Some(cursor);
                        core::sync::atomic::fence(core::sync::atomic::Ordering::Acquire);
                        backend.update_cursor(slot.buffer, x, y, hotspot, true)?;
                        self.cursor = Some(CursorLease { active: true, ..cursor });
                    }
                }
                Ok((0, 0))
            }
            GET_DISPLAY_INFO if args == [VERSION, 0, 0, 0] => Ok(display.info.words()),
            WAIT_VBLANK if args == [VERSION, 0, 0, 0] && display.info.features & VBLANK != 0 => {
                Ok((backend.vblank_counter()? as Word, 0))
            }
            GET_DISPLAY_INFO | WAIT_VBLANK => Err(RequestError::Unsupported),
            ENUMERATE_MODES | GET_SUPPORTED_FORMATS => {
                if args[1..] != [0; 3] {
                    return Err(RequestError::InvalidArgument);
                }
                if args[0] != 0 {
                    if code == ENUMERATE_MODES && display.info.features & MODESET != 0 {
                        return Ok(backend.alternate_mode(args[0]).map_or((0, 0), Mode::words));
                    }
                    return Ok((0, 0));
                }
                if code == GET_SUPPORTED_FORMATS {
                    return Ok((XRGB8888 as Word, LINEAR as Word));
                }
                Ok(Mode {
                    width: display.layout.width as u32,
                    height: display.layout.height as u32,
                    refresh_millihz: backend.refresh_millihz(),
                    stride_bytes: display.layout.stride as u32,
                }
                .words())
            }
            IMPORT_IMAGE => {
                // v1 takes a local surface, its FourCC, modifier and offset.
                if args[1..] != [XRGB8888 as Word, LINEAR as Word, 0] {
                    return Err(RequestError::Unsupported);
                }
                let index = self.buffer_index(owner, args[0])?;
                let slot = self.buffers[index].as_mut().unwrap();
                display.check(owner, slot.buffer)?;
                if slot.image.is_some() {
                    return Err(RequestError::InvalidArgument);
                }
                let image = self.next_id;
                self.next_id = image.checked_add(1).ok_or(RequestError::Unsupported)?;
                slot.image = Some(image);
                Ok((image, 0))
            }
            WAIT_SCANOUT | POLL_SCANOUT => {
                let index = self.image_index(owner, args[0])?;
                if args[2..] != [0; 2] || self.queued != Some((index, args[1])) {
                    return Err(RequestError::InvalidArgument);
                }
                display.check(owner, self.buffers[index].unwrap().buffer)?;
                let poll = code == POLL_SCANOUT;
                if poll && display.info.features & POLLABLE_SCANOUT == 0 {
                    return Err(RequestError::Unsupported);
                }
                self.finish_scanout(backend, poll)
            }
            TEST_SCANOUT | SCANOUT | QUEUE_SCANOUT | QUEUE_SCANOUT_US | TEST_COMMIT | COMMIT
            | TEST_MODESET | MODESET_SCANOUT => {
                if self.queued.is_some() {
                    return Err(RequestError::InvalidArgument);
                }
                let queued = matches!(code, QUEUE_SCANOUT | QUEUE_SCANOUT_US);
                let features = display.info.features;
                if (queued && features & QUEUED_SCANOUT == 0)
                    || (code == QUEUE_SCANOUT_US && features & QUEUED_SCANOUT_US == 0)
                {
                    return Err(RequestError::Unsupported);
                }
                let modeset = matches!(code, TEST_MODESET | MODESET_SCANOUT);
                let direct = queued || modeset || matches!(code, TEST_SCANOUT | SCANOUT);
                if direct && display.info.features & DIRECT_SCANOUT == 0 {
                    return Err(RequestError::Unsupported);
                }
                let index = self.image_index(owner, args[0])?;
                let buffer = self.buffers[index].unwrap().buffer;
                display.check(owner, buffer)?;
                let target = if modeset {
                    if display.info.features & (MODESET | ATOMIC_COMMIT) != (MODESET | ATOMIC_COMMIT)
                        || self.front.is_none() || self.cursor.is_some()
                    {
                        return Err(RequestError::Unsupported);
                    }
                    if display.owner != owner {
                        return Err(RequestError::Status(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED));
                    }
                    let mode = Mode::decode(args[1], args[2]).ok_or(RequestError::InvalidArgument)?;
                    if args[3] != VERSION || mode.refresh_millihz == 0
                        || mode.width as Word != buffer.layout.width
                        || mode.height as Word != buffer.layout.height
                        || mode.stride_bytes as Word != buffer.layout.stride
                    {
                        return Err(RequestError::InvalidArgument);
                    }
                    Some(mode)
                } else {
                    None
                };
                let mut damage = [Rect::default(); MAX_DAMAGE];
                let count = if modeset { 0 } else {
                    args[1..].iter().rposition(|&v| v != 0).map_or(0, |i| i + 1)
                };
                if (!direct && count == 0) || count > display.info.max_damage as usize {
                    return Err(RequestError::InvalidArgument);
                }
                for (rect, &word) in damage[..count].iter_mut().zip(&args[1..]) {
                    *rect = Rect::decode_packed(buffer.layout, word)
                        .ok_or(RequestError::InvalidArgument)?;
                }
                let next = self
                    .presented
                    .checked_add(1)
                    .ok_or(RequestError::Unsupported)?;
                if direct {
                    self.check_writable(buffer)?;
                    backend.test_scanout(buffer)?;
                    if let Some(target) = target {
                        backend.test_modeset(buffer, target)?;
                    }
                }
                if matches!(code, TEST_SCANOUT | TEST_COMMIT | TEST_MODESET) {
                    return Ok((0, 0));
                }
                if direct {
                    if queued {
                        let delay = if code == QUEUE_SCANOUT_US {
                            backend.queue_scanout_us(buffer, &damage[..count])?.min(MAX_SCANOUT_WAIT_US)
                        } else {
                            backend.queue_scanout(buffer, &damage[..count])?.min(MAX_SCANOUT_WAIT_MS)
                        };
                        self.queued = Some((index, next));
                        return Ok((next, delay));
                    }
                    if let Some(target) = target {
                        backend.modeset_scanout(buffer, target)?;
                    } else {
                        backend.scanout(buffer, &damage[..count])?;
                    }
                    let previous = self.front.replace((buffer.id, next));
                    self.presented = next;
                    return Ok((next, previous.map_or(0, |(_, point)| point)));
                }
                if count == 1 {
                    backend.present(buffer, damage[0])?;
                } else {
                    backend.present_batch(buffer, &damage[..count])?;
                }
                // Copy providers finish reading the source before replying.
                self.presented = next;
                Ok((next, next))
            }
            _ => Err(RequestError::Unsupported),
        }
    }

    fn image_index(&self, owner: Word, image: Word) -> Result<usize, RequestError> {
        let index = self
            .buffers
            .iter()
            .position(|entry| entry.is_some_and(|slot| slot.image == Some(image)))
            .ok_or(RequestError::InvalidArgument)?;
        if self.buffers[index].unwrap().buffer.owner != owner {
            return Err(RequestError::Status(
                nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
            ));
        }
        Ok(index)
    }
}
