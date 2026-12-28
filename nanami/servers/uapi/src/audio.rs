//! Hardware-independent PCM playback protocol. Discovery returns a list of
//! supported interleaved formats in preference order. OPEN selects an exact
//! format. All counts and positions are in complete frames of that format.
use crate::Word;

pub const SERVICE: &str = "audio-service";
pub const VERSION: Word = 1;
/// Size of the client/server exchange window, independent of device buffers.
pub const WINDOW_BYTES: Word = 32 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum Sample {
    S16Le = 1,
    S24PackedLe = 2,
    S32Le = 3,
    FloatLe = 4,
    U8 = 5,
}

impl Sample {
    pub const fn bytes(self) -> usize {
        match self {
            Self::S16Le => 2,
            Self::S24PackedLe => 3,
            Self::S32Le | Self::FloatLe => 4,
            Self::U8 => 1,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Format {
    pub rate: u32,
    pub channels: u8,
    pub sample: Sample,
}

impl Format {
    pub const fn frame_bytes(self) -> Word {
        self.channels as Word * self.sample.bytes()
    }
    // Bits 0..31 rate, 32..39 channel count, 40..47 sample encoding.
    // The high 16 bits are reserved. All Nanami ABIs use 64-bit words.
    pub const fn encode(self) -> Word {
        self.rate as Word | ((self.channels as Word) << 32) | ((self.sample as Word) << 40)
    }
    pub fn decode(bits: Word) -> Option<Self> {
        let rate = bits as u32;
        let channels = (bits >> 32) as u8;
        if bits >> 48 != 0 || rate == 0 || channels == 0 {
            return None;
        }
        let sample = match bits >> 40 {
            1 => Sample::S16Le,
            2 => Sample::S24PackedLe,
            3 => Sample::S32Le,
            4 => Sample::FloatLe,
            5 => Sample::U8,
            _ => return None,
        };
        Some(Self {
            rate,
            channels,
            sample,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Profile {
    pub format: Format,
    /// Maximum number of frames queued but not yet played.
    pub capacity: Word,
}

// After OPEN, each stream command takes its handle as arg0. The server
// also checks the kernel-assigned sender identity on every request.
pub const INFO: Word = 0xe101; // -> version, number of playback profiles
pub const OPEN: Word = 0xe102; // arg0 encoded format -> handle, shared window address
pub const PREPARE: Word = 0xe103;
pub const WRITE: Word = 0xe104; // arg1 frames at offset zero -> accepted, played
pub const START: Word = 0xe105;
pub const POSITION: Word = 0xe106; // -> total frames played since PREPARE, state
pub const STOP: Word = 0xe107;
pub const CLOSE: Word = 0xe108;
pub const DRAIN: Word = 0xe109; // finish asynchronously, query POSITION for STOPPED
pub const PROFILE: Word = 0xe10a; // arg0 index -> encoded format, capacity

pub const READY: Word = 1;
pub const PLAYING: Word = 2;
pub const DRAINING: Word = 3;
pub const STOPPED: Word = 4;
pub const XRUN: Word = 5;

pub const BUSY: Word = 0xe181;
pub const UNDERRUN: Word = 0xe182;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_format_round_trips_across_devices_and_rejects_unassigned_fields() {
        for sample in [
            Sample::U8,
            Sample::S16Le,
            Sample::S24PackedLe,
            Sample::S32Le,
            Sample::FloatLe,
        ] {
            for (rate, channels) in [(8000, 1), (44100, 2), (192000, 8)] {
                let f = Format {
                    rate,
                    channels,
                    sample,
                };
                assert_eq!(Format::decode(f.encode()), Some(f));
                assert_eq!(Format::decode(f.encode() | 1 << 48), None);
                assert_eq!(Format::decode(Format { rate: 0, ..f }.encode()), None);
                assert_eq!(Format::decode(Format { channels: 0, ..f }.encode()), None);
            }
        }
        assert!(Format::decode(48000 | 2 << 32 | 99 << 40).is_none());
    }
}
