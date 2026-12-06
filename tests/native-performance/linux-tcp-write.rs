type Word = usize;
const EAGAIN: i32 = 11;
const EINVAL: i32 = 22;
const EIO: i32 = 5;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/tcp_write.rs"]
mod production;

#[test]
fn a_tls_record_is_one_native_request_not_twelve_mss_requests() {
    let mut calls = Vec::new();
    assert_eq!(
        production::send(16384, 65536, |offset, bytes| {
            calls.push((offset, bytes));
            Ok(bytes)
        }),
        Ok(16384)
    );
    assert_eq!(calls, [(0, 16384)]);
}

#[test]
fn every_error_after_a_completed_prefix_returns_that_prefix() {
    for error in [EAGAIN, 14, EIO, 107] {
        for completed in 0..4 {
            let mut calls = Vec::new();
            let result = production::send(32768, 4096, |offset, bytes| {
                calls.push((offset, bytes));
                if offset == completed * 4096 {
                    return Err(error);
                }
                Ok(bytes)
            });
            let expected = if completed == 0 {
                Err(error)
            } else {
                Ok(completed * 4096)
            };
            assert_eq!(result, expected);
            assert_eq!(calls.len(), completed + 1);
        }
    }
}

#[test]
fn admission_short_writes_and_zero_progress_never_repeat_accepted_bytes() {
    let mut calls = 0;
    assert_eq!(
        production::send(65536, 65536, |_, _| {
            calls += 1;
            Ok(46720)
        }),
        Ok(46720)
    );
    assert_eq!(calls, 1);
    for malformed in [0, 4097] {
        for prefix in [0, 4096] {
            let result = production::send(8192, 4096, |offset, bytes| {
                if offset == prefix {
                    return Ok(malformed);
                }
                Ok(bytes)
            });
            let expected = if prefix != 0 {
                Ok(prefix)
            } else if malformed == 0 {
                Err(EAGAIN)
            } else {
                Err(EIO)
            };
            assert_eq!(result, expected);
        }
    }
    assert_eq!(production::send(0, 0, |_, _| unreachable!()), Ok(0));
    assert_eq!(production::send(1, 0, |_, _| unreachable!()), Err(EINVAL));
}
