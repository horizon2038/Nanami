//! One exclusive command slot; a successful completion establishes readiness.
use super::RequestError;
use core::cell::Cell;

pub(super) struct State {
    completed: Cell<bool>,
}

impl State {
    pub(super) const fn new() -> Self {
        Self { completed: Cell::new(false) }
    }

    pub(super) fn invalidate(&self) {
        self.completed.set(false);
    }

    #[inline]
    pub(super) fn begin(
        &self,
        wait_ready: impl FnOnce() -> Result<(), RequestError>,
        issue: impl FnOnce(),
    ) -> Result<bool, RequestError> {
        // Consume the previous completion proof before any fallible work.
        let warm = self.completed.replace(false);
        if !warm {
            wait_ready()?;
        }
        issue();
        Ok(warm)
    }

    #[inline]
    pub(super) fn complete(&self, success: bool) {
        self.completed.set(success);
    }

    #[inline]
    pub(super) fn submit(
        &self,
        wait_ready: impl FnOnce() -> Result<(), RequestError>,
        issue: impl FnOnce(),
        complete: impl FnOnce() -> Result<(), RequestError>,
    ) -> Result<(), RequestError> {
        let warm = self.begin(wait_ready, issue)?;
        let result = complete();
        self.complete(result.is_ok());
        #[cfg(not(test))]
        if result.is_ok() && option_env!("NANAMI_AHCI_SUBMIT_DIAG") == Some("1") {
            use core::sync::atomic::{AtomicUsize, Ordering};
            static COMMANDS: AtomicUsize = AtomicUsize::new(0);
            static COLD: AtomicUsize = AtomicUsize::new(0);
            let cold = COLD.fetch_add(usize::from(!warm), Ordering::Relaxed) + usize::from(!warm);
            let commands = COMMANDS.fetch_add(1, Ordering::Relaxed) + 1;
            if commands <= 8 || commands.is_power_of_two() {
                nanami_runtime::println!("[ahci.submit] commands={} cold={}", commands, cold);
            }
        }
        result
    }
}
