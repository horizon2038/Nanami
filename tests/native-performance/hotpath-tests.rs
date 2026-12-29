#![allow(dead_code)]

extern crate alloc;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
#[cfg(target_arch = "x86_64")]
#[path = "../../nanami/servers/libs/nanami-runtime/src/streaming.rs"]
pub mod streaming;

use std::collections::VecDeque;
use std::hint::black_box;
pub use std::println;

pub type Word = usize;
pub use nanami_uapi::RequestError;
pub const OS_RESPONSE_OK: Word = 0;
#[path = "../../nanami/servers/libs/nanami-client/src/gpu.rs"]
pub mod gpu;
pub fn call_port(
    _: Word,
    _: Word,
    _: Word,
    _: Word,
    _: Word,
    _: Word,
    _: u8,
) -> Result<(Word, Word, Word), RequestError> {
    panic!("software hot-path tests must not issue GPU IPC");
}
pub fn request_mapping_release(_: Word, _: Word) -> Result<(), RequestError> {
    panic!("software hot-path tests must not release GPU mappings");
}
#[derive(Debug)]
pub struct NanamiError;
impl NanamiError {
    pub const INVALID_ARGUMENT: Self = Self;
}
pub mod constants {
    pub const CURSOR_WIDTH: i32 = 18;
    pub const CURSOR_HEIGHT: i32 = 24;
}
pub mod gfx {
    pub fn display_service_present(
        _: usize,
        _: usize,
        _: usize,
        _: usize,
        _: usize,
    ) -> Result<(), super::RequestError> {
        panic!("an offscreen cache must never present");
    }
}

// Same dimensions as the native shell and terminal service.
const COLS: usize = 712 / 8;
const MAX_ROWS: usize = 128;
const RING_BYTES: usize = 4096;

#[path = "../../nanami/servers/apps/honoka/src/app/background.rs"]
mod background;
#[path = "../../nanami/servers/apps/honoka/src/app/framebuffer.rs"]
mod framebuffer;
#[path = "../../nanami/servers/apps/honoka/src/app/motion_damage.rs"]
mod motion_damage;
#[path = "motion-tests.rs"]
mod motion_tests;
#[path = "../../nanami/servers/apps/terminal-service/src/ring.rs"]
mod ring;
#[path = "../../nanami/servers/apps/shell/src/scrollback.rs"]
mod scrollback;

#[path = "baseline-ring.rs"]
mod baseline_ring;

fn next(seed: &mut u64) -> u64 {
    *seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
    *seed >> 16
}

#[test]
fn terminal_controls_filter_wraparound_without_losing_ordinary_input() {
    let mut ring = ring::ByteRing::EMPTY;
    let padding = [b'x'; RING_BYTES - 2];
    let mut scratch = [0; RING_BYTES];
    unsafe {
        assert_eq!(
            ring.write_from(padding.as_ptr(), padding.len()),
            padding.len()
        );
        assert_eq!(
            ring.read_into(scratch.as_mut_ptr(), padding.len()),
            padding.len()
        );
        let input = b"ab\x03c\x1cd\x1ae\0";
        assert_eq!(ring.write_from(input.as_ptr(), input.len()), input.len());
        assert_eq!(ring.take_controls([3, 28, 26], false), 7);
        let bytes = ring.read_into(scratch.as_mut_ptr(), scratch.len());
        assert_eq!(&scratch[..bytes], b"abcde\0");
    }
}

#[test]
fn terminal_control_flush_retains_bytes_after_the_last_control_and_supports_disabled_chars() {
    let mut ring = ring::ByteRing::EMPTY;
    let input = b"old\x03first\x03next\n";
    let mut output = [0; 64];
    unsafe {
        ring.write_from(input.as_ptr(), input.len());
        assert_eq!(ring.take_controls([3, 0, 0], true), 1);
        let bytes = ring.read_into(output.as_mut_ptr(), output.len());
        assert_eq!(&output[..bytes], b"next\n");
        ring.write_from(b"\0\x03z".as_ptr(), 3);
        assert_eq!(ring.take_controls([0, 0, 0], true), 0);
        let bytes = ring.read_into(output.as_mut_ptr(), output.len());
        assert_eq!(&output[..bytes], b"\0\x03z");
    }
}

#[test]
fn scrollback_matches_deque_through_wrap_pop_clear_and_replace() {
    let mut rows = scrollback::Scrollback::new();
    let mut expected = VecDeque::new();
    let mut seed = 7;
    let mut evictions = 0;
    for step in 0..20000 {
        let action = next(&mut seed) % 1000;
        let text = [step as u8; COLS];
        let colors = [step as u32 * 173; COLS];
        match action {
            0 => {
                rows.clear();
                expected.clear();
            }
            1..=150 => {
                rows.pop();
                expected.pop_back();
            }
            151..=300 if !expected.is_empty() => {
                let index = next(&mut seed) as usize % expected.len();
                rows.replace(index, text, colors);
                expected[index] = (text, colors);
            }
            _ => {
                let full = expected.len() == MAX_ROWS;
                if full {
                    expected.pop_front();
                    evictions += 1;
                }
                expected.push_back((text, colors));
                assert_eq!(rows.push(text, colors), full);
            }
        }
        assert_eq!(rows.len(), expected.len());
        for (index, (text, colors)) in expected.iter().enumerate() {
            assert_eq!(rows.line(index), text);
            assert_eq!(rows.colors(index), colors);
        }
    }
    assert!(evictions > MAX_ROWS * 10);
}

#[test]
fn terminal_bulk_io_matches_deque_with_partial_transfers() {
    let mut ring = ring::ByteRing::EMPTY;
    let mut expected = VecDeque::new();
    let mut seed = 17;
    for step in 0..20000 {
        let action = next(&mut seed) % 1000;
        let count = next(&mut seed) as usize % (RING_BYTES * 2);
        match action {
            0 => {
                ring.clear();
                expected.clear();
            }
            1..=100 => {
                let accepted = expected.len() < RING_BYTES;
                assert_eq!(ring.push(step as u8), accepted);
                if accepted {
                    expected.push_back(step as u8);
                }
            }
            101..=550 => {
                let source: Vec<_> = (0..count).map(|i| (i + step) as u8).collect();
                let done = unsafe { ring.write_from(source.as_ptr(), count) };
                assert_eq!(done, count.min(RING_BYTES - expected.len()));
                expected.extend(source[..done].iter().copied());
            }
            _ => {
                let mut destination = vec![0xa5; count + 2];
                let done = unsafe { ring.read_into(destination.as_mut_ptr().add(1), count) };
                assert_eq!(done, count.min(expected.len()));
                for &actual in &destination[1..1 + done] {
                    assert_eq!(Some(actual), expected.pop_front());
                }
                assert_eq!(destination[0], 0xa5);
                assert!(destination[1 + done..].iter().all(|x| *x == 0xa5));
            }
        }
        assert_eq!(ring.len, expected.len());
    }
}

#[test]
fn terminal_full_empty_and_wrapped_bulk_io() {
    let mut ring = ring::ByteRing::EMPTY;
    let source: Vec<_> = (0..RING_BYTES).map(|i| i as u8).collect();
    let mut result = vec![0; RING_BYTES];
    unsafe {
        assert_eq!(ring.read_into(result.as_mut_ptr(), RING_BYTES), 0);
        assert_eq!(ring.write_from(source.as_ptr(), 0), 0);
        assert_eq!(ring.write_from(source.as_ptr(), RING_BYTES), RING_BYTES);
        assert_eq!(ring.write_from(source.as_ptr(), 1), 0);
        assert!(!ring.push(1));
        assert_eq!(ring.read_into(result.as_mut_ptr(), 13), 13);
        assert_eq!(&result[..13], &source[..13]);
        assert_eq!(ring.write_from(source.as_ptr(), 13), 13);
        assert_eq!(ring.read_into(result.as_mut_ptr(), RING_BYTES), RING_BYTES);
        assert_eq!(&result[..RING_BYTES - 13], &source[13..]);
        assert_eq!(&result[RING_BYTES - 13..], &source[..13]);
        ring.clear();
        assert_eq!(ring.len, 0);
    }
}

#[test]
fn terminal_output_newline_expansion_is_atomic_and_counts_source_bytes() {
    let mut ring = ring::ByteRing::EMPTY;
    let input = b"abc\ndef\n";
    let mut output = [0u8; 10];
    unsafe {
        assert_eq!(ring.write_crlf(input.as_ptr(), input.len()), input.len());
        assert_eq!(ring.read_into(output.as_mut_ptr(), output.len()), 10);
    }
    assert_eq!(&output, b"abc\r\ndef\r\n");
    for _ in 0..RING_BYTES - 1 {
        assert!(ring.push(b'x'));
    }
    unsafe {
        assert_eq!(ring.write_crlf(b"\n".as_ptr(), 1), 0);
    }
    assert_eq!(ring.len, RING_BYTES - 1);
    let mut byte = 0;
    unsafe {
        assert_eq!(ring.read_into(&mut byte, 1), 1);
        assert_eq!(ring.write_crlf(b"\n".as_ptr(), 1), 1);
    }
    let mut all = vec![0; RING_BYTES];
    unsafe {
        assert_eq!(ring.read_into(all.as_mut_ptr(), RING_BYTES), RING_BYTES);
    }
    assert_eq!(&all[RING_BYTES - 2..], b"\r\n");
}

fn screen(width: usize, height: usize) -> framebuffer::ScreenInfo {
    framebuffer::ScreenInfo {
        width,
        height,
        stride_bytes: (width + 5) * 4,
        bits_per_pixel: 32,
        red_position: 16,
        red_size: 8,
        green_position: 8,
        green_size: 8,
        blue_position: 0,
        blue_size: 8,
    }
}

fn canvas(pixels: &mut [u32], screen: framebuffer::ScreenInfo) -> framebuffer::Framebuffer {
    framebuffer::Framebuffer::new(1, pixels.as_mut_ptr() as usize, pixels.len() * 4, screen)
        .unwrap()
}

fn reference_blend(
    screen: framebuffer::ScreenInfo,
    background: u32,
    foreground: u32,
    alpha: u8,
) -> u32 {
    if alpha == 0 {
        return background;
    }
    if alpha == u8::MAX {
        return foreground;
    }
    let mut rgb_mask = 0;
    let mut channels = 0;
    for (size, position) in [
        (screen.red_size, screen.red_position),
        (screen.green_size, screen.green_position),
        (screen.blue_size, screen.blue_position),
    ] {
        if size == 0 || position >= 32 {
            continue;
        }
        let bits = u32::MAX >> (32 - size.min(32 - position));
        let mask = bits << position;
        rgb_mask |= mask;
        let old = ((background & mask) >> position) as u64;
        let new = ((foreground & mask) >> position) as u64;
        let value = (new * alpha as u64 + old * (255 - alpha as u64) + 127) / 255;
        channels |= ((value as u32) << position) & mask;
    }
    (background & !rgb_mask) | channels
}

#[test]
fn rgb8_blending_is_exact_for_every_channel_pair_and_opacity() {
    let geometry = screen(1, 1);
    let mut pixels = [0u32; 6];
    let fb = canvas(&mut pixels, geometry);
    for alpha in 0..=255 {
        for old in 0u32..=255 {
            let background = 0xa1000000 | old | ((old ^ 0x5a) << 8) | ((255 - old) << 16);
            for new in 0u32..=255 {
                let foreground = 0x7b000000 | new | ((new ^ 0xa5) << 8) | ((255 - new) << 16);
                pixels[0] = background;
                fb.blend_pixel(0, 0, foreground, alpha as u8);
                assert_eq!(
                    pixels[0],
                    reference_blend(geometry, background, foreground, alpha as u8),
                    "background={background:08x} foreground={foreground:08x} alpha={alpha}"
                );
            }
        }
    }
}

#[test]
fn blending_preserves_generic_formats_unused_bits_and_padding() {
    for (rp, rs, gp, gs, bp, bs) in [
        (16, 8, 8, 8, 0, 8),
        (0, 8, 8, 8, 16, 8),
        (11, 5, 5, 6, 0, 5),
        (20, 10, 10, 10, 0, 10),
        (0, 32, 0, 0, 0, 0),
        (0, 10, 5, 10, 9, 10),
        (32, 8, 31, 8, 0, 0),
    ] {
        let geometry = framebuffer::ScreenInfo {
            red_position: rp,
            red_size: rs,
            green_position: gp,
            green_size: gs,
            blue_position: bp,
            blue_size: bs,
            ..screen(3, 2)
        };
        let mut actual = vec![0xdeadbeef; geometry.stride_bytes / 4 * geometry.height + 4];
        let mut expected = actual.clone();
        let fb = canvas(&mut actual, geometry);
        let mut random = 7;
        for step in 0..500 {
            let color = next(&mut random) as u32;
            let alpha = (step % 256) as u8;
            fb.fill_rect_alpha(-1, -1, 5, 4, color, alpha);
            for y in 0..geometry.height {
                for x in 0..geometry.width {
                    let index = y * geometry.stride_bytes / 4 + x;
                    expected[index] = reference_blend(geometry, expected[index], color, alpha);
                }
            }
            assert_eq!(actual, expected);
        }
        let source = [0x1987abcd, 0xfedcba98, 0x44556677, 0, u32::MAX, 0x80000000];
        for alpha in [0, 1, 2, 127, 128, 247, 254, 255] {
            fb.blit_bgra32_from_alpha(0, 0, 3, 2, source.as_ptr() as usize, 24, 3, 0, 0, alpha);
            for y in 0..2 {
                for x in 0..3 {
                    let index = y * geometry.stride_bytes / 4 + x;
                    expected[index] =
                        reference_blend(geometry, expected[index], source[y * 3 + x], alpha);
                }
            }
            assert_eq!(actual, expected);
        }
    }
}

fn paint_reference(fb: &framebuffer::Framebuffer, rect: framebuffer::Rect) {
    for y in rect.y..rect.y + rect.height {
        for x in rect.x..rect.x + rect.width {
            fb.put_pixel(x, y, fb.color((x * 7) as u8, (y * 13) as u8, (x + y) as u8));
        }
    }
}

#[test]
fn background_damage_is_pixel_exact_with_padding_and_translucent_overlay() {
    use framebuffer::Rect;
    for red_position in [0, 16] {
        let screen = framebuffer::ScreenInfo {
            red_position,
            blue_position: 16 - red_position,
            ..screen(71, 53)
        };
        let full = Rect::new(0, 0, screen.width as i32, screen.height as i32);
        let mut actual = vec![0xdeadbeef; screen.stride_bytes / 4 * screen.height];
        let mut expected = actual.clone();
        let destination = canvas(&mut actual, screen);
        let reference = canvas(&mut expected, screen);
        let cache =
            background::BackgroundCache::new(&destination, |fb| paint_reference(fb, full)).unwrap();
        let mut seed = 193;
        for step in 0..1000 {
            let x = next(&mut seed) as usize % screen.width;
            let y = next(&mut seed) as usize % screen.height;
            let width = next(&mut seed) as usize % (screen.width - x) + 1;
            let height = next(&mut seed) as usize % (screen.height - y) + 1;
            let dirty = Rect::new(x as i32, y as i32, width as i32, height as i32);
            cache.paint(&destination, dirty);
            paint_reference(&reference, dirty);
            let color = destination.color(37, 109, 213);
            let opacity = (step % 256) as u8;
            destination.fill_rect_alpha(
                dirty.x,
                dirty.y,
                dirty.width,
                dirty.height,
                color,
                opacity,
            );
            reference.fill_rect_alpha(dirty.x, dirty.y, dirty.width, dirty.height, color, opacity);
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn background_cache_budget_and_invalid_geometry_fall_back() {
    for geometry in [
        screen(0, 100),
        screen(100, 0),
        screen(16384, 16384),
        framebuffer::ScreenInfo {
            width: usize::MAX,
            ..screen(10, 10)
        },
    ] {
        let fb = framebuffer::Framebuffer::new(1, 4096, 4096, geometry)
            .ok()
            .unwrap();
        assert!(background::BackgroundCache::new(&fb, |_| panic!("must not draw")).is_none());
    }
}

#[test]
#[ignore = "host-only timing workload"]
fn hotpath_benchmark() {
    for count in [1, 1024, RING_BYTES] {
        let mut ring = ring::ByteRing::EMPTY;
        let mut original = baseline_ring::ByteRing::EMPTY;
        let source = vec![37; count];
        let mut destination = vec![0; count];
        let old = median_ns(10000, || {
            let ring = black_box(&mut original);
            for &byte in black_box(&source) {
                if !ring.push(byte) {
                    break;
                }
            }
            for byte in black_box(&mut destination) {
                let Some(value) = ring.pop() else {
                    break;
                };
                *byte = value;
            }
        });
        let new = median_ns(10000, || unsafe {
            black_box(&mut ring).write_from(black_box(source.as_ptr()), count);
            black_box(&mut ring).read_into(black_box(destination.as_mut_ptr()), count);
        });
        std::println!("terminal {count} bytes write/read: {old} -> {new} ns/pair");
        assert_eq!(destination, source);
    }
    let mut rows = scrollback::Scrollback::new();
    for _ in 0..MAX_ROWS {
        rows.push([7; COLS], [17; COLS]);
    }
    let mut original = ShiftScrollback {
        rows: [[7; COLS]; MAX_ROWS],
        colors: [[17; COLS]; MAX_ROWS],
    };
    let old = median_ns(10000, || {
        black_box(&mut original).push(black_box([7; COLS]), black_box([17; COLS]));
    });
    let new = median_ns(10000, || {
        black_box(&mut rows).push(black_box([7; COLS]), black_box([17; COLS]));
    });
    std::println!("full scrollback: {old} -> {new} ns/line");

    // Same pixel conversion in both paths; cache initialization is excluded.
    let screen = screen(712, 396);
    let full = framebuffer::Rect::new(0, 0, 712, 396);
    let mut pixels = vec![0; screen.stride_bytes / 4 * screen.height];
    let fb = canvas(&mut pixels, screen);
    let cache = background::BackgroundCache::new(&fb, |fb| paint_reference(fb, full)).unwrap();
    for cached in [false, true] {
        let ns = median_ns(100, || {
            if cached {
                black_box(&cache).paint(black_box(&fb), full);
            } else {
                paint_reference(black_box(&fb), full);
            }
            black_box(&pixels);
        });
        std::println!("background cached={cached}: {} us/frame", ns / 1000);
    }
}

fn median_ns(iterations: u128, mut operation: impl FnMut()) -> u128 {
    let mut samples = [0; 5];
    for sample in &mut samples {
        let start = std::time::Instant::now();
        for _ in 0..iterations {
            operation();
        }
        *sample = start.elapsed().as_nanos() / iterations;
    }
    samples.sort_unstable();
    samples[2]
}

// Original full-scrollback data movement, isolated from rendering and prompts.
struct ShiftScrollback {
    rows: [[u8; COLS]; MAX_ROWS],
    colors: [[u32; COLS]; MAX_ROWS],
}

impl ShiftScrollback {
    fn push(&mut self, line: [u8; COLS], colors: [u32; COLS]) {
        let mut i = 1;
        while i < MAX_ROWS {
            self.rows[i - 1] = self.rows[i];
            self.colors[i - 1] = self.colors[i];
            i += 1;
        }
        self.rows[MAX_ROWS - 1] = line;
        self.colors[MAX_ROWS - 1] = colors;
    }
}
