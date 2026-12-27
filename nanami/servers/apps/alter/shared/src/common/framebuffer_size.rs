pub use nanami_client::uapi::alter::FramebufferSize;

pub const ALTER_LAUNCH_FLAG_FB_SIZE: usize = 1 << 3;
/// Native renderers supply their own WSI. Do not create another desktop window.
pub const ALTER_LAUNCH_FLAG_RENDER_ONLY: usize = 1 << 5;
