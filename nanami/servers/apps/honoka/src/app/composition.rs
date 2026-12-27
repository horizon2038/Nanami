//! Keep the in-progress damage list separate from damage accumulated by
//! the service loop. Never wait on the Linux supervisor in an RPC handler.
use super::{
    damage_misses_window_surface, intersects, Compositor, Rect, Window, MAX_INDIVIDUAL_DIRTY_RECTS,
    MAX_WINDOWS,
};
use crate::vulkan::Completion;
use nanami_client::gfx::honoka::composition as wire;

// Only geometry and generation IDs survive a yield. Never retain a Window:
// it can contain an image mapping released by the next service request.
type Scene = [Option<(usize, Rect, Rect, u8)>; MAX_WINDOWS];

struct Submitted {
    part: Rect,
    next: usize,
    scene: Option<Scene>,
}

pub(super) struct Frame {
    damage: [Rect; MAX_INDIVIDUAL_DIRTY_RECTS],
    count: usize,
    index: usize,
    y: i32,
    submitted: Option<Submitted>,
    deferred_streams: bool,
    before: Option<u64>,
}

impl Frame {
    pub(super) fn new() -> Self {
        Self {
            damage: [Rect::EMPTY; MAX_INDIVIDUAL_DIRTY_RECTS],
            count: 0,
            index: 0,
            y: 0,
            submitted: None,
            deferred_streams: false,
            before: None,
        }
    }

    pub(super) fn active(&self) -> bool {
        self.count != 0
    }

    // A notification during composition must not replace a source
    // between bands. The producer can keep exchanging its two other
    // slots until presentation finishes. Re-scan the current z-order
    // instead of retaining an index through move and close requests.
    pub(super) fn defer_stream(&mut self) -> bool {
        if !self.active() {
            return false;
        }
        self.deferred_streams = true;
        true
    }

    pub(super) fn begin(&mut self, damage: &[Rect], before: Option<u64>) {
        self.damage[..damage.len()].copy_from_slice(damage);
        self.count = damage.len();
        self.index = 0;
        self.y = 0;
        self.before = before;
    }

    fn next(&self) -> Option<Rect> {
        if self.index == self.count {
            return None;
        }
        let mut part = self.damage[self.index];
        part.y += self.y;
        part.height -= self.y;
        Some(part)
    }

    fn advance(&mut self, part: Rect) {
        self.y += part.height;
        if self.y >= self.damage[self.index].height {
            self.index += 1;
            self.y = 0;
        }
    }
}

impl Compositor {
    fn scene(&self, part: Rect) -> Scene {
        core::array::from_fn(|i| {
            let w = self.windows[i];
            (w.used && w.visible && intersects(w.rect(), part))
                .then(|| (w.id, w.rect(), w.content_rect(), w.opacity))
        })
    }

    // Only clipped content enters the shared mailbox. A band can cover
    // CPU decorations, empty rows and several independent dispatches.
    // Coincident layers can share a destination in a single dispatch.
    fn band(&self, mut part: Rect) -> Option<Rect> {
        let first = self.first_visible_window_for_dirty(part);
        let mut previous = None;
        let mut layers = 0;
        let mut height = part.height;
        for &w in &self.windows[first..] {
            if !w.used || !w.visible || !intersects(w.rect(), part) {
                continue;
            }
            let Some(area) = w.image_area(part).filter(|_| translucent(w)) else {
                previous = None;
                continue;
            };
            let width = usize::try_from(area.width).ok().filter(|&n| n != 0)?;
            layers = if previous == Some(area)
                && layers < wire::MAX_LAYERS
                && width <= wire::capacity(layers + 1)
            {
                layers + 1
            } else {
                1
            };
            previous = Some(area);
            let rows = wire::capacity(layers) / width;
            if rows == 0 {
                return None;
            }
            if area.height > rows as i32 {
                // Rows before the clipped top do not consume storage.
                height = height.min(area.y - part.y + rows as i32);
            }
        }
        if layers == 0 {
            return None;
        }
        part.height = height;
        Some(part)
    }

    fn submit_group(&self, index: usize, part: Rect) -> Option<usize> {
        let w = self.windows[index];
        if !translucent(w) {
            return None;
        }
        let area = w.image_area(part)?;
        let destination = self.framebuffer.composition_plane(area)?;
        let mut layers = [w.layer(area)?; wire::MAX_LAYERS];
        let mut count = 1;
        let mut next = index + 1;
        while next < self.windows.len() {
            let upper = self.windows[next];
            if upper.used && upper.visible && intersects(upper.rect(), part) {
                // An intervening title, border, gap or differently clipped
                // image must sample the completed result in z-order.
                if count == layers.len()
                    || !translucent(upper)
                    || upper.image_area(part) != Some(area)
                    || !damage_misses_window_surface(upper, part)
                    || area.width as usize * area.height as usize > wire::capacity(count + 1)
                {
                    break;
                }
                let Some(layer) = upper.layer(area) else {
                    break;
                };
                layers[count] = layer;
                count += 1;
            }
            next += 1;
        }
        let worker = self.framebuffer.vulkan.as_ref()?;
        // All rows were validated. The worker snapshots each plane before
        // returning; only our display canvas stays borrowed across IPC.
        unsafe {
            worker
                .submit_layers(
                    destination,
                    &layers[..count],
                    area.width as usize,
                    area.height as usize,
                )
                .then_some(next)
        }
    }

    fn render_layers(&mut self, part: Rect, first: usize) -> bool {
        for i in first..self.windows.len() {
            let w = self.windows[i];
            if !w.used || !w.visible || !intersects(w.rect(), part) {
                continue;
            }
            self.render_decoration(w, part);
            if let Some(next) = self.submit_group(i, part) {
                self.frame.submitted = Some(Submitted {
                    part,
                    next,
                    scene: (next < self.windows.len()).then(|| self.scene(part)),
                });
                return false;
            }
            self.render_content(w, part);
        }
        self.draw_overlays(part);
        true
    }

    pub(super) fn resume_frame(&mut self) -> bool {
        if let Some(submitted) = &self.frame.submitted {
            let part = submitted.part;
            match self.framebuffer.vulkan.as_ref().unwrap().poll() {
                Completion::Pending => return false,
                Completion::Ready if submitted.next == self.windows.len() => {
                    self.draw_overlays(part)
                }
                Completion::Ready if submitted.scene == Some(self.scene(part)) => {
                    let next = submitted.next;
                    self.frame.submitted = None;
                    if !self.render_layers(part, next) {
                        return false;
                    }
                }
                // Starting from the underlay avoids applying alpha twice
                // after timeout, close, move or reordering across an RPC.
                Completion::Ready | Completion::Redraw => self.render_rect(part),
            }
            self.frame.submitted = None;
            self.frame.advance(part);
        }
        while let Some(mut part) = self.frame.next() {
            let worker = self.framebuffer.vulkan.as_ref().unwrap();
            if let Some(band) = worker.ready().then(|| self.band(part)).flatten() {
                part = band;
                let first = self.render_underlay(part);
                if !self.render_layers(part, first) {
                    return false;
                }
            } else {
                self.render_rect(part);
            }
            self.frame.advance(part);
        }
        // The regular display transaction code can coalesce a frame's
        // damage in place. Preserve the new live list across that call.
        let n = self.frame.count;
        self.dirty_rects[..n].swap_with_slice(&mut self.frame.damage[..n]);
        let presented = self.present_frame(n, self.frame.before);
        self.dirty_rects[..n].swap_with_slice(&mut self.frame.damage[..n]);
        self.frame.count = 0;
        self.finish_cursor_setup(presented);
        if core::mem::take(&mut self.frame.deferred_streams) {
            self.acquire_deferred_streams();
        }
        self.has_pending_render()
    }
}

fn translucent(window: Window) -> bool {
    window.opacity > 0 && window.opacity < u8::MAX
}
