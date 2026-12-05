//! Production generator/collector and syscall adapter, with injected failures.
#![allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/common/random.rs"]
pub mod generator;
mod common { pub use crate::generator as random; }
type Word = usize;
const EINVAL: i32 = 22;
const EFAULT: i32 = 14;
const EAGAIN: i32 = 11;
const ENOSYS: i32 = 38;
const EIO: i32 = 5;
const LINUX_PROT_WRITE: Word = 2;

struct Random {
    calls: usize,
    error: Option<generator::Error>,
}
impl Random {
    fn fill(&mut self, output: &mut [u8]) -> Result<(), generator::Error> {
        self.calls += 1;
        if let Some(error) = self.error {
            return Err(error);
        }
        output.fill(self.calls as u8);
        Ok(())
    }
}
struct Runtime {
    random: Random,
    output: std::cell::RefCell<Vec<u8>>,
    writable: bool,
    copy_error: bool,
}
impl Runtime {
    fn memory_access_allowed(&self, _: Word, buffer: Word, bytes: Word, rights: Word) -> bool {
        self.writable && buffer != 0 && buffer.checked_add(bytes).is_some() && rights == LINUX_PROT_WRITE
    }
}
fn copyout_owned(runtime: &Runtime, _: Word, _: Word, bytes: &[u8]) -> Result<(), i32> {
    if runtime.copy_error {
        return Err(EFAULT);
    }
    *runtime.output.borrow_mut() = bytes.to_vec();
    Ok(())
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/random.rs"]
mod syscall;
fn runtime() -> Runtime {
    Runtime { random: Random { calls: 0, error: None }, output: Default::default(),
        writable: true, copy_error: false }
}

#[test]
fn flags_empty_requests_and_bad_pointers_do_not_consume_randomness() {
    let mut r = runtime();
    for flags in [8, 16, usize::MAX, 6, 7] {
        assert_eq!(syscall::getrandom(&mut r, 1, 4096, 8, flags), Err(EINVAL));
    }
    assert_eq!(syscall::getrandom(&mut r, 1, 0, 0, 0), Ok(0));
    assert_eq!(syscall::getrandom(&mut r, 1, 0, 1, 0), Err(EFAULT));
    r.writable = false;
    assert_eq!(syscall::getrandom(&mut r, 1, 4096, 8, 0), Err(EFAULT));
    assert_eq!(r.random.calls, 0);
    assert!(r.output.borrow().is_empty());
}

#[test]
fn small_requests_are_complete_and_large_requests_have_bounded_copyout() {
    let mut r = runtime();
    for flags in [0, 1, 2, 3, 4, 5] {
        assert_eq!(syscall::getrandom(&mut r, 1, 4096, 8, flags), Ok(8));
        assert_eq!(r.output.borrow().len(), 8);
    }
    assert_eq!(syscall::getrandom(&mut r, 1, 4096, 256, 0), Ok(256));
    assert_eq!(syscall::getrandom(&mut r, 1, 4096, usize::MAX, 0), Ok(256));
    assert_eq!(r.output.borrow().len(), 256);
    r.copy_error = true;
    assert_eq!(syscall::getrandom(&mut r, 1, 4096, 8, 0), Err(EFAULT));
}

#[test]
fn hardware_failures_are_explicit_and_never_copy_placeholder_bytes() {
    let mut r = runtime();
    for (error, flags, expected) in [(generator::Error::Unsupported, 0, ENOSYS),
        (generator::Error::Unavailable, 1, EAGAIN), (generator::Error::Unavailable, 0, EIO)]
    {
        r.random.error = Some(error);
        assert_eq!(syscall::getrandom(&mut r, 1, 4096, 16, flags), Err(expected));
        assert!(r.output.borrow().is_empty());
    }
}
