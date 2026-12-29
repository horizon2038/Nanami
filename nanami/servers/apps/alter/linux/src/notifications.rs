//! A queued sender takes precedence over a bound notification in RECEIVE.
//! Check for a badge between batches so a continuous stream of syscall
//! faults cannot indefinitely postpone timers or input.
use nanami_runtime::{ipc, Word};

pub const BATCH: u8 = 32;
// Allow short request/reply exchanges to complete before sampling a
// local clock. No IPC is needed to check the timestamp counter.
pub const CLOCK_CHECK: u8 = 3;

#[derive(Default)]
pub struct Notifications {
    received: u8,
}

impl Notifications {
    pub fn before_receive(&mut self, port: Word, elapsed_timer: impl FnOnce() -> Word) {
        let timer = if self.received >= CLOCK_CHECK { elapsed_timer() } else { 0 };
        if self.received == BATCH || timer != 0 {
            self.received = 0;
            // Keep the pending reply intact. The service receive helpers
            // finish it first and deliver the badge via the normal event
            // path. Poll even for an elapsed timer so frequent short
            // waits cannot starve input. A failed poll leaves the
            // hardware notification bound for the next receive.
            let identifier = ipc::notification_poll(port).unwrap_or(0);
            ipc::preserve_interrupted_notification(identifier | timer);
        }
        self.received += 1;
    }

    pub fn delivered(&mut self) {
        self.received = 0;
    }
}
