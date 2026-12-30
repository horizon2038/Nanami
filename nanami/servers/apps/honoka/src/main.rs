#![no_std]
#![no_main]
#![feature(alloc_error_handler)]

extern crate alloc;

#[path = "app/background.rs"]
pub mod background;
#[path = "app/compositor.rs"]
pub mod compositor;
#[path = "app/constants.rs"]
pub mod constants;
#[path = "app/event_loop.rs"]
mod event_loop;
#[cfg(honoka_vulkan)]
#[path = "app/vulkan.rs"]
mod vulkan;
#[path = "app/fbdev_clock.rs"]
mod fbdev_clock;
#[path = "app/font.rs"]
pub mod font;
#[path = "app/framebuffer.rs"]
pub mod framebuffer;
#[path = "app/info_panel.rs"]
pub mod info_panel;
#[path = "app/input.rs"]
pub mod input;
#[path = "app/logging.rs"]
pub mod logging;
#[path = "app/motion_damage.rs"]
mod motion_damage;
#[path = "app/profile.rs"]
mod profile;
#[path = "app/server.rs"]
pub mod server;
#[path = "app/services.rs"]
pub mod services;

use crate::compositor::Compositor;
use crate::constants::{
    MAX_COALESCED_MOUSE_MOVES, MAX_INPUT_EVENTS_PER_FRAME, RENDER_NOTIFICATION_IDENTIFIER,
    SLOT_NOTIFICATION, SLOT_RENDER_NOTIFICATION,
};
use crate::font::TextRenderer;
use crate::input::{decode_input_event, InputEvent};
use crate::logging::log_error;
use crate::services::{connect_services, load_honoka_theme, prepare_framebuffer, subscribe_input};

const THEME_DATA_MAX: usize = 0x800;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::println!("[honoka] panic: {}", info);
    let _ = nanami_runtime::request_exit();
    loop {}
}

#[alloc_error_handler]
fn alloc_error(layout: core::alloc::Layout) -> ! {
    let (used, remaining, total) = nanami_runtime::heap::heap_stats();
    nanami_runtime::println!(
        "[honoka] allocation failed size={:#x} align={:#x} heap-used={:#x} heap-rem={:#x} heap-total={:#x}",
        layout.size(),
        layout.align(),
        used,
        remaining,
        total
    );
    let _ = nanami_runtime::request_exit();
    loop {
        core::hint::spin_loop();
    }
}

fn nanami_main() -> nanami_runtime::NanamiResult {
    nanami_runtime::print!("[honoka] start\n");
    nanami_runtime::ipc::init_ipc_tls()
        .map_err(|e| log_error("[honoka] ipc tls init failed: ", e))?;
    nanami_runtime::print!("[honoka] ipc ready\n");
    let (heap_base, heap_size) = nanami_runtime::heap::init_heap(9 * 1024 * 1024)
        .map_err(|e| log_error("[honoka] heap init failed: ", e))?;
    nanami_runtime::println!(
        "[honoka] heap ready vaddr={:#x} bytes={:#x}",
        heap_base,
        heap_size
    );
    let text = TextRenderer::new();

    let own_pid =
        nanami_client::registry::register_service_with_pid(nanami_client::registry::HONOKA_SERVICE)
            .map_err(|e| log_error("[honoka] service register failed: ", e))?;
    nanami_runtime::print!("[honoka] service registered: honoka-service\n");

    let notification = nanami_runtime::ipc::process_slot_descriptor(SLOT_NOTIFICATION);
    nanami_runtime::ipc::bind_current_thread_notification(notification)
        .map_err(|e| log_error("[honoka] bind notification failed: ", e))?;
    nanami_runtime::print!("[honoka] notification bound\n");
    nanami_runtime::request_notification_port_copy(
        own_pid,
        SLOT_NOTIFICATION,
        SLOT_RENDER_NOTIFICATION,
        RENDER_NOTIFICATION_IDENTIFIER,
    )
    .map_err(|e| log_error("[honoka] render notification copy failed: ", e))?;

    #[cfg(honoka_vulkan)]
    nanami_runtime::request_notification_port_copy(
        own_pid,
        SLOT_NOTIFICATION,
        nanami_client::gfx::honoka::composition::COMPLETE_SLOT,
        nanami_client::gfx::honoka::composition::EVENT,
    )?;
    nanami_runtime::print!("[honoka] connect services start\n");
    let ports = connect_services()?;
    nanami_runtime::print!("[honoka] services connected\n");
    let framebuffer = prepare_framebuffer(ports.display)?;
    log_framebuffer_ready(&framebuffer);
    let (input_queue_vaddr, input_queue_bytes) = subscribe_input(ports.input)?;
    nanami_runtime::print!("[honoka] input subscribed\n");
    nanami_runtime::println!(
        "[honoka] input queue vaddr={:#x} bytes={:#x}",
        input_queue_vaddr,
        input_queue_bytes
    );

    let mut theme_data = [0u8; THEME_DATA_MAX];
    let theme_len = load_honoka_theme(&ports, &mut theme_data)?;
    nanami_runtime::println!("[honoka] theme loaded bytes={:#x}", theme_len);
    let can_queue = framebuffer.supports_queued_scanout();
    let mut compositor = Compositor::new(
        framebuffer,
        text,
        ports.exec,
        ports.exec_shm,
        ports.exec_shm_size,
        ports.timer,
        &theme_data[..theme_len],
        services::load_desktop_info(),
    )
    .ok_or_else(|| {
        nanami_runtime::print!("[honoka] invalid theme file\n");
        nanami_runtime::NanamiError::INVALID_ARGUMENT
    })?;
    refresh_clock(ports.rtc, &mut compositor);
    let poll_fbdev = option_env!("NANAMI_HONOKA_FBDEV_TIMER") == Some("1");
    let clock = if can_queue || poll_fbdev {
        fbdev_clock::Clock::start(ports.timer).ok()
    } else {
        None
    };
    if clock.is_some() {
        if poll_fbdev {
            compositor.set_fbdev_poll_available();
        }
        compositor.enable_queued_scanout();
    } else {
        start_clock_timer(ports.timer);
    }
    nanami_runtime::print!("[honoka] initial render start\n");
    while compositor.render_if_needed() {}
    nanami_runtime::print!("[honoka] initial render done\n");

    nanami_runtime::print!("[honoka] online\n");
    nanami_runtime::diagnostics::clock_info("honoka");
    let mut input_queue = nanami_client::input::InputEventQueue::new(input_queue_vaddr);
    event_loop::run(ports.rtc, &mut compositor, &mut input_queue, clock)
}

fn handle_notification(
    identifier: nanami_runtime::Word,
    rtc_port: nanami_runtime::Word,
    input_queue: &mut nanami_client::input::InputEventQueue,
    compositor: &mut Compositor,
    clock: Option<&mut fbdev_clock::Clock>,
) -> bool {
    let mut alarm_failed = false;
    let (panel, frame, scanout) = if is_timer_notification(identifier) {
        match clock {
            Some(clock) => match clock.timer_event(compositor.has_visible_polled_fbdev()) {
                Ok(due) => due,
                Err(_) => {
                    alarm_failed = true;
                    (false, false, false)
                }
            },
            None => (true, false, false),
        }
    } else {
        (false, false, false)
    };
    if panel {
        compositor.reap_dead_windows();
        compositor.drain_presented_logical_framebuffers();
        refresh_clock(rtc_port, compositor);
    }
    if frame {
        compositor.poll_legacy_framebuffers();
    }
    if is_present_notification(identifier) {
        if frame {
            compositor.invalidate_presented_framebuffers(identifier, true);
        } else {
            compositor.invalidate_presented_logical_framebuffer(identifier);
        }
    }
    pump_input(input_queue, compositor);
    if alarm_failed {
        // Process input before falling back to the blocking latch wait.
        compositor.retire_scanout();
    } else if scanout {
        compositor.poll_scanout();
    }
    panel
}

fn start_clock_timer(timer_port: nanami_runtime::Word) {
    if let Err(e) = nanami_client::timer::timer_service_interval_on_notification_milliseconds(
        timer_port,
        1000,
        SLOT_NOTIFICATION,
    ) {
        nanami_runtime::println!("[honoka] clock timer start failed: {:?}", e);
    }
}

fn refresh_clock(rtc_port: nanami_runtime::Word, compositor: &mut Compositor) {
    match nanami_client::rtc::rtc_service_read(rtc_port) {
        Ok(dt) => compositor.set_clock(dt.hour, dt.minute, dt.second),
        Err(e) => nanami_runtime::println!("[honoka] rtc read failed: {:?}", e),
    }
}

fn is_timer_notification(identifier: nanami_runtime::Word) -> bool {
    (identifier & nanami_client::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT) != 0
}

fn is_present_notification(identifier: nanami_runtime::Word) -> bool {
    (identifier & nanami_client::gfx::honoka::HONOKA_NOTIFICATION_PRESENT) != 0
}

fn render_until_idle(compositor: &mut Compositor) {
    let before = nanami_runtime::diagnostics::stamp();
    while compositor.render_if_needed() {}
    nanami_runtime::diagnostics::rpc(
        nanami_runtime::diagnostics::RpcStage::HonokaRender,
        before,
        nanami_runtime::diagnostics::stamp(),
        0,
        false,
    );
}

fn log_framebuffer_ready(framebuffer: &crate::framebuffer::Framebuffer) {
    let screen = framebuffer.screen();
    nanami_runtime::println!(
        "[honoka] framebuffer ready vaddr={:#x} bytes={:#x} size={}x{} stride={} bpp={}",
        framebuffer.vaddr(),
        framebuffer.bytes(),
        screen.width,
        screen.height,
        screen.stride_bytes,
        screen.bits_per_pixel
    );
}

fn pump_input(
    input_queue: &mut nanami_client::input::InputEventQueue,
    compositor: &mut Compositor,
) -> usize {
    let mut processed = 0usize;
    let mut pending_dx = 0i32;
    let mut pending_dy = 0i32;
    let mut pending_moves = 0usize;
    let mut trace_keys = 0;
    let mut trace_tag = 0;
    let mut trace_before = None;
    while processed < MAX_INPUT_EVENTS_PER_FRAME {
        let Some(packed) = input_queue.pop() else {
            break;
        };
        let event = decode_input_event(packed);
        if nanami_runtime::diagnostics::ENABLED
            && packed & 255 == nanami_client::input::INPUT_EVENT_KIND_KEY
        {
            if trace_keys == 0 {
                trace_before = nanami_runtime::diagnostics::stamp();
            }
            trace_keys += 1;
            trace_tag = packed >> 56;
        }

        match event {
            InputEvent::MouseMove { dx, dy } => {
                pending_dx = pending_dx.saturating_add(dx);
                pending_dy = pending_dy.saturating_add(dy);
                pending_moves += 1;
                if pending_moves >= MAX_COALESCED_MOUSE_MOVES {
                    flush_mouse_move(compositor, &mut pending_dx, &mut pending_dy);
                    pending_moves = 0;
                }
            }
            _ => {
                flush_mouse_move(compositor, &mut pending_dx, &mut pending_dy);
                pending_moves = 0;
                compositor.process_input(event);
            }
        }
        processed += 1;
    }
    flush_mouse_move(compositor, &mut pending_dx, &mut pending_dy);
    let backlogged = crate::input::retain_queued_input_wake(input_queue, processed);
    compositor.note_input_batch(processed, backlogged);
    nanami_runtime::diagnostics::keys(
        nanami_runtime::diagnostics::InputStage::Honoka,
        trace_keys,
        trace_tag,
        trace_before,
        0,
        0,
    );
    processed
}

fn flush_mouse_move(compositor: &mut Compositor, dx: &mut i32, dy: &mut i32) {
    if *dx != 0 || *dy != 0 {
        compositor.process_input(InputEvent::MouseMove { dx: *dx, dy: *dy });
        *dx = 0;
        *dy = 0;
    }
}

nanami_runtime::nanami_entry!(nanami_main);
