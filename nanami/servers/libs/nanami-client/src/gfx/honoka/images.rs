//! Double-buffered window images with a synchronous release reply.
//! Rendering completion precedes commit. Presentation can follow later.
use super::*;
use crate::gpu::{self, session::Transfer};
use core::sync::atomic::{fence, AtomicUsize, Ordering};

#[path = "swapchain.rs"]
mod swapchain;
pub use swapchain::ImageSwapchain;
#[path = "scanout.rs"]
mod streams;
pub use streams::ImageStream;

pub struct ImageTarget {
    port: Word,
    window: Word,
    session: Word,
    layout: gpu::Layout,
    damage_page: Option<Word>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImageCommit {
    pub sequence: Word,
    /// Only this slot may be reused. The new front is still on display.
    pub released: Option<Word>,
}

fn store_damage(
    dst: &mailbox::Damage, rects: &[gpu::Rect], layout: gpu::Layout,
) -> Result<(), RequestError> {
    if rects.len() > dst.rects.len() {
        return Err(RequestError::InvalidArgument);
    }
    for (word, r) in dst.rects.iter().zip(rects) {
        word.store(r.packed(layout).ok_or(RequestError::InvalidArgument)?, Ordering::Relaxed);
    }
    dst.count.store(rects.len(), Ordering::Relaxed);
    Ok(())
}

fn request(
    port: Word,
    code: Word,
    args: [Word; 4],
    words: u8,
) -> Result<(Word, Word), RequestError> {
    let [a, b, c, d] = args;
    let (status, x, y) = call_port(port, code, a, b, c, d, words)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((x, y))
}

impl ImageTarget {
    pub fn open(port: Word, window: Word) -> Result<Self, RequestError> {
        let (width, height) = honoka_get_window_content_size(port, window)?;
        Self::open_sized(port, window, width, height)
    }

    // A swapchain already knows the requested image size. Ask Honoka to
    // validate it when opening the session, before allocating any slots.
    fn open_sized(port: Word, window: Word, width: Word, height: Word) -> Result<Self, RequestError> {
        let layout = gpu::Layout::new(width, height, 0).ok_or(RequestError::Unsupported)?;
        let (session, slots) = request(
            port, HONOKA_REQUEST_IMAGE_SESSION, [window, width, height, 0], 4,
        )?;
        if session == 0 || slots != HONOKA_IMAGE_SLOTS {
            return Err(RequestError::Protocol);
        }
        Ok(Self {
            port,
            window,
            session,
            layout,
            damage_page: None,
        })
    }

    pub fn session(&self) -> Word {
        self.session
    }

    pub fn descriptor(&self) -> gpu::resource::ImageDescriptor {
        gpu::resource::ImageDescriptor {
            width: self.layout.width as u16,
            height: self.layout.height as u16,
            stride: self.layout.width as u32 * 4,
            offset: 0,
            format: gpu::resource::XRGB8888,
            modifier: gpu::resource::LINEAR,
        }
    }

    /// Attach a complete linear image with CPU_MAPPING. The first attachment may
    /// also transfer WAIT on a shared acquire timeline for both slots.
    pub fn attach(&self, image: Transfer, wait: Option<Transfer>) -> Result<Word, RequestError> {
        if wait.is_some_and(|offer| offer.source != image.source) {
            return Err(RequestError::InvalidArgument);
        }
        let (slot, reserved) = request(
            self.port,
            HONOKA_REQUEST_ATTACH_IMAGE,
            [
                self.window,
                image.source,
                image.token,
                wait.map_or(0, |offer| offer.token),
            ],
            5,
        )?;
        if slot == 0 || slot > HONOKA_IMAGE_SLOTS || reserved != 0 {
            return Err(RequestError::Protocol);
        }
        Ok(slot)
    }

    /// An unmet acquire returns None immediately. With no timeline the
    /// caller must finish rendering before passing an acquire value of zero.
    /// A partial update still supplies a complete image for future repaints.
    pub fn commit(
        &self,
        slot: Word,
        acquire: Word,
        damage: Option<gpu::Rect>,
    ) -> Result<Option<ImageCommit>, RequestError> {
        let packed = match damage {
            Some(rect) => rect
                .packed(self.layout)
                .ok_or(RequestError::InvalidArgument)?,
            None => 0,
        };
        self.publish(HONOKA_REQUEST_COMMIT_IMAGE, slot, acquire, packed)
    }

    /// Empty damage means a complete replacement. Only sparse, multi-rect
    /// commits need the shared list, allocated at most once per target.
    pub fn commit_regions(
        &mut self,
        slot: Word,
        acquire: Word,
        damage: &[gpu::Rect],
    ) -> Result<Option<ImageCommit>, RequestError> {
        if damage.len() < 2 {
            return self.commit(slot, acquire, damage.first().copied());
        }
        if damage.len() > HONOKA_IMAGE_DAMAGE_LIMIT {
            return Err(RequestError::InvalidArgument);
        }
        let base = if let Some(page) = self.damage_page {
            page
        } else {
            let (page, bytes) = request(
                self.port,
                HONOKA_REQUEST_IMAGE_DAMAGE_PAGE,
                [self.window, 0, 0, 0],
                2,
            )?;
            if page == 0
                || page % core::mem::align_of::<AtomicUsize>() != 0
                || bytes != HONOKA_IMAGE_DAMAGE_BYTES
                || page.checked_add(bytes).is_none()
            {
                return Err(RequestError::Protocol);
            }
            self.damage_page = Some(page);
            page
        };
        for (i, rect) in damage.iter().enumerate() {
            let packed = rect
                .packed(self.layout)
                .ok_or(RequestError::InvalidArgument)?;
            unsafe { (*(base as *const AtomicUsize).add(i)).store(packed, Ordering::Release) };
        }
        self.publish(
            HONOKA_REQUEST_COMMIT_IMAGE_LIST,
            slot,
            acquire,
            damage.len(),
        )
    }

    fn publish(
        &self,
        code: Word,
        slot: Word,
        acquire: Word,
        damage: Word,
    ) -> Result<Option<ImageCommit>, RequestError> {
        fence(Ordering::Release);
        let (sequence, previous) =
            request(self.port, code, [self.window, slot, acquire, damage], 5)?;
        fence(Ordering::Acquire);
        if sequence == 0 && previous == 0 && acquire != 0 {
            return Ok(None);
        }
        if sequence == 0 || previous == slot || previous > HONOKA_IMAGE_SLOTS {
            return Err(RequestError::Protocol);
        }
        Ok(Some(ImageCommit {
            sequence,
            released: (previous != 0).then_some(previous),
        }))
    }
}

impl ImageTarget {
    fn release_damage_page(&mut self) -> Result<(), RequestError> {
        self.damage_page.take().map_or(Ok(()), |page| {
            nanami_runtime::request_mapping_release(page, HONOKA_IMAGE_DAMAGE_BYTES)
        })
    }
}

impl Drop for ImageTarget {
    fn drop(&mut self) {
        let _ = self.release_damage_page();
    }
}
