//! Alpha calls used by the common provider. Hardware sequencing tests never
//! create system RAM resources, so unexpected use fails the test.
use crate::{RequestError, Word};
pub fn request_memory_create(_: Word) -> Result<Word, RequestError> {
    panic!("unexpected system RAM allocation")
}
pub fn request_notification_port_copy(
    _: Word,
    _: Word,
    _: Word,
    _: Word,
) -> Result<(), RequestError> {
    panic!("unexpected timeline subscription")
}
pub mod ipc {
    use super::*;
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn notification_notify(_: Word) -> Result<(), RequestError> {
        panic!("unexpected timeline signal")
    }
}
