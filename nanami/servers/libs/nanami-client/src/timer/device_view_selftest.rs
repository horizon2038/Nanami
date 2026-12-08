//! Opt-in native integration probe. Compiled out of normal readers; never
//! writes a writable HPET register, even if a rejection check regresses.
use super::{Counter, RequestError, Word};
use nanami_runtime::{get_self_pid, readonly_device_views_supported,
    request_mapping_release, request_process_mapping_protect,
    request_process_memory_read_checked, request_process_memory_write_checked,
    request_readonly_device_view};

pub(super) fn run(source: &mut Counter) -> Result<(), RequestError> {
    readonly_device_views_supported()?;
    let pid = get_self_pid()?;
    let mapping = request_readonly_device_view(0, source.mapping, 0)?;
    let mut view = Counter { physical: source.physical, continuous: source.continuous,
        mapping, base: mapping + (source.base - source.mapping),
        period_fs: source.period_fs, high: None };
    let before = source.nanoseconds().ok_or(RequestError::Protocol)?;
    let local = view.nanoseconds().ok_or(RequestError::Protocol)?;
    let after = source.nanoseconds().ok_or(RequestError::Protocol)?;
    if local < before || local > after {
        return Err(RequestError::Protocol);
    }
    for rights in [3, 5, 7] {
        denied(request_process_mapping_protect(pid, mapping, 4096, rights))?;
    }
    request_process_mapping_protect(pid, mapping, 4096, 0)?;
    request_process_mapping_protect(pid, mapping, 4096, 1)?;
    if view.nanoseconds().ok_or(RequestError::Protocol)? < local {
        return Err(RequestError::Protocol);
    }
    // Exercise Alpha's temporary device alias, not only this native PTE.
    let mut capabilities = 0u64;
    request_process_memory_read_checked(pid, view.base,
        &mut capabilities as *mut u64 as Word, 8)?;
    if capabilities != unsafe { core::ptr::read_volatile(source.base as *const u64) } {
        return Err(RequestError::Protocol);
    }
    let ignored = 0u64;
    denied(request_process_memory_write_checked(pid, view.base,
        &ignored as *const u64 as Word, 8))?;
    request_mapping_release(mapping, 4096)?;
    view.mapping = 0;
    Ok(())
}

fn denied(result: Result<(), RequestError>) -> Result<(), RequestError> {
    match result {
        Err(RequestError::Status(nanami_uapi::os::OS_RESPONSE_PERMISSION_DENIED)) => Ok(()),
        Err(error) => Err(error),
        Ok(()) => Err(RequestError::Protocol),
    }
}
