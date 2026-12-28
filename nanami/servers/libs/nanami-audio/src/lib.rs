//! An audio server owns one output device. The server loop handles
//! discovery, client isolation and transport for any playback backend.
#![no_std]

mod device;
mod service;
pub use device::PlaybackDevice;
pub use service::serve;
