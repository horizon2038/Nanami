use super::*;

fn check(p: &PagePermissions, model: &BTreeMap<usize, usize>) {
    if HOT_PERMISSION_WORD && p.hot_word != NO_PERMISSION_WORD {
        assert!(p.pages.contains_key(&p.hot_word));
    }
    for va in (0..192 * 4096)
        .step_by(4096)
        .chain([1, 4097, usize::MAX & !4095, usize::MAX])
    {
        assert_eq!(p.get(va), model.get(&va).copied(), "point {va:#x}");
    }
    for (start, end) in [
        (0, usize::MAX),
        (1, 4097),
        (17, 192 * 4096),
        (4096, 65 * 4096),
        (usize::MAX & !4095, usize::MAX),
    ] {
        assert_eq!(
            p.range(start, end).collect::<alloc::vec::Vec<_>>(),
            model
                .range(start..end)
                .map(|(&va, &rights)| (va, rights))
                .collect::<alloc::vec::Vec<_>>()
        );
    }
    for (start, end) in [(0, 64 * 4096), (4097, 131 * 4096), (64 * 4096, 192 * 4096)] {
        for permission in [1, 2] {
            let expected = model
                .range(start..end)
                .all(|(&va, &rights)| va & 4095 != 0 || rights & permission != 0);
            assert_eq!(p.allows_aligned(start, end, permission), expected);
        }
        for rights in 0..8 {
            let expected = ((start + 4095) & !4095..end)
                .step_by(4096)
                .all(|va| model.get(&va).copied().unwrap_or(7) == rights);
            assert_eq!(p.aligned_range_is(start, end, rights), expected);
        }
        if start & 4095 == 0 {
            let expected = (start..end)
                .step_by(4096)
                .all(|va| model.get(&va).copied().unwrap_or(7) <= 1);
            assert_eq!(p.aligned_range_readonly_or_none(start, end), expected);
        }
    }
}

fn assign(p: &mut PagePermissions, model: &mut BTreeMap<usize, usize>, va: usize, rights: usize) {
    p.set(va, rights);
    if rights == 7 {
        model.remove(&va);
    } else {
        model.insert(va, rights);
    }
}

#[test]
fn current_permission_word_is_authoritative_before_writeback_and_after_eviction() {
    let mut p = PagePermissions::new();
    let mut model = BTreeMap::new();
    for page in 0..64 {
        assign(&mut p, &mut model, page * 4096, 1);
    }
    if HOT_PERMISSION_WORD {
        assert_eq!(p.hot_word, 0);
        assert_eq!(p.pages[&0][1], 15);
        assert_eq!(p.packed_word(0).unwrap()[1], u64::MAX);
    }
    check(&p, &model);
    assign(&mut p, &mut model, 4096, 3);
    check(&p, &model);
    for page in 64..128 {
        assign(&mut p, &mut model, page * 4096, 0);
    }
    if HOT_PERMISSION_WORD {
        assert_eq!(p.hot_word, 1);
        assert_eq!(p.pages[&0][1], u64::MAX & !2);
    }
    check(&p, &model);
    p.flush_word();
    check(&p, &model);
}

#[test]
fn buffered_permission_words_merge_bulk_replacement_removal_and_sparse_exceptions() {
    let mut p = PagePermissions::new();
    let mut model = BTreeMap::new();
    for page in 0..192 {
        assign(&mut p, &mut model, page * 4096, 1);
    }
    for word in [2, 0, 1, 2] {
        let base = word * FRAME_WORD_BYTES;
        for page in 0..64 {
            assign(&mut p, &mut model, base + page * 4096, 5);
        }
        for va in [base + 1, base + 4097] {
            assign(&mut p, &mut model, va, usize::MAX);
        }
        p.replace_word(word, [0, 0, u64::MAX]);
        for page in 0..64 {
            model.insert(base + page * 4096, 3);
        }
        check(&p, &model);
        p.remove_word(word);
        for page in 0..64 {
            model.remove(&(base + page * 4096));
        }
        check(&p, &model);
    }
    for page in 0..64 {
        assign(&mut p, &mut model, page * 4096, 1);
    }
    for rights in [usize::MAX, 17, 8, 0, 5, 7] {
        assign(&mut p, &mut model, 4096, rights);
        check(&p, &model);
    }
    for page in 0..64 {
        assign(&mut p, &mut model, page * 4096, 7);
    }
    assert!(!p.pages.contains_key(&0));
    check(&p, &model);
}

#[test]
fn permission_word_mutation_matches_independent_map_without_observer_flushes() {
    let mut p = PagePermissions::new();
    let mut model = BTreeMap::new();
    let mut random = 0x93af_415bu64;
    let rights = [0, 1, 2, 3, 4, 5, 6, 7, 8, 17, usize::MAX];
    for round in 0..4000 {
        random = random.wrapping_mul(6364136223846793005).wrapping_add(1);
        let page = (random >> 16) as usize % 192;
        let va = match random & 31 {
            0 => usize::MAX,
            1 => usize::MAX & !4095,
            2 => page * 4096 + 1,
            _ => page * 4096,
        };
        assign(
            &mut p,
            &mut model,
            va,
            rights[(random >> 32) as usize % rights.len()],
        );
        if round % 7 == 0 {
            check(&p, &model);
        }
        if round % 67 == 0 {
            p.flush_word();
            check(&p, &model);
        }
    }
    check(&p, &model);
}

#[test]
#[ignore = "host permission-metadata benchmark only; excludes guest execution, capabilities and IPC"]
fn permission_word_query_benchmark() {
    use std::{hint::black_box, time::Instant};
    for (words, alternating) in [(1, false), (256, false), (2, true), (256, true)] {
        let mut p = PagePermissions::new();
        for page in 0..words * 64 {
            p.set(page * 4096, 1);
        }
        let start = Instant::now();
        let mut checksum = 0;
        for step in 0..524288 {
            let page = if alternating {
                (step % words) * 64 + (step / words) % 64
            } else {
                step % (words * 64)
            };
            let rights = if step & 64 == 0 { 1 } else { 5 };
            let va = black_box(page * 4096);
            p.set(va, black_box(rights));
            checksum ^= p.get(va).unwrap();
        }
        println!(
            "permission-word-benchmark enabled={} words={} alternating={} operations=524288 elapsed-ns={} checksum={}",
            HOT_PERMISSION_WORD,
            words,
            alternating,
            start.elapsed().as_nanos(),
            black_box(checksum)
        );
    }
}
