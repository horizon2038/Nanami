//! Opt-in driver wall times, not GPU execution time or CPU utilization.
use nanami_client::{gfx::*, timer::MonotonicReader};
use nanami_runtime::{RequestError, Word};

#[derive(Default)]
struct Stage {
    samples: Word,
    total: Word,
    max: Word,
}

#[derive(Default)]
struct Cadence {
    previous: Option<u32>,
    intervals: Word,
    adjacent: Word,
    total: Word,
    longest: Word,
}

impl Cadence {
    fn observe(&mut self, frame: u32, sequence: &mut u32) {
        let Some(last) = self.previous.replace(frame) else { return; };
        // Read the same 32-bit pipe counter used by the vblank query.
        // A repeated sample or backwards discontinuity cannot establish
        // a positive interval. An ordinary wrap still advances it.
        let delta = frame.wrapping_sub(last);
        if delta > i32::MAX as u32 {
            *sequence = sequence.wrapping_add(1).max(1);
            return;
        }
        if delta == 0 {
            return;
        }
        self.intervals = self.intervals.saturating_add(1);
        if delta == 1 {
            self.adjacent = self.adjacent.saturating_add(1);
        }
        self.total = self.total.saturating_add(delta as Word);
        self.longest = self.longest.max(delta as Word);
    }

    fn sample(&self, frame: u32, sequence: u32) -> (Word, Word) {
        let latches = self.intervals.wrapping_add(Word::from(self.previous.is_some()));
        (
            ((sequence as Word) << 32) | frame as Word,
            (self.adjacent << 32) | (latches as u32 as Word),
        )
    }
}

#[derive(Default)]
pub struct Profile {
    cadence: Cadence,
    // Created only on demand, separate from a frozen timing run.
    live: Option<Cadence>,
    sequence: u32,
    enabled: bool,
    failed: bool,
    clock: MonotonicReader,
    last: Word,
    stages: [Stage; 3],
}

impl Profile {
    pub fn observe_latch(&mut self, frame: u32) {
        if self.enabled && !self.failed {
            self.cadence.observe(frame, &mut self.sequence);
        } else if let Some(live) = &mut self.live {
            live.observe(frame, &mut self.sequence);
        }
    }

    pub fn break_sequence(&mut self) {
        if self.enabled {
            self.cadence.previous = None;
        } else {
            self.live = None;
        }
        self.sequence = self.sequence.wrapping_add(1).max(1);
    }

    // Sample the live pipe even when no new front has latched. Using
    // only the first and last flip would hide a stall at either end.
    pub fn sample(&self, frame: u32) -> Result<(Word, Word), RequestError> {
        if !self.enabled || self.failed {
            return Err(RequestError::Unsupported);
        }
        Ok(self.cadence.sample(frame, self.sequence))
    }

    // The flip path already reads the frame register to acknowledge
    // scanout. Count those observations without enabling timer reads.
    pub fn scanout_sample(&mut self, frame: u32) -> Result<(Word, Word), RequestError> {
        if self.enabled {
            return self.sample(frame);
        }
        if self.live.is_none() {
            self.sequence = self.sequence.wrapping_add(1).max(1);
        }
        let live = self.live.get_or_insert_with(Cadence::default);
        Ok(live.sample(frame, self.sequence))
    }

    pub fn request(&mut self, timer: Word, operation: Word) -> Result<(Word, Word), RequestError> {
        match operation {
            DISPLAY_PROFILE_START => {
                *self = Self { sequence: self.sequence, ..Self::default() };
                self.break_sequence();
                self.enabled = true;
                if self.now(timer).is_none() {
                    self.enabled = false;
                    return Err(RequestError::Protocol);
                }
                return Ok((self.clock.uses_local_counter() as Word, 0));
            }
            DISPLAY_PROFILE_STOP => {
                self.enabled = false;
            }
            DISPLAY_PROFILE_TRANSFER | DISPLAY_PROFILE_LATCH | DISPLAY_PROFILE_SLEEP
            | DISPLAY_PROFILE_FLIP_INTERVALS | DISPLAY_PROFILE_FLIP_SPAN => {}
            _ => return Err(RequestError::InvalidArgument),
        }
        if self.failed {
            return Err(RequestError::Protocol);
        }
        match operation {
            DISPLAY_PROFILE_STOP => return Ok((self.stages[0].samples, self.stages[1].samples)),
            DISPLAY_PROFILE_FLIP_INTERVALS => {
                return Ok((self.cadence.intervals, self.cadence.adjacent));
            }
            DISPLAY_PROFILE_FLIP_SPAN => {
                return Ok((self.cadence.total, self.cadence.longest));
            }
            _ => {}
        }
        let stage = &self.stages[operation - DISPLAY_PROFILE_TRANSFER];
        Ok((
            stage.total.checked_div(stage.samples).unwrap_or(0),
            stage.max,
        ))
    }

    pub fn now(&mut self, timer: Word) -> Option<Word> {
        if !self.enabled || self.failed {
            return None;
        }
        if let Ok((ticks, hz)) = self.clock.sample(timer) {
            if hz != 0 {
                let ns =
                    (ticks as u128 * 1_000_000_000 / hz as u128).min(Word::MAX as u128) as Word;
                if ns >= self.last {
                    self.last = ns;
                    return Some(ns);
                }
            }
        }
        self.failed = true;
        None
    }

    pub fn record(&mut self, timer: Word, operation: Word, before: Option<Word>) {
        let Some(before) = before else {
            return;
        };
        let Some(after) = self.now(timer) else {
            return;
        };
        let stage = &mut self.stages[operation - DISPLAY_PROFILE_TRANSFER];
        let duration = after - before;
        stage.samples = stage.samples.saturating_add(1);
        stage.total = stage.total.saturating_add(duration);
        stage.max = stage.max.max(duration);
    }
}
