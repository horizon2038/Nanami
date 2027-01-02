use super::*;

#[test]
fn range_writeback_skips_metadata_duplicate_data_and_preserves_ordered_fsync() {
    use block_cache::BlockKind;
    let mut runtime = runtime(vec![]);
    for (block, kind) in [(1,BlockKind::Data),(2,BlockKind::Metadata),(3,BlockKind::Data),(4,BlockKind::Data)] {
        runtime.block_cache.store(block, &vec![block as u8; BLOCK_SIZE], Some(kind));
    }
    let before = runtime.scratch.to_vec();
    runtime.block_cache.write_range(1, &mut runtime.scratch, 1, 3, 1).unwrap();
    assert_eq!(&*runtime.scratch, before);
    assert_eq!(runtime.block_cache.dirty_blocks(), 4);
    runtime.block_cache.write_range(1, &mut runtime.scratch, 1, 3, 1).unwrap();
    FAKE.with_borrow(|fake| assert_eq!(fake.events, [('W',3,1)]));
    runtime.block_cache.flush(1, &mut runtime.scratch, 1).unwrap();
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.events, [('W',3,1),('W',1,1),('W',4,1),('F',0,0),('W',2,1),('F',0,0)]);
        assert_eq!(&fake.durable[3*BLOCK_SIZE..4*BLOCK_SIZE], &vec![3;BLOCK_SIZE]);
    });
    assert_eq!(runtime.block_cache.dirty_blocks(), 0);
}

#[test]
fn background_writeback_retires_only_the_generation_covered_by_the_barrier() {
    use block_cache::BlockKind;
    let mut runtime = runtime(vec![]);
    let cache = &mut runtime.block_cache;
    let first = core::num::NonZeroU32::new(6);
    let second = core::num::NonZeroU32::new(7);
    let mut window = vec![0; 2 * BLOCK_SIZE];
    for (block, inode) in [(1, first), (2, first), (4, second)] {
        cache.store_tagged(block, &vec![block as u8; BLOCK_SIZE], Some(BlockKind::Data), inode);
    }

    assert_eq!(cache.prepare_background_write(&mut window), Ok(Some((1, 2))));
    assert_eq!(&window[..BLOCK_SIZE], &vec![1; BLOCK_SIZE]);
    assert_eq!(&window[BLOCK_SIZE..], &vec![2; BLOCK_SIZE]);
    cache.store_tagged(1, &vec![9; BLOCK_SIZE], Some(BlockKind::Data), first);
    assert_eq!(&window[..BLOCK_SIZE], &vec![1; BLOCK_SIZE]);
    cache.complete_background_write(1, 2);
    assert_eq!(cache.dirty_blocks(), 3);

    cache.finish_background_write(true);
    assert_eq!(cache.dirty_blocks(), 2);
    assert_eq!(cache.prepare_background_write(&mut window), Ok(Some((1, 1))));
    assert_eq!(&window[..BLOCK_SIZE], &vec![9; BLOCK_SIZE]);
    cache.complete_background_write(1, 1);
    cache.finish_background_write(false);

    assert_eq!(cache.prepare_background_write(&mut window), Ok(Some((4, 1))));
    cache.complete_background_write(4, 1);
    cache.finish_background_write(false);
    assert_eq!(cache.prepare_background_write(&mut window), Ok(Some((0, 0))));
    cache.finish_background_write(true);
    assert_eq!(cache.dirty_blocks(), 0);

    cache.store_tagged(1, &vec![8; BLOCK_SIZE], Some(BlockKind::Data), first);
    cache.store(5, &vec![7; BLOCK_SIZE], Some(BlockKind::Metadata));
    assert_eq!(cache.prepare_background_write(&mut window), Ok(None));
}

#[test]
fn background_writeback_can_stage_fragmented_runs_before_one_barrier() {
    use block_cache::BlockKind;
    let mut runtime = runtime(vec![]);
    let cache = &mut runtime.block_cache;
    let inode = core::num::NonZeroU32::new(6);
    let mut window = vec![0; 2 * BLOCK_SIZE];
    for block in [1, 6, 8] {
        cache.store_tagged(block, &vec![block as u8; BLOCK_SIZE], Some(BlockKind::Data), inode);
    }
    assert_eq!(cache.prepare_background_write(&mut window), Ok(Some((1, 1))));
    cache.complete_background_write(1, 1);
    assert_eq!(cache.stage_background_run(&mut window, 2), (6, 1));
    assert_eq!(&window[..BLOCK_SIZE], &vec![6; BLOCK_SIZE]);
    cache.complete_background_write(6, 1);
    assert_eq!(cache.stage_background_run(&mut window, 7), (0, 0));
    cache.finish_background_write(true);
    assert_eq!(cache.dirty_blocks(), 1);
    assert_eq!(cache.prepare_background_write(&mut window), Ok(Some((8, 1))));
}

#[test]
fn existing_file_overwrite_combines_contiguous_cache_copies() {
    use block_cache::{BlockCache, BlockKind};
    let inode = core::num::NonZeroU32::new(7).unwrap();
    let bytes = (0..128 * BLOCK_SIZE).map(|i| (i % 251) as u8).collect::<Vec<_>>();
    let mut scalar = BlockCache::new(BLOCK_SIZE, bytes.len(), bytes.len());
    let mut bulk = BlockCache::new(BLOCK_SIZE, bytes.len(), bytes.len());
    for cache in [&mut scalar, &mut bulk] {
        cache.store_read_misses(10, &vec![0x31; bytes.len()]);
        cache.take_store_copies();
    }

    for (index, block) in bytes.chunks_exact(BLOCK_SIZE).enumerate() {
        scalar.store_tagged(10 + index, block, Some(BlockKind::Data), Some(inode));
    }
    bulk.store_overwrites(10, &bytes, inode);
    bulk.assert_same_cache_for_test(&scalar);
    assert_eq!(scalar.take_store_copies(), 128);
    assert_eq!(bulk.take_store_copies(), 1);
}

#[test]
fn submitted_range_is_rewritten_after_mutation_and_errors_remain_latched() {
    use block_cache::BlockKind;
    let mut runtime = runtime(vec![]);
    runtime.block_cache.store(3, &vec![1;BLOCK_SIZE], Some(BlockKind::Data));
    runtime.block_cache.write_range(1, &mut runtime.scratch, 1, 3, 1).unwrap();
    runtime.block_cache.store(3, &vec![2;BLOCK_SIZE], Some(BlockKind::Data));
    runtime.block_cache.write_range(1, &mut runtime.scratch, 1, 3, 1).unwrap();
    FAKE.with_borrow(|fake| assert_eq!(fake.writes, [(3,1),(3,1)]));
    runtime.block_cache.store(3, &vec![3;BLOCK_SIZE], Some(BlockKind::Data));
    FAKE.with_borrow_mut(|fake| fake.write_result = Some(Err(RequestError::Transport)));
    let before = runtime.scratch.to_vec();
    assert_eq!(runtime.block_cache.write_range(1, &mut runtime.scratch, 1, 3, 1), Err(RequestError::Transport));
    assert_eq!(&*runtime.scratch, before);
    assert_eq!(runtime.block_cache.dirty_blocks(), 1);
    FAKE.with_borrow_mut(|fake| fake.write_result = None);
    assert_eq!(runtime.block_cache.write_range(1, &mut runtime.scratch, 1, 3, 1), Err(RequestError::Transport));
    assert_eq!(runtime.block_cache.flush(1, &mut runtime.scratch, 1), Err(RequestError::Transport));
    FAKE.with_borrow(|fake| assert_eq!(fake.writes.len(), 3));
}

#[test]
fn file_range_writeback_rounds_pages_skips_holes_and_keeps_other_files_dirty() {
    use block_cache::BlockKind;
    use vfs::*;
    let mut runtime = runtime(vec![10,11,12,13,20,0,22,23,30]);
    for block in [10,20,22,23,30,99] {
        runtime.block_cache.store(block, &vec![block as u8;BLOCK_SIZE], Some(BlockKind::Data));
    }
    let inode = Ext2Inode { size: 9 * BLOCK_SIZE as u32 };
    data_io::sync_range(&mut runtime, &inode, 5*BLOCK_SIZE+1, 1, SYNC_RANGE_WAIT_AFTER).unwrap();
    FAKE.with_borrow(|fake| assert!(fake.writes.is_empty()));
    data_io::sync_range(&mut runtime, &inode, 5*BLOCK_SIZE+1, 1, SYNC_RANGE_WRITE).unwrap();
    FAKE.with_borrow(|fake| assert_eq!(fake.writes, [(20,1),(22,2)]));
    assert_eq!(runtime.block_cache.dirty_blocks(), 6);
    assert_eq!(data_io::sync_range(&mut runtime, &inode, 0, 0, SYNC_RANGE_FLAGS + 1), Err(RequestError::InvalidArgument));
}

#[test]
fn streamed_megabyte_read_copies_four_extents_instead_of_514_fragments() {
    use block_cache::{BlockCache, BlockKind};
    let mut bulk = BlockCache::new(BLOCK_SIZE, 1024 * BLOCK_SIZE, 1024 * BLOCK_SIZE);
    let mut scalar = BlockCache::new(BLOCK_SIZE, 1024 * BLOCK_SIZE, 1024 * BLOCK_SIZE);
    let expected: Vec<u8> = (0..1024 * BLOCK_SIZE).map(|i| ((i * 7 + i / BLOCK_SIZE) % 251) as u8).collect();
    let mut scratch = expected.clone();
    for index in (0..256).chain(512..768) {
        let bytes = &expected[index * BLOCK_SIZE..(index + 1) * BLOCK_SIZE];
        let dirty = (index % 17 == 0).then_some(BlockKind::Data);
        for cache in [&mut bulk, &mut scalar] { cache.store(100 + index, bytes, dirty); }
        // A streamed device read never initializes scratch for cached data.
        scratch[index * BLOCK_SIZE..(index + 1) * BLOCK_SIZE].fill(0xa5);
    }
    let mut output = vec![0x5a; expected.len() + 6];
    assert!(bulk.finish_streamed_read(100..1124, &scratch, 0, &mut output[3..3 + expected.len()]));
    let after = bulk.take_range_copies();
    assert_eq!(after, 4);
    assert_eq!(&output[3..3 + expected.len()], expected);
    assert_eq!(&output[..3], &[0x5a; 3]);
    assert_eq!(&output[3 + expected.len()..], &[0x5a; 3]);
    for index in (0..256).chain(512..768) {
        assert!(scalar.load(100 + index, &mut vec![0; BLOCK_SIZE]));
    }
    bulk.assert_same_cache_for_test(&scalar);
    println!("STREAMED-CACHE bytes={} cached_blocks=512 copies_before=514 copies_after={after} bytes_and_clock_equal=true", expected.len());
}

#[test]
fn streamed_extents_match_scalar_dirty_bytes_partial_edges_and_exact_reference_marks() {
    use block_cache::{BlockCache, BlockKind};
    for seed in 0..32usize {
        for (offset, len) in [(0, 0), (0, 1), (7, 1), (0, 64 * 8), (3, 61 * 8), (7, 64 * 8 - 7)] {
            let mut bulk = BlockCache::new(8, 64 * 8, 64 * 8);
            let mut scalar = BlockCache::new(8, 64 * 8, 64 * 8);
            let mut residents = 0;
            // Reordered groups split cache slots independently of file gaps.
            for group in [2, 0, 3, 1] {
                for index in group * 16..(group + 1) * 16 {
                    if (index + seed) % 7 < seed % 7 { continue; }
                    let bytes = (index as u64 + 0xd000).to_le_bytes();
                    let dirty = ((index + seed) % 3 == 0).then_some(BlockKind::Metadata);
                    for cache in [&mut bulk, &mut scalar] { cache.store(100 + index, &bytes, dirty); }
                    residents += 1;
                }
            }
            // Eviction clears CLOCK reference bits before slot reuse, so
            // touching a cached block beyond target.len() changes the oracle.
            for index in 0..64 - residents {
                for cache in [&mut bulk, &mut scalar] {
                    cache.store(1000 + index, &[0x51; 8], None);
                }
            }
            for cache in [&mut bulk, &mut scalar] {
                cache.store(2000, &[0x71; 8], None);
            }
            let scratch: Vec<u8> = (0..64u64).flat_map(|i| (i + 0x3000).to_le_bytes()).collect();
            let mut expected = scratch[offset..offset + len].to_vec();
            for index in 0..(offset + len).div_ceil(8) {
                if len == 0 { break; }
                let mut bytes = [0; 8];
                if scalar.load(100 + index, &mut bytes) {
                    let start = offset.max(index * 8);
                    let end = (offset + len).min((index + 1) * 8);
                    expected[start - offset..end - offset].copy_from_slice(&bytes[start - index * 8..end - index * 8]);
                }
            }
            let mut output = vec![0xa5; len + 6];
            assert!(bulk.finish_streamed_read(100..164, &scratch, offset, &mut output[3..3 + len]));
            assert_eq!(&output[3..3 + len], expected, "seed={seed} offset={offset} len={len}");
            assert_eq!(&output[..3], &[0xa5; 3]);
            assert_eq!(&output[3 + len..], &[0xa5; 3]);
            bulk.assert_same_cache_for_test(&scalar);
        }
    }
}

#[test]
fn megabyte_cold_fill_copies_one_extent_with_scalar_bytes_and_clock_state() {
    let bytes: Vec<u8> = (0..1024 * 1024).map(|i| ((i * 7 + i / BLOCK_SIZE) % 251) as u8).collect();
    let mut bulk = block_cache::BlockCache::new(BLOCK_SIZE, bytes.len(), bytes.len());
    let mut scalar = block_cache::BlockCache::new(BLOCK_SIZE, bytes.len(), bytes.len());
    bulk.store_read_misses(100, &bytes);
    for (index, source) in bytes.chunks_exact(BLOCK_SIZE).enumerate() {
        scalar.store_read_miss(100 + index, source);
    }
    bulk.assert_same_cache_for_test(&scalar);
    let before = scalar.take_store_copies();
    let after = bulk.take_store_copies();
    assert_eq!((before, after), (1024, 1));
    let mut guarded = vec![0xa5; bytes.len() + 6];
    assert!(bulk.load_range(100, 0, &mut guarded[3..3 + bytes.len()]));
    assert_eq!(&guarded[3..3 + bytes.len()], bytes);
    assert_eq!(&guarded[..3], &[0xa5; 3]);
    assert_eq!(&guarded[3 + bytes.len()..], &[0xa5; 3]);
    println!("CACHE-FILL bytes={} copies_before={before} copies_after={after} all_bytes_and_clock_equal=true", bytes.len());
}

#[test]
fn bulk_cold_fill_matches_scalar_through_dirty_slots_wrap_and_repeated_eviction() {
    use block_cache::{BlockCache, BlockKind};
    for slots in [1, 2, 5, 64, 257] {
        for seed in 0..24 {
            let mut bulk = BlockCache::new(8, slots * 8, 8);
            let mut scalar = BlockCache::new(8, slots * 8, 8);
            for index in 0..slots {
                let bytes = (index as u64 + 17).to_le_bytes();
                let dirty = if (index + seed) % 4 < seed % 5 {
                    Some(if index % 2 == 0 { BlockKind::Data } else { BlockKind::Metadata })
                } else { None };
                for c in [&mut bulk, &mut scalar] {
                    c.store(index + 1, &bytes, dirty);
                    if index % 3 == 0 { c.load_record::<4>(index + 1, 0); }
                }
            }
            for (round, count) in [0, 1, slots / 2, slots, slots + 1, slots * 3 + 7].into_iter().enumerate() {
                let first = 10_000 + round * 1000;
                let payload: Vec<u8> = (0..count).flat_map(|i| ((first + i) as u64).to_le_bytes()).collect();
                bulk.store_read_misses(first, &payload);
                for (i, bytes) in payload.chunks_exact(8).enumerate() {
                    scalar.store_read_miss(first + i, bytes);
                }
                bulk.assert_same_cache_for_test(&scalar);
            }
        }
    }
}

#[test]
fn mixed_fill_never_copies_uninitialized_cached_scratch_or_replaces_dirty_bytes() {
    use block_cache::{BlockCache, BlockKind};
    let mut bulk = BlockCache::new(8, 64 * 8, 8);
    let mut scalar = BlockCache::new(8, 64 * 8, 8);
    for c in [&mut bulk, &mut scalar] {
        for index in [0, 5, 17, 63] {
            c.store(100 + index, &(index as u64 + 0xd0).to_le_bytes(), Some(BlockKind::Data));
        }
    }
    let mut scratch = vec![0xa5; 64 * 8];
    for index in 0..64 {
        if ![0, 5, 17, 63].contains(&index) {
            scratch[index * 8..(index + 1) * 8].copy_from_slice(&(index as u64 + 0x30).to_le_bytes());
        }
    }
    let plan = bulk.plan_read(100, 64).unwrap();
    let mut output = vec![0xa5; 64 * 8];
    assert!(bulk.finish_read(plan, &scratch, 0, &mut output));
    for index in 0..64 {
        if ![0, 5, 17, 63].contains(&index) {
            scalar.store_read_miss(100 + index, &scratch[index * 8..(index + 1) * 8]);
        }
        let expected = if [0, 5, 17, 63].contains(&index) { index + 0xd0 } else { index + 0x30 };
        assert_eq!(&output[index * 8..(index + 1) * 8], &(expected as u64).to_le_bytes());
    }
    bulk.assert_same_cache_for_test(&scalar);
}

#[test]
fn large_cached_transfer_copies_contiguous_extents_with_exact_bytes_and_clock_state() {
    for split in [false, true] {
        let blocks = 256;
        let mut cache = block_cache::BlockCache::new(BLOCK_SIZE, 1024 * BLOCK_SIZE, BLOCK_SIZE);
        let mut scalar = block_cache::BlockCache::new(BLOCK_SIZE, 1024 * BLOCK_SIZE, BLOCK_SIZE);
        let groups = if split { [1, 0, 3, 2] } else { [0, 1, 2, 3] };
        let payload = |block: usize| -> Vec<u8> {
            (0..BLOCK_SIZE).map(|i| ((block * 7 + i * 3) % 251) as u8).collect()
        };
        for group in groups {
            for i in group * 64..(group + 1) * 64 {
                let bytes = payload(100 + i);
                cache.store(100 + i, &bytes, None);
                scalar.store(100 + i, &bytes, None);
            }
        }
        for c in [&mut cache, &mut scalar] {
            c.store(229, &vec![0x37; BLOCK_SIZE], Some(block_cache::BlockKind::Data));
            c.take_range_copies();
        }
        for (offset, trim) in [(0, 0), (7, 14), (BLOCK_SIZE - 1, BLOCK_SIZE - 1)] {
            let len = blocks * BLOCK_SIZE - offset - trim;
            let mut output = vec![0xa5; len + 6];
            assert!(cache.load_range(100, offset, &mut output[3..3 + len]));
            let copies = cache.take_range_copies();
            let mut expected = Vec::new();
            for block in 100..100 + blocks {
                let mut bytes = vec![0; BLOCK_SIZE];
                assert!(scalar.load(block, &mut bytes));
                expected.extend_from_slice(&bytes);
            }
            assert_eq!(&output[3..3 + len], &expected[offset..offset + len]);
            assert_eq!(&output[..3], &[0xa5; 3]);
            assert_eq!(&output[3 + len..], &[0xa5; 3]);
            cache.assert_same_cache_for_test(&scalar);
            println!("LARGE-CACHE-RANGE blocks={blocks} bytes={len} split={split} copies={copies}");
            assert_eq!(copies, if split { 4 } else { 1 });
        }
    }
}

#[test]
fn read_plan_rejects_stale_cached_identity_and_bounds_before_output_stores() {
    let mut cache=block_cache::BlockCache::new(8,16,8);
    cache.store(100,&[0x31;8],None);
    let plan=cache.plan_read(100,2).unwrap();
    assert_eq!(plan.missing_runs().collect::<Vec<_>>(),[(1,1)]);
    cache.store(200,&[0x51;8],None);cache.store(201,&[0x52;8],None);
    let mut output=[0xaa;16];
    assert!(!cache.finish_read(plan,&[0x77;16],0,&mut output));
    assert_eq!(output,[0xaa;16]);
    assert!(cache.plan_read(100,0).is_none());
    assert!(cache.plan_read(100,65).is_none());
    assert!(cache.plan_read(usize::MAX,2).is_none());
    assert!(cache.plan_read(100,2).is_none());
    cache.store(100,&[0x31;8],None);
    for (offset,bytes,scratch) in [(8,1,16),(0,17,16),(0,1,15),(usize::MAX,2,16)] {
        let plan=cache.plan_read(100,2).unwrap();let mut output=vec![0xaa;bytes];
        assert!(!cache.finish_read(plan,&[0x77;16][..scratch],offset,&mut output));
        assert!(output.iter().all(|&byte|byte==0xaa));
    }
}

#[test]
fn cold_read_fill_does_not_repeat_residency_lookups_after_the_gap_scan() {
    let mut r = runtime(vec![]);
    r.block_cache.take_lookup_calls();
    read_blocks(&mut r, 100, 16).unwrap();
    let lookups = r.block_cache.take_lookup_calls();
    assert!(r.scratch.iter().all(|&byte| byte == 0x77));
    FAKE.with(|fake| assert_eq!(fake.borrow().reads, [(100, 16)]));
    for block in 100..116 {
        assert!(r.block_cache.contains(block));
    }
    println!("READ-MISS-FILL blocks=16 residency_lookups={lookups}");
    assert_eq!(lookups, 0);
}

#[test]
fn read_miss_fill_matches_original_cache_state_with_dirty_pressure_and_device_errors() {
    for slots in [1, 4, 16, 128] {
        for seed in 0..16 {
            for failure in [false, true] {
                let mut outcomes = Vec::new();
                let mut caches = Vec::new();
                for optimized in [false, true] {
                    let mut r = runtime(vec![]);
                    r.block_cache = block_cache::BlockCache::new(BLOCK_SIZE, slots * BLOCK_SIZE, BLOCK_SIZE);
                    for index in 0..slots {
                        let block = 100 + (index * 7 + seed) % 24;
                        let dirty = if (index + seed) % 3 == 0 { Some(block_cache::BlockKind::Data) } else { None };
                        if dirty.is_some() && !r.block_cache.has_room_for(block, 1) { continue; }
                        r.block_cache.store(block, &vec![index as u8; BLOCK_SIZE], dirty);
                    }
                    if failure { FAKE.with(|f| f.borrow_mut().read_error = Some(104)); }
                    let result = if optimized { read_blocks(&mut r, 100, 16) } else { read_blocks_reference(&mut r, 100, 16) };
                    outcomes.push((result, r.scratch.to_vec(), FAKE.with(|f| f.borrow().reads.clone())));
                    caches.push(r.block_cache);
                }
                assert_eq!(outcomes[0], outcomes[1], "slots={slots} seed={seed} failure={failure}");
                caches[0].assert_same_cache_for_test(&caches[1]);
            }
        }
    }
}

#[test]
fn block_slot_hints_match_tree_lookup_through_collisions_eviction_and_dirty_pressure() {
    use block_cache::{BlockCache, BlockKind};
    for slots in [1, 4, 8, 64, 257] {
        let mut actual = BlockCache::new(8, slots * 8, 8);
        let mut reference = BlockCache::new(8, slots * 8, 8);
        reference.use_tree_lookup_for_test();
        let mut seed = 0x193851u64;
        for step in 0..4000 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1);
            // Four buckets contain37 distinct identities: stale hints cannot
            // substitute another resident block, including a dirty one.
            let block = ((seed >> 23) as usize % 37) * 256 + (seed as usize % 4);
            let payload = seed.to_le_bytes();
            match step % 7 {
                0 | 1 => {
                    let mut dirty = if step < 1000 || step % 11 != 0 { None }
                        else if step % 2 == 0 { Some(BlockKind::Data) }
                        else { Some(BlockKind::Metadata) };
                    assert_eq!(actual.has_room_for(block, 1), reference.has_room_for(block, 1));
                    if dirty.is_some() && !actual.has_room_for(block, 1) {
                        // As in production, a write must reserve capacity.
                        // Keep exercising read-fill bypass under full pressure.
                        dirty = None;
                    }
                    actual.store(block, &payload, dirty);
                    reference.store(block, &payload, dirty);
                }
                2 => {
                    let mut a = [0xa5; 10];
                    let mut b = a;
                    assert_eq!(actual.load(block, &mut a[1..9]), reference.load(block, &mut b[1..9]));
                    assert_eq!(a, b);
                }
                3 => assert_eq!(actual.load_record::<4>(block, 4).copied(), reference.load_record::<4>(block, 4).copied()),
                4 => assert_eq!(actual.load_slice(block, 1, 6), reference.load_slice(block, 1, 6)),
                5 => {
                    let mut a = [0xa5; 6];
                    let mut b = a;
                    assert_eq!(actual.load_range(block, 4, &mut a[1..5]), reference.load_range(block, 4, &mut b[1..5]));
                    assert_eq!(a, b);
                }
                _ => {
                    let mut a = [0xa5; 8];
                    let mut b = a;
                    assert_eq!(actual.load_prefix_and_gap(block, 1, &mut a), reference.load_prefix_and_gap(block, 1, &mut b));
                    assert_eq!(a, b);
                }
            }
            if step % 17 == 0 {
                actual.assert_same_cache_for_test(&reference);
            }
        }
        actual.assert_same_cache_for_test(&reference);
    }
}

#[test]
fn unrepresentable_hint_slots_keep_the_unbounded_tree_fallback() {
    let mut cache = block_cache::BlockCache::new(4, 65537 * 4, 4);
    for block in 0..65537 {
        cache.store(block, &(block as u32).to_le_bytes(), None);
    }
    for block in [0, 1, 65534, 65535, 65536, 65537] {
        let mut bytes = [0xa5; 4];
        assert_eq!(cache.load(block, &mut bytes), block < 65537);
        if block < 65537 {
            assert_eq!(u32::from_le_bytes(bytes), block as u32);
        } else {
            assert_eq!(bytes, [0xa5; 4]);
        }
    }
}

#[test]
fn batched_prefix_reads_match_scalar_io_scratch_failure_prefix_and_clock_under_pressure() {
    fn run(optimized: bool, slots: usize, seed: usize, failure: bool)
        -> (Result<(),RequestError>,Vec<u8>,Vec<(usize,usize)>,Vec<bool>,Vec<(usize,Vec<u8>)>) {
        let mut r = runtime(vec![]);
        r.block_cache = block_cache::BlockCache::new(BLOCK_SIZE, slots*BLOCK_SIZE, BLOCK_SIZE);
        for index in 0..slots {
            let block = 100 + (index * 7 + seed) % 20;
            let dirty = if (index + seed) % 5 == 0 { Some(block_cache::BlockKind::Data) } else { None };
            r.block_cache.store(block, &vec![(index + 1) as u8;BLOCK_SIZE], dirty);
        }
        if failure { FAKE.with(|f| f.borrow_mut().read_error=Some(104)); }
        let result = if optimized { read_blocks(&mut r,100,16) }
            else { read_blocks_reference(&mut r,100,16) };
        let scratch = r.scratch.to_vec();
        let reads = FAKE.with(|f| f.borrow().reads.clone());
        let mut residency = vec![];
        for fresh in 200..208 {
            r.block_cache.store(fresh, &vec![fresh as u8;BLOCK_SIZE], None);
            residency.extend((100..208).map(|block| r.block_cache.contains(block)));
        }
        let mut payload = vec![];
        for block in 100..208 {
            let mut bytes = vec![0xa5;BLOCK_SIZE];
            if r.block_cache.load(block,&mut bytes) { payload.push((block,bytes)); }
        }
        (result,scratch,reads,residency,payload)
    }
    let mut observed_failure = false;
    for slots in [1,4,8,16] {
        for seed in 0..20 {
            for failure in [false,true] {
                let actual = run(true,slots,seed,failure);
                let expected = run(false,slots,seed,failure);
                observed_failure |= expected.0.is_err();
                assert_eq!(actual,expected,
                    "slots={slots} seed={seed} failure={failure}");
            }
        }
    }
    assert!(observed_failure);
}

#[test]
fn writeback_preserves_entire_staged_scratch_across_dirty_sizes_kinds_and_errors() {
    for count in [1,2,15,16,17,32] {
        for pattern in 0..3 {
            for failure in 0..4 {
                let mut runtime = runtime(vec![]);
                let mut cache = block_cache::BlockCache::new(BLOCK_SIZE, 32 * BLOCK_SIZE, BUFFER_SIZE);
                for index in 0..count {
                    let kind = if pattern == 0 || (pattern == 2 && index % 2 == 0) {
                        block_cache::BlockKind::Data
                    } else {
                        block_cache::BlockKind::Metadata
                    };
                    // Sparse and mixed passes repeatedly reuse the scratch prefix.
                    let block = 100 + index * if pattern == 2 { 2 } else { 1 };
                    cache.store(block, &vec![index as u8; BLOCK_SIZE], Some(kind));
                }
                for (index, byte) in runtime.scratch.iter_mut().enumerate() {
                    *byte = (index.wrapping_mul(71) ^ (index / 31)) as u8;
                }
                let staged = runtime.scratch.to_vec();
                FAKE.with(|f| {
                    let mut f = f.borrow_mut();
                    match failure {
                        1 => f.write_result = Some(Ok(BLOCK_SIZE - 1)),
                        2 => f.write_result = Some(Err(RequestError::Transport)),
                        3 => f.flush_error = Some(RequestError::Transport),
                        _ => {}
                    }
                });
                let expected = match failure {
                    0 => Ok(()),
                    1 => Err(RequestError::Protocol),
                    _ => Err(RequestError::Transport),
                };
                assert_eq!(cache.flush(1, &mut runtime.scratch[..], 1), expected);
                assert_eq!(&runtime.scratch[..], staged);
                assert_eq!(cache.is_dirty(), failure != 0);
                let events = FAKE.with(|f| f.borrow().events.clone());
                assert_eq!(cache.flush(1, &mut runtime.scratch[..], 1), expected);
                assert_eq!(&runtime.scratch[..], staged);
                FAKE.with(|f| assert_eq!(f.borrow().events, events));
                for index in 0..count {
                    let mut bytes = vec![0xa5; BLOCK_SIZE];
                    let block = 100 + index * if pattern == 2 { 2 } else { 1 };
                    assert!(cache.load(block, &mut bytes));
                    assert!(bytes.iter().all(|b| *b == index as u8));
                }
            }
        }
    }
}

#[test]
fn write_reservation_matches_old_per_block_predicate_for_sparse_mixed_dirty_states() {
    let blocks = [0,1,2,4,5,7,20,23];
    for step in 0u32..5000 {
        let state = if step == 0 { 0xffff } else { step.wrapping_mul(40503) & 0xffff };
        let mut cache = block_cache::BlockCache::new(4, 8 * 4, 4);
        let mut dirty = std::collections::BTreeSet::new();
        let mut present = std::collections::BTreeMap::new();
        for (i, &block) in blocks.iter().enumerate() {
            let kind = (state >> (i * 2)) & 3;
            if kind == 0 { continue; }
            let data = [block as u8; 4];
            let write = match kind {
                2 => Some(block_cache::BlockKind::Data),
                3 => Some(block_cache::BlockKind::Metadata),
                _ => None,
            };
            if write.is_some() { dirty.insert(block); }
            present.insert(block, data);
            cache.store(block, &data, write);
        }
        for start in [0,1,2,5,7,19,20,21,23,24,usize::MAX - 128] {
            for count in [0,1,2,3,7,8,9,32,128] {
                let expected = (start..start + count).filter(|block| !dirty.contains(block)).count() <= 8 - dirty.len();
                assert_eq!(cache.has_room_for(start, count), expected, "state={state:x} start={start} count={count}");
            }
        }
        // A reservation probe cannot change payload, residency or dirty state.
        for block in 0..25 {
            let mut data = [0xa5; 4];
            assert_eq!(cache.load(block, &mut data), present.contains_key(&block));
            assert_eq!(data, present.get(&block).copied().unwrap_or([0xa5; 4]));
        }
        assert_eq!(cache.is_dirty(), !dirty.is_empty());
    }
    let cache = block_cache::BlockCache::new(4, 32, 4);
    if cfg!(debug_assertions) {
        assert!(std::panic::catch_unwind(|| cache.has_room_for(usize::MAX - 2, 8)).is_err());
    } else {
        assert_eq!(cache.has_room_for(usize::MAX - 2, 8), true);
    }
}

#[test]
fn missing_run_seek_keeps_exact_device_batches_scratch_and_dirty_payload() {
    for mask in 0u32..256 {
        let mut runtime = runtime(vec![]);
        for offset in 0..8 {
            if mask & (1 << offset) != 0 {
                runtime.block_cache.store(100 + offset, &vec![offset as u8; BLOCK_SIZE],
                    if offset % 2 == 0 { Some(block_cache::BlockKind::Metadata) } else { None });
            }
        }
        let mut expected_reads = vec![];
        let mut offset = 0;
        while offset < 8 {
            if mask & (1 << offset) != 0 {
                offset += 1;
                continue;
            }
            let first = offset;
            while offset < 8 && mask & (1 << offset) == 0 { offset += 1; }
            expected_reads.push((100 + first, offset - first));
        }
        read_blocks(&mut runtime, 100, 8).unwrap();
        FAKE.with(|f| assert_eq!(f.borrow().reads, expected_reads));
        for offset in 0..8 {
            let expected = if mask & (1 << offset) != 0 { offset as u8 } else { 0x77 };
            assert!(runtime.scratch[offset * BLOCK_SIZE..(offset + 1) * BLOCK_SIZE].iter().all(|b| *b == expected));
        }
        assert!(runtime.scratch[8 * BLOCK_SIZE..].iter().all(|b| *b == 0xcc));
        let mut dirty = [0xa5; BLOCK_SIZE];
        for offset in 0..8 {
            assert!(runtime.block_cache.load(100 + offset, &mut dirty));
            let expected = if mask & (1 << offset) != 0 { offset as u8 } else { 0x77 };
            assert!(dirty.iter().all(|b| *b == expected));
        }
    }
}

#[test]
fn prefix_and_gap_match_scalar_search_for_every_small_residency_pattern() {
    for mask in 0u32..256 {
        let mut cache = block_cache::BlockCache::new(4, 64, 4);
        for offset in 0..8 {
            if mask & (1 << offset) != 0 {
                cache.store(100 + offset, &[offset as u8; 4],
                    if offset % 2 == 0 { Some(block_cache::BlockKind::Data) } else { None });
            }
        }
        cache.store(90, &[0; 4], None);
        cache.store(110, &[0; 4], None);
        for start in 95..115 {
            for count in 0..20 {
                let prefix = (0..count).take_while(|offset| cache.contains(start + offset)).count();
                let next = (prefix..count).find(|offset| cache.contains(start + offset)).unwrap_or(count);
                let mut target = vec![0xa5; count * 4 + 8];
                assert_eq!(cache.load_prefix_and_gap(start, count, &mut target[4..4+count*4]), (prefix,next),
                    "mask={mask} start={start} count={count}");
                for index in 0..prefix {
                    let number = start + index;
                    let value = if (100..108).contains(&number) { (number - 100) as u8 } else { 0 };
                    assert_eq!(&target[4+index*4..8+index*4], &[value;4]);
                }
                assert!(target[..4].iter().chain(&target[4+prefix*4..]).all(|b| *b==0xa5));
            }
        }
    }
    let mut cache = block_cache::BlockCache::new(4, 16, 4);
    let mut target = [0xa5;32];
    assert_eq!(cache.load_prefix_and_gap(0, 8, &mut target), (0,8));
    cache.store(usize::MAX - 1, &[1; 4], None);
    assert_eq!(cache.load_prefix_and_gap(usize::MAX - 8, 8, &mut target), (0,7));
    assert_eq!(cache.load_prefix_and_gap(usize::MAX, 0, &mut []), (0,0));
}

#[test]
fn pointer_reads_fill_cold_cache_then_read_current_dirty_bytes_without_touching_scratch() {
    let mut runtime=runtime(vec![]);
    let data: Vec<_>=(0..BLOCK_SIZE).map(|i|(i%251) as u8).collect();
    FAKE.with(|f|f.borrow_mut().disk[40*BLOCK_SIZE..41*BLOCK_SIZE].copy_from_slice(&data));
    assert_eq!(read_block_u32(&mut runtime,40,3).unwrap(),u32::from_le_bytes(data[3..7].try_into().unwrap()));
    FAKE.with(|f|assert_eq!(f.borrow().reads,[(40,1)]));
    runtime.scratch.fill(0xa5);
    for offset in [0,3,BLOCK_SIZE-4] {
        assert_eq!(read_block_u32(&mut runtime,40,offset).unwrap(),u32::from_le_bytes(data[offset..offset+4].try_into().unwrap()));
        assert!(runtime.scratch.iter().all(|b|*b==0xa5));
    }
    runtime.block_cache.store(40,&vec![0x36;BLOCK_SIZE],Some(block_cache::BlockKind::Metadata));
    assert_eq!(read_block_u32(&mut runtime,40,12).unwrap(),0x36363636);
    assert!(runtime.block_cache.is_dirty());
    assert!(runtime.scratch.iter().all(|b|*b==0xa5));
    FAKE.with(|f|{let f=f.borrow();assert_eq!(f.reads,[(40,1)]);assert!(f.writes.is_empty());});
}

#[test]
fn pointer_reads_validate_even_cached_invalid_blocks_and_offsets_before_io() {
    let mut runtime=runtime(vec![]);
    runtime.block_cache.store(usize::MAX,&vec![0;BLOCK_SIZE],None);
    runtime.block_cache.store(runtime.block_count,&vec![0;BLOCK_SIZE],None);
    for (block,offset) in [(40,BLOCK_SIZE-3),(40,usize::MAX),(usize::MAX,0),(runtime.block_count,0)] {
        assert_eq!(read_block_u32(&mut runtime,block,offset),Err(RequestError::InvalidArgument));
    }
    assert!(runtime.scratch.iter().all(|b|*b==0xcc));
    let mut out=[0xa5;4];
    assert!(!runtime.block_cache.load_range(usize::MAX,0,&mut out));
    assert_eq!(out,[0xa5;4]);
    FAKE.with(|f|assert!(f.borrow().reads.is_empty()));
}

#[test]
fn single_block_slice_reads_keep_clock_eviction_equivalent_to_full_loads() {
    let mut full=block_cache::BlockCache::new(BLOCK_SIZE,4*BLOCK_SIZE,BLOCK_SIZE);
    let mut slice=block_cache::BlockCache::new(BLOCK_SIZE,4*BLOCK_SIZE,BLOCK_SIZE);
    let mut record=block_cache::BlockCache::new(BLOCK_SIZE,4*BLOCK_SIZE,BLOCK_SIZE);
    let mut view=block_cache::BlockCache::new(BLOCK_SIZE,4*BLOCK_SIZE,BLOCK_SIZE);
    let data=vec![0x37;BLOCK_SIZE];let mut whole=vec![0;BLOCK_SIZE];let mut word=[0;4];
    for i in 0..100 {
        full.store(i,&data,None);slice.store(i,&data,None);record.store(i,&data,None);
        view.store(i,&data,None);
        for old in [i,i.saturating_sub(2),i.saturating_sub(5)] {
            let hit=full.load(old,&mut whole);
            assert_eq!(hit,slice.load_range(old,7,&mut word));
            assert_eq!(hit,record.load_record::<100>(old,7).is_some());
            assert_eq!(hit,view.load_slice(old,7,100).is_some());
        }
        for old in 0..=i {
            assert_eq!(full.contains(old),slice.contains(old));
            assert_eq!(full.contains(old),record.contains(old));
            assert_eq!(full.contains(old),view.contains(old));
        }
    }
}

#[test]
fn cached_record_views_bound_the_range_and_observe_replacement_and_dirty_updates() {
    let mut r=runtime(vec![]);let data:Vec<_>=(0..BLOCK_SIZE).map(|i|(i%251) as u8).collect();
    r.block_cache.store(40,&data,None);
    assert_eq!(r.block_cache.load_record::<100>(40,13).unwrap(),&data[13..113]);
    assert!(r.block_cache.load_record::<100>(40,BLOCK_SIZE-99).is_none());
    assert!(r.block_cache.load_record::<100>(40,usize::MAX).is_none());
    assert!(r.block_cache.load_record::<100>(41,0).is_none());
    r.block_cache.store(usize::MAX,&data,None);
    assert!(r.block_cache.load_record::<100>(usize::MAX,0).is_none());
    r.block_cache.store(40,&vec![0x36;BLOCK_SIZE],Some(block_cache::BlockKind::Metadata));
    assert_eq!(r.block_cache.load_record::<100>(40,BLOCK_SIZE-100).unwrap(),&[0x36;100]);
    assert!(r.block_cache.is_dirty());assert!(r.scratch.iter().all(|b|*b==0xcc));
}

#[test]
fn cached_range_orders_physical_blocks_and_copies_only_requested_bytes() {
    let mut runtime = runtime(vec![]);
    for block in [103, 100, 102, 101] {
        runtime.block_cache.store(block, &vec![block as u8; BLOCK_SIZE], None);
    }
    let mut output = vec![0xaa; 3 * BLOCK_SIZE + 19];
    assert!(runtime.block_cache.load_range(100, 7, &mut output[3..3 * BLOCK_SIZE + 11]));
    for (index, byte) in output.iter().copied().enumerate() {
        let expected = if (3..3 * BLOCK_SIZE + 11).contains(&index) {
            (100 + (index - 3 + 7) / BLOCK_SIZE) as u8
        } else {
            0xaa
        };
        assert_eq!(byte, expected, "offset {index}");
    }
}

#[test]
fn a_missing_cached_block_leaves_the_entire_destination_untouched() {
    for missing in 100..104 {
        let mut runtime = runtime(vec![]);
        for block in 100..104 {
            if block != missing {
                runtime.block_cache.store(block, &vec![block as u8; BLOCK_SIZE], None);
            }
        }
        let mut output = vec![0xaa; 4 * BLOCK_SIZE - 14];
        assert!(!runtime.block_cache.load_range(100, 7, &mut output));
        assert!(output.iter().all(|byte| *byte == 0xaa));
    }
}

#[test]
fn cached_range_rejects_invalid_offsets_and_block_overflow_without_copying() {
    let mut runtime = runtime(vec![]);
    runtime.block_cache.store(100, &vec![0x38; BLOCK_SIZE], None);
    let mut output = vec![0xaa; 2 * BLOCK_SIZE];
    assert!(!runtime.block_cache.load_range(100, BLOCK_SIZE, &mut output));
    assert!(!runtime.block_cache.load_range(usize::MAX, 0, &mut output));
    assert!(output.iter().all(|byte| *byte == 0xaa));
    assert!(runtime.block_cache.load_range(100, 3, &mut []));
}

#[test]
fn bounded_and_large_cached_ranges_keep_physical_order_partial_edges_and_current_dirty_bytes() {
    for blocks in [2, 3, 16, 63, 64, 65, 129, 256] {
        let mut cache = block_cache::BlockCache::new(BLOCK_SIZE, (blocks + 8) * BLOCK_SIZE, BLOCK_SIZE);
        let payload = |block: usize| -> Vec<u8> {
            (0..BLOCK_SIZE).map(|i| ((block * 7 + i * 3) % 251) as u8).collect()
        };
        for block in (100..100 + blocks).rev() { cache.store(block, &payload(block), None); }
        let changed = 100 + blocks / 2;
        cache.store(changed, &vec![0x37; BLOCK_SIZE], Some(block_cache::BlockKind::Data));
        let len = blocks * BLOCK_SIZE - 21;
        let mut output = vec![0xa5; len + 6];
        assert!(cache.load_range(100, 7, &mut output[3..3 + len]));
        assert_eq!(&output[..3], &[0xa5; 3]);
        assert_eq!(&output[3 + len..], &[0xa5; 3]);
        for (i, &byte) in output[3..3 + len].iter().enumerate() {
            let block = 100 + (i + 7) / BLOCK_SIZE;
            let offset = (i + 7) % BLOCK_SIZE;
            let expected = if block == changed { 0x37 } else { ((block * 7 + offset * 3) % 251) as u8 };
            assert_eq!(byte, expected);
        }
        assert!(cache.is_dirty());
    }
}

#[test]
fn missing_blocks_on_either_side_of_slot_bound_leave_output_and_clock_state_unchanged() {
    for blocks in [2, 16, 64, 65, 129, 256] {
        for missing in [0, blocks / 2, blocks - 1] {
            let capacity = blocks + 8;
            let mut range = block_cache::BlockCache::new(BLOCK_SIZE, capacity * BLOCK_SIZE, BLOCK_SIZE);
            let mut untouched = block_cache::BlockCache::new(BLOCK_SIZE, capacity * BLOCK_SIZE, BLOCK_SIZE);
            for block in (100..100 + blocks).rev().filter(|block| *block != 100 + missing) {
                let data = vec![block as u8; BLOCK_SIZE];
                range.store(block, &data, None); untouched.store(block, &data, None);
            }
            let mut output = vec![0xa5; blocks * BLOCK_SIZE - 14];
            assert!(!range.load_range(100, 7, &mut output));
            assert!(output.iter().all(|v| *v == 0xa5));
            // Drive CLOCK after the miss. A cached prefix must not receive
            // second chances that the untouched control never received.
            for block in 1000..1000 + 2 * capacity {
                let data = vec![0x61; BLOCK_SIZE];
                range.store(block, &data, None); untouched.store(block, &data, None);
                for old in (100..100 + blocks).chain(1000..=block) {
                    assert_eq!(range.contains(old), untouched.contains(old));
                }
            }
        }
    }
}

#[test]
fn multi_block_slot_capture_keeps_clock_eviction_equal_to_individual_cached_reads() {
    for blocks in [2, 16, 64, 65, 256] {
      for forward in [false, true] {
        let capacity = blocks + 8;
        let mut range = block_cache::BlockCache::new(BLOCK_SIZE, capacity * BLOCK_SIZE, BLOCK_SIZE);
        let mut scalar = block_cache::BlockCache::new(BLOCK_SIZE, capacity * BLOCK_SIZE, BLOCK_SIZE);
        let mut order: Vec<_> = (100..100 + blocks).collect();
        if !forward { order.reverse(); }
        for block in order {
            let data = vec![block as u8; BLOCK_SIZE];
            range.store(block, &data, None); scalar.store(block, &data, None);
        }
        let mut whole = vec![0; BLOCK_SIZE];
        let mut output = vec![0; blocks * BLOCK_SIZE - 14];
        for round in 0..2 * capacity {
            if range.load_range(100, 7, &mut output) {
                for block in 100..100 + blocks { assert!(scalar.load(block, &mut whole)); }
            }
            let new = 1000 + round;
            let data = vec![round as u8; BLOCK_SIZE];
            range.store(new, &data, None); scalar.store(new, &data, None);
            for old in (100..100 + blocks).chain(1000..=new) {
                assert_eq!(range.contains(old), scalar.contains(old));
            }
        }
      }
    }
}

#[test]
fn contiguous_and_split_cache_extents_copy_exact_partial_edges_and_current_dirty_data() {
    for size in [1usize, 4, 1024, 4096] {
        for blocks in [2, 3, 16, 63, 64, 65, 256, 257] {
            let orders: Vec<Vec<usize>> = vec![
                (0..blocks).collect(),
                (0..blocks).rev().collect(),
                (0..blocks).step_by(2).chain((1..blocks).step_by(2)).collect(),
                (0..blocks).collect::<Vec<_>>().chunks(3).rev().flatten().copied().collect(),
            ];
            for order in orders {
                let mut cache = block_cache::BlockCache::new(size, (blocks + 8) * size, size);
                let payload = |block: usize| -> Vec<u8> {
                    (0..size).map(|i| ((block * 7 + i * 3) % 251) as u8).collect()
                };
                for index in order { cache.store(100 + index, &payload(100 + index), None); }
                let changed = 100 + blocks / 2;
                cache.store(changed, &vec![0x37; size], Some(block_cache::BlockKind::Data));
                for offset in [0, size / 2, size - 1] {
                    for trim in [0, size - 1] {
                        let len = blocks * size - offset - trim;
                        let mut output = vec![0xa5; len + 6];
                        assert!(cache.load_range(100, offset, &mut output[3..3 + len]));
                        assert_eq!(&output[..3], &[0xa5; 3]);
                        assert_eq!(&output[3 + len..], &[0xa5; 3]);
                        for (i, &byte) in output[3..3 + len].iter().enumerate() {
                            let block = 100 + (i + offset) / size;
                            let within = (i + offset) % size;
                            let expected = if block == changed { 0x37 } else { ((block * 7 + within * 3) % 251) as u8 };
                            assert_eq!(byte, expected, "size={size} blocks={blocks} offset={offset} trim={trim}");
                        }
                        assert!(cache.is_dirty());
                    }
                }
            }
        }
    }
}

#[test]
fn metadata_write_attempts_invalidate_directory_positions_but_data_writes_do_not() {
    let mut runtime = runtime(vec![]);
    write_block(&mut runtime, 32).unwrap();
    assert_eq!(runtime.directory_invalidations, 1);
    write_blocks(&mut runtime, 40, 2).unwrap();
    assert_eq!(runtime.directory_invalidations, 1);
    assert!(write_block(&mut runtime, usize::MAX).is_err());
    assert_eq!(runtime.directory_invalidations, 2);
}

#[test]
fn regular_inode_table_writes_keep_metadata_ordering_without_invalidating_cursors() {
    let mut runtime = runtime(vec![]);
    runtime.scratch[..BLOCK_SIZE].fill(0x35);
    write_inode_table_block(&mut runtime, 32).unwrap();
    assert_eq!(runtime.directory_invalidations, 0);
    runtime.scratch[..BLOCK_SIZE].fill(0x24);
    write_blocks(&mut runtime, 40, 1).unwrap();
    flush_blocks(&mut runtime).unwrap();
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.writes, [(40, 1), (32, 1)]);
        assert!(fake.durable[32 * BLOCK_SIZE..33 * BLOCK_SIZE].iter().all(|&b| b == 0x35));
    });
    assert!(write_inode_table_block(&mut runtime, usize::MAX).is_err());
    assert_eq!(runtime.directory_invalidations, 0);
    assert!(write_block(&mut runtime, usize::MAX).is_err());
    assert_eq!(runtime.directory_invalidations, 1);
}

#[test]
fn each_block_in_a_batch_gets_its_own_cache_contents() {
    let mut runtime = runtime(vec![]);
    for i in 0..4 {
        runtime.scratch[i * BLOCK_SIZE..(i + 1) * BLOCK_SIZE].fill(i as u8 + 1);
    }
    write_blocks(&mut runtime, 100, 4).unwrap();
    for i in 0..4 {
        runtime.scratch.fill(0);
        read_block(&mut runtime, 100 + i).unwrap();
        assert!(runtime.scratch[..BLOCK_SIZE]
            .iter()
            .all(|b| *b == i as u8 + 1));
    }
    FAKE.with(|fake| assert!(fake.borrow().reads.is_empty()));
}

#[test]
fn short_or_failed_write_retains_dirty_data_and_is_not_retried() {
    for result in [Ok(BLOCK_SIZE), Err(RequestError::Transport)] {
        let mut runtime = runtime(vec![]);
        FAKE.with(|fake| fake.borrow_mut().write_result = Some(result));
        runtime.scratch[..2 * BLOCK_SIZE].fill(0x32);
        write_blocks(&mut runtime, 100, 2).unwrap();
        assert!(flush_blocks(&mut runtime).is_err());
        assert!(runtime.block_cache.is_dirty());
        assert!(flush_blocks(&mut runtime).is_err());
        assert!(write_block(&mut runtime, 105).is_err());
        read_blocks(&mut runtime, 100, 2).unwrap();
        assert!(runtime.scratch[..2 * BLOCK_SIZE].iter().all(|b| *b == 0x32));
        FAKE.with(|fake| assert_eq!(fake.borrow().writes.len(), 1));
    }
}

#[test]
fn zeroing_never_reads_disk_and_rejects_invalid_targets() {
    let mut runtime = runtime(vec![]);
    zero_block(&mut runtime, 100).unwrap();
    assert_eq!(
        zero_block(&mut runtime, 1024),
        Err(RequestError::InvalidArgument)
    );
    flush_blocks(&mut runtime).unwrap();
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert!(fake.reads.is_empty());
        assert_eq!(fake.writes, [(100, 1)]);
        assert!(fake.disk[100 * BLOCK_SIZE..101 * BLOCK_SIZE]
            .iter()
            .all(|b| *b == 0));
    });
}

#[test]
fn invalid_block_runs_fail_before_ipc() {
    let mut runtime = runtime(vec![]);
    for (block, count) in [
        (100, 0),
        (1023, 2),
        (usize::MAX, 2),
        (100, 17),
        (0, usize::MAX),
    ] {
        assert_eq!(
            write_blocks(&mut runtime, block, count),
            Err(RequestError::InvalidArgument)
        );
    }
    FAKE.with(|fake| assert!(fake.borrow().writes.is_empty()));
}

#[test]
fn short_reads_survive_bulk_churn_without_losing_a_cached_overwrite() {
    let window = 64 * BLOCK_SIZE;
    let mut rt = runtime_with_window(vec![], window, window);
    // The mount can already have live metadata when it learns the geometry.
    block_io::read_blocks(&mut rt, 1, 1).unwrap();
    rt.block_cache.reserve_short_reads(2 * window, 0);
    for b in [64, 128, 192] {
        block_io::read_blocks(&mut rt, b, 64).unwrap();
    }
    assert!(rt.block_cache.contains(1));
    assert!(!rt.block_cache.contains(64));
    assert!(rt.block_cache.contains(192));
    FAKE.with_borrow_mut(|fake| {
        fake.events.clear();
        fake.reads.clear();
    });
    block_io::read_blocks(&mut rt, 1, 1).unwrap();
    block_io::read_blocks(&mut rt, 192, 64).unwrap();
    FAKE.with_borrow(|fake| {
        assert!(fake.events.is_empty());
        assert!(fake.reads.is_empty());
    });

    // A small overwrite targets the one indexed copy in the bulk ring.
    rt.block_cache.store(193, &[42; BLOCK_SIZE], Some(block_cache::BlockKind::Data));
    block_io::read_blocks(&mut rt, 256, 64).unwrap();
    assert!(rt.block_cache.load(193, &mut rt.scratch[..BLOCK_SIZE]));
    assert_eq!(&rt.scratch[..BLOCK_SIZE], &[42; BLOCK_SIZE]);
    rt.block_cache.flush(1, &mut rt.scratch, 1).unwrap();
    FAKE.with_borrow(|fake| assert_eq!(&fake.durable[193 * BLOCK_SIZE..194 * BLOCK_SIZE], &[42; BLOCK_SIZE]));
}

#[test]
fn recurring_bulk_reads_can_wrap_a_transfer_window_without_evicting_each_other() {
    let window = 128 * BLOCK_SIZE;
    let mut rt = runtime_with_window(vec![], window, window);
    // Include a resident mount block before splitting the replacement rings.
    block_io::read_blocks(&mut rt, 1, 1).unwrap();
    rt.block_cache.reserve_short_reads(3 * window, 0);
    assert_eq!(rt.block_cache.io_budget_bytes(), window);
    for b in [64, 192, 320] {
        FAKE.with_borrow_mut(|fake| {
            fake.disk[b * BLOCK_SIZE..(b + 64) * BLOCK_SIZE].fill((b / 64) as u8);
        });
        block_io::read_blocks(&mut rt, b, 64).unwrap();
    }
    FAKE.with_borrow_mut(|fake| fake.reads.clear());
    for b in [64, 192, 320] {
        block_io::read_blocks(&mut rt, b, 64).unwrap();
        assert!(rt.scratch[..64 * BLOCK_SIZE].iter().all(|&v| v == (b / 64) as u8));
    }
    block_io::read_blocks(&mut rt, 1, 1).unwrap();
    FAKE.with_borrow(|fake| assert!(fake.reads.is_empty()));

    // Dirty overwrites stay pinned even while both bulk windows turn over.
    rt.block_cache.store(65, &[42; BLOCK_SIZE], Some(block_cache::BlockKind::Data));
    for b in [448, 576, 704] {
        block_io::read_blocks(&mut rt, b, 128).unwrap();
    }
    assert!(rt.block_cache.contains(1));
    assert!(rt.block_cache.load(65, &mut rt.scratch[..BLOCK_SIZE]));
    assert_eq!(&rt.scratch[..BLOCK_SIZE], &[42; BLOCK_SIZE]);
    rt.block_cache.flush(1, &mut rt.scratch, 1).unwrap();
    FAKE.with_borrow(|fake| assert_eq!(&fake.durable[65 * BLOCK_SIZE..66 * BLOCK_SIZE], &[42; BLOCK_SIZE]));
}

#[test]
fn recurring_bulk_reads_borrow_clean_slots_then_yield_to_dirty_pressure() {
    let window = 64 * BLOCK_SIZE;
    let mut rt = runtime_with_window(vec![], window, window);
    rt.block_cache.reserve_short_reads(8 * window, 0);
    block_io::read_blocks(&mut rt, 1, 1).unwrap();
    for block in (64..320).step_by(64) {
        block_io::read_blocks(&mut rt, block, 64).unwrap();
    }
    FAKE.with_borrow_mut(|fake| fake.reads.clear());
    for block in (64..320).step_by(64) {
        block_io::read_blocks(&mut rt, block, 64).unwrap();
    }
    FAKE.with_borrow(|fake| assert!(fake.reads.is_empty()));
    assert!(rt.block_cache.contains(1));

    // Pin an overwrite in the bulk ring, grow the short ring past the
    // bulk hand, and force a wrap in the remaining clean slots.
    rt.scratch.fill(91);
    block_io::write_blocks(&mut rt, 65, 1).unwrap();
    for block in (320..640).step_by(64) {
        rt.scratch.fill(37);
        block_io::write_blocks(&mut rt, block, 64).unwrap();
    }
    assert_eq!(rt.block_cache.dirty_blocks(), 321);
    for block in (640..896).step_by(64) {
        block_io::read_blocks(&mut rt, block, 64).unwrap();
    }
    block_io::read_blocks(&mut rt, 65, 1).unwrap();
    assert!(rt.scratch[..BLOCK_SIZE].iter().all(|&b| b == 91));
    block_io::flush_blocks(&mut rt).unwrap();
    block_io::read_blocks(&mut rt, 2, 1).unwrap();
    FAKE.with_borrow(|fake| {
        assert!(fake.durable[65 * BLOCK_SIZE..66 * BLOCK_SIZE].iter().all(|&b| b == 91));
        assert!(fake.durable[320 * BLOCK_SIZE..640 * BLOCK_SIZE].iter().all(|&b| b == 37));
    });
}

#[test]
fn mixed_clock_evictions_preserve_partial_reads_and_durable_overwrites() {
    const WINDOW: usize = 96 * BLOCK_SIZE;
    // Exercise the original CLOCK, both sides of the split threshold and
    // the mount's normal ratio. The reference bytes never depend on cache
    // residency, read planning or writeback timing.
    for windows in [0, 1, 2, 3, 8] {
        let mut rt = runtime_with_window(vec![], WINDOW, WINDOW);
        rt.block_cache.reserve_short_reads(windows * WINDOW, 0);
        let mut expected = FAKE.with_borrow_mut(|fake| {
            for (index, byte) in fake.disk.iter_mut().enumerate() {
                *byte = (index ^ (index >> 10) ^ (index >> 18)) as u8;
            }
            fake.durable.copy_from_slice(&fake.disk);
            fake.disk.clone()
        });
        let mut output = vec![0; WINDOW];
        let mut seed = 42u32;
        for step in 0..512 {
            seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
            let blocks = [1, 8, 63, 64, 65, 96][step % 6];
            let block = 1 + seed as usize % (rt.block_count - blocks);
            let bytes = blocks * BLOCK_SIZE;
            let start = block * BLOCK_SIZE;
            if step % 5 == 0 {
                rt.scratch[..bytes].fill((seed >> 24) as u8);
                expected[start..start + bytes].copy_from_slice(&rt.scratch[..bytes]);
                block_io::overwrite_file_blocks(&mut rt, 42, block, blocks).unwrap();
            } else {
                let offset = (seed >> 16) as usize % (BLOCK_SIZE / 2);
                let len = bytes - offset - 13;
                block_io::read_blocks_into(&mut rt, block, blocks, offset, &mut output[..len],
                    step % 3 == 0).unwrap();
                assert!(output[..len] == expected[start + offset..start + offset + len],
                    "windows={windows} step={step}");
            }
        }
        block_io::flush_blocks(&mut rt).unwrap();
        FAKE.with_borrow(|fake| assert!(fake.durable == expected, "windows={windows}"));
    }
}

#[test]
fn one_window_reserve_handles_a_fully_dirty_bulk_ring() {
    let window = 64 * BLOCK_SIZE;
    let mut rt = runtime_with_window(vec![], window, window);
    rt.block_cache.reserve_short_reads(window, 0);
    assert_eq!(rt.block_cache.io_budget_bytes(), window);
    block_io::read_blocks(&mut rt, 64, 64).unwrap();
    for b in 64..128 {
        rt.block_cache.store(b, &[1; BLOCK_SIZE], Some(block_cache::BlockKind::Data));
    }
    assert!(!rt.block_cache.has_room_for(2, 1));
    assert!(rt.block_cache.has_room_for(64, 64));
    block_io::read_blocks(&mut rt, 128, 64).unwrap();
    assert_eq!(&*rt.scratch, &vec![0x77; window]);
    block_io::read_blocks(&mut rt, 2, 1).unwrap();
    assert!(rt.block_cache.contains(2));
    block_io::read_blocks(&mut rt, 64, 64).unwrap();
    assert_eq!(&*rt.scratch, &vec![1; window]);
    assert_eq!(rt.block_cache.dirty_blocks(), 64);
}

#[test]
fn oversized_read_reserve_keeps_existing_clock_and_geometry() {
    let mut cache = block_cache::BlockCache::new(BLOCK_SIZE, 2 * BLOCK_SIZE, BLOCK_SIZE);
    cache.store(8, &[13; BLOCK_SIZE], None);
    cache.reserve_short_reads(usize::MAX, 0);
    assert_eq!(cache.io_budget_bytes(), 2 * BLOCK_SIZE);
    let mut data = [0; BLOCK_SIZE];
    assert!(cache.load(8, &mut data));
    assert_eq!(data, [13; BLOCK_SIZE]);
    for b in 9..12 { cache.store(b, &data, None); }
    assert!(!cache.contains(8));
}

#[test]
fn dirty_windows_flush_in_transfer_sized_runs_before_metadata() {
    for (reserved, windows) in [(3, 2), (8, 6)] {
        for fail in [false, true] {
            check_pressure_writeback(reserved, windows, fail);
        }
    }
}

fn check_pressure_writeback(reserved: usize, windows: usize, fail: bool) {
    let window = 4 * BLOCK_SIZE;
    let mut rt = runtime_with_window(vec![], window, window);
    rt.block_cache.reserve_short_reads(reserved * window, 0);
    assert_eq!(rt.block_cache.io_budget_bytes(), window);
    rt.scratch.fill(1);
    block_io::write_inode_table_block(&mut rt, 4).unwrap();
    let tail = 10 + 4 * (windows - 1);
    let mut events = Vec::new();
    for block in (10..tail).step_by(4) {
        rt.scratch.fill(2);
        block_io::write_blocks(&mut rt, block, 4).unwrap();
        events.push(('W', block, 4));
    }
    rt.scratch.fill(3);
    block_io::write_blocks(&mut rt, tail, 3).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 4 * windows);
    assert!(rt.block_cache.has_room_for(tail - 2, 4));
    assert!(!rt.block_cache.has_room_for(tail, 4));
    FAKE.with_borrow_mut(|fake| {
        assert!(fake.events.is_empty());
        if fail { fake.flush_error = Some(RequestError::Transport); }
    });

    // The next write triggers pressure. Preserve its source across all
    // device windows, even if the data barrier fails.
    rt.scratch.fill(4);
    let result = block_io::write_blocks(&mut rt, tail + 3, 1);
    assert!(rt.scratch.iter().all(|&byte| byte == 4));
    events.extend([('W', tail, 3), ('F', 0, 0)]);
    if fail {
        assert_eq!(result, Err(RequestError::Transport));
        assert_eq!(rt.block_cache.dirty_blocks(), 4 * windows);
        assert_eq!(block_io::flush_blocks(&mut rt), Err(RequestError::Transport));
    } else {
        result.unwrap();
        events.extend([('W', 4, 1), ('F', 0, 0)]);
        assert_eq!(rt.block_cache.dirty_blocks(), 1);
        FAKE.with_borrow(|fake| {
            for (range, byte) in [(4..5, 1), (10..tail, 2), (tail..tail + 3, 3), (tail + 3..tail + 4, 0x77)] {
                let bytes = &fake.durable[range.start * BLOCK_SIZE..range.end * BLOCK_SIZE];
                assert!(bytes.iter().all(|&b| b == byte));
            }
        });
    }
    FAKE.with_borrow(|fake| assert_eq!(fake.events, events));
}

#[test]
fn inode_and_directory_hits_outlive_a_scan_but_age_out_without_reuse() {
    use block_cache::{BlockCache, BlockKind, DirectoryQuery};
    let mut cache = BlockCache::new(BLOCK_SIZE, 4 * BLOCK_SIZE, BLOCK_SIZE);
    for b in 0..4 {
        cache.store(b, &[b as u8; BLOCK_SIZE], (b == 2).then_some(BlockKind::Data));
    }
    assert_eq!(cache.load_inode_record::<4>(0, 0), Some(&[0; 4]));
    assert_eq!(cache.lookup_directory(1, BLOCK_SIZE, &mut DirectoryQuery::new(b"test"),
        |_| Ok(Some(42)), |_, _| unreachable!()), Some(Ok(Some(42))));
    // Ordinary record lookups and a full-block read do not downgrade hot metadata.
    assert_eq!(cache.load_record::<4>(0, 0), Some(&[0; 4]));
    let mut bytes = [0; BLOCK_SIZE];
    assert!(cache.load(1, &mut bytes));
    cache.store_read_miss(4, &[4; BLOCK_SIZE]);
    assert!(cache.contains(0) && cache.contains(1) && cache.contains(2));
    assert!(!cache.contains(3));
    for b in 5..16 {
        cache.store_read_miss(b, &[b as u8; BLOCK_SIZE]);
    }
    assert!(!cache.contains(0) && !cache.contains(1));
    assert!(cache.load(2, &mut bytes));
    assert_eq!(bytes, [2; BLOCK_SIZE]);
    assert_eq!(cache.dirty_blocks(), 1);
}

#[test]
fn clock_finds_the_last_clean_victim_even_at_maximum_metadata_credit() {
    use block_cache::{BlockCache, BlockKind};
    let mut cache = BlockCache::new(BLOCK_SIZE, 4 * BLOCK_SIZE, BLOCK_SIZE);
    for b in 0..4 {
        cache.store(b, &[b as u8; BLOCK_SIZE], (b != 3).then_some(BlockKind::Metadata));
        assert!(cache.load_inode_record::<4>(b, 0).is_some());
    }
    cache.store(4, &[4; BLOCK_SIZE], Some(BlockKind::Data));
    cache.store_read_miss(5, &[5; BLOCK_SIZE]);
    assert_eq!(cache.dirty_blocks(), 4);
    assert!(!cache.contains(3) && !cache.contains(5));
    for b in [0, 1, 2, 4] {
        assert_eq!(cache.load_record::<4>(b, 0), Some(&[b as u8; 4]));
    }
}

#[test]
fn short_window_preserves_reused_metadata_across_multiple_dirty_scans() {
    use block_cache::{BlockCache, BlockKind};
    let mut cache = BlockCache::new(BLOCK_SIZE, 4 * BLOCK_SIZE, BLOCK_SIZE);
    for b in 0..4 {
        cache.store(b, &[b as u8; BLOCK_SIZE], (b == 1).then_some(BlockKind::Data));
    }
    for b in [0, 2] {
        assert!(cache.load_inode_record::<4>(b, 0).is_some());
    }
    // Each new block must compete for a single ordinary clean slot.
    for b in 4..10 {
        cache.store_read_miss(b, &[b as u8; BLOCK_SIZE]);
        assert!(cache.contains(0) && cache.contains(1) && cache.contains(2));
        assert!(cache.contains(b) && !cache.contains(b - 1));
    }
    assert_eq!(cache.dirty_blocks(), 1);
}

#[test]
fn equal_credit_rotates_and_replacements_start_with_ordinary_credit() {
    let mut cache = block_cache::BlockCache::new(BLOCK_SIZE, 4 * BLOCK_SIZE, BLOCK_SIZE);
    for b in 0..4 {
        cache.store_read_miss(b, &[b as u8; BLOCK_SIZE]);
    }
    for first in 0..6 {
        for b in first..first + 4 {
            assert!(cache.load_inode_record::<4>(b, 0).is_some());
        }
        cache.store_read_miss(first + 4, &[(first + 4) as u8; BLOCK_SIZE]);
        assert!(!cache.contains(first));
    }
    cache.store_read_miss(10, &[10; BLOCK_SIZE]);
    assert!(!cache.contains(9));
    for b in [6, 7, 8, 10] {
        assert_eq!(cache.load_record::<4>(b, 0), Some(&[b as u8; 4]));
    }
}

#[test]
fn extra_clean_slots_preserve_bulk_capacity_and_dirty_writeback_limits() {
    let window = 64 * BLOCK_SIZE;
    let mut rt = runtime_with_window(vec![], window, window);
    rt.block_cache.reserve_short_reads(8 * window, 6 * window);
    assert_eq!(rt.block_cache.payload_bytes(), 15 * window);
    assert_eq!(rt.block_cache.io_budget_bytes(), window);
    // Ten windows of short reads coexist with four full bulk windows.
    for block in 1..=640 {
        block_io::read_block(&mut rt, block).unwrap();
    }
    for block in (640..896).step_by(64) {
        block_io::read_blocks(&mut rt, block + 1, 64).unwrap();
    }
    assert!((1..=896).all(|block| rt.block_cache.contains(block)));
    for block in (1..=384).step_by(64) {
        rt.scratch.fill(0x31);
        block_io::write_blocks(&mut rt, block, 64).unwrap();
    }
    assert_eq!(rt.block_cache.dirty_blocks(), 384);
    assert!(rt.block_cache.has_room_for(1, 64));
    assert!(!rt.block_cache.has_room_for(385, 1));
    FAKE.with_borrow(|fake| assert!(fake.writes.is_empty()));
    rt.scratch.fill(0x42);
    block_io::write_blocks(&mut rt, 385, 1).unwrap();
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
    block_io::flush_blocks(&mut rt).unwrap();
    FAKE.with_borrow(|fake| {
        assert!(fake.durable[BLOCK_SIZE..385 * BLOCK_SIZE].iter().all(|&v| v == 0x31));
        assert_eq!(fake.durable[385 * BLOCK_SIZE..386 * BLOCK_SIZE], [0x42; BLOCK_SIZE]);
    });
}

#[test]
fn failed_clean_reserve_falls_back_to_the_original_two_rings() {
    let mut cache = block_cache::BlockCache::new(BLOCK_SIZE, 2 * BLOCK_SIZE, BLOCK_SIZE);
    cache.store(8, &[13; BLOCK_SIZE], Some(block_cache::BlockKind::Data));
    cache.reserve_short_reads(16 * BLOCK_SIZE, usize::MAX);
    assert_eq!(cache.payload_bytes(), 18 * BLOCK_SIZE);
    assert_eq!(cache.io_budget_bytes(), 2 * BLOCK_SIZE);
    assert!(cache.has_room_for(100, 11));
    assert!(!cache.has_room_for(100, 12));
    let mut data = [0; BLOCK_SIZE];
    assert!(cache.load(8, &mut data));
    assert_eq!(data, [13; BLOCK_SIZE]);
    cache.reserve_short_reads(16 * BLOCK_SIZE, 12 * BLOCK_SIZE);
    assert_eq!(cache.payload_bytes(), 18 * BLOCK_SIZE);
}

#[test]
fn compact_victims_restore_clean_prefixes_after_sync_and_reuse() {
    let mut rt = runtime_with_window(vec![], BLOCK_SIZE, BLOCK_SIZE);
    assert_eq!(rt.block_cache.reserve_compact_blocks(8), 8 * (128 + size_of::<usize>()));
    rt.scratch.fill(0);
    rt.scratch[..128].fill(0x56);
    block_io::write_block(&mut rt, 7).unwrap();
    assert!(!rt.block_cache.restore_compact(7, &mut rt.scratch));
    block_io::flush_blocks(&mut rt).unwrap();
    block_io::read_block(&mut rt, 8).unwrap();
    assert!(!rt.block_cache.contains(7));
    rt.scratch.fill(0xff);
    block_io::read_block(&mut rt, 7).unwrap();
    assert_eq!(&rt.scratch[..128], &[0x56; 128]);
    assert!(rt.scratch[128..].iter().all(|&v| v == 0));
    assert!(rt.block_cache.contains(7));
    assert!(!rt.block_cache.restore_compact(7, &mut rt.scratch));
    block_io::read_block(&mut rt, 9).unwrap();
    // A fresh allocation can write a full block without reading it first.
    rt.scratch.fill(0x91);
    block_io::write_blocks(&mut rt, 7, 1).unwrap();
    block_io::flush_blocks(&mut rt).unwrap();
    block_io::read_block(&mut rt, 10).unwrap();
    block_io::read_block(&mut rt, 7).unwrap();
    assert_eq!(&*rt.scratch, &[0x91; BLOCK_SIZE]);
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.reads, [(8, 1), (9, 1), (10, 1), (7, 1)]);
        assert_eq!(fake.durable[7 * BLOCK_SIZE..8 * BLOCK_SIZE], [0x91; BLOCK_SIZE]);
    });
}

#[test]
fn compact_victims_check_every_tail_byte_and_full_tag_even_on_a_collision() {
    let mut c = block_cache::BlockCache::new(BLOCK_SIZE, BLOCK_SIZE, BLOCK_SIZE);
    let mut target = [0xaa; BLOCK_SIZE];
    let mut data = [0; BLOCK_SIZE];
    assert_eq!(c.reserve_compact_blocks(1usize << (usize::BITS - 1)), 0);
    assert_eq!(c.reserve_compact_blocks(3), 0);
    assert!(!c.restore_compact(0, &mut target));
    c.reserve_compact_blocks(2);
    for offset in [128, BLOCK_SIZE / 2, BLOCK_SIZE - 1] {
        data[offset] = 1;
        c.store(1, &data, None);
        c.store(2, &[0x7a; BLOCK_SIZE], None);
        assert!(!c.restore_compact(1, &mut target));
        data[offset] = 0;
    }
    c.store(1, &data, None);
    data[127] = 0x83;
    c.store(3, &data, None);
    c.store(5, &[0x99; BLOCK_SIZE], None);
    assert!(!c.restore_compact(1, &mut target));
    assert!(!c.restore_compact(3, &mut target[..128]));
    assert_eq!(target, [0xaa; BLOCK_SIZE]);
    assert!(c.restore_compact(3, &mut target));
    assert_eq!(target, data);
}

#[test]
fn compact_victims_never_save_the_previous_owners_bytes_on_a_batched_wrap() {
    let mut c = block_cache::BlockCache::new(BLOCK_SIZE, 2 * BLOCK_SIZE, BLOCK_SIZE);
    c.reserve_compact_blocks(16);
    c.store(1, &[0; BLOCK_SIZE], Some(block_cache::BlockKind::Metadata));
    c.store(2, &[0; BLOCK_SIZE], None);
    // Only the second slot is clean. The first new payload has not yet
    // been copied when the next admission selects that slot again.
    c.store_read_misses(3, &[0xa5; 2 * BLOCK_SIZE]);
    let mut target = [0xcc; BLOCK_SIZE];
    assert!(!c.restore_compact(3, &mut target));
    assert_eq!(target, [0xcc; BLOCK_SIZE]);
    assert!(c.restore_compact(2, &mut target));
    assert_eq!(target, [0; BLOCK_SIZE]);
    assert!(c.load(4, &mut target));
    assert_eq!(target, [0xa5; BLOCK_SIZE]);
    assert!(c.load(1, &mut target));
    assert_eq!(target, [0; BLOCK_SIZE]);
}

#[test]
fn compact_victims_fill_single_gaps_and_leave_contiguous_reads_intact() {
    let mut rt = runtime_with_window(vec![], 3 * BLOCK_SIZE, 3 * BLOCK_SIZE);
    rt.block_cache.reserve_compact_blocks(16);
    FAKE.with_borrow_mut(|fake| fake.disk[5 * BLOCK_SIZE..6 * BLOCK_SIZE].fill(0));
    for block in [5, 4, 6, 8] { block_io::read_block(&mut rt, block).unwrap(); }
    assert!(!rt.block_cache.contains(5));
    let mut output = [0xaa; BLOCK_SIZE + 2];
    block_io::read_blocks_into(&mut rt, 4, 3, BLOCK_SIZE - 1, &mut output, false).unwrap();
    assert_eq!(output[0], 0x77);
    assert_eq!(output[BLOCK_SIZE + 1], 0x77);
    assert!(output[1..BLOCK_SIZE+1].iter().all(|&b| b == 0));
    FAKE.with_borrow(|fake| assert_eq!(fake.reads.len(), 4));
    for block in [10, 11, 12] { block_io::read_block(&mut rt, block).unwrap(); }
    assert!(!rt.block_cache.contains(5));
    block_io::read_blocks(&mut rt, 4, 3).unwrap();
    FAKE.with_borrow(|fake| assert_eq!(fake.reads.last(), Some(&(4, 3))));
    assert!(rt.scratch[BLOCK_SIZE..2 * BLOCK_SIZE].iter().all(|&b| b == 0));
    assert!(!rt.block_cache.restore_compact(5, &mut rt.scratch[..BLOCK_SIZE]));
}

#[test]
fn a_compact_first_gap_does_not_publish_partial_output_when_the_last_read_fails() {
    let mut rt = runtime_with_window(vec![], 3 * BLOCK_SIZE, 3 * BLOCK_SIZE);
    rt.block_cache.reserve_compact_blocks(16);
    FAKE.with_borrow_mut(|fake| fake.disk[5 * BLOCK_SIZE..6 * BLOCK_SIZE].fill(0));
    for block in [5, 6, 8, 9] { block_io::read_block(&mut rt, block).unwrap(); }
    FAKE.with_borrow_mut(|fake| {
        fake.reads.clear();
        fake.unreadable = Some(7);
    });
    let mut output = [0xcc; 3 * BLOCK_SIZE];
    assert_eq!(block_io::read_blocks_into(&mut rt, 5, 3, 0, &mut output, false), Err(RequestError::Transport));
    assert_eq!(output, [0xcc; 3 * BLOCK_SIZE]);
    assert!(!rt.block_cache.contains(5));
    assert!(rt.block_cache.contains(6));
    FAKE.with_borrow_mut(|fake| {
        assert!(!fake.reads.is_empty() && fake.reads.iter().all(|r| *r == (7, 1)));
        fake.unreadable = None;
    });
    block_io::read_blocks_into(&mut rt, 5, 3, 0, &mut output, false).unwrap();
    assert_eq!(&output[..BLOCK_SIZE], &[0; BLOCK_SIZE]);
    assert_eq!(&output[BLOCK_SIZE..], &[0x77; 2 * BLOCK_SIZE]);
}

#[test]
fn compact_victims_preserve_mixed_overwrites_partial_reads_and_durable_bytes() {
    const WINDOW: usize = 4 * BLOCK_SIZE;
    let mut rt = runtime_with_window(vec![], WINDOW, WINDOW);
    rt.block_cache.reserve_compact_blocks(16);
    let mut expected = FAKE.with_borrow(|fake| fake.disk.clone());
    let mut state = 1u32;
    for step in 0..2048 {
        state = state.wrapping_mul(1664525).wrapping_add(1013904223);
        let block = 1 + ((state >> 16) % 37) as usize;
        let count = 1 + ((state >> 8) % 4) as usize;
        let start = block * BLOCK_SIZE;
        let bytes = count * BLOCK_SIZE;
        match state >> 29 {
            0..=2 => {
                for (i, b) in rt.scratch[..bytes].chunks_exact_mut(BLOCK_SIZE).enumerate() {
                    b.fill(0);
                    b[..8].copy_from_slice(&((step + i) as u64).to_le_bytes());
                    if (step + i) % 4 == 0 { b[BLOCK_SIZE - 1] = 0x7e; }
                }
                expected[start..start + bytes].copy_from_slice(&rt.scratch[..bytes]);
                if step % 2 == 0 {
                    block_io::overwrite_file_blocks(&mut rt, 42, block, count).unwrap();
                } else {
                    block_io::write_blocks(&mut rt, block, count).unwrap();
                }
            }
            3 => block_io::flush_blocks(&mut rt).unwrap(),
            4..=5 => {
                block_io::read_blocks(&mut rt, block, count).unwrap();
                assert_eq!(&rt.scratch[..bytes], &expected[start..start + bytes]);
            }
            _ => {
                let pos = (state as usize) % (BLOCK_SIZE / 2);
                let mut output = vec![0xa5; bytes - pos - 13];
                block_io::read_blocks_into(&mut rt, block, count, pos, &mut output, false).unwrap();
                assert_eq!(output, expected[start + pos..start + bytes - 13]);
            }
        }
    }
    block_io::flush_blocks(&mut rt).unwrap();
    FAKE.with_borrow(|fake| assert!(fake.durable == expected));
}

#[test]
fn writeback_reserve_is_lazy_bounded_and_preserves_order_and_scratch_on_error() {
    const WINDOW: usize = 4 * BLOCK_SIZE;
    for fail in [false, true] {
        let mut rt = runtime_with_window(vec![], WINDOW, WINDOW);
        rt.block_cache.reserve_short_reads(8 * WINDOW, 6 * WINDOW);
        rt.block_cache.enable_writeback_reserve(16 * WINDOW);
        rt.scratch.fill(9);
        block_io::write_inode_table_block(&mut rt, 4).unwrap();
        for block in 10..73 {
            rt.scratch.fill(block as u8);
            block_io::write_blocks(&mut rt, block, 1).unwrap();
            let windows = match block { 10..=32 => 15, 33..=40 => 23, _ => 31 };
            assert_eq!(rt.block_cache.payload_bytes(), windows * WINDOW);
            assert_eq!(rt.block_cache.io_budget_bytes(), WINDOW);
        }
        assert_eq!(rt.block_cache.dirty_blocks(), 64);
        FAKE.with_borrow_mut(|fake| {
            assert!(fake.events.is_empty());
            if fail { fake.flush_error = Some(RequestError::Transport); }
        });
        rt.scratch.fill(0xA5);
        let result = block_io::write_blocks(&mut rt, 73, 1);
        assert!(rt.scratch.iter().all(|&b| b == 0xA5));
        let mut events = (10..73).step_by(4).map(|b| ('W', b, 4.min(73 - b))).collect::<Vec<_>>();
        events.push(('F', 0, 0));
        if fail {
            assert_eq!(result, Err(RequestError::Transport));
            assert_eq!(rt.block_cache.dirty_blocks(), 64);
            assert_eq!(block_io::flush_blocks(&mut rt), Err(RequestError::Transport));
            for block in 10..73 {
                assert_eq!(rt.block_cache.load_slice(block, 0, 1), Some(&[block as u8][..]));
            }
        } else {
            result.unwrap();
            events.extend([('W', 4, 1), ('F', 0, 0)]);
            assert_eq!(rt.block_cache.dirty_blocks(), 1);
            FAKE.with_borrow(|fake| {
                for b in 10..73 {
                    assert!(fake.durable[b * BLOCK_SIZE..(b + 1) * BLOCK_SIZE].iter().all(|&v| v == b as u8));
                }
                assert_eq!(fake.durable[4 * BLOCK_SIZE], 9);
                assert_eq!(fake.durable[73 * BLOCK_SIZE], 0x77);
            });
        }
        FAKE.with_borrow(|fake| assert_eq!(fake.events, events));
    }
}

#[test]
fn writeback_reserve_handles_cross_allocation_copies_and_partial_reads() {
    use block_cache::BlockCache;
    use std::num::NonZeroU32;
    for size in [1024, 2048, 4096] {
        let mut cache = BlockCache::new(size, size, size);
        cache.enable_writeback_reserve(32 * size);
        assert!(!cache.grow_writeback());
        cache.reserve_short_reads(8 * size, 6 * size);
        cache.enable_writeback_reserve(32 * size);
        for _ in 0..4 { assert!(cache.grow_writeback()); }
        assert!(!cache.grow_writeback());
        assert!(cache.has_room_for(5, 32));
        let source = (0..32 * size).map(|i| (i % 251) as u8).collect::<Vec<_>>();
        cache.store_overwrites(5, &source, NonZeroU32::new(42).unwrap());
        assert!(!cache.has_room_for(37, 1));
        assert!(cache.has_room_for(5, 32));
        let mut buf = vec![0; 32 * size];
        assert_eq!(cache.load_prefix_and_gap(5, 32, &mut buf), (32, 32));
        assert_eq!(buf, source);
        let scratch = vec![0xFF; buf.len()];
        let target = &mut buf[21..32 * size - 7];
        let expected = &source[21..32 * size - 7];
        target.fill(0);
        assert!(cache.load_range(5, 21, target));
        assert_eq!(target, expected);
        target.fill(0);
        assert!(cache.finish_streamed_read(5..37, &scratch, 21, target));
        assert_eq!(target, expected);
        target.fill(0);
        let plan = cache.plan_read(5, 32).unwrap();
        assert!(cache.finish_read(plan, &scratch, 21, target));
        assert_eq!(target, expected);
        for block in 5..37 {
            assert_eq!(cache.load_slice(block, size, 0), Some(&[][..]));
        }
    }
}

#[test]
fn cached_bitmap_prefix_skips_full_ranges_and_expires_on_free_and_eviction() {
    use bitmap_search::alloc_block_bit;
    let mut rt = runtime_with_window(vec![], BLOCK_SIZE, BLOCK_SIZE);
    let bitmap = 17;
    let bits = BLOCK_SIZE * 8;
    FAKE.with_borrow_mut(|fake| {
        let data = &mut fake.disk[bitmap * BLOCK_SIZE..(bitmap + 1) * BLOCK_SIZE];
        data.fill(0xff);
        for bit in [68, 2013, bits - 1] { data[bit / 8] &= !(1 << (bit % 8)); }
    });
    assert_eq!(alloc_block_bit(&mut rt, bitmap, 68), Ok(None));
    assert_eq!(rt.block_cache.allocated_prefix(bitmap), 68);
    rt.scratch.fill(0x5a);
    assert_eq!(alloc_block_bit(&mut rt, bitmap, 65), Ok(None));
    assert!(rt.scratch.iter().all(|&v| v == 0x5a));
    for bit in [68, 2013, bits - 1] {
        assert_eq!(alloc_block_bit(&mut rt, bitmap, bits), Ok(Some(bit)));
        assert_eq!(rt.block_cache.allocated_prefix(bitmap), bit + 1);
    }
    assert_eq!(alloc_block_bit(&mut rt, bitmap, bits), Ok(None));
    assert_eq!(alloc_block_bit(&mut rt, bitmap, bits + 1), Err(RequestError::InvalidArgument));
    assert_eq!(alloc_block_bit(&mut rt, usize::MAX, bits), Err(RequestError::InvalidArgument));
    // Free an earlier bit in a dirty row, then find it before any later bit.
    block_io::read_block(&mut rt, bitmap).unwrap();
    rt.scratch[0] &= !4;
    block_io::write_block(&mut rt, bitmap).unwrap();
    assert_eq!(rt.block_cache.allocated_prefix(bitmap), 0);
    assert_eq!(alloc_block_bit(&mut rt, bitmap, bits), Ok(Some(2)));
    assert_eq!(alloc_block_bit(&mut rt, bitmap, bits), Ok(None));
    block_io::flush_blocks(&mut rt).unwrap();
    assert_eq!(rt.block_cache.allocated_prefix(bitmap), bits);
    // Same hint bucket, different physical block and a single resident slot.
    block_io::read_block(&mut rt, bitmap + 256).unwrap();
    assert_eq!(rt.block_cache.allocated_prefix(bitmap), 0);
    FAKE.with_borrow_mut(|fake| fake.unreadable = Some(bitmap));
    assert!(alloc_block_bit(&mut rt, bitmap, bits).is_err());
    assert_eq!(rt.block_cache.allocated_prefix(bitmap), 0);
    FAKE.with_borrow_mut(|fake| {
        fake.unreadable = None;
        fake.disk[bitmap * BLOCK_SIZE] = 0xfe;
    });
    assert_eq!(alloc_block_bit(&mut rt, bitmap, bits), Ok(Some(0)));
}

#[test]
fn failed_bitmap_write_does_not_advance_the_proven_prefix() {
    use bitmap_search::alloc_block_bit;
    let mut rt = runtime_with_window(vec![], BLOCK_SIZE, BLOCK_SIZE);
    rt.scratch.fill(0xff);
    block_io::write_block(&mut rt, 9).unwrap();
    FAKE.with_borrow_mut(|fake| fake.flush_error = Some(RequestError::Transport));
    assert_eq!(alloc_block_bit(&mut rt, 10, 64), Err(RequestError::Transport));
    assert_eq!(rt.block_cache.allocated_prefix(10), 0);
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
}

#[test]
fn truncate_rewrite_skips_only_clean_identical_data_and_still_fences_metadata() {
    let mut rt = runtime(vec![0]);
    let bytes = vec![0x52; BLOCK_SIZE - 1];
    let mut inode = Ext2Inode { size: 0 };
    for round in 0..3 {
        inode.size = 0;
        rt.mapping[0] = 0;
        FAKE.with_borrow_mut(|fake| {
            fake.next_block = 512;
            fake.events.clear();
        });
        let before = rt.block_cache.write_generation();
        let input = if round == 2 { &bytes[..bytes.len() - 1] } else { &bytes };
        write(&mut rt, &mut inode, 0, input).unwrap();
        assert_ne!(rt.block_cache.write_generation(), before);
        rt.scratch.fill(round);
        write_block(&mut rt, 5).unwrap();
        flush_blocks(&mut rt).unwrap();
        FAKE.with_borrow(|fake| {
            let durable = &fake.durable[512 * BLOCK_SIZE..513 * BLOCK_SIZE];
            assert_eq!(&durable[..input.len()], input);
            assert!(durable[input.len()..].iter().all(|&b| b == 0));
            if round == 1 {
                assert_eq!(fake.events, [('W', 5, 1), ('F', 0, 0)]);
            } else {
                assert_eq!(fake.events, [('W', 512, 1), ('F', 0, 0), ('W', 5, 1), ('F', 0, 0)]);
            }
        });
    }
}

#[test]
fn initialization_proof_is_confined_to_one_inode_lifetime_offset_and_slot() {
    let mut rt = runtime(vec![]);
    for (inode, logical, retired, rewrite) in [
        (7, 0, None, true),
        (7, 0, None, false),
        (7, 1, None, true),
        (8, 1, None, true),
        (8, 1, Some(8), true),
        (8, 1, Some(72), true),
        (8, 1, Some(9), false),
    ] {
        if let Some(n) = retired { rt.block_cache.retire_inode(n); }
        rt.scratch.fill(0xa2);
        initialize_file_block(&mut rt, 42, inode, logical).unwrap();
        assert_eq!(rt.block_cache.is_dirty(), rewrite);
        flush_blocks(&mut rt).unwrap();
    }
    write_block(&mut rt, 42).unwrap();
    flush_blocks(&mut rt).unwrap();
    initialize_file_block(&mut rt, 42, 8, 1).unwrap();
    assert!(rt.block_cache.is_dirty());
}

#[test]
fn equal_bytes_never_cancel_inflight_data_or_hide_a_failed_fence() {
    let mut rt = runtime(vec![]);
    initialize_file_block(&mut rt, 42, 8, 1).unwrap();
    let pass = rt.block_cache.submit_periodic(
        1, &mut rt.scratch, 1, block_cache::BlockKind::Data, None,
    ).unwrap().unwrap();
    initialize_file_block(&mut rt, 42, 8, 1).unwrap();
    rt.block_cache.finish_periodic(pass.kind);
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
    FAKE.with_borrow_mut(|fake| fake.flush_error = Some(RequestError::Transport));
    assert_eq!(flush_blocks(&mut rt), Err(RequestError::Transport));
    assert_eq!(initialize_file_block(&mut rt, 42, 8, 1), Err(RequestError::Transport));
    assert!(rt.block_cache.is_dirty());
}

#[test]
fn net_zero_metadata_changes_keep_the_data_barrier_only() {
    let mut rt = runtime(vec![]);
    rt.scratch.fill(0x19);
    write_block(&mut rt, 5).unwrap();
    flush_blocks(&mut rt).unwrap();
    FAKE.with_borrow_mut(|fake| fake.events.clear());
    rt.scratch.fill(0x47);
    write_block(&mut rt, 5).unwrap();
    write_blocks(&mut rt, 7, 1).unwrap();
    rt.scratch.fill(0x19);
    write_block(&mut rt, 5).unwrap();
    flush_blocks(&mut rt).unwrap();
    FAKE.with_borrow(|fake| {
        assert_eq!(fake.events, [('W', 7, 1), ('F', 0, 0)]);
        assert!(fake.durable[7 * BLOCK_SIZE..8 * BLOCK_SIZE].iter().all(|&x| x == 0x47));
    });
    assert!(!rt.block_cache.is_dirty());
    rt.scratch[BLOCK_SIZE - 1] ^= 1;
    write_block(&mut rt, 5).unwrap();
    flush_blocks(&mut rt).unwrap();
    FAKE.with_borrow(|fake| assert_eq!(fake.durable[6 * BLOCK_SIZE - 1], 0x18));
}

#[test]
fn range_submission_after_role_change_invalidates_the_clean_image() {
    let mut rt = runtime(vec![]);
    rt.scratch.fill(0x31);
    write_block(&mut rt, 8).unwrap();
    flush_blocks(&mut rt).unwrap();
    rt.scratch.fill(0xa0);
    write_block(&mut rt, 8).unwrap();
    write_blocks(&mut rt, 8, 1).unwrap();
    rt.block_cache.write_range(1, &mut rt.scratch, 1, 8, 1).unwrap();
    rt.scratch.fill(0x31);
    write_block(&mut rt, 8).unwrap();
    flush_blocks(&mut rt).unwrap();
    FAKE.with_borrow(|fake| assert!(fake.durable[8 * BLOCK_SIZE..9 * BLOCK_SIZE].iter().all(|&x| x == 0x31)));
}

#[test]
fn periodic_writeback_consumes_only_the_current_clean_image() {
    use block_cache::BlockKind;
    let mut rt = runtime(vec![]);
    rt.scratch.fill(0x11);
    write_block(&mut rt, 5).unwrap();
    flush_blocks(&mut rt).unwrap();
    write_block(&mut rt, 5).unwrap();
    assert!(rt.block_cache.submit_periodic(1, &mut rt.scratch, 1, BlockKind::Data, None).unwrap().is_none());
    assert!(!rt.block_cache.is_dirty());
    rt.scratch.fill(0x22);
    write_block(&mut rt, 5).unwrap();
    write_blocks(&mut rt, 7, 1).unwrap();
    let f = rt.block_cache.submit_periodic(1, &mut rt.scratch, 1, BlockKind::Data, None).unwrap().unwrap();
    assert!(f.follow);
    assert!(rt.block_cache.preserve_pending_metadata(5, 1));
    rt.scratch.fill(0x11);
    write_block(&mut rt, 5).unwrap();
    rt.block_cache.finish_periodic(f.kind);
    let m = rt.block_cache.submit_periodic(1, &mut rt.scratch, 1, BlockKind::Metadata, None).unwrap().unwrap();
    rt.block_cache.finish_periodic(m.kind);
    assert_eq!(rt.block_cache.dirty_blocks(), 1);
    FAKE.with_borrow(|fake| assert_eq!(fake.disk[5 * BLOCK_SIZE], 0x22));
    flush_blocks(&mut rt).unwrap();
    FAKE.with_borrow(|fake| assert_eq!(fake.durable[5 * BLOCK_SIZE], 0x11));
}

#[test]
fn a_full_comparison_buffer_falls_back_to_ordered_metadata_writeback() {
    let mut rt = runtime_with_window(vec![], 4 * BLOCK_SIZE, 256 * BLOCK_SIZE);
    for _ in 0..2 {
        rt.scratch.fill(0x45);
        for block in 1..=65 {
            write_block(&mut rt, block).unwrap();
        }
        FAKE.with_borrow_mut(|fake| fake.events.clear());
        flush_blocks(&mut rt).unwrap();
    }
    FAKE.with_borrow(|fake| assert_eq!(fake.events, [('W', 65, 1), ('F', 0, 0)]));
    assert!(!rt.block_cache.is_dirty());
}

#[test]
fn unchanged_metadata_cannot_mask_an_earlier_writeback_error() {
    let mut rt = runtime(vec![]);
    write_block(&mut rt, 5).unwrap();
    flush_blocks(&mut rt).unwrap();
    write_block(&mut rt, 5).unwrap();
    write_blocks(&mut rt, 7, 1).unwrap();
    FAKE.with_borrow_mut(|fake| fake.flush_error = Some(RequestError::Transport));
    assert_eq!(flush_blocks(&mut rt), Err(RequestError::Transport));
    FAKE.with_borrow_mut(|fake| fake.flush_error = None);
    assert_eq!(flush_blocks(&mut rt), Err(RequestError::Transport));
    assert!(rt.block_cache.is_dirty());
}
