#![no_std]
#![no_main]

use core::fmt::{self, Write};
use nanami_runtime::Word;

mod channel_bench;
mod display_bench;
mod layers;
mod monitor_info;
mod renderer_info;
mod resource_bench;
mod storage_info;

const SLOT_TERMINAL_SERVICE: Word = 22;
const SLOT_DISPLAY_SERVICE: Word = 23;
const SLOT_TIMER_SERVICE: Word = 24;
const SLOT_HONOKA_SERVICE: Word = 25;
const SLOT_GPU_SERVICE: Word = 26;
const SLOT_DEVICE_MANAGER: Word = 28;
const OUTPUT_SHM_BYTES: Word = 0x1000;
const OUTPUT_BYTES: usize = 2048;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::println!("[nanami-info] panic: {}", info);
    let _ = nanami_runtime::request_exit();
    loop {}
}

fn nanami_main() -> nanami_runtime::NanamiResult {
    nanami_runtime::ipc::init_ipc_tls()?;

    let mut text = FixedText::new();
    match nanami_runtime::process_arg(1) {
        Some(b"--gpu-peer") => {
            if let Err(e) = channel_bench::peer() {
                nanami_runtime::println!("[gpu.channel] peer failed {}", e);
                return Err(e.into());
            }
            return Ok(());
        }
        Some(b"memory") => write_memory_info(&mut text),
        Some(b"process") => write_process_info(&mut text),
        Some(b"smp") => write_smp_info(&mut text),
        Some(b"platform") => write_platform_info(&mut text),
        Some(b"display") => write_display_info(&mut text),
        Some(b"storage") => {
            if let Err(error) = storage_info::write(&mut text) {
                let _ = writeln!(text, "nanami-info: storage request failed: {}", error);
            }
        }
        _ => {
            let _ = text.write_str("usage: nanami-info memory|process|smp|platform|display|storage\n");
            let _ = text.write_str("       nanami-info display --gpu|--bench|--resources [peers]|--layers|--vblank\n");
            let _ = text.write_str("       nanami-info display --monitor [connector [first]]\n");
            let _ = text.write_str("       nanami-info display --profile start|stop|vulkan\n");
        }
    }
    write_output(text.as_bytes());
    Ok(())
}

fn write_memory_info(text: &mut FixedText) {
    match nanami_runtime::request_nanami_info_memory() {
        Ok(info) => {
            let used = info.used_bytes();
            let usage = percent(used, info.total_bytes);
            let _ = writeln!(text, "Memory");
            let _ = writeln!(text, "  total: {} MiB", to_mib(info.total_bytes));
            let _ = writeln!(text, "  used:  {} MiB ({}%)", to_mib(used), usage);
            let _ = writeln!(text, "  free:  {} MiB", to_mib(info.free_bytes));
        }
        Err(error) => {
            let _ = writeln!(text, "nanami-info: memory request failed: {}", error);
        }
    }
}

fn write_process_info(text: &mut FixedText) {
    match nanami_runtime::request_nanami_info_process() {
        Ok(info) => {
            let _ = writeln!(text, "Processes");
            let _ = writeln!(text, "  running: {}", info.running);
            let _ = writeln!(text, "  exited:  {}", info.exited);
            let _ = writeln!(text, "  total:   {}", info.total());
        }
        Err(error) => {
            let _ = writeln!(text, "nanami-info: process request failed: {}", error);
        }
    }
}

fn write_smp_info(text: &mut FixedText) {
    match nanami_runtime::request_nanami_info_smp() {
        Ok(info) => {
            let _ = writeln!(text, "SMP");
            let _ = writeln!(
                text,
                "  enabled: {}",
                if info.enabled { "yes" } else { "no" }
            );
            let _ = writeln!(text, "  online cores: {}", info.online_cores);
            let _ = writeln!(text, "  active core mask: {:#x}", info.active_core_mask);
        }
        Err(error) => {
            let _ = writeln!(text, "nanami-info: smp request failed: {}", error);
        }
    }
}

fn write_platform_info(text: &mut FixedText) {
    match nanami_runtime::request_nanami_info_platform() {
        Ok(info) => {
            let _ = writeln!(text, "Platform");
            let _ = writeln!(text, "  architecture: {}", info.architecture_name());
            let _ = writeln!(text, "  platform: {}", info.platform_name());
            let _ = writeln!(text, "  available cores: {}", info.core_count);
        }
        Err(error) => {
            let _ = writeln!(text, "nanami-info: platform request failed: {}", error);
        }
    }
}

fn write_renderer_info(text: &mut FixedText) {
    use nanami_client::gpu;
    // The render service need not be the scanout provider.
    let status = nanami_runtime::connect_service_by_name(gpu::GPU_SERVICE, SLOT_GPU_SERVICE)
        .and_then(|_| gpu::renderer_status(nanami_runtime::ipc::process_slot_descriptor(SLOT_GPU_SERVICE)));
    if let Ok(status) = status {
        let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_GPU_SERVICE);
        renderer_info::write(text, port, status);
        if status != gpu::renderer::Status::DISPLAY_ONLY {
            return;
        }
    } else {
        let _ = writeln!(text, "  Vulkan renderer status unavailable");
    }
    // A declined display probe may leave the framebuffer as the only
    // provider. Report its predecessor's failure even on a working desktop.
    use nanami_client::device;
    if let Ok(Some(failure)) =
        nanami_runtime::connect_service_by_name(device::DEVICE_MANAGER_SERVICE, SLOT_DEVICE_MANAGER)
            .and_then(|_| device::display_failure(nanami_runtime::ipc::process_slot_descriptor(SLOT_DEVICE_MANAGER)))
    {
        renderer_info::write_display_failure(text, failure);
    }
}

fn write_display_info(text: &mut FixedText) {
    use nanami_client::{gfx, gpu, registry};
    let result = (|| -> Result<(), nanami_runtime::RequestError> {
        registry::connect_display_service(SLOT_DISPLAY_SERVICE)?;
        let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_DISPLAY_SERVICE);
        let (geometry, format) = gfx::display_service_get_screen_info(port)?;
        let capabilities = gfx::display_service_get_capabilities(port)?;
        let monitor = nanami_runtime::process_arg(2) == Some(b"--monitor");
        let _ = writeln!(text, "Display");
        let _ = writeln!(
            text,
            "  size: {}x{} bpp={} stride={}",
            geometry >> 32 & 0xffff,
            geometry >> 48 & 0xffff,
            geometry >> 16 & 0xffff,
            format & 0xffff_ffff
        );
        let _ = writeln!(
            text,
            "  native scanout: {}",
            capabilities & gfx::DISPLAY_CAP_NATIVE_SCANOUT != 0
        );
        let _ = writeln!(
            text,
            "  vblank flip: {}",
            capabilities & gfx::DISPLAY_CAP_VBLANK_FLIP != 0
        );
        let _ = writeln!(
            text,
            "  sparse present: {}",
            capabilities & gfx::DISPLAY_CAP_GPU_PRESENT_BATCH != 0
        );
        if capabilities & gfx::DISPLAY_CAP_GPU_INTERFACE != 0 {
            let info = gpu::info(port)?;
            let _ = writeln!(
                text,
                "  GPU acceleration: fill={} copy={} present={}",
                info.accelerated & gpu::CAP_FILL != 0,
                info.accelerated & gpu::CAP_COPY != 0,
                info.accelerated & gpu::CAP_PRESENT != 0
            );
            if capabilities & gfx::DISPLAY_CAP_TRANSACTIONS != 0 {
                if let Ok(display) = gpu::display::info(port) {
                    let _ = writeln!(text, "  direct scanout supported={}",
                        display.features & gpu::display::DIRECT_SCANOUT != 0);
                    if monitor {
                        monitor_info::scanout(text, display.features, |i| gpu::display::mode(port, i))?;
                    }
                    if display.features & gpu::display::VBLANK != 0 {
                        if let Ok(Some(mode)) = gpu::display::mode(port, 0) {
                            if mode.refresh_millihz != 0 {
                                let _ = writeln!(text, "  measured refresh {}.{:03} Hz",
                                    mode.refresh_millihz / 1000, mode.refresh_millihz % 1000);
                            }
                        }
                    }
                }
            }
            if nanami_runtime::process_arg(2) == Some(b"--vblank") {
                if capabilities & gfx::DISPLAY_CAP_TRANSACTIONS == 0
                    || gpu::display::info(port)?.features & gpu::display::VBLANK == 0
                {
                    nanami_runtime::println!("[display.vblank] unsupported");
                    return Err(nanami_runtime::RequestError::Unsupported);
                }
                registry::connect_timer_service(SLOT_TIMER_SERVICE)?;
                let timer = nanami_runtime::ipc::process_slot_descriptor(SLOT_TIMER_SERVICE);
                display_bench::vblank(port, timer, text)?;
            } else if nanami_runtime::process_arg(2) == Some(b"--layers") {
                if let Err(e) = layers::run(port) {
                    nanami_runtime::println!("[honoka.layers] failed {}",e);
                    return Err(e);
                }
            } else if nanami_runtime::process_arg(2) == Some(b"--resources") {
                registry::connect_timer_service(SLOT_TIMER_SERVICE)?;
                let timer = nanami_runtime::ipc::process_slot_descriptor(SLOT_TIMER_SERVICE);
                resource_bench::run(port, timer, text)?;
                if let Err(e) = channel_bench::run(port, timer, text) {
                    nanami_runtime::println!("[gpu.channel] failed {}", e);
                    return Err(e);
                }
            } else if nanami_runtime::process_arg(2) == Some(b"--bench") {
                registry::connect_timer_service(SLOT_TIMER_SERVICE)?;
                let timer = nanami_runtime::ipc::process_slot_descriptor(SLOT_TIMER_SERVICE);
                display_bench::run(port, timer, text)?;
            }
        } else {
            let _ = writeln!(text, "  GPU interface: unavailable");
        }
        if monitor {
            if capabilities & gfx::DISPLAY_CAP_CONNECTOR_INFO == 0 {
                let _ = writeln!(text, "  Connector information unavailable");
                return Ok(());
            }
            let ordinal = monitor_info::index(nanami_runtime::process_arg(3))?;
            let start = monitor_info::index(nanami_runtime::process_arg(4))?;
            let Some(info) = gfx::display::connector_info(port, ordinal)? else {
                let _ = writeln!(text, "  No connector at index {}", ordinal);
                return Ok(());
            };
            monitor_info::monitor(text, ordinal, info, start, |i| {
                if capabilities & gfx::DISPLAY_CAP_MONITOR_MODES == 0 {
                    return Err(nanami_runtime::RequestError::Unsupported);
                }
                gfx::display::monitor_mode(port, ordinal, i)
            })?;
        }
        if nanami_runtime::process_arg(2) == Some(b"--gpu") {
            write_renderer_info(text);
        }
        if nanami_runtime::process_arg(2) == Some(b"--profile") {
            write_frame_profile(text)?;
        }
        Ok(())
    })();
    if let Err(error) = result {
        let _ = writeln!(text, "nanami-info: display request failed: {}", error);
    }
}

fn write_frame_profile(text: &mut FixedText) -> Result<(), nanami_runtime::RequestError> {
    use nanami_client::{gfx::honoka::*, registry};
    use nanami_runtime::RequestError;
    registry::connect_honoka_service_with_pid(SLOT_HONOKA_SERVICE)?;
    let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_HONOKA_SERVICE);
    match nanami_runtime::process_arg(3) {
        Some(b"vulkan") => {
            let (tiles, pixels) = honoka_profile(port, HONOKA_PROFILE_VULKAN)?;
            nanami_runtime::println!("[honoka.profile] Vulkan tiles={} pixels={}", tiles, pixels);
            let _ = writeln!(text, "Vulkan composition completed {} tiles, {} pixels", tiles, pixels);
        }
        Some(b"start") => {
            let (local, _) = honoka_profile(port, HONOKA_PROFILE_START)?;
            write_driver_profile(text, nanami_client::gfx::DISPLAY_PROFILE_START);
            nanami_runtime::println!("[honoka.profile] start local-clock={}", local);
            let _ = writeln!(
                text,
                "Frame profiling started (wall time, not CPU utilization)."
            );
            let _ = writeln!(
                text,
                "  clock: {}",
                if local != 0 {
                    "local counter"
                } else {
                    "timer RPC"
                }
            );
            let _ = writeln!(
                text,
                "Move the pointer/windows, then run: nanami-info display --profile stop"
            );
        }
        Some(b"stop") => {
            let (frames, scans) = honoka_profile(port, HONOKA_PROFILE_STOP)?;
            let _ = writeln!(
                text,
                "Frame profiling stopped: {} frames, {} fbdev scans",
                frames, scans
            );
            for (name, operation, samples) in [
                ("composition", HONOKA_PROFILE_COMPOSE, frames),
                ("transfer + vblank", HONOKA_PROFILE_PRESENT, frames),
                ("fbdev capture", HONOKA_PROFILE_CAPTURE, scans),
            ] {
                let (total, max) = honoka_profile(port, operation)?;
                nanami_runtime::println!(
                    "[honoka.profile] stage={} samples={} total-ns={} max-ns={}",
                    name, samples, total, max
                );
                if samples != 0 {
                    let _ = writeln!(
                        text,
                        "  {}: avg={} us max={} us",
                        name,
                        total / samples / 1000,
                        max / 1000
                    );
                } else {
                    let _ = writeln!(text, "  {}: no samples", name);
                }
            }
            let (events, backlogs) = honoka_profile(port, HONOKA_PROFILE_INPUT)?;
            let _ = writeln!(
                text,
                "  input: {} events, {} backlogged batches",
                events, backlogs
            );
            if let Ok((requests, batch)) = honoka_profile(port, HONOKA_PROFILE_RPC) {
                let _ = writeln!(text, "  window RPCs: {} max repaint batch={}", requests, batch);
            }
            if let Ok((started, ready)) = honoka_profile(port, HONOKA_PROFILE_OVERLAP) {
                let _ = writeln!(
                    text,
                    "  While awaiting the previous flip, {} frames started and {} finished",
                    started, ready
                );
            }
            write_driver_profile(text, nanami_client::gfx::DISPLAY_PROFILE_STOP);
        }
        _ => return Err(RequestError::InvalidArgument),
    }
    Ok(())
}

fn write_driver_profile(text: &mut FixedText, operation: Word) {
    use nanami_client::gfx::*;
    let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_DISPLAY_SERVICE);
    let result = (|| -> Result<(), nanami_runtime::RequestError> {
        let (copies, flips) = display_service_profile(port, operation)?;
        if operation == DISPLAY_PROFILE_STOP {
            let _ = writeln!(text, "Driver: {} transfers, {} flip waits", copies, flips);
            for (name, stage) in [
                ("copy + cache flush", DISPLAY_PROFILE_TRANSFER),
                ("flip latch wait", DISPLAY_PROFILE_LATCH),
                ("flip timer wait", DISPLAY_PROFILE_SLEEP),
            ] {
                let (mean, max) = display_service_profile(port, stage)?;
                let _ = writeln!(
                    text,
                    "  {}: avg={} us max={} us",
                    name,
                    mean / 1000,
                    max / 1000
                );
            }
            if let (Ok((intervals, adjacent)), Ok((span, longest))) = (
                display_service_profile(port, DISPLAY_PROFILE_FLIP_INTERVALS),
                display_service_profile(port, DISPLAY_PROFILE_FLIP_SPAN),
            ) {
                if intervals != 0 {
                    let _ = writeln!(text,
                        "  Latch intervals {} across {} refreshes, {} consecutive, longest {}",
                        intervals, span, adjacent, longest
                    );
                }
            }
        }
        Ok(())
    })();
    if let Err(error) = result {
        let _ = writeln!(text, "  driver timing counters unavailable: {}", error);
    }
}

fn write_output(bytes: &[u8]) {
    let Some(terminal_id) = parse_terminal_id() else {
        write_debug(bytes);
        return;
    };
    if nanami_client::registry::connect_terminal_service(SLOT_TERMINAL_SERVICE).is_err() {
        write_debug(bytes);
        return;
    }
    let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_TERMINAL_SERVICE);
    let Ok((shm, size)) =
        nanami_client::terminal::terminal_attach_shared_memory(port, OUTPUT_SHM_BYTES)
    else {
        write_debug(bytes);
        return;
    };
    if shm == 0 || size == 0 {
        write_debug(bytes);
        return;
    }

    let mut offset = 0usize;
    while offset < bytes.len() {
        let count = (bytes.len() - offset).min(size as usize);
        unsafe {
            core::ptr::copy_nonoverlapping(bytes[offset..].as_ptr(), shm as *mut u8, count);
        }
        match nanami_client::terminal::terminal_write_output(port, terminal_id, 0, count as Word) {
            Ok(written) if written != 0 => offset += written as usize,
            _ => {
                write_debug(&bytes[offset..]);
                return;
            }
        }
    }
}

fn parse_terminal_id() -> Option<Word> {
    let bytes = nanami_runtime::process_env_value(b"NANAMI_TERMINAL_ID")?;
    if bytes.is_empty() {
        return None;
    }
    let mut value = 0usize;
    for byte in bytes.iter().copied() {
        if !byte.is_ascii_digit() {
            return None;
        }
        value = value.checked_mul(10)?.checked_add((byte - b'0') as usize)?;
    }
    Some(value as Word)
}

fn write_debug(bytes: &[u8]) {
    for byte in bytes.iter().copied() {
        nanami_runtime::debug::write_char(byte as char);
    }
}

fn to_mib(bytes: Word) -> Word {
    bytes / (1024 * 1024)
}

fn percent(value: Word, total: Word) -> Word {
    if total == 0 {
        return 0;
    }
    value.saturating_mul(100) / total
}

struct FixedText {
    bytes: [u8; OUTPUT_BYTES],
    len: usize,
}

impl FixedText {
    const fn new() -> Self {
        Self {
            bytes: [0; OUTPUT_BYTES],
            len: 0,
        }
    }

    fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

impl Write for FixedText {
    fn write_str(&mut self, value: &str) -> fmt::Result {
        let available = self.bytes.len().saturating_sub(self.len);
        let count = value.len().min(available);
        self.bytes[self.len..self.len + count].copy_from_slice(&value.as_bytes()[..count]);
        self.len += count;
        if count == value.len() {
            Ok(())
        } else {
            Err(fmt::Error)
        }
    }
}

nanami_runtime::nanami_entry!(nanami_main);
