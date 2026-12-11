//! Two-party positioned-read delegation. Calls transfer descriptors only;
//! payload stays in the provider's shared window until the controller drains it.
use super::constants::*;
use crate::{call_port, RequestError, Word, OS_RESPONSE_OK};
use a9n_abi::CapabilityDescriptor;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadChannel {
    token: Word,
    bytes: Word,
}

impl ReadChannel {
    pub const fn from_wire(token: Word, bytes: Word) -> Option<Self> {
        if token == 0
            || bytes < VFS_READ_CHANNEL_MIN_BYTES
            || bytes > VFS_READ_CHANNEL_MAX_BYTES
            || bytes & 4095 != 0
        {
            return None;
        }
        Some(Self { token, bytes })
    }

    pub const fn token(self) -> Word {
        self.token
    }
    pub const fn bytes(self) -> Word {
        self.bytes
    }
}

fn check_status(status: Word) -> Result<(), RequestError> {
    if status != OS_RESPONSE_OK {
        return Err(RequestError::Status(status));
    }
    Ok(())
}

pub fn vfs_read_channel_open(
    port: CapabilityDescriptor,
    controller: Word,
    bytes: Word,
) -> Result<ReadChannel, RequestError> {
    if controller == 0 || ReadChannel::from_wire(1, bytes).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    let (status, token, actual) = call_port(
        port,
        VFS_REQUEST_READ_CHANNEL_OPEN,
        controller,
        bytes,
        0,
        0,
        3,
    )?;
    check_status(status)?;
    if actual != bytes {
        return Err(RequestError::Protocol);
    }
    ReadChannel::from_wire(token, actual).ok_or(RequestError::Protocol)
}

/// Call only for a worker created by this controller. This explicit consent
/// permits positioned use of its current readonly grants, not cursor writes.
/// Malformed/uncertain replies can have mapped a view: do not retry blindly.
pub fn vfs_read_channel_accept(
    port: CapabilityDescriptor,
    channel: ReadChannel,
) -> Result<Word, RequestError> {
    let (status, view, bytes) = call_port(
        port,
        VFS_REQUEST_READ_CHANNEL_ACCEPT,
        channel.token,
        channel.bytes,
        0,
        0,
        3,
    )?;
    check_status(status)?;
    if bytes != channel.bytes || view == 0 || view & 4095 != 0 || view.checked_add(bytes).is_none()
    {
        return Err(RequestError::Protocol);
    }
    Ok(view)
}

pub fn vfs_read_channel_read(
    port: CapabilityDescriptor,
    channel: ReadChannel,
    grant: Word,
    offset: Word,
    bytes: Word,
    output: Word,
) -> Result<(Word, Word), RequestError> {
    if grant == 0
        || bytes > VFS_DELEGATE_VALUE_MASK
        || output > VFS_DELEGATE_VALUE_MASK
        || output
            .checked_add(bytes)
            .is_none_or(|end| end > channel.bytes)
        || offset > isize::MAX as Word
        || offset
            .checked_add(bytes)
            .is_none_or(|end| end > isize::MAX as Word)
    {
        return Err(RequestError::InvalidArgument);
    }
    let destination = (output << VFS_DELEGATE_ID_SHIFT) | bytes;
    let (status, read, identity) = call_port(
        port,
        VFS_REQUEST_READ_CHANNEL_READ,
        channel.token,
        grant,
        offset,
        destination,
        5,
    )?;
    check_status(status)?;
    if read > bytes {
        return Err(RequestError::Protocol);
    }
    Ok((read, identity))
}

/// Fence earlier reads and rotate the token before reusing this same view.
/// On any uncertain reply retain/quarantine the view; never replay RESET.
pub fn vfs_read_channel_reset(
    port: CapabilityDescriptor,
    channel: ReadChannel,
    view: Word,
) -> Result<ReadChannel, RequestError> {
    if view == 0 || view & 4095 != 0 || view.checked_add(channel.bytes).is_none() {
        return Err(RequestError::InvalidArgument);
    }
    let (status, token, same_view) = call_port(
        port,
        VFS_REQUEST_READ_CHANNEL_RESET,
        channel.token,
        0,
        0,
        0,
        2,
    )?;
    check_status(status)?;
    if token == channel.token || same_view != view {
        return Err(RequestError::Protocol);
    }
    ReadChannel::from_wire(token, channel.bytes).ok_or(RequestError::Protocol)
}

/// Revokes the channel and drops the provider reference. The controller must
/// retire its own view after draining work; this call does not unmap that alias.
pub fn vfs_read_channel_close(
    port: CapabilityDescriptor,
    channel: ReadChannel,
) -> Result<(), RequestError> {
    let (status, first, second) = call_port(
        port,
        VFS_REQUEST_READ_CHANNEL_CLOSE,
        channel.token,
        0,
        0,
        0,
        2,
    )?;
    check_status(status)?;
    if first != 0 || second != 0 {
        return Err(RequestError::Protocol);
    }
    Ok(())
}
