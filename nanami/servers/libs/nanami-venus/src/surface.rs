//! CPU presentation of a completed BGRA transfer.
//! No renderer-controlled addresses or Vulkan handles cross into Honoka.
use super::{ipc, wire, RequestError, Word};
use nanami_client::{
    gfx::honoka::{self, ImageTarget, HONOKA_IMAGE_SLOTS},
    gpu::{
        resource::{BUFFER_RIGHTS, CPU_MAPPING},
        session::{Mapping, Session},
    },
    registry,
};

const SLOT_DISPLAY: Word = 26;
const SLOT_HONOKA: Word = 27;

pub struct Surface {
    port: Word,
    window: Word,
    target: ImageTarget,
    session: Session,
    slots: [Option<Mapping>; HONOKA_IMAGE_SLOTS],
    front: Option<Word>,
    sequence: Word,
    uncertain: bool,
}

impl Surface {
    pub(super) fn open(width: Word, height: Word, title: &[u8]) -> Result<Self, RequestError> {
        registry::connect_honoka_service_with_pid(SLOT_HONOKA)?;
        registry::connect_display_service(SLOT_DISPLAY)?;
        let port = ipc::process_slot_descriptor(SLOT_HONOKA);
        let window = honoka::honoka_create_window_with_title(port, 120, 120, width, height, title)?;
        let setup = (|| {
            let target = ImageTarget::open(port, window)?;
            let desc = target.descriptor();
            if (desc.width as Word, desc.height as Word) != (width, height) {
                return Err(RequestError::Unsupported);
            }
            let session = Session::open(ipc::process_slot_descriptor(SLOT_DISPLAY))?;
            Ok((target, session))
        })();
        let (target, session) = match setup {
            Ok(pair) => pair,
            Err(e) => {
                let _ = honoka::honoka_destroy_window(port, window);
                return Err(e);
            }
        };
        let mut surface = Self {
            port,
            window,
            target,
            session,
            slots: Default::default(),
            front: None,
            sequence: 0,
            uncertain: false,
        };
        let desc = surface.target.descriptor();
        let size = desc.packed_bytes().ok_or(RequestError::Protocol)?;
        for (index, slot) in surface.slots.iter_mut().enumerate() {
            let (buffer, bytes) = surface.session.buffer(size, BUFFER_RIGHTS)?;
            *slot = Some(surface.session.map(buffer, bytes)?);
            let image = surface.session.packed_image(buffer, desc)?;
            let offer = surface
                .session
                .export(image, surface.target.session(), CPU_MAPPING)?;
            if surface.target.attach(offer, None)? != index + 1 {
                return Err(RequestError::Protocol);
            }
            surface.session.release(image)?;
            surface.session.release(buffer)?;
        }
        Ok(surface)
    }

    pub(super) fn present(
        &mut self,
        pages: &[Word],
        width: Word,
        height: Word,
    ) -> Result<(), RequestError> {
        let stride = width.checked_mul(4).ok_or(RequestError::InvalidArgument)?;
        self.present_strided(pages, width, height, stride)
    }

    pub(super) fn present_strided(
        &mut self,
        pages: &[Word],
        width: Word,
        height: Word,
        stride: Word,
    ) -> Result<(), RequestError> {
        if self.uncertain || self.window == 0 {
            return Err(RequestError::Protocol);
        }
        let slot = if self.front == Some(1) { 2 } else { 1 };
        let mapping = self.slots[slot - 1]
            .as_ref()
            .ok_or(RequestError::Protocol)?;
        let desc = self.target.descriptor();
        let bytes = width
            .checked_mul(height)
            .and_then(|n| n.checked_mul(4))
            .ok_or(RequestError::InvalidArgument)?;
        let count = stride
            .checked_mul(height)
            .ok_or(RequestError::InvalidArgument)?
            .div_ceil(wire::PAGE);
        if bytes == 0
            || stride < width * 4
            || width != desc.width as Word
            || height != desc.height as Word
            || mapping.bytes() < bytes
            || count > pages.len()
            || pages[..count]
                .iter()
                .any(|&a| a == 0 || a % wire::PAGE != 0)
        {
            return Err(RequestError::InvalidArgument);
        }
        // The renderer has signaled its fence. Flat images can copy a
        // page at a time. Padded source rows can cross a page boundary.
        let row_bytes = width * 4;
        let mut offset = 0;
        while offset < bytes {
            let (source, remaining) = if stride == row_bytes {
                (offset, bytes - offset)
            } else {
                let x = offset % row_bytes;
                (offset / row_bytes * stride + x, row_bytes - x)
            };
            let within = source % wire::PAGE;
            let n = remaining.min(wire::PAGE - within);
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (pages[source / wire::PAGE] + within) as *const u8,
                    (mapping.address() + offset) as *mut u8,
                    n,
                );
            }
            offset += n;
        }
        // The Vulkan fence or WebGPU map callback already completed.
        // If the reply is lost, neither slot can be assumed writable.
        self.uncertain = true;
        let receipt = self
            .target
            .commit(slot, 0, None)?
            .ok_or(RequestError::Protocol)?;
        if self.sequence.checked_add(1) != Some(receipt.sequence) || self.front != receipt.released
        {
            return Err(RequestError::Protocol);
        }
        self.front = Some(slot);
        self.sequence = receipt.sequence;
        self.uncertain = false;
        Ok(())
    }

    pub fn commits(&self) -> Word {
        self.sequence
    }

    pub fn close(&mut self) -> Result<(), RequestError> {
        if self.window != 0 {
            honoka::honoka_destroy_window(self.port, self.window)?;
            self.window = 0;
        }
        for slot in &mut self.slots {
            if let Some(mapping) = slot.as_mut() {
                self.session.unmap(mapping)?;
                *slot = None;
            }
        }
        if self.session.id() != 0 {
            self.session.close()?;
        }
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
