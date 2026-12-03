use nanami_runtime::{RequestError, Word};

pub fn ack_waited_irqs(
    waited: Word,
    irq1_desc: Word,
    irq12_desc: Word,
    badges: [Word; 2],
) -> Result<(), RequestError> {
    let (ack_irq1, ack_irq12) = classify_irq_notification(waited, badges);

    if ack_irq1 {
        nanami_runtime::ipc::interrupt_ack(irq1_desc)?;
    }
    if ack_irq12 {
        nanami_runtime::ipc::interrupt_ack(irq12_desc)?;
    }
    Ok(())
}

pub fn update_irq_counters(waited: Word, badges: [Word; 2], irq1_count: &mut usize, irq12_count: &mut usize) {
    let (hit1, hit12) = classify_irq_notification(waited, badges);

    if hit1 {
        *irq1_count = irq1_count.wrapping_add(1);
    }
    if hit12 {
        *irq12_count = irq12_count.wrapping_add(1);
    }
}

fn classify_irq_notification(waited: Word, badges: [Word; 2]) -> (bool, bool) {
    (waited & badges[0] != 0, waited & badges[1] != 0)
}
