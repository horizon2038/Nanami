//! One Honoka alarm covers the panel clock, visible legacy framebuffer polls
//! and direct scanout completion. An early wake is only
//! a hint. No timer can release a buffer on behalf of the display.
use nanami_client::timer::{timer_service_set_alarm_ticks, MonotonicReader};
use nanami_runtime::{RequestError, Word};

use crate::constants::SLOT_NOTIFICATION;

const FBDEV_HZ: u128 = 60;

pub struct Clock {
    port: Word,
    reader: MonotonicReader,
    hz: Word,
    wall_due: Word,
    frame_due: Option<Word>,
    scanout_due: Option<Word>,
    armed: Option<Word>,
}

impl Clock {
    pub fn start(port: Word) -> Result<Self, RequestError> {
        let mut reader = MonotonicReader::new();
        let (now, hz) = reader.sample(port)?;
        if hz == 0 {
            return Err(RequestError::Protocol);
        }
        let mut clock = Self {
            port,
            reader,
            hz,
            wall_due: now.saturating_add(hz),
            frame_due: None,
            scanout_due: None,
            armed: None,
        };
        clock.arm()?;
        Ok(clock)
    }

    fn now(&mut self) -> Result<Word, RequestError> {
        match self.reader.sample(self.port) {
            Ok((now, _)) => Ok(now),
            Err(error) => {
                self.armed = None;
                self.scanout_due = None;
                Err(error)
            }
        }
    }

    pub fn update(
        &mut self, visible: bool, scanout_us: Option<Word>,
    ) -> Result<(), RequestError> {
        if !visible {
            self.frame_due = None;
        }
        let start_poll = visible && self.frame_due.is_none();
        let delay = scanout_us.filter(|_| self.scanout_due.is_none());
        if start_poll || delay.is_some() {
            let now = self.now()?;
            if start_poll {
                self.frame_due = Some(next_frame(now, self.hz));
            }
            // Input and IPC can run many times per flip. Never move an
            // existing deadline forward when the loop observes it again.
            if let Some(us) = delay {
                let ticks = (us as u128 * self.hz as u128).div_ceil(1_000_000);
                self.scanout_due = Some(now.saturating_add(ticks.min(Word::MAX as u128) as Word));
            }
        }
        self.arm()
    }

    /// An already delivered badge may outlive detach or an alarm replacement.
    /// Return independent deadlines for the RTC, legacy fbdev and queued flip.
    pub fn timer_event(&mut self, visible: bool) -> Result<(bool, bool, bool), RequestError> {
        let now = self.now()?;
        if self.armed.is_some_and(|deadline| deadline <= now) {
            self.armed = None;
        }
        let panel = now >= self.wall_due;
        if panel {
            self.wall_due = now.saturating_add(self.hz);
        }
        let frame = visible && self.frame_due.is_some_and(|deadline| deadline <= now);
        if !visible {
            self.frame_due = None;
        } else if frame {
            self.frame_due = Some(next_frame(now, self.hz));
        }
        let scanout = self.scanout_due.is_some_and(|deadline| deadline <= now);
        if scanout {
            // Polling the plane can submit the next prepared frame or
            // request a short retry. The event loop calls update() before
            // blocking, so avoid installing a panel alarm only to replace
            // it with that new deadline a moment later.
            self.scanout_due = None;
        } else {
            self.arm()?;
        }
        Ok((panel, frame, scanout))
    }

    fn arm(&mut self) -> Result<(), RequestError> {
        let mut next = self.wall_due;
        if let Some(frame) = self.frame_due {
            next = next.min(frame);
        }
        if let Some(scanout) = self.scanout_due {
            next = next.min(scanout);
        }
        let deadline = Some(next);
        if deadline != self.armed {
            if let Err(error) = timer_service_set_alarm_ticks(self.port, SLOT_NOTIFICATION, deadline) {
                // The caller will wait synchronously. Forget the hint even
                // if a stale notification can still arrive.
                self.scanout_due = None;
                self.armed = None;
                return Err(error);
            }
            self.armed = deadline;
        }
        Ok(())
    }
}

fn next_frame(now: Word, hz: Word) -> Word {
    let hz = hz as u128;
    let ordinal = now as u128 * FBDEV_HZ / hz + 1;
    (ordinal * hz).div_ceil(FBDEV_HZ).min(Word::MAX as u128) as Word
}
