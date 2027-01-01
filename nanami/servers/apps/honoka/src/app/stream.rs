//! An optional, display-sized stream. Only its producer maps the fresh
//! planes. The compositor alone can queue a plane or observe its release.
use super::*;
use crate::framebuffer::{intersect_rect, CursorPlane, Framebuffer, StreamPlane};
use alloc::rc::Rc;
use nanami_client::gfx::honoka::{
    scanout, HONOKA_REQUEST_SCANOUT_SNAPSHOT, HONOKA_WINDOW_OPACITY_OPAQUE,
};

pub(super) struct Stream {
    pub(super) id: Word,
    page: Word,
    bytes: Word,
    overlay: Option<Rect>,
    snapshot_ready: bool,
    presented: bool,
    planes: [Rc<StreamPlane>; scanout::SLOTS],
    mapped: Word,
    current: Word,
    spare: Word,
    sequence: Word,
    deferred: bool,
    failed: bool,
}

impl Stream {
    // Both mappings have the same packed layout. Every rectangle here
    // comes from Honoka's own clipped cursor bounds, never the producer.
    fn save(&self, rect: Rect) {
        let source = self.planes[self.current].surface();
        let dest = self.page + HONOKA_IMAGE_DAMAGE_BYTES;
        if rect.is_empty() {
            return;
        }
        let stride = source.layout.stride;
        let bytes = rect.width as Word * 4;
        for row in rect.y..rect.y + rect.height {
            let offset = row as Word * stride + rect.x as Word * 4;
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (source.address + offset) as *const u8,
                    (dest + offset) as *mut u8,
                    bytes,
                );
            }
        }
    }

    /// Only pay for the rest of the image on a switch back to composition
    /// or a sparse repair. The pointer's underlay was saved before drawing.
    fn snapshot(&mut self) -> Option<ImageView> {
        let saved = self.overlay?;
        let layout = self.planes[self.current].surface().layout;
        if !self.snapshot_ready {
            let full = Rect::new(0, 0, layout.width as i32, layout.height as i32);
            for part in full.outside(saved) {
                self.save(part);
            }
            fence(Ordering::Release);
            self.snapshot_ready = true;
        }
        Some(ImageView::packed(
            self.page + HONOKA_IMAGE_DAMAGE_BYTES,
            layout.width,
            layout.height,
        ))
    }
}

impl Drop for Stream {
    fn drop(&mut self) {
        let _ = nanami_runtime::request_mapping_release(self.page, self.bytes);
    }
}

impl Compositor {
    pub(super) fn open_scanout(
        &mut self,
        index: usize,
        owner: Word,
        width: Word,
        height: Word,
    ) -> Reply {
        if option_env!("NANAMI_HONOKA_STREAM_SCANOUT") == Some("0")
            || self.images.stream.is_some()
            || !self.framebuffer.supports_queued_scanout()
            || (width, height)
                != (
                    self.framebuffer.screen().width,
                    self.framebuffer.screen().height,
                )
        {
            return Err(RequestError::Unsupported);
        }
        // The driver tests a new plane only between flips. Never give
        // another process an alias to an existing desktop render target.
        self.retire_scanout();
        let allocate = || self.framebuffer.stream_plane(width, height);
        let planes = [allocate()?, allocate()?, allocate()?, allocate()?];
        let mut bytes = HONOKA_IMAGE_DAMAGE_BYTES;
        if matches!(self.cursor_plane, CursorPlane::Composited) {
            bytes += planes[0].surface().layout.bytes;
        }
        let (page, remote) = nanami_runtime::request_shared_memory(owner, bytes)?;
        unsafe { &*(page as *const scanout::Exchange) }.init();
        self.images.stream = Some(Stream {
            id: self.windows[index].id,
            page,
            bytes,
            overlay: None,
            snapshot_ready: false,
            presented: false,
            planes,
            mapped: 0,
            current: scanout::READER,
            spare: scanout::SPARE,
            sequence: 0,
            deferred: false,
            failed: false,
        });
        self.windows[index].surface = Surface::Registered(None);
        Ok((remote, bytes))
    }

    pub(super) fn scanout_request(
        &mut self,
        index: usize,
        owner: Word,
        code: Word,
        [slot, b, c]: [Word; 3],
    ) -> Reply {
        let stream = self.images.stream.as_mut().ok_or(INVALID)?;
        match code {
            HONOKA_REQUEST_MAP_SCANOUT_IMAGE if slot == stream.mapped && (b, c) == (0, 0) => {
                let surface = stream.planes.get(slot).ok_or(INVALID)?.surface();
                let bytes = surface.layout.bytes;
                let peer = nanami_runtime::request_mapping_share(owner, surface.address, bytes)?;
                stream.mapped += 1;
                Ok((peer, bytes))
            }
            HONOKA_REQUEST_SCANOUT_SNAPSHOT
                if slot == stream.current && b == stream.sequence && c == 0 =>
            {
                stream.snapshot().ok_or(INVALID)?;
                Ok((0, 0))
            }
            HONOKA_REQUEST_ABORT_IMAGES if [slot, b, c] == [0; 3] && stream.sequence == 0 => {
                self.images.stream = None;
                self.windows[index].surface = Surface::EMPTY;
                Ok((0, 0))
            }
            _ => Err(INVALID),
        }
    }

    /// A producer keeps replacing the ready slot while the two display
    /// references are pinned. Its wakeup can already have been consumed.
    pub(in super::super) fn resume_scanout_stream(&mut self) {
        let Some(stream) = self.images.stream.as_ref() else {
            return;
        };
        if !stream.deferred || self.scanout_delay_us().is_some() {
            return;
        }
        if let Some(index) = self
            .windows
            .iter()
            .position(|w| w.used && w.id == stream.id)
        {
            self.acquire_scanout(index);
        }
    }

    pub(super) fn acquire_scanout(&mut self, index: usize) {
        #[cfg(honoka_vulkan)]
        if self.frame.defer_stream() {
            return;
        }
        let window = self.windows[index];
        let Some(s) = self.images.stream.as_mut() else {
            return;
        };
        if s.mapped != scanout::SLOTS || s.failed || !self.framebuffer.healthy() {
            return;
        }
        s.deferred = self.framebuffer.scanout_delay_us().is_some();
        if s.deferred {
            return;
        }
        // If the previous primary is still visible while newer frames
        // have arrived, retain it and discard the unpresented one.
        let (release, keep) = if Rc::strong_count(&s.planes[s.spare]) == 1 {
            (s.spare, s.current)
        } else if Rc::strong_count(&s.planes[s.current]) == 1 {
            (s.current, s.spare)
        } else {
            return;
        };
        let channel = unsafe { &*(s.page as *const scanout::Exchange) };
        let incoming = channel.acquire(release, keep).and_then(|slot| {
            let Some(slot) = slot else { return Ok(None) };
            let sequence = channel.frames[slot].sequence.load(Ordering::Relaxed);
            if sequence <= s.sequence {
                return Err(());
            }
            Ok(Some((slot, sequence)))
        });
        let (next, seq) = match incoming {
            Ok(Some(update)) => update,
            Ok(None) => return,
            Err(()) => {
                s.failed = true;
                self.windows[index].surface = Surface::Registered(None);
                self.mark_dirty(window.content_rect());
                return;
            }
        };
        s.overlay = None;
        s.snapshot_ready = false;
        s.current = next;
        s.spare = keep;
        let frame = &channel.frames[next];
        let full = s.sequence == 0 || seq - s.sequence != 1;
        s.sequence = seq;
        let surface = s.planes[next].surface();
        let layout = surface.layout;
        self.windows[index].surface = Surface::Registered(Some(ImageView::packed(
            surface.address,
            layout.width,
            layout.height,
        )));
        if window.visible {
            self.stream_damage(window.content_rect(), layout, &frame.damage, full);
        }
    }

    pub(in super::super) fn prepare_stream_composition(&mut self) {
        let Some(s) = self.images.stream.as_mut() else {
            return;
        };
        if s.failed || s.overlay.is_none() {
            return;
        }
        if let Some(window) = self.windows.iter_mut().find(|w| w.used && w.id == s.id) {
            window.surface = Surface::Registered(s.snapshot());
        }
    }

    pub(in super::super) fn present_scanout_stream(&mut self) -> bool {
        let Some(s) = self.images.stream.as_ref() else {
            return false;
        };
        if self.drag_outline_visible
            || self.framebuffer.drawing_ahead()
            || s.failed
            || s.overlay.is_some()
            || !self.framebuffer.healthy()
        {
            return false;
        }
        let Some(window) = self.windows.iter().rev().find(|w| w.used && w.visible) else {
            return false;
        };
        let Surface::Registered(Some(view)) = window.surface else {
            return false;
        };
        let plane = &s.planes[s.current];
        if window.id != s.id
            || window.opacity != HONOKA_WINDOW_OPACITY_OPAQUE
            || window.content_rect() != self.screen_rect()
            || plane.surface().address != view.address
        {
            return false;
        }
        let before = self.profile.now();
        if !matches!(self.cursor_plane, CursorPlane::Active(_)) {
            // No hardware sprite. Only the newest, unlatched frame can
            // be painted. A pointer move on a live plane must recompose.
            if s.bytes == HONOKA_IMAGE_DAMAGE_BYTES || Rc::strong_count(plane) != 1 {
                return false;
            }
            let Some(rect) = intersect_rect(self.cursor_rect(), self.screen_rect()) else {
                return false;
            };
            let surface = plane.surface();
            let Ok(target) = Framebuffer::new(
                surface.port,
                surface.address,
                surface.layout.bytes,
                self.framebuffer.screen(),
            ) else {
                return false;
            };
            let channel = unsafe { &*(s.page as *const scanout::Exchange) };
            if !channel.frames[s.current].try_overlay() {
                return false;
            }
            s.save(rect);
            self.paint_cursor(&target, rect);
            self.images.stream.as_mut().unwrap().overlay = Some(rect);
        }
        let composited = self.profile.now();
        let s = self.images.stream.as_mut().unwrap();
        match self.framebuffer.present_stream(&s.planes[s.current]) {
            Ok(true) => {
                if !s.presented {
                    s.presented = true;
                    nanami_runtime::println!(
                        "[honoka] fullscreen stream queued {}x{} software-cursor={}",
                        view.width,
                        view.height,
                        s.overlay.is_some(),
                    );
                }
                if option_env!("NANAMI_FB_PROFILE") == Some("1") {
                    self.profile.transaction_kind = Some("stream");
                }
                self.profile.record(before, composited, 1);
                true
            }
            Ok(false) => false,
            Err(error) => {
                nanami_runtime::println!("[honoka] stream scanout failed: {}", error);
                true
            }
        }
    }
}
