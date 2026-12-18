// Test nodes encode the high bits of a synthetic Frame descriptor. Reuse the
// suites' existing PTE models and injected failures for each attempted slot.
use crate::{frame_run::FrameSlot, CapabilityError};

thread_local! {
    pub static RANGE_COUNTS: std::cell::Cell<(usize, usize)> = const { std::cell::Cell::new((0, 0)) };
}

pub fn slot(frame: usize) -> FrameSlot {
    FrameSlot::pooled(frame, frame & !2047, frame & 2047)
}

pub fn invoke(
    node: usize,
    offset: usize,
    count: usize,
    va: usize,
    map: bool,
    mut leaf: impl FnMut(usize, usize) -> Result<(), CapabilityError>,
) -> (Result<(), CapabilityError>, usize) {
    assert!(count > 1 && offset + count <= 2048);
    RANGE_COUNTS.with(|counts| {
        let (maps, unmaps) = counts.get();
        counts.set((maps + usize::from(map), unmaps + usize::from(!map)));
    });
    for i in 0..count {
        if let Err(error) = leaf(node + offset + i, va + i * 4096) {
            return (Err(error), i);
        }
    }
    (Ok(()), count)
}

#[test]
fn node_slot_rights_holes_and_singletons_split_batches() {
    use crate::frame_run::FrameRun;
    let mut pending = None;
    let mut calls = Vec::new();
    let mut flush = |run: FrameRun<usize>| {
        let mut n = 0;
        run.submit(
            |frame| {
                assert!(matches!(frame, 89 | 90));
                Ok(())
            },
            |node, offset, count| {
                assert_eq!(count, 2);
                assert!(matches!(
                    (node, offset),
                    (0, 87) | (2048, 89) | (2048, 92) | (2048, 94)
                ));
                (Ok(()), count)
            },
            |_, confirmed| {
                assert!(confirmed);
                n += 1;
            },
        )
        .unwrap();
        calls.push((run.base / 4096, run.attributes, n));
    };
    for (page, frame, attrs) in [
        (1, 87, 5),
        (2, 88, 5),
        (3, 2048 + 89, 5),
        (4, 2048 + 90, 5),
        (5, 2048 + 92, 5),
        (6, 2048 + 93, 5),
        (7, 2048 + 94, 1),
        (8, 2048 + 95, 1),
        (10, 89, 1),
        (11, 90, 1),
    ] {
        let frame = if page == 11 {
            FrameSlot::single(frame)
        } else {
            slot(frame)
        };
        if let Some(run) = FrameRun::push(&mut pending, page * 4096, frame, attrs) {
            flush(run);
        }
    }
    flush(pending.unwrap());
    assert_eq!(
        calls,
        [
            (1, 5, 2),
            (3, 5, 2),
            (5, 5, 2),
            (7, 1, 2),
            (10, 1, 1),
            (11, 1, 1)
        ]
    );
}

#[test]
fn partial_prefix_fence_failure_and_stale_mr2_never_retry() {
    use crate::frame_run::FrameRun;
    use CapabilityError::{Fatal, InvalidArgument};
    for (status, count, expected, confirmed, attempted) in [
        (Ok(()), 128, Ok(()), 128, 128),
        (Err(InvalidArgument), 37, Err(InvalidArgument), 37, 38),
        (Err(Fatal), 37, Err(Fatal), 0, 38),
        (Err(Fatal), 128, Err(Fatal), 0, 128),
        (Ok(()), 37, Err(Fatal), 0, 128),
        (Err(InvalidArgument), 4096, Err(InvalidArgument), 0, 128),
    ] {
        let mut run = None;
        for i in 0..128 {
            assert!(FrameRun::push(&mut run, (i + 1) * 4096, slot(32 + i), ()).is_none());
        }
        let mut calls = 0;
        let mut records = 0;
        let result = run.unwrap().submit(
            |_| panic!("unexpected scalar operation"),
            |node, offset, n| {
                calls += 1;
                assert_eq!((node, offset, n), (0, 32, 128));
                (status, count)
            },
            |va, ok| {
                assert_eq!(va, (records + 1) * 4096);
                assert_eq!(ok, records < confirmed);
                records += 1;
            },
        );
        assert_eq!((result, calls, records), (expected, 1, attempted));
    }
}
