#![no_std]
#![no_main]
extern crate alloc;
#[cfg(not(target_arch = "x86_64"))]
compile_error!("virtio-gpu currently uses the pc99 modern PCI transport");
mod gpu;
mod interrupt {
    // Only the context-fence configuration must receive MSI-X while
    // blocked on service IPC. Ordinary synchronous queues keep slot 26.
    pub const CONTEXT_FENCES: bool = match option_env!("NANAMI_VIRTIO_CONTEXT_FENCES") {
        Some(value) => matches!(value.as_bytes(), b"1"),
        None => false,
    };
    const SLOT: usize = if CONTEXT_FENCES { nanami_runtime::PROCESS_SLOT_NOTIFICATION } else { 26 };
    pub type Receiver = nanami_client::device::message::Receiver<SLOT, 27>;
}
mod pci;
mod queue;
mod wire;
mod venus;
use nanami_client::device::{DisplayFailure, DisplayStage};
use nanami_client::{device, gfx};
use nanami_runtime::{
    ipc::{ServiceEvent, ServiceRequest},
    RequestError, Word,
};
use queue::Queue;
const PCI_SLOT: Word = 16;
const SERVICE_SLOT: Word = 20;
const TIMER_SLOT: Word = 24;
const MANAGER_SLOT: Word = 25;

fn retain_resources() -> ! {
    let notification =
        nanami_runtime::ipc::process_slot_descriptor(nanami_runtime::PROCESS_SLOT_NOTIFICATION);
    loop {
        let _ = nanami_runtime::ipc::notification_wait(notification);
    }
}
#[panic_handler]
fn panic(_: &core::panic::PanicInfo) -> ! {
    nanami_runtime::println!("[virtio-gpu] panic; retaining DMA and device ownership");
    retain_resources()
}

fn transport(port: Word, startup: &mut DisplayFailure) -> Result<pci::Pci, RequestError> {
    let platform = nanami_runtime::request_nanami_info_platform()?;
    if platform.architecture_name() != "x86_64" || platform.platform_name() != "pc99" {
        return Err(RequestError::Unsupported);
    }
    let mut ordinal = 0;
    while let Some(device) = nanami_client::pci::enumerate(port, ordinal)? {
        if pci::matches(device) {
            nanami_runtime::println!(
                "[virtio-gpu] PCI {:06x} modern GPU device={:04x}",
                device.address.packed(),
                device.device_id
            );
            *startup = DisplayFailure {
                stage: DisplayStage::PciLayout,
                vendor: device.vendor_id,
                device: device.device_id,
            };
            return pci::Pci::new(port, device);
        }
        ordinal += 1;
    }
    Err(RequestError::Unsupported)
}
fn status(error: RequestError) -> Word {
    match error {
        RequestError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        RequestError::Unsupported => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        RequestError::Status(status) => status,
        RequestError::Protocol | RequestError::Transport => nanami_runtime::OS_RESPONSE_FATAL,
    }
}
fn legacy(
    request: ServiceRequest,
    display: &mut gpu::Display<pci::Pci>,
) -> Result<(Word, Word), RequestError> {
    let mode = display.layout;
    match request.code {
        gfx::DISPLAY_SERVICE_REQUEST_GET_SCREEN_INFO => Ok((
            (32 << 16) | (mode.width << 32) | (mode.height << 48),
            mode.stride | (16 << 32) | (8 << 37) | (8 << 42) | (8 << 47) | (8 << 57),
        )),
        // Native virtio scanout is not a hardware vblank subscription or 3D GPU.
        gfx::DISPLAY_SERVICE_REQUEST_GET_CAPABILITIES => Ok((
            gfx::DISPLAY_CAP_NATIVE_SCANOUT | gfx::DISPLAY_CAP_GPU_INTERFACE
                | gfx::DISPLAY_CAP_TRANSACTIONS,
            0,
        )),
        gfx::DISPLAY_SERVICE_REQUEST_PREPARE_SHARED_FRAMEBUFFER => {
            display.legacy_buffer(request.identifier)
        }
        gfx::DISPLAY_SERVICE_REQUEST_PRESENT => {
            display.legacy_present(request.identifier, request.arg0, request.arg1)
        }
        _ => Err(RequestError::Unsupported),
    }
}
fn serve(display: &mut gpu::Display<pci::Pci>) -> Result<(), RequestError> {
    let port = nanami_runtime::ipc::process_slot_descriptor(SERVICE_SLOT);
    let mut service = nanami_gpu::Service::default();
    let mut renderer = venus::Renderer::new(&mut display.queue);
    if display.queue.enable_fence_events().is_ok() {
        nanami_runtime::println!("[virtio-gpu] context completion interrupts enabled");
    }
    renderer.enable_ring_notifications();
    let mut reply = None;
    loop {
        let event = if let Some((status, a, b)) = reply.take() {
            nanami_runtime::ipc::service_reply_receive_event(port, status, a, b)?
        } else {
            nanami_runtime::ipc::service_receive_event(port)?
        };
        if let ServiceEvent::Request(message) = event {
            let mut sent = None;
            let result = if message.code == nanami_client::gpu::venus::REQUEST {
                renderer.request(
                    display,
                    message.identifier,
                    [message.arg0, message.arg1, message.arg2, message.arg3],
                    &mut |badge| {
                        sent = Some(nanami_runtime::ipc::service_reply(
                            port, nanami_runtime::OS_RESPONSE_OK, badge, 0,
                        ));
                    },
                )
            } else if nanami_gpu::Service::handles(message.code) {
                service.request(
                    message.identifier,
                    message.code,
                    [message.arg0, message.arg1, message.arg2, message.arg3],
                    display,
                )
            } else {
                legacy(message, display)
            };
            if let Some(early) = sent {
                // Teardown runs to completion even if the caller went
                // away. Never reply twice to the same request.
                early?;
                if let Err(error) = result {
                    nanami_runtime::println!("[virtio-gpu] release after revocation failed {}", error);
                }
            } else {
                reply = Some(match result {
                    Ok((a, b)) => (nanami_runtime::OS_RESPONSE_OK, a, b),
                    Err(error) => (status(error), 0, 0),
                });
            }
        } else if let ServiceEvent::Notification { identifier, .. } = event {
            match display.queue.receive_notification(identifier) {
                Ok(true) => renderer.dispatch_notifications(display),
                Ok(false) => {}
                Err(error) => {
                    nanami_runtime::println!("[virtio-gpu] interrupt acknowledge failed {}", error);
                    // Notify clients of the failed queue, including any
                    // ring work delivered together with the interrupt.
                    renderer.dispatch_notifications(display);
                }
            }
        }
        // A display request can consume a used entry for a render fence
        // while waiting for its own response. Publish those events too.
        if let Err(error) = display.queue.service_events() {
            nanami_runtime::println!("[virtio-gpu] fence event failure {}", error);
        }
    }
}
fn nanami_main() -> nanami_runtime::NanamiResult {
    nanami_runtime::connect_service_by_name(device::DEVICE_MANAGER_SERVICE, MANAGER_SLOT)?;
    let manager = nanami_runtime::ipc::process_slot_descriptor(MANAGER_SLOT);
    let mut startup = DisplayFailure { stage: DisplayStage::Discovery, vendor: 0, device: 0 };
    let setup = (|| {
        nanami_client::registry::connect_boot_service("timer-service", TIMER_SLOT)?;
        let port = nanami_client::pci::connect(PCI_SLOT)?;
        transport(port, &mut startup)
    })();
    let transport = match setup {
        Ok(transport) => transport,
        Err(error) => {
            nanami_runtime::println!(
                "[virtio-gpu] unavailable: {}; requesting framebuffer fallback",
                error
            );
            device::decline_display_probe(manager, startup)?;
            return Ok(());
        }
    };
    let timer = nanami_runtime::ipc::process_slot_descriptor(TIMER_SLOT);
    let mut queue = Queue::new(transport, timer);
    startup.stage = DisplayStage::Transport;
    let setup = queue.initialize().and_then(|_| {
        startup.stage = DisplayStage::Scanout;
        let reply = queue.execute(
            &wire::Command::display_info(),
            wire::OK_DISPLAY_INFO,
            wire::DISPLAY_INFO_BYTES,
        )?;
        wire::display_info(reply)
    });
    let (scanout, layout) = match setup {
        Ok(info) => info,
        Err(error) => {
            nanami_runtime::println!(
                "[virtio-gpu] initialization failed before scanout: {}",
                error
            );
            let stopped = queue.reset().is_ok();
            let report = device::decline_display_probe(manager, startup);
            if !stopped {
                retain_resources();
            }
            report?;
            return Ok(());
        }
    };
    let mut display = gpu::Display::new(queue, scanout, layout);
    if let Err(error) = nanami_client::registry::register_display_service() {
        let stopped = display.queue.reset().is_ok();
        startup.stage = DisplayStage::Registration;
        let report = device::decline_display_probe(manager, startup);
        if !stopped {
            retain_resources();
        }
        report?;
        return Err(error.into());
    }
    nanami_runtime::println!(
        "[virtio-gpu] native 2D scanout={} {}x{} stride={} ready; fill/copy=CPU",
        scanout,
        layout.width,
        layout.height,
        layout.stride
    );
    if let Err(error) = device::report_display_probe(manager, true) {
        nanami_runtime::println!(
            "[virtio-gpu] readiness report failed: {}; keeping published display",
            error
        );
    }
    if let Err(error) = nanami_client::registry::register_service(nanami_client::gpu::GPU_SERVICE) {
        nanami_runtime::println!(
            "[virtio-gpu] GPU alias unavailable: {}; display endpoint remains usable",
            error
        );
    }
    if let Err(error) = serve(&mut display) {
        nanami_runtime::println!(
            "[virtio-gpu] service failed: {}; retaining resources",
            error
        );
        retain_resources();
    }
    Ok(())
}
nanami_runtime::nanami_entry!(nanami_main);
