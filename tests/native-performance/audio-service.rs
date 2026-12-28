//! Run the actual service loop with a non-PCI sink. No codec or Intel
//! backend is linked. Requests and replies use the native IPC wire types.
#![allow(dead_code)]
extern crate self as nanami_client;
extern crate self as nanami_runtime;
use audio::{Format, Profile, Sample};
pub use nanami_uapi as uapi;
pub use nanami_uapi::{audio, os::*, RequestError, Word};
pub use std::println;
use std::{cell::RefCell, collections::VecDeque};
#[path = "../../nanami/servers/libs/nanami-audio/src/device.rs"]
mod device;
pub use device::PlaybackDevice;
#[path = "../../nanami/servers/libs/nanami-audio/src/service.rs"]
mod service;

const RADIO: Format = Format {
    rate: 32000,
    channels: 1,
    sample: Sample::U8,
};
const STUDIO: Format = Format {
    rate: 44100,
    channels: 2,
    sample: Sample::S24PackedLe,
};
#[repr(align(4096))]
struct Window([u8; audio::WINDOW_BYTES]);
static SAMPLES: Window = Window([0x53; audio::WINDOW_BYTES]);
fn shared() -> usize {
    SAMPLES.0.as_ptr() as usize
}
const VIEW: usize = 0x8000;

#[derive(Default)]
struct Sink {
    configured: Option<Format>,
    frames: usize,
    running: bool,
}
impl PlaybackDevice for Sink {
    fn profiles(&self) -> &[Profile] {
        &[
            Profile {
                format: RADIO,
                capacity: 399,
            },
            Profile {
                format: STUDIO,
                capacity: 73,
            },
        ]
    }
    fn prepare(&mut self, format: Format) -> Result<(), RequestError> {
        self.configured = Some(format);
        self.frames = 0;
        Ok(())
    }
    fn start(&mut self) -> Result<(), RequestError> {
        self.running = true;
        Ok(())
    }
    fn stop(&mut self) -> Result<(), RequestError> {
        self.running = false;
        self.configured = None;
        Ok(())
    }
    fn drain(&mut self) -> Result<(), RequestError> {
        self.running = false;
        Ok(())
    }
    fn status(&self) -> (Word, Word) {
        (
            self.frames,
            if self.running {
                audio::PLAYING
            } else {
                audio::STOPPED
            },
        )
    }
    unsafe fn write(&mut self, source: Word, frames: Word) -> Result<Word, RequestError> {
        assert_eq!(source, shared());
        let selected = self.configured.unwrap();
        let bytes = frames * selected.frame_bytes();
        assert!(bytes <= audio::WINDOW_BYTES);
        assert_eq!(
            core::ptr::read_volatile((source as *const u8).add(bytes - 1)),
            0x53
        );
        let capacity = self
            .profiles()
            .iter()
            .find(|p| p.format == selected)
            .unwrap()
            .capacity;
        Ok(frames.min(capacity))
    }
    fn advance(&mut self, badge: Word) -> Result<(), RequestError> {
        if badge == timer::TIMER_NOTIFICATION_IDENTIFIER_BIT && self.running {
            self.frames += 17;
        }
        Ok(())
    }
    fn poll_interval_ms(&self) -> Option<Word> {
        self.running.then_some(7)
    }
}

#[derive(Default)]
struct Exchange {
    requests: VecDeque<ipc::ServiceEvent>,
    replies: Vec<(Word, Word, Word)>,
    timers: usize,
    windows: usize,
}
thread_local! {static WIRE:RefCell<Exchange>=RefCell::default();}
pub mod ipc {
    use super::*;
    pub use nanami_uapi::ipc::{ServiceEvent, ServiceRequest};
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn bind_current_thread_notification(_: Word) -> Result<(), RequestError> {
        Ok(())
    }
    pub fn service_receive_event(_: Word) -> Result<ServiceEvent, RequestError> {
        WIRE.with_borrow_mut(|wire| wire.requests.pop_front().ok_or(RequestError::Transport))
    }
    pub fn service_reply_receive_event(
        port: Word,
        status: Word,
        a: Word,
        b: Word,
    ) -> Result<ServiceEvent, RequestError> {
        WIRE.with_borrow_mut(|wire| wire.replies.push((status, a, b)));
        service_receive_event(port)
    }
}
pub mod timer {
    use super::*;
    pub const TIMER_NOTIFICATION_IDENTIFIER_BIT: Word = 1 << 20;
    pub fn timer_service_sleep_async_on_notification_milliseconds(
        _: Word,
        delay: Word,
        _: Word,
    ) -> Result<(), RequestError> {
        assert_eq!(delay, 7);
        WIRE.with_borrow_mut(|wire| wire.timers += 1);
        Ok(())
    }
}
pub mod registry {
    pub fn register_service(name: &str) -> Result<(), crate::RequestError> {
        assert_eq!(name, "audio-service");
        Ok(())
    }
}
pub fn request_shared_memory(_: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    assert_eq!(bytes, audio::WINDOW_BYTES);
    WIRE.with_borrow_mut(|w| w.windows += 1);
    Ok((shared(), VIEW))
}
pub fn request_mapping_release(address: Word, bytes: Word) -> Result<(), RequestError> {
    assert_eq!((address, bytes), (shared(), audio::WINDOW_BYTES));
    WIRE.with_borrow_mut(|w| w.windows -= 1);
    Ok(())
}
pub fn request_process_alive(pid: Word) -> Result<bool, RequestError> {
    Ok(pid != 99)
}
fn event(pid: Word, code: Word, arg0: Word, arg1: Word) -> ipc::ServiceEvent {
    ipc::ServiceEvent::Request(ipc::ServiceRequest {
        identifier: pid,
        code,
        arg0,
        arg1,
        arg2: 0,
        arg3: 0,
    })
}

fn exchange<const N: usize>(events: [ipc::ServiceEvent; N]) -> Exchange {
    WIRE.with_borrow_mut(|w| w.requests.extend(events));
    assert_eq!(
        service::serve(31, Sink::default()),
        Err(RequestError::Transport)
    );
    WIRE.take()
}

#[test]
fn caller_selects_a_non_default_pcm_format_and_receives_progress() {
    use audio::*;
    let w = exchange([
        event(12, INFO, 0, 0),
        event(12, PROFILE, 0, 0),
        event(12, PROFILE, 1, 0),
        event(12, PROFILE, 2, 0),
        event(12, OPEN, RADIO.encode() | 1 << 57, 0),
        event(12, OPEN, STUDIO.encode(), 0),
        event(12, PREPARE, 1, 0),
        event(12, WRITE, 1, WINDOW_BYTES / 6 + 1),
        event(12, WRITE, 1, 256),
        event(12, START, 1, 0),
        event(12, POSITION, 1, 0),
        ipc::ServiceEvent::Notification {
            identifier: timer::TIMER_NOTIFICATION_IDENTIFIER_BIT,
            value: 0,
        },
        event(12, POSITION, 1, 0),
        event(12, DRAIN, 1, 0),
        event(12, CLOSE, 1, 0),
    ]);
    let ok = (OS_RESPONSE_OK, 0, 0);
    let invalid = (OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    assert_eq!(
        w.replies,
        [
            (0, VERSION, 2),
            (0, RADIO.encode(), 399),
            (0, STUDIO.encode(), 73),
            invalid,
            invalid,
            (0, 1, VIEW),
            ok,
            invalid,
            (0, 73, 0),
            ok,
            (0, 0, PLAYING),
            (0, 17, PLAYING),
            ok,
            ok
        ]
    );
    assert_eq!(w.windows, 0);
    assert_eq!(w.timers, 2);
}

#[test]
fn abandoned_windows_are_reclaimed_and_duplicated_handles_are_not_authority() {
    use audio::*;
    let w = exchange([
        event(99, OPEN, RADIO.encode(), 0),
        event(12, OPEN, RADIO.encode(), 0),
        event(13, OPEN, STUDIO.encode(), 0),
        event(13, STOP, 2, 0),
        event(12, WRITE, 1, 8),
        event(12, PREPARE, 2, 0),
        event(12, WRITE, 2, WINDOW_BYTES),
        event(12, CLOSE, 2, 0),
        event(12, CLOSE, 2, 0),
    ]);
    let denied = (OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    assert_eq!(
        w.replies,
        [
            (0, 1, VIEW),
            (0, 2, VIEW),
            (BUSY, 0, 0),
            denied,
            denied,
            (0, 0, 0),
            (0, 399, 0),
            (0, 0, 0),
            denied
        ]
    );
    assert_eq!((w.windows, w.timers), (0, 0));
}
