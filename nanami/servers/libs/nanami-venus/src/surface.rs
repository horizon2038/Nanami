//! CPU presentation of a completed BGRA transfer.
//! No renderer-controlled addresses or Vulkan handles cross into Honoka.
use super::{ipc, rt, wire, RequestError, Word};
use core::sync::atomic::{fence, Ordering};
use nanami_client::{gfx::honoka, registry};

const SLOT_HONOKA: Word = 27;

pub struct Surface {
    port: Word,
    window: Word,
    mapping: Option<honoka::WindowSurface>,
}

impl Surface {
    pub(super) fn open(width: Word, height: Word, title: &[u8]) -> Result<Self, RequestError> {
        registry::connect_honoka_service_with_pid(SLOT_HONOKA)?;
        let port = ipc::process_slot_descriptor(SLOT_HONOKA);
        let window = honoka::honoka_create_window_with_title(port, 120, 120, width, height, title)?;
        let mut surface = Self {
            port,
            window,
            mapping: None,
        };
        surface.mapping = Some(honoka::WindowSurface::attach(port, window)?);
        Ok(surface)
    }

    pub(super) fn present(
        &self,
        pages: &[Word],
        width: Word,
        height: Word,
    ) -> Result<(), RequestError> {
        let stride = width.checked_mul(4).ok_or(RequestError::InvalidArgument)?;
        self.present_strided(pages, width, height, stride)
    }

    pub(super) fn present_strided(
        &self,
        pages: &[Word],
        width: Word,
        height: Word,
        stride: Word,
    ) -> Result<(), RequestError> {
        let mapping = self.mapping.as_ref().ok_or(RequestError::Protocol)?;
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
            || width != mapping.width
            || height != mapping.height
            || mapping.bytes < honoka::HONOKA_DAMAGE_QUEUE_BYTES
            || mapping.pixel_bytes() < bytes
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
                    (mapping.pixels() + offset) as *mut u8,
                    n,
                );
            }
            offset += n;
        }
        fence(Ordering::Release);
        honoka::honoka_invalidate_logical_framebuffer(self.port, self.window, 0, 0, width, height)
    }

    pub fn close(&mut self) -> Result<(), RequestError> {
        if self.window != 0 {
            honoka::honoka_destroy_window(self.port, self.window)?;
            self.window = 0;
        }
        if let Some(mapping) = self.mapping.as_ref() {
            rt::request_mapping_release(mapping.base, mapping.bytes)?;
            self.mapping = None;
        }
        Ok(())
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
