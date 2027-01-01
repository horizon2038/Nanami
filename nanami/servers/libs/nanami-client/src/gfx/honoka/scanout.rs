//! Streaming KMS clients can write directly to planes owned by Honoka.
//! No producer obtains a display lease or a handle to a desktop buffer.
use super::*;

pub struct ImageStream(Backing);

enum Backing {
    Images(ImageSwapchain<'static>),
    Planes(Planes),
}

struct Planes {
    port: Word,
    window: Word,
    page: Word,
    bytes: Word,
    slots: [Word; scanout::SLOTS],
    layout: gpu::Layout,
    writer: Option<Word>,
    front: Option<Word>,
    sequence: Word,
}

impl ImageStream {
    pub fn open(
        display: Word,
        port: Word,
        window: Word,
        width: Word,
        height: Word,
    ) -> Result<Self, RequestError> {
        use gpu::display::{DIRECT_SCANOUT, QUEUED_SCANOUT};
        let layout = gpu::Layout::new(width, height, 0).ok_or(RequestError::Unsupported)?;
        let required = DIRECT_SCANOUT | QUEUED_SCANOUT;
        if layout.stride == width * 4
            && gpu::display::info(display).is_ok_and(|d| d.features & required == required)
        {
            match request(
                port,
                HONOKA_REQUEST_OPEN_SCANOUT_STREAM,
                [window, width, height, 0],
                4,
            ) {
                Ok(reply) => match Planes::map(port, window, layout, reply) {
                    Ok(planes) => return Ok(Self(Backing::Planes(planes))),
                    Err(error) => {
                        // A failed setup can only be retried after Honoka
                        // acknowledges that no image is in use.
                        request(port, HONOKA_REQUEST_ABORT_IMAGES, [window, 0, 0, 0], 2)?;
                        if !matches!(error, RequestError::Status(_) | RequestError::Unsupported) {
                            return Err(error);
                        }
                    }
                },
                Err(RequestError::Status(_) | RequestError::Unsupported) => (),
                Err(error) => return Err(error),
            }
        }
        ImageSwapchain::open_stream(display, port, window, width, height)
            .map(|images| Self(Backing::Images(images)))
    }

    pub fn extent(&self) -> (Word, Word) {
        match &self.0 {
            Backing::Images(images) => images.extent(),
            Backing::Planes(p) => (p.layout.width, p.layout.height),
        }
    }

    pub fn commits(&self) -> Word {
        match &self.0 {
            Backing::Images(images) => images.commits(),
            Backing::Planes(p) => p.sequence,
        }
    }

    pub fn writable_index(&self) -> Result<usize, RequestError> {
        match &self.0 {
            Backing::Images(images) => images.writable_index(),
            Backing::Planes(p) => p.writer.ok_or(RequestError::Protocol),
        }
    }

    /// A software cursor may have changed pixels outside the guest damage.
    pub fn needs_repair(&self) -> Result<bool, RequestError> {
        match &self.0 {
            Backing::Images(_) => Ok(false),
            Backing::Planes(p) => Ok(p.exchange().frames[self.writable_index()?].overlaid()),
        }
    }

    /// The previous complete frame is a read-only repair source. Only
    /// the first address may be written, and only until publication.
    pub fn buffers(&self, full_overwrite: bool) -> Result<(Word, Option<Word>), RequestError> {
        match &self.0 {
            Backing::Images(images) => {
                let (back, front) = images.buffers()?;
                Ok((
                    back.address(),
                    front.filter(|_| !full_overwrite).map(|m| m.address()),
                ))
            }
            Backing::Planes(p) => {
                let back = p.slots[self.writable_index()?];
                let Some(i) = p.front.filter(|_| !full_overwrite) else {
                    return Ok((back, None));
                };
                let front = if p.exchange().frames[i].protect_for_read() {
                    p.slots[i]
                } else {
                    if p.bytes == HONOKA_IMAGE_DAMAGE_BYTES {
                        return Err(RequestError::Protocol);
                    }
                    let reply = request(
                        p.port,
                        HONOKA_REQUEST_SCANOUT_SNAPSHOT,
                        [p.window, i, p.sequence, 0],
                        4,
                    )?;
                    if reply != (0, 0) {
                        return Err(RequestError::Protocol);
                    }
                    fence(Ordering::Acquire);
                    p.page + HONOKA_IMAGE_DAMAGE_BYTES
                };
                Ok((back, Some(front)))
            }
        }
    }

    pub fn publish(
        &mut self,
        changes: [&[gpu::Rect]; scanout::SLOTS],
    ) -> Result<bool, RequestError> {
        match &mut self.0 {
            Backing::Images(images) => images.publish(core::array::from_fn(|i| changes[i])),
            Backing::Planes(p) => {
                let back = p.writer.ok_or(RequestError::Protocol)?;
                let sequence = p.sequence.checked_add(1).ok_or(RequestError::Protocol)?;
                let exchange = unsafe { &*(p.page as *const scanout::Exchange) };
                let frame = &exchange.frames[back];
                let rects = p.front.map_or(&[][..], |i| changes[i]);
                store_damage(&frame.damage, rects, p.layout)?;
                frame.offer_cursor(rects.is_empty() && p.bytes != HONOKA_IMAGE_DAMAGE_BYTES);
                frame.sequence.store(sequence, Ordering::Relaxed);
                // If the exchange is malformed, neither slot is known to
                // be writable. Leave the stream poisoned.
                p.writer = None;
                let (next, wake) = exchange.publish(back).ok_or(RequestError::Protocol)?;
                p.writer = Some(next);
                p.front = Some(back);
                p.sequence = sequence;
                Ok(wake)
            }
        }
    }
}

impl Planes {
    fn exchange(&self) -> &scanout::Exchange {
        unsafe { &*(self.page as *const scanout::Exchange) }
    }

    fn map(
        port: Word,
        window: Word,
        layout: gpu::Layout,
        (page, area): (Word, Word),
    ) -> Result<Self, RequestError> {
        if page == 0
            || page % core::mem::align_of::<scanout::Exchange>() != 0
            || page.checked_add(area).is_none()
            || (area != HONOKA_IMAGE_DAMAGE_BYTES
                && area != HONOKA_IMAGE_DAMAGE_BYTES + layout.bytes)
        {
            return Err(RequestError::Protocol);
        }
        let mut planes = Self {
            port,
            window,
            page,
            bytes: area,
            slots: [0; scanout::SLOTS],
            layout,
            writer: Some(scanout::WRITER),
            front: None,
            sequence: 0,
        };
        for i in 0..scanout::SLOTS {
            let (base, bytes) =
                request(port, HONOKA_REQUEST_MAP_SCANOUT_IMAGE, [window, i, 0, 0], 3)?;
            let end = base.checked_add(bytes).ok_or(RequestError::Protocol)?;
            if base == 0
                || base % core::mem::align_of::<u32>() != 0
                || bytes != layout.bytes
                || (base < page + area && end > page)
                || planes.slots[..i]
                    .iter()
                    .any(|&addr| base < addr + bytes && end > addr)
            {
                return Err(RequestError::Protocol);
            }
            planes.slots[i] = base;
        }
        Ok(planes)
    }
}

impl Drop for Planes {
    fn drop(&mut self) {
        for &addr in &self.slots {
            if addr != 0 {
                let _ = nanami_runtime::request_mapping_release(addr, self.layout.bytes);
            }
        }
        let _ = nanami_runtime::request_mapping_release(self.page, self.bytes);
    }
}
