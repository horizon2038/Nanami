#[cfg(target_arch = "aarch64")]
#[path = "arch/aarch64.rs"]
mod imp;
#[cfg(all(target_arch = "x86_64", not(feature = "hpet")))]
#[path = "arch/x86_64.rs"]
mod imp;
#[cfg(all(target_arch = "x86_64", feature = "hpet"))]
#[path = "arch/x86_64_hpet.rs"]
mod imp;

pub use imp::*;

#[cfg(not(all(target_arch = "x86_64", feature = "hpet")))]
impl PreparedTimer {
    pub fn arm_or_expired(&mut self, deadline: Option<u64>) -> Result<Option<u64>, nanami_runtime::RequestError> {
        self.arm(deadline).map(|()| None)
    }
}

pub fn configure_receiver(timer: &mut PreparedTimer, receiver: &nanami_runtime::InterruptReceiver) -> Result<(), nanami_runtime::RequestError> {
    #[cfg(all(target_arch = "x86_64", feature = "hpet"))]
    { return timer.configure_receiver(receiver); }
    #[cfg(not(all(target_arch = "x86_64", feature = "hpet")))]
    { let _ = (timer, receiver); Ok(()) }
}

pub fn stop_on_failure() {
    #[cfg(all(target_arch = "x86_64", feature = "hpet"))]
    imp::stop_on_failure();
}

pub fn counter_source(
    timer: &PreparedTimer,
    kind: nanami_runtime::Word,
) -> Option<(nanami_runtime::Word, nanami_runtime::Word)> {
    #[cfg(all(target_arch = "x86_64", feature = "hpet"))]
    if matches!(kind, nanami_client::timer::TIMER_COUNTER_SOURCE_HPET64
        | nanami_client::timer::TIMER_COUNTER_SOURCE_HPET64_CONTINUOUS) {
        return timer.counter_source();
    }
    let _ = (timer, kind);
    None
}
