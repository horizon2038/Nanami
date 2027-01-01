//! Keep the latched and queued planes immutable. A producer that outruns
//! the display can compose one complete frame in a separate spare.
use super::{gpu, Framebuffer, Rect};
use alloc::rc::Rc;
use core::sync::atomic::{fence, Ordering};
use nanami_runtime::{RequestError, Word};

pub(super) struct Front {
    pub(super) surface: gpu::Surface,
    image: gpu::display::Image,
    point: u64,
    damage: [gpu::Rect; gpu::display::MAX_DAMAGE],
    count: usize,
    queued: bool,
    pending: Option<gpu::display::QueuedScanout>,
    // The two desktop render targets stay private even when a window
    // replaces the primary. Keep these references through close/teardown.
    displayed: Option<Rc<StreamPlane>>,
    queued_stream: Option<Rc<StreamPlane>>,
    extra: Extra,
}

struct Plane {
    surface: gpu::Surface,
    image: gpu::display::Image,
}

pub(crate) struct StreamPlane(Option<Plane>);

impl StreamPlane {
    pub(crate) fn surface(&self) -> &gpu::Surface {
        &self.0.as_ref().unwrap().surface
    }
}

impl Drop for StreamPlane {
    fn drop(&mut self) {
        if let Some(plane) = self.0.take() {
            plane.release();
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Stage {
    Idle,
    Drawing,
    Ready,
}

// No extra allocation until a full repaint has actually waited for
// vblank. During Drawing and Ready the slot holds the immutable queued
// plane, and Framebuffer keeps the same target throughout composition.
enum Extra {
    Cold,
    Requested,
    Unavailable,
    Allocated(Plane, Stage),
}

impl Plane {
    fn new(port: Word, layout: gpu::Layout, accelerated: Word) -> Result<Self, RequestError> {
        let surface = gpu::display::create_scanout(port, layout, accelerated)?;
        let image = match gpu::display::Image::import(&surface) {
            Ok(image) => image,
            Err(error) => {
                let _ = gpu::destroy(&surface);
                return Err(error);
            }
        };
        if let Err(error) = image.test_scanout() {
            let _ = image.release();
            let _ = gpu::destroy(&surface);
            return Err(error);
        }
        Ok(Self { surface, image })
    }

    fn release(self) {
        if self.image.release().is_ok() {
            let _ = gpu::destroy(&self.surface);
        }
    }
}

impl Front {
    fn new(port: Word, layout: gpu::Layout, accelerated: Word) -> Result<Self, RequestError> {
        let Plane { surface, image } = Plane::new(port, layout, accelerated)?;
        Ok(Self {
            surface,
            image,
            point: 0,
            queued: false,
            pending: None,
            displayed: None,
            queued_stream: None,
            extra: Extra::Cold,
            damage: [gpu::Rect::default(); gpu::display::MAX_DAMAGE],
            count: 0,
        })
    }

    // Track original screen damage separately. Carrying the entire
    // repair forward would gradually turn every update into a full flush.
    fn writes(
        &self,
        current: &[gpu::Rect],
        limit: usize,
    ) -> ([gpu::Rect; gpu::display::MAX_DAMAGE], usize) {
        let mut all = [Rect::EMPTY; 2 * gpu::display::MAX_DAMAGE];
        let mut count = 0;
        for r in current.iter().chain(&self.damage[..self.count]) {
            if all[..count].iter().any(|old| {
                old.x <= r.x as i32
                    && old.y <= r.y as i32
                    && old.x + old.width >= (r.x + r.width) as i32
                    && old.y + old.height >= (r.y + r.height) as i32
            }) {
                continue;
            }
            all[count] = Rect::new(r.x as i32, r.y as i32, r.width as i32, r.height as i32);
            count += 1;
        }
        let count = super::compact_present_damage(&mut all[..count], limit);
        let mut writes = [gpu::Rect::default(); gpu::display::MAX_DAMAGE];
        for (target, r) in writes.iter_mut().zip(&all[..count]) {
            *target = gpu::Rect {
                x: r.x as Word,
                y: r.y as Word,
                width: r.width as Word,
                height: r.height as Word,
            };
        }
        (writes, count)
    }

    pub(super) fn release(self) {
        if let Extra::Allocated(plane, _) = self.extra {
            plane.release();
        }
        Plane { surface: self.surface, image: self.image }.release();
    }
}

impl Framebuffer {
    pub(crate) fn stream_plane(
        &self, width: Word, height: Word,
    ) -> Result<Rc<StreamPlane>, RequestError> {
        let front = self.direct.as_ref().ok_or(RequestError::Unsupported)?;
        let surface = &front.surface;
        let layout = surface.layout;
        if !self.healthy() || !front.queued || front.point == 0 || front.pending.is_some()
            || (width, height) != (layout.width, layout.height) || layout.stride != width * 4
        {
            return Err(RequestError::Unsupported);
        }
        let plane = Plane::new(surface.port, layout, surface.accelerated)?;
        Ok(Rc::new(StreamPlane(Some(plane))))
    }

    pub(crate) fn displaying_stream(&self) -> bool {
        self.direct.as_ref().is_some_and(|front| front.displayed.is_some())
    }

    /// Take a reference before the first possibly posted command. A lost
    /// reply must never allow the producer to reuse either display plane.
    pub(crate) fn present_stream(&mut self, plane: &Rc<StreamPlane>) -> Result<bool, RequestError> {
        if !self.healthy() || self.drawing_ahead() {
            return Ok(false);
        }
        let front = self.direct.as_mut().ok_or(RequestError::Protocol)?;
        if front.pending.is_some() || !front.queued {
            return Ok(false);
        }
        if front.displayed.as_ref().is_some_and(|p| Rc::ptr_eq(p, plane)) {
            return Ok(true);
        }
        front.queued_stream = Some(plane.clone());
        fence(Ordering::Release);
        // Repairs can cover more pixels than the damage relative to the
        // last publication. Empty writes requests a full cache writeback.
        match plane.0.as_ref().unwrap().image.queue_scanout(&[]) {
            Ok(flip) if flip.delay_us() != 0 => front.pending = Some(flip),
            Ok(flip) => self.poll_flip(flip)?,
            Err(error) => self.finish_scanout(Err(error))?,
        }
        Ok(true)
    }

    pub(crate) fn supports_queued_scanout(&self) -> bool {
        self.direct.as_ref().is_some_and(|front| {
            front.image.features & gpu::display::QUEUED_SCANOUT != 0
        })
    }

    pub(crate) fn enable_queued_scanout(&mut self) {
        if let Some(front) = &mut self.direct {
            front.queued = front.image.features & gpu::display::QUEUED_SCANOUT != 0;
        }
    }

    pub(crate) fn drawing_ahead(&self) -> bool {
        self.direct.as_ref().is_some_and(|front| {
            matches!(front.extra, Extra::Allocated(_, Stage::Drawing))
        })
    }

    fn full_repaint(&self, rects: &[Rect]) -> bool {
        rects == [Rect::new(0, 0, self.screen.width as i32, self.screen.height as i32)]
    }

    pub(crate) fn can_render_ahead(&self, rects: &[Rect]) -> bool {
        self.direct.as_ref().is_some_and(|front| {
            front.pending.is_some()
                && front.queued_stream.is_none() && front.displayed.is_none()
                && matches!(front.extra, Extra::Cold | Extra::Allocated(_, Stage::Idle))
                && self.full_repaint(rects)
                && self.healthy()
        })
    }

    // Only a guaranteed replacement of every pixel can use an arbitrarily
    // old spare. Sparse updates still need the previous frame for repair.
    pub(crate) fn try_begin_repaint(&mut self, rects: &[Rect]) -> bool {
        if self.scanout_delay_us().is_none() {
            return true;
        }
        if !self.can_render_ahead(rects) {
            return false;
        }
        let (Some(front), Some(image), Some(surface)) =
            (&mut self.direct, &mut self.image, &mut self.gpu)
        else {
            return false;
        };
        match &mut front.extra {
            Extra::Cold => {
                front.extra = Extra::Requested;
                false
            }
            Extra::Allocated(plane, stage) if *stage == Stage::Idle => {
                core::mem::swap(image, &mut plane.image);
                core::mem::swap(surface, &mut plane.surface);
                self.vaddr = surface.address;
                *stage = Stage::Drawing;
                true
            }
            _ => false,
        }
    }

    pub(crate) fn scanout_delay_us(&self) -> Option<Word> {
        Some(self.direct.as_ref()?.pending.as_ref()?.delay_us())
    }

    pub(crate) fn poll_scanout(&mut self) -> Result<(), RequestError> {
        let Some(flip) = self.direct.as_mut().and_then(|front| front.pending.take()) else {
            return Ok(());
        };
        self.poll_flip(flip)
    }

    fn poll_flip(&mut self, flip: gpu::display::QueuedScanout) -> Result<(), RequestError> {
        use gpu::display::ScanoutPoll;
        match flip.poll() {
            Ok(ScanoutPoll::Pending(next)) => {
                self.direct.as_mut().ok_or(RequestError::Protocol)?.pending = Some(next);
                Ok(())
            }
            Ok(ScanoutPoll::Presented(point)) => self.finish_scanout(Ok(point)),
            Err(error) => self.finish_scanout(Err(error)),
        }
    }

    pub(crate) fn retire_scanout(&mut self) -> Result<(), RequestError> {
        // Completing the first point can immediately queue the one
        // prepared frame. Both have to drain before teardown.
        while let Some(flip) = self.direct.as_mut().and_then(|front| front.pending.take()) {
            self.finish_scanout(flip.wait())?;
        }
        Ok(())
    }

    // Called only for a fresh screen before composition. Keep the
    // original copy target if the second plane allocation is rejected.
    pub(super) fn enable_scanout(&mut self) -> Result<(), RequestError> {
        let surface = self.gpu.as_ref().ok_or(RequestError::Unsupported)?;
        let image = self.image.as_ref().ok_or(RequestError::Unsupported)?;
        let spare = Front::new(surface.port, surface.layout, surface.accelerated)?;
        if image.test_scanout().is_err() {
            let replacement = match Plane::new(surface.port, surface.layout, surface.accelerated) {
                Ok(value) => value,
                Err(error) => {
                    spare.release();
                    return Err(error);
                }
            };
            self.vaddr = replacement.surface.address;
            if let Some(old) = self.image.replace(replacement.image) {
                let _ = old.release();
            }
            if let Some(old) = self.gpu.replace(replacement.surface) {
                let _ = gpu::destroy(&old);
            }
        }
        self.direct = Some(spare);
        nanami_runtime::println!("[honoka] direct scanout buffers ready");
        Ok(())
    }

    // The back image is one frame behind. Repair only the preceding
    // frame's changes that won't be painted over. Never write the front.
    pub(crate) fn prepare_scanout(&self, repaint: &[Rect]) {
        let Some(front) = &self.direct else { return };
        if !self.writable() {
            return;
        }
        let to_rect = |r: gpu::Rect| {
            Rect::new(r.x as i32, r.y as i32, r.width as i32, r.height as i32)
        };
        for old in &front.damage[..front.count] {
            let mut repairs = [Rect::EMPTY; 16];
            repairs[0] = to_rect(*old);
            let mut n = 1;
            for r in repaint.iter().filter_map(|&r| self.clip_present_rect(r)).map(to_rect) {
                // Traverse backwards. Swapping in the tail only moves a
                // piece already checked against this repaint.
                for i in (0..n).rev() {
                    let Some(overlap) = super::intersect_rect(repairs[i], r) else { continue };
                    let parts = repairs[i].outside(overlap);
                    let count = parts.iter().filter(|p| !p.is_empty()).count();
                    if n - 1 + count > repairs.len() {
                        // A fragmented frame can copy extra pixels. The
                        // normal repaint still overwrites them.
                        continue;
                    }
                    n -= 1;
                    repairs[i] = repairs[n];
                    for part in parts.into_iter().filter(|p| !p.is_empty()) {
                        repairs[n] = part;
                        n += 1;
                    }
                }
                if n == 0 {
                    break;
                }
            }
            // Both planes have the same validated 32-bit linear layout.
            // Use the packed-frame path for any full-width bands left over.
            for r in &repairs[..n] {
                self.blit_bgra32_from_alpha(
                    r.x, r.y, r.width, r.height, front.surface.address,
                    front.surface.layout.bytes, front.surface.layout.stride / 4,
                    r.x as usize, r.y as usize, u8::MAX,
                );
            }
        }
    }

    pub(crate) fn present_composited(&mut self, rects: &[Rect]) -> Result<(), RequestError> {
        if self.direct.is_none() {
            return self.present(rects);
        }
        if !self.writable() {
            return Err(RequestError::Transport);
        }
        if rects.len() > self.present_batch_size()
            || (self.drawing_ahead() && !self.full_repaint(rects))
        {
            return Err(RequestError::InvalidArgument);
        }
        let mut damage = [gpu::Rect::default(); gpu::display::MAX_DAMAGE];
        let mut count = 0;
        for rect in rects.iter().filter_map(|&r| self.clip_present_rect(r)) {
            damage[count] = rect;
            count += 1;
        }
        if count == 0 {
            return Ok(());
        }
        let front = self.direct.as_mut().ok_or(RequestError::Protocol)?;
        if let Extra::Allocated(_, stage @ Stage::Drawing) = &mut front.extra {
            // The earlier plane is still in flight. Its completion
            // will submit this finished image with a full writeback.
            *stage = Stage::Ready;
            return Ok(());
        }
        let image = self.image.as_ref().ok_or(RequestError::Protocol)?;
        fence(Ordering::Release);
        let (writes, write_count) = front.writes(&damage[..count], image.max_damage());
        let writes = &writes[..write_count];
        // Keep the damage with the pending point. Both images are immutable
        // until the driver acknowledges it. New damage stays on the live list.
        front.damage = damage;
        front.count = count;
        let submitted = if front.queued && front.point != 0 {
            match image.queue_scanout(writes) {
                Ok(flip) if flip.delay_us() != 0 => {
                    front.pending = Some(flip);
                    return Ok(());
                }
                Ok(flip) => return self.poll_flip(flip),
                Err(error) => Err(error),
            }
        } else {
            // Establish the display lease and cursor before the event loop.
            image.scanout_writes(writes)
        };
        self.finish_scanout(submitted)
    }

    fn finish_scanout(
        &mut self, submitted: Result<gpu::display::PresentResult, RequestError>,
    ) -> Result<(), RequestError> {
        let front = self.direct.as_mut().ok_or(RequestError::Protocol)?;
        let image = self.image.as_mut().ok_or(RequestError::Protocol)?;
        let surface = self.gpu.as_mut().ok_or(RequestError::Protocol)?;
        let result = match submitted {
            Ok(result) if result.released == front.point => result,
            other => {
                // A missing/mismatched acknowledgement leaves both
                // mappings owned by a potential display reader.
                self.gpu_failed.set(true);
                return Err(other.err().unwrap_or(RequestError::Protocol));
            }
        };
        fence(Ordering::Acquire);
        if let Some(plane) = front.queued_stream.take() {
            front.displayed = Some(plane);
            front.point = result.presented;
            return Ok(());
        }
        // The first composited repaint after a stream covers the entire
        // screen. Only its successful latch releases the external plane.
        front.displayed = None;
        if let Extra::Allocated(plane, stage) = &mut front.extra {
            if *stage != Stage::Idle {
                // Release the previous front to the spare slot. The
                // rendering target may still be in use by the worker.
                core::mem::swap(&mut front.image, &mut plane.image);
                core::mem::swap(&mut front.surface, &mut plane.surface);
                front.point = result.presented;
                let ready = *stage == Stage::Ready;
                *stage = Stage::Idle;
                if ready {
                    let full = Rect::new(0, 0, self.screen.width as i32, self.screen.height as i32);
                    return self.present_composited(&[full]);
                }
                return Ok(());
            }
        }
        core::mem::swap(&mut front.image, image);
        core::mem::swap(&mut front.surface, surface);
        self.vaddr = surface.address;
        if matches!(front.extra, Extra::Requested) {
            // TEST_SCANOUT is valid only after the previous point retires.
            front.extra = match Plane::new(surface.port, surface.layout, surface.accelerated) {
                Ok(plane) => Extra::Allocated(plane, Stage::Idle),
                Err(_) => Extra::Unavailable,
            };
        }
        let first = front.point == 0;
        if first {
            nanami_runtime::println!("[honoka] first direct scanout latched point={}", result.presented);
        }
        front.point = result.presented;
        if first {
            if let Some(refresh) = option_env!("NANAMI_HONOKA_REFRESH_MILLIHZ")
                .and_then(|s| s.parse::<u32>().ok()).filter(|&v| v != 0)
            {
                if let Err(error) = self.select_refresh(refresh) {
                    nanami_runtime::println!("[honoka] refresh {} mHz unavailable: {:?}", refresh, error);
                    if self.gpu_failed.get() {
                        return Err(error);
                    }
                }
            }
        }
        Ok(())
    }

    /// Only Honoka owns the display. Run once after establishing ownership
    /// and before attaching the independent cursor. No app supplies timings.
    pub(crate) fn select_refresh(&mut self, refresh: u32) -> Result<(), RequestError> {
        use gpu::display::{mode, ATOMIC_COMMIT, MODESET};
        let image = self.image.as_ref().ok_or(RequestError::Unsupported)?;
        let port = self.gpu.as_ref().ok_or(RequestError::Unsupported)?.port;
        if !self.writable() || self.scanout_delay_us().is_some() || self.displaying_stream() || refresh == 0
            || image.features & (MODESET | ATOMIC_COMMIT) != (MODESET | ATOMIC_COMMIT)
            || self.direct.as_ref().is_none_or(|front| front.point == 0)
        {
            return Err(RequestError::Unsupported);
        }
        let active = mode(port, 0)?.ok_or(RequestError::Protocol)?;
        let mut selected = None;
        for ordinal in 1..=256 {
            let Some(candidate) = mode(port, ordinal)? else { break };
            if candidate.refresh_millihz == refresh && candidate.width == active.width
                && candidate.height == active.height && candidate.stride_bytes == active.stride_bytes
            {
                selected = Some(candidate);
                break;
            }
        }
        let target = selected.ok_or(RequestError::Unsupported)?;
        image.test_modeset(target)?;
        // Repair the spare from the latched frame. Both images are
        // identical on success, so the next frame needs no repair.
        self.prepare_scanout(&[]);
        let front = self.direct.as_mut().ok_or(RequestError::Protocol)?;
        let image = self.image.as_mut().ok_or(RequestError::Protocol)?;
        let surface = self.gpu.as_mut().ok_or(RequestError::Protocol)?;
        fence(Ordering::Release);
        let result = match image.modeset_scanout(target) {
            Ok(result) if result.released == front.point => result,
            Err(error @ RequestError::Status(_)) if matches!(mode(port, 0), Ok(Some(current)) if current == active) => {
                return Err(error);
            }
            other => {
                // Missing reply or failed rollback. Neither mapping can
                // safely become a drawing target until ownership is known.
                self.gpu_failed.set(true);
                return Err(other.err().unwrap_or(RequestError::Protocol));
            }
        };
        fence(Ordering::Acquire);
        core::mem::swap(&mut front.image, image);
        core::mem::swap(&mut front.surface, surface);
        self.vaddr = surface.address;
        front.point = result.presented;
        front.count = 0;
        nanami_runtime::println!("[honoka] display refresh requested={} mHz latched point={}", refresh, result.presented);
        Ok(())
    }
}
