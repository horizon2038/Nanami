//! Optional Linux vDSO backed by a typed readonly device view, never RAM COW.
use crate::state::{OsPersonality, Runtime};
use nanami_runtime::{RequestError, Word};
#[path = "vdso/image.rs"]
pub mod image;

pub const BASE: Word = 0x0000_7fff_ff00_0000;
pub const DEVICE: Word = BASE + 2 * image::PAGE;
pub const AT_SYSINFO_EHDR: Word = 33;

pub fn install(runtime: &mut Runtime, pid: Word, personality: OsPersonality) -> Result<Word, RequestError> {
    if personality != OsPersonality::Linux || !cfg!(target_arch = "x86_64")
        || option_env!("NANAMI_GUEST_VDSO") == Some("0") {
        return Ok(0);
    }
    if runtime.timer_port == 0 {
        if nanami_client::registry::connect_timer_service(crate::abi::SLOT_TIMER_SERVICE).is_err() {
            return Ok(0);
        }
        runtime.timer_port = nanami_runtime::ipc::process_slot_descriptor(crate::abi::SLOT_TIMER_SERVICE);
    }
    let Ok((_, hz)) = runtime.clock_reader.sample(runtime.timer_port) else { return Ok(0); };
    // The image also publishes the backend's nanosecond clock_getres ABI.
    if hz != 1_000_000_000 { return Ok(0); }
    let Some((source, tsc)) = runtime.clock_reader.vdso_clock(runtime.timer_port) else { return Ok(0); };
    let supported = match runtime.vdso_supported {
        Some(supported) => supported,
        None => {
            let supported = match nanami_runtime::readonly_device_views_supported() {
                Ok(()) => true,
                Err(RequestError::Status(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT)) => false,
                // No guest effects yet. A transient discovery failure must
                // not permanently disable acceleration for later launches.
                Err(_) => return Ok(0),
            };
            runtime.vdso_supported = Some(supported);
            supported
        }
    };
    if !supported { return Ok(0); }
    let mut page = [0; image::PAGE];
    // Share the already established RTC epoch and monotonic origin. An exec
    // before the first realtime read must not invent a different epoch.
    let anchor = if runtime.monotonic_tick_hz == hz {
        runtime.realtime_anchor
    } else { None };
    if !image::build(&mut page, (DEVICE + source.offset) as u64, source.period_fs, anchor, tsc) {
        return Err(RequestError::Protocol);
    }
    // Any failure after starting installation belongs to spawn/exec rollback.
    // Do not resume this image, silently fall back, or replay onto either VA.
    nanami_runtime::request_readonly_device_view(pid, source.page, DEVICE)?;
    nanami_runtime::request_process_map_initialized_protected_at(pid, BASE,
        image::PAGE, page.as_ptr() as Word, image::PAGE, 5)?;
    Ok(BASE)
}

pub fn track(runtime: &mut Runtime, pid: Word, base: Word) -> bool {
    base == 0 || base == BASE
        && runtime.add_mapping(pid, BASE, image::PAGE, 5)
        && runtime.add_mapping(pid, DEVICE, image::PAGE, 1)
}

/// Shared-object release cannot combine a device reservation with adjacent
/// RAM ownership. Split at this known layout boundary before the first effect,
/// even if userspace has subsequently replaced that page with ordinary RAM.
pub fn release_end(start: Word, end: Word) -> Word {
    if start < DEVICE { end.min(DEVICE) }
    else if start < DEVICE + image::PAGE { end.min(DEVICE + image::PAGE) }
    else { end }
}
