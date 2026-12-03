use super::{stride_bytes, HEIGHT};
use core::{
    convert::Infallible,
    fmt::{self, Write},
};
use embedded_graphics::{
    mono_font::{ascii::FONT_10X20, MonoTextStyle},
    pixelcolor::BinaryColor,
    prelude::*,
    primitives::{PrimitiveStyle, Rectangle},
    text::{Baseline, Text},
};
use nanami_uapi::alpha::FramebufferInformation;

const WIDTH: usize = 960;
const ROW_HEIGHT: usize = 20;
const LINE_BYTES: usize = WIDTH / 10;

pub fn layout(fb: FramebufferInformation) -> Option<(usize, usize)> {
    let stride = stride_bytes(fb)?;
    if fb.address == 0
        || fb.address % 4 != 0
        || fb.bits_per_pixel != 32
        || fb.width < 320
        || fb.height < HEIGHT
        || stride < fb.width.checked_mul(4)?
        || stride % 4 != 0
        || fb.size_bytes < stride.checked_mul(fb.height)?
    {
        return None;
    }
    fb.address.checked_add(fb.size_bytes)?;
    Some((fb.width.min(WIDTH), stride / 4))
}

pub struct Console {
    address: usize,
    width: usize,
    stride: usize,
    row: usize,
    sequence: usize,
}

impl Console {
    pub fn new(fb: FramebufferInformation, mapping: usize) -> Option<Self> {
        let (width, stride) = layout(fb)?;
        let mut console = Self {
            address: mapping.checked_add(fb.address & (super::PAGE_SIZE - 1))?,
            width,
            stride,
            row: 0,
            sequence: 0,
        };
        console.clear(0, HEIGHT);
        Some(console)
    }

    pub fn line(&mut self, arguments: fmt::Arguments<'_>) {
        let mut buffer = Line {
            bytes: [0; LINE_BYTES],
            length: 0,
        };
        let _ = write!(&mut buffer, "{:04} {}", self.sequence, arguments);
        let y = self.row * ROW_HEIGHT;
        self.clear(y, ROW_HEIGHT);
        // Line accepts ASCII only, so truncation always leaves valid UTF-8.
        let text = unsafe { core::str::from_utf8_unchecked(&buffer.bytes[..buffer.length]) };
        let style = MonoTextStyle::new(&FONT_10X20, BinaryColor::On);
        let _ = Text::with_baseline(text, Point::new(0, y as i32), style, Baseline::Top).draw(self);
        self.sequence += 1;
        self.row = (self.row + 1) % (HEIGHT / ROW_HEIGHT);
    }

    fn clear(&mut self, top: usize, height: usize) {
        let _ = Rectangle::new(
            Point::new(0, top as i32),
            Size::new(self.width as u32, height as u32),
        )
        .into_styled(PrimitiveStyle::with_fill(BinaryColor::Off))
        .draw(self);
    }
}

struct Line {
    bytes: [u8; LINE_BYTES],
    length: usize,
}
impl Write for Line {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        for byte in value.bytes() {
            if self.length == self.bytes.len() {
                break;
            }
            self.bytes[self.length] = if byte.is_ascii_graphic() || byte == b' ' {
                byte
            } else {
                b'?'
            };
            self.length += 1;
        }
        Ok(())
    }
}

impl OriginDimensions for Console {
    fn size(&self) -> Size {
        Size::new(self.width as u32, HEIGHT as u32)
    }
}
impl DrawTarget for Console {
    type Color = BinaryColor;
    type Error = Infallible;
    fn draw_iter<I: IntoIterator<Item = Pixel<BinaryColor>>>(
        &mut self,
        pixels: I,
    ) -> Result<(), Infallible> {
        for Pixel(point, color) in pixels {
            if point.x < 0
                || point.y < 0
                || point.x as usize >= self.width
                || point.y as usize >= HEIGHT
            {
                continue;
            }
            let offset = point.y as usize * self.stride + point.x as usize;
            let value = match color {
                BinaryColor::On => u32::MAX,
                BinaryColor::Off => 0,
            };
            unsafe {
                (self.address as *mut u32).add(offset).write_volatile(value);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const GUARD: u32 = 0x12345678;

    fn framebuffer(address: usize) -> FramebufferInformation {
        FramebufferInformation {
            address,
            width: 800,
            height: 600,
            stride: 832,
            size_bytes: 832 * 600 * 4,
            bits_per_pixel: 32,
            ..FramebufferInformation::default()
        }
    }

    #[test]
    fn pre_heap_console_clips_and_wraps_without_touching_padding_or_other_rows() {
        let mut storage = vec![GUARD; 832 * 600 + 2];
        let address = unsafe { storage.as_mut_ptr().add(1) } as usize;
        let mut fb = framebuffer(address);
        // Console::new accepts a page base and adds the framebuffer page offset.
        fb.address = address;
        let mut console = Console::new(fb, address & !(super::super::PAGE_SIZE - 1)).unwrap();
        for index in 0..100 {
            console.line(format_args!("boot stage {index}: ready"));
        }
        console
            .draw_iter([
                Pixel(Point::new(-1, 0), BinaryColor::On),
                Pixel(Point::new(800, 0), BinaryColor::On),
                Pixel(Point::new(0, HEIGHT as i32), BinaryColor::On),
            ])
            .unwrap();
        assert_eq!(storage[0], GUARD);
        assert_eq!(*storage.last().unwrap(), GUARD);
        for y in 0..600 {
            let start = if y < HEIGHT { 800 } else { 0 };
            assert!(storage[1 + y * 832 + start..1 + (y + 1) * 832]
                .iter()
                .all(|value| *value == GUARD));
        }
        assert!(storage.iter().any(|value| *value == u32::MAX));
    }

    #[test]
    fn geometry_supports_pixel_and_byte_stride_and_rejects_invalid_spans() {
        let mut fb = framebuffer(0x9000_0000);
        let expected = super::super::pages(fb);
        fb.stride *= 4;
        assert_eq!(super::super::pages(fb), expected);
        fb.size_bytes -= 1;
        assert_eq!(super::super::pages(fb), None);
        fb = framebuffer(usize::MAX - 3);
        assert_eq!(super::super::pages(fb), None);
        fb = framebuffer(0x9000_0000);
        fb.bits_per_pixel = 24;
        assert_eq!(super::super::pages(fb), None);
        fb = framebuffer(0x9000_0000);
        fb.width = 3840;
        fb.stride = 3840;
        fb.size_bytes = 3840 * 600 * 4;
        assert!(super::super::pages(fb).is_some());
        fb.stride = usize::MAX / 600;
        assert_eq!(super::super::pages(fb), None);
    }
}
