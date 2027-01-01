use super::*;
use compositor::Compositor;
use input::InputEvent;

#[path = "window_cursor.rs"]
mod window_cursor;

#[test]
fn rgb24_rows_match_pixel_oracle_across_formats_padding_and_truncation() {
    let source: Vec<u8> = (0..51).map(|i| (i * 97 + 13) as u8).collect();
    for format in [(16, 8, 8, 8, 0, 8), (0, 8, 8, 8, 16, 8), (11, 5, 5, 6, 0, 5)] {
        for padding in [0, 3] {
            let stride = 19 + padding;
            let screen = framebuffer::ScreenInfo { width: 19, height: 4, stride_bytes: stride * 4,
                bits_per_pixel: 32, red_position: format.0, red_size: format.1,
                green_position: format.2, green_size: format.3, blue_position: format.4, blue_size: format.5 };
            for mapped in [stride * 4, stride * 8 - 1, stride * 16] {
                for (x, y) in [(0, 0), (2, 1), (-1, 1), (3, 1), (0, -1), (0, 4)] {
                    let mut actual = vec![0xabcdef12u32; stride * 4 + 8]; let mut expected = actual.clone();
                    let fb = framebuffer::Framebuffer::new(1, actual.as_mut_ptr() as Word + 16, mapped, screen).ok().unwrap();
                    let old = framebuffer::Framebuffer::new(1, expected.as_mut_ptr() as Word + 16, mapped, screen).ok().unwrap();
                    if !fb.blit_rgb24_row(x, y, &source) {
                        for (i, rgb) in source.chunks_exact(3).enumerate() { fb.put_pixel(x + i as i32, y, fb.color(rgb[0], rgb[1], rgb[2])); }
                    }
                    for (i, rgb) in source.chunks_exact(3).enumerate() { old.put_pixel(x + i as i32, y, old.color(rgb[0], rgb[1], rgb[2])); }
                    assert_eq!(actual, expected, "format={format:?} padding={padding} mapped={mapped} x={x} y={y}");
                }
            }
        }
    }
}

#[test]
fn pnm_row_path_and_scaled_fallback_match_legacy_pixel_walk() {
    for width in [9usize, 17, 29] {
        let height = 13;
        let pixels: Vec<u8> = (0..width * height * 3).map(|i| (i * 73 + 41) as u8).collect();
        for red in [0, 16] {
            let screen = framebuffer::ScreenInfo { width: 19, height: 15, stride_bytes: 23 * 4, bits_per_pixel: 32,
                red_position: red, red_size: 8, green_position: 8, green_size: 8, blue_position: 16 - red, blue_size: 8 };
            let desktop = framebuffer::Rect::new(1, 2, 17, 12);
            for dirty in [desktop, framebuffer::Rect::new(4, 5, 8, 6), framebuffer::Rect::new(17, 13, 1, 1)] {
                for mapped in [23 * 4 * 15, 23 * 4 * 8 + 13] {
                    let mut actual = vec![0xdeadbeefu32; 23 * 15 + 8]; let mut expected = actual.clone();
                    let fb = framebuffer::Framebuffer::new(1, actual.as_mut_ptr() as Word + 16, mapped, screen).ok().unwrap();
                    let old = framebuffer::Framebuffer::new(1, expected.as_mut_ptr() as Word + 16, mapped, screen).ok().unwrap();
                    compositor::draw_pnm_for_test(&fb, desktop, dirty, width, height, &pixels);
                    for y in dirty.y..dirty.y + dirty.height {
                        for x in dirty.x..dirty.x + dirty.width {
                            let sx = (x - desktop.x) as usize * width / desktop.width as usize;
                            let sy = (y - desktop.y) as usize * height / desktop.height as usize;
                            let i = (sy * width + sx) * 3;
                            old.put_pixel(x, y, old.color(pixels[i], pixels[i + 1], pixels[i + 2]));
                        }
                    }
                    assert_eq!(actual, expected);
                }
            }
        }
    }
}

#[test]
fn rgb888_translucent_rows_match_all_channel_pairs_and_alpha_values() {
    let mut solid = vec![0u32; 256];
    let mut blit = solid.clone();
    let mut source = solid.clone();
    let mut screen = framebuffer::ScreenInfo {
        width: 256, height: 1, stride_bytes: 1024, bits_per_pixel: 32,
        red_position: 16, red_size: 8, green_position: 8, green_size: 8,
        blue_position: 0, blue_size: 8,
    };
    for (red, blue) in [(16, 0), (0, 16)] {
        screen.red_position = red;
        screen.blue_position = blue;
        for alpha in 1..255u32 {
            for foreground in 0..256u32 {
                let color = 0x1300_0000 | foreground * 0x010101;
                source.fill(color);
                for background in 0..256u32 {
                    let pixel = 0xa500_0000 | (background << 16)
                        | ((255 - background) << 8) | (background ^ 0xa5);
                    solid[background as usize] = pixel;
                    blit[background as usize] = pixel;
                }
                let output = framebuffer::Framebuffer::new(1, solid.as_mut_ptr() as Word, 1024, screen).ok().unwrap();
                output.fill_rect_alpha(0, 0, 256, 1, color, alpha as u8);
                let output = framebuffer::Framebuffer::new(1, blit.as_mut_ptr() as Word, 1024, screen).ok().unwrap();
                output.blit_bgra32_from_alpha(0, 0, 256, 1, source.as_ptr() as Word,
                    1024, 256, 0, 0, alpha as u8);
                for background in 0..256u32 {
                    let mut expected = 0xa500_0000;
                    for (shift, value) in [(16, background), (8, 255 - background), (0, background ^ 0xa5)] {
                        let channel = (foreground * alpha + value * (255 - alpha) + 127) / 255;
                        expected |= channel << shift;
                    }
                    assert_eq!(solid[background as usize], expected);
                    assert_eq!(blit[background as usize], expected);
                }
            }
        }
    }
}

fn setup() -> (Compositor, Vec<u32>) {
    setup_with_vblank(false)
}

#[test]
fn periodic_fbdev_poll_tracks_only_the_visible_opted_in_attachment() {
    let (mut compositor, _) = setup();
    assert!(compositor.attach_framebuffer_to_process_mode(18, 1, 19, true).is_err());
    compositor.set_fbdev_poll_available();
    compositor.attach_logical_framebuffer_to_process(18, 1, 19).unwrap();
    assert!(!compositor.has_visible_polled_fbdev());
    compositor.detach_logical_framebuffer(18, 1).unwrap();
    compositor.attach_framebuffer_to_process_mode(18, 1, 19, true).unwrap();
    assert!(compositor.has_visible_polled_fbdev());
    compositor.set_window_visible(18, 1, false).unwrap();
    assert!(!compositor.has_visible_polled_fbdev());
    compositor.set_window_visible(18, 1, true).unwrap();
    assert!(compositor.has_visible_polled_fbdev());
    compositor.destroy_window(18, 1).unwrap();
    assert!(!compositor.has_visible_polled_fbdev());
}

#[test]
fn f11_fullscreen_covers_screen_restores_geometry_and_ignores_key_repeat() {
    let (mut compositor, mut pixels) = setup();
    let original = compositor.window_content_size(18, 1).unwrap();
    compositor.attach_logical_framebuffer_to_process(18, 1, 19).unwrap();
    assert!(compositor.process_input(InputEvent::Key { code: 0x57, pressed: true }));
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (800, 600));
    compositor.process_input(InputEvent::Key { code: 0x57, pressed: true });
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (800, 600));
    compositor.move_window(18, 1, 200, 200).unwrap();
    while compositor.render_if_needed() {}
    // The unchanged 400x300 client surface occupies the upper-left corner;
    // uncovered screen area is black, not a title bar or desktop menu.
    assert_eq!(pixels[599 * 800], 0);
    compositor.process_input(InputEvent::Key { code: 0x57, pressed: false });
    compositor.process_input(InputEvent::Key { code: 0x57, pressed: true });
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), original);
    while compositor.render_if_needed() {}
    let mut expected = pixels.clone();
    compositor.render_reference_for_test();
    assert_eq!(pixels, expected);
    pixels.clear();
    expected.clear();
}

#[test]
fn maximize_button_resizes_and_restores_without_sending_title_clicks_to_the_client() {
    let (mut compositor, pixels) = setup();
    compositor.attach_logical_framebuffer(18, 1).unwrap();
    let (base, _) = compositor.attach_input_queue(18, 1).unwrap();
    let mut events = honoka_api::WindowEventQueue::new(base);
    let menu = pixels[..800 * constants::MENU_BAR_HEIGHT as usize].to_vec();
    // The new button is immediately to the left of the unchanged close button.
    compositor.process_input(move_by(449 - 600, 95 - 300));
    while events.pop().is_some() {}
    assert!(compositor.process_input(button(true)));
    assert!(compositor.process_input(button(false)));
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (792, 536));
    let resize = input::unpack_input_event(events.pop().unwrap());
    assert_eq!((resize.0, resize.2, resize.3), (input::INPUT_EVENT_KIND_WINDOW_RESIZE, 792, 536));
    assert!(events.pop().is_none(), "decoration clicks must not enter the client queue");
    compositor.resize_surface(18, 1, 792, 536).unwrap();
    compositor.move_window(18, 1, 200, 200).unwrap();
    compositor.render_if_needed();
    assert_eq!(&pixels[..menu.len()], menu.as_slice(), "maximization keeps the menu visible");
    // Restoring via the same button must recover the original position and size.
    compositor.process_input(move_by(761 - 449, 45 - 95));
    while events.pop().is_some() {}
    compositor.process_input(button(true));
    compositor.process_input(button(false));
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (400, 300));
    let resize = input::unpack_input_event(events.pop().unwrap());
    assert_eq!((resize.0, resize.2, resize.3), (input::INPUT_EVENT_KIND_WINDOW_RESIZE, 400, 300));
    assert!(events.pop().is_none());
    compositor.resize_surface(18, 1, 400, 300).unwrap();
    compositor.process_input(move_by(449 - 761, 95 - 45));
    compositor.process_input(button(true));
    compositor.process_input(button(false));
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (792, 536));
}

#[test]
fn maximized_window_survives_fullscreen_round_trip_and_its_close_button_still_works() {
    let (mut compositor, _pixels) = setup();
    let (source, bytes) = compositor.attach_logical_framebuffer_to_process(18, 1, 19).unwrap();
    assert_eq!(bytes, 400 * 300 * 4);
    unsafe { (source as *mut u32).add(400 * 300 - 1).write(0x123456); }
    let (base, _) = compositor.attach_input_queue(18, 1).unwrap();
    let mut events = honoka_api::WindowEventQueue::new(base);
    compositor.process_input(move_by(449 - 600, 95 - 300));
    compositor.process_input(button(true));
    compositor.process_input(button(false));
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (792, 536));
    compositor.process_input(InputEvent::Key { code: 0x57, pressed: true });
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (800, 600));
    compositor.process_input(InputEvent::Key { code: 0x57, pressed: false });
    compositor.process_input(InputEvent::Key { code: 0x57, pressed: true });
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (792, 536));
    compositor.process_input(InputEvent::Key { code: 0x57, pressed: false });
    // A fixed-resolution guest retains its surface and viewport mode.
    compositor.resize_viewport(18, 1, 792, 536).unwrap();
    assert_eq!(unsafe { (source as *const u32).add(400 * 300 - 1).read() }, 0x123456);
    compositor.process_input(move_by(783 - 449, 45 - 95));
    while events.pop().is_some() {}
    compositor.process_input(button(true));
    compositor.process_input(button(false));
    let close = input::unpack_input_event(events.pop().unwrap());
    assert_eq!(close.0, input::INPUT_EVENT_KIND_WINDOW_CLOSE);
    assert!(events.pop().is_none());
}

#[test]
fn client_only_damage_skips_decoration_rows_and_matches_unpruned_surface() {
    let (mut compositor, mut pixels) = setup();
    let content = framebuffer::Rect::new(84, 110, 400, 300);
    assert!(!compositor.render_surface_for_test(1, content, false));
    compositor.attach_logical_framebuffer_to_process(18, 1, 19).unwrap();
    assert!(compositor.render_surface_for_test(1, content, false));
    for (x, y) in [(80, 80), (-40, -20), (760, 570)] {
        compositor.move_window(18, 1, x, y).unwrap();
        for (width, height) in [(400usize, 300usize), (72, 32), (500, 400)] {
            compositor.resize_viewport(18, 1, width, height).unwrap();
            for opacity in [0, 1, 127, 254, 255] {
                compositor.set_window_opacity(18, 1, opacity).unwrap();
                for dirty in [
                    framebuffer::Rect::new(x + 4, y + 30, width as i32, height as i32),
                    framebuffer::Rect::new(x + 5, y + 31, 30, 20),
                    framebuffer::Rect::new(x, y, width as i32 + 8, height as i32 + 34),
                    framebuffer::Rect::new(x + 3, y + 30, 2, 20),
                    framebuffer::Rect::new(x + 4, y + 30 + height as i32 - 1, width as i32, 2),
                    framebuffer::Rect::new(x + 403, y + 31, 5, 20),
                    framebuffer::Rect::new(x + 4, y + 330, 20, 10),
                    framebuffer::Rect::new(x + 4, y + 30, 0, 0),
                ] {
                    for (i, pixel) in pixels.iter_mut().enumerate() {
                        *pixel = (i as u32).wrapping_mul(0x9e37_79b9) ^ 0xa5c3_817f;
                    }
                    let before = pixels.clone();
                    let skipped = compositor.render_surface_for_test(1, dirty, false);
                    let optimized = pixels.clone();
                    pixels.copy_from_slice(&before);
                    compositor.render_surface_for_test(1, dirty, true);
                    assert_eq!(pixels, optimized, "position={x},{y} size={width},{height} opacity={opacity} dirty={},{},{},{}", dirty.x, dirty.y, dirty.width, dirty.height);
                    if skipped { assert_eq!(optimized, before); }
                }
            }
        }
    }
}

#[test]
fn translucent_image_rows_match_scalar_blending_with_formats_and_prefix_failures() {
    for (rp, rs, gp, gs, bp, bs) in [(16, 8, 8, 8, 0, 8), (11, 5, 5, 6, 0, 5),
        (20, 12, 10, 10, 0, 10), (31, 7, 8, 0, 40, 8), (0, 32, 1, 31, 17, 9)] {
        for (screen_width, ss, ds, sx, dx, width) in [
            (11usize, 11usize, 11usize, 0usize, 0usize, 11usize), (13, 15, 16, 1, 1, 11)] {
            let screen = framebuffer::ScreenInfo { width: screen_width, height: 7, stride_bytes: ds * 4,
                bits_per_pixel: 32, red_position: rp, red_size: rs, green_position: gp,
                green_size: gs, blue_position: bp, blue_size: bs };
            let source: Vec<u32> = (0..ss * 8 + 8)
                .map(|i| (i as u32).wrapping_mul(0x9e3779b9) ^ 0xc379158f).collect();
            for source_bytes in [ss * 4 - 1, ss * 4 * 3 + 3, ss * 4 * 8] {
                for target_bytes in [1, ds * 4 * 3 + 2, ds * 4 * 7] {
                    for (sy, dy, height) in [(0usize, 0usize, 1usize), (1, 2, 4), (0, 0, 7), (1, 2, 7)] {
                        for alpha in 0..=254u8 {
                            let mut actual: Vec<u32> = (0..ds * 7 + 8)
                                .map(|i| (i as u32).wrapping_mul(0x8173b99d) ^ 0xa5c3817f).collect();
                            let mut expected = actual.clone();
                            let output = framebuffer::Framebuffer::new(1, actual.as_mut_ptr() as Word, target_bytes, screen).ok().unwrap();
                            let scalar = framebuffer::Framebuffer::new(1, expected.as_mut_ptr() as Word, target_bytes, screen).ok().unwrap();
                            output.blit_bgra32_from_alpha(dx as i32, dy as i32, width as i32, height as i32,
                                source.as_ptr() as Word, source_bytes, ss, sx, sy, alpha);
                            if alpha != 0 && dy + height <= 7 {
                                for row in 0..height {
                                    let from = (sy + row) * ss + sx;
                                    let to = (dy + row) * ds + dx;
                                    if (from + width) * 4 > source_bytes || (to + width) * 4 > target_bytes { break; }
                                    for x in 0..width {
                                        scalar.blend_pixel((dx + x) as i32, (dy + row) as i32, source[from + x], alpha);
                                    }
                                }
                            }
                            assert_eq!(actual, expected);
                        }
                    }
                }
            }
        }
    }
}

#[test]
fn translucent_image_aliases_keep_forward_pixel_read_write_order() {
    let width = 7usize;
    let screen = framebuffer::ScreenInfo { width, height: 1, stride_bytes: width * 4,
        bits_per_pixel: 32, red_position: 16, red_size: 8, green_position: 8,
        green_size: 8, blue_position: 0, blue_size: 8 };
    for (source, destination) in [(0usize, 1usize), (1, 0), (0, 0)] {
        for alpha in [1u8, 127, 254] {
            let mut actual: Vec<u32> = (0..width + 1)
                .map(|i| (i as u32).wrapping_mul(0x8173b99d) ^ 0xa5c3817f).collect();
            let mut expected = actual.clone();
            let base = actual.as_mut_ptr() as Word;
            let fb = framebuffer::Framebuffer::new(1, base + destination * 4, width * 4, screen).ok().unwrap();
            let scalar = framebuffer::Framebuffer::new(1, expected.as_mut_ptr() as Word + destination * 4, width * 4, screen).ok().unwrap();
            fb.blit_bgra32_from_alpha(0, 0, width as i32, 1, base + source * 4, width * 4, width, 0, 0, alpha);
            for pixel in 0..width {
                let foreground = expected[source + pixel];
                scalar.blend_pixel(pixel as i32, 0, foreground, alpha);
            }
            assert_eq!(actual, expected);
        }
    }
}

#[test]
fn opaque_row_copy_matches_scalar_prefix_bounds_with_stride_and_offsets() {
    for (screen_width, src_stride, dst_stride, sx, dx, width) in [
        (17usize, 17usize, 17usize, 0usize, 0usize, 17usize),
        (17, 20, 20, 0, 0, 17), (17, 20, 17, 1, 0, 16),
        (17, 17, 20, 0, 1, 16), (1, 1, 1, 0, 0, 1),
    ] {
        let screen = framebuffer::ScreenInfo { width: screen_width, height: 9,
            stride_bytes: dst_stride * 4, bits_per_pixel: 32, red_position: 16,
            red_size: 8, green_position: 8, green_size: 8, blue_position: 0, blue_size: 8 };
        let source: Vec<u32> = (0..src_stride * 11 + 8)
            .map(|i| (i as u32).wrapping_mul(0x9e3779b9)).collect();
        for src_bytes in [0, 1, src_stride * 4 - 1, src_stride * 4 * 3 + 2, src_stride * 4 * 11] {
            for dst_bytes in [1, dst_stride * 4 * 4 - 1, dst_stride * 4 * 9] {
                for sy in [0usize, 2, 10] {
                    for dy in [0usize, 2] {
                        for height in [1usize, 4, 7] {
                            let mut actual = vec![0xc3a5817fu32; dst_stride * 9 + 8];
                            let mut expected = actual.clone();
                            let fb = framebuffer::Framebuffer::new(1, actual.as_mut_ptr() as Word, dst_bytes, screen).ok().unwrap();
                            fb.blit_bgra32_from_alpha(dx as i32, dy as i32, width as i32, height as i32,
                                source.as_ptr() as Word, src_bytes, src_stride, sx, sy, 255);
                            if src_bytes != 0 && dy + height <= 9 {
                                for row in 0..height {
                                    let from = (sy + row) * src_stride + sx;
                                    let to = (dy + row) * dst_stride + dx;
                                    if (from + width) * 4 > src_bytes || (to + width) * 4 > dst_bytes { break; }
                                    expected[to..to + width].copy_from_slice(&source[from..from + width]);
                                }
                            }
                            assert_eq!(actual, expected);
                        }
                    }
                }
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn packed_frames_require_a_whole_page_source_and_aligned_output() {
    use nanami_runtime::streaming::{eligible, PAGE_BYTES};
    let full = 1920 * 1080 * 4;
    assert!(eligible(0, 64, full));
    assert!(eligible(PAGE_BYTES, 0, 1024 * 1024));
    assert!(!eligible(64, 64, full));
    assert!(!eligible(0, 4, full));
    assert!(!eligible(0, 64, full - 64));
    assert!(!eligible(0, 64, 1024 * 1024 - PAGE_BYTES));
}

#[test]
fn large_opaque_copies_preserve_tail_pages_and_guard_rows() {
    // 1 MiB, one extra page, every partial group, and a partial last page.
    for rows in 256..=264 {
        let width = if rows == 264 { 1008 } else { 1024 };
        let screen = framebuffer::ScreenInfo {
            width, height: rows + 2, stride_bytes: width * 4, bits_per_pixel: 32,
            red_position: 16, red_size: 8, green_position: 8, green_size: 8,
            blue_position: 0, blue_size: 8,
        };
        let len = width * screen.height;
        let source: Vec<u32> = (0..len + 1024)
            .map(|i| (i as u32).wrapping_mul(0x9e3779b9)).collect();
        let start = source.as_ptr().align_offset(4096);
        for (src, dst) in [(0, 0), (1, 0), (0, 1)] {
            let mut actual = vec![0x12345678u32; len + 17];
            let offset = actual.as_ptr().align_offset(64) + dst;
            let fb = framebuffer::Framebuffer::new(1, actual[offset..].as_mut_ptr() as Word,
                len * 4, screen).ok().unwrap();
            let pixels = &source[start + src..][..rows * width];
            fb.blit_bgra32_from_alpha(0, 1, width as i32, rows as i32, pixels.as_ptr() as Word,
                pixels.len() * 4, width, 0, 0, 255);
            let first = offset + width;
            let end = first + pixels.len();
            assert!(actual[..first].iter().chain(&actual[end..]).all(|&p| p == 0x12345678));
            assert!(actual[first..end] == *pixels, "rows={rows} src={src} dst={dst}");
        }
    }
}

#[test]
fn overlapping_whole_copy_extents_keep_sequential_disjoint_row_semantics() {
    let width = 7usize;
    let screen = framebuffer::ScreenInfo { width, height: 3, stride_bytes: width * 4,
        bits_per_pixel: 32, red_position: 16, red_size: 8, green_position: 8,
        green_size: 8, blue_position: 0, blue_size: 8 };
    for down in [false, true] {
        let mut actual: Vec<u32> = (0..width * 4).map(|i| i as u32 + 100).collect();
        let mut expected = actual.clone();
        let (source, destination) = if down { (0, width) } else { (width, 0) };
        let base = actual.as_mut_ptr() as Word;
        let fb = framebuffer::Framebuffer::new(1, base + destination * 4, width * 3 * 4, screen).ok().unwrap();
        fb.blit_bgra32_from_alpha(0, 0, width as i32, 3, base + source * 4,
            width * 3 * 4, width, 0, 0, 255);
        for row in 0..3 {
            let from = source + row * width;
            expected.copy_within(from..from + width, destination + row * width);
        }
        assert_eq!(actual, expected);
    }
}

#[test]
fn contiguous_solid_fill_matches_complete_row_oracle_with_clipping_and_padding() {
    for stride in [17usize, 20] {
        let screen = framebuffer::ScreenInfo { width: 17, height: 9, stride_bytes: stride * 4,
            bits_per_pixel: 32, red_position: 16, red_size: 8, green_position: 8,
            green_size: 8, blue_position: 0, blue_size: 8 };
        for mapped in [1, 3, 17 * 4 - 1, stride * 4, stride * 4 * 5 + 3,
            stride * 4 * 9 - 1, stride * 4 * 9] {
            for (x, y, width, height) in [(0i32, 0i32, 17i32, 9i32), (-3, -2, 40, 20),
                (0, 2, 17, 4), (1, 2, 16, 4), (0, 0, 8, 9), (17, 0, 4, 9),
                (0, 8, 17, 10), (0, 9, 17, 1), (0, 0, -1, 9),
                (i32::MAX, 0, 20, 2), (0, 0, i32::MAX, i32::MAX)] {
                for color in [0, 0xffffffff, 0x11335577] {
                    let mut actual: Vec<u32> = (0..stride * 9 + 8)
                        .map(|i| (i as u32).wrapping_mul(0x9e3779b9)).collect();
                    let mut expected = actual.clone();
                    let fb = framebuffer::Framebuffer::new(1, actual.as_mut_ptr() as Word, mapped, screen).ok().unwrap();
                    fb.fill_rect(x, y, width, height, color);
                    if width > 0 && height > 0 {
                        let x0 = x.clamp(0, 17) as usize;
                        let x1 = x.saturating_add(width).clamp(0, 17) as usize;
                        if x1 > x0 {
                            for row in y.clamp(0, 9)..y.saturating_add(height).clamp(0, 9) {
                                let offset = row as usize * stride * 4 + x0 * 4;
                                if offset + (x1 - x0) * 4 <= mapped {
                                    expected[offset / 4..offset / 4 + x1 - x0].fill(color);
                                }
                            }
                        }
                    }
                    assert_eq!(actual, expected, "stride={stride} mapped={mapped} rect={x},{y},{width},{height}");
                }
            }
        }
    }
}

#[test]
fn solid_alpha_rows_match_scalar_pixels_with_formats_clipping_and_truncated_buffers() {
    let formats = [(16, 8, 8, 8, 0, 8), (11, 5, 5, 6, 0, 5),
        (20, 12, 10, 10, 0, 10), (31, 7, 8, 0, 40, 8), (0, 32, 1, 31, 17, 9)];
    for (rp, rs, gp, gs, bp, bs) in formats {
        let screen = framebuffer::ScreenInfo { width: 17, height: 9, stride_bytes: 23 * 4,
            bits_per_pixel: 32, red_position: rp, red_size: rs, green_position: gp,
            green_size: gs, blue_position: bp, blue_size: bs };
        for mapped in [1, 3, 4, 23 * 4 + 7, 23 * 9 * 4 - 3, 23 * 9 * 4] {
            for (x, y, width, height) in [(-3i32, -2i32, 12i32, 7i32), (0, 0, 17, 9),
                (16, 8, 5, 3), (18, 3, 4, 5), (5, 4, -1, 3), (i32::MAX, 0, 12, 4),
                (0, 0, i32::MAX, i32::MAX)] {
                for alpha in 0..=255u8 {
                    let mut actual: Vec<u32> = (0..23 * 9 + 8)
                        .map(|i| (i as u32).wrapping_mul(0x9e3779b9) ^ 0xa5c3817f).collect();
                    let mut expected = actual.clone();
                    let output = framebuffer::Framebuffer::new(1, actual.as_mut_ptr() as Word, mapped, screen).ok().unwrap();
                    let scalar = framebuffer::Framebuffer::new(1, expected.as_mut_ptr() as Word, mapped, screen).ok().unwrap();
                    let color = 0x7fe182ab;
                    output.fill_rect_alpha(x, y, width, height, color, alpha);
                    if alpha == 255 {
                        scalar.fill_rect(x, y, width, height, color);
                    } else if width > 0 && height > 0 {
                        for py in y.clamp(0, 9)..y.saturating_add(height).clamp(0, 9) {
                            for px in x.clamp(0, 17)..x.saturating_add(width).clamp(0, 17) {
                                scalar.blend_pixel(px, py, color, alpha);
                            }
                        }
                    }
                    assert_eq!(actual, expected, "mapped={mapped} alpha={alpha} format={rp}/{rs},{gp}/{gs},{bp}/{bs}");
                }
            }
        }
    }
}

#[test]
fn opaque_content_partition_matches_full_composition_through_overlap_and_clipping() {
    let (mut compositor, pixels) = setup();
    let (base, _) = compositor.attach_logical_framebuffer_to_process(18, 1, 19).unwrap();
    for y in 0..300 {
        for x in 0..400 {
            unsafe { (base as *mut u32).add(y * 400 + x)
                .write(0x110000 | ((y as u32) << 8) | (x as u32 & 255)); }
        }
    }
    let second = compositor.create_window(18, 240, 120, 430, 360).unwrap();
    for opacity in [255, 128, 0, 254, 255] {
        compositor.set_window_opacity(18, second, opacity).unwrap();
        for (x, y, width, height) in [
            (240, 120, 430, 360), (-30, -20, 430, 360),
            (760, 570, 430, 360), (100, 90, 120, 100),
        ] {
            compositor.move_window(18, second, x, y).unwrap();
            compositor.resize_viewport(18, second, width, height).unwrap();
            compositor.render_if_needed();
            let partitioned = pixels.clone();
            compositor.render_reference_for_test();
            assert_eq!(pixels, partitioned, "opacity={opacity} x={x} y={y}");
        }
    }
    compositor.set_window_visible(18, second, false).unwrap();
    compositor.render_if_needed();
    let partitioned = pixels.clone();
    compositor.render_reference_for_test();
    assert_eq!(pixels, partitioned);
}

#[test]
fn opaque_window_frame_damage_avoids_background_under_its_content() {
    let (compositor, pixels) = setup();
    let dirty = framebuffer::Rect::new(80, 80, 400, 300);
    let partitioned_area = compositor.render_region_for_test(dirty, false);
    let partitioned = pixels.clone();
    let reference_area = compositor.render_region_for_test(dirty, true);
    assert_eq!(pixels, partitioned);
    assert_eq!(reference_area, 400 * 300);
    assert!(partitioned_area < reference_area / 4);
    println!("opaque frame background area: reference={reference_area} partitioned={partitioned_area}");
}

#[test]
fn opaque_multiple_windows_skip_background_beyond_the_first_partition() {
    let (mut compositor, pixels) = setup();
    compositor.create_window(18, 480, 80, 300, 300).unwrap();
    let dirty = framebuffer::Rect::new(80, 80, 700, 300);
    let (old_area, old_splits) = compositor.render_budget_for_test(dirty, 1);
    assert_eq!(old_splits, 1);
    let old_pixels = pixels.clone();
    let (area, splits) = compositor.render_budget_for_test(dirty, 32);
    assert!(splits > 1 && splits <= 32);
    assert!(pixels == old_pixels);
    let partitioned = pixels.clone();
    let reference = compositor.render_region_for_test(dirty, true);
    assert!(pixels == partitioned);
    assert!(area < old_area / 3, "old={old_area} new={area}");
    assert!(area < reference / 8);
    println!("MULTI-OPAQUE background old={old_area} new={area} reference={reference} splits={splits}");
}

#[test]
fn opaque_partition_budget_fallback_keeps_pixels_through_overlap_opacity_and_clipping() {
    let (mut compositor, mut pixels) = setup();
    let mut windows = Vec::new();
    for index in 0..10 {
        windows.push(compositor.create_window(18, 70 + index*43, 60 + index*29, 330, 240).unwrap());
    }
    for opacity in [255, 128, 0, 254] {
        for &id in windows.iter().step_by(3) { compositor.set_window_opacity(18, id, opacity).unwrap(); }
        for dirty in [framebuffer::Rect::new(0,0,800,600),framebuffer::Rect::new(65,50,630,480),
            framebuffer::Rect::new(-10,-10,100,100)] {
            let initial=pixels.clone();
            let reference_area=compositor.render_region_for_test(dirty,true);
            let expected=pixels.clone();
            for budget in [0,1,2,4,32] {
                pixels.copy_from_slice(&initial);
                let (area,used)=compositor.render_budget_for_test(dirty,budget);
                let mismatch=pixels.iter().zip(&expected).position(|(actual,expected)| actual!=expected);
                assert_eq!(mismatch,None,"opacity={opacity} budget={budget}");
                assert!(used<=budget);
                assert!(area<=reference_area);
            }
        }
    }
}

fn setup_with_vblank(vblank: bool) -> (Compositor, Vec<u32>) {
    let screen = framebuffer::ScreenInfo {
        width: 800,
        height: 600,
        stride_bytes: 3200,
        bits_per_pixel: 32,
        red_position: 16,
        red_size: 8,
        green_position: 8,
        green_size: 8,
        blue_position: 0,
        blue_size: 8,
    };
    let mut pixels = vec![0; screen.width * screen.height];
    let fb =
        framebuffer::Framebuffer::new(1, pixels.as_mut_ptr() as usize, pixels.len() * 4, screen)
            .ok()
            .unwrap()
            .with_present_modes(vblank, false);
    (setup_framebuffer(fb), pixels)
}

fn setup_framebuffer(fb: framebuffer::Framebuffer) -> Compositor {
    setup_with_timer(fb, 0)
}

fn setup_with_timer(fb: framebuffer::Framebuffer, timer: Word) -> Compositor {
    let theme = include_bytes!("../../../nanami/servers/apps/honoka/assets/themes/default.theme");
    let fields = [
        "Kernel Version: A9N v0.3.4",
        "Nanami Version: 0.1.0",
        "Architecture: x86_64",
        "Platform: pc99",
    ]
    .map(String::from);
    let mut compositor =
        Compositor::new(fb, font::TextRenderer, 0, 0, 0, timer, theme, fields).unwrap();
    compositor.create_window(18, 80, 80, 400, 300).unwrap();
    while compositor.render_if_needed() {}
    PRESENTED.with(|rects| rects.borrow_mut().clear());
    compositor
}

fn gpu_screen() -> framebuffer::ScreenInfo {
    framebuffer::ScreenInfo {
        width: 800,
        height: 600,
        stride_bytes: 3200,
        bits_per_pixel: 32,
        red_position: 16,
        red_size: 8,
        green_position: 8,
        green_size: 8,
        blue_position: 0,
        blue_size: 8,
    }
}

#[test]
fn gpu_protocol_compositor_matches_cpu_pixels_through_motion_and_drag() {
    gpu_mock::reset();
    gpu_mock::FAKE.with(|fake| fake.borrow_mut().accelerated = gpu::CAP_ALL);
    let fb = framebuffer::Framebuffer::try_gpu(1, gpu_screen())
        .unwrap()
        .unwrap()
        .with_present_modes(true, false);
    let (mut cpu, expected) = setup_with_vblank(true);
    let mut accelerated = setup_framebuffer(fb);
    let compare = || {
        gpu_mock::FAKE.with(|fake| {
            let fake = fake.borrow();
            let pixels = unsafe {
                std::slice::from_raw_parts(expected.as_ptr() as *const u8, expected.len() * 4)
            };
            assert_eq!(&fake.presented[..pixels.len()], pixels);
        })
    };
    compare();
    for event in [
        move_by(-300, -210),
        button(true),
        move_by(40, 18),
        move_by(70, 30),
        button(false),
        move_by(200, 220),
        move_by(-150, -180),
    ] {
        cpu.process_input(event);
        accelerated.process_input(event);
        cpu.render_if_needed();
        accelerated.render_if_needed();
        compare();
    }
    gpu_mock::FAKE.with(|fake| {
        let fake = fake.borrow();
        // Composition remains in CPU-owned RAM even with hardware capability
        // flags: no per-primitive GPU ownership/IPC round trips within a frame.
        assert_eq!((fake.fills, fake.copies), (0, 0));
        assert!(fake.presents > 1);
        // Drawing a desktop must not turn each text/cursor pixel into IPC.
        assert!(fake.calls.len() < 1000);
    });
}

fn direct_screen(replace_first: bool, reject: bool) -> framebuffer::Framebuffer {
    direct_screen_with_refresh(replace_first, reject, None)
}

fn direct_screen_with_refresh(replace_first: bool, reject: bool, refresh: Option<u32>) -> framebuffer::Framebuffer {
    configured_screen(replace_first, reject, refresh, None)
}

fn configured_screen(
    replace_first: bool, reject: bool, refresh: Option<u32>, delay: Option<Word>,
) -> framebuffer::Framebuffer {
    queued_screen(replace_first, reject, refresh, delay, false)
}

fn queued_screen(
    replace_first: bool, reject: bool, refresh: Option<u32>, delay: Option<Word>, pollable: bool,
) -> framebuffer::Framebuffer {
    gpu_mock::reset();
    let screen = gpu_screen();
    gpu_mock::FAKE.with_borrow_mut(|fake| {
        fake.batch_supported = true;
        fake.direct = true;
        fake.queue_delay = delay;
        fake.pollable = pollable;
        fake.direct_only = replace_first;
        fake.no_scanout_memory = reject;
        fake.display_layout = gpu::Layout::new(screen.width, screen.height, screen.stride_bytes);
        fake.alternate = refresh.map(|refresh_millihz| gpu::display::Mode {
            width: screen.width as u32, height: screen.height as u32,
            stride_bytes: screen.stride_bytes as u32, refresh_millihz,
        });
    });
    let mut fb = framebuffer::Framebuffer::try_gpu(1, screen).unwrap().unwrap();
    fb.enable_transactions().unwrap();
    fb
}

#[test]
fn queued_primary_keeps_both_planes_immutable_until_the_acknowledgement() {
    use gpu::display::{QUEUE_SCANOUT, SCANOUT, WAIT_SCANOUT};
    let rect = [framebuffer::Rect::new(1, 2, 6, 5)];
    for delay in [None, Some(0), Some(9)] {
        let mut fb = configured_screen(true, false, None, delay);
        assert_eq!(fb.supports_queued_scanout(), delay.is_some());
        fb.present_composited(&rect).unwrap();
        fb.enable_queued_scanout();
        gpu_mock::FAKE.with_borrow_mut(|f| f.calls.clear());
        let back = fb.vaddr();
        fb.prepare_scanout(&rect);
        fb.fill_rect(1, 2, 6, 5, 1234);
        fb.present_composited(&rect).unwrap();
        assert_eq!(fb.scanout_delay_us(), delay.filter(|&ms| ms > 0).map(|ms| ms * 1000));
        if delay == Some(9) {
            assert_eq!(fb.vaddr(), back);
            let front = gpu_mock::FAKE.with_borrow(|f| {
                assert!(f.pending_plane.is_some());
                assert_ne!(f.pending_plane, f.scanout);
                f.scanout_address
            });
            gpu::info(1).unwrap();
            assert!(fb.present_composited(&rect).is_err());
            assert!(fb.select_refresh(50_000).is_err());
            fb.prepare_scanout(&[]);
            fb.put_pixel(1, 2, 99);
            fb.fill_rect(1, 2, 6, 5, 55);
            let offset = 2 * gpu_screen().stride_bytes + 4;
            assert_eq!(unsafe { ((back + offset) as *const u32).read() }, 1234);
            assert_eq!(unsafe { ((front + offset) as *const u32).read() }, 0);
            fb.retire_scanout().unwrap();
        }
        fb.retire_scanout().unwrap();
        assert!(fb.scanout_delay_us().is_none());
        assert_ne!(fb.vaddr(), back);
        gpu_mock::FAKE.with_borrow(|f| {
            let calls: Vec<_> = f.calls.iter().map(|x| x.0).collect();
            match delay {
                None => assert_eq!(calls, [SCANOUT]),
                Some(0) => assert_eq!(calls, [QUEUE_SCANOUT, WAIT_SCANOUT]),
                _ => assert_eq!(calls, [QUEUE_SCANOUT, gpu::GET_INFO, WAIT_SCANOUT]),
            }
            assert_eq!(f.scanout_address, back);
            assert!(f.pending_plane.is_none());
        });
    }
}

#[test]
fn input_during_a_queued_flip_is_composited_on_the_next_released_plane() {
    for pollable in [false, true] {
        input_during_flip(pollable);
    }
}

fn input_during_flip(pollable: bool) {
    let (mut cpu, expected) = setup_with_vblank(true);
    let mut compositor = setup_framebuffer(queued_screen(true, false, None, Some(9), pollable));
    compositor.enable_queued_scanout();
    for (i, event) in [move_by(-300, -210), button(true), move_by(42, 8),
                       move_by(32, -7), button(false)].into_iter().enumerate() {
        cpu.process_input(event);
        while cpu.render_if_needed() {}
        compositor.process_input(event);
        assert!(!compositor.render_if_needed());
        if pollable && i == 1 {
            gpu_mock::FAKE.with_borrow_mut(|f| f.retry_us = Some(1000));
            compositor.poll_scanout();
            assert!(!compositor.render_if_needed());
        }
        let delay = if pollable && i >= 1 { 1000 } else { 9000 };
        assert_eq!(compositor.scanout_delay_us(), Some(delay));
        if i != 0 {
            assert!(compositor.has_pending_render());
        }
    }
    compositor.poll_scanout();
    assert!(compositor.scanout_delay_us().is_none());
    assert!(!compositor.render_if_needed());
    assert_eq!(compositor.scanout_delay_us(), Some(9_000));
    compositor.retire_scanout();
    assert!(!compositor.has_pending_render());
    gpu_mock::FAKE.with_borrow(|f| {
        let pixels = unsafe {
            core::slice::from_raw_parts(f.scanout_address as *const u32, expected.len())
        };
        assert!(pixels == expected.as_slice());
    });
}

#[test]
fn lost_queued_flip_acknowledgement_pins_both_allocations() {
    let mut fb = configured_screen(true, false, None, Some(8));
    let area = [framebuffer::Rect::new(0, 0, 16, 16)];
    fb.present_composited(&area).unwrap();
    fb.enable_queued_scanout();
    let back = fb.vaddr();
    fb.present_composited(&area).unwrap();
    gpu_mock::FAKE.with_borrow_mut(|f| f.fail_work = true);
    assert!(fb.retire_scanout().is_err());
    assert!(!fb.healthy());
    fb.put_pixel(0, 0, 0xff);
    assert_eq!(unsafe { (back as *const u32).read() }, 0);
    drop(fb);
    assert_eq!(gpu_mock::live(), 2);
}

#[test]
fn refresh_selection_requires_a_latched_frame_and_repairs_the_spare_before_blank() {
    let mut fb = direct_screen_with_refresh(true, false, Some(50_000));
    assert!(fb.select_refresh(50_000).is_err());
    let region = framebuffer::Rect::new(0, 0, 4, 8);
    fb.fill_rect(0, 0, 4, 8, 0x00aabbcc);
    fb.present_composited(&[region]).unwrap();
    let old = gpu_mock::FAKE.with_borrow_mut(|fake| {
        fake.display_owner = 42;
        fake.fail_work = true;
        fake.scanout_address
    });
    assert!(fb.select_refresh(49_999).is_err());
    assert!(fb.select_refresh(50_000).is_err());
    gpu_mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.scanout_address, old);
        fake.fail_work = false;
    });
    fb.select_refresh(50_000).unwrap();
    gpu_mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.refresh, 50_000);
        assert_ne!(fake.scanout_address, old);
        let size = fake.display_layout.unwrap().bytes;
        unsafe {
            assert_eq!(core::slice::from_raw_parts(fake.scanout_address as *const u8, size),
                       core::slice::from_raw_parts(old as *const u8, size));
        }
    });
    // Subsequent sparse updates no longer carry the first frame's damage.
    let next = framebuffer::Rect::new(32, 0, 4, 8);
    fb.prepare_scanout(&[next]);
    fb.fill_rect(32, 0, 4, 8, 0x00442211);
    fb.present_composited(&[next]).unwrap();
    gpu_mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.scanout_address, old);
        assert_eq!(fake.scanout_writes.len(), 1);
        assert_eq!(fake.scanout_writes[0].x, 32);
    });
    drop(fb);
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn direct_compositor_alternates_two_planes_and_repairs_incremental_damage() {
    for replace_first in [false, true] {
        let fb = direct_screen(replace_first, false);
        assert_eq!(gpu_mock::live(), 2);
        let (mut cpu, expected) = setup_with_vblank(true);
        let mut compositor = setup_framebuffer(fb);
        let mut addresses = Vec::new();
        for event in [
            move_by(-300, -210), button(true), move_by(40, 18), move_by(70, 30),
            button(false), move_by(200, 220), move_by(-150, -180),
        ] {
            cpu.process_input(event);
            compositor.process_input(event);
            cpu.render_if_needed();
            compositor.render_if_needed();
            gpu_mock::FAKE.with_borrow(|fake| {
                assert_eq!(fake.presents, 0);
                let address = fake.scanout_address;
                assert_ne!(address, 0);
                if addresses.last() != Some(&address) {
                    addresses.push(address);
                }
                let pixels = unsafe {
                    core::slice::from_raw_parts(address as *const u32, expected.len())
                };
                assert!(pixels == expected.as_slice(), "first unequal pixel {:?}",
                        pixels.iter().zip(&expected).position(|(a,b)| a != b));
            });
        }
        assert!(addresses.len() >= 4);
        assert!(addresses.windows(3).all(|w| w[0] == w[2] && w[0] != w[1]));
        drop(compositor);
        gpu_mock::FAKE.with_borrow(|fake| assert!(fake.scanout.is_none()));
        assert_eq!(gpu_mock::live(), 0);
    }
}

#[test]
fn direct_scanout_repairs_only_pixels_left_uncovered_by_combined_repaint() {
    use framebuffer::Rect;
    let mut fb = direct_screen(true, false);
    let full = Rect::new(0, 0, 800, 600);
    fb.fill_rect_clip(full, 1234);
    fb.present_composited(&[full]).unwrap();
    let repaint = [
        Rect::new(-10, -9, 410, 609),
        Rect::new(400, 0, 401, 297),
        Rect::new(360, 240, 437, 370),
        Rect::new(0, 0, 800, 0),
    ];
    fb.prepare_scanout(&repaint);
    let pixels = unsafe { core::slice::from_raw_parts(fb.vaddr() as *const u32, 800 * 600) };
    for (i, &pixel) in pixels.iter().enumerate() {
        let visible = i % 800 >= 797 && i / 800 >= 297;
        assert_eq!(pixel, if visible { 1234 } else { 0 }, "index {i}");
    }
}

#[test]
fn direct_scanout_preserves_old_damage_after_repair_fragment_budget_exhaustion() {
    use framebuffer::Rect;
    let mut fb = direct_screen(false, false);
    let full = Rect::new(0, 0, 800, 600);
    fb.fill_rect_clip(full, 1);
    fb.present_composited(&[full]).unwrap();
    let repaint: Vec<_> = (0..64).map(|i| Rect::new(5 + 12 * i, 17, 4, 560)).collect();
    fb.prepare_scanout(&repaint);
    for &r in &repaint {
        fb.fill_rect_clip(r, 2);
    }
    let pixels = unsafe { core::slice::from_raw_parts(fb.vaddr() as *const u32, 800 * 600) };
    for (i, &pixel) in pixels.iter().enumerate() {
        let x = i % 800;
        let changed = x < 768 && (5..9).contains(&(x % 12)) && (17..577).contains(&(i / 800));
        assert_eq!(pixel, if changed { 2 } else { 1 }, "index {i}");
    }
}

#[test]
fn direct_cache_ranges_cover_repairs_without_accumulating_history() {
    let mut fb = direct_screen(true, false);
    let paint = |x| framebuffer::Rect::new(x, 0, 4, 8);
    for x in [0, 32, 64, 96] {
        let region = [paint(x)];
        fb.prepare_scanout(&region);
        fb.fill_rect(x, 0, 4, 8, 0xff00);
        fb.present_composited(&region).unwrap();
        gpu_mock::FAKE.with_borrow(|fake| {
            let spans: Vec<_> = fake.scanout_writes.iter()
                .map(|r| (r.x, r.y, r.width, r.height)).collect();
            let mut expected = vec![(x as usize, 0, 4, 8)];
            if x != 0 {
                expected.push(((x - 32) as usize, 0, 4, 8));
            }
            assert_eq!(spans, expected);
        });
    }
}

#[test]
fn direct_setup_failure_keeps_copy_presentation_but_runtime_loss_stops_writes() {
    let mut copy = direct_screen(false, true);
    let area = [framebuffer::Rect::new(0, 0, 16, 16)];
    copy.present_composited(&area).unwrap();
    gpu_mock::FAKE.with_borrow(|fake| assert_eq!(fake.presents, 1));
    drop(copy);
    assert_eq!(gpu_mock::live(), 0);

    let mut fb = direct_screen(true, false);
    fb.fill_rect(0, 0, 16, 16, 0xff00);
    fb.present_composited(&area).unwrap();
    let back = fb.vaddr();
    let front = gpu_mock::FAKE.with_borrow_mut(|fake| {
        fake.fail_work = true;
        fake.scanout_address
    });
    assert_ne!(front, back);
    assert!(fb.present_composited(&area).is_err());
    assert!(!fb.healthy());
    fb.prepare_scanout(&[]);
    fb.put_pixel(0, 0, 0xff);
    assert_eq!(unsafe { (back as *const u32).read() }, 0);
    assert_eq!(unsafe { (front as *const u32).read() }, 0xff00);
    drop(fb);
    assert_eq!(gpu_mock::live(), 2);
}

#[test]
fn software_gpu_backend_uses_cpu_drawing_but_the_same_present_protocol() {
    gpu_mock::reset();
    let fb = framebuffer::Framebuffer::try_gpu(1, gpu_screen())
        .unwrap()
        .unwrap();
    let (_cpu, expected) = setup();
    let _software = setup_framebuffer(fb);
    gpu_mock::FAKE.with(|fake| {
        let fake = fake.borrow();
        let pixels = unsafe {
            std::slice::from_raw_parts(expected.as_ptr() as *const u8, expected.len() * 4)
        };
        assert_eq!(&fake.presented[..pixels.len()], pixels);
        assert_eq!((fake.fills, fake.copies), (0, 0));
        assert!(fake.presents > 0);
    });
}

#[test]
fn gpu_timeout_prevents_cpu_reuse_of_both_copy_surfaces() {
    gpu_mock::reset();
    gpu_mock::FAKE.with(|fake| fake.borrow_mut().accelerated = gpu::CAP_ALL);
    let destination = framebuffer::Framebuffer::try_gpu(1, gpu_screen())
        .unwrap()
        .unwrap();
    let source = destination.new_gpu_canvas().unwrap();
    gpu_mock::FAKE.with(|fake| fake.borrow_mut().fail_work = true);
    let rectangle = framebuffer::Rect::new(0, 0, 800, 600);
    destination.copy_rect_from(&source, rectangle);
    assert!(!destination.healthy() && !source.healthy());
    for buffer in [&source, &destination] {
        buffer.fill_rect(0, 0, 1, 1, 0xff00ff);
        buffer.put_pixel(0, 0, 0xff00ff);
        assert_eq!(unsafe { (buffer.vaddr() as *const u32).read() }, 0);
        assert!(buffer.present(&[rectangle]).is_err());
    }
    drop(source);
    drop(destination);
    gpu_mock::FAKE.with(|fake| {
        assert!(!fake
            .borrow()
            .calls
            .iter()
            .any(|call| call.0 == gpu::DESTROY))
    });
}

#[test]
fn bounded_input_drain_retains_one_wake_until_the_queue_is_empty() {
    let mut memory = vec![0usize; input::INPUT_EVENT_QUEUE_BYTES / core::mem::size_of::<usize>()];
    let mut queue = input::InputEventQueue::new(memory.as_mut_ptr() as usize);
    queue.init();
    let budget = constants::MAX_INPUT_EVENTS_PER_FRAME;
    for _ in 0..budget * 3 {
        queue.push_with_event_kind(input::INPUT_EVENT_KIND_MOUSE_MOVE, 1);
    }
    for batch in 0..3 {
        for _ in 0..budget {
            assert_eq!(queue.pop(), Some(1));
        }
        assert_eq!(input_events::retain_queued_input_wake(&queue, budget), batch < 2);
        ipc::PENDING_HINT.with(|pending| {
            let expected = if batch < 2 { honoka_api::HONOKA_NOTIFICATION_INPUT } else { 0 };
            assert_eq!(pending.replace(0), expected);
        });
    }
    assert!(queue.is_empty());
    assert!(!input_events::retain_queued_input_wake(&queue, 0));
}

fn move_by(dx: i32, dy: i32) -> InputEvent {
    InputEvent::MouseMove { dx, dy }
}
fn button(pressed: bool) -> InputEvent {
    InputEvent::MouseButton { code: 1, pressed }
}

#[test]
fn native_scanout_presents_once_per_composited_frame_without_repainting_sparse_gaps() {
    let (mut fallback, fallback_pixels) = setup();
    fallback.process_input(move_by(-550, 180));
    fallback.render_if_needed();
    let sparse = PRESENTED.with(|rects| std::mem::take(&mut *rects.borrow_mut()));
    assert!(sparse.len() > 1);
    let (mut native, native_pixels) = setup_with_vblank(true);
    native.process_input(move_by(-550, 180));
    native.render_if_needed();
    assert_eq!(native_pixels, fallback_pixels);
    PRESENTED.with(|rects| {
        let rects = rects.borrow();
        assert_eq!(rects.len(), 1);
        let merged = rects[0];
        for rect in sparse {
            assert!(merged.x <= rect.x && merged.y <= rect.y);
            assert!(merged.x + merged.width >= rect.x + rect.width);
            assert!(merged.y + merged.height >= rect.y + rect.height);
        }
    });
    native.render_if_needed();
    PRESENTED.with(|rects| assert_eq!(rects.borrow().len(), 1));
}

#[test]
fn sparse_motion_uses_one_batch_for_software_and_vblank_scanout() {
    let event = || move_by(-550, 180);
    let (mut fallback, fallback_pixels) = setup();
    fallback.process_input(event());
    fallback.render_if_needed();
    let sparse = PRESENTED.with(|rects| std::mem::take(&mut *rects.borrow_mut()));
    assert_eq!(sparse.len(), 2);

    for (vblank, transactions) in [(false, false), (true, false), (false, true), (true, true)] {
        gpu_mock::reset();
        gpu_mock::FAKE.with_borrow_mut(|fake| {
            fake.batch_supported = true;
            let screen = gpu_screen();
            fake.display_layout = gpu::Layout::new(screen.width, screen.height, screen.stride_bytes);
        });
        let mut fb = framebuffer::Framebuffer::try_gpu(1, gpu_screen())
            .unwrap()
            .unwrap()
            .with_present_modes(vblank, true);
        if transactions {
            fb.enable_transactions().unwrap();
        }
        let mut software = setup_framebuffer(fb);
        gpu_mock::FAKE.with(|fake| fake.borrow_mut().calls.clear());
        software.process_input(event());
        software.render_if_needed();
        gpu_mock::FAKE.with(|fake| {
            let fake = fake.borrow();
            assert_eq!(fake.calls.len(), 1);
            let operation = if transactions { gpu::display::COMMIT } else { gpu::PRESENT_BATCH };
            assert_eq!(fake.calls[0].0, operation);
            let expected: Vec<_> = sparse.iter().map(|rect| gpu::Rect {
                x: rect.x as Word,
                y: rect.y as Word,
                width: rect.width as Word,
                height: rect.height as Word,
            }).collect();
            assert_eq!(fake.batches, [expected]);
            assert!(fake.presented.chunks_exact(4).zip(fallback_pixels.iter())
                .all(|(bytes, pixel)| bytes == pixel.to_ne_bytes()));
        });
    }
}

#[test]
fn resize_gesture_proposes_dimensions_before_surface_commit() {
    let (mut compositor, _pixels) = setup();
    let (base, _) = compositor.attach_input_queue(18, 1).unwrap();
    let mut events = honoka_api::WindowEventQueue::new(base);
    while events.pop().is_some() {}
    // Stay inside the rounded corner, rather than the transparent outer pixel.
    compositor.process_input(move_by(-120, 106));
    compositor.process_input(button(true));
    compositor.process_input(move_by(100, 80));
    compositor.process_input(button(false));
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (400, 300));
    let event = events.pop().expect("resize notification");
    assert_eq!(
        input::unpack_input_event(event).0,
        input::INPUT_EVENT_KIND_WINDOW_RESIZE
    );
    assert_eq!(input::unpack_input_event(event).2, 500);
    assert_eq!(input::unpack_input_event(event).3, 380);
}

#[test]
fn native_resize_checks_owner_size_and_allocation_before_commit() {
    let (mut compositor, _pixels) = setup();
    let (old, old_bytes) = compositor.attach_logical_framebuffer(18, 1).unwrap();
    assert!(compositor.resize_surface(19, 1, 500, 400).is_err());
    assert!(compositor.resize_surface(18, 1, usize::MAX, 400).is_err());
    assert!(compositor.resize_surface(18, 1, 71, 32).is_err());
    FAIL_ALLOCATION.with(|fail| fail.set(true));
    assert!(compositor.resize_surface(18, 1, 500, 400).is_err());
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (400, 300));
    let (new, bytes) = compositor.resize_surface(18, 1, 72, 32).unwrap();
    assert_ne!(new, old);
    assert_eq!(bytes, 72 * 32 * 4 + honoka_api::HONOKA_DAMAGE_QUEUE_BYTES);
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (72, 32));
    RELEASED.with(|released| assert!(released.borrow().contains(&(old, old_bytes))));
    compositor.render_if_needed();
}

#[test]
fn full_input_ring_cannot_lose_latest_resize() {
    let (mut compositor, _pixels) = setup();
    let (base, _) = compositor.attach_input_queue(18, 1).unwrap();
    let mut input = input::InputEventQueue::new(base);
    for _ in 0..input::INPUT_EVENT_QUEUE_CAPACITY + 1 {
        input.push_with_event_kind(1, 1);
    }
    honoka_api::publish_resize(base, 500, 400);
    honoka_api::publish_resize(base, 600, 450);
    let mut events = honoka_api::WindowEventQueue::new(base);
    assert!(!events.is_empty());
    let event = events.pop().unwrap();
    assert_eq!(
        input::unpack_input_event(event).0,
        input::INPUT_EVENT_KIND_WINDOW_RESIZE
    );
    assert_eq!(
        (
            input::unpack_input_event(event).2,
            input::unpack_input_event(event).3
        ),
        (600, 450)
    );
    assert_ne!(
        input::unpack_input_event(events.pop().unwrap()).0,
        input::INPUT_EVENT_KIND_WINDOW_RESIZE
    );
}

#[test]
fn guest_viewport_resize_preserves_mapping_and_source_stride() {
    let (mut compositor, pixels) = setup();
    let (base, _) = compositor
        .attach_logical_framebuffer_to_process(18, 1, 19)
        .unwrap();
    for y in 0..300 {
        for x in 0..400 {
            unsafe {
                (base as *mut u32)
                    .add(y * 400 + x)
                    .write(0x400000 | (y as u32) << 8 | (x as u32 & 255));
            }
        }
    }
    for (width, height) in [(150, 100), (500, 400), (400, 300)] {
        compositor.resize_viewport(18, 1, width, height).unwrap();
        compositor.render_if_needed();
        for y in 4..height.min(296) {
            for x in 4..width.min(396) {
                assert_eq!(
                    pixels[(80 + constants::TITLE_BAR_HEIGHT as usize + y) * 800 + 84 + x],
                    0x400000 | (y as u32) << 8 | (x as u32 & 255)
                );
            }
        }
    }
}

#[test]
fn fixed_framebuffer_mode_applies_to_fbdev_and_the_legacy_damage_queue() {
    for fbdev in [false, true] {
        let (mut c, pixels) = setup();
        assert_eq!(c.set_framebuffer_mode(18, 1, 800, 600).unwrap(), (800, 600));
        let address = if fbdev {
            let (base, size) = c.attach_logical_framebuffer_to_process(18, 1, 19).unwrap();
            assert_eq!(size, 800 * 600 * 4);
            base
        } else {
            let (base, size) = c.attach_logical_framebuffer(18, 1).unwrap();
            assert_eq!(size, honoka_api::HONOKA_DAMAGE_QUEUE_BYTES + 800 * 600 * 4);
            assert!(c.resize_surface(18, 1, 160, 100).is_err());
            base + honoka_api::HONOKA_DAMAGE_QUEUE_BYTES
        };
        unsafe { (address as *mut u32).add(800 * 600 - 1).write(0x123456); }
        c.process_input(InputEvent::Key { code: 0x57, pressed: true });
        c.resize_viewport(18, 1, 800, 600).unwrap();
        while c.render_if_needed() {}
        assert_eq!(pixels[800 * 600 - 1] & 0xffffff, 0x123456);
        c.destroy_window(18, 1).unwrap();
    }
}

#[test]
fn guest_remap_keeps_mode_after_viewport_resize() {
    let (mut compositor, _pixels) = setup();
    let (_, bytes) = compositor
        .attach_logical_framebuffer_to_process(18, 1, 19)
        .unwrap();
    compositor.resize_viewport(18, 1, 200, 100).unwrap();
    compositor.detach_logical_framebuffer(18, 1).unwrap();
    let (_, remapped_bytes) = compositor
        .attach_logical_framebuffer_to_process(18, 1, 19)
        .unwrap();
    assert_eq!(remapped_bytes, bytes);
    assert_eq!(remapped_bytes, 400 * 300 * 4);
    assert_eq!(compositor.window_content_size(18, 1).unwrap(), (200, 100));
}

#[test]
fn stalled_guest_receives_latest_absolute_positions_on_both_sides_of_a_click() {
    let mut memory = vec![0usize; input::INPUT_EVENT_QUEUE_BYTES / core::mem::size_of::<usize>()];
    let base = memory.as_mut_ptr() as usize;
    let ring = input::InputEventQueue::new(base);
    ring.init();
    let mut writer = honoka_api::WindowEventQueue::new(base);
    let mut reader = honoka_api::WindowEventQueue::new(base);
    let point = |x, y| input::pack_input_event(
        input::INPUT_EVENT_KIND_MOUSE_MOVE, 0, x, y, honoka_api::HONOKA_INPUT_FLAG_ABSOLUTE,
    );
    let button = |down| input::pack_input_event(input::INPUT_EVENT_KIND_MOUSE_BUTTON, 1, down, 0, 0);
    let wheel = input::pack_input_event(input::INPUT_EVENT_KIND_MOUSE_WHEEL, 0, -1, 0, 0);
    let mut wakes = 0;
    for x in 0..4096 {
        wakes += usize::from(writer.publish(point(x, 1), true));
    }
    assert_eq!(wakes, 1);
    assert!(!reader.is_empty());
    assert!(writer.publish(button(1), true));
    for x in 0..4096 {
        writer.publish(point(4095 - x, 2), true);
    }
    assert!(writer.publish(button(0), true));
    assert!(writer.publish(point(41, 70), true));
    assert!(writer.publish(wheel, true));
    assert!(writer.publish(point(4095, 1), true));
    assert_eq!(ring.debug_counters().3, 0);
    for event in [point(4095, 1), button(1), point(0, 2), button(0), point(41, 70), wheel, point(4095, 1)] {
        assert_eq!(reader.pop(), Some(event));
    }
    assert!(reader.is_empty());
    assert_eq!(reader.pop(), None);
    assert!(writer.publish(point(4, 5), true));
    assert_eq!(reader.pop(), Some(point(4, 5)));
    // Native graphics clients still see every sample, as do relative mice.
    for framebuffer in [true, false] {
        let flags = if framebuffer { 0 } else { honoka_api::HONOKA_INPUT_FLAG_ABSOLUTE };
        let motion = input::pack_input_event(input::INPUT_EVENT_KIND_MOUSE_MOVE, 0, -17, 4, flags);
        assert!(writer.publish(motion, framebuffer));
        assert!(writer.publish(motion, framebuffer));
        assert_eq!(reader.pop(), Some(motion));
        assert_eq!(reader.pop(), Some(motion));
        assert!(reader.is_empty());
    }
}

#[test]
fn framebuffer_fullscreen_repositions_a_stationary_pointer_without_an_extra_move() {
    let (mut c, _pixels) = setup();
    c.set_framebuffer_mode(18, 1, 800, 600).unwrap();
    let (base, _) = c.attach_input_queue(18, 1).unwrap();
    let mut queue = honoka_api::WindowEventQueue::new(base);
    c.process_input(move_by(-300, 0));
    while queue.pop().is_some() {}
    for (x, y) in [(300, 300), (216, 190)] {
        c.process_input(InputEvent::Key { code: 0x57, pressed: true });
        c.process_input(InputEvent::Key { code: 0x57, pressed: false });
        let resize = input::unpack_input_event(queue.pop().unwrap());
        assert_eq!(resize.0, input::INPUT_EVENT_KIND_WINDOW_RESIZE);
        let point = input::unpack_input_event(queue.pop().unwrap());
        assert_eq!(point, (input::INPUT_EVENT_KIND_MOUSE_MOVE, 0, x, y, honoka_api::HONOKA_INPUT_FLAG_ABSOLUTE));
        assert!(queue.is_empty());
    }
}

#[test]
fn resized_guest_pointer_uses_the_cropped_backing_extent_and_returns_without_drift() {
    let (mut compositor, _) = setup();
    compositor
        .attach_logical_framebuffer_to_process(18, 1, 19)
        .unwrap();
    let (base, _) = compositor.attach_input_queue(18, 1).unwrap();
    let mut events = honoka_api::WindowEventQueue::new(base);
    // The guest backing remains 400x300 even in a larger viewport.
    compositor.resize_viewport(18, 1, 600, 450).unwrap();
    for (dx, dy, x, y) in [
        (0, 150, 399, 299),
        (-500, -330, 16, 10),
        (290, 260, 306, 270),
    ] {
        compositor.process_input(move_by(dx, dy));
        let mut last = None;
        while let Some(packed) = events.pop() {
            let event = input::unpack_input_event(packed);
            if event.0 == input::INPUT_EVENT_KIND_MOUSE_MOVE {
                last = Some((event.2, event.3));
            }
        }
        assert_eq!(last, Some((x, y)));
    }
}

#[test]
fn parallel_fbdev_tile_columns_merge_to_two_exact_strips() {
    let (mut compositor, pixels) = setup();
    let (source, _) = compositor.attach_logical_framebuffer_to_process(18, 1, 19).unwrap();
    compositor.render_if_needed();
    PRESENTED.with(|rects| rects.borrow_mut().clear());
    for row in (0..300).step_by(16) {
        for column in [1, 129] {
            unsafe { (source as *mut u32).add(row * 400 + column).write(0x123456); }
        }
    }
    compositor.invalidate_presented_logical_framebuffer(1);
    assert_eq!(compositor.pending_damage_for_test().len(), 2);
    compositor.render_if_needed();
    PRESENTED.with(|rects| {
        let rects = rects.borrow();
        assert_eq!(rects.len(), 2);
        for rect in rects.iter() {
            assert!(rect.x == 84 || rect.x == 84 + 128);
            assert_eq!((rect.y, rect.width, rect.height), (110, 32, 300));
        }
        assert_eq!(rects.iter().map(|r| r.width * r.height).sum::<i32>(), 2 * 32 * 300);
    });
    let actual = pixels.clone();
    compositor.render_reference_for_test();
    assert_eq!(pixels, actual);
}

#[test]
fn queued_client_damage_keeps_distant_updates_and_clock_damage_separate() {
    use framebuffer::Rect;
    use honoka_api::*;
    for legacy in [false, true] {
        let (mut compositor, pixels) = setup();
        let (queue, _) = compositor.attach_logical_framebuffer(18, 1).unwrap();
        let source = queue + HONOKA_DAMAGE_QUEUE_BYTES;
        compositor.render_if_needed();
        PRESENTED.with(|rects| rects.borrow_mut().clear());
        let damage = [Rect::new(1, 2, 8, 6), Rect::new(380, 280, 10, 12)];
        for rect in damage {
            for row in rect.y..rect.y + rect.height {
                for column in rect.x..rect.x + rect.width {
                    unsafe { (source as *mut u32).add(row as usize * 400 + column as usize).write(0x123456); }
                }
            }
        }
        unsafe {
            let words = queue as *mut usize;
            for (index, rect) in damage.into_iter().enumerate() {
                let entry = HONOKA_DAMAGE_QUEUE_HEADER_WORDS + index * HONOKA_DAMAGE_ENTRY_WORDS;
                for (offset, value) in [rect.x, rect.y, rect.width, rect.height].into_iter().enumerate() {
                    words.add(entry + offset).write(value as usize);
                }
            }
            // The legacy single-slot publication and ordinary ring may coexist.
            words.add(4).write(usize::from(legacy));
            words.add(2).write(usize::from(legacy));
            words.add(3).write(2);
        }
        let clock = Rect::new(700, 0, 50, 20);
        compositor.queue_damage_for_test(clock, false);
        compositor.invalidate_presented_logical_framebuffer(1);
        let queued = compositor.pending_damage_for_test();
        assert_eq!(queued.len(), 3);
        let area: i32 = queued.iter().map(|rect| rect.width * rect.height).sum();
        assert_eq!(area, 8 * 6 + 10 * 12 + 50 * 20);
        compositor.render_if_needed();
        PRESENTED.with(|rects| assert_eq!(rects.borrow().iter().map(|rect| rect.width * rect.height).sum::<i32>(), area));
        let actual = pixels.clone();
        compositor.render_reference_for_test();
        assert_eq!(pixels, actual);
        println!("SPARSE-CLIENT-DAMAGE rectangles=3 painted-pixels={area} bounding-pixels={}", (750 - 85) * 402);
    }
}

#[test]
fn damage_strip_bridge_rechecks_earlier_entries_without_joining_l_shapes_or_gaps() {
    use framebuffer::Rect;
    let (mut compositor, _) = setup();
    for x in [0, 32, 16] {
        compositor.queue_damage_for_test(Rect::new(x, 0, 16, 16), false);
    }
    let damage = compositor.pending_damage_for_test();
    assert_eq!(damage.len(), 1);
    assert_eq!((damage[0].x, damage[0].y, damage[0].width, damage[0].height), (0, 0, 48, 16));
    compositor.queue_damage_for_test(Rect::new(0, 16, 16, 16), false);
    compositor.queue_damage_for_test(Rect::new(64, 0, 16, 16), false);
    assert_eq!(compositor.pending_damage_for_test().len(), 3);
}

#[test]
fn fbdev_capture_skips_idle_frames_and_presents_only_changed_tiles() {
    let (mut compositor, pixels) = setup();
    let (source, _) = compositor
        .attach_logical_framebuffer_to_process(18, 1, 19)
        .unwrap();
    compositor.render_if_needed();
    PRESENTED.with(|rects| rects.borrow_mut().clear());
    compositor.invalidate_presented_logical_framebuffer(1);
    compositor.render_if_needed();
    PRESENTED.with(|rects| assert!(rects.borrow().is_empty()));
    unsafe {
        (source as *mut u32).add(50 * 400 + 73).write(0x123456);
    }
    compositor.invalidate_presented_logical_framebuffer(1);
    compositor.render_if_needed();
    assert_eq!(
        pixels[(80 + constants::TITLE_BAR_HEIGHT as usize + 50) * 800 + 84 + 73],
        0x123456
    );
    PRESENTED.with(|rects| {
        let rects = rects.borrow();
        assert_eq!(rects.len(), 1);
        assert_eq!(rects[0].width * rects[0].height, 32 * 16);
    });
    compositor.detach_logical_framebuffer(18, 1).unwrap();
    RELEASED.with(|released| {
        assert_eq!(
            released
                .borrow()
                .iter()
                .filter(|(_, bytes)| *bytes == 400 * 300 * 4)
                .count(),
            2
        )
    });
}

#[test]
fn fbdev_capture_allocation_failure_keeps_the_existing_full_redraw_path() {
    let (mut compositor, pixels) = setup();
    FAIL_CAPTURE.with(|fail| fail.set(true));
    let (source, _) = compositor
        .attach_logical_framebuffer_to_process(18, 1, 19)
        .unwrap();
    unsafe {
        (source as *mut u32).add(50 * 400 + 73).write(0x654321);
    }
    compositor.invalidate_presented_logical_framebuffer(1);
    compositor.render_if_needed();
    assert_eq!(
        pixels[(80 + constants::TITLE_BAR_HEIGHT as usize + 50) * 800 + 84 + 73],
        0x654321
    );
    compositor.detach_logical_framebuffer(18, 1).unwrap();
}

#[test]
fn coalesced_present_notifications_update_both_surfaces_not_an_unrelated_window() {
    let (mut compositor, pixels) = setup();
    let second = compositor.create_window(18, 510, 80, 200, 100).unwrap();
    let third = compositor.create_window(18, 20, 400, 160, 100).unwrap();
    let surfaces = [(1, 400), (second, 200), (third, 160)].map(|(id, stride)| {
        let (source, _) = compositor
            .attach_logical_framebuffer_to_process(18, id, 19)
            .unwrap();
        (source, stride)
    });
    compositor.render_if_needed();
    let unnotified_pixel = pixels[435 * 800 + 29];
    for (index, &(source, stride)) in surfaces.iter().enumerate() {
        unsafe {
            (source as *mut u32)
                .add(5 * stride + 5)
                .write(0x123450 + index as u32);
        }
    }
    // Model A9N's OR coalescing, including clients that mint a low-32-bit ID.
    let identifier = honoka_api::HONOKA_NOTIFICATION_PRESENT | 1 | (second & 0xffff_ffff);
    compositor.invalidate_presented_logical_framebuffer(identifier & 0xffff_ffff);
    compositor.render_if_needed();
    assert_eq!(pixels[115 * 800 + 89], 0x123450, "first surface lost");
    assert_eq!(pixels[115 * 800 + 519], 0x123451, "second surface lost");
    assert_eq!(
        pixels[435 * 800 + 29], unnotified_pixel,
        "unnotified surface was captured"
    );
    // Full-handle callers and unrelated high category bits retain the same hint.
    compositor.invalidate_presented_logical_framebuffer(
        honoka_api::HONOKA_NOTIFICATION_PRESENT | honoka_api::HONOKA_NOTIFICATION_INPUT | third,
    );
    compositor.render_if_needed();
    assert_eq!(pixels[435 * 800 + 29], 0x123452);
}

#[test]
fn a_reused_present_hint_does_not_make_a_stale_control_handle_valid() {
    let (mut compositor, _pixels) = setup();
    compositor.destroy_window(18, 1).unwrap();
    let replacement = compositor.create_window(18, 80, 80, 400, 300).unwrap();
    assert_ne!(replacement, 1);
    assert!(compositor.window_content_size(18, 1).is_err());
    assert!(compositor.destroy_window(18, 1).is_err());
    assert!(compositor.window_content_size(19, replacement).is_err());
    assert_eq!(
        compositor.window_content_size(18, replacement).unwrap(),
        (400, 300)
    );
    // Late notifications are harmless hints for the current window in that bit.
    compositor.invalidate_presented_logical_framebuffer(1);
    assert!(compositor.window_content_size(18, replacement).is_ok());
}

fn compare(events: &[InputEvent], drag: bool) -> Vec<framebuffer::Rect> {
    let (mut batched, pixels) = setup();
    let (mut reference, expected) = setup();
    for compositor in [&mut batched, &mut reference] {
        if drag {
            compositor.process_input(move_by(-300, -210)); // title at (300,90)
            compositor.process_input(button(true));
            compositor.render_if_needed();
        }
    }
    for &event in events {
        reference.process_input(event);
        reference.render_if_needed();
    }
    PRESENTED.with(|rects| rects.borrow_mut().clear());
    for &event in events {
        batched.process_input(event);
    }
    assert!(batched.has_pending_render());
    batched.render_if_needed();
    assert!(!batched.has_pending_render());
    assert_eq!(
        pixels, expected,
        "batched motion differs from drawing each position"
    );
    PRESENTED.with(|rects| std::mem::take(&mut *rects.borrow_mut()))
}

#[test]
fn failed_cursor_setup_redraws_on_the_live_primary_without_waiting_for_motion() {
    for primary_fails in [false, true] {
        gpu_mock::reset();
        let screen = gpu_screen();
        gpu_mock::FAKE.with_borrow_mut(|fake| {
            fake.display_layout = gpu::Layout::new(screen.width, screen.height, screen.stride_bytes);
            fake.cursor_support = true;
            fake.display_owner = 42;
            fake.fail_cursor = true;
        });
        let mut fb = framebuffer::Framebuffer::try_gpu(1, screen).unwrap().unwrap();
        fb.enable_transactions().unwrap();
        gpu_mock::FAKE.with_borrow_mut(|fake| fake.fail_work = primary_fails);
        let compositor = setup_framebuffer(fb);
        assert!(!compositor.has_pending_render());
        gpu_mock::FAKE.with_borrow(|fake| {
            if primary_fails {
                assert!(fake.cursor_updates.is_empty());
                assert!(!fake.calls.iter().any(|call| call.0 == gpu::display::CREATE_CURSOR));
            } else {
                assert_eq!(fake.cursor_updates.len(), 1);
                assert_eq!(fake.presents, 2);
            }
        });
    }
}

#[test]
fn display_cursor_motion_needs_no_primary_damage_or_image_upload() {
    gpu_mock::reset();
    let screen = gpu_screen();
    gpu_mock::FAKE.with_borrow_mut(|fake| {
        fake.display_layout = gpu::Layout::new(screen.width, screen.height, screen.stride_bytes);
        fake.cursor_support = true;
        fake.display_owner = 42;
    });
    let mut fb = framebuffer::Framebuffer::try_gpu(1, screen).unwrap().unwrap();
    fb.enable_transactions().unwrap();
    let mut compositor = setup_framebuffer(fb);
    let presents = gpu_mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.cursor_updates.len(), 1);
        assert!(fake.cursor_updates[0].3);
        fake.calls.clear();
        fake.presents
    });
    for _ in 0..64 {
        compositor.process_input(move_by(2, 1));
    }
    assert!(compositor.has_pending_render());
    compositor.render_if_needed();
    assert!(!compositor.has_pending_render());
    gpu_mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.cursor_updates.len(), 2);
        let (x, y, _, upload) = fake.cursor_updates[1];
        assert_eq!((x, y, upload), (728, 364, false));
        assert_eq!(fake.presents, presents);
        assert_eq!(fake.calls.len(), 1);
        assert_eq!(fake.calls[0].0, gpu::display::MOVE_CURSOR);
    });
    compositor.process_input(move_by(1, 2));
    compositor.process_input(move_by(-1, -2));
    compositor.render_if_needed();
    gpu_mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.calls.len(), 1);
        fake.fail_work = true;
    });
    compositor.process_input(move_by(10, 20));
    compositor.render_if_needed();
    gpu_mock::FAKE.with_borrow_mut(|fake| {
        assert_eq!(fake.cursor_hides, 1);
        fake.fail_work = false;
    });
    compositor.process_input(move_by(-20, -30));
    compositor.render_if_needed();
    gpu_mock::FAKE.with_borrow(|fake| {
        assert_eq!(fake.cursor_updates.len(), 3);
        assert!(fake.presents > presents);
    });
}

#[test]
fn cursor_burst_draws_two_regions_with_pixel_exact_results() {
    let moves: Vec<_> = (0..64).map(|_| move_by(-3, 1)).collect();
    let damage = compare(&moves, false);
    assert_eq!(damage.len(), 2);
    assert_eq!(
        damage.iter().map(|r| r.width * r.height).sum::<i32>(),
        2 * (constants::CURSOR_WIDTH + 2) * (constants::CURSOR_HEIGHT + 2)
    );
}

#[test]
fn cursor_reversal_and_clipping_keep_sequential_positions() {
    compare(
        &[
            move_by(1000, 1000),
            move_by(-150, -160),
            move_by(-1000, -1000),
            move_by(80, 90),
        ],
        false,
    );
}

#[test]
fn dragged_outline_stays_sparse_instead_of_becoming_fullscreen_damage() {
    let moves: Vec<_> = (0..64).map(|_| move_by(2, 1)).collect();
    let damage = compare(&moves, true);
    assert!(damage.len() <= 10);
    assert!(damage.iter().map(|r| r.width * r.height).sum::<i32>() < 30_000);
}

#[test]
fn drag_release_erases_first_outline_and_places_window_at_final_position() {
    let mut events: Vec<_> = (0..32).map(|_| move_by(2, 1)).collect();
    events.push(button(false));
    events.push(move_by(100, 80));
    compare(&events, true);
}

#[test]
fn click_between_moves_preserves_transition_damage() {
    compare(
        &[
            move_by(-300, -150),
            button(true),
            button(false),
            move_by(70, 30),
        ],
        false,
    );
}

#[test]
fn repeated_clock_damage_stays_sparse_and_keeps_sequential_pixels() {
    let (mut batched, pixels) = setup();
    let (mut reference, expected) = setup();
    for second in 0..100 {
        batched.process_input(move_by(-2, 1));
        reference.process_input(move_by(-2, 1));
        batched.set_clock(1, 2, second);
        reference.set_clock(1, 2, second);
        reference.render_if_needed();
    }
    PRESENTED.with(|rects| rects.borrow_mut().clear());
    batched.render_if_needed();
    assert_eq!(pixels, expected);
    assert!(!batched.has_pending_render());
    PRESENTED.with(|rects| {
        let rects = rects.borrow();
        assert_eq!(rects.len(), 3); // One clock update and two cursor endpoints.
        assert!(rects.iter().map(|r| r.width * r.height).sum::<i32>() < 4000);
    });
    batched.render_if_needed();
    PRESENTED.with(|rects| assert_eq!(rects.borrow().len(), 3));
}

#[test]
fn contained_damage_preserves_exact_union_without_filling_sparse_gaps() {
    use framebuffer::Rect;
    let (mut compositor, _) = setup();
    let mut expected = vec![false; 80 * 60];
    let mut seed = 0x129345u64;
    for step in 0..128 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
        let rect = if step % 17 == 0 {
            Rect::new(-5, -3, 60, 40)
        } else {
            Rect::new((seed % 90) as i32 - 10, ((seed >> 16) % 70) as i32 - 10,
                ((seed >> 32) % 35) as i32, ((seed >> 48) % 25) as i32)
        };
        compositor.queue_damage_for_test(rect, false);
        for y in 0..60 {
            for x in 0..80 {
                let inside = |r: Rect| x >= r.x && y >= r.y
                    && x < r.x + r.width && y < r.y + r.height;
                expected[(y * 80 + x) as usize] |= inside(rect);
                assert_eq!(compositor.pending_damage_for_test().iter().any(|r| inside(*r)),
                    expected[(y * 80 + x) as usize], "step={step} x={x} y={y}");
            }
        }
    }
    // A superset replaces the entire contained prefix; further repeats cannot
    // overflow the queue into a full-screen repaint.
    let outer = Rect::new(0, 0, 128, 128);
    for _ in 0..1000 {
        compositor.queue_damage_for_test(outer, false);
        compositor.queue_damage_for_test(Rect::new(4, 5, 8, 9), false);
    }
    assert_eq!(compositor.pending_damage_for_test().len(), 1);
    let rect = compositor.pending_damage_for_test()[0];
    assert_eq!((rect.x, rect.y, rect.width, rect.height), (0, 0, 128, 128));
}

#[test]
fn damage_dedup_matches_original_queue_with_translucent_windows_and_scanout_modes() {
    use framebuffer::Rect;
    for merged in [false, true] {
        for opacity in [1, 127, 254, 255] {
            let (mut optimized, pixels) = setup_with_vblank(merged);
            let (mut reference, expected) = setup_with_vblank(merged);
            optimized.set_window_opacity(18, 1, opacity).unwrap();
            reference.set_window_opacity(18, 1, opacity).unwrap();
            optimized.render_if_needed();
            reference.render_if_needed();
            // The same final window state, painted through independent queues.
            for index in 0..300 {
                let rect = match index % 5 {
                    0 => Rect::new(70, 70, 430, 330),
                    1 => Rect::new(100, 100, 100, 100),
                    2 => Rect::new(550, 30, 80, 40),
                    3 => Rect::new(-10, -10, 30, 30),
                    _ => Rect::new(80, 80, 1, 1),
                };
                optimized.queue_damage_for_test(rect, false);
                reference.queue_damage_for_test(rect, true);
            }
            PRESENTED.with(|rects| rects.borrow_mut().clear());
            optimized.render_if_needed();
            PRESENTED.with(|rects| assert_eq!(rects.borrow().len(), if merged { 1 } else { 3 }));
            reference.render_if_needed();
            assert_eq!(pixels, expected, "merged={merged} opacity={opacity}");
            assert!(!optimized.has_pending_render());
        }
    }
}

#[path = "images.rs"]
mod images;
#[path = "stream.rs"]
mod stream;

#[test]
fn missed_flip_keeps_the_planes_immutable_until_the_compositor_rechecks_the_latch() {
    use gpu::display::{POLL_SCANOUT, QUEUE_SCANOUT, WAIT_SCANOUT};
    for (delay, blocking) in [(0, false), (8, false), (8, true)] {
        let mut fb = queued_screen(true, false, None, Some(delay), true);
        let rect = [framebuffer::Rect::new(2, 2, 8, 4)];
        fb.present_composited(&rect).unwrap();
        fb.enable_queued_scanout();
        let back = fb.vaddr();
        gpu_mock::FAKE.with_borrow_mut(|f| {
            f.calls.clear();
            f.retry_us = Some(1000);
        });
        fb.present_composited(&rect).unwrap();
        if delay != 0 {
            assert_eq!(fb.scanout_delay_us(), Some(8000));
            fb.poll_scanout().unwrap();
        }
        assert_eq!(fb.scanout_delay_us(), Some(1000));
        assert_eq!(fb.vaddr(), back);
        assert!(fb.present_composited(&rect).is_err());
        gpu::info(1).unwrap();
        if blocking {
            fb.retire_scanout().unwrap();
        } else {
            fb.poll_scanout().unwrap();
        }
        assert!(fb.scanout_delay_us().is_none());
        assert_ne!(fb.vaddr(), back);
        gpu_mock::FAKE.with_borrow(|f| {
            let codes: Vec<_> = f.calls.iter().map(|x| x.0).collect();
            assert_eq!(codes, [QUEUE_SCANOUT, POLL_SCANOUT, gpu::GET_INFO,
                if blocking { WAIT_SCANOUT } else { POLL_SCANOUT }]);
            assert_eq!(f.scanout_address, back);
        });
    }
}

fn queued_pixels() -> (usize, Vec<u32>) {
    gpu_mock::FAKE.with_borrow(|fake| {
        let address = fake.scanout_address;
        assert_ne!(address, 0);
        let screen = gpu_screen();
        let pixels = unsafe {
            core::slice::from_raw_parts(address as *const u32, screen.width * screen.height)
        };
        (address, pixels.to_vec())
    })
}

#[test]
fn queued_full_repaint_can_finish_while_the_preceding_plane_waits_for_vblank() {
    let (mut cpu, expected) = setup_with_vblank(true);
    let full = framebuffer::Rect::new(0, 0, 800, 600);
    let mut display = setup_with_timer(
        queued_screen(true, false, None, Some(8), true),
        timer::PROFILE_PORT,
    );
    #[cfg(not(feature = "honoka-frame-events"))]
    display.profile_request(gfx::honoka::HONOKA_PROFILE_START).unwrap();
    display.enable_queued_scanout();
    let mut frames = Vec::new();
    let mut addresses = Vec::new();
    let paint = |target: &mut Compositor, n| {
        target.process_input(move_by(17, -6));
        target.set_clock(10, 20, n);
        target.queue_damage_for_test(full, false);
        while target.render_if_needed() {}
    };
    let (first, old) = queued_pixels();
    let startup = gpu_mock::live(); // two planes and the background canvas
    for n in 1..=9 {
        paint(&mut cpu, n);
        frames.push(expected.clone());
        paint(&mut display, n);
        if n == 1 {
            assert_eq!(gpu_mock::live(), startup);
            assert_eq!(display.scanout_delay_us(), Some(8000));
            continue;
        }
        if n == 2 {
            // First contention requests a spare. The driver cannot test
            // scanout allocations until the pending flip has retired.
            assert!(display.has_pending_render());
            assert_eq!(queued_pixels().0, first);
            assert!(queued_pixels().1 == old);
            display.poll_scanout();
            while display.render_if_needed() {}
        } else {
            assert!(!display.has_pending_render());
            gpu_mock::FAKE.with_borrow_mut(|f| f.retry_us = Some(1000));
            display.poll_scanout();
            assert_eq!(display.scanout_delay_us(), Some(1000));
            assert!(queued_pixels().1 == frames[usize::from(n) - 3]);
            display.poll_scanout();
        }
        let (address, pixels) = queued_pixels();
        assert!(pixels == frames[usize::from(n) - 2]);
        addresses.push(address);
        assert_eq!(gpu_mock::live(), startup + 1);
        assert_eq!(display.scanout_delay_us(), Some(8000));
    }
    assert!(addresses.windows(3).all(|v| v[0] != v[1] && v[1] != v[2] && v[0] != v[2]));
    display.retire_scanout();
    assert!(queued_pixels().1 == expected);
    // The first sparse frame after a full-screen stream uses the normal
    // repair path. Neither the old spare's contents nor old clock may leak.
    for step in [move_by(-55, 12), move_by(87, -2)] {
        cpu.process_input(step);
        while cpu.render_if_needed() {}
        display.process_input(step);
        while display.render_if_needed() {}
        display.retire_scanout();
        assert!(queued_pixels().1 == expected);
    }
    #[cfg(not(feature = "honoka-frame-events"))]
    {
        display.profile_request(gfx::honoka::HONOKA_PROFILE_STOP).unwrap();
        assert_eq!(display.profile_request(gfx::honoka::HONOKA_PROFILE_OVERLAP).unwrap(), (7, 7));
    }
    drop(display);
    assert_eq!(gpu_mock::live(), 0);
}

const FULL: framebuffer::Rect = framebuffer::Rect::new(0, 0, 800, 600);

fn queued_paint(fb: &mut framebuffer::Framebuffer, color: u32) {
    assert!(fb.try_begin_repaint(&[FULL]));
    fb.prepare_scanout(&[FULL]);
    fb.fill_rect(0, 0, 800, 600, color);
    fb.present_composited(&[FULL]).unwrap();
}

fn request_extra_plane(reject: bool) -> framebuffer::Framebuffer {
    let mut fb = queued_screen(true, false, None, Some(7), true);
    fb.enable_queued_scanout();
    queued_paint(&mut fb, 0x112233);
    queued_paint(&mut fb, 0x223344);
    assert!(!fb.try_begin_repaint(&[FULL]));
    assert_eq!(gpu_mock::live(), 2);
    gpu_mock::FAKE.with_borrow_mut(|f| f.no_scanout_memory = reject);
    fb.poll_scanout().unwrap();
    assert_eq!(gpu_mock::live(), if reject { 2 } else { 3 });
    gpu_mock::FAKE.with_borrow_mut(|f| f.no_scanout_memory = false);
    fb
}

#[test]
fn queued_full_repaint_keeps_the_worker_target_if_the_ack_arrives_mid_draw() {
    let mut fb = request_extra_plane(false);
    queued_paint(&mut fb, 0x334455);
    let queued = fb.vaddr();
    let (front, pixels) = queued_pixels();
    assert!(!fb.try_begin_repaint(&[framebuffer::Rect::new(0, 0, 799, 600)]));
    assert!(fb.try_begin_repaint(&[FULL]));
    let target = fb.vaddr();
    assert_ne!(target, front);
    assert_ne!(target, queued);
    fb.prepare_scanout(&[FULL]);
    fb.fill_rect(0, 0, 800, 300, 0x445566);
    assert!(queued_pixels().1 == pixels);
    fb.poll_scanout().unwrap();
    let (current, latched) = queued_pixels();
    assert_eq!(queued, current);
    assert!(latched.iter().all(|&p| p & 0xffffff == 0x334455));
    assert_eq!(fb.vaddr(), target);
    fb.fill_rect(0, 300, 800, 300, 0x556677);
    fb.present_composited(&[FULL]).unwrap();
    fb.retire_scanout().unwrap();
    let (current, latched) = queued_pixels();
    assert_eq!(target, current);
    let (top, bottom) = latched.split_at(800 * 300);
    assert!(top.iter().all(|&p| p & 0xffffff == 0x445566));
    assert!(bottom.iter().all(|&p| p & 0xffffff == 0x556677));
    drop(fb);
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn queued_full_repaint_drains_two_points_on_alarm_failure_or_drop() {
    for drain in [false, true] {
        let mut fb = request_extra_plane(false);
        queued_paint(&mut fb, 0x334455);
        queued_paint(&mut fb, 0x445566);
        let target = fb.vaddr();
        assert!(!fb.try_begin_repaint(&[FULL]));
        fb.put_pixel(0, 0, 0xabcdef);
        if drain {
            fb.retire_scanout().unwrap();
            assert!(fb.scanout_delay_us().is_none());
            let (current, latched) = queued_pixels();
            assert_eq!(target, current);
            assert!(latched.iter().all(|&p| p & 0xffffff == 0x445566));
        }
        drop(fb);
        assert_eq!(gpu_mock::live(), 0);
        gpu_mock::FAKE.with_borrow(|f| {
            assert_eq!(f.pending_plane, None);
            assert_eq!(f.scanout, None);
        });
    }
}

#[test]
fn queued_full_repaint_keeps_two_planes_after_allocation_failure() {
    let mut fb = request_extra_plane(true);
    for value in [0x334455, 0x445566, 0x556677] {
        queued_paint(&mut fb, value);
        assert!(!fb.try_begin_repaint(&[FULL]));
        fb.poll_scanout().unwrap();
        assert_eq!(gpu_mock::live(), 2);
        assert!(queued_pixels().1.iter().all(|&p| p & 0xffffff == value));
    }
    drop(fb);
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn queued_full_repaint_lost_ack_does_not_publish_or_reuse_the_staged_image() {
    let mut fb = request_extra_plane(false);
    queued_paint(&mut fb, 0x334455);
    let queued = fb.vaddr();
    let front = queued_pixels();
    queued_paint(&mut fb, 0x445566);
    let target = fb.vaddr();
    gpu_mock::FAKE.with_borrow_mut(|f| f.fail_work = true);
    assert!(fb.poll_scanout().is_err());
    assert!(!fb.healthy());
    fb.put_pixel(0, 0, 0xabcdef);
    assert!(queued_pixels() == front);
    assert_eq!(unsafe { (queued as *const u32).read() } & 0xffffff, 0x334455);
    assert_eq!(unsafe { (target as *const u32).read() } & 0xffffff, 0x445566);
    drop(fb);
    assert_eq!(gpu_mock::live(), 3);
}

#[test]
fn queued_full_repaint_rejects_partial_submission_of_a_stale_spare() {
    let mut fb = request_extra_plane(false);
    queued_paint(&mut fb, 0x334455);
    let (front, pixels) = queued_pixels();
    assert!(fb.try_begin_repaint(&[FULL]));
    assert!(!fb.try_begin_repaint(&[FULL]));
    let small = framebuffer::Rect::new(0, 0, 12, 12);
    fb.fill_rect(0, 0, 12, 12, 0xff00ff);
    assert_eq!(fb.present_composited(&[small]), Err(RequestError::InvalidArgument));
    assert_eq!(front, queued_pixels().0);
    assert!(queued_pixels().1 == pixels);
    fb.fill_rect(0, 0, 800, 600, 0x456789);
    fb.present_composited(&[FULL]).unwrap();
    fb.retire_scanout().unwrap();
    assert!(queued_pixels().1.iter().all(|&p| p & 0xffffff == 0x456789));
    drop(fb);
    assert_eq!(gpu_mock::live(), 0);
}

#[test]
fn queued_full_repaint_interleaves_with_repairs_and_zero_delay_flips() {
    let mut fb = request_extra_plane(false);
    let mut expected = vec![0x223344; 800 * 600];
    let mut pending: Option<Vec<u32>> = None;
    let mut seed = 69u32;
    let check = |wanted: &[u32]| {
        let (_, actual) = queued_pixels();
        assert!(actual.iter().zip(wanted).all(|(&a, &b)| a & 0xffffff == b));
    };
    for i in 1..=48 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let rect = if seed & 4 == 0 {
            FULL
        } else {
            framebuffer::Rect::new((seed % 700) as i32, ((seed >> 9) % 500) as i32, 55, 82)
        };
        let mut draw = fb.try_begin_repaint(&[rect]);
        if let Some(previous) = pending.take() {
            assert_eq!(draw, rect == FULL);
            if !draw || seed & 1 == 0 {
                fb.poll_scanout().unwrap();
                check(&expected);
                if !draw {
                    draw = fb.try_begin_repaint(&[rect]);
                }
            } else {
                check(&previous);
            }
        }
        assert!(draw);
        fb.prepare_scanout(&[rect]);
        let color = 0x234500 + i;
        fb.fill_rect(rect.x, rect.y, rect.width, rect.height, color);
        let before = expected.clone();
        for y in rect.y..rect.y + rect.height {
            let start = y as usize * 800 + rect.x as usize;
            expected[start..start + rect.width as usize].fill(color);
        }
        let overlap = fb.drawing_ahead();
        gpu_mock::FAKE.with_borrow_mut(|f| f.queue_delay = Some(if i % 5 == 0 { 0 } else { 7 }));
        fb.present_composited(&[rect]).unwrap();
        if overlap {
            fb.poll_scanout().unwrap();
        }
        if fb.scanout_delay_us().is_some() {
            check(&before);
            pending = Some(before);
        } else {
            check(&expected);
        }
    }
    fb.retire_scanout().unwrap();
    check(&expected);
    drop(fb);
    assert_eq!(gpu_mock::live(), 0);
}
