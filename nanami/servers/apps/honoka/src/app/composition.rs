//! Keep the in-progress damage list separate from damage accumulated by
//! the service loop. Never wait on the Linux supervisor in an RPC handler.
use super::{intersects, Compositor, Rect, MAX_INDIVIDUAL_DIRTY_RECTS};
use crate::vulkan::Completion;
use nanami_client::gfx::honoka::composition::PIXELS;

pub(super) struct Frame {
    damage: [Rect; MAX_INDIVIDUAL_DIRTY_RECTS],
    count: usize,
    index: usize,
    y: i32,
    submitted: Option<Rect>,
    pub(super) armed: bool,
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
            armed: false,
            before: None,
        }
    }

    pub(super) fn active(&self) -> bool {
        self.count != 0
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
    // Defer only the last intersecting layer. Earlier window contents
    // must already be visible when sampling the destination for a blend.
    pub(super) fn top_layer(&self, dirty: Rect) -> Option<usize> {
        let i = self
            .windows
            .iter()
            .rposition(|w| w.used && w.visible && intersects(w.rect(), dirty))?;
        let w = self.windows[i];
        (w.local_fb != 0
            && w.opacity > 0
            && w.opacity < u8::MAX
            && intersects(w.content_rect(), dirty))
        .then_some(i)
    }

    pub(super) fn resume_frame(&mut self) -> bool {
        if let Some(part) = self.frame.submitted {
            match self.framebuffer.vulkan.as_ref().unwrap().poll() {
                Completion::Pending => return false,
                Completion::Ready => self.draw_overlays(part),
                Completion::Redraw => self.render_rect(part),
            }
            self.frame.submitted = None;
            self.frame.advance(part);
        }
        while let Some(mut part) = self.frame.next() {
            let worker = self.framebuffer.vulkan.as_ref().unwrap();
            if worker.ready()
                && self.top_layer(part).is_some()
                && (1..=PIXELS).contains(&(part.width as usize))
            {
                part.height = part.height.min((PIXELS / part.width as usize) as i32);
                self.frame.armed = true;
                self.render_rect_unpartitioned(part);
                self.frame.armed = false;
                if worker.pending() {
                    self.frame.submitted = Some(part);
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
        self.present_frame(n, self.frame.before);
        self.dirty_rects[..n].swap_with_slice(&mut self.frame.damage[..n]);
        self.frame.count = 0;
        self.has_pending_render()
    }
}
