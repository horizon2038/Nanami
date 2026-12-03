pub use nanami_uapi::gfx::*;

use a9n_abi::CapabilityDescriptor;

use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};

pub mod display;
pub mod honoka;

pub fn display_service_profile(port: Word, operation: Word) -> Result<(Word, Word), RequestError> {
    let (status, first, second) = call_port(
        port, DISPLAY_SERVICE_REQUEST_PROFILE, operation, 0, 0, 0, 2,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((first, second))
}

pub fn display_service_get_capabilities(
    display_service_port: CapabilityDescriptor,
) -> Result<Word, RequestError> {
    let (status, capabilities, _) = call_port(
        display_service_port,
        DISPLAY_SERVICE_REQUEST_GET_CAPABILITIES,
        0,
        0,
        0,
        0,
        1,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(capabilities)
}

pub fn display_service_get_screen_info(
    display_service_port: CapabilityDescriptor,
) -> Result<(Word, Word), RequestError> {
    let (status, detail0, detail1) = call_port(
        display_service_port,
        DISPLAY_SERVICE_REQUEST_GET_SCREEN_INFO,
        0,
        0,
        0,
        0,
        1,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((detail0, detail1))
}

pub fn display_service_prepare_shared_framebuffer(
    display_service_port: CapabilityDescriptor,
) -> Result<(Word, Word), RequestError> {
    let (status, detail0, detail1) = call_port(
        display_service_port,
        DISPLAY_SERVICE_REQUEST_PREPARE_SHARED_FRAMEBUFFER,
        0,
        0,
        0,
        0,
        1,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok((detail0, detail1))
}

pub fn display_service_present(
    display_service_port: CapabilityDescriptor,
    x: Word,
    y: Word,
    width: Word,
    height: Word,
) -> Result<(), RequestError> {
    let position = (x & 0xffff_ffff) | ((y & 0xffff_ffff) << 32);
    let size = (width & 0xffff_ffff) | ((height & 0xffff_ffff) << 32);
    let (status, _, _) = call_port(
        display_service_port,
        DISPLAY_SERVICE_REQUEST_PRESENT,
        position,
        size,
        0,
        0,
        3,
    )?;
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}
