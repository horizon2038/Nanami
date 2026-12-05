use nanami_runtime::Word;

pub const SLOT_SERVICE_PORT: Word = 20;
pub const SLOT_POSIX_SERVICE: Word = 22;
pub const SLOT_TERMINAL_SERVICE: Word = 23;
pub const SLOT_NETWORK_SERVICE: Word = 24;
pub const SLOT_INPUT_SERVICE: Word = 25;
pub const SLOT_HONOKA_SERVICE: Word = 26;
pub const SLOT_HONOKA_PRESENT_NOTIFICATION_BASE: Word = 27;
pub const SLOT_TIMER_SERVICE: Word = 31;
pub const SLOT_RTC_SERVICE: Word = 32;
pub const SLOT_VFS_SERVICE: Word = 33;

pub const ALTER_REQUEST_CONTROL: Word = 0xb101;
pub const ALTER_REQUEST_LOAD_ELF: Word = 0xb102;
pub const ALTER_REQUEST_STATUS: Word = 0xb103;
pub const ALTER_REQUEST_SPAWN_INITRAMFS: Word = 0xb104;
pub const ALTER_REQUEST_SPAWN_LINUX: Word = 0xb105;
pub const ALTER_REQUEST_KILL: Word = 0xb106;
pub const ALTER_REQUEST_KILL_TERMINAL: Word = 0xb107;

pub const ALTER_CONTROL_ATTACH_SHARED_MEMORY: Word = 1;
pub const ALTER_LAUNCH_FLAG_STRACE: Word = 1 << 0;
pub const ALTER_LAUNCH_FLAG_DIAGNOSTICS: Word = 1 << 1;
pub const ALTER_LAUNCH_FLAG_GRAPHICS: Word = 1 << 2;
pub const ALTER_LAUNCH_FLAG_OS_FREEBSD: Word = 1 << 8;

pub const ALTER_DEFAULT_SHM_BYTES: Word = 0x10000;
// Dedicated file-population window. Control traffic and ordinary Linux I/O
// keep their existing 64-KiB quantum; large snapshots/mmap fill in fewer RPCs.
pub const ALTER_FILE_IO_BYTES: Word = 2 * 1024 * 1024;
// Linux readonly mmap admits larger DSO snapshots than the exec-cache limit.
// Keep libFOX/libstdc++ in one window so they use the sealed constructor too.
pub const ALTER_LINUX_FILE_IO_BYTES: Word = 4 * 1024 * 1024;
pub const ALTER_PATH_MAX: usize = 256;
pub const ALTER_IO_OFFSET: usize = 512;
// Shared by processes and pthreads, including desktop helpers and terminals.
pub const ALTER_MANAGED_PROCESS_MAX: usize = 128;
// FLTK's X11/Wayland/font dependency graph needs more than 128 protected VMAs.
// Metadata is allocated lazily on the heap, not in process snapshots or stacks.
pub const ALTER_PROCESS_MAPPING_MAX: usize = 512;
pub const ALTER_MANAGED_PCB_SLOT_BASE: Word = 40;
pub const ALTER_IMAGE_NAME_MAX: usize = 24;
pub const ALTER_LAUNCH_MAX_ARGS: usize = 64;
pub const ALTER_LAUNCH_MAX_ENVS: usize = 64;

pub const A9N_FAULT_INVALID_KERNEL_CALL: Word = 5;
