//! Persistent descriptor window for independent zeroed-page creation.
use super::{call_os_port, request_memory_create, RequestError, Word};
use core::sync::atomic::{fence, Ordering};
use nanami_uapi::os::*;

/// One factory per synchronous native server. Its window intentionally lasts
/// for the server lifetime, including after transport ambiguity. No Drop may
/// free memory to which a delayed provider might still write.
pub struct MemoryPageFactory {
    supported: Option<bool>,
    window: Word,
    cookie: Word,
    poisoned: bool,
}

impl MemoryPageFactory {
    pub const fn new() -> Self {
        Self { supported: None, window: 0, cookie: 0, poisoned: false }
    }

    /// `false` is the only permission for scalar fallback: an old provider's
    /// explicit unsupported reply to the read-only query. No failed mutation
    /// is ever replayed. On error `output` is unchanged.
    pub fn create(&mut self, output: &mut [Word]) -> Result<bool, RequestError> {
        if output.is_empty() || output.len() > OS_MEMORY_PAGES_MAX {
            return Err(RequestError::InvalidArgument);
        }
        if self.poisoned {
            return Err(RequestError::Protocol);
        }
        let result = self.create_inner(output);
        if result.is_err() {
            self.poisoned = true;
        }
        result
    }

    fn create_inner(&mut self, output: &mut [Word]) -> Result<bool, RequestError> {
        if self.supported.is_none() {
            let (status, magic, version) = call_os_port(OS_REQUEST_MEMORY_PAGES_CREATE, 0, 0, 0, 0, 5)?;
            self.supported = Some(match status {
                OS_RESPONSE_OK => {
                    if magic != OS_MEMORY_PAGES_MAGIC || version != OS_MEMORY_PAGES_VERSION {
                        return Err(RequestError::Protocol);
                    }
                    true
                }
                OS_RESPONSE_INVALID_ARGUMENT => false,
                _ => return Err(RequestError::Status(status)),
            });
        }
        if self.supported == Some(false) {
            return Ok(false);
        }
        if self.window == 0 {
            self.window = request_memory_create(4096)?;
        }
        self.cookie = self.cookie.checked_add(1).ok_or(RequestError::Protocol)?;
        for index in 0..output.len() {
            unsafe { core::ptr::write_volatile((self.window as *mut Word).add(index), 0); }
        }
        fence(Ordering::Release);
        let (status, count, cookie) = call_os_port(OS_REQUEST_MEMORY_PAGES_CREATE,
            self.window, output.len(), self.cookie, 0, 5)?;
        if status != OS_RESPONSE_OK {
            return Err(RequestError::Status(status));
        }
        if count != output.len() || cookie != self.cookie {
            return Err(RequestError::Protocol);
        }
        fence(Ordering::Acquire);
        let mut pages = [0; OS_MEMORY_PAGES_MAX];
        for index in 0..output.len() {
            let page = unsafe { core::ptr::read_volatile((self.window as *const Word).add(index)) };
            if page == 0 || page & 4095 != 0 || page.checked_add(4096).is_none()
                || page == self.window || pages[..index].contains(&page)
            {
                return Err(RequestError::Protocol);
            }
            pages[index] = page;
        }
        output.copy_from_slice(&pages[..output.len()]);
        Ok(true)
    }
}
