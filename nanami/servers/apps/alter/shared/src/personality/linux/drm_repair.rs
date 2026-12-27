//! Track which pixels of the released slot predate the current front.
//! Coordinates originate from the validated DRM or cursor snapshot.
use alloc::vec::Vec;
use nanami_client::{gfx::honoka::HONOKA_IMAGE_DAMAGE_LIMIT, gpu::Rect};
use nanami_runtime::Word;

#[derive(Default)]
pub(super) struct Damage(Vec<Rect>);

impl Damage {
    pub fn rects(&self) -> &[Rect] {
        &self.0
    }

    pub fn full(&mut self, width: Word, height: Word) {
        self.0.clear();
        self.0.push(Rect {
            x: 0,
            y: 0,
            width,
            height,
        });
    }

    pub fn is_full(&self, width: Word, height: Word) -> bool {
        self.0.as_slice()
            == [Rect {
                x: 0,
                y: 0,
                width,
                height,
            }]
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn extend(&mut self, areas: impl Iterator<Item = [Word; 4]>, width: Word, height: Word) {
        if self.is_full(width, height) {
            return;
        }
        for [x, y, r, b] in areas {
            if x >= r
                || y >= b
                || r > width
                || b > height
                || self.0.len() == HONOKA_IMAGE_DAMAGE_LIMIT
                || [x, y, r, b] == [0, 0, width, height]
            {
                self.full(width, height);
                return;
            }
            // Keep moving cursor strips bounded without filling sparse gaps.
            if self.0.iter_mut().any(|old| {
                let right = old.x + old.width;
                let bottom = old.y + old.height;
                if old.x <= x && old.y <= y && right >= r && bottom >= b {
                    return true;
                }
                if old.y == y && bottom == b && old.x <= r && x <= right {
                    old.x = old.x.min(x);
                    old.width = right.max(r) - old.x;
                    return true;
                }
                if old.x == x && right == r && old.y <= b && y <= bottom {
                    old.y = old.y.min(y);
                    old.height = bottom.max(b) - old.y;
                    return true;
                }
                false
            }) {
                continue;
            }
            self.0.push(Rect {
                x,
                y,
                width: r - x,
                height: b - y,
            });
        }
        if self.0.is_empty() {
            self.full(width, height);
        }
    }

    /// The caller owns two distinct, tightly packed mappings with the
    /// extent passed to record. The current front remains read-only.
    pub unsafe fn repair(
        &self,
        front: Word,
        back: Word,
        width: Word,
        overwrite: impl Iterator<Item = [Word; 4]> + Clone,
    ) -> Word {
        let mut bytes = 0;
        for &r in &self.0 {
            if overwrite.clone().any(|[left, top, right, bottom]| {
                left <= r.x && top <= r.y && right >= r.x + r.width && bottom >= r.y + r.height
            }) {
                continue;
            }
            let rows = if r.width == width { 1 } else { r.height };
            let size = r.width * r.height * 4;
            for y in r.y..r.y + rows {
                let offset = (y * width + r.x) * 4;
                core::ptr::copy_nonoverlapping(
                    (front + offset) as *const u8,
                    (back + offset) as *mut u8,
                    size / rows,
                );
            }
            bytes += size;
        }
        bytes
    }
}
