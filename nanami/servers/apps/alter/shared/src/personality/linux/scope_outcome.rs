//! Linux dispatch outcomes, not final completion of an asynchronously parked call.
use super::{EmulationAction, EAGAIN, EINTR};
use crate::common::scope_callers::Outcome;

pub(crate) fn outcome(action: EmulationAction) -> Outcome {
    match action {
        EmulationAction::Return(value) => {
            if value > 0 { Outcome::Positive }
            else if value == 0 { Outcome::Zero }
            else if value == -(EAGAIN as isize) { Outcome::Again }
            else if value == -(EINTR as isize) { Outcome::Interrupted }
            else { Outcome::Error }
        }
        EmulationAction::Park => Outcome::Park,
        EmulationAction::Resume => Outcome::Resume,
        EmulationAction::RestoreSignalFrame => Outcome::SignalReturn,
        EmulationAction::Exit(_) => Outcome::Exit,
        EmulationAction::Unsupported(_) => Outcome::Unsupported,
    }
}
