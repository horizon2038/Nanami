//! The real source builder's split read/publication path. No actor or provider
//! is modelled here: completed windows are immutable test-owned allocations.
use super::*;

#[test]
fn planning_reads_has_no_io_owner_or_cache_effects() {
    let mut window = vec![0; 4096];
    let runtime = fixture(&mut window);
    let builder = loader::TestSourceBuilder::new(8193, 12288, None).ok().unwrap();
    let piece = builder.plan(8192).ok().unwrap().unwrap();
    assert_eq!((piece.offset(), piece.bytes()), (0, 8192));
    assert_eq!(builder.plan(8192).ok().unwrap(), Some(piece));
    assert!(builder.plan(0).is_err());
    assert!(builder.plan(17).is_err());
    assert!(builder.plan(4097).is_err());
    assert_eq!(builder.owner(), None);
    assert!(builder.completed().is_err());
    assert_eq!(runtime.image_cache.retained_bytes(), 0);
    BACKEND.with_borrow(|backend| {
        assert_eq!(backend.reads, 0);
        assert_eq!(backend.source_creates, 0);
        assert_eq!(backend.source_append_attempts, 0);
        assert!(backend.release_attempts.is_empty());
    });
}

#[test]
fn complete_windows_publish_once_preserve_metadata_and_outlive_buffer_reuse() {
    for size in [1usize, 17, 4096, 8193, 64 * 1024 + 19] {
        for opaque in [false, true] {
            let mut old_window = vec![0; 4096];
            let mut runtime = fixture(&mut old_window);
            let mut expected: Vec<_> = (0..size).map(|offset| (offset % 239) as u8).collect();
            if size >= 4096 {
                let elf = elf_bytes(size);
                expected[..4096].copy_from_slice(&elf[..4096]);
            }
            BACKEND.with_borrow_mut(|backend| backend.poison_source = opaque);
            let mut builder = loader::TestSourceBuilder::new(
                size, size.next_multiple_of(4096), None).ok().unwrap();
            let mut pieces = 0;
            while let Some(piece) = builder.plan(8192).ok().unwrap() {
                let range = piece.offset()..piece.offset() + piece.bytes();
                let mut completed = expected[range].to_vec();
                let done = unsafe {
                    builder.accept_window(&mut runtime, piece,
                        completed.as_ptr() as Word, completed.len())
                }.ok().unwrap();
                completed.fill(0xee);
                pieces += 1;
                assert_eq!(builder.copied(), piece.offset() + piece.bytes());
                assert_eq!(done, builder.copied() == size);
                assert_eq!(runtime.image_cache.retained_bytes(), 0);
                assert_eq!(builder.completed().is_ok(), done);
                BACKEND.with_borrow(|backend| {
                    assert_eq!(backend.reads, 0);
                    assert_eq!(backend.source_creates, 1);
                    assert_eq!(backend.source_append_attempts, pieces - 1);
                    let allocation = &backend.allocations[0].0;
                    assert_eq!(&allocation[..builder.copied()], &expected[..builder.copied()]);
                    let padding = if done { 0 } else { 0xa5 };
                    assert!(allocation[builder.copied()..].iter().all(|&byte| byte == padding));
                });
            }
            assert_eq!(builder.plan(0).ok().unwrap(), None);
            let source = builder.completed().ok().unwrap();
            let expected_prefix = elf::parse_elf64_image_prefix(&expected, size).ok()
                .and_then(|metadata| image_cache::deferred_elf_prefix(&metadata, size));
            assert_eq!(source.prefix(size), expected_prefix);
            let owner = source.owner();
            request_mapping_release(owner.0, owner.1).unwrap();
        }
    }
}

#[test]
fn complete_windows_preserve_large_dso_header_metadata() {
    let size = 2 * 1024 * 1024;
    let mut old_window = vec![0; 4096];
    let mut runtime = fixture(&mut old_window);
    let mut bytes = elf_bytes(size);
    bytes[16..18].copy_from_slice(&3u16.to_le_bytes());
    let metadata = elf::parse_elf64_image_prefix(&bytes[..4096], size).unwrap();
    let expected = image_cache::deferred_elf_prefix(&metadata, size).unwrap();
    let mut builder = loader::TestSourceBuilder::new(size, size, None).ok().unwrap();
    while let Some(piece) = builder.plan(64 * 1024).ok().unwrap() {
        unsafe {
            builder.accept_window(&mut runtime, piece,
                bytes.as_ptr().add(piece.offset()) as Word, piece.bytes())
        }.ok().unwrap();
    }
    let source = builder.completed().ok().unwrap();
    assert_eq!(source.prefix(size), Some(expected));
    let owner = source.owner();
    request_mapping_release(owner.0, owner.1).unwrap();
}

#[test]
fn malformed_short_or_duplicate_window_is_terminal_before_publication() {
    for mode in 0..7 {
        let mut window = vec![0; 4096];
        let mut runtime = fixture(&mut window);
        let bytes = elf_bytes(8193);
        let mut builder = loader::TestSourceBuilder::new(8193, 12288, None).ok().unwrap();
        let first = builder.plan(4096).ok().unwrap().unwrap();
        let mut piece = first;
        let mut pointer = bytes.as_ptr() as Word;
        let mut count = 4096;
        if mode == 0 {
            count = 0;
        } else if mode == 1 {
            count = 4095;
        } else if mode == 2 {
            count = 4097;
        } else if mode == 3 {
            pointer = 0;
        } else if mode == 4 {
            pointer = usize::MAX - 16;
        } else {
            assert_eq!(unsafe {
                builder.accept_window(&mut runtime, first, pointer, count)
            }.ok(), Some(false));
            if mode == 6 {
                piece = builder.plan(4096).ok().unwrap().unwrap();
                let mut other = loader::TestSourceBuilder::new(8193, 12288, None).ok().unwrap();
                assert!(unsafe {
                    other.accept_window(&mut runtime, piece, pointer, count)
                }.is_err());
                assert!(other.plan(4096).is_err());
                piece = first;
            }
        }
        let owner = builder.owner();
        assert!(unsafe {
            builder.accept_window(&mut runtime, piece, pointer, count)
        }.is_err());
        assert_eq!(builder.owner(), owner);
        assert!(builder.plan(4096).is_err());
        assert!(builder.completed().is_err());
        assert!(builder.advance(&mut runtime, 7, 4096).is_err());
        BACKEND.with_borrow(|backend| {
            assert_eq!(backend.reads, 0);
            assert_eq!(backend.source_creates, usize::from(mode >= 5));
            assert_eq!(backend.source_append_attempts, 0);
        });
        if let Some(owner) = owner {
            request_mapping_release(owner.0, owner.1).unwrap();
        }
    }
}

#[test]
fn failed_window_begin_or_append_never_replays_or_loses_its_owner() {
    for fail_begin in [false, true] {
        let mut window = vec![0; 4096];
        let mut runtime = fixture(&mut window);
        let bytes = elf_bytes(8193);
        let mut builder = loader::TestSourceBuilder::new(8193, 12288, None).ok().unwrap();
        if !fail_begin {
            let piece = builder.plan(4096).ok().unwrap().unwrap();
            assert_eq!(unsafe {
                builder.accept_window(&mut runtime, piece, bytes.as_ptr() as Word, 4096)
            }.ok(), Some(false));
        }
        let owner = builder.owner();
        BACKEND.with_borrow_mut(|backend| {
            backend.fail_create = fail_begin;
            backend.fail_source_append = !fail_begin;
        });
        let piece = builder.plan(4096).ok().unwrap().unwrap();
        assert!(unsafe {
            builder.accept_window(&mut runtime, piece,
                bytes.as_ptr().add(piece.offset()) as Word, piece.bytes())
        }.is_err());
        assert_eq!(builder.owner(), owner);
        BACKEND.with_borrow_mut(|backend| {
            backend.fail_create = false;
            backend.fail_source_append = false;
        });
        assert!(unsafe {
            builder.accept_window(&mut runtime, piece,
                bytes.as_ptr().add(piece.offset()) as Word, piece.bytes())
        }.is_err());
        BACKEND.with_borrow(|backend| {
            assert_eq!(backend.reads, 0);
            assert_eq!(backend.source_creates, usize::from(!fail_begin));
            assert_eq!(backend.source_append_attempts, usize::from(!fail_begin));
        });
        assert!(builder.completed().is_err());
        assert_eq!(runtime.image_cache.retained_bytes(), 0);
        if let Some(owner) = owner {
            request_mapping_release(owner.0, owner.1).unwrap();
        }
    }
}
