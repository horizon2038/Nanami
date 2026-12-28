//! Client for the hardware-independent PCM playback service.
use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};
pub use nanami_uapi::audio::*;

fn request(
    port: Word,
    code: Word,
    handle: Word,
    count: Word,
) -> Result<(Word, Word), RequestError> {
    let (status, first, second) = call_port(port, code, handle, count, 0, 0, 3)?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((first, second))
}

pub fn profile_count(port: Word) -> Result<Word, RequestError> {
    let (version, count) = request(port, INFO, 0, 0)?;
    if version != VERSION || count == 0 {
        return Err(RequestError::Unsupported);
    }
    Ok(count)
}

pub fn profile(port: Word, index: Word) -> Result<Profile, RequestError> {
    let (bits, capacity) = request(port, PROFILE, index, 0)?;
    let format = Format::decode(bits).ok_or(RequestError::Protocol)?;
    if capacity == 0 {
        return Err(RequestError::Protocol);
    }
    Ok(Profile { format, capacity })
}

/// The sample window is shared with the server only. The client releases
/// its mapping independently of the server's copy of the capability.
pub struct Playback {
    port: Word,
    handle: Word,
    window: Word,
    frame_bytes: Word,
}

impl Playback {
    pub fn open(port: Word, format: Format) -> Result<Self, RequestError> {
        if format.rate == 0 || format.channels == 0 {
            return Err(RequestError::InvalidArgument);
        }
        let (handle, window) = request(port, OPEN, format.encode(), 0)?;
        if handle == 0
            || window == 0
            || window & 4095 != 0
            || window.checked_add(WINDOW_BYTES).is_none()
        {
            return Err(RequestError::Protocol);
        }
        Ok(Self {
            port,
            handle,
            window,
            frame_bytes: format.frame_bytes(),
        })
    }

    pub fn prepare(&self) -> Result<(), RequestError> {
        request(self.port, PREPARE, self.handle, 0).map(|_| ())
    }
    pub fn start(&self) -> Result<(), RequestError> {
        request(self.port, START, self.handle, 0).map(|_| ())
    }
    pub fn drain(&self) -> Result<(), RequestError> {
        request(self.port, DRAIN, self.handle, 0).map(|_| ())
    }
    pub fn stop(&self) -> Result<(), RequestError> {
        request(self.port, STOP, self.handle, 0).map(|_| ())
    }
    pub fn position(&self) -> Result<(Word, Word), RequestError> {
        request(self.port, POSITION, self.handle, 0)
    }

    /// Return accepted frames and the hw_ptr sampled before the copy.
    pub fn write(&mut self, data: &[u8]) -> Result<(Word, Word), RequestError> {
        if data.len() > WINDOW_BYTES || data.len() % self.frame_bytes != 0 {
            return Err(RequestError::InvalidArgument);
        }
        unsafe {
            core::ptr::copy_nonoverlapping(data.as_ptr(), self.window as *mut u8, data.len());
        }
        let frames = data.len() / self.frame_bytes;
        let reply = request(self.port, WRITE, self.handle, frames)?;
        if reply.0 > frames {
            return Err(RequestError::Protocol);
        }
        Ok(reply)
    }

    pub fn close(self) -> Result<(), RequestError> {
        let result = request(self.port, CLOSE, self.handle, 0);
        let release = nanami_runtime::request_mapping_release(self.window, WINDOW_BYTES);
        result.and(release)
    }
}
