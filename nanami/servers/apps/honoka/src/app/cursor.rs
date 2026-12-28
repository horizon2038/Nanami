//! Native arrow and window-provided cursor images. The pointer always
//! follows Honoka input, including while the window owner is blocked.
use super::{Framebuffer, Rect};
use crate::constants::{CURSOR_HEIGHT, CURSOR_WIDTH};
use alloc::vec::Vec;
use nanami_client::gpu::display;
use display::CURSOR_SIDE as SIDE;

const OUTER: [(i32, i32); 7] = [
    (0, 0),
    (0, 19),
    (5, 15),
    (9, 24),
    (13, 22),
    (9, 14),
    (18, 14),
];
const INNER: [(i32, i32); 7] = [
    (1, 3),
    (1, 17),
    (5, 13),
    (10, 22),
    (12, 21),
    (8, 13),
    (15, 13),
];

const fn inside(polygon: &[(i32, i32); 7], x: i32, y: i32) -> bool {
    let mut inside = false;
    let mut i = 0;
    let mut j = 6;
    while i < 7 {
        let (xi, yi) = (polygon[i].0 * 8, polygon[i].1 * 8);
        let (xj, yj) = (polygon[j].0 * 8, polygon[j].1 * 8);
        if (yi > y) != (yj > y) && x < (xj - xi) * (y - yi) / (yj - yi) + xi {
            inside = !inside;
        }
        j = i;
        i += 1;
    }
    inside
}

const fn mask() -> [[(u8, u8); CURSOR_WIDTH as usize]; CURSOR_HEIGHT as usize] {
    let mut result = [[(0, 0); CURSOR_WIDTH as usize]; CURSOR_HEIGHT as usize];
    let mut y = 0;
    while y < CURSOR_HEIGHT as usize {
        let mut x = 0;
        while x < CURSOR_WIDTH as usize {
            let mut outer = 0;
            let mut inner = 0;
            let mut sy = 0;
            while sy < 4 {
                let mut sx = 0;
                while sx < 4 {
                    let px = x as i32 * 8 + sx * 2 + 1;
                    let py = y as i32 * 8 + sy * 2 + 1;
                    if inside(&OUTER, px, py) {
                        outer += 1;
                    }
                    if inside(&INNER, px, py) {
                        inner += 1;
                    }
                    sx += 1;
                }
                sy += 1;
            }
            let outer = outer * 255 / 16;
            let inner = inner * 255 / 16;
            let ratio = if outer == 0 { 0 } else { inner * 255 / outer };
            let ratio = if ratio > 255 { 255 } else { ratio };
            result[y][x] = (outer as u8, ratio as u8);
            x += 1;
        }
        y += 1;
    }
    result
}

// Coverage and fill/outline mix are both fixed for every drawing operation.
const MASK: [[(u8, u8); CURSOR_WIDTH as usize]; CURSOR_HEIGHT as usize] = mask();

fn mix(fill: u32, outline: u32, ratio: u8) -> u32 {
    let ratio = u32::from(ratio);
    let mut color = 0;
    for shift in [0, 8, 16] {
        let a = (fill >> shift) & 255;
        let b = (outline >> shift) & 255;
        color |= ((a * ratio + b * (255 - ratio) + 127) / 255) << shift;
    }
    color
}

// ARGB8888 with premultiplied alpha. The transparent area of the
// fixed-size plane must stay transparent, including the row padding.
fn sprite(x: usize, y: usize, fill: u32, outline: u32) -> u32 {
    let Some(&(alpha, ratio)) = MASK.get(y).and_then(|row| row.get(x)) else {
        return 0;
    };
    let color = mix(fill, outline, ratio);
    (u32::from(alpha) << 24) | mix(color, 0, alpha)
}

/// Private snapshot. All fields, including bounds, come from the same
/// copy and remain stable if the client immediately reuses its mapping.
#[derive(PartialEq, Eq)]
pub(crate) struct CursorImage {
    hotspot: [usize; 2],
    pixels: Vec<u32>,
    ink: Rect,
}

impl CursorImage {
    pub fn new(mut pixels: Vec<u32>, hotspot: [usize; 2]) -> Option<Self> {
        if pixels.len() != SIDE * SIDE || hotspot.iter().any(|&v| v >= SIDE) {
            return None;
        }
        let (mut left, mut top, mut right, mut bottom) = (SIDE, SIDE, 0, 0);
        for (index, p) in pixels.iter_mut().enumerate() {
            let [b, g, r, a] = p.to_le_bytes();
            // A client cannot send color through a transparent texel.
            *p = u32::from_le_bytes([b.min(a), g.min(a), r.min(a), a]);
            if a != 0 {
                let (x, y) = (index % SIDE, index / SIDE);
                left = left.min(x);
                top = top.min(y);
                right = right.max(x + 1);
                bottom = bottom.max(y + 1);
            }
        }
        if left >= right {
            return None;
        }
        let ink = Rect::new(
            left as i32 - hotspot[0] as i32,
            top as i32 - hotspot[1] as i32,
            (right - left) as i32,
            (bottom - top) as i32,
        );
        Some(Self { hotspot, pixels, ink })
    }

    pub fn bounds(&self, x: i32, y: i32) -> Rect {
        Rect::new(x + self.ink.x, y + self.ink.y, self.ink.width, self.ink.height)
    }

    pub fn draw(&self, fb: &Framebuffer, x: i32, y: i32, clip: Rect) {
        let Some(area) = super::intersect_rect(self.bounds(x, y), clip) else {
            return;
        };
        let x0 = x - self.hotspot[0] as i32;
        let y0 = y - self.hotspot[1] as i32;
        for py in area.y..area.y + area.height {
            for px in area.x..area.x + area.width {
                let pixel = self.pixels[(py - y0) as usize * SIDE + (px - x0) as usize];
                let [b, g, r, a] = pixel.to_le_bytes();
                if a != 0 {
                    // blend_pixel takes straight color in the framebuffer's format.
                    let channel = |v: u8| ((v as u32 * 255 + a as u32 / 2) / a as u32) as u8;
                    fb.blend_pixel(px, py, fb.color(channel(r), channel(g), channel(b)), a);
                }
            }
        }
    }
}

pub(crate) enum CursorPlane {
    Composited,
    Pending,
    Active(display::Cursor),
}

impl CursorPlane {
    pub fn new(fb: &Framebuffer) -> Self {
        if fb.image.as_ref().is_some_and(|i| i.features & display::HARDWARE_CURSOR != 0) {
            Self::Pending
        } else {
            Self::Composited
        }
    }

    pub fn accepts_window_images(&self, fb: &Framebuffer) -> bool {
        matches!(self, Self::Composited)
            || fb.image.as_ref().is_some_and(|i| i.features & display::CURSOR_HOTSPOT != 0)
    }

    pub fn show(
        &mut self, fb: &Framebuffer, x: i32, y: i32, fill: u32, outline: u32,
        image: Option<&CursorImage>,
    ) {
        let initial = matches!(self, Self::Pending);
        let reuse = fb.image.as_ref().is_some_and(|i| i.features & display::CURSOR_REUSE != 0);
        let hotspot = image.map_or([0, 0], |cursor| cursor.hotspot);
        let pixel = |col, row| match image {
            Some(cursor) => cursor.pixels[row * SIDE + col],
            None => sprite(col, row, fill, outline),
        };
        let result = match core::mem::replace(self, Self::Composited) {
            Self::Active(cursor) if reuse => cursor.replace(x as u32, y as u32, hotspot, pixel),
            previous => {
                if let Self::Active(cursor) = previous {
                    if let Err(error) = cursor.hide() {
                        nanami_runtime::println!("[honoka] cursor retirement failed: {:?}", error);
                        return;
                    }
                }
                display::Cursor::show_with_hotspot(fb.display_port, x as u32, y as u32, hotspot, pixel)
            }
        };
        match result {
            Ok(cursor) => {
                if initial {
                    nanami_runtime::println!("[honoka] display cursor enabled x={} y={}", x, y);
                }
                *self = Self::Active(cursor);
            }
            Err(error) => {
                nanami_runtime::println!("[honoka] display cursor unavailable: {:?}", error);
                *self = Self::Composited;
            }
        }
    }

    pub fn move_to(&mut self, x: i32, y: i32) {
        if let Self::Active(cursor) = self {
            if let Err(error) = cursor.move_to(x as u32, y as u32) {
                nanami_runtime::println!("[honoka] cursor move failed: {:?}", error);
                if let Self::Active(cursor) = core::mem::replace(self, Self::Composited) {
                    if let Err(error) = cursor.hide() {
                        nanami_runtime::println!("[honoka] cursor retirement failed: {:?}", error);
                    }
                }
            }
        }
    }
}

pub(super) fn draw(fb: &Framebuffer, x: i32, y: i32, fill: u32, outline: u32, clip: Rect) {
    for (row, samples) in MASK.iter().enumerate() {
        for (column, &(outer, ratio)) in samples.iter().enumerate() {
            let px = x + column as i32;
            let py = y + row as i32;
            if outer == 0
                || px < clip.x
                || py < clip.y
                || px >= clip.x.saturating_add(clip.width)
                || py >= clip.y.saturating_add(clip.height)
            {
                continue;
            }
            // Mix the outline/fill first, then composite once over the restored
            // background. Repainting a clipped region cannot darken old edges.
            fb.blend_pixel(px, py, mix(fill, outline, ratio), outer);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::framebuffer::ScreenInfo;
    use alloc::vec;

    #[test]
    fn arrow_has_an_outline_a_tail_and_a_tip_at_the_hotspot() {
        assert!(MASK[0][0].0 > 0);
        assert_eq!(MASK[5][0], (255, 0));
        assert_eq!(MASK[8][3], (255, 255));
        assert!(MASK[22].iter().any(|&(a, _)| a != 0));
        assert_eq!(MASK[23][17], (0, 0));
    }

    #[test]
    fn cursor_matches_original_coverage_ratio_for_colors_formats_and_clips() {
        let mut old = [[(0u8, 0u8); CURSOR_WIDTH as usize]; CURSOR_HEIGHT as usize];
        for y in 0..CURSOR_HEIGHT as usize {
            for x in 0..CURSOR_WIDTH as usize {
                let mut outer = 0;
                let mut inner = 0;
                for sy in 0..4 {
                    for sx in 0..4 {
                        let px = x as i32 * 8 + sx * 2 + 1;
                        let py = y as i32 * 8 + sy * 2 + 1;
                        outer += inside(&OUTER, px, py) as u32;
                        inner += inside(&INNER, px, py) as u32;
                    }
                }
                old[y][x] = ((outer * 255 / 16) as u8, (inner * 255 / 16) as u8);
            }
        }
        let (width, height, stride) = (36, 34, 39);
        for (rp, rs, gp, gs, bp, bs) in [(16, 8, 8, 8, 0, 8), (11, 5, 5, 6, 0, 5)] {
            let screen = ScreenInfo { width, height, stride_bytes: stride * 4, bits_per_pixel: 32,
                red_position: rp, red_size: rs, green_position: gp, green_size: gs,
                blue_position: bp, blue_size: bs };
            for fill in [0, 0xffffff, 0x123456, 0xff00ff00, u32::MAX] {
                for outline in [0, 0xffffff, 0x654321, 0xff0000ff, u32::MAX] {
                    for (x, y) in [(5, 4), (-9, -9), (29, 28)] {
                        for clip in [Rect::new(0, 0, 36, 34), Rect::new(7, 9, 11, 13),
                            Rect::new(0, 0, 1, 1), Rect::EMPTY] {
                            let mut expected = vec![0xa579317fu32; stride * height];
                            let mut actual = expected.clone();
                            let output = Framebuffer::new(1, actual.as_mut_ptr() as usize,
                                actual.len() * 4, screen).ok().unwrap();
                            let reference = Framebuffer::new(1, expected.as_mut_ptr() as usize,
                                expected.len() * 4, screen).ok().unwrap();
                            draw(&output, x, y, fill, outline, clip);
                            for (row, samples) in old.iter().enumerate() {
                                for (column, &(outer, inner)) in samples.iter().enumerate() {
                                    let px = x + column as i32;
                                    let py = y + row as i32;
                                    if outer == 0 || px < clip.x || py < clip.y
                                        || px >= clip.x.saturating_add(clip.width)
                                        || py >= clip.y.saturating_add(clip.height) { continue; }
                                    let ratio = (inner as u32 * 255 / outer as u32).min(255);
                                    let mut color = 0;
                                    for shift in [0, 8, 16] {
                                        let a = (fill >> shift) & 255;
                                        let b = (outline >> shift) & 255;
                                        color |= ((a * ratio + b * (255 - ratio) + 127) / 255) << shift;
                                    }
                                    reference.blend_pixel(px, py, color, outer);
                                }
                            }
                            assert_eq!(actual, expected);
                        }
                    }
                }
            }
        }
    }

    #[test]
    fn clipped_paint_matches_full_paint_and_respects_stride_padding() {
        let (width, height, stride) = (36, 34, 39);
        let screen = ScreenInfo {
            width,
            height,
            stride_bytes: stride * 4,
            bits_per_pixel: 32,
            red_position: 16,
            red_size: 8,
            green_position: 8,
            green_size: 8,
            blue_position: 0,
            blue_size: 8,
        };
        let mut expected = vec![0x797979; stride * height];
        let mut actual = expected.clone();
        let full = Framebuffer::new(
            1,
            expected.as_mut_ptr() as usize,
            expected.len() * 4,
            screen,
        )
        .ok()
        .unwrap();
        let tiled = Framebuffer::new(1, actual.as_mut_ptr() as usize, actual.len() * 4, screen)
            .ok()
            .unwrap();
        draw(
            &full,
            5,
            4,
            0xffffff,
            0x171717,
            Rect::new(0, 0, width as i32, height as i32),
        );
        for y in 0..height {
            for x in 0..width {
                draw(
                    &tiled,
                    5,
                    4,
                    0xffffff,
                    0x171717,
                    Rect::new(x as i32, y as i32, 1, 1),
                );
            }
        }
        assert_eq!(actual, expected);
        for row in actual.chunks(stride) {
            assert!(row[width..].iter().all(|&p| p == 0x797979));
        }
        draw(&tiled, -9, -9, 0xffffff, 0x171717, Rect::new(0, 0, 1, 1));
        for row in actual.chunks(stride) {
            assert!(row[width..].iter().all(|&p| p == 0x797979));
        }
    }
}
