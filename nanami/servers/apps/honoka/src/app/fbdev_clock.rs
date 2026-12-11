//! A single Honoka alarm covers the panel clock and the next visible legacy
//! framebuffer poll. Native damage queues keep their existing event path.
use nanami_client::timer::{timer_service_monotonic_ticks, timer_service_set_alarm_ticks};
use nanami_runtime::{RequestError, Word};

use crate::constants::SLOT_NOTIFICATION;

const FBDEV_HZ: u128 = 60;

pub struct Clock {
    port: Word,
    hz: Word,
    wall_due: Word,
    frame_due: Option<Word>,
    armed: Option<Word>,
}

impl Clock {
    pub fn start(port: Word) -> Result<Self, RequestError> {
        let (now, hz) = timer_service_monotonic_ticks(port)?;
        if hz == 0 {
            return Err(RequestError::Protocol);
        }
        let mut clock = Self {
            port,
            hz,
            wall_due: now.saturating_add(hz),
            frame_due: None,
            armed: None,
        };
        clock.arm()?;
        Ok(clock)
    }

    pub fn update_visibility(&mut self, visible: bool) -> Result<(), RequestError> {
        match (visible, self.frame_due) {
            (true, None) => {
                let (now, _) = timer_service_monotonic_ticks(self.port)?;
                self.frame_due = Some(next_frame(now, self.hz));
            }
            (false, Some(_)) => self.frame_due = None,
            _ => {}
        }
        self.arm()
    }

    /// An already delivered badge may outlive detach or an alarm replacement.
    /// Check both deadlines before touching any window or polling the RTC.
    pub fn timer_event(&mut self, visible: bool) -> Result<(bool, bool), RequestError> {
        let (now, _) = timer_service_monotonic_ticks(self.port)?;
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
        self.arm()?;
        Ok((panel, frame))
    }

    fn arm(&mut self) -> Result<(), RequestError> {
        let deadline = Some(
            self.frame_due
                .map_or(self.wall_due, |frame| frame.min(self.wall_due)),
        );
        if deadline != self.armed {
            timer_service_set_alarm_ticks(self.port, SLOT_NOTIFICATION, deadline)?;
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
