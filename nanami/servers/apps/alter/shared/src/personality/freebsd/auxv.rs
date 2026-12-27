//! FreeBSD amd64 ELF entries after the common SVR4 tags (sys/elf_common.h).
//! In particular 16, 17 and 25 have different meanings on Linux.
use nanami_runtime::Word;

pub(crate) const OSRELDATE: u32 = 1_400_000;
pub(crate) const NCPUS: u32 = 1; // Same virtual CPU set as cpuset_getaffinity.
pub(crate) const PAGE_SIZE: Word = 4096;
pub(crate) const PAIRS: usize = 14;

pub(crate) fn entries(
    exec_path: Word,
    canary: Word,
    canary_len: Word,
    page_sizes: Word,
    argc: Word,
    envc: Word,
    sp: Word,
    stack_top: Word,
    stack_bytes: Word,
) -> [(Word, Word); PAIRS] {
    let argv = sp + size_of::<Word>();
    let envv = argv + (argc + 1) * size_of::<Word>();
    [
        (15, exec_path),             // AT_EXECPATH
        (16, canary),                // AT_CANARY
        (17, canary_len),            // AT_CANARYLEN
        (18, OSRELDATE as Word),     // AT_OSRELDATE
        (19, NCPUS as Word),         // AT_NCPUS
        (20, page_sizes),            // AT_PAGESIZES
        (21, size_of::<Word>()),     // AT_PAGESIZESLEN in bytes
        (23, 3),                     // AT_STACKPROT, read/write
        (28, argc),                  // AT_ARGC
        (29, argv),                  // AT_ARGV
        (30, envc),                  // AT_ENVC
        (31, envv),                  // AT_ENVV
        (35, stack_top),             // AT_USRSTACKBASE
        (36, stack_bytes),           // AT_USRSTACKLIM
    ]
}
