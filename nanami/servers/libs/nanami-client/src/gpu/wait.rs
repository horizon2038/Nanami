//! Blocking waits are client-side so a pending wait cannot block the service
//! that processes its producer's signal.
use crate::{gpu::session::Session, ipc, timer, RequestError, Word};

impl Session {
    /// Use a dedicated, already created notification slot. None means no
    /// timeout. A false result means the target was not reached by the check
    /// at the deadline. Badges alone are never proof of completion.
    pub fn wait(
        &mut self,
        handle: Word,
        value: Word,
        timer: Word,
        slot: Word,
        timeout_ns: Option<u64>,
    ) -> Result<bool, RequestError> {
        if timeout_ns == Some(0) {
            return self.value(handle).map(|n| n >= value);
        }
        let deadline = if let Some(ns) = timeout_ns {
            let (now, hz) = timer::timer_service_monotonic_ticks(timer)?;
            if hz == 0 {
                return Err(RequestError::Protocol);
            }
            let ticks = (ns as u128 * hz as u128).div_ceil(1_000_000_000);
            Some(
                now.checked_add(Word::try_from(ticks).map_err(|_| RequestError::InvalidArgument)?)
                    .ok_or(RequestError::InvalidArgument)?,
            )
        } else {
            None
        };
        if self.arm(handle, value, slot)? {
            return Ok(true);
        }
        let result = (|| {
            if deadline.is_some() {
                timer::timer_service_set_alarm_ticks(timer, slot, deadline)?;
            }
            let port = ipc::process_slot_descriptor(slot);
            loop {
                if let Some(end) = deadline {
                    if timer::timer_service_monotonic_ticks(timer)?.0 >= end {
                        return self.value(handle).map(|n| n >= value);
                    }
                }
                ipc::notification_wait(port)?;
                if self.value(handle)? >= value {
                    return Ok(true);
                }
            }
        })();
        let cancel = self.cancel(handle, slot);
        if deadline.is_some() {
            timer::timer_service_set_alarm_ticks(timer, slot, None)?;
        }
        cancel?;
        result
    }
}
