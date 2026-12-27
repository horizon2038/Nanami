//! Linux image damage, mailbox handoff and compatibility queue publication.
#![allow(dead_code)]
extern crate self as nanami_runtime;
extern crate self as nanami_client;
extern crate alloc;
pub use nanami_uapi::{gfx, gpu};

#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/drm_repair.rs"]
mod repair;
type Word = usize;
const EIO: i32 = 5;
const EBUSY: i32 = 16;
const ENODEV: i32 = 19;
#[path = "../../nanami/servers/uapi/src/gfx/honoka.rs"]
mod protocol;

mod state {
    #[derive(Clone, Copy)]
    pub struct GraphicsSession {
        pub active: bool,
        pub damage_queue: usize,
        pub framebuffer: usize,
        pub framebuffer_bytes: usize,
        pub guest_framebuffer: usize,
        pub honoka_port: usize,
        pub window_id: usize,
    }
}
struct Runtime { graphics: [state::GraphicsSession; 1] }
fn graphics_session(runtime: &Runtime, id: Word) -> Result<state::GraphicsSession, i32> {
    if id != 1 || !runtime.graphics[0].active { return Err(ENODEV); }
    Ok(runtime.graphics[0])
}
fn map_request_error(_: ()) -> i32 { EIO }
fn request_mapping_release(_: Word, _: Word) -> Result<(), ()> { Ok(()) }
thread_local! {
    static INVALIDATIONS: std::cell::RefCell<Vec<[usize; 4]>> = const { std::cell::RefCell::new(Vec::new()) };
    static RPC_FAILS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static NOTIFICATIONS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}
fn notify_graphics_session(_: state::GraphicsSession) -> Result<(), i32> {
    NOTIFICATIONS.with(|count| count.set(count.get() + 1));
    Ok(())
}
mod honoka {
    pub use super::protocol::*;
    pub fn honoka_attach_logical_framebuffer(_: usize, _: usize) -> Result<(usize, usize), ()> {
        panic!("queue tests must not attach a new surface");
    }
    pub fn honoka_invalidate_logical_framebuffer(_: usize, _: usize, x: usize, y: usize, width: usize, height: usize) -> Result<(), ()> {
        super::INVALIDATIONS.with(|calls| calls.borrow_mut().push([x, y, width, height]));
        if super::RPC_FAILS.with(|fails| fails.get()) { return Err(()); }
        Ok(())
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/drm_queue.rs"]
mod surface;
use core::sync::atomic::{AtomicUsize, Ordering};
const WORDS: usize = protocol::HONOKA_DAMAGE_QUEUE_HEADER_WORDS
    + protocol::HONOKA_DAMAGE_QUEUE_CAPACITY * protocol::HONOKA_DAMAGE_ENTRY_WORDS;
fn runtime() -> (Runtime, Box<[AtomicUsize; WORDS]>) {
    let queue = Box::new(core::array::from_fn(|_| AtomicUsize::new(0)));
    INVALIDATIONS.with(|calls| calls.borrow_mut().clear());
    RPC_FAILS.with(|fails| fails.set(false));
    NOTIFICATIONS.with(|count| count.set(0));
    let runtime = Runtime { graphics: [state::GraphicsSession {
        active: true, damage_queue: queue.as_ptr() as usize, framebuffer: 0x10000,
        framebuffer_bytes: 4096, guest_framebuffer: 0, honoka_port: 1, window_id: 7,
    }] };
    (runtime, queue)
}
fn single(runtime: &Runtime, x: usize, y: usize, w: usize, h: usize) -> Result<(), i32> {
    surface::damage(runtime, 1, core::iter::once([x, y, x + w, y + h]))
}
fn rectangle(queue: &[AtomicUsize; WORDS], slot: usize) -> [usize; 4] {
    let base = protocol::HONOKA_DAMAGE_QUEUE_HEADER_WORDS + slot * protocol::HONOKA_DAMAGE_ENTRY_WORDS;
    core::array::from_fn(|word| queue[base + word].load(Ordering::Acquire))
}

#[test]
fn publication_preserves_every_rectangle_and_releases_tail_after_payload() {
    let (runtime, queue) = runtime();
    assert_eq!(single(&runtime, 2, 3, 4, 5), Ok(()));
    assert_eq!(single(&runtime, 6, 7, 8, 9), Ok(()));
    assert_eq!(queue[2].load(Ordering::Acquire), 0);
    assert_eq!(queue[3].load(Ordering::Acquire), 2);
    assert_eq!(rectangle(&queue, 0), [2, 3, 4, 5]);
    assert_eq!(rectangle(&queue, 1), [6, 7, 8, 9]);
    INVALIDATIONS.with(|calls| assert!(calls.borrow().is_empty()));
    NOTIFICATIONS.with(|count| assert_eq!(count.get(), 2));
}

#[test]
fn full_queue_keeps_its_prefix_uses_rpc_for_overflow_and_resumes_after_head_advance() {
    let (runtime, queue) = runtime();
    let capacity = protocol::HONOKA_DAMAGE_QUEUE_CAPACITY;
    for index in 0..capacity - 1 {
        assert_eq!(single(&runtime, index, 0, 1, 1), Ok(()));
    }
    assert_eq!(single(&runtime, 80, 81, 2, 3), Ok(()));
    assert_eq!(queue[3].load(Ordering::Acquire), capacity - 1);
    for index in 0..capacity - 1 { assert_eq!(rectangle(&queue, index), [index, 0, 1, 1]); }
    INVALIDATIONS.with(|calls| assert_eq!(&*calls.borrow(), &[[80, 81, 2, 3]]));
    NOTIFICATIONS.with(|count| assert_eq!(count.get(), capacity - 1));
    queue[2].store(1, Ordering::Release);
    assert_eq!(single(&runtime, 90, 91, 4, 5), Ok(()));
    assert_eq!(queue[3].load(Ordering::Acquire), 0);
    assert_eq!(rectangle(&queue, capacity - 1), [90, 91, 4, 5]);
    INVALIDATIONS.with(|calls| assert_eq!(calls.borrow().len(), 1));
    NOTIFICATIONS.with(|count| assert_eq!(count.get(), capacity));
}

#[test]
fn failed_overflow_rpc_does_not_overwrite_or_consume_queued_damage() {
    let (runtime, queue) = runtime();
    let capacity = protocol::HONOKA_DAMAGE_QUEUE_CAPACITY;
    for index in 0..capacity - 1 {
        assert_eq!(single(&runtime, index, 0, 1, 1), Ok(()));
    }
    RPC_FAILS.with(|fails| fails.set(true));
    assert_eq!(single(&runtime, 80, 81, 2, 3), Err(EIO));
    assert_eq!(queue[2].load(Ordering::Acquire), 0);
    assert_eq!(queue[3].load(Ordering::Acquire), capacity - 1);
    for index in 0..capacity - 1 { assert_eq!(rectangle(&queue, index), [index, 0, 1, 1]); }
    RPC_FAILS.with(|fails| fails.set(false));
    NOTIFICATIONS.with(|count| assert_eq!(count.get(), capacity - 1));
}

#[test]
fn batch_publishes_once_across_wrap_and_overflow_keeps_the_previous_tail() {
    let (runtime, queue) = runtime();
    let end = protocol::HONOKA_DAMAGE_QUEUE_CAPACITY - 1;
    queue[2].store(end, Ordering::Relaxed);
    queue[3].store(end, Ordering::Relaxed);
    let areas = [[2, 3, 6, 8], [13, 10, 19, 15]];
    assert_eq!(surface::damage(&runtime, 1, areas.into_iter()), Ok(()));
    assert_eq!(queue[3].load(Ordering::Acquire), 1);
    assert_eq!(rectangle(&queue, end), [2, 3, 4, 5]);
    assert_eq!(rectangle(&queue, 0), [13, 10, 6, 5]);
    NOTIFICATIONS.with(|count| assert_eq!(count.get(), 1));
    queue[2].store(3, Ordering::Release);
    assert_eq!(surface::damage(&runtime, 1, areas.into_iter()), Ok(()));
    assert_eq!(queue[3].load(Ordering::Acquire), 1);
    NOTIFICATIONS.with(|count| assert_eq!(count.get(), 1));
    INVALIDATIONS.with(|calls| assert_eq!(&*calls.borrow(), &[[2, 3, 17, 12]]));
    RPC_FAILS.with(|fails| fails.set(true));
    assert_eq!(surface::damage(&runtime, 1, areas.into_iter()), Err(EIO));
    assert_eq!(queue[3].load(Ordering::Acquire), 1);
}

#[test]
fn released_slot_repairs_only_previous_damage_before_a_partial_update() {
    let (w, h) = (128usize, 64);
    let mut a = vec![0u32; w * h];
    let mut b = vec![0u32; w * h];
    let mut expected = a.clone();
    let mut stale = repair::Damage::default();
    let full = [0, 0, w, h];
    let first = [9, 7, 27, 16];
    let second = [52, 23, 73, 58];
    for (index, (areas, copied)) in [
        (vec![full], 0),
        (vec![full], 0),
        (vec![first, second], w * h * 4),
        (vec![first], 21 * 35 * 4),
        (vec![second], 18 * 9 * 4),
        (vec![full], 0),
    ]
    .into_iter()
    .enumerate()
    {
        let copied_bytes = unsafe {
            stale.repair(
                a.as_ptr() as usize,
                b.as_mut_ptr() as usize,
                w,
                areas.iter().copied(),
            )
        };
        assert_eq!(copied_bytes, copied);
        for &[x, y, r, bottom] in &areas {
            for row in y..bottom {
                b[w * row + x..w * row + r].fill(index as u32 + 1);
                expected[w * row + x..w * row + r].fill(index as u32 + 1);
            }
        }
        stale.clear();
        stale.extend(areas.into_iter(), w, h);
        assert_eq!(b, expected);
        std::mem::swap(&mut a, &mut b);
    }
    assert!(stale.is_full(w, h));
}

#[test]
fn excessive_damage_uses_a_complete_valid_image() {
    let mut stale = repair::Damage::default();
    let n = protocol::HONOKA_IMAGE_DAMAGE_LIMIT;
    stale.extend((0..n).map(|i| [i * 2, 3, i * 2 + 1, 6]), 256, 32);
    assert_eq!(stale.rects().len(), n);
    stale.clear();
    stale.extend((0..=n).map(|i| [i * 2, 3, i * 2 + 1, 6]), 256, 32);
    assert!(stale.is_full(256, 32));
}

#[test]
fn streaming_exchange_never_tears_an_acquired_image_under_contention() {
    use protocol::mailbox::{Exchange, READER, WRITER};
    const END: usize = 100_000;
    let channel: Exchange = unsafe { std::mem::zeroed() };
    channel.init();
    let pixels: [[AtomicUsize; 8]; 3] =
        std::array::from_fn(|_| std::array::from_fn(|_| AtomicUsize::new(0)));
    std::thread::scope(|scope| {
        let thread = scope.spawn(|| {
            let mut back = WRITER;
            for seq in 1..=END {
                for pixel in &pixels[back - 1] {
                    pixel.store(seq, Ordering::Relaxed);
                }
                back = channel.publish(back).unwrap().0;
            }
        });
        let mut front = READER;
        let mut prev = 0;
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        while prev < END {
            let Some(slot) = channel.acquire(front).unwrap() else {
                assert!(std::time::Instant::now() < deadline);
                std::thread::yield_now();
                continue;
            };
            front = slot;
            let first = pixels[front - 1][0].load(Ordering::Relaxed);
            assert!(first > prev);
            for pixel in &pixels[front - 1] {
                assert_eq!(pixel.load(Ordering::Relaxed), first);
            }
            prev = first;
        }
        thread.join().unwrap();
        assert_eq!(channel.acquire(front), Ok(None));
    });
}
