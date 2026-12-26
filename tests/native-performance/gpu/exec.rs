//! The test engine observes driver bindings without executing any opcodes.
use super::*;
use crate::exec::*;
use crate::softpin::{ADDRESS_48, PINNED};

struct Inspector<F> {
    tables: ppgtt::PageTables,
    inspect: F,
}
impl<F: FnMut(Word, Word) -> Retirement> Engine for Inspector<F> {
    fn tables(&mut self) -> &mut ppgtt::PageTables {
        &mut self.tables
    }
    fn post(&mut self, batch: Word) -> Retirement {
        (self.inspect)(self.tables.root(), batch)
    }
}
fn context<F: FnMut(Word, Word) -> Retirement>(id: u32, inspect: F) -> Context<Inspector<F>> {
    limited(id, 128 << 20, inspect)
}

fn limited<F: FnMut(Word, Word) -> Retirement>(
    id: u32,
    budget: Word,
    inspect: F,
) -> Context<Inspector<F>> {
    Context::new(
        id,
        budget,
        Inspector {
            tables: ppgtt::PageTables::new(8).unwrap(),
            inspect,
        },
    )
}
const BATCH: Binding = Binding {
    handle: 1,
    offset: PAGE,
    alignment: PAGE,
    flags: ADDRESS_48 | PINNED,
};
const BASE: u64 = NO_RELOC | HANDLE_LUT;
const REQUEST: ExecBuffer<'static> = ExecBuffer {
    context: 7,
    flags: BASE,
    batch_start: 8,
    batch_length: 8,
    objects: &[BATCH],
    points: &[],
};
const BINARY: Point = Point {
    handle: 1,
    flags: SIGNAL,
    value: 0,
};
const TIME: Point = Point {
    handle: 2,
    flags: SIGNAL,
    value: 5,
};

#[test]
fn mapped_pages_outlive_close_and_are_scrubbed_before_handle_reuse() {
    let hw = reset();
    let mut ctx = limited(7, 2 * PAGE, |_, _| Retirement::Retired);
    assert!(ctx.map(1).is_err());
    assert!(ctx.allocate(1, 0).is_err());
    assert!(ctx.allocate(1, PAGE - 1).is_err());
    ctx.allocate(1, PAGE).unwrap();
    let first = ctx.map(1).unwrap();
    let second = ctx.map(1).unwrap();
    let local = first.local();
    assert_eq!(local, second.local());
    unsafe {
        std::ptr::write_bytes(local as *mut u8, 0xaa, PAGE);
    }
    ctx.close(1).unwrap();
    assert!(ctx.map(1).is_err());
    assert!(ctx.close(1).is_err());
    assert_eq!(ctx.submit(&REQUEST), Err(RequestError::InvalidArgument));
    drop(first);
    ctx.allocate(1, PAGE).unwrap();
    let other = ctx.map(1).unwrap();
    assert_ne!(other.local(), local);
    assert_eq!(ctx.allocate(2, PAGE), Err(RequestError::Unsupported));
    let high = hw.0.borrow().memory.len();
    assert!(
        unsafe { std::slice::from_raw_parts(second.local() as *const u8, PAGE) }
            .iter()
            .all(|&v| v == 0xaa)
    );
    drop(second);
    ctx.allocate(2, PAGE).unwrap();
    let recycled = ctx.map(2).unwrap();
    assert_eq!(recycled.local(), local);
    assert!(
        unsafe { std::slice::from_raw_parts(recycled.local() as *const u8, PAGE) }
            .iter()
            .all(|&v| v == 0)
    );
    assert_eq!(hw.0.borrow().memory.len(), high);
}

#[test]
fn late_unmap_after_device_loss_cannot_recycle_into_a_replacement_vm() {
    let _hw = reset();
    let mapping = {
        let mut ctx = limited(7, PAGE, |_, _| {
            Retirement::Uncertain(RequestError::Transport)
        });
        ctx.allocate(1, PAGE).unwrap();
        let saved = ctx.map(1).unwrap();
        assert_eq!(ctx.submit(&REQUEST), Err(RequestError::Transport));
        saved
    };
    let local = mapping.local();
    let mut other = limited(7, PAGE, |_, _| unreachable!());
    drop(mapping);
    other.allocate(1, PAGE).unwrap();
    assert_ne!(other.map(1).unwrap().local(), local);
}

#[test]
fn closed_objects_recycle_only_in_their_vm_and_sync_names_reset() {
    let hw = reset();
    let mut ctx = limited(7, 3 * PAGE, |_, _| Retirement::Retired);
    ctx.allocate(1, PAGE).unwrap();
    ctx.allocate(2, 2 * PAGE).unwrap();
    let page = ctx.map(1).unwrap().local();
    let double = ctx.map(2).unwrap().local();
    ctx.close(1).unwrap();
    ctx.close(2).unwrap();
    assert_eq!(ctx.allocate(3, 3 * PAGE), Err(RequestError::Unsupported));
    let mut other = limited(7, PAGE, |_, _| Retirement::Retired);
    other.allocate(1, PAGE).unwrap();
    assert_ne!(other.map(1).unwrap().local(), page);
    let mut high = 0;
    for i in 0..1024 {
        ctx.allocate(1, PAGE).unwrap();
        ctx.allocate(2, 2 * PAGE).unwrap();
        assert_eq!(ctx.map(1).unwrap().local(), page);
        assert_eq!(ctx.map(2).unwrap().local(), double);
        ctx.add_sync(1, Completion::Binary(false)).unwrap();
        assert_eq!(ctx.completion(1), Some(Completion::Binary(false)));
        let result = ctx.submit(&ExecBuffer {
            flags: BASE | FENCE_ARRAY,
            points: &[BINARY],
            ..REQUEST
        });
        assert_eq!(result, Ok(Outcome::Complete));
        ctx.close(2).unwrap();
        ctx.close(1).unwrap();
        assert_eq!(ctx.completion(1), Some(Completion::Binary(true)));
        ctx.destroy_sync(1).unwrap();
        assert_eq!(ctx.completion(1), None);
        assert!(ctx.destroy_sync(1).is_err());
        let n = hw.0.borrow().memory.len();
        if i == 0 {
            high = n;
        }
        assert_eq!(n, high);
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "release CPU benchmark of allocation, map, scrub, cache flush and close"]
fn buffer_recycle_benchmark() {
    for bytes in [PAGE, 16 * PAGE] {
        for workers in [1, 4] {
            let (median, p95, rate) = super::softpin_tests::measure_edits(workers, |timer| {
                let mut ctx = limited(7, bytes, |_, _| unreachable!());
                timer.run(|| {
                    ctx.allocate(1, bytes).unwrap();
                    let map = ctx.map(1).unwrap();
                    std::hint::black_box(map.local());
                    ctx.close(1).unwrap();
                })
            });
            std::println!(
                "recycle bytes={bytes} workers={workers} p50={median} p95={p95} cycles/s={rate}"
            );
        }
    }
}

#[test]
fn invalid_handles_flags_and_syncs_never_post() {
    let hardware = reset();
    let mut ctx = context(7, |_, _| panic!("invalid submission"));
    assert!(ctx.allocate(0, PAGE).is_err());
    ctx.allocate(1, PAGE).unwrap();
    assert!(ctx.allocate(1, PAGE).is_err());
    ctx.add_sync(1, Completion::Binary(false)).unwrap();
    assert!(ctx.add_sync(1, Completion::Binary(true)).is_err());
    ctx.add_sync(2, Completion::Timeline(4)).unwrap();
    for flags in [
        0,
        NO_RELOC,
        BASE | 1,
        BASE | FENCE_ARRAY,
        BASE | TIMELINE_FENCES,
        BASE | (1 << 63),
    ] {
        assert!(ctx.submit(&ExecBuffer { flags, ..REQUEST }).is_err());
    }
    assert!(ctx
        .submit(&ExecBuffer {
            context: 2,
            ..REQUEST
        })
        .is_err());
    for binding in [
        Binding { handle: 2, ..BATCH },
        Binding {
            alignment: 3,
            ..BATCH
        },
        Binding {
            alignment: 2 * PAGE,
            ..BATCH
        },
    ] {
        assert!(ctx
            .submit(&ExecBuffer {
                objects: &[binding],
                ..REQUEST
            })
            .is_err());
    }
    assert!(ctx
        .submit(&ExecBuffer {
            objects: &[
                BATCH,
                Binding {
                    offset: 2 * PAGE,
                    ..BATCH
                }
            ],
            ..REQUEST
        })
        .is_err());
    for (sync, point) in [
        (0, BINARY),
        (FENCE_ARRAY | TIMELINE_FENCES, BINARY),
        (FENCE_ARRAY, TIME),
        (
            FENCE_ARRAY,
            Point {
                handle: 7,
                ..BINARY
            },
        ),
        (
            FENCE_ARRAY,
            Point {
                flags: WAIT | SIGNAL,
                ..BINARY
            },
        ),
        (TIMELINE_FENCES, Point { value: 1, ..BINARY }),
        (TIMELINE_FENCES, Point { value: 4, ..TIME }),
        (TIMELINE_FENCES, Point { value: 0, ..TIME }),
    ] {
        assert!(ctx
            .submit(&ExecBuffer {
                flags: BASE | sync,
                points: &[point],
                ..REQUEST
            })
            .is_err());
    }
    assert!(ctx
        .submit(&ExecBuffer {
            flags: BASE | FENCE_ARRAY,
            points: &[BINARY, BINARY],
            ..REQUEST
        })
        .is_err());
    assert_eq!(ctx.completion(1), Some(Completion::Binary(false)));
    assert_eq!(hardware.0.borrow().table_barriers, 0);
}

#[test]
fn dependencies_block_without_spinning_and_publish_only_after_retirement() {
    let hardware = reset();
    let mut ctx = context(7, |_, batch| {
        assert_eq!(batch, PAGE + 8);
        Retirement::Retired
    });
    ctx.allocate(1, PAGE).unwrap();
    ctx.add_sync(1, Completion::Binary(false)).unwrap();
    ctx.add_sync(2, Completion::Timeline(0)).unwrap();
    let points = [
        Point {
            flags: WAIT,
            ..BINARY
        },
        Point {
            flags: WAIT,
            value: 4,
            ..TIME
        },
        TIME,
    ];
    let work = ExecBuffer {
        flags: BASE | TIMELINE_FENCES,
        points: &points,
        ..REQUEST
    };
    assert_eq!(ctx.submit(&work), Ok(Outcome::Blocked));
    assert_eq!(hardware.0.borrow().table_barriers, 0);
    assert_eq!(
        ctx.submit(&ExecBuffer {
            flags: BASE | FENCE_ARRAY,
            points: &[BINARY],
            ..REQUEST
        }),
        Ok(Outcome::Complete)
    );
    assert_eq!(ctx.submit(&work), Ok(Outcome::Blocked));
    assert_eq!(ctx.completion(2), Some(Completion::Timeline(0)));
    assert_eq!(
        ctx.submit(&ExecBuffer {
            points: &[Point { value: 4, ..TIME }],
            ..work
        }),
        Ok(Outcome::Complete)
    );
    assert_eq!(ctx.submit(&work), Ok(Outcome::Complete));
    assert_eq!(ctx.completion(2), Some(Completion::Timeline(5)));
    assert_eq!(hardware.0.borrow().table_barriers, 6);
}

#[test]
fn definite_rejection_unmaps_but_uncertain_retirement_quarantines_vm() {
    let hardware = reset();
    let root = std::cell::Cell::new(0);
    let mut ctx = context(7, |vm, _| {
        if root.replace(vm) == 0 {
            Retirement::Rejected(RequestError::Unsupported)
        } else {
            Retirement::Uncertain(RequestError::Transport)
        }
    });
    ctx.allocate(1, PAGE).unwrap();
    let mapping = ctx.map(1).unwrap();
    let local = mapping.local();
    ctx.add_sync(1, Completion::Binary(false)).unwrap();
    let work = ExecBuffer {
        flags: BASE | FENCE_ARRAY,
        points: &[BINARY],
        ..REQUEST
    };
    assert_eq!(ctx.submit(&work), Err(RequestError::Unsupported));
    assert_eq!(hardware.0.borrow().table_barriers, 2);
    for _ in 0..2 {
        assert_eq!(ctx.submit(&work), Err(RequestError::Transport));
        assert_eq!(hardware.0.borrow().ppgtt(root.get(), PAGE), local);
        assert_eq!(hardware.0.borrow().table_barriers, 3);
        assert_eq!(ctx.completion(1), Some(Completion::Binary(false)));
        assert!(ctx.allocate(2, PAGE).is_err());
        assert!(ctx.map(1).is_err());
        assert_eq!(ctx.close(1), Err(RequestError::Transport));
        assert_eq!(ctx.destroy_sync(1), Err(RequestError::Transport));
    }
}

#[cfg(target_arch = "x86_64")]
fn inspect_trace(pci: &str, trace: &str) {
    struct Expected {
        ranges: Vec<(Word, Word, Word)>,
        start: Word,
        words: Vec<u32>,
    }
    let hardware = reset();
    let storage = RefCell::new(None::<Expected>);
    let mut ctx = context(1, |root, batch| {
        let expected = storage.take().unwrap();
        let model = hardware.0.borrow();
        for &(va, local, bytes) in &expected.ranges {
            for delta in (0..bytes).step_by(PAGE) {
                assert_eq!(model.ppgtt(root, va + delta), local + delta);
            }
        }
        let &(va, local, _) = expected.ranges.last().unwrap();
        assert_eq!(batch, va + expected.start);
        let ptr = model.ppgtt(root, batch);
        assert_eq!(ptr, local + expected.start);
        // The selected batch fits in the owned test allocation, checked below.
        let bytes = unsafe { std::slice::from_raw_parts(ptr as *const u32, expected.words.len()) };
        assert_eq!(bytes, expected.words);
        Retirement::Rejected(RequestError::Unsupported)
    });
    let mut buffers = BTreeMap::new();
    let mut lines = trace.lines().filter_map(|line| line.strip_prefix("NNM "));

    let mut read = |kind: &str| {
        let mut words = lines.next()?.split_whitespace();
        assert_eq!(words.next(), Some(kind));
        Some(
            words
                .map(|s| usize::from_str_radix(s, 16).unwrap())
                .collect::<Vec<_>>(),
        )
    };
    let mut count = 0;
    while let Some(header) = read("EXEC") {
        let &[id, flags, start, len, n, ns] = header.as_slice() else {
            panic!()
        };
        assert!((1..=256).contains(&n) && ns <= 256);
        let mut ranges = Vec::new();
        let mut objects = Vec::new();
        for _ in 0..n {
            let row = read("BO").unwrap();
            let &[handle, size, offset, boflags, alignment] = row.as_slice() else {
                panic!()
            };
            let handle = u32::try_from(handle).unwrap();
            assert!(size <= 64 << 20);
            let (mapping, bytes) = buffers.entry(handle).or_insert_with(|| {
                ctx.allocate(handle, size).unwrap();
                (ctx.map(handle).unwrap(), size)
            });
            let (local, bytes) = (mapping.local(), *bytes);
            assert_eq!(size, bytes);
            ranges.push((offset, local, size));
            objects.push(Binding {
                handle,
                offset,
                flags: boflags as u64,
                alignment,
            });
        }
        let words: Vec<u32> = read("BATCH")
            .unwrap()
            .into_iter()
            .map(|w| w.try_into().unwrap())
            .collect();
        let &(_, local, size) = ranges.last().unwrap();
        let bytes = words.len() * 4;
        assert!(start % 8 == 0 && start < size && bytes <= size - start);
        assert_eq!(bytes, if len == 0 { size - start } else { len });
        assert!(words.contains(&0x05000000)); // MI_BATCH_BUFFER_END
                                              // Host test memory only. The observer always refuses execution.
        unsafe {
            std::ptr::copy_nonoverlapping(words.as_ptr(), (local + start) as *mut u32, words.len())
        };
        let mut points = Vec::new();
        for _ in 0..ns {
            let row = read("SYNC").unwrap();
            let &[handle, kind, value] = row.as_slice() else {
                panic!()
            };
            assert_eq!((kind, value), (SIGNAL as usize, 0));
            let handle = u32::try_from(handle).unwrap();
            if ctx.completion(handle).is_none() {
                ctx.add_sync(handle, Completion::Binary(false)).unwrap();
            }
            points.push(Point {
                handle,
                flags: kind as u32,
                value: value as u64,
            });
        }
        let request = ExecBuffer {
            context: id.try_into().unwrap(),
            flags: flags as u64,
            batch_start: start.try_into().unwrap(),
            batch_length: len.try_into().unwrap(),
            objects: &objects,
            points: &points,
        };
        storage.replace(Some(Expected {
            ranges,
            start,
            words,
        }));
        assert_eq!(ctx.submit(&request), Err(RequestError::Unsupported));
        assert!(
            storage.borrow().is_none(),
            "engine did not see Mesa submission"
        );
        for p in &points {
            assert_eq!(ctx.completion(p.handle), Some(Completion::Binary(false)));
        }
        count += 1;
        if count == 1 {
            continue;
        }
        assert!(!points.is_empty() && n > 2);
        // Workers own independent VMs. Only metadata crosses threads.
        let sizes: Vec<_> = request
            .objects
            .iter()
            .map(|b| buffers[&b.handle].1)
            .collect();
        for workers in [1, 4] {
            let (median, p95, rate) = super::softpin_tests::measure_edits(workers, |timer| {
                let mut worker = context(request.context, |_, batch| {
                    std::hint::black_box(batch);
                    Retirement::Rejected(RequestError::Unsupported)
                });
                for (b, &size) in request.objects.iter().zip(&sizes) {
                    worker.allocate(b.handle, size).unwrap();
                }
                for p in request.points {
                    worker
                        .add_sync(p.handle, Completion::Binary(false))
                        .unwrap();
                }
                timer.run(|| assert_eq!(worker.submit(&request), Err(RequestError::Unsupported)))
            });
            std::println!("exec PCI {pci} {n} BOs {ns} signals workers={workers} ns p50={median} p95={p95} pairs/s={rate}");
        }
    }
    assert_eq!(count, 2);
    // All observations have been rejected before engine execution.
    // Release the captured handles while the CPU mappings are still live.
    for (handle, (mapping, size)) in buffers {
        ctx.close(handle).unwrap();
        assert!(ctx.map(handle).is_err());
        let local = mapping.local();
        drop(mapping);
        ctx.allocate(handle, size).unwrap();
        assert_eq!(ctx.map(handle).unwrap().local(), local);
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "requires the host-only observer built by tests/graphics/mesa-exec.py"]
fn mesa_execbuffer_requests() {
    super::softpin_tests::mesa_submits("nanami-mesa-exec.so", "", inspect_trace);
}
