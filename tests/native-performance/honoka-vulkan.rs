//! Exercise Honoka's mailbox and fallback with deterministic service effects.
//! Renderer execution and pixel verification live in the KVM tests.
extern crate self as nanami_client;
extern crate self as nanami_runtime;

use gfx::honoka::composition as wire;
pub use nanami_uapi::gfx;
pub use nanami_uapi::os::OS_RESPONSE_INVALID_ARGUMENT;
pub use std::println;
use std::{cell::RefCell, sync::atomic::Ordering};
pub type Word = usize;
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum RequestError {
    InvalidArgument,
    Protocol,
    Status(Word),
    Transport,
}
impl std::fmt::Display for RequestError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{self:?}")
    }
}

#[path = "../../nanami/servers/apps/honoka/src/app/vulkan.rs"]
mod vulkan;
use vulkan::{Completion, Layer, Plane, Worker};

impl Worker {
    unsafe fn submit(
        &self,
        dst: Plane,
        source: Plane,
        width: usize,
        height: usize,
        opacity: u8,
    ) -> bool {
        self.submit_layers(dst, &[Layer { source, opacity }], width, height)
    }
}

#[repr(C, align(64))]
#[derive(Clone)]
struct Line([u8; 64]);
#[repr(C, align(4096))]
#[derive(Clone)]
struct Page([u32; wire::PAGE / 4]);

// Reverse the address order to force row splitting on every crossed page.
fn pixel(pages: &mut [Page], index: usize) -> &mut u32 {
    let word = wire::PIXEL_OFFSET / 4 + index;
    let size = wire::PAGE / 4;
    &mut pages[wire::PAGES - 1 - word / size].0[word % size]
}

#[derive(Default)]
struct State {
    renderer: Option<gpu::renderer::State>,
    spawns: usize,
    pages: Vec<Page>,
    unmapped: Vec<Word>,
    imported: bool,
    storage: Vec<Line>,
    requests: usize,
    batches: Vec<(usize, u64)>,
    released: bool,
    exited: bool,
    reaped: bool,
    now: Word,
    alarms: Vec<Option<Word>>,
    timeout: bool,
    fault: bool,
}
thread_local! { static STATE: RefCell<State> = RefCell::default(); }

pub mod exec {
    use super::*;
    pub fn exec_process_status(port: Word, pid: Word) -> Result<(bool, Word), RequestError> {
        assert_eq!((port, pid), (1, 42));
        Ok((STATE.with_borrow(|s| s.exited), 1))
    }
    pub fn exec_process_reap(port: Word, pid: Word) -> Result<(), RequestError> {
        assert_eq!((port, pid), (1, 42));
        STATE.with_borrow_mut(|s| s.reaped = true);
        Ok(())
    }
    pub fn exec_spawn_path_arguments(
        _: Word,
        _: Word,
        _: Word,
        _: Word,
        _: Word,
    ) -> Result<Word, RequestError> {
        STATE.with_borrow_mut(|s| s.spawns += 1);
        Ok(42)
    }
}

pub fn request_notification_port_create(_: Word, _: Word) -> Result<(), RequestError> {
    Ok(())
}
pub fn request_notification_port_copy(
    owner: Word,
    _: Word,
    _: Word,
    _: Word,
) -> Result<(), RequestError> {
    assert_eq!(owner, 42);
    Ok(())
}
pub fn request_shared_memory(owner: Word, bytes: Word) -> Result<(Word, Word), RequestError> {
    assert_eq!(owner, 42);
    assert_eq!(bytes, wire::PAGE);
    STATE.with_borrow_mut(|s| {
        s.storage = vec![Line([0; 64]); bytes / 64];
        s.pages = vec![Page([0; wire::PAGE / 4]); wire::PAGES];
        Ok((s.storage.as_mut_ptr() as Word, 4096))
    })
}
pub fn request_mapping_release(addr: Word, size: Word) -> Result<(), RequestError> {
    assert_eq!(size, wire::PAGE);
    STATE.with_borrow_mut(|s| {
        assert!(!s.unmapped.contains(&addr));
        s.unmapped.push(addr);
        s.released = true;
    });
    Ok(())
}
pub fn connect_service_by_name(name: &str, slot: Word) -> Result<(), RequestError> {
    assert_eq!((name, slot), (gpu::GPU_SERVICE, 31));
    STATE.with_borrow(|s| s.renderer.map(|_| ()).ok_or(RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT)))
}
pub mod gpu {
    pub use nanami_uapi::gpu::{renderer, GPU_SERVICE};
    pub fn renderer_status(port: super::Word) -> Result<renderer::Status, super::RequestError> {
        assert_eq!(port, 31);
        let state = super::STATE.with_borrow(|s| s.renderer.unwrap());
        let local = state == renderer::State::Verified;
        Ok(renderer::Status {
            state, vendor: if local { 0x8086 } else { 0 }, device: if local { 0x3e91 } else { 0 },
            revision: 0, checked_pixels: if local { 65536 } else { 0 },
        })
    }
    pub mod staging {
        use super::super::*;
        pub unsafe fn import(port: Word, handle: Word, owner: Word, pages: &mut [Word]) -> Result<(), RequestError> {
            assert_eq!((port, owner, pages.len()), (31, 42, wire::PAGES));
            if handle != 9 { return Err(RequestError::InvalidArgument); }
            STATE.with_borrow_mut(|s| {
                assert!(!s.imported);
                s.imported = true;
                for (slot, page) in pages.iter_mut().zip(s.pages.iter_mut().rev()) {
                    *slot = page.0.as_mut_ptr() as Word;
                }
            });
            Ok(())
        }
        pub fn release(port: Word, handle: Word) -> Result<(), RequestError> {
            assert_eq!((port, handle), (31, 9));
            STATE.with_borrow_mut(|s| {
                assert!(s.imported);
                s.imported = false;
            });
            Ok(())
        }
    }
}

pub mod timer {
    use super::*;
    pub struct MonotonicReader;
    impl MonotonicReader {
        pub fn new() -> Self {
            Self
        }
        pub fn sample(&mut self, port: Word) -> Result<(Word, Word), RequestError> {
            timer_service_monotonic_ticks(port)
        }
    }
    pub const TIMER_NOTIFICATION_IDENTIFIER_BIT: Word = 1 << 40;
    pub fn timer_service_monotonic_ticks(_: Word) -> Result<(Word, Word), RequestError> {
        Ok((STATE.with_borrow(|s| s.now), 1000))
    }
    pub fn timer_service_set_alarm_ticks(
        _: Word,
        _: Word,
        deadline: Option<Word>,
    ) -> Result<(), RequestError> {
        STATE.with_borrow_mut(|s| s.alarms.push(deadline));
        Ok(())
    }
}
pub mod ipc {
    use super::*;
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn notification_notify(_: Word) -> Result<(), RequestError> {
        STATE.with_borrow_mut(|s| unsafe {
            let addr = s.storage.as_mut_ptr().cast::<u8>();
            let header = &*addr.cast::<wire::Header>();
            if header.stop.load(Ordering::Acquire) != 0 {
                return Ok(());
            }
            s.requests += 1;
            let request = header.request.load(Ordering::Acquire);
            assert_eq!(s.requests as u64, request);
            let count = header.count.load(Ordering::Relaxed) as usize;
            let layers = header.layers.load(Ordering::Relaxed) as usize;
            let opacity = header.opacity.load(Ordering::Relaxed);
            assert!(count > 0 && count <= wire::capacity(layers));
            s.batches.push((layers, opacity));
            if request == 2 && s.timeout {
                return Ok(());
            }
            for i in 0..count {
                let mut value = *pixel(&mut s.pages, i);
                for j in 0..layers {
                    let alpha = ((opacity >> (8 * j)) & 255) as u32;
                    let source = *pixel(&mut s.pages, (j + 1) * count + i);
                    value = (source * alpha + value * (255 - alpha) + 127) / 255;
                }
                *pixel(&mut s.pages, i) = value;
            }
            if request == 2 && s.fault {
                header.failed.store(1, Ordering::Relaxed);
            }
            header.complete.store(request, Ordering::Release);
            Ok(())
        })
    }
}

fn publish() {
    STATE.with_borrow_mut(|s| unsafe {
        let mailbox = &*s.storage.as_ptr().cast::<wire::Mailbox>();
        for (slot, page) in mailbox.aliases.iter().zip(s.pages.iter_mut().rev()) {
            slot.store(page.0.as_mut_ptr() as u64, Ordering::Release);
        }
    });
}

fn connect(worker: &mut Worker) {
    worker.attach(42, wire::VERSION).unwrap();
    assert!(!worker.ready());
    publish();
    assert_eq!(
        worker.register(42, wire::VERSION, wire::PAGES, 0),
        Ok((wire::PAGES, 0))
    );
    // Peer updates after handoff cannot redirect any CPU access.
    STATE.with_borrow(|s| unsafe {
        let mailbox = &*s.storage.as_ptr().cast::<wire::Mailbox>();
        mailbox.aliases[0].store(0, Ordering::Release);
    });
    assert!(worker.ready());
}

fn start() -> Worker {
    let mut bytes = [0u8; 256];
    let addr = bytes.as_mut_ptr() as Word;
    assert!(Worker::start(1, addr, bytes.len(), 2, "bad").is_err());
    assert!(Worker::start(1, addr, 32, 2, "/icd").is_err());
    let worker = Worker::start(1, addr, bytes.len(), 2, "/icd").unwrap().unwrap();
    assert_eq!(u64::from_le_bytes(bytes[24..32].try_into().unwrap()), 6);
    assert!(bytes[40..].starts_with(
        b"alter\0-g\0--honoka-compositor\0/alter/linux/bin/venus-server\0/icd\0--native\0"
    ));
    worker
}

#[test]
fn only_spawned_child_gets_one_mailbox() {
    let mut worker = start();
    for (pid, version) in [(0, wire::VERSION), (41, wire::VERSION), (42, 0)] {
        assert!(worker.attach(pid, version).is_err());
    }
    assert_eq!(worker.attach(42, wire::VERSION), Ok((4096, wire::PAGE)));
    assert!(worker.attach(42, wire::VERSION).is_err());
    assert!(worker.attach(0, wire::VERSION).is_err());
    publish();
    assert!(worker.register(41, wire::VERSION, wire::PAGES, 0).is_err());
    assert!(worker.register(42, 0, wire::PAGES, 0).is_err());
    assert!(worker.register(42, wire::VERSION, wire::PAGES + 1, 0).is_err());
    assert!(!worker.ready());
    worker.register(42, wire::VERSION, wire::PAGES, 0).unwrap();
    assert!(worker.register(42, wire::VERSION, wire::PAGES, 0).is_err());
}

#[test]
fn interrupted_registration_releases_all_transferred_pages_once() {
    let mut worker = start();
    worker.attach(42, wire::VERSION).unwrap();
    publish();
    assert!(worker.register(42, wire::VERSION, 7, 0).is_err());
    assert!(!worker.ready());
    assert!(worker.attach(42, wire::VERSION).is_err());
    STATE.with_borrow(|s| assert_eq!(s.unmapped.len(), 8));
}

#[test]
fn repeated_page_cannot_become_a_second_plane() {
    let mut worker = start();
    worker.attach(42, wire::VERSION).unwrap();
    publish();
    STATE.with_borrow(|s| unsafe {
        let mailbox = &*s.storage.as_ptr().cast::<wire::Mailbox>();
        mailbox.aliases[2].store(
            mailbox.aliases[0].load(Ordering::Acquire),
            Ordering::Release,
        );
    });
    assert!(worker.register(42, wire::VERSION, wire::PAGES, 0).is_err());
    assert!(!worker.ready());
    STATE.with_borrow(|s| assert_eq!(s.unmapped.len(), wire::PAGES));
}

#[test]
fn registration_timeout_waits_for_publisher_exit_before_release() {
    let mut worker = start();
    worker.attach(42, wire::VERSION).unwrap();
    publish();
    STATE.with_borrow_mut(|s| unsafe {
        let mailbox = &*s.storage.as_ptr().cast::<wire::Mailbox>();
        for page in &mailbox.aliases[4..] {
            page.store(0, Ordering::Release);
        }
        s.now = 5000;
    });
    worker.drain();
    STATE.with_borrow_mut(|s| {
        assert_eq!(s.alarms, [Some(5000), Some(10000)]);
        assert!(s.unmapped.is_empty());
        s.now = 10000;
        s.exited = true;
    });
    worker.drain();
    assert!(!worker.ready());
    assert!(worker.register(42, wire::VERSION, wire::PAGES, 0).is_err());
    STATE.with_borrow(|s| {
        assert!(s.reaped);
        assert_eq!(s.unmapped.len(), 5);
    });
}

fn run(timeout: bool, fault: bool) {
    let mut worker = start();
    connect(&mut worker);
    STATE.with_borrow_mut(|s| {
        s.timeout = timeout;
        s.fault = fault;
    });
    let width = 257;
    let band = wire::PIXELS / width;
    let rows = band * 2 + 1;
    let mut src = vec![7u32; rows * (width + 3)];
    let mut dst = vec![1u32; rows * (width + 1)];
    let source = Plane {
        address: src.as_mut_ptr() as Word,
        pitch: (width + 3) * 4,
    };
    let target = Plane {
        address: dst.as_mut_ptr() as Word,
        pitch: (width + 1) * 4,
    };
    assert!(!unsafe { worker.submit(target, source, width, rows, 127) });
    let mut done = 0;
    while done < rows {
        let advance = |plane: Plane| Plane {
            address: plane.address + plane.pitch * done,
            ..plane
        };
        let count = (rows - done).min(band);
        assert!(unsafe { worker.submit(advance(target), advance(source), width, count, 127) });
        assert!(!unsafe { worker.submit(advance(target), advance(source), width, count, 127) });
        assert!(worker.pending());
        assert_eq!(worker.counters().unwrap().1, done * width);
        if timeout && done == band {
            STATE.with_borrow_mut(|s| s.now = 125);
            assert_eq!(worker.poll(), Completion::Pending);
            STATE.with_borrow_mut(|s| s.now = 250);
        }
        match worker.poll() {
            Completion::Pending => panic!("expected completion or failure"),
            Completion::Ready => done += count,
            Completion::Redraw => break,
        }
    }
    assert_eq!(done, if timeout || fault { band } else { rows });
    if timeout {
        assert!(!worker.ready());
        assert_eq!(worker.counters(), Some((1, band * width)));
        assert!(!unsafe { worker.submit(target, source, width, band, 127) });
        STATE.with_borrow_mut(|s| s.now = 5250);
        worker.drain();
    }
    if timeout || fault {
        assert_eq!(worker.counters(), None);
    } else {
        assert_eq!(worker.counters(), Some((3, rows * width)));
    }
    for (y, row) in dst.chunks_exact(width + 1).enumerate() {
        assert!(row[..width]
            .iter()
            .all(|&p| p == if y < done { 4 } else { 1 }));
        assert_eq!(row[width], 1);
    }
    if fault || timeout {
        assert!(!unsafe { worker.submit(target, source, width, band, 127) });
    }
    STATE.with_borrow(|s| {
        assert_eq!(s.requests, if fault || timeout { 2 } else { 3 });
        assert_eq!(s.released, timeout || fault);
        assert_eq!(
            s.unmapped.len(),
            if s.released { wire::PAGES + 1 } else { 0 }
        );
        assert_eq!(s.now, if timeout { 5250 } else { 0 });
    });
}
#[test]
fn short_final_tile_preserves_row_padding() {
    run(false, false)
}
#[test]
fn late_alarm_then_timeout_leaves_suffix_untouched() {
    run(true, false)
}
#[test]
fn failed_tile_is_never_copied_back() {
    run(false, true)
}

// Run the production suspended-frame traversal. Keep the window and
// drawing fixtures local to this test of damage ownership.
#[path = "../../nanami/servers/apps/honoka/src/app/composition.rs"]
mod composition;
const MAX_INDIVIDUAL_DIRTY_RECTS: usize = 2;
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Rect {
    y: i32,
    width: i32,
    height: i32,
}
impl Rect {
    const EMPTY: Self = Self {
        y: 0,
        width: 0,
        height: 0,
    };
}
fn intersects(a: Rect, b: Rect) -> bool {
    a.y < b.y + b.height && b.y < a.y + a.height
}
const MAX_WINDOWS: usize = 5;
#[derive(Clone, Copy)]
struct Window {
    used: bool,
    visible: bool,
    opacity: u8,
    id: usize,
    source: Plane,
    area: Rect,
    decorated: bool,
}
impl Window {
    fn rect(&self) -> Rect {
        self.area
    }
    fn content_rect(&self) -> Rect {
        self.area
    }
    fn image_area(self, part: Rect) -> Option<Rect> {
        let y = part.y.max(self.area.y);
        let bottom = (part.y + part.height).min(self.area.y + self.area.height);
        (bottom > y).then_some(Rect {
            y,
            height: bottom - y,
            width: self.area.width.min(part.width),
        })
    }
    fn layer(self, part: Rect) -> Option<Layer> {
        let mut source = self.source;
        source.address += source.pitch * part.y as usize;
        Some(Layer {
            source,
            opacity: self.opacity,
        })
    }
}
fn damage_misses_window_surface(window: Window, part: Rect) -> bool {
    !window.decorated && window.image_area(part) == Some(part)
}
struct Canvas {
    vulkan: Option<Worker>,
    destination: Plane,
}
impl Canvas {
    fn composition_plane(&self, part: Rect) -> Option<Plane> {
        let mut target = self.destination;
        target.address += target.pitch * part.y as usize;
        Some(target)
    }
}
struct Compositor {
    framebuffer: Canvas,
    windows: [Window; MAX_WINDOWS],
    frame: composition::Frame,
    dirty_rects: [Rect; 2],
    presents: Vec<Rect>,
    present_ok: bool,
    cursor_damage: Option<Rect>,
    overlays: std::cell::Cell<usize>,
    redraws: std::cell::Cell<usize>,
    acquired: usize,
}
impl Compositor {
    fn acquire_deferred_streams(&mut self) {
        assert!(!self.frame.active());
        assert!(!self.presents.is_empty());
        self.acquired += 1;
    }
    fn present_frame(&mut self, n: usize, before: Option<u64>) -> bool {
        assert_eq!(before, Some(11));
        self.presents.extend_from_slice(&self.dirty_rects[..n]);
        self.dirty_rects[0] = Rect::EMPTY;
        self.present_ok
    }
    fn finish_cursor_setup(&mut self, presented: bool) {
        assert!(!self.frame.active());
        assert!(!self.presents.is_empty());
        assert_eq!(presented, self.present_ok);
        if let Some(damage) = self.cursor_damage.take() {
            self.dirty_rects[0] = damage;
        }
    }
    fn first_visible_window_for_dirty(&self, _: Rect) -> usize {
        0
    }
    fn render_underlay(&self, _: Rect) -> usize {
        0
    }
    fn render_decoration(&self, _: Window, _: Rect) {}
    fn render_content(&self, _: Window, _: Rect) {
        panic!("unexpected CPU content")
    }
    fn render_rect(&self, _: Rect) {
        self.redraws.set(self.redraws.get() + 1);
    }
    fn draw_overlays(&self, _: Rect) {
        self.overlays.set(self.overlays.get() + 1)
    }
    fn has_pending_render(&self) -> bool {
        self.dirty_rects[0] != Rect::EMPTY
    }
}
fn fixture(width: usize, height: usize, values: &[u32]) -> (Compositor, Vec<u32>, Vec<Vec<u32>>) {
    let mut worker = start();
    connect(&mut worker);
    let area = Rect {
        y: 0,
        width: width as i32,
        height: height as i32,
    };
    let mut pixels = vec![1u32; width * height];
    let canvas = Canvas {
        vulkan: Some(worker),
        destination: Plane {
            address: pixels.as_mut_ptr() as Word,
            pitch: width * 4,
        },
    };
    let mut sources: Vec<_> = values.iter().map(|v| vec![*v; width * height]).collect();
    let mut c = Compositor {
        framebuffer: canvas,
        windows: std::array::from_fn(|i| Window {
            used: i < sources.len(),
            visible: true,
            opacity: 127,
            id: i + 1,
            area,
            decorated: false,
            source: Plane {
                address: sources.get_mut(i).map_or(0, |v| v.as_mut_ptr() as usize),
                pitch: width * 4,
            },
        }),
        frame: composition::Frame::new(),
        dirty_rects: [Rect::EMPTY; 2],
        presents: Vec::new(),
        present_ok: true,
        cursor_damage: None,
        overlays: std::cell::Cell::new(0),
        redraws: std::cell::Cell::new(0),
        acquired: 0,
    };
    c.frame.begin(&[area], Some(11));
    (c, pixels, sources)
}

fn check_cursor_repair(ok: bool) {
    let (mut c, _pixels, _sources) = fixture(16, 16, &[7]);
    c.present_ok = ok;
    let repair = if ok { Rect { y: 2, width: 3, height: 4 } } else { c.windows[0].area };
    c.cursor_damage = Some(repair);
    assert!(!c.resume_frame());
    assert!(c.resume_frame());
    assert_eq!(c.presents, [c.windows[0].area]);
    assert_eq!(c.cursor_damage, None);
    assert_eq!(c.dirty_rects[0], repair);
    assert!(c.has_pending_render());
}

#[test]
fn cursor_repair_is_queued_on_the_live_frame_after_presentation() {
    check_cursor_repair(true);
}

#[test]
fn full_scene_repair_is_queued_after_failed_initial_presentation() {
    check_cursor_repair(false);
}

#[test]
fn queued_damage_survives_presentation_and_source_detach() {
    let (mut c, pixels, sources) = fixture(512, 256, &[7]);
    let area = c.windows[0].area;
    assert!(!c.resume_frame());
    assert!(pixels.iter().all(|&p| p == 1));
    let later = Rect {
        y: 9,
        width: 13,
        height: 10,
    };
    c.dirty_rects[0] = later;
    assert!(!c.resume_frame());
    assert!(!c.resume_frame());
    assert!(c.presents.is_empty());
    c.windows[0].used = false;
    drop(sources);
    assert!(c.resume_frame());
    assert_eq!(c.presents, [area]);
    assert_eq!(c.dirty_rects[0], later);
    assert_eq!(c.overlays.get(), 3);
    assert!(pixels.iter().all(|&p| p == 4));
}

#[test]
fn earlier_alarm_covers_another_tile_and_rearms_on_early_wake() {
    let mut worker = start();
    connect(&mut worker);
    let mut source = [7u32];
    let mut target = [1u32; 2];
    let src = Plane {
        address: source.as_mut_ptr() as Word,
        pitch: 4,
    };
    let mut dst = Plane {
        address: target.as_mut_ptr() as Word,
        pitch: 4,
    };
    assert!(unsafe { worker.submit(dst, src, 1, 1, 127) });
    assert_eq!(worker.poll(), Completion::Ready);
    assert_eq!(target, [4, 1]);
    STATE.with_borrow_mut(|s| {
        s.now = 100;
        s.timeout = true;
    });
    dst.address += 4;
    assert!(unsafe { worker.submit(dst, src, 1, 1, 127) });
    STATE.with_borrow_mut(|s| {
        assert_eq!(s.alarms, [Some(5000), Some(250)]);
        s.now = 250;
    });
    assert_eq!(worker.poll(), Completion::Pending);
    STATE.with_borrow_mut(|s| {
        assert_eq!(s.alarms, [Some(5000), Some(250), Some(350)]);
        s.now = 350;
    });
    assert_eq!(worker.poll(), Completion::Redraw);
    assert_eq!(target, [4, 1]);
    assert!(!worker.ready());
    assert!(!worker.pending());
    assert_eq!(worker.counters(), Some((1, 1)));
    assert!(!unsafe { worker.submit(dst, src, 1, 1, 127) });
    worker.drain();
    assert!(!worker.ready());
    STATE.with_borrow_mut(|s| unsafe {
        assert_eq!(s.alarms.last(), Some(&Some(5350)));
        let address = s.storage.as_mut_ptr().cast::<u8>();
        *pixel(&mut s.pages, 0) = 99;
        (*address.cast::<wire::Header>())
            .complete
            .store(2, Ordering::Release);
    });
    worker.drain();
    assert!(worker.ready());
    assert_eq!(target, [4, 1]);
    assert_eq!(worker.counters(), Some((1, 1)));
    assert!(unsafe { worker.submit(dst, src, 1, 1, 127) });
    assert_eq!(worker.poll(), Completion::Ready);
    assert_eq!(worker.counters(), Some((2, 2)));
    assert_eq!(target, [4, 4]);
}

#[test]
fn four_planes_share_one_dispatch_and_keep_their_order() {
    let (mut c, pixels, sources) = fixture(17, 11, &[7, 20, 63, 90]);
    for (w, a) in c.windows.iter_mut().zip([127, 128, 64, 32]) {
        w.opacity = a;
    }
    assert!(!c.resume_frame());
    drop(sources);
    assert!(!c.resume_frame());
    assert!(pixels.iter().all(|&p| p == 33));
    assert_eq!(c.overlays.get(), 1);
    assert_eq!(c.presents.len(), 1);
    STATE.with_borrow(|s| assert_eq!(s.batches, [(4, 0x2040807f)]));
}

#[test]
fn decorated_and_partial_layers_continue_above_completed_pixels() {
    let (mut c, pixels, _sources) = fixture(21, 11, &[7, 12, 18]);
    c.windows[1].decorated = true;
    c.windows[2].area.height = 3;
    assert!(!c.resume_frame());
    assert!(!c.resume_frame());
    assert!(!c.resume_frame());
    assert!(c.presents.is_empty());
    assert!(!c.resume_frame());
    assert!(pixels[..63].iter().all(|&p| p == 13));
    assert!(pixels[63..].iter().all(|&p| p == 8));
    assert_eq!(c.overlays.get(), 1);
    assert_eq!(c.presents.len(), 1);
    STATE.with_borrow(|s| assert_eq!(s.requests, 3));
}

#[test]
fn reordered_windows_invalidate_the_suspended_layer_index() {
    let (mut c, _pixels, sources) = fixture(17, 11, &[7, 12]);
    c.windows[1].decorated = true;
    assert!(!c.resume_frame());
    c.windows.swap(0, 1);
    drop(sources);
    assert!(!c.resume_frame());
    assert_eq!(c.presents.len(), 1);
    assert_eq!(c.redraws.get(), 1);
    STATE.with_borrow(|s| assert_eq!(s.requests, 1));
}

#[test]
fn clip_rejects_row_overrun_short_final_row_and_address_wrap() {
    let clip = |base, bytes, x| Plane::clipped(base, bytes, 64, x, 1, 12, 2);
    assert_eq!(clip(4096, 192, 4).unwrap().address, 4176);
    assert!(clip(4096, 192, 5).is_none());
    assert!(clip(4096, 191, 4).is_none());
    assert!(clip(usize::MAX - 191, 192, 4).is_none());
    assert_eq!(wire::capacity(0), 0);
    assert_eq!(wire::capacity(usize::MAX), 0);
}

#[test]
fn in_flight_bands_keep_one_stream_image_until_presentation() {
    let (mut c, _pixels, _sources) = fixture(512, 256, &[7]);
    assert!(!c.resume_frame());
    assert!(c.frame.defer_stream());
    assert!(!c.resume_frame());
    assert!(c.frame.defer_stream());
    assert!(!c.resume_frame());
    assert_eq!(c.acquired, 0);
    assert!(!c.resume_frame());
    assert_eq!(c.acquired, 1);
    assert!(!c.frame.defer_stream());
}

#[test]
fn narrow_translucent_damage_uses_only_the_clipped_rows() {
    let (mut c, pixels, _sources) = fixture(1920, 480, &[7]);
    c.windows[0].area = Rect {
        y: 50,
        width: 192,
        height: 400,
    };
    for _ in 0..480 {
        if !c.frame.active() {
            break;
        }
        c.resume_frame();
    }
    assert_eq!(c.presents.len(), 1);
    for (i, pixel) in pixels.iter().enumerate() {
        let covered = (50..450).contains(&(i / 1920)) && i % 1920 < 192;
        assert_eq!(*pixel, if covered { 4 } else { 1 });
    }
    STATE.with_borrow(|s| assert_eq!(s.requests, (400usize).div_ceil(wire::PIXELS / 192)));
}

#[test]
fn disjoint_translucent_windows_do_not_share_a_capacity_budget() {
    let (mut c, pixels, _sources) = fixture(640, 300, &[7, 15, 23]);
    for (i, window) in c.windows[..3].iter_mut().enumerate() {
        window.area = Rect {
            y: i as i32 * 100,
            width: 640,
            height: 100,
        };
    }
    for _ in 0..300 {
        if !c.frame.active() {
            break;
        }
        c.resume_frame();
    }
    assert_eq!(c.presents.len(), 1);
    for (i, part) in pixels.chunks(640 * 100).enumerate() {
        assert!(part.iter().all(|&p| p == (i as u32 + 1) * 4));
    }
    STATE.with_borrow(|s| assert_eq!(s.requests, 3));
}

#[test]
fn coincident_layers_remain_fused_across_a_capacity_boundary() {
    let (mut c, pixels, _sources) = fixture(768, 130, &[7, 20, 63, 90]);
    for (w, a) in c.windows.iter_mut().zip([127, 128, 64, 32]) {
        w.opacity = a;
    }
    let bands = 130usize.div_ceil(wire::capacity(4) / 768);
    for _ in 0..=bands {
        assert!(!c.resume_frame());
    }
    assert_eq!(c.presents.len(), 1);
    assert!(pixels.iter().all(|&p| p == 33));
    STATE.with_borrow(|s| assert_eq!(s.batches, vec![(4, 0x2040807f); bands]));
}

#[test]
fn automatic_composition_only_spawns_for_a_ready_renderer() {
    use gpu::renderer::State::*;
    for renderer in [None, Some(Disabled), Some(QueueUnavailable), Some(ReadbackFailed),
                     Some(Lost), Some(Forwarded), Some(Verified)] {
        STATE.with_borrow_mut(|s| *s = State { renderer, ..State::default() });
        let mut block = [0xa5u8; 256];
        let worker = Worker::start(1, block.as_mut_ptr() as Word, block.len(), 2, gpu::GPU_SERVICE).unwrap();
        let ready = matches!(renderer, Some(Forwarded | Verified));
        assert_eq!(worker.is_some(), ready);
        STATE.with_borrow(|s| assert_eq!(s.spawns, usize::from(ready)));
        if !ready {
            assert_eq!(block, [0xa5; 256]);
        }
    }
}

#[test]
fn service_staging_uses_authenticated_directory_and_releases_on_fault() {
    STATE.with_borrow_mut(|s| *s = State { renderer: Some(gpu::renderer::State::Forwarded), ..State::default() });
    let mut block = [0u8; 256];
    let mut worker = Worker::start(1, block.as_mut_ptr() as Word, block.len(), 2, gpu::GPU_SERVICE)
        .unwrap().unwrap();
    assert_eq!(u64::from_le_bytes(block[24..32].try_into().unwrap()), 2);
    assert!(block[40..].starts_with(b"alter\0--gpu-compositor\0"));
    worker.attach(42, wire::VERSION).unwrap();
    assert!(worker.register(42, wire::VERSION, wire::PAGES, 0).is_err());
    assert!(worker.register(43, wire::VERSION, wire::PAGES, 9).is_err());
    worker.register(42, wire::VERSION, wire::PAGES, 9).unwrap();
    assert!(worker.ready());
    STATE.with_borrow_mut(|s| {
        assert!(s.imported);
        s.fault = true;
    });
    let mut pixel = 1u32;
    let source = 7u32;
    let plane = |address| Plane { address, pitch: 4 };
    for expected in [Completion::Ready, Completion::Redraw] {
        assert!(unsafe {
            worker.submit(plane((&raw mut pixel) as Word), plane((&raw const source) as Word), 1, 1, 255)
        });
        assert_eq!(worker.poll(), expected);
        assert_eq!(pixel, source);
    }
    STATE.with_borrow(|s| {
        assert!(!s.imported);
        assert_eq!(s.unmapped.len(), 1);
    });
    assert!(!worker.ready());
}
