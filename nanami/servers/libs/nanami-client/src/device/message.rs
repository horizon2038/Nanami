//! Dedicated pc99 message interrupt receiver. Allocate a private notification
//! slot per device queue. A badge indicates delivery only. Each driver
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
        nanami_runtime::request_notification_port_create(NOTIFICATION, 0)?;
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
        self.wait_until(timer, |_| ready())
    }

    /// Wait specifically for delivery, including an interrupt latched
    /// between submission and the first call to notification_wait.
    pub fn wait_message(&mut self, timer: Word) -> Result<(), RequestError> {
        self.wait_until(timer, |delivered| delivered).map(|_| ())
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
    ) -> Result<bool, RequestError> {
        let (start, hz) = self.clock.sample(timer)?;
        if hz == 0 {
            return Err(RequestError::Protocol);
        }
        let end = start
            .checked_add(hz.div_ceil(4))
            .ok_or(RequestError::Protocol)?;
        let mut now = start;
        let mut interrupted = false;
        // Reuse one earlier watchdog alarm across requests. The private port
        // latches it even if the service is idle. Only rearm on expiration.
        while !ready(interrupted) {
            if now >= end {
                return Err(RequestError::Transport);
            }
            if self.alarm.is_none_or(|t| t <= now || t > end) {
                timer_service_set_alarm_ticks(timer, NOTIFICATION, Some(end))?;
                self.alarm = Some(end);
                if ready(interrupted) {
                    break;
                }
            }
            let badges = ipc::notification_wait(self.notification())?;
            if self.acknowledge(badges)? {
                interrupted = true;
            }
            now = self.clock.sample(timer)?.0;
        }
        Ok(interrupted)
    }
}
