//! Native QEMU fixture; not part of the standard boot archive or guest packages.
#![no_std]
#![no_main]
#![feature(alloc_error_handler)]

use nanami_runtime::*;
const PAGE: usize = 4096;
const WINDOW: usize = 4 * 1024 * 1024;

#[panic_handler]
fn panic(info: &core::panic::PanicInfo) -> ! {
    nanami_runtime::println!("MEMORY-SOURCE-STREAM-FAIL {}", info);
    let _ = request_exit();
    loop {
        core::hint::spin_loop();
    }
}
#[alloc_error_handler]
fn allocation_error(_: core::alloc::Layout) -> ! {
    panic!("probe allocation failed");
}

fn pattern(offset: usize) -> u8 {
    ((offset.wrapping_mul(17) ^ (offset >> 13)) % 251) as u8
}
fn fill(input: Word, offset: usize, bytes: usize) {
    let output = unsafe { core::slice::from_raw_parts_mut(input as *mut u8, bytes) };
    for (index, byte) in output.iter_mut().enumerate() {
        *byte = pattern(offset + index);
    }
}

fn benchmark(input: Word, pid: Word) -> NanamiResult {
    const BYTES: usize = 8 * WINDOW;
    for round in 0..3 {
        for streamed in [false, true, true, false] {
            let start = diagnostics::local_stamp().ok_or(RequestError::Unsupported)?;
            let source = if streamed {
                let source = request_memory_source_begin(BYTES, input, WINDOW)?;
                for offset in (WINDOW..BYTES).step_by(WINDOW) {
                    request_memory_source_append(source, offset, input, WINDOW)?;
                }
                source
            } else {
                let source = request_memory_create(BYTES)?;
                for offset in (0..BYTES).step_by(WINDOW) {
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            input as *const u8,
                            (source + offset) as *mut u8,
                            WINDOW,
                        );
                    }
                }
                request_process_mapping_protect(pid, source, BYTES, 1)?;
                source
            };
            let built = diagnostics::local_stamp().ok_or(RequestError::Unsupported)?;
            request_mapping_release(source, BYTES)?;
            let end = diagnostics::local_stamp().ok_or(RequestError::Unsupported)?;
            nanami_runtime::println!(
                "MEMORY-SOURCE-PERF round={} streamed={} bytes={} build-ticks={} release-ticks={} local-rate-unverified=1",
                round,
                streamed,
                BYTES,
                built - start,
                end - built
            );
        }
    }
    Ok(())
}
fn main() -> NanamiResult {
    ipc::init_ipc_tls()?;
    heap::init_heap(64 * 1024)?;
    assert!(request_memory_source_stream_supported()?);
    let input = request_memory_create(WINDOW)?;
    let total = 2 * WINDOW + 17;
    fill(input, 0, WINDOW);
    let source = request_memory_source_begin(total, input, WINDOW)?;
    assert!(request_memory_source_append(source, 0, input, PAGE).is_err());
    fill(input, WINDOW, WINDOW);
    request_memory_source_append(source, WINDOW, input, WINDOW)?;
    fill(input, 2 * WINDOW, 17);
    request_memory_source_append(source, 2 * WINDOW, input, 17)?;
    let capacity = total.next_multiple_of(PAGE);
    let pid = get_self_pid()?;
    request_process_mapping_protect(pid, source, capacity, 1)?;
    let bytes = unsafe { core::slice::from_raw_parts(source as *const u8, capacity) };
    for (offset, &byte) in bytes[..total].iter().enumerate() {
        assert_eq!(byte, pattern(offset), "offset={}", offset);
    }
    assert!(bytes[total..].iter().all(|&byte| byte == 0));
    assert!(request_process_mapping_protect(pid, source, capacity, 3).is_err());
    assert!(request_memory_source_append(source, 2 * WINDOW, input, 17).is_err());
    request_mapping_release(source, capacity)?;
    // Untouched tail backing is releasable without publishing any leaves.
    let pending = request_memory_source_begin(3 * PAGE, input, PAGE)?;
    // No uninitialized native tail may be used as another source's input.
    // This exercises production process_frame_for_page, not a host substitute.
    assert!(request_memory_create_source(PAGE, pending + PAGE, PAGE).is_err());
    request_mapping_release(pending, 3 * PAGE)?;
    assert!(request_memory_source_append(pending, PAGE, input, PAGE).is_err());
    benchmark(input, pid)?;
    request_mapping_release(input, WINDOW)?;
    nanami_runtime::println!(
        "MEMORY-SOURCE-STREAM-PASS bytes={} padding={}",
        total,
        capacity - total
    );
    Ok(())
}

nanami_runtime::nanami_entry!(main);
