//! Freestanding single-owner Intel device. A checked draw, transfer and
//! compute result is mandatory before this queue can accept renderer work.
use crate::{
    hardware::{RenderQueue, Scanout},
    rcs::{self, Probe},
    RenderEvent,
};
use nanami_client::{gpu::{renderer::{StartupFailure, State, Status}, venus}, pci::Address};
use nanami_runtime::RequestError;

pub fn run(
    mut display: Option<&mut Scanout>,
    prepared: RenderQueue,
    address: Address,
    mode: Probe,
    diagnostic: &mut Status,
    counters: &rcs::Counters,
    failure: &mut StartupFailure,
) -> Result<(), RequestError> {
    let RenderQueue { mut regs, queue, identity: id, topology } = prepared;
    diagnostic.state = State::SubmissionFailed;
    *failure = StartupFailure::Submission;
    rcs::with_device(
        &mut regs,
        queue,
        crate::linked::timer(),
        mode,
        crate::linked::render_budget()?,
        counters,
        |vm| {
            nanami_runtime::println!(
                "[intel-graphics] RCS verified device={:04x} rev={:02x} msi={} starting Mesa",
                id.device,
                id.revision,
                counters.activity.get().interrupt_mode
            );
            diagnostic.state = State::DriverFailed;
            *failure = StartupFailure::Driver;
            let physical = vm.physical(address, id, &topology)?;
            let driver = crate::linked::initialize(&physical)?;
            let (result, report, elapsed) = crate::linked::check(vm, driver)?;
            diagnostic.state = State::ReadbackFailed;
            if !report.verified(result, id.device) || !vm.drained() {
                *failure = StartupFailure::Vulkan {
                    phase: report.phase,
                    result,
                    checked: report.checked,
                };
                nanami_runtime::println!(
                    "[intel-graphics] Mesa readback failed status={} drained={} {:?}",
                    result,
                    vm.drained(),
                    report
                );
                return Err(RequestError::Protocol);
            }
            nanami_runtime::println!(
                "[intel-graphics] Mesa triangle+compute verified device={:04x} pixels={} elapsed-ns={:?}",
                id.device, report.checked, elapsed
            );
            diagnostic.state = State::ServiceFailed;
            *failure = StartupFailure::Endpoint;
            let mut server = crate::renderer::server(driver)?;
            let mut device = crate::renderer::Device {
                vm,
                driver,
            };
            nanami_runtime::println!("[intel-graphics] Venus ready slots={}", server.count());
            counters.enable_recovery(&topology);
            diagnostic.state = State::Verified;
            diagnostic.checked_pixels = report.checked;
            if let Some(screen) = display.as_deref_mut() {
                screen.render_service = true;
            }
            server.enable_ring_notifications();
            let mut demand = if option_env!("NANAMI_INTEL_RPS") == Some("0") {
                None
            } else {
                device.vm.engine().demand(topology.platform)
            };
            if let Err(error) = crate::serve(display, |request| {
                if matches!(request, RenderEvent::BeforeWait) {
                    device.vm.engine().update_demand(&mut demand, |deadline| {
                        nanami_client::timer::timer_service_set_alarm_ticks(
                            crate::linked::timer(),
                            nanami_runtime::PROCESS_SLOT_NOTIFICATION,
                            Some(deadline),
                        )
                    });
                    return Ok((0, 0));
                }
                let reply = if let RenderEvent::Request(owner, args) = request {
                    if owner != 0 {
                        if let Some(reply) = counters.query(args) {
                            return Ok(reply);
                        }
                    }
                    if owner != 0 && args == [venus::BUFFER_MEMORY, 0, 0, 0] {
                        return device.vm.buffer_memory().map(|m| m.encode()).ok_or(RequestError::Unsupported);
                    }
                    if owner != 0 && args == [venus::STATUS, 0, 0, 0] {
                        let mut current = *diagnostic;
                        if device.vm.lost() {
                            current.state = State::Lost;
                            current.checked_pixels = 0;
                        }
                        return Ok(current.encode());
                    }
                    server.request(&mut device, owner, args)
                } else {
                    server.dispatch_notifications(&mut device);
                    Ok((0, 0))
                };
                let recovered = counters.recheck(device.vm, |vm| {
                    let (result, report, _) = crate::linked::check(vm, driver)?;
                    if !report.verified(result, id.device) {
                        return Err(RequestError::Protocol);
                    }
                    Ok(())
                });
                if matches!(recovered, Ok(false)) {
                    return reply;
                }
                // A failed recheck quarantines the whole device. A successful
                // one still fails this request and the aborted client's fences.
                nanami_runtime::println!("[intel-graphics] RCS after fault verified={}", recovered.is_ok());
                server.wake_pending();
                Err(RequestError::Transport)
            }) {
                nanami_runtime::println!("[intel-graphics] service failed: {}", error);
            }
            device.vm.engine().stop_demand(demand);
            crate::retain_scanout()
        },
    )
}
