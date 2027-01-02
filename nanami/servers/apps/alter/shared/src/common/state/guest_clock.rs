//! One immutable timebase for Linux tasks sharing an Alter runtime.
//! Native services, including the alarm provider, retain their own clock.
use nanami_client::timer::{HpetSource, MonotonicReader};
use nanami_runtime::{diagnostics::local_stamp, RequestError, Word};

const NS: Word = 1_000_000_000;

#[derive(Clone, Copy)]
struct Reference {
    before: u64,
    after: u64,
    nanos: Word,
}

impl Reference {
    fn width(self) -> u64 {
        self.after - self.before
    }

    fn midpoint(self) -> u64 {
        self.before + self.width() / 2
    }
}

#[derive(Clone, Copy)]
struct Calibration {
    cycles: u64,
    nanos: Word,
    hz: u64,
}

fn scale(delta: u64, hz: u64) -> Option<Word> {
    Word::try_from((delta as u128 * NS as u128).checked_div(hz as u128)?).ok()
}

impl Calibration {
    fn from_samples(first: Reference, last: Reference, hz: u64) -> Option<Self> {
        if !(100_000_000..=10_000_000_000).contains(&hz)
            || first.before >= first.after
            || last.before >= last.after
            || first.after >= last.before
            || first.width().max(last.width()) > hz / 20_000
        {
            return None;
        }
        let elapsed = last.nanos.checked_sub(first.nanos)?;
        let expected = scale(last.midpoint() - first.midpoint(), hz)?;
        // Each HPET read happened somewhere inside its TSC bracket.
        // Allow 500 ppm plus the measurement uncertainty and two HPET
        // ticks. Never derive a rate by extrapolating a short sample.
        let error = scale((first.width() + last.width()).div_ceil(2), hz)? + 200;
        if elapsed < 20_000_000 || elapsed.abs_diff(expected) > elapsed / 2000 + error {
            return None;
        }
        Some(Self {
            cycles: last.midpoint(),
            nanos: last.nanos,
            hz,
        })
    }

    fn now(self) -> Option<Word> {
        let delta = local_stamp()?.checked_sub(self.cycles)?;
        self.nanos.checked_add(scale(delta, self.hz)?)
    }
}

pub struct GuestClock {
    native: MonotonicReader,
    selected: bool,
    absolute_only: bool,
    tsc: Option<(Word, Calibration)>,
}

impl GuestClock {
    pub const fn new() -> Self {
        Self {
            native: MonotonicReader::new(),
            selected: false,
            absolute_only: false,
            tsc: None,
        }
    }

    pub fn continuous_tick_hz(&self, port: Word) -> Option<Word> {
        if let Some((provider, _)) = self.tsc {
            return (provider == port).then_some(NS);
        }
        self.native.continuous_tick_hz(port)
    }

    pub fn sample(&mut self, port: Word) -> Result<(Word, Word), RequestError> {
        if self.tsc.is_none() {
            return self.native.sample(port);
        }
        self.sample_shared(port)
    }

    /// Shared-memory constructors can only borrow the clock immutably. Use
    /// the selected runtime epoch even if the native timer has since drifted.
    pub fn sample_shared(&self, port: Word) -> Result<(Word, Word), RequestError> {
        let Some((provider, clock)) = self.tsc else {
            return nanami_client::timer::timer_service_monotonic_ticks(port);
        };
        if port != provider {
            return Err(RequestError::InvalidArgument);
        }
        // Once a vDSO can be executing, silently switching epochs would
        // let two threads observe different times for the same deadline.
        let now = clock.now().ok_or(RequestError::Protocol)?;
        Ok((now, NS))
    }

    pub fn sample_query(&mut self, port: Word) -> Result<(Word, Word), RequestError> {
        if self.tsc.is_some() {
            self.sample(port)
        } else {
            self.native.sample_query(port)
        }
    }

    pub fn vdso_clock(&mut self, port: Word) -> Option<(HpetSource, Option<[u64; 3]>)> {
        let source = self.native.continuous_hpet_source()?;
        if !self.selected {
            self.selected = true;
            self.tsc = self.calibrate(port).map(|clock| (port, clock));
            // A failed reference read may have invalidated its MMIO view.
            self.native.continuous_tick_hz(port)?;
        }
        Some((source, self.calibration(port)))
    }

    /// Both the vDSO and a private UtD receiver use the controller's
    /// immutable conversion. Never start calibration during admission.
    pub fn calibration(&self, port: Word) -> Option<[u64; 3]> {
        let (provider, c) = self.tsc?;
        (provider == port).then_some([c.cycles, c.nanos as u64, c.hz])
    }

    fn reference(&mut self, port: Word) -> Option<Reference> {
        let mut best: Option<Reference> = None;
        for _ in 0..16 {
            let before = local_stamp()?;
            let (nanos, hz) = self.native.sample_query(port).ok()?;
            let after = local_stamp()?;
            if after <= before || hz != NS || self.native.continuous_tick_hz(port).is_none() {
                return None;
            }
            let sample = Reference {
                before,
                after,
                nanos,
            };
            if best.is_none_or(|old| sample.width() < old.width()) {
                best = Some(sample);
            }
        }
        best
    }

    fn calibrate(&mut self, port: Word) -> Option<Calibration> {
        if !cfg!(target_arch = "x86_64")
            || option_env!("NANAMI_GUEST_TSC") == Some("0")
            || option_env!("NANAMI_ALTER_LOCAL_CLOCK").is_some_and(|v| v != "1")
        {
            return None;
        }
        let hz = nanami_runtime::request_nanami_info_tsc_hz().ok()??;
        let first = self.reference(port)?;
        // Bound this once-per-runtime check even if a counter stops.
        for _ in 0..1_000_000 {
            if local_stamp()?.checked_sub(first.after)? >= hz / 40 {
                return Calibration::from_samples(first, self.reference(port)?, hz);
            }
            for _ in 0..4 {
                core::hint::spin_loop();
            }
        }
        None
    }

    /// Describe the active reader without sampling or starting calibration.
    pub fn clocksource(&self) -> &'static str {
        if self.uses_tsc() {
            "tsc"
        } else if self.native.uses_local_counter() {
            "hpet"
        } else {
            "timer-server"
        }
    }

    pub fn uses_tsc(&self) -> bool {
        self.tsc.is_some()
    }

    pub fn set_alarm(
        &mut self,
        port: Word,
        slot: Word,
        deadline: Option<Word>,
    ) -> Result<(), RequestError> {
        if let Some(end) = deadline {
            if self.uses_tsc() && !self.absolute_only {
                let (now, _) = self.sample(port)?;
                // The provider already samples its clock to arm a one-shot.
                // Supply the remaining duration so only that sample is needed.
                match nanami_client::timer::timer_service_set_alarm_after_ticks(
                    port,
                    slot,
                    end.saturating_sub(now),
                ) {
                    Err(RequestError::Status(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT)) => {
                        self.absolute_only = true;
                    }
                    // An ambiguous transport failure must never replay a set.
                    other => return other,
                }
            }
        }
        let native = deadline
            .map(|end| self.native_deadline(port, end))
            .transpose()?;
        nanami_client::timer::timer_service_set_alarm_ticks(port, slot, native)
    }

    pub(super) fn native_deadline(
        &mut self,
        port: Word,
        deadline: Word,
    ) -> Result<Word, RequestError> {
        if self.tsc.is_none() {
            return Ok(deadline);
        }
        // The two oscillators can gradually diverge. Translate only the
        // remaining interval at each arm, never a cached boot-time offset.
        let (now, _) = self.sample(port)?;
        let (native, hz) = self.native.sample_query(port)?;
        if hz != NS {
            return Err(RequestError::Protocol);
        }
        Ok(native.saturating_add(deadline.saturating_sub(now)))
    }
}
