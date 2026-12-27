//! End-to-end composition probe. A screen capture outside the guest verifies
//! both the unchanged border and the update underneath four other windows.
use super::{SLOT_HONOKA_SERVICE, SLOT_TIMER_SERVICE};
use nanami_client::{gfx::honoka::*, gpu::Rect, registry, timer};
use nanami_runtime::{ipc, RequestError, Word};

const WIDTH: Word = 192;
const HEIGHT: Word = 112;
const COLORS: [u32; 5] = [0x9f4107, 0x06e18b, 0x9228f2, 0xd50831, 0x41c8ff];
const OPACITIES: [u8; 5] = [255, 64, 95, 48, 77];
const PATCH: Rect = Rect {
    x: 32,
    y: 24,
    width: 128,
    height: 64,
};

fn paint(pair: &mut ImageSwapchain, layer: usize, patch: bool) -> Result<(), RequestError> {
    let (back, _) = pair.buffers()?;
    if back.bytes() < WIDTH * HEIGHT * 4 {
        return Err(RequestError::Protocol);
    }
    let output =
        unsafe { core::slice::from_raw_parts_mut(back.address() as *mut u32, WIDTH * HEIGHT) };
    for (y, line) in output.chunks_exact_mut(WIDTH).enumerate() {
        for (x, pixel) in line.iter_mut().enumerate() {
            let color = if patch
                && x >= PATCH.x
                && x < PATCH.x + PATCH.width
                && y >= PATCH.y
                && y < PATCH.y + PATCH.height
            {
                0x19ebdf
            } else {
                COLORS[layer]
            };
            *pixel = color ^ ((x as u32) << 16) ^ ((y as u32) << 8);
        }
    }
    pair.present(if patch { &[PATCH] } else { &[] })
}

pub fn run(display: Word) -> Result<(), RequestError> {
    registry::connect_timer_service(SLOT_TIMER_SERVICE)?;
    registry::connect_honoka_service_with_pid(SLOT_HONOKA_SERVICE)?;
    let clock = ipc::process_slot_descriptor(SLOT_TIMER_SERVICE);
    let port = ipc::process_slot_descriptor(SLOT_HONOKA_SERVICE);
    let mut session = nanami_client::gpu::session::Session::open(display)?;
    let mut windows = [0; 5];
    let mut images: [Option<ImageSwapchain>; 5] = Default::default();
    let result = (|| {
        for (i, id) in windows.iter_mut().enumerate() {
            *id = honoka_create_window_with_title(port, 80, 80, WIDTH, HEIGHT, b"Layers")?;
            honoka_set_window_opacity(port, *id, OPACITIES[i])?;
            let mut pair = ImageSwapchain::open_in(&session, port, *id, WIDTH, HEIGHT)?;
            paint(&mut pair, i, false)?;
            images[i] = Some(pair);
        }
        // Let the observer capture the initial scene before producing
        // isolated damage that intersects no decoration.
        nanami_runtime::println!("[honoka.layers] initial");
        timer::timer_service_sleep_milliseconds(clock, 1500)?;
        paint(images[0].as_mut().ok_or(RequestError::Protocol)?, 0, true)?;
        nanami_runtime::println!("[honoka.layers] updated");
        timer::timer_service_sleep_milliseconds(clock, 1500)
    })();
    let mut cleanup = Ok(());
    for id in windows.into_iter().rev().filter(|&id| id != 0) {
        cleanup = cleanup.and(honoka_destroy_window(port, id));
    }
    for pair in images.iter_mut().flatten() {
        cleanup = cleanup.and(pair.close());
    }
    drop(images);
    result.and(cleanup).and(session.close())?;
    nanami_runtime::println!("[honoka.layers] closed");
    Ok(())
}
