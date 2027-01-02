#![no_std]
#![no_main]

use nanami_posix as posix;
use nanami_runtime::Word;

const SLOT_VFS_SERVICE: Word = 22;
const EXPECTED: &[u8] = b"POSIX inherited fd works";

#[panic_handler]
fn panic(_info: &core::panic::PanicInfo) -> ! {
    posix::posix_exit(125)
}

fn nanami_main() -> nanami_runtime::NanamiResult {
    nanami_runtime::ipc::init_ipc_tls()?;
    let context = posix::Posix::connect(SLOT_VFS_SERVICE, 0x1000)?;
    context.inherit_readonly()?;
    let (shm, _) = context.scratch();
    // FD 4 is an alias in the parent with FD_CLOEXEC set.
    if posix::posix_fcntl_getfd(&context, 4).is_ok() {
        posix::posix_exit(2);
    }
    let bytes = posix::posix_read(&context, 3, 0, EXPECTED.len())?;
    if bytes != EXPECTED.len() {
        posix::posix_exit(3);
    }
    if unsafe { core::slice::from_raw_parts(shm as *const u8, bytes) } != EXPECTED {
        posix::posix_exit(4);
    }
    posix::posix_exit(0)
}

nanami_runtime::nanami_entry!(nanami_main);
