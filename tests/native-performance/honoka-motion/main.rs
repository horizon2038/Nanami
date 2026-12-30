//! Pixel and damage regressions using the real compositor, with IPC/font stubs.
#![allow(dead_code)]
extern crate alloc;
extern crate self as a9n_abi;
extern crate self as nanami_client;
extern crate self as nanami_runtime;
#[cfg(target_arch = "x86_64")]
#[path = "../../../nanami/servers/libs/nanami-runtime/src/streaming.rs"]
pub mod streaming;
use std::cell::RefCell;
pub use std::println;
#[path = "../../../nanami/servers/libs/nanami-runtime/src/diagnostics.rs"]
pub mod diagnostics;
pub type Word = usize;
pub type CapabilityDescriptor = Word;
pub const PROCESS_SLOT_NOTIFICATION: Word = 21;
pub const OS_RESPONSE_OK: Word = 0;
pub const OS_RESPONSE_PERMISSION_DENIED: Word = 2;
#[path = "../../../nanami/servers/libs/nanami-client/src/gpu.rs"]
pub mod gpu;
#[path = "../gpu/mock.rs"]
mod gpu_mock;
pub use nanami_uapi::RequestError;
pub struct NanamiError;
impl NanamiError {
    pub const INVALID_ARGUMENT: Self = Self;
}
#[path = "../../../nanami/servers/apps/honoka/src/app/background.rs"]
mod background;
#[path = "../../../nanami/servers/apps/honoka/src/app/compositor.rs"]
mod compositor;
#[path = "../../../nanami/servers/apps/honoka/src/app/constants.rs"]
mod constants;
#[path = "../../../nanami/servers/apps/honoka/src/app/framebuffer.rs"]
mod framebuffer;
#[path = "../../../nanami/servers/apps/honoka/src/app/info_panel.rs"]
mod info_panel;
#[path = "../../../nanami/servers/apps/honoka/src/app/input.rs"]
mod input_events;
#[path = "../../../nanami/servers/apps/honoka/src/app/motion_damage.rs"]
mod motion_damage;
#[path = "../../../nanami/servers/apps/honoka/src/app/profile.rs"]
mod profile;
pub mod timer {
    pub const PROFILE_PORT: usize = 77;
    #[derive(Default)]
    pub struct MonotonicReader;
    impl MonotonicReader {
        pub fn sample(&mut self, port: usize) -> Result<(usize, usize), super::RequestError> {
            if port == PROFILE_PORT {
                return Ok((1, 1_000_000));
            }
            timer_service_monotonic_ticks(port)
        }
        pub fn uses_local_counter(&self) -> bool {
            false
        }
    }
    pub fn timer_service_monotonic_ticks(_: usize) -> Result<(usize, usize), super::RequestError> {
        panic!("compositor pixel tests must not query a clock");
    }
}
mod input_api {
    pub mod constants {
        include!("../../../nanami/servers/uapi/src/input.rs");
    }
    pub mod service {
        include!("../../../nanami/servers/libs/nanami-client/src/input/service.rs");
    }
    pub use constants::*;
    pub use service::*;
}
#[path = "../../../nanami/servers/libs/nanami-client/src/gfx/honoka.rs"]
pub mod honoka_api;
pub mod input {
    pub use super::input_api::*;
    pub use super::input_events::InputEvent;
}
thread_local! { static PRESENTED: RefCell<Vec<framebuffer::Rect>> = const { RefCell::new(Vec::new()) }; }
mod api;
pub use api::*;
mod tests;
