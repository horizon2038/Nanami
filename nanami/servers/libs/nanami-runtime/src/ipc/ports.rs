use a9n_abi::{CapabilityDescriptor, CapabilityError};
use core::sync::atomic::{AtomicUsize, Ordering};

use crate::{map_capability_error, RequestError, Word};

use super::tls::init_ipc_tls;

const SELF_PCB_DESCRIPTOR: CapabilityDescriptor = 0x0801_0000_0000_0000;
// Alpha initially binds the common Native notification before first entry.
// Record that binding even before a component explicitly selects an alias.
static BOUND_NOTIFICATION: AtomicUsize = AtomicUsize::new(super::tls::process_slot_descriptor(
    crate::PROCESS_SLOT_NOTIFICATION,
));
static PENDING_NOTIFICATION: AtomicUsize = AtomicUsize::new(0);

pub fn bind_current_thread_notification(
    notification_descriptor: CapabilityDescriptor,
) -> Result<(), RequestError> {
    init_ipc_tls()?;
    let config = a9n_abi::capability_call::process_control_block::ConfigurationInfo::new(
        false, // address_space
        false, // root_node
        false, // frame_ipc_buffer
        true,  // notification_port
        false, // ipc_port_resolver
        false, // instruction_pointer
        false, // stack_pointer
        false, // thread_local_base
        false, // priority
        false, // affinity
        false, // use_fpu
    );

    a9n_abi::arch::process_control_block::configure(
        SELF_PCB_DESCRIPTOR,
        config,
        0,
        0,
        0,
        notification_descriptor,
        0,
        0,
        0,
        0,
        0,
        0,
        false,
    )
    .map_err(map_capability_error)?;

    PENDING_NOTIFICATION.store(0, Ordering::Release);
    BOUND_NOTIFICATION.store(notification_descriptor, Ordering::Release);
    Ok(())
}

/// Flat Native root slot currently used by the thread's bound Notification.
/// Use this for both notification grants and waits: two slot aliases of the
/// same object are not interchangeable in the runtime's deferred-badge cache.
pub fn bound_notification_slot() -> Result<Word, RequestError> {
    let descriptor = BOUND_NOTIFICATION.load(Ordering::Acquire);
    if descriptor == 0 {
        return Ok(crate::PROCESS_SLOT_NOTIFICATION);
    }
    let slot = (descriptor >> 48) & 0xff;
    if super::tls::process_slot_descriptor(slot) != descriptor {
        return Err(RequestError::InvalidArgument);
    }
    Ok(slot)
}

pub fn notification_wait(
    notification_descriptor: CapabilityDescriptor,
) -> Result<Word, RequestError> {
    if let Some(identifier) = take_interrupted_notification(notification_descriptor) {
        return Ok(identifier);
    }
    notification_wait_zeroed(notification_descriptor).map_err(map_capability_error)
}

pub fn notification_poll(
    notification_descriptor: CapabilityDescriptor,
) -> Result<Word, RequestError> {
    if let Some(identifier) = take_interrupted_notification(notification_descriptor) {
        return Ok(identifier);
    }
    notification_poll_zeroed(notification_descriptor).map_err(map_capability_error)
}

/// Defer a consumed bound-notification badge to the next IPC/event-loop wait.
/// Call only after leaving the selective wait; replaying it inside that wait
/// would repeatedly consume the same badge instead of waiting for hardware.
pub fn preserve_interrupted_notification(identifier: Word) {
    if identifier != 0 {
        PENDING_NOTIFICATION.fetch_or(identifier, Ordering::AcqRel);
    }
}

fn take_interrupted_notification(notification_descriptor: CapabilityDescriptor) -> Option<Word> {
    if BOUND_NOTIFICATION.load(Ordering::Acquire) != notification_descriptor {
        return None;
    }
    take_pending_notification()
}

pub(super) fn take_pending_notification() -> Option<Word> {
    // The usual receive path needs only a load, not a read-modify-write.
    if PENDING_NOTIFICATION.load(Ordering::Acquire) == 0 {
        return None;
    }
    let identifier = PENDING_NOTIFICATION.swap(0, Ordering::AcqRel);
    (identifier != 0).then_some(identifier)
}

pub fn notification_notify(
    notification_descriptor: CapabilityDescriptor,
) -> Result<(), RequestError> {
    a9n_abi::arch::notification_port::notify(notification_descriptor).map_err(map_capability_error)
}

pub fn interrupt_ack(interrupt_descriptor: CapabilityDescriptor) -> Result<(), RequestError> {
    a9n_abi::arch::interrupt_port::ack(interrupt_descriptor).map_err(map_capability_error)
}

#[inline(always)]
fn notification_poll_zeroed(
    notification_descriptor: CapabilityDescriptor,
) -> Result<Word, CapabilityError> {
    a9n_abi::arch::notification_port::poll(notification_descriptor)
}

#[inline(always)]
fn notification_wait_zeroed(
    notification_descriptor: CapabilityDescriptor,
) -> Result<Word, CapabilityError> {
    a9n_abi::arch::notification_port::wait(notification_descriptor)
}
