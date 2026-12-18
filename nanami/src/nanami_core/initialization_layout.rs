//! Shared sizing for the initialization window and bootstrap VM tracker.
const SMALL: bool = match option_env!("NANAMI_SMALL_INIT_WINDOW") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => false,
};
pub(crate) const LARGE: bool = match option_env!("NANAMI_LARGE_INIT_WINDOW") {
    Some(value) => !SMALL && value.len() == 1 && value.as_bytes()[0] == b'1',
    None => false,
};
pub(crate) const PAGES: usize = if SMALL { 2048 } else if LARGE { 16384 } else { 4096 };
