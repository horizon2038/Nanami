use nanami_runtime::{RequestError, Word, OS_RESPONSE_INVALID_ARGUMENT};

use crate::{SLOT_TIMER_SERVICE, SLOT_VFS_SERVICE};

const RETRY_DELAY_MS: Word = 10;
const ROOTFS_WAIT_LIMIT: usize = 60_000 / RETRY_DELAY_MS;

pub(super) fn connect_vfs_service() -> Result<(), RequestError> {
    let mut timer_port = None;
    let mut completed_waits = 0;
    loop {
        match nanami_client::registry::connect_vfs_service(SLOT_VFS_SERVICE) {
            Ok(()) => return Ok(()),
            Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT))
                if completed_waits < ROOTFS_WAIT_LIMIT => {}
            Err(error) => return Err(error),
        }
        if timer_port.is_none() {
            match nanami_client::registry::connect_timer_service(SLOT_TIMER_SERVICE) {
                Ok(()) => {
                    timer_port = Some(nanami_runtime::ipc::process_slot_descriptor(
                        SLOT_TIMER_SERVICE,
                    ));
                }
                Err(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)) => {}
                Err(error) => return Err(error),
            }
        }
        if let Some(timer) = timer_port {
            nanami_client::timer::timer_service_sleep_milliseconds(timer, RETRY_DELAY_MS)?;
            completed_waits += 1;
        } else {
            // Before timer-service exists, lookup attempts do not measure time.
            // Retry both dependencies; VFS may become ready before the timer.
            nanami_runtime::yield_now();
        }
    }
}
