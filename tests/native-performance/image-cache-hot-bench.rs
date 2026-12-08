#![allow(dead_code)]
extern crate self as nanami_runtime;
pub type Word = usize;
mod arch { pub const ELF_MACHINE: u16 = 62; }
#[path = "../../nanami/servers/apps/alter/shared/src/common/elf.rs"]
mod elf;
#[path = "../../nanami/servers/apps/alter/shared/src/common/image_cache.rs"]
mod image_cache;
use std::hint::black_box;
use std::time::Instant;
fn main() {
    let mut bytes = [0; 120];
    bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
    for (start, value, count) in [(16,3u64,2), (18,62,2), (32,64,8), (54,56,2),
        (56,1,2), (64,1,4), (68,5,4), (96,524288,8), (104,524288,8)] {
        bytes[start..start+count].copy_from_slice(&value.to_le_bytes()[..count]);
    }
    let metadata = elf::parse_elf64_header(&bytes).unwrap();
    let mut cache = image_cache::ImageCache::new();
    for slot in 0..image_cache::ENTRIES {
        cache.insert(slot, (1 << 32) | slot, 0x400000000 + slot * 0x200000,
            524288, 524288, Some(metadata));
    }
    println!("record={} cache={} metadata={}", core::mem::size_of::<image_cache::CachedImage>(),
        core::mem::size_of::<image_cache::ImageCache>(), core::mem::size_of::<elf::ElfMetadata>());
    for round in 0..5 {
        let start = Instant::now();
        for step in 0..1_000_000 {
            let slot = black_box(step * 37 % image_cache::ENTRIES);
            black_box(cache.get(black_box((1 << 32) | slot), black_box(524288)).unwrap().address);
        }
        println!("round={round} lookup_ns={}", start.elapsed().as_nanos());
        let start = Instant::now();
        for step in 0..200_000 {
            let slot = black_box(step * 37 % image_cache::ENTRIES);
            black_box(cache.get((1 << 32) | slot, 524288));
            black_box(cache.mapping_replacement(black_box(524288), true, black_box(7 << 32 | 999)));
        }
        println!("round={round} replacement_ns={}", start.elapsed().as_nanos());
        let start = Instant::now();
        for step in 0..1_000_000 {
            let slot = black_box(step * 37 % image_cache::ENTRIES);
            black_box(cache.elf_snapshot_prefix(black_box(0x400000000 + slot * 0x200000), black_box(524288)));
        }
        println!("round={round} prefix_ns={}", start.elapsed().as_nanos());
    }
}
