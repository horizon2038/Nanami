//! pc99 message interrupt receiver. Use a private notification per queue
//! or share the service loop's process notification for a single queue.
//! A badge indicates delivery only. Each driver
//! must validate completion using its own device state.
use crate::{
    device::{IrqRoute, PC99_DEVICE_VECTOR_END, PC99_DEVICE_VECTOR_FIRST},
    timer::{timer_service_set_alarm_ticks, MonotonicReader},
};
use nanami_runtime::{ipc, RequestError, Word};

pub struct Receiver<const NOTIFICATION: Word, const INTERRUPT: Word> {
    badge: Word,
    pub destination: u32,
    pub vector: u32,
    clock: MonotonicReader,
    alarm: Option<Word>,
}

impl<const NOTIFICATION: Word, const INTERRUPT: Word> Receiver<NOTIFICATION, INTERRUPT> {
    pub fn new() -> Result<Self, RequestError> {
        if NOTIFICATION != nanami_runtime::PROCESS_SLOT_NOTIFICATION {
            nanami_runtime::request_notification_port_create(NOTIFICATION, 0)?;
        }
        let route = IrqRoute {
            number: nanami_runtime::IRQ_MESSAGE,
            level: false,
            low: false,
        };
        let grant = nanami_runtime::request_irq_receiver(route, None, NOTIFICATION, INTERRUPT)?;
        let target = grant.receiver;
        if target.target_id >= 255
            || !(PC99_DEVICE_VECTOR_FIRST..PC99_DEVICE_VECTOR_END).contains(&target.receive_id)
        {
            return Err(RequestError::Protocol);
        }
        ipc::interrupt_ack(ipc::process_slot_descriptor(INTERRUPT))?;
        Ok(Self {
            badge: grant.badge,
            destination: 0xfee0_0000 | (target.target_id as u32) << 12,
            vector: target.receive_id as u32,
            clock: MonotonicReader::new(),
            alarm: None,
        })
    }

    pub fn wait(&mut self, timer: Word, ready: impl Fn() -> bool) -> Result<bool, RequestError> {
        self.wait_until(timer, |_| ready(), || false)
    }

    /// Wait specifically for delivery, including an interrupt latched
    /// between submission and the first call to notification_wait.
    pub fn wait_message(&mut self, timer: Word) -> Result<(), RequestError> {
        self.wait_message_while(timer, 0, || false)
    }

    /// At each 250 ms deadline a driver may confirm that the original
    /// operation is still running. Only a matching badge completes the
    /// wait. Extra intervals are bounded and never restart the clock.
    pub fn wait_message_while(
        &mut self,
        timer: Word,
        mut extra_intervals: usize,
        active: impl Fn() -> bool,
    ) -> Result<(), RequestError> {
        self.wait_until(
            timer,
            |delivered| delivered,
            || {
                if extra_intervals == 0 || !active() {
                    return false;
                }
                extra_intervals -= 1;
                true
            },
        )
        .map(|_| ())
    }

    /// A service may also receive this queue's interrupts while it is
    /// waiting for IPC. An unrelated alarm never acknowledges an IRQ.
    pub fn notification(&self) -> Word {
        ipc::process_slot_descriptor(NOTIFICATION)
    }

    pub fn acknowledge(&self, badges: Word) -> Result<bool, RequestError> {
        if badges & self.badge == 0 {
            return Ok(false);
        }
        ipc::interrupt_ack(ipc::process_slot_descriptor(INTERRUPT))?;
        Ok(true)
    }

    fn wait_until(
        &mut self,
        timer: Word,
        ready: impl Fn(bool) -> bool,
        extend: impl FnMut() -> bool,
    ) -> Result<bool, RequestError> {
        let mut deferred = 0;
        let result = self.wait_for_delivery(timer, ready, extend, &mut deferred);
        // The next service receive will see any coalesced work. Restoring
        // it inside the loop would feed it straight back into our own wait.
        if NOTIFICATION == nanami_runtime::PROCESS_SLOT_NOTIFICATION {
            ipc::preserve_interrupted_notification(deferred);
        }
        result
    }

    fn wait_for_delivery(
        &mut self,
        timer: Word,
        ready: impl Fn(bool) -> bool,
        mut extend: impl FnMut() -> bool,
        deferred: &mut Word,
    ) -> Result<bool, RequestError> {
        let (start, hz) = self.clock.sample(timer)?;
        if hz == 0 {
            return Err(RequestError::Protocol);
        }
        let interval = hz.div_ceil(4);
        let mut end = start.checked_add(interval).ok_or(RequestError::Protocol)?;
        let mut now = start;
        let mut interrupted = false;
        // Reuse an earlier alarm until its deadline passes. The service
        // loop may consume that alarm while the queue is idle.
        while !ready(interrupted) {
            if now >= end {
                if !extend() {
                    return Err(RequestError::Transport);
                }
                end = end.checked_add(interval).ok_or(RequestError::Protocol)?;
                continue;
            }
            if self.alarm.is_none_or(|t| t <= now || t > end) {
                timer_service_set_alarm_ticks(timer, NOTIFICATION, Some(end))?;
                self.alarm = Some(end);
                if ready(interrupted) {
                    break;
                }
            }
            let badges = ipc::notification_wait(self.notification())?;
            *deferred |=
                badges & !(self.badge | nanami_uapi::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT);
            if self.acknowledge(badges)? {
                interrupted = true;
                // A confirmed delivery can finish this wait without another
                // HPET read or timer RPC. A stale MSI still needs the timeout
                // check and a fresh queue check after sampling the clock.
                if ready(true) {
                    break;
                }
            }
            now = self.clock.sample(timer)?.0;
        }
        Ok(interrupted)
    }
}
