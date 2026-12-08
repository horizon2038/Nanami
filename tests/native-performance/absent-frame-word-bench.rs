//! Standalone non-cfg(test) VM-metadata comparison. Excludes guest/IPC/TLB work.
#![allow(dead_code)]
extern crate alloc;
extern crate self as nun;
pub type CapabilityDescriptor = usize;
#[path = "../../nanami/src/nanami_utils/avl.rs"]
pub mod avl;
#[path = "../../nanami/src/nanami_utils/static_avl.rs"]
pub mod static_avl;
mod nanami_utils {
    pub use crate::{avl, static_avl};
}
#[path = "../../nanami/src/nanami_core/vm_space.rs"]
#[allow(unused_imports)]
mod vm_space;
use vm_space::{VmSpace, FRAME_WORD_BYTES, FRAME_WORD_PAGES};

fn main() {
    const BASE: usize = 0x10000000;
    for words in [16, 256] {
        for (sample, batch) in [false, true, true, false, true, false, false, true].into_iter().enumerate() {
            let mut vm = VmSpace::new();
            for word in 0..words {
                let frames = core::array::from_fn(|page| word * FRAME_WORD_PAGES + page + 1);
                vm.record_immutable_source_frame_word(BASE + word * FRAME_WORD_BYTES, &frames).unwrap();
            }
            let before = std::time::Instant::now();
            if batch {
                for word in (0..words).rev() {
                    assert!(vm.try_forget_absent_frame_word(BASE + word * FRAME_WORD_BYTES));
                }
            } else {
                for page in (0..words * FRAME_WORD_PAGES).rev() {
                    let va = BASE + page * 4096;
                    assert!(!vm.frame_may_be_present(va));
                    vm.forget_frame(va);
                }
            }
            let ns = before.elapsed().as_nanos();
            assert!(!vm.has_backed_pages(BASE, BASE + words * FRAME_WORD_BYTES));
            assert!(!vm.private_page_shared(BASE));
            assert_eq!(vm.permissions(BASE), 7);
            std::hint::black_box(&vm);
            println!("ABSENT-WORD-BENCH pages={} sample={} batch={} elapsed-ns={}",
                words * FRAME_WORD_PAGES, sample, batch, ns);
        }
    }
}
