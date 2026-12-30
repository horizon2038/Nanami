use nanami_client::input::InputEventQueue;
use nanami_runtime::{ipc, ipc::ServiceEvent, Word};

use crate::compositor::Compositor;
use crate::fbdev_clock::Clock;
use crate::constants::{
    MAX_REQUESTS_PER_RENDER, RENDER_NOTIFICATION_IDENTIFIER, SLOT_NOTIFICATION,
    SLOT_RENDER_NOTIFICATION, SLOT_SERVICE_PORT,
};
use crate::{handle_notification, log_error, pump_input, server::handle_request};

pub fn run(
    rtc_port: Word,
    compositor: &mut Compositor,
    input_queue: &mut InputEventQueue,
    mut clock: Option<Clock>,
) -> nanami_runtime::NanamiResult {
    let service = ipc::process_slot_descriptor(SLOT_SERVICE_PORT);
    let notification = ipc::process_slot_descriptor(SLOT_NOTIFICATION);
    let render_notification = ipc::process_slot_descriptor(SLOT_RENDER_NOTIFICATION);
    let mut pending_reply = None;
    let mut render_queued = false;
    let mut requests = 0;

    loop {
        if pending_reply.is_none() {
            if pump_input(input_queue, compositor) != 0 || compositor.has_pending_render() {
                render_until_idle(compositor, clock.as_mut());
            }
        }
        if let Some(clock) = clock.as_mut() {
            let delay = compositor.scanout_delay_us();
            if clock.update(compositor.has_visible_polled_fbdev(), delay).is_err()
                && delay.is_some()
            {
                // Do not wait for a wake that may never come. Reply before
                // falling back to the driver's bounded synchronous wait.
                if let Some((status, first, second)) = pending_reply.take() {
                    ipc::service_reply(service, status, first, second)
                        .map_err(|e| log_error("[honoka] reply failed: ", e))?;
                }
                compositor.retire_scanout();
                continue;
            }
        }

        let event = if let Some((status, first, second)) = pending_reply.take() {
            ipc::service_reply_receive_event(service, status, first, second)
                .map_err(|e| log_error("[honoka] reply_receive failed: ", e))?
        } else {
            ipc::service_receive_event(service)
                .map_err(|e| log_error("[honoka] receive failed: ", e))?
        };

        match event {
            ServiceEvent::Request(request) => {
                let reply = handle_request(request, compositor);
                if request.code != nanami_client::gfx::honoka::HONOKA_REQUEST_PROFILE {
                    compositor.note_request();
                }
                pending_reply = Some(reply);
                let waiting = compositor.scanout_delay_us().is_some();
                if compositor.has_pending_render() || waiting {
                    requests += 1;
                    if requests == MAX_REQUESTS_PER_RENDER {
                        // A continuous caller stream must not starve input or painting.
                        // Finish this reply before entering the display's vblank wait.
                        ipc::service_reply(service, reply.0, reply.1, reply.2)
                            .map_err(|e| log_error("[honoka] reply failed: ", e))?;
                        pending_reply = None;
                        let identifier = ipc::notification_poll(notification)
                            .map_err(|e| log_error("[honoka] notification poll failed: ", e))?;
                        if identifier & RENDER_NOTIFICATION_IDENTIFIER != 0 {
                            render_queued = false;
                        }
                        render_notification_event(identifier, rtc_port, input_queue, compositor, clock.as_mut());
                        requests = 0;
                    } else if !render_queued && (!waiting || compositor.can_render_ahead()) {
                        // Coalesce dirty RPCs behind their replies. When no sender is
                        // queued, Reply-Receive consumes this wake without blocking.
                        ipc::notification_notify(render_notification)
                            .map_err(|e| log_error("[honoka] render notify failed: ", e))?;
                        render_queued = true;
                    }
                }
            }
            ServiceEvent::Notification { identifier, .. } => {
                if identifier & RENDER_NOTIFICATION_IDENTIFIER != 0 {
                    render_queued = false;
                }
                render_notification_event(identifier, rtc_port, input_queue, compositor, clock.as_mut());
                requests = 0;
            }
            ServiceEvent::Fault {
                identifier, reason, ..
            } => {
                nanami_runtime::println!("[honoka] fault id={} reason={:#x}", identifier, reason);
            }
        }
    }
}

fn render_until_idle(compositor: &mut Compositor, mut clock: Option<&mut Clock>) {
    let before = nanami_runtime::diagnostics::stamp();
    loop {
        // A poll or a completed Vulkan frame may just have posted a flip.
        // Count down its latch estimate while composing the next image.
        if compositor.can_render_ahead() {
            if let (Some(clock), Some(delay)) = (clock.as_deref_mut(), compositor.scanout_delay_us()) {
                if clock.update(compositor.has_visible_polled_fbdev(), Some(delay)).is_err() {
                    compositor.retire_scanout();
                }
            }
        }
        if !compositor.render_if_needed() {
            break;
        }
    }
    nanami_runtime::diagnostics::rpc(
        nanami_runtime::diagnostics::RpcStage::HonokaRender,
        before,
        nanami_runtime::diagnostics::stamp(),
        0,
        false,
    );
}

fn render_notification_event(
    identifier: Word,
    rtc_port: Word,
    input_queue: &mut InputEventQueue,
    compositor: &mut Compositor,
    mut clock: Option<&mut Clock>,
) {
    #[cfg(feature = "honoka-frame-events")]
    if identifier != 0 {
        compositor.note_graphics_notification(
            crate::is_present_notification(identifier),
            crate::is_timer_notification(identifier),
        );
    }
    let received = nanami_runtime::diagnostics::stamp();
    let panel_tick = handle_notification(identifier, rtc_port, input_queue, compositor, clock.as_deref_mut());
    render_until_idle(compositor, clock);
    #[cfg(feature = "honoka-frame-events")]
    if panel_tick {
        compositor.report_frame_events();
    }
    #[cfg(not(feature = "honoka-frame-events"))]
    let _ = panel_tick;
    nanami_runtime::diagnostics::wake(
        nanami_runtime::diagnostics::InputStage::Honoka,
        identifier,
        received,
    );
}
