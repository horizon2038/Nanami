use a9n_abi::{CapabilityError, Word};
use nanami_uapi::device::{IrqReceiver, IRQ_MESSAGE_REQUEST};

/// Resource selection is user policy. Native correspondence is fixed by PC99;
/// the Capability Call takes only the selected logical IRQ, not a vector.
pub(super) fn allocate(
    irq: Word,
    mut request: impl FnMut(Word) -> Result<(), CapabilityError>,
) -> Result<Word, CapabilityError> {
    if irq != IRQ_MESSAGE_REQUEST {
        request(irq)?;
        return Ok(irq);
    }
    #[cfg(target_arch = "x86_64")]
    {
        select_message_resource(request)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        Err(CapabilityError::InvalidArgument)
    }
}

#[cfg(any(test, target_arch = "x86_64"))]
fn select_message_resource(
    mut request: impl FnMut(Word) -> Result<(), CapabilityError>,
) -> Result<Word, CapabilityError> {
    use nanami_uapi::device::{
        PC99_DEVICE_VECTOR_END, PC99_DEVICE_VECTOR_FIRST, PC99_MSI_IRQ_BASE,
    };
    for vector in PC99_DEVICE_VECTOR_FIRST..PC99_DEVICE_VECTOR_END {
        let irq = PC99_MSI_IRQ_BASE + vector;
        match request(irq) {
            Ok(()) => return Ok(irq),
            Err(CapabilityError::TryAgain) => {}
            Err(error) => return Err(error),
        }
    }
    Err(CapabilityError::TryAgain)
}

pub(super) fn receiver(
    irq: Word,
    cpu: Word,
    targets: &[u8; nanami_uapi::device::IRQ_CPU_COUNT_MAX],
) -> Result<IrqReceiver, CapabilityError> {
    use nanami_uapi::device::{
        PC99_DEVICE_VECTOR_END, PC99_DEVICE_VECTOR_FIRST, PC99_MSI_IRQ_BASE,
    };
    if (PC99_MSI_IRQ_BASE + PC99_DEVICE_VECTOR_FIRST..PC99_MSI_IRQ_BASE + PC99_DEVICE_VECTOR_END)
        .contains(&irq)
    {
        let target = targets
            .get(cpu)
            .copied()
            .filter(|target| *target != u8::MAX)
            .ok_or(CapabilityError::InvalidArgument)?;
        return Ok(IrqReceiver {
            receive_id: irq - PC99_MSI_IRQ_BASE,
            target_id: target as Word,
        });
    }
    // Line drivers do not need Native receive metadata.
    Ok(IrqReceiver {
        receive_id: 0,
        target_id: 0,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use nanami_uapi::device::PC99_MSI_IRQ_BASE;
    #[test]
    fn selects_defined_logical_resources_and_skips_only_busy() {
        let mut calls = 0;
        let irq = select_message_resource(|irq| {
            calls += 1;
            assert!((PC99_MSI_IRQ_BASE + 0x30..PC99_MSI_IRQ_BASE + 0xf0).contains(&irq));
            if irq < PC99_MSI_IRQ_BASE + 0x35 {
                return Err(CapabilityError::TryAgain);
            }
            Ok(())
        })
        .unwrap();
        assert_eq!(calls, 6);
        assert_eq!(irq, PC99_MSI_IRQ_BASE + 0x35);
    }
    #[test]
    fn fixed_mapping_uses_runtime_native_cpu_not_logical_cpu() {
        let mut targets = [u8::MAX; 64];
        targets[2] = 6;
        let destination = receiver(PC99_MSI_IRQ_BASE + 0x73, 2, &targets).unwrap();
        assert_eq!(
            destination,
            IrqReceiver {
                receive_id: 0x73,
                target_id: 6
            }
        );
        assert!(receiver(PC99_MSI_IRQ_BASE + 0x73, 1, &targets).is_err());
        assert!(receiver(PC99_MSI_IRQ_BASE + 0x73, 64, &targets).is_err());
    }
    #[test]
    fn errors_are_not_retried_and_exhaustion_is_bounded() {
        let mut calls = 0;
        assert!(select_message_resource(|_| {
            calls += 1;
            Err(CapabilityError::InvalidArgument)
        })
        .is_err());
        assert_eq!(calls, 1);
        calls = 0;
        assert!(select_message_resource(|_| {
            calls += 1;
            Err(CapabilityError::TryAgain)
        })
        .is_err());
        assert_eq!(calls, 0xc0);
    }
    #[test]
    fn ordinary_resources_do_not_depend_on_vector_selection() {
        let irq = allocate(42, |irq| {
            assert_eq!(irq, 42);
            Ok(())
        })
        .unwrap();
        assert_eq!(irq, 42);
    }
}
