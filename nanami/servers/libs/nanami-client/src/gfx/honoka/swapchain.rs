//! CPU-mapped presentation images with synchronous or mailbox releases.
//! Native WSI and Linux KMS own their windows and finish writing the
//! back image before presenting it.
use super::*;
use crate::gpu::{
    resource::{BUFFER_RIGHTS, CPU_MAPPING},
    session::{Mapping, Session},
};

enum ResourceSession<'a> {
    Owned(Session),
    Shared(&'a Session),
}

impl core::ops::Deref for ResourceSession<'_> {
    type Target = Session;
    fn deref(&self) -> &Session {
        match self {
            Self::Owned(s) => s,
            Self::Shared(s) => s,
        }
    }
}

pub struct ImageSwapchain<'a> {
    target: ImageTarget,
    session: ResourceSession<'a>,
    slots: [Option<Mapping>; mailbox::SLOTS],
    writer: Option<Word>,
    front: Option<Word>,
    sequence: Word,
    uncertain: bool,
}

impl ImageSwapchain<'static> {
    pub fn open(
        display: Word,
        port: Word,
        window: Word,
        width: Word,
        height: Word,
    ) -> Result<Self, RequestError> {
        Self::allocate(
            || Session::open(display).map(ResourceSession::Owned),
            port,
            window,
            width,
            height,
            false,
        )
    }

    /// The streaming path consumes only completed images, without a GPU
    /// acquire timeline. Notifications may coalesce across publications.
    pub fn open_stream(
        display: Word,
        port: Word,
        window: Word,
        width: Word,
        height: Word,
    ) -> Result<Self, RequestError> {
        Self::allocate(
            || Session::open(display).map(ResourceSession::Owned),
            port,
            window,
            width,
            height,
            true,
        )
    }
}

impl<'a> ImageSwapchain<'a> {
    /// Use one authenticated GPU session for independent windows.
    /// Each swapchain releases only its own mappings on close.
    pub fn open_in(
        session: &'a Session,
        port: Word,
        window: Word,
        width: Word,
        height: Word,
    ) -> Result<Self, RequestError> {
        Self::allocate(
            || Ok(ResourceSession::Shared(session)),
            port,
            window,
            width,
            height,
            false,
        )
    }

    fn allocate(
        connect: impl FnOnce() -> Result<ResourceSession<'a>, RequestError>,
        port: Word,
        window: Word,
        width: Word,
        height: Word,
        stream: bool,
    ) -> Result<Self, RequestError> {
        let target = ImageTarget::open(port, window)?;
        let desc = target.descriptor();
        if (desc.width as Word, desc.height as Word) != (width, height) {
            return Err(RequestError::Unsupported);
        }
        let size = desc.packed_bytes().ok_or(RequestError::Protocol)?;
        let mut pair = Self {
            target,
            session: connect()?,
            slots: Default::default(),
            writer: stream.then_some(mailbox::WRITER),
            front: None,
            sequence: 0,
            uncertain: false,
        };
        let mut attached = false;
        let setup = (|| {
            let count = if stream {
                mailbox::SLOTS
            } else {
                HONOKA_IMAGE_SLOTS
            };
            for (index, slot) in pair.slots[..count].iter_mut().enumerate() {
                let (buffer, bytes) = pair.session.buffer(size, BUFFER_RIGHTS)?;
                // Buffer and image names are temporary. Always release them
                // on failed setup, including with a long-lived shared session.
                let image = (|| {
                    *slot = Some(pair.session.map(buffer, bytes)?);
                    pair.session.packed_image(buffer, desc)
                })();
                let released = pair.session.release(buffer);
                let image = image?;
                let result = (|| {
                    released?;
                    let offer = pair
                        .session
                        .export(image, pair.target.session(), CPU_MAPPING)?;
                    if index == HONOKA_IMAGE_SLOTS {
                        let (base, bytes) = request(
                            port,
                            HONOKA_REQUEST_ATTACH_IMAGE_STREAM,
                            [window, offer.source, offer.token, 0],
                            5,
                        )?;
                        if base == 0
                            || base % core::mem::align_of::<mailbox::Exchange>() != 0
                            || bytes != HONOKA_IMAGE_DAMAGE_BYTES
                            || base.checked_add(bytes).is_none()
                        {
                            return Err(RequestError::Protocol);
                        }
                        pair.target.damage_page = Some(base);
                    } else if pair.target.attach(offer, None)? != index + 1 {
                        return Err(RequestError::Protocol);
                    }
                    attached = true;
                    Ok(())
                })();
                result.and(pair.session.release(image))?;
            }
            Ok(())
        })();
        if let Err(error) = setup {
            if attached {
                let _ = request(port, HONOKA_REQUEST_ABORT_IMAGES, [window, 0, 0, 0], 2);
            }
            return Err(error);
        }
        Ok(pair)
    }

    pub fn commits(&self) -> Word {
        self.sequence
    }

    pub fn extent(&self) -> (Word, Word) {
        (self.target.layout.width, self.target.layout.height)
    }

    fn next(&self) -> Result<Word, RequestError> {
        if self.uncertain || self.session.id() == 0 {
            return Err(RequestError::Protocol);
        }
        Ok(self
            .writer
            .unwrap_or(if self.front == Some(1) { 2 } else { 1 }))
    }

    /// Return a zero-based index for per-image damage tracking.
    pub fn writable_index(&self) -> Result<usize, RequestError> {
        Ok(self.next()? - 1)
    }

    /// The last published image may still be read by the compositor.
    /// Only the first mapping in the returned tuple is writable.
    pub fn buffers(&self) -> Result<(&Mapping, Option<&Mapping>), RequestError> {
        let back = self.slots[self.next()? - 1]
            .as_ref()
            .ok_or(RequestError::Protocol)?;
        let front = self.front.and_then(|slot| self.slots[slot - 1].as_ref());
        Ok((back, front))
    }

    /// For each possible former front, publish its delta to this frame.
    /// Empty means a full repaint. All pixels and lists precede the swap.
    /// The caller sends a notification only on an idle-to-ready transition.
    pub fn publish(
        &mut self,
        changes: [&[gpu::Rect]; mailbox::SLOTS],
    ) -> Result<bool, RequestError> {
        let back = self.next()?;
        let page = self
            .target
            .damage_page
            .filter(|_| self.writer.is_some())
            .ok_or(RequestError::InvalidArgument)?;
        let exchange = unsafe { &*(page as *const mailbox::Exchange) };
        let next_sequence = self.sequence.checked_add(1).ok_or(RequestError::Protocol)?;
        for (i, rects) in changes.iter().enumerate() {
            let Some(dst) = exchange.damage(back, i + 1) else {
                continue;
            };
            if rects.len() > dst.rects.len() {
                return Err(RequestError::InvalidArgument);
            }
            for (word, r) in dst.rects.iter().zip(rects.iter()) {
                word.store(
                    r.packed(self.target.layout)
                        .ok_or(RequestError::InvalidArgument)?,
                    Ordering::Relaxed,
                );
            }
            dst.count.store(rects.len(), Ordering::Relaxed);
        }
        self.uncertain = true;
        let (next, wake) = exchange.publish(back).ok_or(RequestError::Protocol)?;
        self.writer = Some(next);
        self.front = Some(back);
        self.sequence = next_sequence;
        self.uncertain = false;
        Ok(wake)
    }

    pub fn present(&mut self, damage: &[gpu::Rect]) -> Result<(), RequestError> {
        if self.writer.is_some() {
            return Err(RequestError::InvalidArgument);
        }
        let slot = self.next()?;
        if (self.front.is_none() && !damage.is_empty())
            || damage.len() > HONOKA_IMAGE_DAMAGE_LIMIT
            || damage.iter().any(|r| !r.inside(self.target.layout))
        {
            return Err(RequestError::InvalidArgument);
        }
        // A lost reply leaves ownership ambiguous. Never guess which
        // image is free, even if another frame arrives immediately.
        self.uncertain = true;
        let receipt = self
            .target
            .commit_regions(slot, 0, damage)?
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

    pub fn close(&mut self) -> Result<(), RequestError> {
        self.uncertain = true;
        let mut result = Ok(());
        for slot in &mut self.slots {
            if let Some(mut mapping) = slot.take() {
                result = result.and(self.session.unmap(&mut mapping));
            }
        }
        if let ResourceSession::Owned(session) = &mut self.session {
            if session.id() != 0 {
                result = result.and(session.close());
            }
        }
        result = result.and(self.target.release_damage_page());
        result
    }
}

impl Drop for ImageSwapchain<'_> {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
