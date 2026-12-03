use nanami_uapi::{net::packet_ring::*, RequestError};
use std::{
    alloc::{alloc_zeroed, dealloc, Layout},
    ptr,
};
struct Memory(*mut u8);
impl Memory {
    fn new() -> Self {
        let p = unsafe { alloc_zeroed(Layout::from_size_align(SHM_BYTES, 4096).unwrap()) };
        assert!(!p.is_null());
        Self(p)
    }
    fn ring(&self) -> Ring {
        let ring = unsafe { Ring::at(self.0 as usize).unwrap() };
        unsafe {
            ring.initialize();
        }
        ring
    }
}
impl Drop for Memory {
    fn drop(&mut self) {
        unsafe {
            dealloc(self.0, Layout::from_size_align(SHM_BYTES, 4096).unwrap());
        }
    }
}
unsafe fn fill(span: Span, count: usize, start: usize) {
    for i in 0..count {
        let p = (span.address() + i * STRIDE) as *mut u8;
        ptr::write_unaligned(p.cast::<u32>(), 64u32.to_le());
        ptr::write_bytes(p.add(4), ((start + i) % 251) as u8, 64);
    }
}
#[test]
fn publication_reclamation_full_wrap_and_partial_prefix() {
    let mem = Memory::new();
    let r = mem.ring();
    unsafe {
        let span = r.writable().unwrap();
        fill(span, CAPACITY, 0);
        assert_eq!(r.readable().unwrap().count(), 0);
        r.produce(span, CAPACITY).unwrap();
        assert_eq!(r.writable().unwrap().count(), 0);
        let read = r.readable().unwrap();
        r.consume(read, 17).unwrap();
        assert_eq!(r.readable().unwrap().count(), CAPACITY - 17);
        let tail = r.writable().unwrap();
        assert_eq!(tail.count(), 17);
        fill(tail, 17, CAPACITY);
        r.produce(tail, 17).unwrap();
        for expected in 17..CAPACITY + 17 {
            let read = r.readable().unwrap();
            assert_eq!(Ring::length(read, 0), Ok(64));
            let data = std::slice::from_raw_parts((read.address() + 4) as *const u8, 64);
            assert_eq!(data, [((expected % 251) as u8); 64]);
            r.consume(read, 1).unwrap();
        }
        assert_eq!(r.readable().unwrap().count(), 0);
    }
}
#[test]
fn invalid_indices_lengths_alignment_and_stale_spans_fail_closed() {
    let mem = Memory::new();
    let r = mem.ring();
    unsafe {
        assert!(Ring::at(mem.0 as usize + 1).is_err());
        assert!(Ring::at(usize::MAX - 63).is_err());
        let span = r.writable().unwrap();
        assert_eq!(r.produce(span, CAPACITY + 1), Err(RequestError::Protocol));
        r.produce(span, 1).unwrap();
        assert_eq!(r.produce(span, 1), Err(RequestError::Protocol));
        let read = r.readable().unwrap();
        for len in [0, 13, 1537, u32::MAX] {
            ptr::write_unaligned(read.address() as *mut u32, len.to_le());
            assert_eq!(Ring::length(read, 0), Err(RequestError::Protocol));
        }
        use std::sync::atomic::{AtomicU32, Ordering};
        (*(mem.0 as *const AtomicU32)).store((CAPACITY + 1) as u32, Ordering::Relaxed);
        assert!(r.writable().is_err());
        assert!(r.readable().is_err());
        assert!(r.discard().is_err());
    }
}
#[test]
fn counter_overflow_and_discard_preserve_single_writer_indices() {
    let mem = Memory::new();
    let r = mem.ring();
    unsafe {
        use std::sync::atomic::{AtomicU32, Ordering};
        let p = &*(mem.0 as *const AtomicU32);
        let c = &*(mem.0.add(64) as *const AtomicU32);
        p.store(u32::MAX - 7, Ordering::Relaxed);
        c.store(u32::MAX - 7, Ordering::Relaxed);
        for i in 0..200 {
            let span = r.writable().unwrap();
            fill(span, 1, i);
            r.produce(span, 1).unwrap();
            r.discard().unwrap();
            assert_eq!(r.readable().unwrap().count(), 0);
        }
        assert_eq!(p.load(Ordering::Relaxed), 192);
        assert_eq!(c.load(Ordering::Relaxed), 192);
    }
}
#[test]
fn concurrent_endpoints_never_observe_partial_or_reused_payloads() {
    let mem = Memory::new();
    let r = mem.ring();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    std::thread::scope(|scope| {
        scope.spawn(move || {
            let mut n = 0;
            while n < 100_000 {
                let span = unsafe { r.writable().unwrap() };
                let count = span.count().min(31).min(100_000 - n);
                if count == 0 {
                    assert!(std::time::Instant::now() < deadline, "producer stalled");
                    std::thread::yield_now();
                    continue;
                }
                unsafe {
                    fill(span, count, n);
                    r.produce(span, count).unwrap();
                }
                n += count;
            }
        });
        let mut n = 0;
        while n < 100_000 {
            let span = unsafe { r.readable().unwrap() };
            let count = span.count().min(19).min(100_000 - n);
            if count == 0 {
                assert!(std::time::Instant::now() < deadline, "consumer stalled");
                std::thread::yield_now();
                continue;
            }
            for i in 0..count {
                unsafe {
                    assert_eq!(Ring::length(span, i), Ok(64));
                    let data = std::slice::from_raw_parts(
                        (span.address() + i * STRIDE + 4) as *const u8,
                        64,
                    );
                    assert_eq!(data, [(((n + i) % 251) as u8); 64]);
                }
            }
            unsafe {
                r.consume(span, count).unwrap();
            }
            n += count;
        }
    });
}
