//! Platform boundary: resource assignment belongs to Driver Manager. Mapping
//! and coherent DMA are currently supported only by the x86_64 adapter.

#[cfg(target_arch = "x86_64")]
mod message;

pub struct ControllerResource {
    #[cfg(target_arch = "x86_64")]
    function: Option<message::Function>,
    pub mmio: usize,
    pub bytes: usize,
    pub irq: Option<nanami_client::device::IrqRoute>,
}

#[cfg(not(target_arch = "x86_64"))]
pub fn prepare(
    _: nanami_client::device::UsbControllerResource,
    _: Option<(usize, nanami_client::pci::Address)>,
) -> Result<ControllerResource, nanami_runtime::RequestError> {
    Err(nanami_runtime::RequestError::Unsupported)
}

#[cfg(target_arch = "x86_64")]
pub fn prepare(
    resource: nanami_client::device::UsbControllerResource,
    pci: Option<(usize, nanami_client::pci::Address)>,
) -> Result<ControllerResource, nanami_runtime::RequestError> {
    let (_, mmio) = nanami_runtime::request_mmio(resource.physical, resource.bytes)?;
    Ok(ControllerResource {
        function: pci.map(|(port, address)| message::Function {
            port,
            address,
            physical: resource.physical,
        }),
        mmio,
        bytes: resource.bytes,
        // Exercise the same fallback as machines without a routed INTx line.
        irq: resource
            .irq
            .filter(|_| option_env!("NANAMI_USB_POLL_ONLY") != Some("1")),
    })
}

impl ControllerResource {
    pub fn enable_irq(&self, slot: usize, _regs_end: usize) -> Option<(usize, usize)> {
        use nanami_runtime::{ipc, PROCESS_SLOT_NOTIFICATION};
        #[cfg(target_arch = "x86_64")]
        if let Some(function) = &self.function {
            // Slots 32..35 hold INTx grants. A failed allocation can have
            // consumed its slot, so request messages in separate slots.
            let descriptor = ipc::process_slot_descriptor(slot + 4);
            let mut badge = 0;
            let message = function.enable(self.mmio, self.bytes, _regs_end, || {
                let grant = nanami_runtime::request_irq_receiver(
                    nanami_client::device::IrqRoute {
                        number: nanami_runtime::IRQ_MESSAGE,
                        level: false,
                        low: false,
                    },
                    None,
                    PROCESS_SLOT_NOTIFICATION,
                    slot + 4,
                )?;
                ipc::interrupt_ack(descriptor)?;
                badge = grant.badge;
                Ok((grant.receiver.target_id, grant.receiver.receive_id))
            });
            match message {
                Ok(Some(mode)) => {
                    nanami_runtime::println!("[usb-server] xHCI {} enabled", mode);
                    return Some((descriptor, badge));
                }
                Ok(None) => {}
                Err(error) => {
                    nanami_runtime::println!(
                        "[usb-server] xHCI message setup failed: {}; polling",
                        error
                    );
                    return None;
                }
            }
        }
        let line = self.irq?;
        match nanami_runtime::request_irq_route(line, None, PROCESS_SLOT_NOTIFICATION, slot) {
            Ok(badge) => Some((ipc::process_slot_descriptor(slot), badge)),
            Err(error) => {
                nanami_runtime::println!(
                    "[usb-server] IRQ {} unavailable: {}; timer polling fallback",
                    line.number,
                    error
                );
                None
            }
        }
    }
}
