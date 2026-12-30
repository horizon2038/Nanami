//! The test engine observes driver bindings without executing any opcodes.
use super::*;

#[cfg(all(target_os = "linux", target_arch = "x86_64"))]
#[path = "live.rs"]
mod live;
#[path = "resident.rs"]
mod resident;
#[path = "dma-loan.rs"]
mod dma_loan_tests;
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
    fn post(&mut self, batch: Word, _owner: &std::rc::Rc<()>) -> Retirement {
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
const BATCH: Binding = Binding::new(1, PAGE, ADDRESS_48 | PINNED, PAGE);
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
fn scoped_views_follow_bo_identity_and_sync_only_the_requested_range() {
    let hw = reset();
    let mut ctx = limited(7, 4 * PAGE, |_, _| Retirement::Retired);
    let mut other = context(7, |_, _| unreachable!());
    ctx.allocate(1, 2 * PAGE).unwrap();
    let view = ctx.map(1).unwrap();
    let alias = ctx.map(1).unwrap();
    let range = (view.local() + PAGE - 1, 3);
    hw.0.borrow_mut().flushes.clear();
    ctx.write(&view, PAGE - 1, 3, |bytes| {
        bytes.copy_from_slice(&[1, 2, 3])
    })
    .unwrap();
    assert!(hw.0.borrow().flushes.is_empty());
    assert_eq!(ctx.submit(&REQUEST), Ok(Outcome::Complete));
    assert!(hw.0.borrow().flushes.contains(&range));
    ctx.read(&alias, PAGE - 2, 5, |bytes| {
        assert_eq!(bytes, [0, 1, 2, 3, 0])
    })
    .unwrap();
    for (start, bytes) in [
        (0, 0),
        (PAGE * 2, 1),
        (PAGE, PAGE + 1),
        (1, usize::MAX),
        (usize::MAX, 1),
    ] {
        assert_eq!(
            ctx.write(&alias, start, bytes, |_| panic!()),
            Err::<(), _>(RequestError::InvalidArgument)
        );
        assert_eq!(
            ctx.read(&alias, start, bytes, |_| panic!()),
            Err::<(), _>(RequestError::InvalidArgument)
        );
    }
    ctx.close(1).unwrap();
    ctx.allocate(1, 2 * PAGE).unwrap();
    let fresh = ctx.map(1).unwrap();
    ctx.write(&alias, PAGE * 2 - 1, 1, |b| b[0] = 0xaa).unwrap();
    ctx.read(&view, PAGE * 2 - 1, 1, |b| assert_eq!(b[0], 0xaa))
        .unwrap();
    ctx.read(&fresh, 0, PAGE * 2, |b| assert!(b.iter().all(|&x| x == 0)))
        .unwrap();
    for _ in 0..2 {
        assert_eq!(
            other.read(&view, 0, 1, |_| panic!()),
            Err::<(), _>(RequestError::InvalidArgument)
        );
        assert_eq!(
            other.write(&view, 0, 1, |_| panic!()),
            Err::<(), _>(RequestError::InvalidArgument)
        );
        other.allocate(1, PAGE).unwrap();
        other.close(1).unwrap();
    }
    drop(ctx);
    assert_eq!(
        other.read(&view, 0, 1, |_| panic!()),
        Err::<(), _>(RequestError::InvalidArgument)
    );
}

#[test]
fn zeroing_a_snooped_render_buffer_preserves_cpu_lines_until_the_first_bind() {
    use nanami_uapi::intel_graphics::{Generation, Platform};
    let hardware = reset();
    for snooped in [false, true] {
        let tables = if snooped {
            ppgtt::PageTables::for_render(8, Platform::Gen9(Generation::CoffeeLake)).unwrap()
        } else {
            ppgtt::PageTables::new(8).unwrap()
        };
        let engine = Inspector { tables, inspect: |_, _| Retirement::Retired };
        let mut vm = Context::new(7, 2 * PAGE, engine);
        let mut previous = None;
        for _ in 0..2 {
            hardware.0.borrow_mut().flushes.clear();
            vm.allocate(1, 2 * PAGE).unwrap();
            let mapping = vm.map(1).unwrap();
            let start = mapping.local();
            if let Some(old) = previous {
                assert_eq!(start, old);
            }
            previous = Some(start);
            vm.read(&mapping, 0, 2 * PAGE, |b| assert!(b.iter().all(|x| *x == 0))).unwrap();
            vm.write(&mapping, 0, 2 * PAGE, |b| b.fill(0x7a)).unwrap();
            let flushed = || hardware.0.borrow().flushes.iter()
                .filter(|&&(at, _)| (start..start + 2 * PAGE).contains(&at)).count();
            assert_eq!(flushed(), usize::from(!snooped));
            assert_eq!(vm.submit(&REQUEST), Ok(Outcome::Complete));
            assert_eq!(flushed(), if snooped { 0 } else { 2 });
            vm.close(1).unwrap();
        }
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "times zeroing and host cache operations on reused buffers, no GPU"]
fn measure_render_allocation() {
    use nanami_uapi::intel_graphics::{Generation, Platform};
    use std::time::Instant;
    crate::host_cache::initialize();
    for bytes in [1_921_024, 8_294_400, 42_844_160] {
        for snooped in [false, true] {
            reset();
            let tables = if snooped {
                ppgtt::PageTables::for_render(8, Platform::Gen9(Generation::CoffeeLake)).unwrap()
            } else {
                ppgtt::PageTables::new(8).unwrap()
            };
            let engine = Inspector { tables, inspect: |_, _| Retirement::Retired };
            let mut vm = Context::new(7, bytes, engine);
            let mut samples = Vec::new();
            crate::cache::HOST_FLUSH.set(true);
            for i in 0..36 {
                let start = Instant::now();
                vm.allocate(1, bytes).unwrap();
                let elapsed = start.elapsed().as_nanos();
                if i >= 4 { samples.push(elapsed); }
                let mapping = vm.map(1).unwrap();
                vm.read(&mapping, bytes - 1, 1, |b| assert_eq!(b, [0])).unwrap();
                vm.write(&mapping, bytes - 1, 1, |b| b[0] = 1).unwrap();
                vm.close(1).unwrap();
            }
            crate::cache::HOST_FLUSH.set(false);
            samples.sort_unstable();
            std::println!("recycle bytes={bytes} snooped={snooped} ns p50={} p95={}", samples[15], samples[30]);
        }
    }
}

#[test]
fn cpu_access_coalesces_adjacent_writes_and_preserves_holes_until_bind() {
    let hw = reset();
    let mut ctx = context(7, |_, _| Retirement::Retired);
    ctx.allocate(1, PAGE).unwrap();
    let view = ctx.map(1).unwrap();
    let local = view.local();
    hw.0.borrow_mut().flushes.clear();
    for (offset, size) in [(66, 4), (65, 2), (70, 3), (68, 2)] {
        ctx.write(&view, offset, size, |b| b.fill(12)).unwrap();
    }
    assert!(hw.0.borrow().flushes.is_empty());
    ctx.write(&view, 256, 4, |b| b.fill(17)).unwrap();
    assert_eq!(hw.0.borrow().flushes, [(local + 65, 8)]);
    let invalid = ExecBuffer {
        batch_start: 1,
        ..REQUEST
    };
    assert_eq!(ctx.submit(&invalid), Err(RequestError::InvalidArgument));
    assert_eq!(hw.0.borrow().flushes, [(local + 65, 8)]);
    assert_eq!(ctx.submit(&REQUEST), Ok(Outcome::Complete));
    let relevant: Vec<_> =
        hw.0.borrow()
            .flushes
            .iter()
            .copied()
            .filter(|(a, _)| (local..local + PAGE).contains(a))
            .collect();
    assert_eq!(relevant, [(local + 65, 8), (local + 256, 4)]);
    hw.0.borrow_mut().flushes.clear();
    ctx.read(&view, 64, 196, |b| {
        assert_eq!(&b[1..9], &[12; 8]);
        assert!(b[9..192].iter().all(|&x| x == 0));
        assert_eq!(&b[192..], &[17; 4]);
    })
    .unwrap();
    ctx.read(&view, 256, 1, |b| assert_eq!(b, [17])).unwrap();
    assert_eq!(hw.0.borrow().flushes, [(local + 64, 196)]);
}

#[test]
fn resident_driver_alias_owns_its_range_through_retirement_and_close() {
    let hw = reset();
    let mut ctx = limited(7, PAGE, |root, batch| {
        let p = hw.0.borrow().ppgtt(root, batch) as *mut u8;
        unsafe {
            *p += 1;
        }
        Retirement::Retired
    });
    ctx.allocate(1, PAGE).unwrap();
    let view = ctx.map(1).unwrap();
    let lease = ctx.map_driver(1).unwrap();
    assert!(ctx.map_driver(1).is_err());
    assert!(ctx.read(&view, 0, 1, |_| ()).is_err());
    assert!(ctx.write(&view, 0, 1, |_| ()).is_err());
    let other = context(7, |_, _| unreachable!());
    assert!(unsafe { other.driver_address(&lease) }.is_err());
    let address = unsafe { ctx.driver_address(&lease).unwrap() };
    let range = (address as Word, PAGE);
    hw.0.borrow_mut().flushes.clear();
    for i in [3, 17] {
        unsafe {
            address.add(8).write(i);
        }
        assert_eq!(ctx.submit(&REQUEST), Ok(Outcome::Complete));
        assert_eq!(unsafe { address.add(8).read() }, i + 1);
    }
    assert_eq!(
        hw.0.borrow()
            .flushes
            .iter()
            .filter(|&&x| x == range)
            .count(),
        4
    );
    drop(view);
    ctx.close(1).unwrap();
    assert!(ctx.allocate(1, PAGE).is_err());
    assert_eq!(unsafe { ctx.driver_address(&lease) }, Ok(address));
    drop(lease);
    ctx.allocate(1, PAGE).unwrap();
    let view = ctx.map(1).unwrap();
    assert_eq!(ctx.read(&view, 8, 1, |s| s[0]), Ok(0));
}

#[test]
fn resident_alias_publishes_final_writes_and_stops_on_loss() {
    let hw = reset();
    let mut ctx = context(7, |_, _| Retirement::Uncertain(RequestError::Transport));
    ctx.allocate(1, PAGE).unwrap();
    let view = ctx.map(1).unwrap();
    let lease = ctx.map_driver(1).unwrap();
    unsafe {
        ctx.driver_address(&lease).unwrap().add(8).write(0x31);
    }
    drop(lease);
    assert_eq!(ctx.read(&view, 8, 1, |s| s[0]), Ok(0x31));
    ctx.allocate(2, PAGE).unwrap();
    let second = ctx.map_driver(2).unwrap();
    let addr = unsafe { ctx.driver_address(&second) }.unwrap() as Word;
    let objects = [Binding::new(2, 2 * PAGE, ADDRESS_48 | PINNED, PAGE), BATCH];
    hw.0.borrow_mut().flushes.clear();
    let request = ExecBuffer {
        objects: &objects,
        ..REQUEST
    };
    assert_eq!(ctx.submit(&request), Err(RequestError::Transport));
    assert_eq!(
        unsafe { ctx.driver_address(&second) },
        Err(RequestError::Transport)
    );
    drop(second);
    let events = &hw.0.borrow().flushes;
    assert!(events.contains(&(view.local(), PAGE)));
    assert_eq!(events.iter().filter(|&&e| e == (addr, PAGE)).count(), 1);
}

#[test]
fn retirement_orders_device_write_before_cpu_access_and_loss_revokes_aliases() {
    let hw = reset();
    let mut done = false;
    let mut ctx = limited(7, PAGE, |root, batch| {
        if done {
            return Retirement::Uncertain(RequestError::Transport);
        }
        done = true;
        let ptr = hw.0.borrow().ppgtt(root, batch);
        unsafe {
            assert_eq!(*(ptr as *const u8), 0x76);
            *(ptr as *mut u8) = 0xa5;
        }
        Retirement::Retired
    });
    ctx.allocate(1, PAGE).unwrap();
    let first = ctx.map(1).unwrap();
    let second = ctx.map(1).unwrap();
    ctx.write(&first, 8, 1, |b| b[0] = 0x76).unwrap();
    assert_eq!(ctx.submit(&REQUEST), Ok(Outcome::Complete));
    hw.0.borrow_mut().flushes.clear();
    assert_eq!(ctx.read(&second, 8, 1, |b| b[0]), Ok(0xa5));
    assert_eq!(hw.0.borrow().flushes, [(first.local() + 8, 1)]);
    assert_eq!(ctx.submit(&REQUEST), Err(RequestError::Transport));
    assert_eq!(
        ctx.read(&first, 0, 1, |_| panic!()),
        Err::<(), _>(RequestError::Transport)
    );
    assert_eq!(
        ctx.write(&second, 0, 1, |_| panic!()),
        Err::<(), _>(RequestError::Transport)
    );
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "release CPU benchmark of scoped BO access and cache management"]
fn buffer_view_benchmark() {
    for handoff in [false, true] {
        for bytes in [64, PAGE, 16 * PAGE] {
            for workers in [1, 4] {
                let (median, p95, rate) = super::softpin_tests::measure_edits(workers, |timer| {
                    let mut ctx = limited(7, 16 * PAGE, |_, _| {
                        Retirement::Rejected(RequestError::Unsupported)
                    });
                    ctx.allocate(1, 16 * PAGE).unwrap();
                    let view = ctx.map(1).unwrap();
                    timer.run(|| {
                        ctx.write(&view, 0, bytes, |b| b.fill(std::hint::black_box(12)))
                            .unwrap();
                        if handoff {
                            assert_eq!(ctx.submit(&REQUEST), Err(RequestError::Unsupported));
                        }
                        ctx.read(&view, 0, bytes, |b| {
                            std::hint::black_box(b[bytes / 2]);
                        })
                        .unwrap();
                    })
                });
                std::println!(
                "views handoff={handoff} bytes={bytes} workers={workers} p50={median} p95={p95} pairs/s={rate}"
            );
            }
        }
    }
}

fn render_target_bytes(step: usize) -> usize {
    let pitch = (80 * step * 4).next_multiple_of(256);
    (pitch * 45 * step).next_multiple_of(PAGE)
}

#[test]
#[ignore = "host DMA accounting for independently resizing triple-buffered render targets"]
fn render_target_resize_budget() {
    use std::{sync::Barrier, thread, time::Instant};
    let mut complete = true;
    for (workers, grow_first) in [(1, false), (4, false), (1, true), (4, true)] {
        let start = Barrier::new(workers);
        let results = thread::scope(|scope| {
            let run = || {
                let hw = reset();
                let mut ctx = context(7, |_, _| unreachable!());
                let base = hw.0.borrow().memory.len();
                start.wait();
                let now = Instant::now();
                let mut completed = 0;
                let mut peak = 0;
                // Three 32-bit attachments between 1280x720 and 1920x1080
                // in 80x45 increments. Start a fresh pool at either end.
                for i in 0usize..=16 {
                    let delta = i.abs_diff(8);
                    let step = if grow_first { 24 - delta } else { 16 + delta };
                    let bytes = render_target_bytes(step);
                    if (1..=3).any(|id| ctx.allocate(id, bytes).is_err()) {
                        break;
                    }
                    assert_eq!(ctx.buffer_memory().unwrap().live as usize * PAGE, bytes * 3);
                    peak = peak.max(bytes * 3);
                    for id in 1..=3 {
                        ctx.close(id).unwrap();
                    }
                    assert_eq!(ctx.buffer_memory().unwrap().live, 0);
                    completed += 1;
                }
                let ns = now.elapsed().as_nanos();
                let model = hw.0.borrow();
                let grants = &model.memory[base..];
                let retained: usize = grants.iter().map(|m| m.bytes).sum();
                (completed, peak, retained, grants.len(), ns)
            };
            let handles: Vec<_> = (0..workers).map(|_| scope.spawn(run)).collect();
            handles.into_iter().map(|h| h.join().unwrap()).collect::<Vec<_>>()
        });
        for (completed, peak, retained, grants, ns) in results {
            std::println!(
                "resize workers={workers} grow_first={grow_first} steps={completed} peak={peak} retained={retained} grants={grants} ns={ns}"
            );
            complete &= completed == 17;
            if !grow_first {
                assert_eq!((retained, grants), (peak, 3));
            }
        }
    }
    assert!(complete, "the 128 MiB pool must support either direction of resize");
}

#[test]
fn webkit_buffers_fit_after_growing_the_desktop() {
    reset();
    let mut ctx = context(7, |_, _| unreachable!());
    for step in 16..=24 {
        let bytes = render_target_bytes(step);
        for id in 1..=3 {
            ctx.allocate(id, bytes).unwrap();
        }
        for id in 1..=3 {
            ctx.close(id).unwrap();
        }
    }

    // Successful WebKitWebProcess allocations, in order, from the four-vCPU
    // Surf test in docs/gpu-surf.md. Model sizes and lifetimes only. Keep
    // both 18,939,996-byte objects alive together before the first paint.
    let requests: [usize; 14] = [
        4096,
        2 << 20,
        2 << 20,
        2 << 20,
        2_840_656,
        2_187_680,
        2_840_656,
        2_187_680,
        1_052_768,
        2 << 20,
        2 << 20,
        2 << 20,
        18_939_996,
        18_939_996,
    ];
    for (index, bytes) in requests.into_iter().enumerate() {
        ctx.allocate(index as u32 + 1, bytes.next_multiple_of(PAGE))
            .unwrap();
    }
    let high = ctx.buffer_memory().unwrap();
    assert_eq!(high.live as usize * PAGE, 61_599_744);
    ctx.close(13).unwrap();

    // Keep at most three page-rounded Zink requests live. No new DMA
    // grant should be needed for the rest of this sequence.
    const IMAGE: usize = 1_920_000_usize.next_multiple_of(PAGE);
    ctx.allocate(15, IMAGE).unwrap();
    ctx.allocate(16, 4 << 20).unwrap();
    ctx.allocate(17, IMAGE).unwrap();
    ctx.allocate(18, IMAGE).unwrap();
    for (old, new) in [(15, 19), (17, 20)] {
        ctx.close(old).unwrap();
        ctx.allocate(new, IMAGE).unwrap();
    }
    let painted = ctx.buffer_memory().unwrap();
    assert_eq!(painted.live as usize * PAGE, 52_613_120);
    assert_eq!(painted.reserved, high.reserved);
    for id in (1..=12).chain([14, 16, 18, 19, 20]) {
        ctx.close(id).unwrap();
    }
    assert_eq!(ctx.buffer_memory().unwrap().live, 0);
}

#[test]
fn growing_render_targets_lend_only_requested_pages_and_rejoin_after_unmap() {
    let hw = reset();
    let mut ctx = limited(7, 256 * PAGE, |_, _| unreachable!());
    ctx.allocate(1, 8 * PAGE).unwrap();
    ctx.close(1).unwrap();
    ctx.allocate(2, 9 * PAGE).unwrap();
    let target = ctx.map(2).unwrap();
    let base = target.local();
    let usage = ctx.buffer_memory().unwrap();
    assert_eq!((usage.live, usage.peak, usage.reserved), (9, 9, 24));
    assert!(ctx.read(&target, 9 * PAGE - 1, 2, |_| ()).is_err());
    ctx.write(&target, 0, 9 * PAGE, |b| b.fill(0x28)).unwrap();
    ctx.allocate(3, 7 * PAGE).unwrap();
    let tail = ctx.map(3).unwrap();
    assert_eq!(tail.local(), base + 9 * PAGE);
    ctx.write(&tail, 0, 7 * PAGE, |b| b.fill(0xdd)).unwrap();
    ctx.close(2).unwrap();
    ctx.close(3).unwrap();
    drop(target);
    assert_eq!(ctx.buffer_memory().unwrap().live, 7);
    assert!(ctx.read(&tail, 0, 7 * PAGE, |b| b.iter().all(|v| *v == 0xdd)).unwrap());
    drop(tail);
    ctx.allocate(4, 16 * PAGE).unwrap();
    let joined = ctx.map(4).unwrap();
    assert_eq!(joined.local(), base);
    assert!(ctx.read(&joined, 0, 16 * PAGE, |b| b.iter().all(|v| *v == 0)).unwrap());
    assert_eq!(ctx.buffer_memory().unwrap().reserved, 24);
    assert_eq!(hw.0.borrow().partitions, [(base, 16 * PAGE)]);
}

#[test]
fn cold_unrelated_large_or_low_headroom_requests_keep_the_exact_dma_size() {
    // Total pages, pinned pages, idle pages before the 9-page request.
    for (budget, pinned, idle) in [(256, 0, 0), (256, 0, 4), (255, 0, 8), (256, 120, 8)] {
        let hw = reset();
        let mut ctx = limited(7, budget * PAGE, |_, _| unreachable!());
        if pinned != 0 {
            ctx.allocate(1, pinned * PAGE).unwrap();
        }
        if idle != 0 {
            ctx.allocate(2, idle * PAGE).unwrap();
            ctx.close(2).unwrap();
        }
        ctx.allocate(3, 9 * PAGE).unwrap();
        let usage = ctx.buffer_memory().unwrap();
        assert_eq!(usage.live as usize, pinned + 9);
        assert_eq!(usage.reserved as usize, pinned + idle + 9);
        assert!(hw.0.borrow().partitions.is_empty());
    }
}

#[test]
fn only_an_uncommitted_rounded_dma_miss_retries_the_exact_size() {
    use nanami_uapi::os::{OS_RESPONSE_DMA_UNAVAILABLE, OS_RESPONSE_INVALID_ARGUMENT};
    let miss = RequestError::Status(OS_RESPONSE_DMA_UNAVAILABLE);
    for error in [RequestError::Transport, RequestError::Protocol,
        RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT), miss] {
        let hw = reset();
        let mut ctx = limited(7, 256 * PAGE, |_, _| unreachable!());
        ctx.allocate(1, 8 * PAGE).unwrap();
        ctx.close(1).unwrap();
        hw.0.borrow_mut().reject_dma.push((16 * PAGE, error));
        let result = ctx.allocate(2, 9 * PAGE);
        let usage = ctx.buffer_memory().unwrap();
        if error == miss {
            assert_eq!(result, Ok(()));
            assert_eq!((usage.live, usage.peak, usage.reserved), (9, 9, 17));
        } else {
            assert_eq!(result, Err(error));
            assert_eq!((usage.live, usage.peak, usage.reserved), (0, 8, 8));
        }
        assert!(hw.0.borrow().reject_dma.is_empty());
        assert!(hw.0.borrow().partitions.is_empty());
        assert_eq!(ctx.idle_pages(), (8, 8));
    }
}

#[test]
fn exhausted_retry_leaves_the_pool_and_handle_available() {
    let hw = reset();
    let mut ctx = limited(7, 256 * PAGE, |_, _| unreachable!());
    let miss = RequestError::Status(nanami_uapi::os::OS_RESPONSE_DMA_UNAVAILABLE);
    hw.0.borrow_mut().reject_dma.push((8 * PAGE, miss));
    assert_eq!(ctx.allocate(1, 8 * PAGE), Err(miss));
    ctx.allocate(1, 8 * PAGE).unwrap();
    ctx.close(1).unwrap();
    hw.0.borrow_mut().reject_dma.extend([(9 * PAGE, miss), (16 * PAGE, miss)]);
    assert_eq!(ctx.allocate(2, 9 * PAGE), Err(miss));
    assert!(hw.0.borrow().reject_dma.is_empty());
    assert_eq!(ctx.buffer_memory().unwrap().reserved, 8);
    ctx.allocate(2, 8 * PAGE).unwrap();
    assert_eq!(ctx.buffer_memory().unwrap().reserved, 8);
}

#[test]
fn uncertain_fresh_dma_split_quarantines_the_entire_rounded_grant() {
    let hw = reset();
    let mut ctx = limited(7, 256 * PAGE, |_, _| unreachable!());
    ctx.allocate(1, 8 * PAGE).unwrap();
    let old = ctx.map(1).unwrap().local();
    ctx.close(1).unwrap();
    hw.0.borrow_mut().refuse_partition = true;
    assert_eq!(ctx.allocate(2, 9 * PAGE), Err(RequestError::Transport));
    hw.0.borrow_mut().refuse_partition = false;
    let usage = ctx.buffer_memory().unwrap();
    assert_eq!((usage.live, usage.peak, usage.reserved), (0, 8, 24));
    assert_eq!(ctx.idle_pages(), (8, 8));
    ctx.allocate(2, 7 * PAGE).unwrap();
    assert_eq!(ctx.map(2).unwrap().local(), old);
    ctx.allocate(3, 16 * PAGE).unwrap();
    assert_eq!(ctx.buffer_memory().unwrap().reserved, 40);
    assert_ne!(ctx.map(3).unwrap().local(), hw.0.borrow().partitions[0].0);
}

// Lend the model neighboring pieces of one aligned host allocation.
// The backing belongs to the test and outlives all of the handles.
fn adjacent_grants<F: FnMut(Word, Word) -> Retirement>(
    hw: &Hardware, ctx: &mut Context<Inspector<F>>, storage: &mut [u8],
    pages: &[usize], virtual_gap: usize, physical_gap: usize,
) -> Word {
    let start = (storage.as_mut_ptr() as Word).next_multiple_of(PAGE);
    let mut local = start;
    for (i, &n) in pages.iter().enumerate() {
        if i == 1 {
            local += virtual_gap;
            hw.0.borrow_mut().next_physical += physical_gap;
        }
        let bytes = n * PAGE;
        assert!(local + bytes <= storage.as_ptr() as Word + storage.len());
        hw.0.borrow_mut().next_grant = Some(Memory { local, physical: 0, bytes, release: |_, _| {} });
        ctx.allocate(i as u32 + 1, bytes).unwrap();
        assert!(hw.0.borrow().next_grant.is_none());
        local += bytes;
    }
    start
}

#[test]
fn adjacent_grants_satisfy_a_larger_buffer_only_after_retirement() {
    let hw = reset();
    let mut storage = vec![0; 13 * PAGE];
    let start = std::cell::Cell::new(0);
    let mut ctx = limited(7, 12 * PAGE, |root, batch| {
        let model = hw.0.borrow();
        assert_eq!(model.ppgtt(root, batch), start.get() + 8);
        for i in 0..10 {
            assert_eq!(model.ppgtt(root, PAGE + i * PAGE), start.get() + i * PAGE);
        }
        Retirement::Retired
    });
    start.set(adjacent_grants(&hw, &mut ctx, &mut storage, &[3, 4, 5], 0, 0));
    let pinned = ctx.map(2).unwrap();
    ctx.write(&pinned, 0, 4 * PAGE, |p| p.fill(0x8a)).unwrap();
    for handle in 1..=3 { ctx.close(handle).unwrap(); }
    assert_eq!(ctx.allocate(1, 10 * PAGE), Err(RequestError::Unsupported));
    assert!(hw.0.borrow().partitions.is_empty());
    assert!(ctx.read(&pinned, 0, 4 * PAGE, |p| p.iter().all(|&v| v == 0x8a)).unwrap());
    drop(pinned);
    assert_eq!(ctx.idle_pages(), (12, 5));
    ctx.allocate(1, 10 * PAGE).unwrap();
    let whole = ctx.map(1).unwrap();
    assert_eq!(whole.local(), start.get());
    assert!(ctx.read(&whole, 0, 10 * PAGE, |p| p.iter().all(|&v| v == 0)).unwrap());
    assert_eq!(ctx.submit(&REQUEST), Ok(Outcome::Complete));
    assert_eq!(ctx.idle_pages(), (2, 2));
    ctx.close(1).unwrap();
    drop(whole);
    assert_eq!(ctx.idle_pages(), (12, 12));
    ctx.allocate(1, 12 * PAGE).unwrap();
    let usage = ctx.buffer_memory().unwrap();
    assert_eq!((usage.live, usage.peak, usage.reserved), (12, 12, 12));
    assert_eq!(hw.0.borrow().partitions.len(), 4);
}

#[test]
fn adjacent_grants_cover_the_webkit_request_after_six_full_hd_buffers() {
    const FRAME: usize = 1920 * 1080 * 4 / PAGE;
    const REQUEST_BYTES: usize = 42_840_132_usize.next_multiple_of(PAGE);
    for physical_gap in [0, 17 * PAGE] {
        let hw = reset();
        let mut storage = vec![0; (6 * FRAME + 1) * PAGE];
        let mut ctx = limited(7, 6 * FRAME * PAGE, |_, _| unreachable!());
        let base = adjacent_grants(&hw, &mut ctx, &mut storage, &[FRAME; 6], 0, physical_gap);
        for handle in 1..=6 {
            let view = ctx.map(handle).unwrap();
            ctx.write(&view, 0, PAGE, |p| p.fill(handle as u8)).unwrap();
            ctx.close(handle).unwrap();
        }
        assert_eq!(ctx.idle_pages(), (6 * FRAME, FRAME));
        ctx.allocate(7, REQUEST_BYTES).unwrap();
        let image = ctx.map(7).unwrap();
        assert_eq!(image.local(), base);
        assert!(ctx.read(&image, 0, REQUEST_BYTES, |p| p.iter().all(|&v| v == 0)).unwrap());
        // Only the first 335 pages of the sixth buffer are part of the loan.
        let ranges = image.dma_ranges(base, REQUEST_BYTES).unwrap().collect::<Vec<_>>();
        if physical_gap == 0 {
            assert_eq!(ranges, [(base, REQUEST_BYTES)]);
        } else {
            assert_eq!(ranges.len(), 6);
            for (i, &(va, bytes)) in ranges.iter().enumerate() {
                assert_eq!(va, base + i * FRAME * PAGE);
                assert_eq!(bytes, if i < 5 { FRAME * PAGE } else { 335 * PAGE });
            }
        }
        assert_eq!(ctx.idle_pages(), (1690, 1690));
        assert_eq!(ctx.buffer_memory().unwrap().reserved as usize, 6 * FRAME);
    }
}

#[test]
fn fragmented_render_buffer_binds_each_physical_run_and_keeps_a_single_cpu_view() {
    let hw = reset();
    let mut storage = vec![0; 17 * PAGE];
    let base = std::cell::Cell::new(0);
    let mut ctx = limited(7, 16 * PAGE, |root, batch| {
        let model = hw.0.borrow();
        assert_eq!(model.ppgtt(root, batch), base.get() + 5 * PAGE + 8);
        for page in 0..13 {
            assert_eq!(model.ppgtt(root, (1 + page) * PAGE), base.get() + page * PAGE);
        }
        Retirement::Retired
    });
    base.set(adjacent_grants(&hw, &mut ctx, &mut storage, &[4, 5, 7], 0, 6 * PAGE));
    for (handle, n) in [(1, 4), (2, 5), (3, 7)] {
        let view = ctx.map(handle).unwrap();
        ctx.write(&view, 0, n * PAGE, |p| p.fill(0x87)).unwrap();
        ctx.close(handle).unwrap();
    }
    assert_eq!(ctx.idle_pages(), (16, 7));
    ctx.allocate(1, 13 * PAGE).unwrap();
    let view = ctx.map(1).unwrap();
    assert_eq!(view.local(), base.get());
    assert!(ctx.read(&view, 0, 13 * PAGE, |p| p.iter().all(|&v| v == 0)).unwrap());
    let offset = base.get() - storage.as_ptr() as usize;
    assert!(storage[offset + 13 * PAGE..offset + 16 * PAGE].iter().all(|&v| v == 0x87));
    assert_eq!(ctx.idle_pages(), (3, 3));
    ctx.write(&view, 4 * PAGE - 8, 16, |p| p.fill(0xb1)).unwrap();
    for _ in 0..3 {
        let request = ExecBuffer { batch_start: (5 * PAGE + 8) as _, ..REQUEST };
        assert_eq!(ctx.submit(&request), Ok(Outcome::Complete));
    }
    assert_eq!(ctx.read(&view, 4 * PAGE - 8, 16, |p| p == [0xb1; 16]), Ok(true));
    ctx.close(1).unwrap();
    assert_eq!(ctx.allocate(2, 13 * PAGE), Err(RequestError::Unsupported));
    drop(view);
    assert_eq!(ctx.idle_pages(), (16, 7));
    ctx.allocate(2, 16 * PAGE).unwrap();
    let view = ctx.map(2).unwrap();
    assert!(ctx.read(&view, 0, 16 * PAGE, |p| p.iter().all(|&v| v == 0)).unwrap());
    assert_eq!(ctx.buffer_memory().unwrap().reserved, 16);
}

#[test]
fn adjacent_grants_require_matching_virtual_addresses_and_explicit_dma_exhaustion() {
    let unavailable = RequestError::Status(nanami_uapi::os::OS_RESPONSE_DMA_UNAVAILABLE);
    for (va, pa, failure, reuse) in [
        (PAGE, 0, None, false),
        (0, PAGE, None, true),
        (0, 0, Some(RequestError::Transport), false),
        (0, PAGE, Some(RequestError::Transport), false),
        (0, 0, Some(unavailable), true),
        (0, PAGE, Some(unavailable), true),
        (PAGE, PAGE, Some(unavailable), false),
    ] {
        let hw = reset();
        let mut storage = vec![0; 11 * PAGE];
        let mut ctx = limited(7, if failure.is_some() { 18 * PAGE } else { 9 * PAGE },
            |_, _| unreachable!());
        let base = adjacent_grants(&hw, &mut ctx, &mut storage, &[4, 5], va, pa);
        for handle in 1..=2 { ctx.close(handle).unwrap(); }
        if let Some(error) = failure {
            hw.0.borrow_mut().reject_dma.push((9 * PAGE, error));
        }
        let result = ctx.allocate(1, 9 * PAGE);
        if reuse {
            result.unwrap();
            assert_eq!(ctx.map(1).unwrap().local(), base);
            assert_eq!(ctx.buffer_memory().unwrap().reserved, 9);
        } else {
            assert_eq!(result, Err(failure.unwrap_or(RequestError::Unsupported)));
            assert_eq!(ctx.idle_pages(), (9, 5));
            assert!(hw.0.borrow().partitions.is_empty());
        }
    }
}

#[test]
fn failed_scatter_confirmation_scrubs_nothing_and_retires_only_the_uncertain_extent() {
    let hw = reset();
    let mut storage = vec![0; 17 * PAGE];
    let mut ctx = limited(7, 16 * PAGE, |_, _| unreachable!());
    let start = adjacent_grants(&hw, &mut ctx, &mut storage, &[4, 5, 7], 0, PAGE);
    for (h, n) in [(1, 4), (2, 5), (3, 7)] {
        let view = ctx.map(h).unwrap();
        ctx.write(&view, 0, n * PAGE, |p| p.fill(0x92)).unwrap();
        ctx.close(h).unwrap();
    }
    hw.0.borrow_mut().reject_partition_at = Some(start + 4 * PAGE);
    assert_eq!(ctx.allocate(4, 13 * PAGE), Err(RequestError::Transport));
    let offset = start - storage.as_ptr() as Word;
    assert!(storage[offset..offset + 16 * PAGE].iter().all(|&v| v == 0x92));
    assert_eq!(ctx.idle_pages(), (11, 7));
    assert_eq!(ctx.allocate(4, 11 * PAGE), Err(RequestError::Unsupported));
    ctx.allocate(4, 4 * PAGE).unwrap();
    ctx.allocate(5, 7 * PAGE).unwrap();
    assert_eq!(ctx.map(4).unwrap().local(), start);
    assert_eq!(ctx.map(5).unwrap().local(), start + 9 * PAGE);
    let usage = ctx.buffer_memory().unwrap();
    assert_eq!((usage.live, usage.peak, usage.reserved), (11, 16, 16));
}

#[test]
fn adjacent_grants_can_start_with_a_split_tail_and_end_with_single_pages() {
    for fail in [true, false] {
        let hw = reset();
        let mut storage = vec![0; 10 * PAGE];
        let mut ctx = limited(7, 9 * PAGE, |_, _| unreachable!());
        let base = adjacent_grants(&hw, &mut ctx, &mut storage, &[4, 3, 1, 1], 0, 0);
        ctx.close(1).unwrap();
        ctx.allocate(1, 2 * PAGE).unwrap();
        let live = ctx.map(1).unwrap();
        ctx.write(&live, 0, 2 * PAGE, |p| p.fill(0x52)).unwrap();
        for handle in 2..=4 { ctx.close(handle).unwrap(); }
        hw.0.borrow_mut().refuse_partition = fail;
        let result = ctx.allocate(2, 7 * PAGE);
        hw.0.borrow_mut().refuse_partition = false;
        if fail {
            assert_eq!(result, Err(RequestError::Transport));
            assert_eq!(ctx.idle_pages(), (4, 2));
            ctx.allocate(2, 2 * PAGE).unwrap();
            ctx.allocate(3, 2 * PAGE).unwrap();
            assert_eq!(ctx.map(3).unwrap().local(), base + 7 * PAGE);
            assert_eq!(ctx.allocate(4, PAGE), Err(RequestError::Unsupported));
        } else {
            result.unwrap();
            assert_eq!(hw.0.borrow().partitions, [
                (base, 4 * PAGE), (base + 4 * PAGE, 3 * PAGE), (base + 2 * PAGE, 7 * PAGE),
            ]);
        }
        assert_eq!(ctx.map(2).unwrap().local(), base + 2 * PAGE);
        assert!(ctx.read(&live, 0, 2 * PAGE, |p| p.iter().all(|&v| v == 0x52)).unwrap());
    }
}

#[test]
fn separate_frame_slots_keep_adjacent_render_grants_independent() {
    // The same status can indicate a live alias when checking one grant.
    let busy = RequestError::Status(nanami_uapi::os::OS_RESPONSE_ILLEGAL_OPERATION);
    for failure in [None, Some(RequestError::Transport), Some(busy)] {
        let hw = reset();
        let mut storage = vec![0; 10 * PAGE];
        let mut ctx = limited(7, 9 * PAGE, |_, _| unreachable!());
        let base = adjacent_grants(&hw, &mut ctx, &mut storage, &[4, 5], 0, 0);
        for (handle, n) in [(1, 4), (2, 5)] {
            let view = ctx.map(handle).unwrap();
            ctx.write(&view, 0, n * PAGE, |p| p.fill(0x91)).unwrap();
            ctx.close(handle).unwrap();
        }
        let second = base + 4 * PAGE;
        hw.0.borrow_mut().frame_slot_gap = Some(second);
        hw.0.borrow_mut().reject_recheck = failure.map(|error| (second, error));
        let result = ctx.allocate(7, 8 * PAGE);
        let offset = base - storage.as_ptr() as Word;
        if let Some(error) = failure {
            assert_eq!(result, Err(error));
            assert_eq!(ctx.idle_pages(), (0, 0));
            assert!(storage[offset..offset + 9 * PAGE].iter().all(|&v| v == 0x91));
            continue;
        }
        result.unwrap();
        assert_eq!(hw.0.borrow().partitions, [
            (base, 4 * PAGE), (second, 5 * PAGE), (base, 4 * PAGE), (second, 5 * PAGE),
        ]);
        let image = ctx.map(7).unwrap();
        assert_eq!(image.dma_ranges(base, 8 * PAGE).unwrap().collect::<Vec<_>>(),
            [(base, 4 * PAGE), (second, 4 * PAGE)]);
        assert!(ctx.read(&image, 0, 8 * PAGE, |p| p.iter().all(|&v| v == 0)).unwrap());
        assert!(storage[offset + 8 * PAGE..offset + 9 * PAGE].iter().all(|&v| v == 0x91));
        assert_eq!(ctx.idle_pages(), (1, 1));
        ctx.close(7).unwrap();
        drop(image);
        assert_eq!(ctx.idle_pages(), (9, 5));
    }
}

#[test]
fn adjacent_grants_require_final_confirmation_before_scrubbing() {
    let hw = reset();
    let mut storage = vec![0; 10 * PAGE];
    let mut ctx = limited(7, 9 * PAGE, |_, _| unreachable!());
    let base = adjacent_grants(&hw, &mut ctx, &mut storage, &[4, 5], 0, 0);
    for (handle, n) in [(1, 4), (2, 5)] {
        let view = ctx.map(handle).unwrap();
        ctx.write(&view, 0, n * PAGE, |p| p.fill(0x91)).unwrap();
        ctx.close(handle).unwrap();
    }
    hw.0.borrow_mut().refuse_join = true;
    assert_eq!(ctx.allocate(1, 9 * PAGE), Err(RequestError::Transport));
    hw.0.borrow_mut().refuse_join = false;
    let usage = ctx.buffer_memory().unwrap();
    assert_eq!((usage.live, usage.peak, usage.reserved), (0, 9, 9));
    assert_eq!(ctx.idle_pages(), (0, 0));
    assert_eq!(ctx.allocate(1, PAGE), Err(RequestError::Unsupported));
    let offset = base - storage.as_ptr() as Word;
    assert!(storage[offset..offset + 9 * PAGE].iter().all(|&v| v == 0x91));
}

#[test]
fn dma_parts_pin_and_scrub_only_their_own_pages_then_rejoin() {
    let hw = reset();
    let base = std::cell::Cell::new(0usize);
    let mut ctx = limited(7, 8 * PAGE, |root, batch| {
        let model = hw.0.borrow();
        assert_eq!(model.ppgtt(root, batch), base.get() + 2 * PAGE + 8);
        assert_eq!(model.ppgtt(root, 3 * PAGE), base.get() + 4 * PAGE);
        assert_eq!(model.ppgtt(root, 8 * PAGE), base.get() + 5 * PAGE);
        Retirement::Retired
    });
    ctx.allocate(1, 8 * PAGE).unwrap();
    let original = ctx.map(1).unwrap();
    base.set(original.local());
    ctx.write(&original, 0, 8 * PAGE, |b| b.fill(0x68)).unwrap();
    let check = |usage: nanami_uapi::gpu::renderer::BufferMemory, live| {
        assert_eq!((usage.live, usage.peak, usage.reserved, usage.budget), (live, 8, 8, 8));
    };
    check(ctx.buffer_memory().unwrap(), 8);
    ctx.close(1).unwrap();
    assert_eq!(ctx.allocate(2, PAGE), Err(RequestError::Unsupported));
    check(ctx.buffer_memory().unwrap(), 8);
    drop(original);
    check(ctx.buffer_memory().unwrap(), 0);
    assert!(ctx.allocate(2, 0).is_err());
    assert!(ctx.allocate(2, PAGE - 1).is_err());
    ctx.allocate(2, 2 * PAGE).unwrap();
    let left = ctx.map(2).unwrap();
    assert_eq!(left.local(), base.get());
    ctx.write(&left, 0, 2 * PAGE, |b| {
        assert!(b.iter().all(|x| *x == 0));
        b.fill(0x45);
    }).unwrap();
    ctx.allocate(1, 3 * PAGE).unwrap();
    let middle = ctx.map(1).unwrap();
    assert_eq!(middle.local(), base.get() + 2 * PAGE);
    ctx.write(&middle, 0, 3 * PAGE, |b| b.fill(0x32)).unwrap();
    ctx.allocate(3, 3 * PAGE).unwrap();
    let right = ctx.map(3).unwrap();
    assert_eq!(right.local(), base.get() + 5 * PAGE);
    assert!(ctx.read(&middle, 3 * PAGE - 1, 2, |_| ()).is_err());
    let bindings = [Binding::new(3, 8 * PAGE, PINNED, PAGE), BATCH];
    assert_eq!(ctx.submit(&ExecBuffer { objects: &bindings, ..REQUEST }), Ok(Outcome::Complete));
    ctx.close(1).unwrap();
    ctx.close(2).unwrap();
    ctx.close(3).unwrap();
    drop(right);
    drop(left);
    check(ctx.buffer_memory().unwrap(), 3);
    assert!(ctx.allocate(1, 4 * PAGE).is_err());
    // Best fit must choose the shorter run to the left of the pinned middle.
    ctx.allocate(1, 2 * PAGE).unwrap();
    let part = ctx.map(1).unwrap();
    assert_eq!(part.local(), base.get());
    assert!(ctx.read(&part, 0, 2 * PAGE, |b| b.iter().all(|v| *v == 0)).unwrap());
    assert!(ctx.read(&middle, 0, 3 * PAGE, |b| b.iter().all(|v| *v == 0x32)).unwrap());
    ctx.close(1).unwrap();
    check(ctx.buffer_memory().unwrap(), 5);
    drop(part);
    drop(middle);
    check(ctx.buffer_memory().unwrap(), 0);
    ctx.allocate(4, 8 * PAGE).unwrap();
    let all = ctx.map(4).unwrap();
    assert_eq!(all.local(), base.get());
    assert!(ctx.read(&all, 0, 8 * PAGE, |b| b.iter().all(|v| *v == 0)).unwrap());
    assert_eq!(hw.0.borrow().partitions, [(base.get(), 8 * PAGE)]);
}

#[test]
fn idle_pages_separate_reusable_extents_from_charged_and_pinned_storage() {
    let hw = reset();
    let mut ctx = limited(7, 16 * PAGE, |_, _| unreachable!());
    assert_eq!(ctx.idle_pages(), (0, 0));
    ctx.allocate(1, 12 * PAGE).unwrap();
    ctx.allocate(2, 3 * PAGE).unwrap();
    ctx.close(1).unwrap();
    let pinned = ctx.map(2).unwrap();
    ctx.close(2).unwrap();
    assert_eq!(ctx.idle_pages(), (12, 12));
    ctx.allocate(3, 4 * PAGE).unwrap();
    ctx.allocate(4, 2 * PAGE).unwrap();
    ctx.close(3).unwrap();
    // The middle two pages are still in use. Neither side can
    // satisfy seven pages, even with another grant of one page.
    assert_eq!(ctx.allocate(5, 7 * PAGE), Err(RequestError::Unsupported));
    assert_eq!(ctx.idle_pages(), (10, 6));
    drop(pinned);
    assert_eq!(ctx.idle_pages(), (13, 6));
    ctx.close(4).unwrap();
    assert_eq!(ctx.idle_pages(), (15, 12));
    // A failed split takes its entire original grant out of circulation.
    hw.0.borrow_mut().refuse_partition = true;
    assert_eq!(ctx.allocate(6, 2 * PAGE), Err(RequestError::Transport));
    assert_eq!(ctx.idle_pages(), (12, 12));
    let pages = ctx.buffer_memory().unwrap();
    assert_eq!((pages.live, pages.reserved, pages.budget), (0, 15, 16));
}

#[test]
fn unconfirmed_dma_partition_is_quarantined_without_scrubbing_or_reuse() {
    let hw = reset();
    let mut ctx = limited(7, 3 * PAGE, |_, _| unreachable!());
    ctx.allocate(1, 3 * PAGE).unwrap();
    let mapping = ctx.map(1).unwrap();
    let local = mapping.local();
    ctx.write(&mapping, 0, 3 * PAGE, |b| b.fill(0xa4)).unwrap();
    drop(mapping);
    ctx.close(1).unwrap();
    hw.0.borrow_mut().refuse_partition = true;
    assert_eq!(ctx.allocate(2, PAGE), Err(RequestError::Transport));
    hw.0.borrow_mut().refuse_partition = false;
    let usage = ctx.buffer_memory().unwrap();
    assert_eq!((usage.live, usage.peak, usage.reserved, usage.budget), (0, 3, 3, 3));
    assert_eq!(ctx.idle_pages(), (0, 0));
    assert_eq!(ctx.allocate(2, PAGE), Err(RequestError::Unsupported));
    assert_eq!(ctx.allocate(2, 3 * PAGE), Err(RequestError::Unsupported));
    assert!(unsafe { std::slice::from_raw_parts(local as *const u8, 3 * PAGE) }
        .iter().all(|v| *v == 0xa4));
}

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
        Binding {
            relocation_count: 1,
            ..BATCH
        },
        Binding {
            relocs_ptr: 1,
            ..BATCH
        },
        Binding {
            reserved: [1, 0],
            ..BATCH
        },
        Binding {
            reserved: [0, 1],
            ..BATCH
        },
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
            objects.push(Binding::new(handle, offset, boflags as u64, alignment));
        }
        let words: Vec<u32> = read("BATCH")
            .unwrap()
            .into_iter()
            .map(|w| w.try_into().unwrap())
            .collect();
        let &(_, _, size) = ranges.last().unwrap();
        let bytes = words.len() * 4;
        assert!(start % 8 == 0 && start < size && bytes <= size - start);
        assert_eq!(bytes, if len == 0 { size - start } else { len });
        assert!(words.contains(&0x05000000)); // MI_BATCH_BUFFER_END
        let mapping = &buffers[&objects.last().unwrap().handle].0;
        ctx.write(mapping, start, bytes, |dest| {
            for (slot, word) in dest.chunks_exact_mut(4).zip(words.iter()) {
                slot.copy_from_slice(&word.to_le_bytes());
            }
        })
        .unwrap();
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
