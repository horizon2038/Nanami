//! Platform boundary: resource assignment belongs to Driver Manager. Mapping
//! and coherent DMA are currently supported only by the x86_64 adapter.

pub struct ControllerResource {
    pub mmio: usize,
    pub bytes: usize,
    pub irq: Option<nanami_client::device::IrqRoute>,
}

#[cfg(not(target_arch = "x86_64"))]
pub fn prepare(
    _: nanami_client::device::UsbControllerResource,
) -> Result<ControllerResource, nanami_runtime::RequestError> {
    Err(nanami_runtime::RequestError::Unsupported)
}

#[cfg(target_arch = "x86_64")]
pub fn prepare(
    resource: nanami_client::device::UsbControllerResource,
) -> Result<ControllerResource, nanami_runtime::RequestError> {
    let (_, mmio) = nanami_runtime::request_mmio(resource.physical, resource.bytes)?;
    Ok(ControllerResource {
        mmio,
        bytes: resource.bytes,
        // Exercise the same fallback as machines without a routed INTx line.
        irq: resource
            .irq
            .filter(|_| option_env!("NANAMI_USB_POLL_ONLY") != Some("1")),
    })
}
