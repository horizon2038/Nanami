#![no_std]
#![no_main]
extern crate alloc;
#[cfg(not(target_arch = "x86_64"))]
compile_error!("Intel graphics requires the x86_64/pc99 backend");
mod blt;
#[path = "x86_64/cache.rs"]
mod cache;
mod connector;
mod ddc;
mod edid;
mod exec;
mod execlist;
mod gen9;
mod gpu;
mod handoff;
mod hardware;
mod mesa;
#[cfg(nanami_intel_mesa)]
#[path = "mesa/linked.rs"]
mod linked;
#[cfg(nanami_intel_mesa)]
mod native;
#[cfg(nanami_intel_mesa)]
mod renderer;
mod msi;
mod pci_layout;
mod ppgtt;
mod profile;
mod rcs;
mod softpin;
mod topology;
mod vbt;
use hardware::Scanout;
use nanami_client::device::{DisplayFailure, DisplayStage};
use nanami_client::{device, gfx, pci};
use nanami_runtime::{
    ipc::{ServiceEvent, ServiceRequest},
    RequestError, Word,
};

const PCI_SLOT: Word = 16;
const SERVICE_SLOT: Word = 20;
const TIMER_SLOT: Word = 24;
const MANAGER_SLOT: Word = 25;

#[derive(Default)]
struct Shared {
    owner: Word,
    local: Word,
    peer: Word,
}

fn retain_scanout() -> ! {
    let notification =
        nanami_runtime::ipc::process_slot_descriptor(nanami_runtime::PROCESS_SLOT_NOTIFICATION);
    loop {
        let _ = nanami_runtime::ipc::notification_wait(notification);
    }
}

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::println!("[intel-graphics] panic; retaining hardware resources");
    retain_scanout()
}

enum Attachment {
    Display(Scanout),
    Render(hardware::Controller),
}

fn initialize(
    port: Word,
    diagnostic: &mut DisplayFailure,
) -> Result<(Attachment, pci::Device, pci::Remapping), RequestError> {
    let platform = nanami_runtime::request_nanami_info_platform()?;
    if platform.architecture_name() != "x86_64" || platform.platform_name() != "pc99" {
        return Err(RequestError::Unsupported);
    }
    nanami_client::registry::connect_boot_service("timer-service", TIMER_SLOT)?;
    let timer = nanami_runtime::ipc::process_slot_descriptor(TIMER_SLOT);
    let mut index = 0;
    let render = cfg!(nanami_intel_mesa) && handoff::render_requested();
    while let Some(device) = pci::enumerate(port, index)? {
        if let Some(generation) = nanami_client::uapi::intel_graphics::supported(
            device.vendor_id,
            device.device_id,
            device.class,
            render,
        ) {
            nanami_runtime::println!(
                "[intel-graphics] PCI {:06x} device={:04x} generation={:?}",
                device.address.packed(),
                device.device_id,
                generation
            );
            diagnostic.vendor = device.vendor_id;
            diagnostic.device = device.device_id;
            // Alpha grants physical DMA extents. There is no authority
            // here to modify firmware translations or protected regions.
            diagnostic.stage = DisplayStage::Dma;
            let remapping = pci::remapping(port, device.address)?;
            nanami_runtime::println!("[intel-graphics] PCI remapping {:?}", remapping);
            if !remapping.allows_physical_dma() {
                return Err(RequestError::Unsupported);
            }
            let mut mapped = hardware::Controller::map(port, device, timer, &mut diagnostic.stage)?;
            diagnostic.stage = DisplayStage::Firmware;
            let plan = mapped.display_mode().and_then(|mode| {
                diagnostic.stage = DisplayStage::Scanout;
                nanami_runtime::request_notification_port_create(
                    hardware::SLOT_FLIP_NOTIFICATION,
                    nanami_client::timer::TIMER_NOTIFICATION_IDENTIFIER_BIT,
                )?;
                Scanout::prepare(&mut mapped, mode, render)
            });
            let plan = match plan {
                Ok(plan) => plan,
                Err(error) if render => {
                    nanami_runtime::println!(
                        "[intel-graphics] scanout preparation unavailable: {}; trying independent render", error
                    );
                    return Ok((Attachment::Render(mapped), device, remapping));
                }
                Err(error) => return Err(error),
            };
            // A failed takeover can mean a partial GT reset. Do not retry it.
            let mut scanout = Scanout::attach(mapped, plan, &mut diagnostic.stage)?;
            scanout.inspect_output(port, device);
            return Ok((Attachment::Display(scanout), device, remapping));
        }
        index += 1;
    }
    Err(RequestError::Unsupported)
}

fn request(
    request: ServiceRequest,
    display: &mut Scanout,
    shared: &mut Shared,
) -> Result<(Word, Word), RequestError> {
    let mode = display.mode;
    match request.code {
        gfx::DISPLAY_SERVICE_REQUEST_PROFILE => display.profile_request(request.arg0),
        gfx::DISPLAY_SERVICE_REQUEST_GET_SCREEN_INFO => {
            let geometry = (32 << 16) | (mode.width << 32) | (mode.height << 48);
            let format = mode.stride | (16 << 32) | (8 << 37) | (8 << 42) | (8 << 47) | (8 << 57);
            Ok((geometry, format))
        }
        gfx::DISPLAY_SERVICE_REQUEST_GET_CAPABILITIES => Ok((display.capabilities(), 0)),
        gfx::DISPLAY_SERVICE_REQUEST_CONNECTOR_INFO => {
            if request.arg0 != 0 {
                return Ok((0, 0));
            }
            Ok(display
                .output
                .as_ref()
                .map_or((0, 0), |connector| connector.info().words()))
        }
        gfx::DISPLAY_SERVICE_REQUEST_READ_EDID => {
            if request.arg0 != 0 {
                return Err(RequestError::InvalidArgument);
            }
            display
                .output
                .as_ref()
                .ok_or(RequestError::Unsupported)?
                .read_edid(request.arg1)
        }
        gfx::DISPLAY_SERVICE_REQUEST_MONITOR_MODE => {
            if request.arg0 != 0 {
                return Err(RequestError::InvalidArgument);
            }
            display
                .output
                .as_ref()
                .ok_or(RequestError::Unsupported)?
                .monitor_mode(request.arg1, request.arg2)
        }
        gfx::DISPLAY_SERVICE_REQUEST_PREPARE_SHARED_FRAMEBUFFER => {
            if request.identifier == 0 || (shared.owner != 0 && shared.owner != request.identifier)
            {
                return Err(RequestError::Status(
                    nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
                ));
            }
            if shared.local == 0 {
                display.ensure_healthy()?;
                let (local, peer) =
                    nanami_runtime::request_shared_memory(request.identifier, mode.bytes)?;
                display.copy_current(local)?;
                *shared = Shared {
                    owner: request.identifier,
                    local,
                    peer,
                };
            }
            Ok((shared.peer, mode.bytes))
        }
        gfx::DISPLAY_SERVICE_REQUEST_PRESENT => {
            if shared.local == 0 || shared.owner == 0 || shared.owner != request.identifier {
                return Err(RequestError::Status(
                    nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
                ));
            }
            let rect = gen9::Rect::checked(mode, request.arg0, request.arg1)?;
            let frame = display.present(shared.local, rect)?;
            Ok((rect.width * rect.height, frame))
        }
        _ => Err(RequestError::Unsupported),
    }
}

fn status(error: RequestError) -> Word {
    match error {
        RequestError::InvalidArgument => nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        RequestError::Unsupported => nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        RequestError::Status(value) => value,
        RequestError::Protocol | RequestError::Transport => nanami_runtime::OS_RESPONSE_FATAL,
    }
}

enum RenderEvent {
    Request(Word, [Word; 4]),
    Ring,
    BeforeWait,
}

fn serve(
    mut display: Option<&mut Scanout>,
    mut venus: impl FnMut(RenderEvent) -> Result<(Word, Word), RequestError>,
) -> Result<(), RequestError> {
    let port = nanami_runtime::ipc::process_slot_descriptor(SERVICE_SLOT);
    let mut shared = Shared::default();
    let mut gpu_service = nanami_gpu::Service::default();
    let mut reply = None;
    loop {
        // A display operation can consume a coalesced timer notification.
        // Check the idle deadline before blocking, including after a request.
        let _ = venus(RenderEvent::BeforeWait);
        let event = if let Some((status, a, b)) = reply.take() {
            nanami_runtime::ipc::service_reply_receive_event(port, status, a, b)?
        } else {
            nanami_runtime::ipc::service_receive_event(port)?
        };
        if let ServiceEvent::Request(message) = event {
            let result = if message.code == nanami_client::gpu::venus::REQUEST {
                venus(RenderEvent::Request(
                    message.identifier,
                    [message.arg0, message.arg1, message.arg2, message.arg3],
                ))
            } else if let Some(display) = display.as_deref_mut() {
                if nanami_gpu::Service::handles(message.code) {
                gpu_service.request(
                    message.identifier,
                    message.code,
                    [message.arg0, message.arg1, message.arg2, message.arg3],
                    &mut gpu::Adapter {
                        display,
                        shared: &mut shared,
                    },
                )
                } else {
                request(message, display, &mut shared)
                }
            } else {
                Err(RequestError::Unsupported)
            };
            reply = Some(match result {
                Ok((a, b)) => (nanami_runtime::OS_RESPONSE_OK, a, b),
                Err(error) => (status(error), 0, 0),
            });
        } else if let ServiceEvent::Notification { identifier, .. } = event {
            if identifier & nanami_client::gpu::venus::render::RING_EVENT != 0 {
                // No caller awaits an IPC reply. Device failure still takes
                // the normal renderer recovery and pending-fence path.
                let _ = venus(RenderEvent::Ring);
            }
        }
    }
}

fn nanami_main() -> nanami_runtime::NanamiResult {
    cache::initialize();
    nanami_runtime::connect_service_by_name(device::DEVICE_MANAGER_SERVICE, MANAGER_SLOT)?;
    let manager = nanami_runtime::ipc::process_slot_descriptor(MANAGER_SLOT);
    let mut startup = DisplayFailure { stage: DisplayStage::Discovery, vendor: 0, device: 0 };
    let result = pci::connect(PCI_SLOT).and_then(|port| initialize(port, &mut startup));
    let (attachment, device, remapping) = match result {
        Ok(display) => display,
        Err(error) => {
            nanami_runtime::println!("[intel-graphics] native initialization unavailable: {}; requesting framebuffer fallback", error);
            device::decline_display_probe(manager, startup)?;
            return Ok(());
        }
    };
    startup.stage = DisplayStage::Registration;
    let (mut display, controller, identity) = match attachment {
        Attachment::Display(mut display) => {
            if let Err(error) = nanami_client::registry::register_display_service() {
                display.detach_before_flip();
                device::decline_display_probe(manager, startup)?;
                return Err(error.into());
            }
            let identity = display.identity;
            (Some(display), None, identity)
        }
        Attachment::Render(controller) => {
            let identity = controller.identity;
            (None, Some(controller), identity)
        }
    };
    // No command-engine submission before publication: a failed registration
    // can still restore firmware GGTT PTEs without racing a live BCS context.
    // Once published, every subsequent failure retains the process/resources.
    let pci = nanami_runtime::ipc::process_slot_descriptor(PCI_SLOT);
    let mut msi = msi::Msi::new(pci, device.address, remapping);
    use nanami_uapi::intel_graphics::{render_probe, RenderProbe};
    let mut probe = render_probe(option_env!("NANAMI_INTEL_RCS_PROBE")).map(|p| match p {
        RenderProbe::Poll => rcs::Probe::Poll,
        RenderProbe::RequireMsi => rcs::Probe::Interrupt(&mut msi),
        RenderProbe::PreferMsi => rcs::Probe::Auto(&mut msi),
    });
    // A linked renderer reuses the verified MI queue for real Mesa work.
    // Do not initialize or submit to the same hardware context twice.
    let mut failure = nanami_uapi::gpu::renderer::StartupFailure::Engine;
    let prepared = display.as_mut().and_then(|display| {
        let target = if cfg!(nanami_intel_mesa) && probe.is_some() {
            hardware::Acceleration::Resident(&mut failure)
        } else if let Some(mode) = probe.take() {
            hardware::Acceleration::Probe(mode)
        } else {
            hardware::Acceleration::Blitter
        };
        display.initialize_acceleration(pci, device, target)
    });
    // Claim gpu-service before asking the manager to start fb-server.
    // Registry bindings cannot be replaced. The framebuffer still owns all
    // display and frontbuffer requests on its own port.
    if let Err(error) = nanami_client::registry::register_service(nanami_client::gpu::GPU_SERVICE) {
        if display.is_none() {
            device::decline_display_probe(manager, startup)?;
            return Err(error.into());
        }
        nanami_runtime::println!(
            "[intel-graphics] GPU service alias unavailable: {}; display endpoint remains usable",
            error
        );
    }
    if let Err(error) = device::report_display_probe(manager, display.is_some()) {
        // The service is already published and callers may hold its port.
        // Keep serving instead of exiting and leaving them blocked. A failed
        // readiness reply is not permission to start another display owner.
        nanami_runtime::println!(
            "[intel-graphics] readiness report failed: {}; keeping published service",
            error
        );
    }
    #[cfg(not(nanami_intel_mesa))]
    let _ = (controller, prepared);
    use nanami_client::gpu::renderer::{State, Status};
    let counters = rcs::Counters::default();
    let mut diagnostic = Status {
        vendor: device.vendor_id, device: identity.device, revision: identity.revision,
        state: State::Disabled, checked_pixels: 0,
    };
    #[cfg(nanami_intel_mesa)]
    if let Some(mode) = probe {
        diagnostic.state = State::QueueUnavailable;
        let queue = match (display.as_mut(), controller) {
            (Some(_), None) => prepared.ok_or(RequestError::Unsupported),
            (None, Some(c)) => c.claim_render(pci, device, &mut failure),
            _ => Err(RequestError::Protocol),
        };
        if let Err(error) = queue.and_then(|q| {
            native::run(display.as_mut(), q, device.address, mode, &mut diagnostic, &counters, &mut failure)
        }) {
            nanami_runtime::println!(
                "[intel-graphics] Vulkan unavailable: {}; keeping published service", error
            );
        }
    }
    if let Err(error) = serve(display.as_mut(), |request| {
        let RenderEvent::Request(owner, args) = request else {
            return Err(RequestError::Unsupported);
        };
        if owner != 0 && args == [nanami_client::gpu::venus::STATUS, 0, 0, 0] {
            Ok(diagnostic.encode())
        } else if owner != 0 && args == [nanami_client::gpu::venus::STARTUP_FAILURE, 0, 0, 0]
            && diagnostic.state.startup_failed()
        {
            Ok(counters.memory_failure.get().unwrap_or(failure).encode())
        } else if owner != 0 && args == [nanami_client::gpu::venus::BUFFER_MEMORY, 0, 0, 0] {
            counters.last_memory.get().map(|m| m.encode()).ok_or(RequestError::Unsupported)
        } else if owner != 0 && !matches!(diagnostic.state, State::Disabled | State::QueueUnavailable)
        {
            counters.query(args).ok_or(RequestError::Unsupported)
        } else {
            Err(RequestError::Unsupported)
        }
    }) {
        nanami_runtime::println!(
            "[intel-graphics] service failed: {}; retaining scanout resources",
            error
        );
        retain_scanout();
    }
    Ok(())
}

nanami_runtime::nanami_entry!(nanami_main);
