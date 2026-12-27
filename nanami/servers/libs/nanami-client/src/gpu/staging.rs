//! Opt-in coherent Vulkan staging. The issuing GPU service maps pages
//! directly into the named consumer. The publisher never sees these VAs.
use super::{request, venus as api, RequestError, Word};
use core::sync::atomic::{AtomicU64, Ordering};

const PAGE: Word = 4096;

/// Accept a single allocation and copy the complete address directory.
///
/// # Safety
/// The port must be the trusted GPU service. After successful import,
/// synchronize all accesses with the producer and stop using the entire
/// allocation before calling release.
pub unsafe fn import(
    port: Word,
    handle: Word,
    owner: Word,
    pages: &mut [Word],
) -> Result<(), RequestError> {
    if handle == 0 || owner == 0 || pages.is_empty() || pages.len() > PAGE / 8 {
        return Err(RequestError::InvalidArgument);
    }
    let (directory, count) = request(
        port,
        api::REQUEST,
        [api::IMPORT, handle, owner, pages.len() * PAGE],
        5,
    )?;
    let valid = |page: Word| page != 0 && page % PAGE == 0 && page.checked_add(PAGE).is_some();
    let result = (|| {
        if !valid(directory) {
            return Err(RequestError::Protocol);
        }
        let mut accepted = 0;
        if count == pages.len() {
            for i in 0..count {
                let slot = &*(directory as *const AtomicU64).add(i);
                let address = slot.load(Ordering::Acquire) as Word;
                if !valid(address) || address == directory || pages[..i].contains(&address) {
                    break;
                }
                pages[i] = address;
                accepted += 1;
            }
        }
        nanami_runtime::request_mapping_release(directory, PAGE)?;
        if accepted != pages.len() {
            return Err(RequestError::Protocol);
        }
        Ok(())
    })();
    if result.is_err() {
        pages.fill(0);
        let _ = release(port, handle);
    }
    result
}

pub fn release(port: Word, handle: Word) -> Result<(), RequestError> {
    request(port, api::REQUEST, [api::RELEASE, handle, 0, 0], 5)?;
    Ok(())
}
