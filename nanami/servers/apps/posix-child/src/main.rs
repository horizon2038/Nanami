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
    // This path now names a different file. The parent's description
    // holds an exclusive lock until it sees our one-byte marker.
    const PATH: &[u8] = b"/posix-inherit.txt";
    unsafe { core::ptr::copy_nonoverlapping(PATH.as_ptr(), shm as *mut u8, PATH.len()) };
    let fd = posix::posix_open(&context, 0, PATH.len(), posix::POSIX_O_WRITABLE)?;
    // Every new child owns a direct window. Repeated posixtest runs
    // must recycle both this window and the primary VFS session.
    let (marker, _) = context.attach_direct_io(4096)?;
    unsafe { (marker as *mut u8).write(1); }
    if posix::posix_flock(&context, fd, posix::POSIX_FLOCK_SHARED, true)?
        || posix::posix_write_direct(&context, fd, 0, 1)? != 1
    {
        posix::posix_exit(5);
    }
    let port = nanami_runtime::ipc::process_slot_descriptor(nanami_runtime::PROCESS_SLOT_NOTIFICATION);
    if nanami_runtime::ipc::notification_wait(port)? & posix::POSIX_FLOCK_NOTIFICATION == 0
        || !posix::posix_flock(&context, fd, posix::POSIX_FLOCK_SHARED, false)?
    {
        posix::posix_exit(6);
    }
    posix::posix_close(&context, fd)?;
    posix::posix_exit(0)
}

nanami_runtime::nanami_entry!(nanami_main);
