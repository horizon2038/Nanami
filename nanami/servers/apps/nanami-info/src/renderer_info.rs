//! Read-only GPU diagnostics. A virtual adapter cannot certify its host.
use core::fmt::Write;
use nanami_client::device::{DisplayFailure, DisplayStage};
use nanami_client::gpu::{self, renderer::{self, State}};
use nanami_runtime::Word;

fn display_stage_name(stage: DisplayStage) -> &'static str {
    use DisplayStage::*;
    match stage {
        Spawn => "display driver launch",
        Discovery => "display device discovery",
        PciLayout => "PCI layout and graphics memory",
        Mapping => "register and page table mapping",
        Firmware => "firmware display check",
        Scanout => "scanout setup",
        Forcewake => "GPU forcewake",
        Inventory => "engine inventory",
        EngineIdle => "firmware engine idle check",
        Reset => "GPU reset",
        ClockPolicy => "GPU clock policy",
        DisplayResume => "display progress after reset",
        Registration => "service registration",
        Transport => "device transport setup",
        Dma => "DMA remapping check",
    }
}

pub fn write_display_failure(text: &mut impl Write, failure: DisplayFailure) {
    if failure.vendor != 0 {
        let _ = writeln!(text, "  Display candidate {:04x}:{:04x}", failure.vendor, failure.device);
    }
    let _ = writeln!(text, "  Display probe stopped at {}", display_stage_name(failure.stage));
}

fn write_startup_failure(text: &mut impl Write, failure: renderer::StartupFailure) {
    use renderer::StartupFailure::*;
    let step = match failure {
        Device(stage) => display_stage_name(stage),
        Firmware => "firmware display check",
        AddressSpace => "GPU address space reservation",
        Ownership => "command engine ownership",
        Topology => "GPU topology",
        BusMaster => "PCI bus mastering",
        CachePolicy => "GPU memory cache policy",
        Engine => "render queue setup",
        Workarounds => "render engine workarounds",
        BatchRegisters => "batch register permissions",
        ObjectPolicy => "memory object cache policy",
        ContextMemory => "render context allocation",
        ContextMapping => "render context mapping",
        StatusPage => "hardware status page",
        StatusPointer => "context status pointer",
        ExecutionLists => "execution list mode",
        CommandParser => "command parser enable",
        Blitter => "blitter retirement",
        Submission => "command and completion probe",
        Memory { batch, first_ok, last_ok, neighbors_ok, interior_ok } => {
            let _ = writeln!(text, "  GPU memory check failed in batch {batch}");
            let _ = writeln!(text, "  GPU writes matched first={first_ok} last={last_ok}");
            let _ = writeln!(text, "  CPU data preserved neighbors={neighbors_ok} interior={interior_ok}");
            return;
        }
        Driver => "driver startup",
        Endpoint => "Venus service startup",
        Vulkan { phase, result, checked } => {
            // Stages of the trusted draw and compute test. Do not inspect
            // application command streams or display client memory here.
            let operation = match phase {
                1 => "instance",
                2 => "physical device",
                3 => "logical device",
                4 => "image and buffer setup",
                5 => "descriptors and shaders",
                6 => "pipelines",
                7 => "command recording",
                8 => "queue submission",
                9 => "queue completion",
                10 => "pixel validation and cleanup",
                _ => "unknown",
            };
            let _ = writeln!(text, "  Vulkan probe step {phase} ({operation}), result {result}");
            if phase == 10 {
                let _ = writeln!(text, "  Matching pixels before failure {checked}");
            }
            return;
        }
    };
    let _ = writeln!(text, "  GPU startup stopped at {step}");
}

pub fn write(text: &mut impl Write, port: Word, status: renderer::Status) {
    if status.vendor != 0 {
        let _ = writeln!(text, "  Render device {:04x}:{:04x} revision {:02x}",
                         status.vendor, status.device, status.revision);
    }
    let label = match status.state {
        State::Disabled => "disabled",
        State::QueueUnavailable => "GPU queue unavailable",
        State::SubmissionFailed => "command or completion test failed",
        State::DriverFailed => "driver initialization failed",
        State::ReadbackFailed => "draw or compute verification failed",
        State::ServiceFailed => "Venus initialization failed",
        State::Verified => "native GPU passed draw and compute verification",
        State::Forwarded => "forwarded via Venus, host renderer unverified",
        State::Lost => "device lost",
    };
    let _ = writeln!(text, "  Vulkan renderer {}", label);
    if status.checked_pixels != 0 {
        let _ = writeln!(text, "  Verified pixels {}", status.checked_pixels);
    }
    if status.state.startup_failed() {
        if let Ok(failure) = gpu::renderer_startup_failure(port) {
            write_startup_failure(text, failure);
        }
    }
    if !matches!(status.state, State::Forwarded | State::Disabled | State::QueueUnavailable) {
        if let Ok(memory) = gpu::renderer_buffer_memory(port) {
            let kib = |pages| u64::from(pages) * 4;
            let _ = writeln!(text, "  Render buffers (KiB) live={} peak={} reserved={} budget={}",
                             kib(memory.live), kib(memory.peak), kib(memory.reserved), kib(memory.budget));
        }
        if let Ok(stats) = gpu::renderer_activity(port) {
            use gpu::renderer::QueueFault;
            let _ = writeln!(text, "  GPU batches completed {} / submitted {}", stats.completed, stats.submitted);
            if stats.interrupt_mode {
                let _ = writeln!(text, "  Confirmed interrupt completions {}", stats.interrupts);
            } else {
                let _ = writeln!(text, "  GPU completion by polling");
            }
            let detail = match stats.fault {
                QueueFault::None => None,
                QueueFault::InterruptSetup => Some("interrupt setup failed"),
                QueueFault::InterruptArm => Some("could not arm interrupts"),
                QueueFault::InterruptDelivery => Some("interrupt or source unconfirmed"),
                QueueFault::EngineReset => Some("retirement failed, engine reset"),
                QueueFault::RetirementUnknown => Some("retirement unknown, DMA retained"),
            };
            if let Some(reason) = detail {
                let _ = writeln!(text, "  Last GPU queue error {}", reason);
            }
            if matches!(stats.fault, QueueFault::EngineReset | QueueFault::RetirementUnknown) {
                if let Ok(stall) = gpu::renderer_queue_stall(port) {
                    use renderer::StallReason::*;
                    let reason = match stall.reason {
                        Timeout => "timeout",
                        TimerFailed => "timer failed",
                        InvalidCompletion => "invalid completion cursor",
                    };
                    let _ = writeln!(text, "  Before reset attempt {reason}, waits={}", stall.sleeps);
                    let _ = writeln!(text, "  Observed fence={} saved={} idle={}",
                                     stall.fence, stall.context_saved, stall.idle);
                    let _ = writeln!(text, "  Address fault={} engine error={} unreadable={}",
                                     stall.address_fault, stall.engine_error, stall.unreadable);
                }
            }
            if stats.completed != 0 {
                if let Ok(clock) = gpu::renderer_queue_frequency(port) {
                    let _ = writeln!(text, "  GPU clock (MHz) last={} mean={} peak={} samples={}",
                                     clock.last, clock.mean, clock.peak, clock.samples);
                    let _ = writeln!(text, "  GPU clock (MHz) min={} rated={} request={}",
                                     clock.minimum, clock.rated, clock.requested);
                }
                if let Ok(timing) = gpu::renderer_queue_timing(port) {
                    if let Some(mean) = timing.total_ns.checked_div(timing.samples as u64) {
                        let _ = writeln!(text, "  Queue retirement {} ns mean, {} timed, {} needed sleep",
                                         mean, timing.samples, timing.delayed);
                        let _ = writeln!(text, "  Total measured queue time {} ns", timing.total_ns);
                    }
                }
            }
        }
    }
    if status.state.accepts_clients() {
        let _ = writeln!(text, "  Run alter --gpu-vulkan to check application rendering");
    }
}
