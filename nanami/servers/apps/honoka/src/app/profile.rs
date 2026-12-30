use core::cell::{Cell, RefCell};
use nanami_client::timer::MonotonicReader;
use nanami_runtime::Word;

/// Opt-in wall times, including preemption and timer IPC, not GPU/CPU timings.
#[derive(Default)]
pub struct Profile {
    port: Word,
    enabled: bool,
    runtime_controlled: bool,
    failed: Cell<bool>,
    clock: RefCell<MonotonicReader>,
    scans: Word,
    capture: u64,
    max_capture: u64,
    input_events: Word,
    input_backlogs: Word,
    requests: Word,
    frame_requests: Word,
    max_request_batch: Word,
    overlap_started: Word,
    overlap_ready: Word,
    start: Option<u64>,
    renders: u64,
    pub transaction_kind: Option<&'static str>,
    rects: usize,
    compose: u64,
    present: u64,
    max_compose: u64,
    max_present: u64,
    #[cfg(feature = "honoka-frame-events")]
    events: FrameEvents,
    #[cfg(feature = "honoka-frame-events")]
    report_sequence: u64,
}

/// Counts between received RTC notifications, not a frame rate or wall time.
/// Diagnostic logging can perturb scheduling; no extra clock RPC is issued.
#[cfg(feature = "honoka-frame-events")]
#[derive(Default, Debug, PartialEq, Eq)]
struct FrameEvents {
    notifications: u64,
    presents: u64,
    timers: u64,
    scans: u64,
    damage_rects: u64,
    renders: u64,
    composed_rects: u64,
    overflowed: bool,
}

#[cfg(feature = "honoka-frame-events")]
impl FrameEvents {
    fn add(field: &mut u64, amount: u64, overflowed: &mut bool) {
        match field.checked_add(amount) {
            Some(value) => *field = value,
            None => {
                *field = u64::MAX;
                *overflowed = true;
            }
        }
    }
}

impl Profile {
    #[cfg(feature = "honoka-frame-events")]
    pub fn notification(&mut self, present: bool, timer: bool) {
        let e = &mut self.events;
        FrameEvents::add(&mut e.notifications, 1, &mut e.overflowed);
        FrameEvents::add(&mut e.presents, present as u64, &mut e.overflowed);
        FrameEvents::add(&mut e.timers, timer as u64, &mut e.overflowed);
    }

    #[cfg(feature = "honoka-frame-events")]
    pub fn fbdev_scan(&mut self) {
        FrameEvents::add(&mut self.events.scans, 1, &mut self.events.overflowed);
    }

    #[cfg(feature = "honoka-frame-events")]
    pub fn damage_rectangle(&mut self) {
        FrameEvents::add(
            &mut self.events.damage_rects,
            1,
            &mut self.events.overflowed,
        );
    }

    #[cfg(feature = "honoka-frame-events")]
    pub fn report_frame_events(&mut self) {
        // Diagnostic budget, not a time interval or an event-frequency cap.
        if self.report_sequence >= 64 {
            return;
        }
        let mut e = core::mem::take(&mut self.events);
        FrameEvents::add(&mut self.report_sequence, 1, &mut e.overflowed);
        nanami_runtime::println!(
            "[honoka.events] seq={} limit=64 notifications={} present-batches={} rtc-batches={} fbdev-scans={} damage-rects={} renders={} compose-rects={} overflow={}",
            self.report_sequence, e.notifications, e.presents, e.timers, e.scans,
            e.damage_rects, e.renders, e.composed_rects, e.overflowed,
        );
    }

    pub fn new(port: Word) -> Self {
        Self {
            port,
            ..Self::default()
        }
    }

    pub fn request(
        &mut self,
        operation: Word,
    ) -> Result<(Word, Word), nanami_runtime::RequestError> {
        use nanami_client::gfx::honoka::*;
        use nanami_runtime::RequestError;
        match operation {
            HONOKA_PROFILE_START => {
                *self = Self::new(self.port);
                self.enabled = true;
                self.runtime_controlled = true;
                if self.now().is_none() {
                    self.enabled = false;
                    return Err(RequestError::Unsupported);
                }
                return Ok((self.clock.borrow().uses_local_counter() as Word, 0));
            }
            HONOKA_PROFILE_STOP => {
                self.enabled = false;
                self.runtime_controlled = true;
            }
            HONOKA_PROFILE_COMPOSE
            | HONOKA_PROFILE_PRESENT
            | HONOKA_PROFILE_CAPTURE
            | HONOKA_PROFILE_INPUT
            | HONOKA_PROFILE_RPC
            | HONOKA_PROFILE_OVERLAP => {}
            _ => return Err(RequestError::InvalidArgument),
        }
        if self.failed.get() {
            return Err(RequestError::Protocol);
        }
        match operation {
            HONOKA_PROFILE_STOP => Ok((self.renders as Word, self.scans)),
            HONOKA_PROFILE_COMPOSE => Ok((self.compose as Word, self.max_compose as Word)),
            HONOKA_PROFILE_PRESENT => Ok((self.present as Word, self.max_present as Word)),
            HONOKA_PROFILE_CAPTURE => Ok((self.capture as Word, self.max_capture as Word)),
            HONOKA_PROFILE_INPUT => Ok((self.input_events, self.input_backlogs)),
            HONOKA_PROFILE_RPC => Ok((self.requests, self.max_request_batch)),
            HONOKA_PROFILE_OVERLAP => Ok((self.overlap_started, self.overlap_ready)),
            _ => Err(RequestError::InvalidArgument),
        }
    }

    pub fn begin_overlap(&mut self) {
        if self.enabled {
            self.overlap_started = self.overlap_started.saturating_add(1);
        }
    }

    pub fn finish_overlap(&mut self) {
        if self.enabled {
            self.overlap_ready = self.overlap_ready.saturating_add(1);
        }
    }

    pub fn input_batch(&mut self, events: usize, backlogged: bool) {
        if self.enabled {
            self.input_events = self.input_events.saturating_add(events);
            self.input_backlogs = self.input_backlogs.saturating_add(backlogged as Word);
        }
    }

    pub fn request_handled(&mut self, pending_render: bool) {
        if self.enabled {
            self.requests = self.requests.saturating_add(1);
            if pending_render {
                self.frame_requests = self.frame_requests.saturating_add(1);
            }
        }
    }

    pub fn record_capture(&mut self, before: Option<u64>) {
        let Some(before) = before else {
            return;
        };
        let Some(after) = self.now() else {
            return;
        };
        if after < before {
            self.failed.set(true);
            return;
        }
        self.scans = self.scans.saturating_add(1);
        let duration = after.saturating_sub(before);
        self.capture = self.capture.saturating_add(duration);
        self.max_capture = self.max_capture.max(duration);
    }

    pub fn now(&self) -> Option<u64> {
        let enabled = self.enabled
            || (!self.runtime_controlled && option_env!("NANAMI_FB_PROFILE") == Some("1"));
        if cfg!(feature = "honoka-frame-events") || !enabled || self.port == 0 {
            return None;
        }
        let sample = if self.enabled {
            self.clock.borrow_mut().sample(self.port)
        } else {
            nanami_client::timer::timer_service_monotonic_ticks(self.port)
        };
        let (ticks, hz) = match sample {
            Ok((ticks, hz)) if hz != 0 => (ticks, hz),
            _ => {
                self.failed.set(true);
                return None;
            }
        };
        Some((ticks as u128 * 1_000_000_000 / hz as u128) as u64)
    }

    pub fn record(&mut self, before: Option<u64>, composited: Option<u64>, rects: usize) {
        #[cfg(feature = "honoka-frame-events")]
        {
            FrameEvents::add(&mut self.events.renders, 1, &mut self.events.overflowed);
            FrameEvents::add(
                &mut self.events.composed_rects,
                rects as u64,
                &mut self.events.overflowed,
            );
        }
        let Some((before, composited)) = before.zip(composited) else {
            return;
        };
        let Some(after) = self.now() else {
            return;
        };
        let compose = composited.saturating_sub(before);
        let present = after.saturating_sub(composited);
        let interval = after.saturating_sub(*self.start.get_or_insert(before));
        if before > composited || composited > after {
            self.failed.set(true);
            return;
        }
        self.renders = self.renders.saturating_add(1);
        self.max_request_batch = self.max_request_batch.max(self.frame_requests);
        self.frame_requests = 0;
        self.rects = self.rects.saturating_add(rects);
        self.compose = self.compose.saturating_add(compose);
        self.present = self.present.saturating_add(present);
        self.max_compose = self.max_compose.max(compose);
        self.max_present = self.max_present.max(present);
        if !self.enabled && interval >= 2_000_000_000 {
            if let Some(kind) = self.transaction_kind {
                nanami_runtime::println!("[honoka.perf] display transactions presented kind={}", kind);
            }
            nanami_runtime::println!(
                "[honoka.perf] interval-ms={} renders={} rects={} compose-us={} present-us={} max-compose-us={} max-present-us={}",
                interval / 1_000_000, self.renders, self.rects,
                self.compose / 1000, self.present / 1000,
                self.max_compose / 1000, self.max_present / 1000
            );
            *self = Self {
                port: self.port,
                start: Some(after),
                ..Self::default()
            };
        }
    }
}

#[cfg(all(test, feature = "honoka-frame-events"))]
mod tests {
    use super::*;

    #[test]
    fn merged_notifications_and_real_render_records_are_counted_without_a_clock() {
        let mut p = Profile::new(1);
        assert_eq!(p.now(), None);
        p.notification(true, true);
        p.notification(true, false);
        p.fbdev_scan();
        p.damage_rectangle();
        p.damage_rectangle();
        p.record(None, None, 3);
        assert_eq!(
            p.events,
            FrameEvents {
                notifications: 2,
                presents: 2,
                timers: 1,
                scans: 1,
                damage_rects: 2,
                renders: 1,
                composed_rects: 3,
                overflowed: false
            }
        );
        p.report_frame_events();
        assert_eq!(p.events, FrameEvents::default());
        assert_eq!(p.report_sequence, 1);
        p.notification(false, true);
        assert_eq!(p.events.notifications, 1);
        assert_eq!(p.events.presents, 0);
    }

    #[test]
    fn overflow_is_explicit_instead_of_silently_wrapping_event_evidence() {
        let mut p = Profile::new(0);
        p.events.scans = u64::MAX;
        p.fbdev_scan();
        assert_eq!(p.events.scans, u64::MAX);
        assert!(p.events.overflowed);
    }
}
