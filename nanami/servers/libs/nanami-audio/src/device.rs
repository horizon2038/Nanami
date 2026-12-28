use nanami_client::{
    audio::{Format, Profile},
    RequestError, Word,
};

/// One exclusive playback stream. Implementations publish their own
/// profiles. Clients select one of those formats at open time.
pub trait PlaybackDevice {
    fn profiles(&self) -> &[Profile];
    fn prepare(&mut self, format: Format) -> Result<(), RequestError>;
    fn start(&mut self) -> Result<(), RequestError>;
    fn stop(&mut self) -> Result<(), RequestError>;
    fn drain(&mut self) -> Result<(), RequestError>;
    /// Frames played since the last prepare, and the public stream state.
    fn status(&self) -> (Word, Word);
    /// Implementations must copy or consume frames before returning.
    /// # Safety
    /// The service guarantees the source is page-aligned and readable
    /// for the given number of interleaved frames. Samples are shared
    /// with the client and may change. Never retain this pointer.
    unsafe fn write(&mut self, source: Word, frames: Word) -> Result<Word, RequestError>;
    /// Update progress on each request or notification. IRQ-driven
    /// devices can use the badge and return None from poll_interval_ms.
    fn advance(&mut self, notification: Word) -> Result<(), RequestError>;
    fn poll_interval_ms(&self) -> Option<Word> {
        None
    }
}
