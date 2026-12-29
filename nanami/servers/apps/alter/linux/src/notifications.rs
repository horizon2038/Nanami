//! A queued sender takes precedence over a bound notification in RECEIVE.
//! Check for a badge between batches so a continuous stream of syscall
//! faults cannot indefinitely postpone timers or input.
use nanami_runtime::{ipc, Word};

pub const BATCH: u8 = 32;

#[derive(Default)]
pub struct Notifications {
    received: u8,
}

impl Notifications {
    pub fn before_receive(&mut self, port: Word) {
        if self.received == BATCH {
            self.received = 0;
            // Keep the pending reply intact. The service receive helpers
            // finish it first and deliver the badge via the normal event
            // path. If the optional poll fails, keep the bound receive.
            if let Ok(identifier) = ipc::notification_poll(port) {
                ipc::preserve_interrupted_notification(identifier);
            }
        }
        self.received += 1;
    }

    pub fn delivered(&mut self) {
        self.received = 0;
    }
}
