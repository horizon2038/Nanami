//! Select a primary VFS window. The caller also treats any client with a
//! pending transfer as live until the final store to its data window.
use super::*;

pub(super) fn select(
    sessions: &[ClientSession],
    pid: Word,
    mut alive: impl FnMut(Word) -> Result<bool, RequestError>,
) -> Option<usize> {
    if pid == 0 { return None; }
    if let Some(index) = sessions.iter().position(|s| s.active && s.pid == pid) {
        return Some(index);
    }
    if let Some(index) = sessions.iter().position(|s| !s.active) {
        return Some(index);
    }
    // Only ask Alpha on table pressure. A failed probe is not evidence of exit.
    sessions.iter().position(|s| alive(s.pid) == Ok(false))
}
