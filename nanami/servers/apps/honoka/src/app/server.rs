use nanami_runtime::ipc::ServiceRequest;
use nanami_runtime::{RequestError, Word};

use crate::compositor::Compositor;

pub fn handle_request(request: ServiceRequest, compositor: &mut Compositor) -> (Word, Word, Word) {
    match request.code {
        #[cfg(honoka_vulkan)]
        nanami_client::gfx::honoka::HONOKA_REQUEST_ATTACH_COMPOSITOR => {
            match compositor.attach_compositor(
                request.identifier, request.arg0, request.arg1, request.arg2, request.arg3,
            ) {
                Ok((base, bytes)) => (nanami_runtime::OS_RESPONSE_OK, base, bytes),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_IMAGE_SESSION
        | nanami_client::gfx::honoka::HONOKA_REQUEST_ATTACH_IMAGE
        | nanami_client::gfx::honoka::HONOKA_REQUEST_ATTACH_IMAGE_STREAM
        | nanami_client::gfx::honoka::HONOKA_REQUEST_OPEN_SCANOUT_STREAM
        | nanami_client::gfx::honoka::HONOKA_REQUEST_MAP_SCANOUT_IMAGE
        | nanami_client::gfx::honoka::HONOKA_REQUEST_SCANOUT_SNAPSHOT
        | nanami_client::gfx::honoka::HONOKA_REQUEST_IMAGE_DAMAGE_PAGE
        | nanami_client::gfx::honoka::HONOKA_REQUEST_ABORT_IMAGES
        | nanami_client::gfx::honoka::HONOKA_REQUEST_COMMIT_IMAGE_LIST
        | nanami_client::gfx::honoka::HONOKA_REQUEST_COMMIT_IMAGE => {
            match compositor.image_request(request.identifier, request.code, [
                request.arg0, request.arg1, request.arg2, request.arg3,
            ]) {
                Ok((a, b)) => (nanami_runtime::OS_RESPONSE_OK, a, b),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_PROFILE => {
            match compositor.profile_request(request.arg0) {
                Ok((first, second)) => (nanami_runtime::OS_RESPONSE_OK, first, second),
                Err(error) => (map_request_error_to_status(error), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_RESIZE_LOGICAL_FRAMEBUFFER => match compositor
            .resize_surface(request.identifier, request.arg0, request.arg1, request.arg2)
        {
            Ok((base, bytes)) => (nanami_runtime::OS_RESPONSE_OK, base, bytes),
            Err(e) => (map_request_error_to_status(e), 0, 0),
        },
        nanami_client::gfx::honoka::HONOKA_REQUEST_RESIZE_VIEWPORT => {
            match compositor.resize_viewport(
                request.identifier,
                request.arg0,
                request.arg1,
                request.arg2,
            ) {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_CREATE_WINDOW => {
            match compositor.create_window(
                request.identifier,
                request.arg0 as i32,
                request.arg1 as i32,
                request.arg2 as i32,
                request.arg3 as i32,
            ) {
                Ok(window_id) => (nanami_runtime::OS_RESPONSE_OK, window_id, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_CREATE_WINDOW_WITH_TITLE => {
            let x = (request.arg0 & 0xffff_ffff) as u32 as i32;
            let y = ((request.arg0 >> 32) & 0xffff_ffff) as u32 as i32;
            let width = (request.arg1 & 0xffff_ffff) as u32 as i32;
            let height = ((request.arg1 >> 32) & 0xffff_ffff) as u32 as i32;
            match compositor.create_window_with_title(
                request.identifier,
                x,
                y,
                width,
                height,
                request.arg2,
                request.arg3,
            ) {
                Ok(window_id) => (nanami_runtime::OS_RESPONSE_OK, window_id, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_DESTROY_WINDOW => {
            match compositor.destroy_window(request.identifier, request.arg0) {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_ATTACH_LOGICAL_FRAMEBUFFER => {
            match compositor.attach_logical_framebuffer(request.identifier, request.arg0) {
                Ok((peer_vaddr, size_bytes)) => (nanami_runtime::OS_RESPONSE_OK, peer_vaddr, size_bytes),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_ATTACH_LOGICAL_FRAMEBUFFER_TO_PROCESS => {
            let polled = match request.arg2 {
                0 => false,
                1 => true,
                _ => return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
            };
            match compositor.attach_framebuffer_to_process_mode(
                request.identifier,
                request.arg0,
                request.arg1,
                polled,
            ) {
                Ok((peer_vaddr, size_bytes)) => (nanami_runtime::OS_RESPONSE_OK, peer_vaddr, size_bytes),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_FBDEV_POLL_AVAILABLE => (
            nanami_runtime::OS_RESPONSE_OK,
            Word::from(compositor.fbdev_poll_available()),
            0,
        ),
        nanami_client::gfx::honoka::HONOKA_REQUEST_DETACH_LOGICAL_FRAMEBUFFER => {
            match compositor.detach_logical_framebuffer(request.identifier, request.arg0) {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_SET_FRAMEBUFFER_MODE => {
            match compositor.set_framebuffer_mode(
                request.identifier, request.arg0, request.arg1, request.arg2,
            ) {
                Ok((width, height)) => (nanami_runtime::OS_RESPONSE_OK, width, height),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_GET_WINDOW_CONTENT_SIZE => {
            match compositor.window_content_size(request.identifier, request.arg0) {
                Ok((width, height)) => (
                    nanami_runtime::OS_RESPONSE_OK,
                    (width & 0xffff_ffff) | ((height & 0xffff_ffff) << 32),
                    0,
                ),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_MOVE_WINDOW => {
            match compositor.move_window(
                request.identifier,
                request.arg0,
                request.arg1 as i32,
                request.arg2 as i32,
            ) {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_SET_WINDOW_VISIBLE => {
            match compositor.set_window_visible(request.identifier, request.arg0, request.arg1 != 0)
            {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_SET_WINDOW_OPACITY => {
            match compositor.set_window_opacity(request.identifier, request.arg0, request.arg1) {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_ATTACH_WINDOW_CURSOR
        | nanami_client::gfx::honoka::HONOKA_REQUEST_SET_WINDOW_CURSOR => {
            match compositor.cursor_request(request.identifier, request.code, [
                request.arg0, request.arg1, request.arg2, request.arg3,
            ]) {
                Ok((a, b)) => (nanami_runtime::OS_RESPONSE_OK, a, b),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_ATTACH_INPUT_QUEUE => {
            match compositor.attach_input_queue(request.identifier, request.arg0) {
                Ok((peer_vaddr, size_bytes)) => (nanami_runtime::OS_RESPONSE_OK, peer_vaddr, size_bytes),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_ATTACH_INPUT_NOTIFICATION => {
            match compositor.attach_input_notification(request.identifier, request.arg0) {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_SET_WINDOW_TITLE => {
            match compositor.set_window_title(
                request.identifier,
                request.arg0,
                request.arg1,
                request.arg2,
                request.arg3,
            ) {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        nanami_client::gfx::honoka::HONOKA_REQUEST_INVALIDATE_LOGICAL_FRAMEBUFFER => {
            let x = (request.arg1 & 0xffff_ffff) as u32 as i32;
            let y = ((request.arg1 >> 32) & 0xffff_ffff) as u32 as i32;
            let width = (request.arg2 & 0xffff_ffff) as u32 as i32;
            let height = ((request.arg2 >> 32) & 0xffff_ffff) as u32 as i32;
            match compositor.invalidate_logical_framebuffer(
                request.identifier,
                request.arg0,
                x,
                y,
                width,
                height,
            ) {
                Ok(()) => (nanami_runtime::OS_RESPONSE_OK, 0, 0),
                Err(e) => (map_request_error_to_status(e), 0, 0),
            }
        }
        _ => (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
    }
}

fn map_request_error_to_status(err: RequestError) -> Word {
    match err {
        RequestError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        RequestError::Unsupported => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        RequestError::Transport | RequestError::Protocol => nanami_runtime::OS_RESPONSE_FATAL,
        RequestError::Status(code) => code,
    }
}
