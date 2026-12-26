//! A pair of CPU-mapped presentation images. The caller owns the window
//! and finishes writing the back image before presenting it. This client
//! is shared by native WSI and the Linux virtual KMS primary plane.
use super::*;
use crate::gpu::{
    resource::{BUFFER_RIGHTS, CPU_MAPPING},
    session::{Mapping, Session},
};

pub struct ImageSwapchain {
    target: ImageTarget,
    session: Session,
    slots: [Option<Mapping>; HONOKA_IMAGE_SLOTS],
    front: Option<Word>,
    sequence: Word,
    uncertain: bool,
}

impl ImageSwapchain {
    pub fn open(
        display: Word,
        port: Word,
        window: Word,
        width: Word,
        height: Word,
    ) -> Result<Self, RequestError> {
        let target = ImageTarget::open(port, window)?;
        let desc = target.descriptor();
        if (desc.width as Word, desc.height as Word) != (width, height) {
            return Err(RequestError::Unsupported);
        }
        let size = desc.packed_bytes().ok_or(RequestError::Protocol)?;
        let mut pair = Self {
            target,
            session: Session::open(display)?,
            slots: Default::default(),
            front: None,
            sequence: 0,
            uncertain: false,
        };
        let mut attached = false;
        let setup = (|| {
            for (index, slot) in pair.slots.iter_mut().enumerate() {
                let (buffer, bytes) = pair.session.buffer(size, BUFFER_RIGHTS)?;
                *slot = Some(pair.session.map(buffer, bytes)?);
                let image = pair.session.packed_image(buffer, desc)?;
                let offer = pair
                    .session
                    .export(image, pair.target.session(), CPU_MAPPING)?;
                if pair.target.attach(offer, None)? != index + 1 {
                    return Err(RequestError::Protocol);
                }
                attached = true;
                pair.session.release(image)?;
                pair.session.release(buffer)?;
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
        Ok(if self.front == Some(1) { 2 } else { 1 })
    }

    /// The front may still be read by the compositor. Only the other
    /// mapping is writable until the next confirmed release.
    pub fn buffers(&self) -> Result<(&Mapping, Option<&Mapping>), RequestError> {
        let back = self.slots[self.next()? - 1]
            .as_ref()
            .ok_or(RequestError::Protocol)?;
        let front = self.front.and_then(|slot| self.slots[slot - 1].as_ref());
        Ok((back, front))
    }

    pub fn present(&mut self, damage: &[gpu::Rect]) -> Result<(), RequestError> {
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
        if self.session.id() != 0 {
            result = result.and(self.session.close());
        }
        result
    }
}

impl Drop for ImageSwapchain {
    fn drop(&mut self) {
        let _ = self.close();
    }
}
