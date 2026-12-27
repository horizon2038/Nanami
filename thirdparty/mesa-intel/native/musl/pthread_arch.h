/* This isolated driver process has one execution thread. Preserve A9N's
 * IPC pointer in FS. Do not use this libc in a multithreaded address space. */
extern uintptr_t nn_thread_pointer;
static inline uintptr_t __get_tp(void) { return nn_thread_pointer; }
#define MC_PC gregs[REG_RIP]
