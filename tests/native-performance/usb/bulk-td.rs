use super::{bulk_td::*, page, ring::*};

#[test]
fn full_window_respects_dma_boundaries_and_packet_remainders() {
    let mut trbs = [Trb::default(); 65];
    for start in [0x10000, 0x11000, 0x1ffff, 0x1_0000_0010] {
        for bytes in [
            1,
            13,
            31,
            511,
            1024,
            4096,
            65535,
            65536,
            65537,
            77824,
            1024 * 1024,
            2 * 1024 * 1024,
            4 * 1024 * 1024,
        ] {
            let td = prepare(&mut trbs, start, bytes, 1024).unwrap();
            let mut done = 0;
            for (i, trb) in td.iter().enumerate() {
                let last = i + 1 == td.len();
                let len = (trb.status & 0x1ffff) as usize;
                assert_eq!(trb.parameter, start + done as u64);
                assert!((1..=BOUNDARY).contains(&len));
                assert!((trb.parameter as usize % BOUNDARY) + len <= BOUNDARY);
                done += len;
                assert_eq!(trb.kind(), 1);
                assert_eq!(trb.control & CHAIN != 0, !last);
                assert_eq!(trb.control & IOC != 0, last);
                assert_ne!(trb.control & 4, 0);
                let remaining = if last {
                    0
                } else {
                    (bytes.div_ceil(1024) - done / 1024).min(31)
                };
                assert_eq!(trb.status >> 17, remaining as u32);
            }
            assert_eq!(done, bytes);
        }
    }
}

#[test]
fn no_partial_td_on_overflow_empty_or_insufficient_space() {
    let mut trbs = [Trb::default(); 1];
    assert!(prepare(&mut trbs, 4096, 0, 1024).is_none());
    assert!(prepare(&mut trbs, 4096, 31, 0).is_none());
    assert!(prepare(&mut trbs, 4096, 65536, 1024).is_none());
    assert!(prepare(&mut trbs, u64::MAX - 4095, 4097, 1024).is_none());
    assert_eq!(
        prepare(&mut trbs, u64::MAX - 4095, 4096, 1024)
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn short_event_counts_only_the_prefix_before_its_trb_and_its_actual_bytes() {
    let mut trbs = [Trb::default(); 3];
    let td = prepare(&mut trbs, 0x18000, 100 * 1024, 1024).unwrap();
    let event = |code: u32, residual: u32| Trb {
        status: (code << 24) | residual,
        ..Trb::default()
    };
    assert_eq!(transferred(td, 0, event(13, 1024)), Some(31 * 1024));
    assert_eq!(transferred(td, 1, event(13, 65536)), Some(32 * 1024));
    assert_eq!(transferred(td, 1, event(13, 1024)), Some(95 * 1024));
    assert_eq!(transferred(td, 2, event(13, 2048)), Some(98 * 1024));
    assert_eq!(transferred(td, 2, event(1, 0)), Some(100 * 1024));
    assert_eq!(transferred(td, 2, event(13, 4097)), None);
    assert_eq!(transferred(td, 1, event(1, 0)), None);
    assert_eq!(transferred(td, 2, event(1, 1)), None);
    assert_eq!(transferred(td, 2, event(6, 0)), None);
    assert_eq!(transferred(td, 3, event(13, 0)), None);
}

#[test]
fn unaligned_four_mib_requests_resolve_every_trb_across_ring_turns() {
    let mut mem = page();
    let base = 0x8000;
    let mut ring = unsafe { Producer::new(base, mem.0.as_mut_ptr() as usize) };
    let mut trbs = [Trb::default(); 65];
    let td = prepare(&mut trbs, 0x11000, 4 << 20, 1024).unwrap();
    assert_eq!(td.len(), 65);
    let mut slot = 0;
    for _ in 0..64 {
        let last = ring.submit(td).unwrap();
        for i in 0..td.len() {
            let ptr = base + 16 * slot as u64;
            assert_eq!(ring.pending_index(ptr), Some(i));
            assert_eq!(mem.0[slot].parameter, td[i].parameter);
            assert_eq!(last == ptr, i == td.len() - 1);
            slot = (slot + 1) % (ENTRIES - 1);
        }
        assert_eq!(ring.pending_index(base + 16 * slot as u64), None);
        ring.complete();
    }
}

#[test]
fn chained_td_spans_link_and_only_matches_its_own_ring_slots() {
    let mut mem = page();
    let base = 0x8000;
    let mut ring = unsafe { Producer::new(base, mem.0.as_mut_ptr() as usize) };
    for _ in 0..ENTRIES - 2 {
        ring.submit(&[Trb::default()]).unwrap();
        ring.complete();
    }
    let mut trbs = [Trb::default(); 3];
    let td = prepare(&mut trbs, 0x10000, 3 * BOUNDARY, 1024).unwrap();
    assert_eq!(ring.submit(td), Some(base + 16));
    let link = mem.0[ENTRIES - 1];
    assert_eq!(link.kind(), 6);
    assert_ne!(link.control & CHAIN, 0);
    assert_eq!(link.control & 3, 3);
    assert_eq!(mem.0[ENTRIES - 2].control & CYCLE, 1);
    assert_eq!(mem.0[0].control & CYCLE, 0);
    assert_eq!(ring.pending_index(base + 254 * 16), Some(0));
    assert_eq!(ring.pending_index(base), Some(1));
    assert_eq!(ring.pending_index(base + 16), Some(2));
    for ptr in [
        base - 16,
        base + 32,
        base + 1,
        base + 253 * 16,
        base + 255 * 16,
        base + 4096,
    ] {
        assert_eq!(ring.pending_index(ptr), None);
    }
    ring.complete();
    assert_eq!(ring.pending_index(base), None);
    // Link at the start of a new TD must not keep a previous CH bit.
    for _ in 2..ENTRIES - 1 {
        ring.submit(&[Trb::default()]).unwrap();
        ring.complete();
    }
    assert_eq!(ring.submit(td), Some(base + 32));
    assert_eq!(mem.0[ENTRIES - 1].control & CHAIN, 0);
}
