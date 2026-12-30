//! Private i915 layout checks. No GPU or untrusted input is involved.
use super::*;
use crate::softpin::{GpuBuffer, Object, Submission, ADDRESS_48, PINNED};
const FLAGS: u64 = ADDRESS_48 | PINNED;

fn object(buffer: &GpuBuffer, offset: Word) -> Object<'_> {
    Object {
        buffer,
        offset,
        flags: FLAGS,
    }
}

#[test]
fn only_core_render_vms_keep_snooped_aliases_cached_across_submissions() {
    use nanami_uapi::intel_graphics::{Generation::*, Platform::*};

    let hardware = reset();
    let pool = crate::softpin::BufferPool::new(2 * PAGE);
    let buffer = pool.allocate(2 * PAGE).unwrap();
    buffer.share(&pool).unwrap();
    let alias = buffer.shared_address(&pool).unwrap();
    let objects = [object(&buffer, 0x4000_0000)];
    let check = |mut vm: ppgtt::PageTables, explicit: bool| {
        let before = hardware.0.borrow().table_barriers;
        hardware.0.borrow_mut().flushes.clear();
        // SAFETY: the worker owns this live mapping. A PPGTT walk in the
        // host model checks the alias, without executing any instructions.
        unsafe { alias.write_volatile(11) };
        let work = Submission::bind(&mut vm, &objects, 0, 8).unwrap();
        let mapped = hardware.0.borrow().ppgtt(vm.root(), work.batch) as *mut u8;
        assert_eq!(mapped, alias);
        assert_eq!(unsafe { mapped.read_volatile() }, 11);
        unsafe { mapped.write_volatile(22) };
        work.retire(&mut vm).unwrap();
        assert!(vm.vacant());
        assert_eq!(unsafe { alias.read_volatile() }, 22);
        let model = hardware.0.borrow();
        let data_flushes = model.flushes.iter()
            .filter(|&&(at, _)| (alias as Word..alias as Word + 2 * PAGE).contains(&at))
            .count();
        assert_eq!(data_flushes, if explicit { 2 } else { 0 });
        assert!(model.flushes.len() > data_flushes, "PTE writes must still be published");
        assert_eq!(model.table_barriers - before, 2);
    };
    for platform in [Broadwell, Gen9(Skylake), Gen9(KabyLake), Gen9(CoffeeLake)] {
        let vm = ppgtt::PageTables::for_render(8, platform).unwrap();
        check(vm.sibling().unwrap(), false);
        check(vm, false);
    }
    let vm = ppgtt::PageTables::new(8).unwrap();
    check(vm.sibling().unwrap(), true);
    check(vm, true);
    buffer.unshare();
}

#[test]
fn a_non_snooping_first_bind_still_writes_back_the_entire_clear() {
    use nanami_uapi::intel_graphics::{Generation, Platform};
    let hardware = reset();
    let render = ppgtt::PageTables::for_render(8, Platform::Gen9(Generation::CoffeeLake)).unwrap();
    let mut other = ppgtt::PageTables::new(8).unwrap();
    let pool = crate::softpin::BufferPool::new(2 * PAGE);
    let buffer = pool.allocate_for(2 * PAGE, &render).unwrap();
    let start = buffer.cpu_access(&pool, 8, 4, true).unwrap() - 8;
    let objects = [object(&buffer, 0x4000_0000)];
    hardware.0.borrow_mut().flushes.clear();
    let work = Submission::bind(&mut other, &objects, 0, 8).unwrap();
    assert!(hardware.0.borrow().flushes.contains(&(start, 2 * PAGE)));
    work.retire(&mut other).unwrap();
}

#[test]
fn invalid_objects_and_batches_are_rejected_before_mapping() {
    let hardware = reset();
    let mut tables = ppgtt::PageTables::new(8).unwrap();
    let a = GpuBuffer::allocate(2 * PAGE).unwrap();
    let b = GpuBuffer::allocate(PAGE).unwrap();
    let before = hardware.0.borrow().memory.len();
    assert!(GpuBuffer::allocate(0).is_err());
    assert!(GpuBuffer::allocate(PAGE + 1).is_err());
    for (offset, flags) in [
        (1, FLAGS),
        (1 << 47, FLAGS),
        ((1 << 47) - PAGE, FLAGS),
        (Word::MAX - PAGE + 1, FLAGS),
        (0xffff_0000_0000_0000, FLAGS),
        (1 << 32, PINNED),
        ((1 << 32) - PAGE, PINNED),
        (PAGE, ADDRESS_48),
        (PAGE, FLAGS | 1 << 50),
    ] {
        let objects = [Object {
            buffer: &a,
            offset,
            flags,
        }];
        assert!(Submission::bind(&mut tables, &objects, 0, 8).is_err());
    }
    for (offset, len) in [
        (PAGE, 0),
        (0, PAGE + 8),
        (1, 8),
        (0, 4),
        (PAGE - 8, 16),
        (Word::MAX - 7, 16),
    ] {
        assert!(Submission::bind(&mut tables, &[object(&b, 0)], offset, len).is_err());
    }
    assert!(Submission::bind(&mut tables, &[], 0, 0).is_err());
    for objects in [
        [object(&a, PAGE), object(&a, PAGE * 4)],
        [object(&b, PAGE * 2), object(&a, PAGE)],
    ] {
        assert!(Submission::bind(&mut tables, &objects, 0, 0).is_err());
    }
    assert_eq!(hardware.0.borrow().memory.len(), before);
}

#[test]
fn packed_render_chains_reconnect_the_long_run_in_each_shared_leaf() {
    use nanami_uapi::intel_graphics::{Generation, Platform};

    let hardware = reset();
    let mut vm = ppgtt::PageTables::for_render(8, Platform::Gen9(Generation::CoffeeLake)).unwrap();
    let base = 0x540000000;
    let lookup = |vm: &ppgtt::PageTables, page| {
        hardware.0.borrow().translation(vm.root(), base + page * PAGE).unwrap()
    };
    let empty = lookup(&vm, 0);
    // A short tail followed by 464 pages of the next BO, twice. The
    // third leaf has two small prefixes and a larger object after a gap.
    let parts = [(0usize, 48), (48, 512), (560, 512), (1072, 8), (1104, 430)];
    let buffers = parts.map(|(_, n)| GpuBuffer::allocate(n * PAGE).unwrap());
    for batch in [4, 0, 1] {
        let mut entries = core::array::from_fn::<_, 5, _>(|i| {
            object(&buffers[i], base + parts[i].0 * PAGE)
        });
        entries.swap(batch, 4);
        hardware.0.borrow_mut().flushes.clear();
        let work = Submission::bind(&mut vm, &entries, 8, 8).unwrap();
        assert_eq!(work.batch, base + parts[batch].0 * PAGE + 8);
        for page in 0..3 * 512 {
            let expected = parts.iter().zip(&buffers).find_map(|(&(first, n), b)| {
                (first..first + n).contains(&page).then(|| (b.local() + (page - first) * PAGE, true))
            });
            assert_eq!(lookup(&vm, page), expected.unwrap_or(empty), "page {page}");
        }
        work.retire(&mut vm).unwrap();
        assert!(vm.vacant());
        for page in 0..3 * 512 {
            assert_eq!(lookup(&vm, page), empty);
        }
        if batch != 4 {
            // Only short prefixes and the directory links need writing.
            assert!(hardware.0.borrow().flushes.iter().all(|&(_, len)| len <= 48 * 8));
        }
    }
}

#[test]
fn separate_frame_slots_cannot_back_a_single_stream_loan() {
    let hw = reset();
    let mut storage = vec![0; 7 * PAGE];
    let start = (storage.as_mut_ptr() as Word).next_multiple_of(PAGE);
    let pool = crate::softpin::BufferPool::new(6 * PAGE);
    let mut grants = Vec::new();
    for local in [start, start + 3 * PAGE] {
        hw.0.borrow_mut().next_grant = Some(Memory {
            local, physical: 0, bytes: 3 * PAGE, release: |_, _| {},
        });
        grants.push(pool.allocate(3 * PAGE).unwrap());
    }
    drop(grants);
    hw.0.borrow_mut().frame_slot_gap = Some(start + 3 * PAGE);
    assert!(matches!(pool.allocate(6 * PAGE),
        Err(RequestError::Status(nanami_uapi::os::OS_RESPONSE_ILLEGAL_OPERATION))));
    assert_eq!(hw.0.borrow().partitions.len(), 2);
    assert_eq!(pool.idle_pages(), (0, 0));
}

#[test]
fn scatter_binding_rolls_back_whole_objects_and_the_current_prefix_on_a_late_conflict() {
    use nanami_uapi::intel_graphics::{Generation, Platform};
    let hardware = reset();
    let mut vm = ppgtt::PageTables::for_render(8, Platform::Gen9(Generation::CoffeeLake)).unwrap();
    let (guard, local) = request_dma(PAGE).unwrap();
    let batch = GpuBuffer::allocate(PAGE).unwrap();
    let mut storage = vec![0; 14 * PAGE];
    let start = (storage.as_mut_ptr() as Word).next_multiple_of(PAGE);
    let pool = crate::softpin::BufferPool::new(13 * PAGE);
    let mut grants = Vec::new();
    for (page, n) in [(0, 4), (4, 7), (11, 2)] {
        hardware.0.borrow_mut().next_physical += 5 * PAGE;
        hardware.0.borrow_mut().next_grant = Some(Memory {
            local: start + page * PAGE, physical: 0, bytes: n * PAGE, release: |_, _| {},
        });
        grants.push(pool.allocate(n * PAGE).unwrap());
    }
    drop(grants);
    // A stream requires a single DMA loan even under pressure.
    assert!(matches!(pool.allocate(13 * PAGE), Err(RequestError::Unsupported)));
    let packed = pool.allocate_for(13 * PAGE, &vm).unwrap();
    let base = 0x540000000;
    let tail = base + 505 * PAGE;
    let end = tail + 13 * PAGE;
    let empty = hardware.0.borrow().translation(vm.root(), base);
    let objects = [object(&batch, base), object(&packed, tail)];
    let lookup = |root, addr| hardware.0.borrow().translation(root, addr);
    let duplicate = [object(&packed, base), object(&packed, tail)];
    assert!(matches!(Submission::bind(&mut vm, &duplicate, 0, 8), Err(RequestError::InvalidArgument)));
    for conflict in [tail + 5 * PAGE, tail + 12 * PAGE] {
        vm.map(conflict, guard, PAGE).unwrap();
        assert!(matches!(Submission::bind(&mut vm, &objects, 0, 8), Err(RequestError::Protocol)));
        for addr in (base..=end).step_by(PAGE) {
            let expected = if addr == conflict { Some((local, true)) } else { empty };
            assert_eq!(lookup(vm.root(), addr), expected, "after rollback at {addr:#x}");
        }
        vm.unmap(conflict, PAGE);
        assert!(vm.vacant());
        let work = Submission::bind(&mut vm, &objects, 11 * PAGE + 8, 0).unwrap();
        assert_eq!(work.batch, tail + 11 * PAGE + 8);
        assert_eq!(lookup(vm.root(), base), Some((batch.local(), true)));
        for addr in (tail..end).step_by(PAGE) {
            assert_eq!(lookup(vm.root(), addr), Some((start + (addr - tail), true)));
        }
        work.retire(&mut vm).unwrap();
        assert!(vm.vacant());
        for addr in (base..=end).step_by(PAGE) {
            assert_eq!(lookup(vm.root(), addr), empty);
        }
    }
}

#[test]
fn a_conflict_after_reordering_keeps_the_prior_mapping_and_discards_new_runs() {
    use nanami_uapi::intel_graphics::{Generation, Platform};

    let hardware = reset();
    let mut vm = ppgtt::PageTables::for_render(8, Platform::Gen9(Generation::CoffeeLake)).unwrap();
    let (physical, local) = request_dma(PAGE).unwrap();
    let batch = GpuBuffer::allocate(PAGE).unwrap();
    let packed = GpuBuffer::allocate(400 * PAGE).unwrap();
    let base = 0x540000000;
    let tail = base + PAGE * 64;
    let empty = hardware.0.borrow().translation(vm.root(), base);
    let objects = [object(&packed, tail), object(&batch, base)];
    Submission::bind(&mut vm, &objects, 0, 8).unwrap().retire(&mut vm).unwrap();
    vm.map(base, physical, PAGE).unwrap();
    assert!(matches!(Submission::bind(&mut vm, &objects, 0, 8), Err(RequestError::Protocol)));
    assert_eq!(hardware.0.borrow().translation(vm.root(), base), Some((local, true)));
    for page in 1..512 {
        assert_eq!(hardware.0.borrow().translation(vm.root(), base + PAGE * page), empty);
    }
    vm.unmap(base, PAGE);
    assert!(vm.vacant());
}

#[test]
fn packed_objects_reuse_the_first_run_without_restoring_its_neighbors() {
    use nanami_uapi::intel_graphics::{Generation, Platform};

    let hardware = reset();
    let mut vm = ppgtt::PageTables::for_render(8, Platform::Gen9(Generation::CoffeeLake)).unwrap();
    let large = GpuBuffer::allocate(320 * PAGE).unwrap();
    let batch = GpuBuffer::allocate(PAGE).unwrap();
    let base = 0x540000000;
    let hole = hardware.0.borrow().translation(vm.root(), base).unwrap();
    assert!(!hole.1);
    for index in [397, 411] {
        let at = base + index * PAGE;
        let objects = [object(&large, base), object(&batch, at)];
        hardware.0.borrow_mut().flushes.clear();
        let work = Submission::bind(&mut vm, &objects, 8, 0).unwrap();
        assert_eq!(work.batch, at + 8);
        let lookup = |addr| hardware.0.borrow().translation(vm.root(), addr);
        assert_eq!(lookup(base), Some((large.local(), true)));
        assert_eq!(lookup(base + 319 * PAGE), Some((large.local() + 319 * PAGE, true)));
        assert_eq!(lookup(base + 320 * PAGE), Some(hole));
        assert_eq!(lookup(at), Some((batch.local(), true)));
        if index == 411 {
            assert_eq!(lookup(base + 397 * PAGE), Some(hole));
            assert!(hardware.0.borrow().flushes.iter().all(|&(_, bytes)| bytes <= 8));
        }
        work.retire(&mut vm).unwrap();
        assert!(vm.vacant());
        for addr in [base, at] {
            assert_eq!(hardware.0.borrow().translation(vm.root(), addr), Some(hole));
        }
    }
}

#[test]
fn late_conflict_rolls_back_only_new_mappings_and_batch_order_is_preserved() {
    let hardware = reset();
    let mut tables = ppgtt::PageTables::new(8).unwrap();
    let mut other = ppgtt::PageTables::new(8).unwrap();
    let (physical, local) = request_dma(PAGE).unwrap();
    let upper = 0xffff_8000_0000_0000;
    let page = 1 << 47;
    tables.map(page, physical, PAGE).unwrap();
    let high = GpuBuffer::allocate(PAGE).unwrap();
    let low = GpuBuffer::allocate(PAGE).unwrap();
    let objects = [object(&high, upper), object(&low, PAGE)];
    assert!(matches!(
        Submission::bind(&mut tables, &objects, 8, 0),
        Err(RequestError::Protocol)
    ));
    assert_eq!(hardware.0.borrow().ppgtt(tables.root(), upper), local);
    assert_eq!(
        hardware.0.borrow().table_barriers,
        2,
        "initial bind and rollback"
    );
    tables.unmap(page, PAGE);
    let first = Submission::bind(&mut tables, &objects, 8, 0).unwrap();
    assert_eq!(first.batch, PAGE + 8);
    assert_eq!(
        hardware.0.borrow().table_barriers,
        4,
        "one barrier per edit"
    );
    let reverse = [object(&low, PAGE), object(&high, upper)];
    let second = Submission::bind(&mut other, &reverse, 16, 8).unwrap();
    assert_eq!(second.batch, upper + 16);
    assert_eq!(
        hardware.0.borrow().ppgtt(other.root(), upper + 16),
        high.local() + 16
    );
    assert_eq!(second.retire(&mut tables), Err(RequestError::Protocol));
    assert_eq!(
        hardware.0.borrow().ppgtt(tables.root(), PAGE + 8),
        low.local() + 8
    );
    first.retire(&mut tables).unwrap();
    let again = Submission::bind(&mut tables, &objects, 0, 0).unwrap();
    again.retire(&mut tables).unwrap();
}

// One private VM and DMA arena per host worker. Warm all page tables
// before the start barrier. Report aggregate throughput over the wall
// interval across workers, and individual bind+retire latency.
#[cfg(target_arch = "x86_64")]
fn measure(pci: &str, layout: &[(Word, Word)], offset: Word, len: Word, workers: usize) -> (u128, u128, u128) {
    let (platform, _) = nanami_uapi::intel_graphics::inventory(u16::from_str_radix(pci, 16).unwrap()).unwrap();
    let render = std::env::var_os("NANAMI_CACHE_RENDER_LLC").is_some();
    if render {
        crate::host_cache::initialize();
    }
    measure_edits(workers, |timer| {
        let mut table = if render {
            ppgtt::PageTables::for_render(8, platform).unwrap()
        } else {
            ppgtt::PageTables::new(8).unwrap()
        };
        let buffers: Vec<_> = layout
            .iter()
            .map(|(_, size)| GpuBuffer::allocate(*size).unwrap())
            .collect();
        let objects: Vec<_> = layout
            .iter()
            .zip(&buffers)
            .map(|((address, _), buffer)| object(buffer, *address))
            .collect();
        timer.run(|| {
            let work = Submission::bind(&mut table, &objects, offset, len).unwrap();
            std::hint::black_box(work.batch);
            work.retire(&mut table).unwrap();
        })
    })
}

#[cfg(target_arch = "x86_64")]
use std::{sync::Barrier, time::Instant};

// The layout test above has no live CPU alias. A resident ICD may keep
// an alias for the whole frame. Compare explicit cache maintenance to
// the shared-LLC policy with identical allocation, mapping and barriers.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "runs host cache instructions on independent CPU workers, no GPU"]
fn resident_alias_latency() {
    use nanami_uapi::intel_graphics::{Generation, Platform};
    let snooped = std::env::var_os("NANAMI_CACHE_RENDER_LLC").is_some();
    if std::env::var_os("NANAMI_CACHE_BASELINE").is_none() {
        crate::host_cache::initialize();
    }
    for workers in [1, 4] {
        for bytes in [64 * 1024, 4 * 1024 * 1024] {
            for resident in [false, true] {
                // Use the same count on both paths. A short 32-iteration
                // window cannot measure the cached path reliably.
                let samples = if bytes == 65536 { 16384 } else { 2048 };
                let (median, p95, rate) = measure_edits(workers, |timer| {
                    let mut tables = if snooped {
                        ppgtt::PageTables::for_render(8, Platform::Gen9(Generation::CoffeeLake)).unwrap()
                    } else {
                        ppgtt::PageTables::new(8).unwrap()
                    };
                    let pool = crate::softpin::BufferPool::new(bytes);
                    let buffer = pool.allocate(bytes).unwrap();
                    let alias = resident.then(|| {
                        buffer.share(&pool).unwrap();
                        buffer.shared_address(&pool).unwrap()
                    });
                    let objects = [object(&buffer, 0x4000_0000)];
                    let sample = timer.run_count(samples, || {
                        if let Some(alias) = alias {
                            // SAFETY: the worker owns the full live mapping.
                            unsafe { alias.write_volatile(1) };
                        }
                        let work = Submission::bind(&mut tables, &objects, 0, 8).unwrap();
                        std::hint::black_box(work.batch);
                        work.retire(&mut tables).unwrap();
                        if let Some(alias) = alias {
                            // SAFETY: the same mapping is still pinned.
                            assert_eq!(unsafe { alias.read_volatile() }, 1);
                        }
                    });
                    if resident {
                        buffer.unshare();
                    }
                    sample
                });
                std::println!(
                    "alias={resident} workers={workers} bytes={bytes} samples={samples} ns p50={median} p95={p95} pairs/s={rate} snooped={snooped}"
                );
            }
        }
    }
}

// Measure page table maintenance on actual cache lines. Keep two data
// allocations live on both paths. Changing the DMA backing must force
// fresh translations even if all virtual addresses and sizes match.
#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "optimized per-owner CPU measurements with no GPU execution"]
fn render_binding_latency() {
    use nanami_uapi::intel_graphics::{Generation, Platform};
    crate::host_cache::initialize();
    for workers in [1, 4] {
        for pages in [1, 8, 16, 32, 64, 128, 256, 512, 1024] {
            for changing in [false, true] {
                let samples = if pages <= 128 { 16384 } else { 4096 };
                let (median, p95, rate) = measure_edits(workers, |timer| {
                    let mut vm = ppgtt::PageTables::for_render(
                        8, Platform::Gen9(Generation::CoffeeLake),
                    ).unwrap();
                    let buffers = [
                        GpuBuffer::allocate(pages * PAGE).unwrap(),
                        GpuBuffer::allocate(pages * PAGE).unwrap(),
                    ];
                    let mut index = 0;
                    let run = timer.run_count(samples, || {
                        index ^= usize::from(changing);
                        let objects = [object(&buffers[index], 0x4000_0000)];
                        let work = Submission::bind(&mut vm, &objects, 0, 8).unwrap();
                        std::hint::black_box(work.batch);
                        work.retire(&mut vm).unwrap();
                    });
                    assert!(vm.vacant());
                    run
                });
                std::println!(
                    "bindings workers={workers} pages={pages} changing={changing} samples={samples} ns p50={median} p95={p95} pairs/s={rate}"
                );
            }
        }
    }
}

#[cfg(target_arch = "x86_64")]
type Sample = (Instant, Instant, Vec<u128>);
#[cfg(target_arch = "x86_64")]
pub(super) struct Timer<'a>(&'a Barrier, Hardware);

#[cfg(target_arch = "x86_64")]
impl Timer<'_> {
    pub(super) fn run(self, submit: impl FnMut()) -> Sample {
        self.run_count(2048, submit)
    }

    pub(super) fn run_count(self, count: usize, mut submit: impl FnMut()) -> Sample {
        let Self(barrier, hardware) = self;
        let mut latencies = Vec::with_capacity(count);
        submit();
        let memory = hardware.0.borrow().memory.len();
        barrier.wait();
        let start = Instant::now();
        for _ in 0..count {
            let t = Instant::now();
            submit();
            latencies.push(t.elapsed().as_nanos());
        }
        let end = Instant::now();
        cache::HOST_FLUSH.set(false);
        assert_eq!(hardware.0.borrow().memory.len(), memory);
        (start, end, latencies)
    }
}

#[cfg(target_arch = "x86_64")]
pub(super) fn measure_edits(
    workers: usize,
    setup: impl Fn(Timer) -> Sample + Sync,
) -> (u128, u128, u128) {
    let barrier = Barrier::new(workers);
    let worker = || {
        cache::HOST_FLUSH.set(true);
        setup(Timer(&barrier, reset()))
    };
    let runs: Vec<_> = std::thread::scope(|scope| {
        let tasks: Vec<_> = (0..workers).map(|_| scope.spawn(worker)).collect();
        tasks.into_iter().map(|t| t.join().unwrap()).collect()
    });
    let first = runs.iter().map(|r| r.0).min().unwrap();
    let last = runs.iter().map(|r| r.1).max().unwrap();
    let mut samples: Vec<_> = runs.into_iter().flat_map(|r| r.2).collect();
    samples.sort_unstable();
    let count = samples.len();
    (
        samples[count / 2],
        samples[count * 95 / 100],
        count as u128 * 1_000_000_000 / (last - first).as_nanos(),
    )
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "needs a trusted host vk-check, ANV/HasVK ICDs and Mesa DRM test library"]
fn mesa_execbuffer_layouts() {
    mesa_submits(
        "src/intel/tools/libintel_noop_drm_shim.so",
        "submit",
        |pci, trace| {
            let hardware = reset();
            let mut table = ppgtt::PageTables::new(8).unwrap();
            let mut found = false;
            for batch in trace.split("Batch offset=").skip(1) {
                let (header, body) = batch.split_once('\n').unwrap();
                let (offset, len) = header.split_once(" len=").unwrap();
                let hex =
                    |v: &str| usize::from_str_radix(v.strip_prefix("0x").unwrap(), 16).unwrap();
                let offset = hex(offset);
                let len = hex(len.split_whitespace().next().unwrap());
                let mut buffers = Vec::new();
                let mut names = Vec::new();
                for line in body
                    .lines()
                    .filter_map(|s| s.trim_start().strip_prefix("BO: addr="))
                {
                    let (start, end) = line
                        .split_whitespace()
                        .next()
                        .unwrap()
                        .split_once('-')
                        .unwrap();
                    let start = hex(start);
                    let size = hex(end).checked_sub(start).unwrap() + 1;
                    assert!(size <= 64 << 20 && buffers.len() < 256);
                    buffers.push((GpuBuffer::allocate(size).unwrap(), start, size));
                    names.push(line.split_once(" name=").unwrap().1);
                }
                assert_eq!(names.last(), Some(&"batch"));
                let objects: Vec<_> = buffers
                    .iter()
                    .map(|(buffer, address, _)| object(buffer, *address))
                    .collect();
                let work = Submission::bind(&mut table, &objects, offset, len).unwrap();
                assert_eq!(work.batch, objects.last().unwrap().offset + offset);
                let mut pages = 0;
                for (buffer, address, size) in &buffers {
                    let model = hardware.0.borrow();
                    for delta in (0..*size).step_by(PAGE) {
                        assert_eq!(
                            model.ppgtt(table.root(), address + delta),
                            buffer.local() + delta
                        );
                        pages += 1;
                    }
                }
                work.retire(&mut table).unwrap();
                if !names.contains(&"user") {
                    continue;
                }
                assert!(names.contains(&"shaders") || names.contains(&"instruction pool"));
                assert!(objects.iter().any(|o| o.offset >> 47 == 0x1ffff));
                assert!(objects.iter().any(|o| o.offset < 1 << 32));
                found = true;
                let layout: Vec<_> = buffers.iter().map(|(_, va, size)| (*va, *size)).collect();
                for workers in [1, 4] {
                    let (median, p95, rate) = measure(pci, &layout, offset, len, workers);
                    std::println!("PCI {pci} {} BOs {pages} pages workers={workers} ns p50={median} p95={p95} pairs/s={rate}",objects.len());
                }
            }
            assert!(found, "{trace}");
        },
    );
}

#[cfg(target_arch = "x86_64")]
pub(super) fn mesa_submits(shim_path: &str, debug: &str, inspect: impl Fn(&str, &str)) {
    mesa_run(shim_path, debug, None, inspect)
}

#[cfg(target_arch = "x86_64")]
pub(super) fn mesa_run(
    shim_path: &str,
    debug: &str,
    child: Option<&str>,
    inspect: impl Fn(&str, &str),
) {
    use std::{env, path::PathBuf, process::Command};
    let driver = PathBuf::from(env::var_os("NANAMI_MESA_INTEL").unwrap()).join("src/intel");
    let shim = PathBuf::from(env::var_os("NANAMI_MESA_TOOLS").unwrap()).join(shim_path);
    assert!(shim.is_file());
    for pci in ["1616", "1626", "1912", "193b", "5916", "5917", "3e91", "3e92"] {
        let suffix = if pci.starts_with("16") { "_hasvk" } else { "" };
        let manifest = driver.join(format!(
            "vulkan{suffix}/intel{suffix}_devenv_icd.x86_64.json"
        ));
        let fixture = PathBuf::from(env::var_os("NANAMI_VK_CHECK").unwrap());
        let mut command = if let Some(name) = child {
            let mut run = Command::new(env::current_exe().unwrap());
            run.args(["--exact", name, "--ignored", "--nocapture"]).env(
                "NANAMI_MESA_CHILD",
                fixture.with_file_name("libvk-check.so"),
            );
            run
        } else {
            let mut run = Command::new(fixture);
            run.arg("intel");
            run
        };
        let run = command
            .env("LD_PRELOAD", &shim)
            .env("VK_DRIVER_FILES", manifest)
            .env("MESA_SHADER_CACHE_DISABLE", "true")
            .env("INTEL_STUB_GPU_DEVICE_ID", pci)
            .env("INTEL_DEBUG", debug)
            .output()
            .unwrap();
        let trace = String::from_utf8(run.stderr).unwrap();
        let stdout = String::from_utf8(run.stdout).unwrap();
        // A no-op shim MUST fail the real draw/compute pixel check.
        assert_eq!(run.status.code(), Some(1), "{trace}");
        assert!(
            trace.contains("Pixel 0 expected") && !stdout.contains("PASS"),
            "{trace}"
        );
        assert!(stdout.contains(&format!("vendor=0x8086 pci=0x{pci}")));
        inspect(pci, &trace);
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
#[ignore = "optimized private render VM measurements with no GPU execution"]
fn packed_binding_latency() {
    use nanami_uapi::intel_graphics::{Generation, Platform};
    crate::host_cache::initialize();
    // Consecutive buffer sizes from a Coffee Lake WebKit submission, in KiB.
    let sizes = [
        2048, 2048, 2048, 2700, 1912, 2700, 1912, 1032, 2048,
        2048, 2048, 1876, 1912, 1876, 1308, 1308, 1252,
    ];
    for workers in [1, 4] {
        for reverse in [false, true] {
            let (median, p95, rate) = measure_edits(workers, |timer| {
                let mut vm = ppgtt::PageTables::for_render(
                    8, Platform::Gen9(Generation::CoffeeLake),
                ).unwrap();
                let buffers = sizes.map(|kb| GpuBuffer::allocate(kb * 1024).unwrap());
                let mut address = 0x540000000;
                let mut objects: Vec<_> = buffers.iter().zip(sizes).map(|(buffer, kb)| {
                    let entry = object(buffer, address);
                    address += (kb * 1024).next_multiple_of(64 * 1024);
                    entry
                }).collect();
                if reverse {
                    objects.reverse();
                }
                let run = timer.run(|| {
                    let work = Submission::bind(&mut vm, &objects, 0, 8).unwrap();
                    std::hint::black_box(work.batch);
                    work.retire(&mut vm).unwrap();
                });
                assert!(vm.vacant());
                run
            });
            std::println!(
                "packed workers={workers} reverse={reverse} ns p50={median} p95={p95} pairs/s={rate}"
            );
        }
    }
}
