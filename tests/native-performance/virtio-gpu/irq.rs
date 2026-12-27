use super::*;

pub use nanami_uapi::device;
pub const IRQ_MESSAGE: Word = device::IRQ_MESSAGE_REQUEST;
const BADGE: Word = 1 << 32;
pub struct Grant {
    pub badge: Word,
    pub receiver: device::IrqReceiver,
}

pub fn request_notification_port_create(slot: Word, badge: Word) -> Result<(), RequestError> {
    assert_eq!((slot, badge), (26, 0));
    Ok(())
}

pub fn request_irq_receiver(
    route: device::IrqRoute,
    cpu: Option<Word>,
    slot: Word,
    irq: Word,
) -> Result<Grant, RequestError> {
    assert_eq!((route.number, cpu, slot, irq), (IRQ_MESSAGE, None, 26, 27));
    Ok(Grant {
        badge: BADGE,
        receiver: device::IrqReceiver {
            receive_id: 0x52,
            target_id: 7,
        },
    })
}

pub mod ipc {
    use super::*;
    pub use crate::resource_runtime::ipc::process_slot_descriptor;
    pub fn notification_notify(port: Word) -> Result<(), RequestError> {
        model(|m| m.notices.push(port));
        Ok(())
    }
    pub fn interrupt_ack(irq: Word) -> Result<(), RequestError> {
        assert_eq!(irq, 27);
        model(|m| m.acks += 1);
        Ok(())
    }

    pub fn notification_wait(port: Word) -> Result<Word, RequestError> {
        assert_eq!(port, 26);
        model(|m| {
            let available = m.local(m.address(40), 32);
            assert_eq!(unsafe { load16(available) }, 0);
            if m.fault == Fault::Stuck {
                m.clock = m.alarm;
                return Ok(1);
            }
            if m.delay > 1 {
                m.delay -= 1;
                return Ok(BADGE); // A stale IRQ is not a completion.
            }
            m.execute();
            Ok(BADGE)
        })
    }
}

pub struct MonotonicReader;
impl MonotonicReader {
    pub fn new() -> Self {
        Self
    }
    pub fn sample(&mut self, _: Word) -> Result<(Word, Word), RequestError> {
        model(|m| Ok((m.clock, 1000)))
    }
}

pub fn timer_service_set_alarm_ticks(
    _: Word,
    slot: Word,
    deadline: Option<Word>,
) -> Result<(), RequestError> {
    assert_eq!(slot, 26);
    model(|m| {
        m.alarm = deadline.unwrap();
        if m.complete_on_alarm {
            m.execute();
        }
    });
    Ok(())
}
