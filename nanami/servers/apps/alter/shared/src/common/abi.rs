use nanami_runtime::Word;

// On a secondary CPU the VM worker remains bound throughout the
// desktop session, including while both DRM nodes are open.
pub const SLOT_VM_WORKER: Word = 13;
pub const SLOT_GPU_RING_WAKE: Word = 14;
pub const SLOT_AUDIO_SERVICE: Word = 15;
pub const SLOT_GRAPHICS_WORKER_BASE: Word = 16; // Four sessions, 16..19.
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
// 34..37 are the deferred mmap and queued file I/O aliases.
pub const SLOT_DISPLAY_SERVICE: Word = 38;
pub const SLOT_GPU_SERVICE: Word = 39;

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
// Control clients are distinct from guest processes and pthreads.
pub const ALTER_CONTROL_CLIENT_MAX: usize = 128;
// Keep the original flat PCB range. A busy supervisor can also create
// raw children in its own dedicated second-level node.
pub const ALTER_MANAGED_PCB_SLOT_BASE: Word = 40;
pub const ALTER_FLAT_PCB_COUNT: usize =
    nanami_uapi::os::TASK_PCB_DIRECTORY_SLOT - ALTER_MANAGED_PCB_SLOT_BASE;
pub const ALTER_MANAGED_PROCESS_MAX: usize =
    ALTER_FLAT_PCB_COUNT + nanami_uapi::os::TASK_PCB_DIRECTORY_SIZE;
pub const ALTER_IMAGE_NAME_MAX: usize = 24;
pub const ALTER_LAUNCH_MAX_ARGS: usize = 64;
pub const ALTER_LAUNCH_MAX_ENVS: usize = 64;

pub const A9N_FAULT_INVALID_KERNEL_CALL: Word = 5;
