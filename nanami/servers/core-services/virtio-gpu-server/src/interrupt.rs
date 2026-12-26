//! Dedicated pc99 MSI-X receiver. Completion always comes from the used ring,
//! never from the notification badge or timer alone.
use nanami_client::{
    device::{IrqRoute, PC99_DEVICE_VECTOR_END, PC99_DEVICE_VECTOR_FIRST},
    timer::{timer_service_set_alarm_ticks, MonotonicReader},
};
use nanami_runtime::{ipc, RequestError, Word};

const NOTIFICATION: Word = 26;
const INTERRUPT: Word = 27;

pub struct Receiver {
    badge: Word,
    pub destination: u32,
    pub vector: u32,
    clock: MonotonicReader,
    alarm: Option<Word>,
}

impl Receiver {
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
        while !ready() {
            if now >= end {
                return Err(RequestError::Transport);
            }
            if self.alarm.is_none_or(|t| t <= now || t > end) {
                timer_service_set_alarm_ticks(timer, NOTIFICATION, Some(end))?;
                self.alarm = Some(end);
                if ready() {
                    break;
                }
            }
            let badges = ipc::notification_wait(ipc::process_slot_descriptor(NOTIFICATION))?;
            if badges & self.badge != 0 {
                ipc::interrupt_ack(ipc::process_slot_descriptor(INTERRUPT))?;
                interrupted = true;
            }
            now = self.clock.sample(timer)?.0;
        }
        Ok(interrupted)
    }
}
