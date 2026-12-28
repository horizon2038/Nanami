use super::*;
use core::num::NonZeroU32;

const WRITEBACK_DELAY_MS: Word = 1000;

pub(super) fn file_sync_enabled() -> bool {
    cfg!(test) || option_env!("NANAMI_EXT2_FILE_FSYNC") == Some("1")
}

pub(super) fn check_request(
    runtime: &Ext2Runtime, request: ServiceRequest,
) -> Result<(), RequestError> {
    use nanami_client::vfs::*;
    let mutates = match request.code {
        VFS_REQUEST_OPEN_COMPOUND => {
            request.arg2 & (VFS_OPEN_CREATE | VFS_OPEN_TRUNCATE) != 0
        }
        VFS_REQUEST_CREATE | VFS_REQUEST_MKDIR | VFS_REQUEST_WRITE
        | VFS_REQUEST_APPEND | VFS_REQUEST_APPEND_DELEGATED
        | VFS_REQUEST_WRITE_DELEGATED | VFS_REQUEST_REMOVE | VFS_REQUEST_LINK
        | VFS_REQUEST_RENAME | VFS_REQUEST_FTRUNCATE | VFS_REQUEST_FALLOCATE => true,
        _ => false,
    };
    if mutates {
        return check_writable(runtime);
    }
    Ok(())
}

pub(super) fn handle_status(request: ServiceRequest, runtime: &Ext2Runtime) -> (Word, Word, Word) {
    use nanami_client::vfs::*;
    let bytes = core::mem::size_of::<StorageStatus>();
    let Some(session) = find_session(runtime, request.identifier)
        .filter(|session| session.shm_size >= bytes)
    else {
        return (nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0);
    };
    let mut status = StorageStatus {
        dirty_blocks: runtime.block_cache.dirty_blocks(),
        ..StorageStatus::default()
    };
    if runtime.frozen_by.is_some() {
        status.flags |= VFS_STORAGE_FROZEN;
    }
    if let Some(failure) = runtime.block_cache.failure() {
        status.flags |= VFS_STORAGE_WRITEBACK_FAILED;
        status.operation = match (failure.kind, failure.flush) {
            (block_cache::BlockKind::Data, false) => VFS_STORAGE_WRITE_DATA,
            (block_cache::BlockKind::Data, true) => VFS_STORAGE_FLUSH_DATA,
            (block_cache::BlockKind::Metadata, false) => VFS_STORAGE_WRITE_METADATA,
            (block_cache::BlockKind::Metadata, true) => VFS_STORAGE_FLUSH_METADATA,
        };
        status.block = failure.block;
        status.blocks = failure.blocks;
        status.status = map_request_error_to_status(failure.error);
    }
    unsafe {
        core::ptr::write_unaligned(session.shm_local as *mut StorageStatus, status);
    }
    (nanami_runtime::OS_RESPONSE_OK, bytes, 0)
}

pub(super) fn check_writable(runtime: &Ext2Runtime) -> Result<(), RequestError> {
    if runtime.frozen_by.is_some() {
        return Err(RequestError::Status(
            nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION,
        ));
    }
    runtime.block_cache.check_writable()
}

pub(super) fn handle_freeze(
    request: ServiceRequest,
    runtime: &mut Ext2Runtime,
) -> (Word, Word, Word) {
    // Resolve the registered service's PID; the request identifier is minted by
    // Alpha, not supplied by the caller. No shared data buffer is needed here.
    if runtime.writeback.power_pid.is_none() {
        runtime.writeback.power_pid =
            nanami_runtime::connect_service_by_name_with_pid(nanami_client::power::ACPI_SERVICE, 25)
                .ok();
    }
    if runtime.writeback.power_pid != Some(request.identifier) {
        return (nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0);
    }
    if request.code == nanami_client::vfs::VFS_REQUEST_THAW {
        if runtime.frozen_by == Some(request.identifier) {
            runtime.frozen_by = None;
        }
        if let Err(error) = file_io::reclaim_closed_inodes(runtime) {
            return (map_request_error_to_status(error), 0, 0);
        }
        return (nanami_runtime::OS_RESPONSE_OK, 0, 0);
    }
    // Writable aliases can mutate outside dispatch. A flush alone is not
    // a fence. Do not acknowledge a freeze while such a lease is live.
    if runtime.mapped_pages.has_writers() {
        return (nanami_client::vfs::VFS_RESPONSE_MAPPING_BUSY, 0, 0);
    }
    match flush_blocks(runtime) {
        Ok(()) => {
            runtime.frozen_by = Some(request.identifier);
            nanami_runtime::println!("[ext2-server] storage synchronized and frozen");
            (nanami_runtime::OS_RESPONSE_OK, 0, 0)
        }
        Err(error) => (map_request_error_to_status(error), 0, 0),
    }
}

pub(super) struct Writeback {
    timer: Option<Word>,
    power_pid: Option<Word>,
    pub(super) armed: bool,
}

impl Writeback {
    pub(super) fn new(timer: Option<Word>) -> Self {
        Self {
            timer,
            power_pid: None,
            armed: false,
        }
    }
}

pub(super) fn initialize(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    if runtime.writeback.timer.is_none()
        && nanami_client::registry::connect_timer_service(SLOT_TIMER_SERVICE).is_ok()
    {
        runtime.writeback.timer = Some(nanami_runtime::ipc::process_slot_descriptor(SLOT_TIMER_SERVICE));
    }
    if runtime.writeback.timer.is_some() {
        nanami_runtime::ipc::bind_current_thread_notification(nanami_runtime::ipc::process_slot_descriptor(
            nanami_runtime::PROCESS_SLOT_NOTIFICATION,
        ))?;
    }
    Ok(())
}

pub(super) fn after_request(runtime: &mut Ext2Runtime) -> Result<(), RequestError> {
    if !runtime.block_cache.is_dirty()
        || runtime.writeback.armed
        || runtime.block_cache.check_writable().is_err()
    {
        return Ok(());
    }
    if let Some(timer) = runtime.writeback.timer {
        match nanami_client::timer::timer_service_sleep_async_on_notification_milliseconds(
            timer,
            WRITEBACK_DELAY_MS,
            nanami_runtime::PROCESS_SLOT_NOTIFICATION,
        ) {
            Ok(()) => {
                runtime.writeback.armed = true;
                return Ok(());
            }
            Err(error) => {
                log_request_error(
                    "[ext2-server] writeback timer failed; using synchronous writes: ",
                    error,
                );
                runtime.writeback.timer = None;
            }
        }
    }
    // A platform without a timer must not leave dirty data indefinitely.
    flush_blocks(runtime)
}

/// Validate the descriptor and copy any outstanding mapped writes before
/// selecting a writeback generation. Both sync paths use the same scope.
pub(super) fn prepare_sync(
    runtime: &mut Ext2Runtime, owner: Word, fd: Option<Word>,
) -> Result<bool, Word> {
    if find_session(runtime, owner).is_none() {
        return Err(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT);
    }
    let inode = if let Some(fd) = fd {
        let handle = runtime.handles.get(fd)
            .filter(|h| h.active && h.owner_pid == owner)
            .ok_or(nanami_runtime::OS_RESPONSE_INVALID_DESCRIPTOR)?;
        if file_sync_enabled() && handle.mode & EXT2_S_IFMT == EXT2_S_IFREG {
            NonZeroU32::new(handle.inode)
        } else {
            None
        }
    } else {
        None
    };
    mapped_pages::submit(runtime, inode.map(NonZeroU32::get), 0, usize::MAX)
        .map_err(map_request_error_to_status)?;
    match inode {
        Some(inode) => runtime.block_cache.file_already_durable(inode)
            .map(|durable| !durable).map_err(map_request_error_to_status),
        None => Ok(true),
    }
}

pub(super) fn handle_sync(
    request: ServiceRequest,
    runtime: &mut Ext2Runtime,
) -> (Word, Word, Word) {
    let fd = (request.code == nanami_client::vfs::VFS_REQUEST_FSYNC).then_some(request.arg0);
    let status = match prepare_sync(runtime, request.identifier, fd) {
        Err(status) => status,
        Ok(false) => nanami_runtime::OS_RESPONSE_OK,
        Ok(true) => flush_blocks(runtime)
            .map_or_else(map_request_error_to_status, |()| nanami_runtime::OS_RESPONSE_OK),
    };
    (status, 0, 0)
}
