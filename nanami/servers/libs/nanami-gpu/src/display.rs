//! Fixed-mode display adapter. An imported image pins its original allocation
//! independently of the creating handle. Every commit rechecks the display
//! lease, including commits following a successful test.
use super::{Backend, Buffer, Layout, Rect, RequestError, Service, Word, CAP_PRESENT};
use nanami_uapi::gfx::display::transaction::*;

#[derive(Clone, Copy)]
pub struct Display {
    pub info: DisplayInfo,
    pub layout: Layout,
    pub owner: Word,
}

impl Display {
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
        if self.front.is_some_and(|(id, _)| id == buffer.id) {
            return Err(RequestError::InvalidArgument);
        }
        Ok(())
    }

    pub(super) fn detach_front(
        &mut self,
        index: usize,
        backend: &mut impl Backend,
    ) -> Result<(), RequestError> {
        let buffer = self.buffers[index].unwrap().buffer;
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
                    return Ok((0, 0));
                }
                if code == GET_SUPPORTED_FORMATS {
                    return Ok((XRGB8888 as Word, LINEAR as Word));
                }
                Ok(Mode {
                    width: display.layout.width as u32,
                    height: display.layout.height as u32,
                    refresh_millihz: 0,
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
            TEST_SCANOUT | SCANOUT | TEST_COMMIT | COMMIT => {
                let direct = matches!(code, TEST_SCANOUT | SCANOUT);
                if direct && display.info.features & DIRECT_SCANOUT == 0 {
                    return Err(RequestError::Unsupported);
                }
                let index = self.image_index(owner, args[0])?;
                let buffer = self.buffers[index].unwrap().buffer;
                display.check(owner, buffer)?;
                let mut damage = [Rect::default(); MAX_DAMAGE];
                let count = args[1..].iter().rposition(|&v| v != 0).map_or(0, |i| i + 1);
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
                }
                if matches!(code, TEST_SCANOUT | TEST_COMMIT) {
                    return Ok((0, 0));
                }
                if direct {
                    backend.scanout(buffer, &damage[..count])?;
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
