//! Stream writes are bounded by shared memory, not the wire MSS. Native TCP
//! segments the request and owns admission; a completed prefix is never retried.
use super::{Word, EAGAIN, EINVAL, EIO};

fn partial(done: Word, error: i32) -> Result<Word, i32> {
    if done != 0 {
        return Ok(done);
    }
    Err(error)
}

pub(super) fn send(
    bytes: Word,
    capacity: Word,
    mut transfer: impl FnMut(Word, Word) -> Result<Word, i32>,
) -> Result<Word, i32> {
    if capacity == 0 && bytes != 0 {
        return Err(EINVAL);
    }
    let mut done = 0;
    while done < bytes {
        let chunk = (bytes - done).min(capacity);
        let sent = match transfer(done, chunk) {
            Ok(0) => return partial(done, EAGAIN),
            Ok(sent) if sent <= chunk => sent,
            Ok(_) => return partial(done, EIO),
            Err(error) => return partial(done, error),
        };
        done += sent;
        if sent < chunk {
            break;
        }
    }
    Ok(done)
}
