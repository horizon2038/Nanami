//! Production page filling against an independent zero-and-overlay model.
#![allow(dead_code)]
extern crate self as nun;
pub use a9n_abi::{CapabilityError, Word, TLS_BASE_OFFSET, BYTE_BITS};
use core::ptr;
const PAGE_SIZE: usize = 4096;
#[cfg(target_arch = "x86_64")]
const ELF_MACHINE: u16 = 0x3e;
#[cfg(target_arch = "aarch64")]
const ELF_MACHINE: u16 = 0xb7;
#[path = "../../nanami/src/nanami_core/elf_loader.rs"]
mod elf_loader;
use elf_loader::{ElfImage, LoadSegment};
use elf_loader::page::fill_image_page;
#[derive(Clone, Copy)]
enum ProcessLazyMappingKind<'image> { Zero, Image { image: &'image [u8], elf: ElfImage } }
fn max_usize(a: usize, b: usize) -> usize { a.max(b) }
fn min_usize(a: usize, b: usize) -> usize { a.min(b) }
#[path = "../../nanami/src/nanami_core/alpha/page_fill.rs"]
mod production;

fn oracle(image: &[u8], elf: ElfImage, page: usize, out: &mut [u8]) -> Result<(), CapabilityError> {
    out.fill(0);
    let end=page.checked_add(PAGE_SIZE).ok_or(CapabilityError::InvalidArgument)?;
    for s in &elf.segments[..elf.segment_count] {
        let limit=s.virtual_address.checked_add(s.memory_size).ok_or(CapabilityError::InvalidArgument)?;
        if s.memory_size==0 || page>=limit || end<=s.virtual_address { continue; }
        let file_end=s.virtual_address.checked_add(s.file_size).ok_or(CapabilityError::InvalidArgument)?;
        let first=page.max(s.virtual_address);let last=end.min(file_end);
        if first>=last { continue; }
        let src=s.offset.checked_add(first-s.virtual_address).ok_or(CapabilityError::InvalidArgument)?;
        let len=last-first;
        let source=image.get(src..src.checked_add(len).ok_or(CapabilityError::InvalidArgument)?)
            .ok_or(CapabilityError::InvalidArgument)?;
        for (i,byte) in source.iter().enumerate() { out[first-page+i]=*byte; }
    }
    if let Some(ipc)=elf.ipc_buffer_start {
        let slot=ipc+(TLS_BASE_OFFSET as usize)*BYTE_BITS;
        if slot>=page && slot+core::mem::size_of::<Word>()<=end {
            out[slot-page..slot-page+core::mem::size_of::<Word>()].copy_from_slice(&(ipc as Word).to_ne_bytes());
        }
    }
    Ok(())
}
fn compare(image: &'static [u8], segments: &[LoadSegment], page: usize, ipc: Option<usize>) {
    let mut elf=ElfImage::empty();elf.segment_count=segments.len();elf.segments[..segments.len()].copy_from_slice(segments);elf.ipc_buffer_start=ipc;
    let mut storage=vec![usize::from_ne_bytes([0xa5;core::mem::size_of::<usize>()]);PAGE_SIZE/core::mem::size_of::<usize>()+2];
    let sentinel=storage[0];let address=unsafe { storage.as_mut_ptr().add(1) } as usize;
    let actual=production::fill_lazy_page(&ProcessLazyMappingKind::Image {image,elf},page,address);
    let mut expected=vec![0x75;PAGE_SIZE];let result=oracle(image,elf,page,&mut expected);
    assert!(matches!((actual,result), (Ok(()),Ok(())) |
        (Err(CapabilityError::InvalidArgument),Err(CapabilityError::InvalidArgument))));
    assert_eq!(unsafe { core::slice::from_raw_parts(address as *const u8,PAGE_SIZE) },expected);
    assert_eq!(storage[0],sentinel);assert_eq!(*storage.last().unwrap(),sentinel);
}
fn seg(va:usize,offset:usize,file:usize,mem:usize)->LoadSegment {
    LoadSegment {virtual_address:va,offset,file_size:file,memory_size:mem}
}
fn image()-> &'static [u8] { Box::leak((0..32768).map(|i|((i*17+3)%251) as u8).collect::<Vec<_>>().into_boxed_slice()) }

#[test]
fn parsed_load_flags_preinstall_linux_rights_with_dynamic_bias() {
    // Include ignored high bits and every ELF R/W/X combination. The loader's
    // program-header parsing and page selection both run here.
    for dynamic in [false, true] {
        let mut bytes = vec![0_u8; 64 + 8 * 56];
        bytes[..6].copy_from_slice(b"\x7fELF\x02\x01");
        bytes[16..18].copy_from_slice(&(if dynamic { 3_u16 } else { 2 }).to_le_bytes());
        bytes[18..20].copy_from_slice(&ELF_MACHINE.to_le_bytes());
        bytes[32..40].copy_from_slice(&64_u64.to_le_bytes());
        bytes[54..56].copy_from_slice(&56_u16.to_le_bytes());
        bytes[56..58].copy_from_slice(&8_u16.to_le_bytes());
        for flags in 0..8_u32 {
            let h = 64 + flags as usize * 56;
            bytes[h..h+4].copy_from_slice(&1_u32.to_le_bytes());
            bytes[h+4..h+8].copy_from_slice(&(flags | 0x80000000).to_le_bytes());
            bytes[h+16..h+24].copy_from_slice(&(0x10000 + u64::from(flags)*8192).to_le_bytes());
            bytes[h+40..h+48].copy_from_slice(&4096_u64.to_le_bytes());
        }
        let parsed = elf_loader::parse_elf64(&bytes).unwrap();
        let bias = if dynamic { 0x400000 } else { 0 };
        let expected = [7, 4, 2, 6, 1, 5, 3, 7];
        for (index, rights) in expected.into_iter().enumerate() {
            assert_eq!(parsed.spawn_page_permissions(bias+0x10000+index*8192, PAGE_SIZE), rights);
            assert_eq!(parsed.spawn_page_permissions(bias+0x11000+index*8192, PAGE_SIZE), 7);
        }
    }
}

#[test]
fn initial_permission_ack_requires_disjoint_nonzero_loads_without_native_or_stack_fixups() {
    let mut elf = ElfImage::empty();
    elf.segment_count = 4;
    for (index, rights) in [1, 5, 1, 3].into_iter().enumerate() {
        elf.segments[index] = seg(0x400000 + index * 0x2000, index * 0x2000, 0x1000, 0x1800);
        elf.segment_permissions[index] = rights;
    }
    let stack = 0x4000000..0x4040000;
    assert!(elf.initial_permissions_complete(PAGE_SIZE, stack.clone()));
    for (index, segment) in elf.segments[..4].iter().enumerate() {
        for page in (segment.virtual_address..segment.virtual_address + 0x2000).step_by(PAGE_SIZE) {
            assert_eq!(elf.exec_page_permissions(true, page, PAGE_SIZE), elf.segment_permissions[index] as usize);
        }
    }
    for rights in [0, 8, 17, u8::MAX] {
        let mut invalid = elf; invalid.segment_permissions[2] = rights;
        assert!(!invalid.initial_permissions_complete(PAGE_SIZE, stack.clone()));
    }
    let mut invalid = elf; invalid.ipc_buffer_start = Some(0x400000);
    assert!(!invalid.initial_permissions_complete(PAGE_SIZE, stack.clone()));
    let mut invalid = elf; invalid.segments[1].virtual_address = 0x401fff;
    assert!(!invalid.initial_permissions_complete(PAGE_SIZE, stack.clone()));
    let mut invalid = elf; invalid.segments[1].virtual_address = stack.start - 1;
    assert!(!invalid.initial_permissions_complete(PAGE_SIZE, stack.clone()));
    let mut invalid = elf; invalid.segments[1].virtual_address = usize::MAX - 20;
    assert!(!invalid.initial_permissions_complete(PAGE_SIZE, stack.clone()));
    let mut invalid = elf; invalid.segment_count = 17;
    assert!(!invalid.initial_permissions_complete(PAGE_SIZE, stack.clone()));
    for size in [0, 3, 4095] { assert!(!elf.initial_permissions_complete(size, stack.clone())); }
    assert!(!ElfImage::empty().initial_permissions_complete(PAGE_SIZE, stack.clone()));
    elf.segments[1].memory_size = 0;
    elf.segment_permissions[1] = 0;
    assert!(elf.initial_permissions_complete(PAGE_SIZE, stack));
}

#[test]
fn sparse_load_pages_keep_file_bss_boundaries_and_original_frame_slots() {
    let bytes: &'static [u8] = Box::leak((0..65536)
        .map(|i| ((i * 17 + 3) % 251) as u8).collect::<Vec<_>>().into_boxed_slice());
    let mut elf = ElfImage::empty();
    elf.segment_count = 2;
    // The actual dock launcher uses this shape: thirteen RX pages, a 2MiB
    // unmapped gap, then one writable data/BSS page.
    elf.segments[0] = seg(0x400000, 0, 50552, 50552);
    elf.segments[1] = seg(0x60d000, 13 * PAGE_SIZE, 2528, 3288);
    elf.segment_permissions[..2].copy_from_slice(&[5, 3]);
    assert!(elf.initial_permissions_complete(PAGE_SIZE, 0x4000000..0x4040000));
    let mut slots = Vec::new();
    for (slot, page) in (0x400000..0x60e000).step_by(PAGE_SIZE).enumerate() {
        if !elf.is_load_page(page, PAGE_SIZE) {
            let mut old = [0xa5; PAGE_SIZE];
            oracle(bytes, elf, page, &mut old).unwrap();
            assert_eq!(old, [0; PAGE_SIZE]);
            continue;
        }
        slots.push(slot);
        let mut actual = [0xa5; PAGE_SIZE];
        let mut expected = [0x77; PAGE_SIZE];
        production::fill_lazy_page(&ProcessLazyMappingKind::Image { image: bytes, elf },
            page, actual.as_mut_ptr() as usize).unwrap();
        oracle(bytes, elf, page, &mut expected).unwrap();
        assert_eq!(actual, expected);
    }
    assert_eq!(slots, (0..13).chain([525]).collect::<Vec<_>>());
    assert_eq!((0x60e000 - 0x400000) / PAGE_SIZE - slots.len(), 512);
    // The stack still starts at slot526; omitted Frame slots are not packed.
    assert_eq!((0x60e000 - 0x400000) / PAGE_SIZE, 526);
}

#[test]
fn load_page_coverage_handles_unaligned_edges_bss_empty_loads_and_header_order() {
    let bytes = image();
    for gap in [0, 1, 63, 64, 65, 512] {
        for tail in [1, 4095, 4096, 4097] {
            for reverse in [false, true] {
                let mut elf = ElfImage::empty();
                elf.segment_count = 3;
                let mut segments = [seg(0x400011, 17, 19, 8191),
                    seg(0x403000 + gap * PAGE_SIZE + 1, 16384, 0, tail)];
                if reverse { segments.reverse(); }
                elf.segments[..2].copy_from_slice(&segments);
                elf.segments[2] = seg(usize::MAX, 0, 0, 0);
                elf.segment_permissions[..2].copy_from_slice(&[3, 5]);
                assert!(elf.initial_permissions_complete(PAGE_SIZE, 0x4000000..0x4040000));
                let end = (0x403000 + gap * PAGE_SIZE + tail + 4096) & !(PAGE_SIZE - 1);
                for page in (0x400000..end).step_by(PAGE_SIZE) {
                    let expected = segments.iter().any(|s| {
                        let first = s.virtual_address / PAGE_SIZE;
                        let last = (s.virtual_address + s.memory_size - 1) / PAGE_SIZE;
                        (first..=last).contains(&(page / PAGE_SIZE))
                    });
                    assert_eq!(elf.is_load_page(page, PAGE_SIZE), expected);
                    if expected {
                        let mut actual = [0xa5; PAGE_SIZE];
                        let mut expected = [0x77; PAGE_SIZE];
                        production::fill_lazy_page(&ProcessLazyMappingKind::Image { image: bytes, elf },
                            page, actual.as_mut_ptr() as usize).unwrap();
                        oracle(bytes, elf, page, &mut expected).unwrap();
                        assert_eq!(actual, expected);
                    }
                }
            }
        }
    }
}

#[test]
fn load_page_query_rejects_bad_sizes_keys_counts_and_overflow() {
    let mut elf = ElfImage::empty();
    elf.segment_count = 1;
    elf.segments[0] = seg(0x400000, 0, 0, 4096);
    assert!(elf.is_load_page(0x400000, PAGE_SIZE));
    for size in [0, 3, 4095] { assert!(!elf.is_load_page(0x400000, size)); }
    assert!(!elf.is_load_page(0x400001, PAGE_SIZE));
    assert!(!elf.is_load_page(usize::MAX & !(PAGE_SIZE - 1), PAGE_SIZE));
    elf.segment_count = 17;
    assert!(!elf.is_load_page(0x400000, PAGE_SIZE));
    assert!(!elf.initial_permissions_complete(PAGE_SIZE, 0..0));
    elf.segment_count = 1;
    elf.segments[0].virtual_address = usize::MAX - 1;
    elf.segments[0].memory_size = 3;
    assert!(!elf.is_load_page(usize::MAX & !(PAGE_SIZE - 1), PAGE_SIZE));
}

#[test]
fn snapshot_page_accepts_only_exact_readonly_file_pages_and_matches_real_fill() {
    let data=image();let p=0x400000;
    for rights in 0..8_u8 {
        for offset in [0,1,4096] {
            for start in [p,p+17] {
                for file in [0,4095,4096,4097,8192] {
                    let mut elf=ElfImage::empty();elf.segment_count=1;
                    elf.segments[0]=seg(start,offset,file,file+4096);elf.segment_permissions[0]=rights;
                    for page in [p,p+4096,p+8192,p+12288] {
                        let expected=if matches!(rights,1|5) && page>=start
                            && page+4096<=start+file && (offset+page-start)%4096==0
                        {Some((offset+page-start,rights as usize))} else {None};
                        assert_eq!(elf.snapshot_page(page,4096),expected);
                        if let Some((source,_))=expected {
                            let mut out=[0xa5_u8;4096];
                            production::fill_lazy_page(&ProcessLazyMappingKind::Image {image:data,elf},page,out.as_mut_ptr() as usize).unwrap();
                            assert_eq!(&out[..],&data[source..source+4096]);
                        }
                    }
                }
            }
        }
    }
    let mut elf=ElfImage::empty();elf.segment_count=2;
    elf.segments[..2].copy_from_slice(&[seg(p,0,8192,8192),seg(p+17,0,0,1)]);
    elf.segment_permissions[..2].copy_from_slice(&[5,1]);
    assert_eq!(elf.snapshot_page(p,4096),None);
    assert_eq!(elf.snapshot_page(p+4096,4096),Some((4096,5)));
    elf.ipc_buffer_start=Some(p);assert_eq!(elf.snapshot_page(p+4096,4096),None);
    elf.ipc_buffer_start=None;assert_eq!(elf.snapshot_page(usize::MAX-4095,4096),None);
}

#[test]
fn exec_load_permissions_require_sealed_raw_image_and_keep_overlap_fallback() {
    let mut elf=ElfImage::empty();elf.segment_count=2;
    elf.segments[..2].copy_from_slice(&[seg(0x400000,0,8192,8192),seg(0x401800,8192,8192,8192)]);
    elf.segment_permissions[..2].copy_from_slice(&[5,3]);
    for sealed in [false,true] {
        for ipc in [None,Some(0x402000)] {
            elf.ipc_buffer_start=ipc;
            assert_eq!(elf.exec_page_permissions(sealed,0x400000,PAGE_SIZE),
                if sealed && ipc.is_none() {5} else {7});
            assert_eq!(elf.exec_page_permissions(sealed,0x401000,PAGE_SIZE),7);
            assert_eq!(elf.exec_page_permissions(sealed,0x402000,PAGE_SIZE),
                if sealed && ipc.is_none() {3} else {7});
        }
    }
}

#[test]
fn shared_load_boundary_pages_and_zero_rights_keep_supervisor_ordering() {
    let mut elf=ElfImage::empty();elf.segment_count=3;
    elf.segments[..3].copy_from_slice(&[
        seg(0x10017,0,4096,8192), seg(0x12000,0,4096,4096), seg(0x14000,0,0,4096),
    ]);
    elf.segment_permissions[..3].copy_from_slice(&[5,3,0]);
    assert_eq!(elf.spawn_page_permissions(0x10000,PAGE_SIZE),5);
    assert_eq!(elf.spawn_page_permissions(0x11000,PAGE_SIZE),5);
    assert_eq!(elf.spawn_page_permissions(0x12000,PAGE_SIZE),7);
    assert_eq!(elf.spawn_page_permissions(0x13000,PAGE_SIZE),7);
    assert_eq!(elf.spawn_page_permissions(0x14000,PAGE_SIZE),7);
    elf.segments.swap(0,1);elf.segment_permissions.swap(0,1);
    assert_eq!(elf.spawn_page_permissions(0x12000,PAGE_SIZE),7);
    assert_eq!(elf.spawn_page_permissions(usize::MAX-2047,PAGE_SIZE),7);
}

#[test]
fn full_pages_partial_edges_bss_overlaps_and_tls_match_zero_then_copy() {
    let image=image();let p=0x400000;
    for segments in [vec![],vec![seg(p,0,3*PAGE_SIZE,4*PAGE_SIZE)],
        vec![seg(p+17,7,8200,10000)],vec![seg(p,0,0,4*PAGE_SIZE)],
        vec![seg(p,0,3*PAGE_SIZE,3*PAGE_SIZE),seg(p+300,20000,123,700)],
        vec![seg(p+700,10000,31,900),seg(p,0,3*PAGE_SIZE,4*PAGE_SIZE)],
        vec![seg(p+7,1000,8000,12000),seg(p+17,20000,1000,1800)]] {
        for page in [p-PAGE_SIZE,p,p+PAGE_SIZE,p+2*PAGE_SIZE,p+3*PAGE_SIZE] {
            compare(image,&segments,page,None);
            compare(image,&segments,page,Some(p));
        }
    }
}

#[test]
fn failed_fills_keep_the_same_zeroed_or_copied_prefix_and_neighbor_bytes() {
    let image=image();let p=0x400000;
    for prefix in [vec![],vec![seg(p,0,PAGE_SIZE,PAGE_SIZE)],vec![seg(p+37,0,200,PAGE_SIZE)]] {
        for bad in [seg(p,usize::MAX,4096,4096),seg(p,32767,4096,4096),
            seg(usize::MAX-3,0,0,9),seg(p,0,usize::MAX,4096)] {
            let mut segments=prefix.clone();segments.push(bad);compare(image,&segments,p,None);
        }
    }
    compare(image,&[],usize::MAX-2047,None);
    compare(image,&[seg(usize::MAX-8191,0,4096,4096)],usize::MAX-8191,None);
}

#[test]
fn randomized_segment_order_and_boundaries_preserve_all_bytes() {
    let image=image();let p=0x800000;let mut rng=123_u64;
    for _ in 0..2000 {
        let mut segments=Vec::new();
        for _ in 0..8 {
            rng=rng.wrapping_mul(6364136223846793005).wrapping_add(1);
            let va=p+((rng>>32) as usize%12000);let size=(rng as usize)%8193;
            segments.push(seg(va,((rng>>16) as usize)%16384,size,size+((rng>>48) as usize)%4096));
        }
        compare(image,&segments,p+PAGE_SIZE,None);
    }
}

#[test]
fn anonymous_page_still_clears_every_byte() {
    let mut page=[usize::MAX;PAGE_SIZE/core::mem::size_of::<usize>()];
    production::fill_lazy_page(&ProcessLazyMappingKind::Zero,0,page.as_mut_ptr() as usize).unwrap();
    assert!(page.iter().all(|v|*v==0));
}

#[test]
fn sparse_private_payload_matches_ordered_fill_with_poisoned_unloaded_bytes() {
    use elf_loader::staging::StagedImage;
    let data = image();
    for segments in [
        vec![seg(0x400000, 0, 24576, 28672)],
        vec![seg(0x400017, 17, 17000, 22000)],
        vec![seg(0x400000, 0, 24576, 28672), seg(0x402017, 28672, 1000, 3000)],
        vec![seg(0x402017, 28672, 1000, 3000), seg(0x400000, 0, 24576, 28672)],
    ] {
        for rights in [1, 3, 5, 7] {
            let mut elf = ElfImage::empty();
            elf.segment_count = segments.len();
            elf.segments[..segments.len()].copy_from_slice(&segments);
            elf.segment_permissions.fill(rights);
            let mut buffer = vec![0xa5; data.len()];
            let mut copied = Vec::new();
            let mut stage = StagedImage::new(&mut buffer, PAGE_SIZE, |offset, dst: &mut [u8]| {
                copied.push(offset);
                dst.copy_from_slice(&data[offset..offset + dst.len()]); Ok(())
            }).unwrap();
            stage.stage_private_pages(&elf).unwrap();
            let staged = Box::leak(stage.finish().to_vec().into_boxed_slice());
            for page in (0x3ff000..0x409000).step_by(PAGE_SIZE) {
                if elf.snapshot_page(page, PAGE_SIZE).is_some() { continue; }
                let mut expected = [0; PAGE_SIZE];
                oracle(data, elf, page, &mut expected).unwrap();
                let mut actual = [0; PAGE_SIZE];
                production::fill_lazy_page(&ProcessLazyMappingKind::Image { image: staged, elf },
                    page, actual.as_mut_ptr() as usize).unwrap();
                assert_eq!(actual, expected);
            }
            let count = copied.len(); copied.sort_unstable(); copied.dedup();
            assert_eq!(copied.len(), count);
            if segments.len() == 1 && segments[0].virtual_address == 0x400000 && rights != 3 && rights != 7 {
                assert!(copied.is_empty(), "all file pages are snapshot eligible");
            }
        }
    }
}

fn sparse_test_elf() -> Vec<u8> {
    let mut image = vec![0; 10 * PAGE_SIZE + 19];
    image[..6].copy_from_slice(b"\x7fELF\x02\x01");
    for (offset, value) in [(16,3u16), (18,ELF_MACHINE), (54,56), (56,1), (58,64), (60,4)] {
        image[offset..offset+2].copy_from_slice(&value.to_le_bytes());
    }
    for (offset, value) in [(24,0u64), (32,4096), (40,8192),
        (4096+8,12288), (4096+16,0), (4096+32,4096), (4096+40,8192),
        (8192+64+24,16384), (8192+64+32,48), (8192+64+56,24),
        (8192+128+24,20480), (8192+128+32,19), (16384+24+8,0x1234)] {
        image[offset..offset+8].copy_from_slice(&value.to_le_bytes());
    }
    for (offset, value) in [(4096,1u32),(4096+4,5),(8192+64+4,2),
        (8192+64+40,2),(16384+24,1),
        // A malformed later symbol section must be ignored after an early match.
        (8192+192+4,2)] {
        image[offset..offset+4].copy_from_slice(&value.to_le_bytes());
    }
    image[20481..20499].copy_from_slice(b"__ipc_buffer_start");
    image
}

#[test]
fn sparse_parser_preserves_symbol_early_return_bias_and_all_truncation_errors() {
    use elf_loader::{ElfReader, staging::StagedImage};
    let original = sparse_test_elf();
    let mut variants = vec![original.clone()];
    for offset in [0, 4, 18, 32, 40, 54, 56, 58, 60, 4096+32,
        8192+64+24, 8192+64+32, 8192+64+40, 8192+64+56, 8192+128+24, 20481] {
        let mut bad = original.clone(); bad[offset] ^= 0xff; variants.push(bad);
    }
    for length in [0, 6, 63, 64, 4096+55, 8192+255, 16384+47, 20498] {
        variants.push(original[..length].to_vec());
    }
    for (index, source) in variants.iter().enumerate() {
        let expected = elf_loader::parse_elf64(source);
        let mut buffer = vec![0xa5; source.len()];
        let mut copied = Vec::new();
        let mut stage = StagedImage::new(&mut buffer, PAGE_SIZE, |offset, dst: &mut [u8]| {
            copied.push(offset); dst.copy_from_slice(&source[offset..offset+dst.len()]); Ok(())
        }).unwrap();
        let actual = elf_loader::parse_elf64_reader(&mut stage);
        match (actual, expected) {
            (Ok(a), Ok(b)) => {
                assert_eq!(a.entry_point,b.entry_point); assert_eq!(a.ipc_buffer_start,b.ipc_buffer_start);
                assert_eq!(a.segment_count,b.segment_count); assert_eq!(a.segment_permissions,b.segment_permissions);
                for (a,b) in a.segments.iter().zip(b.segments.iter()) {
                    assert_eq!((a.offset,a.virtual_address,a.file_size,a.memory_size),
                        (b.offset,b.virtual_address,b.file_size,b.memory_size));
                }
                if index == 0 { assert_eq!(a.ipc_buffer_start,Some(0x401234)); }
            }
            (Err(a),Err(b)) => assert_eq!(a as usize,b as usize),
            _ => panic!("sparse/slice mismatch variant {index}"),
        }
        if index == 0 {
            assert!(stage.read(usize::MAX,2).is_err());
            stage.read(0,6).unwrap();
        }
        drop(stage);
        let count = copied.len(); copied.sort_unstable(); copied.dedup(); assert_eq!(count,copied.len());
        if index == 0 { assert_eq!(copied,vec![0,4096,8192,16384,20480]); }
    }
}

#[test]
fn sparse_read_failure_never_marks_partial_data_ready_and_new_requests_reload() {
    use elf_loader::{ElfReader, staging::StagedImage};
    for byte in [0x12,0x34] {
        let mut buffer = vec![0xa5; PAGE_SIZE+3];
        let mut calls = 0;
        let mut stage = StagedImage::new(&mut buffer,PAGE_SIZE,|_,dst: &mut [u8]| {
            calls += 1; dst.fill(byte);
            if calls == 1 { Err(CapabilityError::InvalidDescriptor) } else { Ok(()) }
        }).unwrap();
        assert!(stage.read(0,1).is_err());
        assert_eq!(stage.read(0,1).unwrap(), &[byte]);
        assert_eq!(stage.read(PAGE_SIZE-1,4).unwrap(), &[byte;4]);
        assert_eq!(stage.read(PAGE_SIZE+3,0).unwrap(), &[]);
        assert!(stage.read(PAGE_SIZE+3,1).is_err());
        drop(stage); assert_eq!(calls,3);
    }
    let mut oversized = vec![0;4096*PAGE_SIZE+1];
    let mut calls = Vec::new();
    let mut stage = StagedImage::new(&mut oversized,PAGE_SIZE,|offset,dst: &mut [u8]| {
        calls.push(offset); dst.fill(0x63); Ok(())
    }).unwrap();
    assert_eq!(stage.read(4096*PAGE_SIZE,1).unwrap(), &[0x63]);
    assert_eq!(stage.read(4096*PAGE_SIZE-1,2).unwrap(), &[0x63;2]);
    assert_eq!(stage.read(4096*PAGE_SIZE,1).unwrap(), &[0x63]);
    drop(stage);
    assert_eq!(calls, [4096*PAGE_SIZE,4095*PAGE_SIZE]);
}

#[test]
fn large_exec_staging_reads_extended_bitmap_pages_once_and_fills_borrowed_images() {
    use elf_loader::{ElfReader, staging::StagedImage};
    // cc1 is about 33 MiB. Exercise both boundaries of the overflow bitmap,
    // including failure/retry without publishing a partially copied page.
    let mut buffer = vec![0xa5; 33 * 1024 * 1024 + 19];
    let last = buffer.len() - 1;
    let mut copied = Vec::new();
    let mut failed = false;
    let mut stage = StagedImage::new(&mut buffer, PAGE_SIZE, |offset, dst: &mut [u8]| {
        copied.push(offset);
        dst.fill((offset / PAGE_SIZE % 251) as u8);
        if offset == 8192 * PAGE_SIZE && !failed {
            failed = true;
            return Err(CapabilityError::InvalidDescriptor);
        }
        Ok(())
    }).unwrap();
    for offset in [4096 * PAGE_SIZE, 4095 * PAGE_SIZE, last] {
        let expected = (offset / PAGE_SIZE % 251) as u8;
        assert_eq!(stage.read(offset, 1).unwrap(), &[expected]);
        assert_eq!(stage.read(offset, 1).unwrap(), &[expected]);
    }
    assert!(stage.read(8192 * PAGE_SIZE, 1).is_err());
    assert_eq!(stage.read(8192 * PAGE_SIZE, 1).unwrap(), &[(8192 % 251) as u8]);
    let image = stage.finish();
    let mut elf = ElfImage::empty();
    elf.segment_count = 1;
    elf.segments[0] = seg(0x400000, last - 18, 19, PAGE_SIZE);
    let kind = ProcessLazyMappingKind::Image { image, elf };
    let mut page = [0xa5; PAGE_SIZE];
    production::fill_lazy_page(&kind, 0x400000, page.as_mut_ptr() as usize).unwrap();
    assert_eq!(&page[..19], &[(last / PAGE_SIZE % 251) as u8; 19]);
    assert!(page[19..].iter().all(|byte| *byte == 0));
    assert_eq!(copied, [4096 * PAGE_SIZE, 4095 * PAGE_SIZE,
        last / PAGE_SIZE * PAGE_SIZE, 8192 * PAGE_SIZE, 8192 * PAGE_SIZE]);
}

#[test]
fn streamed_page_reads_only_ordered_load_payload_and_matches_independent_fill() {
    let data=image();let p=0x400000;
    for segments in [
        vec![seg(p,0,3*PAGE_SIZE,4*PAGE_SIZE)],
        vec![seg(p+17,7,8200,10000)],
        vec![seg(p,0,0,4*PAGE_SIZE)],
        vec![seg(p,0,3*PAGE_SIZE,4*PAGE_SIZE),seg(p+700,20000,123,2000)],
        vec![seg(p+700,20000,123,2000),seg(p,0,3*PAGE_SIZE,4*PAGE_SIZE)],
    ] {
        let mut elf=ElfImage::empty();elf.segment_count=segments.len();
        elf.segments[..segments.len()].copy_from_slice(&segments);
        for ipc in [None,Some(p)] {
            elf.ipc_buffer_start=ipc;
            for page in (p-PAGE_SIZE..p+5*PAGE_SIZE).step_by(PAGE_SIZE) {
                let mut expected=[0;PAGE_SIZE];oracle(data,elf,page,&mut expected).unwrap();
                let mut actual=[0xa5;PAGE_SIZE+2];let mut reads=Vec::new();
                fill_image_page(&elf,data.len(),page,&mut actual[1..PAGE_SIZE+1],|offset,dst| {
                    reads.push((offset,dst.len()));dst.copy_from_slice(&data[offset..offset+dst.len()]);Ok(())
                }).unwrap();
                assert_eq!(&actual[1..PAGE_SIZE+1],expected.as_slice());assert_eq!(actual[0],0xa5);assert_eq!(actual[PAGE_SIZE+1],0xa5);
                let expected_reads:Vec<_>=segments.iter().filter_map(|s| {
                    let start=page.max(s.virtual_address);let end=(page+PAGE_SIZE).min(s.virtual_address+s.file_size);
                    (start<end && s.memory_size!=0).then(||(s.offset+start-s.virtual_address,end-start))
                }).collect();
                assert_eq!(reads,expected_reads);
            }
        }
    }
}

#[test]
fn streamed_source_failure_stops_before_later_loads_and_keeps_the_initialized_prefix() {
    let data=image();let p=0x400000;let mut elf=ElfImage::empty();elf.segment_count=3;
    elf.segments[..3].copy_from_slice(&[seg(p,0,4096,4096),seg(p+37,10000,200,500),seg(p+300,20000,100,100)]);
    for fail_at in 0..3 {
        let mut calls=0;let mut actual=[0xa5;PAGE_SIZE];let mut expected=[0xa5;PAGE_SIZE];
        for (i,s) in elf.segments[..3].iter().enumerate() {
            if i==fail_at {break;}
            let out=s.virtual_address-p;expected[out..out+s.file_size].copy_from_slice(&data[s.offset..s.offset+s.file_size]);
        }
        let result=fill_image_page(&elf,data.len(),p,&mut actual,|offset,dst| {
            let call=calls;calls+=1;
            if call==fail_at {return Err(CapabilityError::InvalidDescriptor);}
            dst.copy_from_slice(&data[offset..offset+dst.len()]);Ok(())
        });
        assert!(matches!(result,Err(CapabilityError::InvalidDescriptor)));
        assert_eq!(calls,fail_at+1);assert_eq!(actual,expected);
    }
}

#[test]
#[ignore = "requires NANAMI_SPAWN_ELF artifact; work model, not wall time"]
fn real_spawn_streamed_payload_work() {
    use elf_loader::staging::StagedImage;
    let data=std::fs::read(std::env::var("NANAMI_SPAWN_ELF").unwrap()).unwrap();
    let mut buffer=vec![0xa5;data.len()];let mut metadata_bytes=0;let mut metadata_pages=0;
    let mut image=StagedImage::new(&mut buffer,PAGE_SIZE,|offset,dst: &mut [u8]| {
        metadata_bytes+=dst.len();metadata_pages+=1;dst.copy_from_slice(&data[offset..offset+dst.len()]);Ok(())
    }).unwrap();
    let elf=elf_loader::parse_elf64_reader(&mut image).unwrap();assert!(elf.ipc_buffer_start.is_none());
    drop(image);
    let low=elf.segments[..elf.segment_count].iter().filter(|s|s.memory_size!=0)
        .map(|s|s.virtual_address/PAGE_SIZE*PAGE_SIZE).min().unwrap();
    let high=elf.segments[..elf.segment_count].iter().filter(|s|s.memory_size!=0)
        .map(|s|(s.virtual_address+s.memory_size).div_ceil(PAGE_SIZE)*PAGE_SIZE).max().unwrap();
    let mut copied=0;let mut source_spans=0;
    for page in (low..high).step_by(PAGE_SIZE) {
        let mut expected=[0;PAGE_SIZE];oracle(&data,elf,page,&mut expected).unwrap();
        let mut actual=[0xa5;PAGE_SIZE];
        fill_image_page(&elf,data.len(),page,&mut actual,|offset,dst| {
            copied+=dst.len();source_spans+=1;dst.copy_from_slice(&data[offset..offset+dst.len()]);Ok(())
        }).unwrap();assert_eq!(actual,expected);
    }
    std::println!("SPAWN-STREAM-MODEL file-bytes={} metadata-bytes={} metadata-pages={} staging-avoided={} target-payload-bytes={} source-spans={} target-pages={} bytes-match=true",data.len(),metadata_bytes,metadata_pages,data.len()-metadata_bytes,copied,source_spans,(high-low)/PAGE_SIZE);
}

#[test]
fn large_pie_metadata_uses_a_bounded_window_and_avoids_the_guest_stack() {
    use elf_loader::{parse_elf64_reader, staging::Window};
    use nanami_uapi::alter::{LINUX_STACK_BYTES, LINUX_STACK_TOP};
    let size = 331_234_136usize;
    let mut header = [0u8; 128];
    header[..6].copy_from_slice(b"\x7fELF\x02\x01");
    header[16..18].copy_from_slice(&3_u16.to_le_bytes());
    header[18..20].copy_from_slice(&ELF_MACHINE.to_le_bytes());
    header[24..32].copy_from_slice(&0x180_u64.to_le_bytes());
    header[32..40].copy_from_slice(&64_u64.to_le_bytes());
    header[54..56].copy_from_slice(&56_u16.to_le_bytes());
    header[56..58].copy_from_slice(&1_u16.to_le_bytes());
    header[64..68].copy_from_slice(&1_u32.to_le_bytes());
    header[68..72].copy_from_slice(&5_u32.to_le_bytes());
    header[96..104].copy_from_slice(&(size as u64).to_le_bytes());
    header[104..112].copy_from_slice(&(size as u64 + 4096).to_le_bytes());
    let mut bytes = [0; 31]; // Split header fields across refills.
    let mut copied = 0;
    let elf = parse_elf64_reader(&mut Window::new(&mut bytes, size, &mut [], |offset: usize, out: &mut [u8]| {
        for (i, byte) in out.iter_mut().enumerate() {
            *byte = header.get(offset + i).copied().unwrap_or(0);
        }
        copied += out.len();
        Ok(())
    }).unwrap()).unwrap();
    let bias = elf.segments[0].virtual_address;
    assert!(bias >= LINUX_STACK_TOP);
    assert_eq!(elf.entry_point, bias + 0x180);
    assert_eq!(elf.snapshot_page(bias, PAGE_SIZE), Some((0, 5)));
    assert!(copied <= 256);
    let boundary = LINUX_STACK_TOP - LINUX_STACK_BYTES - 0x3000 - 0x400000;
    assert_eq!(nanami_uapi::alter::pie_load_bias(boundary), 0x400000);
    assert_eq!(nanami_uapi::alter::pie_load_bias(boundary + 1), bias);
}

#[test]
fn failed_window_fill_never_returns_stale_metadata() {
    use elf_loader::{ElfReader, staging::Window};
    let mut storage = [0; 32];
    let mut reads = 0;
    let mut source = Window::new(&mut storage, 100, &mut [], |start: usize, out: &mut [u8]| {
        reads += 1;
        out.fill(reads);
        if start == 32 { return Err(CapabilityError::InvalidArgument); }
        Ok(())
    }).unwrap();
    assert_eq!(source.read(0, 8).unwrap(), &[1; 8]);
    assert!(source.read(32, 1).is_err());
    assert_eq!(source.read(0, 8).unwrap(), &[3; 8]);
    assert!(source.read(99, 2).is_err());
    assert!(source.read(usize::MAX, 2).is_err());
    assert!(source.read(0, 33).is_err());
    assert_eq!(source.read(99, 1).unwrap(), &[4; 1]);
}

#[test]
#[ignore = "requires NANAMI_SPAWN_ELF artifact, counts the actual metadata reader traffic"]
fn large_immutable_elf_metadata_work() {
    use elf_loader::{parse_elf64, parse_elf64_reader, staging::Window};
    let data = std::fs::read(std::env::var("NANAMI_SPAWN_ELF").unwrap()).unwrap();
    let expected = parse_elf64(&data).unwrap();
    for capacity in [0, 16 * 1024 * 1024] {
        let mut prefix = vec![0xa5; capacity];
        let mut bytes = 0;
        let mut fills = 0;
        let mut frames = 0;
        let mut storage = [0; PAGE_SIZE];
        let actual = parse_elf64_reader(&mut Window::new(&mut storage, data.len(), &mut prefix, |pos: usize, dst: &mut [u8]| {
            bytes += dst.len();
            fills += 1;
            frames += (pos % PAGE_SIZE + dst.len()).div_ceil(PAGE_SIZE);
            dst.copy_from_slice(&data[pos..pos+dst.len()]);
            Ok(())
        }).unwrap()).unwrap();
        assert_eq!(actual.entry_point, expected.entry_point);
        assert_eq!(actual.ipc_buffer_start, expected.ipc_buffer_start);
        assert_eq!(actual.segment_count, expected.segment_count);
        for (x, y) in actual.segments.iter().zip(&expected.segments) {
            assert_eq!((x.offset, x.virtual_address, x.file_size, x.memory_size),
                       (y.offset, y.virtual_address, y.file_size, y.memory_size));
        }
        assert_eq!(actual.segment_permissions, expected.segment_permissions);
        println!("ELF-METADATA scratch={capacity} bytes={} fills={fills} copied={bytes} frame-lookups={frames}", data.len());
    }
}

#[test]
fn immutable_metadata_refills_once_per_cached_page_across_table_switches() {
    use elf_loader::{ElfReader, staging::Window};
    let mut scratch = [0xa5; 97];
    let mut storage = [0; 32];
    for generation in [1u8, 2] {
        let expected: Vec<_> = (0u8..133).map(|i| generation ^ i).collect();
        let mut copied = Vec::new();
        let mut window = Window::new(&mut storage, expected.len(), &mut scratch, |offset, out| {
            copied.push((offset, out.len()));
            out.copy_from_slice(&expected[offset..offset + out.len()]);
            Ok(())
        }).unwrap();
        // The first page and the final two (including the partial page)
        // are cached. Reads across either edge use the sliding window.
        for &(offset, length) in &[(0, 5), (70, 7), (2, 4), (31, 8), (66, 5), (96, 1),
                                    (96, 2), (99, 1), (120, 13), (0, 4), (133, 0),
                                    (128, 5), (95, 5), (0, 8), (123, 10)] {
            assert_eq!(window.read(offset, length).unwrap(), &expected[offset..offset + length]);
        }
        assert!(window.read(120, 14).is_err());
        assert!(window.read(0, 33).is_err());
        assert!(window.read(usize::MAX, 1).is_err());
        assert_eq!(copied, [(0,32),(70,32),(31,32),(66,32),(96,32),(128,5),(95,32)]);
    }
}

#[test]
fn failed_metadata_prefix_page_is_reloaded_and_keeps_its_valid_neighbour() {
    use elf_loader::{ElfReader, staging::Window};
    let mut prefix = [0x55; 96];
    let mut storage = [0; 32];
    let mut calls = 0;
    let mut reader = Window::new(&mut storage, 59, &mut prefix, |offset, out| {
        calls += 1;
        assert!(offset + out.len() <= 59);
        out.fill(calls);
        if calls == 2 { return Err(CapabilityError::PermissionDenied); }
        Ok(())
    }).unwrap();
    assert!(matches!(reader.read(30, 5), Err(CapabilityError::PermissionDenied)));
    assert_eq!(reader.read(30, 5).unwrap(), &[1, 1, 3, 3, 3]);
    assert_eq!(reader.read(58, 1).unwrap(), &[3]);
}

#[test]
fn windowed_parser_matches_direct_reader_across_prefix_boundaries() {
    use elf_loader::{parse_elf64, parse_elf64_reader, staging::Window};
    let original = sparse_test_elf();
    let mut scratch = vec![0x55; original.len() + 8];
    for length in [0, 6, 63, 64, 4096+55, 8192+255, 16384+47, 20498, original.len()] {
        let data = &original[..length];
        for capacity in [0, 7, 4096, 4097, 8192+66, 16384+25, 20489, original.len()+8] {
            let mut storage = [0; 32];
            let mut window = Window::new(&mut storage, length, &mut scratch[..capacity], |offset, out| {
                out.copy_from_slice(&data[offset..offset+out.len()]);
                Ok(())
            }).unwrap();
            match (parse_elf64_reader(&mut window), parse_elf64(data)) {
                (Ok(a), Ok(b)) => {
                    assert_eq!(a.ipc_buffer_start, b.ipc_buffer_start);
                    assert_eq!(a.entry_point, b.entry_point);
                    assert_eq!(a.segment_permissions, b.segment_permissions);
                }
                (Err(a), Err(b)) => assert_eq!(a as usize, b as usize),
                _ => panic!("metadata mismatch at length {length} with {capacity} cached bytes"),
            }
        }
    }
}

#[test]
fn windowed_metadata_never_aliases_the_head_and_tail() {
    use elf_loader::{ElfReader, staging::Window};
    let expected: Vec<_> = (0..277usize).map(|i| i.wrapping_mul(47) as u8).collect();
    for page in [1, 7, 32, 33] {
        let mut sliding = vec![0; page];
        for capacity in [0, 1, page, 2 * page - 1, 2 * page, 3 * page + 1, 256, 512] {
            let mut scratch = vec![0x42; capacity];
            for size in [0, page, page * 3 + 1, 176, 277] {
                let mut source = Window::new(&mut sliding, size, &mut scratch, |pos, out| {
                    assert!(pos + out.len() <= size);
                    out.copy_from_slice(&expected[pos..pos + out.len()]);
                    Ok(())
                }).unwrap();
                for i in 0..=size {
                    for length in [0, 1, page / 2, page] {
                        let offset = if i % 2 == 0 { i / 2 } else { size - i / 2 };
                        let got = source.read(offset, length);
                        if offset + length > size { assert!(got.is_err()); }
                        else { assert_eq!(got.unwrap(), &expected[offset..offset + length]); }
                    }
                }
            }
        }
    }
}
