use super::*;
use crate::channel_effects::{self, EFFECTS};

fn channel() -> ReadChannel {
    ReadChannel::from_wire(0x100000001, 4096).unwrap()
}
fn reply(value: Result<(Word, Word, Word), RequestError>) {
    EFFECTS.with_borrow_mut(|effects| effects.wire_reply = value);
}

#[test]
fn channel_client_open_and_accept_validate_complete_replies() {
    channel_effects::reset();
    reply(Ok((OS_RESPONSE_OK, channel().token(), 4096)));
    assert_eq!(vfs_read_channel_open(8, 16, 4096), Ok(channel()));
    EFFECTS.with_borrow(|effects| {
        assert_eq!(
            effects.wire_calls,
            [(8, VFS_REQUEST_READ_CHANNEL_OPEN, [16, 4096, 0, 0], 3)]
        )
    });
    for (token, bytes) in [(0, 4096), (1, 0), (1, 4097), (1, 8192)] {
        reply(Ok((OS_RESPONSE_OK, token, bytes)));
        assert_eq!(
            vfs_read_channel_open(8, 16, 4096),
            Err(RequestError::Protocol)
        );
    }
    for (view, bytes) in [
        (0, 4096),
        (1, 4096),
        (4096, 8192),
        (Word::MAX & !4095, 4096),
    ] {
        reply(Ok((OS_RESPONSE_OK, view, bytes)));
        assert_eq!(
            vfs_read_channel_accept(8, channel()),
            Err(RequestError::Protocol)
        );
    }
    reply(Ok((OS_RESPONSE_OK, 0x10000, 4096)));
    assert_eq!(vfs_read_channel_accept(8, channel()), Ok(0x10000));
}

#[test]
fn channel_client_read_encodes_position_and_output_without_payload_copies() {
    channel_effects::reset();
    reply(Ok((OS_RESPONSE_OK, 17, 0x900000007)));
    assert_eq!(
        vfs_read_channel_read(8, channel(), 59, 123, 31, 64),
        Ok((17, 0x900000007))
    );
    EFFECTS.with_borrow(|effects| {
        assert_eq!(
            effects.wire_calls,
            [(
                8,
                VFS_REQUEST_READ_CHANNEL_READ,
                [channel().token(), 59, 123, (64 << 32) | 31],
                5
            )]
        )
    });
    reply(Ok((OS_RESPONSE_OK, 32, 7)));
    assert_eq!(
        vfs_read_channel_read(8, channel(), 59, 123, 31, 64),
        Err(RequestError::Protocol)
    );
    reply(Ok((OS_RESPONSE_OK, 0, 7)));
    assert_eq!(
        vfs_read_channel_read(8, channel(), 59, 999, 1, 0),
        Ok((0, 7))
    );
}

#[test]
fn channel_client_rejects_bad_input_without_issuing_ipc() {
    channel_effects::reset();
    for (controller, bytes) in [
        (0, 4096),
        (16, 0),
        (16, 4097),
        (16, VFS_READ_CHANNEL_MAX_BYTES + 4096),
    ] {
        assert_eq!(
            vfs_read_channel_open(8, controller, bytes),
            Err(RequestError::InvalidArgument)
        );
    }
    for (grant, offset, bytes, output) in [
        (0, 0, 1, 0),
        (59, Word::MAX, 1, 0),
        (59, isize::MAX as Word, 1, 0),
        (59, 0, 4097, 0),
        (59, 0, 1, 4096),
    ] {
        assert_eq!(
            vfs_read_channel_read(8, channel(), grant, offset, bytes, output),
            Err(RequestError::InvalidArgument)
        );
    }
    assert_eq!(
        vfs_read_channel_reset(8, channel(), 1),
        Err(RequestError::InvalidArgument)
    );
    EFFECTS.with_borrow(|effects| assert!(effects.wire_calls.is_empty()));
}

#[test]
fn channel_client_reset_checks_generation_and_view_and_never_replays_uncertain_calls() {
    channel_effects::reset();
    let fresh = channel().token() + (1 << 32);
    for (token, view) in [(0, 0x10000), (channel().token(), 0x10000), (fresh, 0x20000)] {
        reply(Ok((OS_RESPONSE_OK, token, view)));
        assert_eq!(
            vfs_read_channel_reset(8, channel(), 0x10000),
            Err(RequestError::Protocol)
        );
    }
    reply(Ok((OS_RESPONSE_OK, fresh, 0x10000)));
    assert_eq!(
        vfs_read_channel_reset(8, channel(), 0x10000),
        ReadChannel::from_wire(fresh, 4096).ok_or(RequestError::Protocol)
    );
    EFFECTS.with_borrow_mut(|effects| effects.wire_calls.clear());
    reply(Err(RequestError::Transport));
    assert_eq!(
        vfs_read_channel_reset(8, channel(), 0x10000),
        Err(RequestError::Transport)
    );
    EFFECTS.with_borrow(|effects| assert_eq!(effects.wire_calls.len(), 1));
}

#[test]
fn channel_client_close_propagates_failures_and_checks_empty_acknowledgement() {
    channel_effects::reset();
    reply(Ok((OS_RESPONSE_OK, 0, 0)));
    assert_eq!(vfs_read_channel_close(8, channel()), Ok(()));
    for (first, second) in [(1, 0), (0, 1)] {
        reply(Ok((OS_RESPONSE_OK, first, second)));
        assert_eq!(
            vfs_read_channel_close(8, channel()),
            Err(RequestError::Protocol)
        );
    }
    reply(Ok((OS_RESPONSE_PERMISSION_DENIED, 0, 0)));
    assert_eq!(
        vfs_read_channel_close(8, channel()),
        Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED))
    );
    reply(Err(RequestError::Transport));
    assert_eq!(
        vfs_read_channel_close(8, channel()),
        Err(RequestError::Transport)
    );
}
