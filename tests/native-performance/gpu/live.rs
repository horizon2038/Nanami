//! Linux host integration. Observe both submissions from within the ICD
//! call, before the shim can release the producer's buffers. Each child
//! uses one trusted fixture and never hands a batch to real hardware.
use super::*;
use std::{
    ffi::{c_char, c_void, CString},
    fs::File,
    os::{fd::BorrowedFd, unix::fs::FileExt},
};

#[repr(C)]
#[derive(Clone, Copy)]
struct Span {
    offset: u64,
    size: u64,
}

struct Snapshot {
    source: File,
    ranges: Vec<(Word, Span, Word)>,
    start: Word,
}

struct Observer {
    tables: ppgtt::PageTables,
    hardware: Hardware,
    work: Rc<RefCell<Option<Snapshot>>>,
}

impl Engine for Observer {
    fn tables(&mut self) -> &mut ppgtt::PageTables {
        &mut self.tables
    }

    fn post(&mut self, batch: Word, _owner: &std::rc::Rc<()>) -> Retirement {
        let start = std::time::Instant::now();
        let snapshot = self.work.take().unwrap();
        let model = self.hardware.0.borrow();
        let mut expected = [0; PAGE];
        let mut total = 0;
        let mut populated = 0;
        assert_eq!(batch, snapshot.ranges.last().unwrap().0 + snapshot.start);
        for (address, span, base) in &snapshot.ranges {
            for offset in (0..span.size as Word).step_by(PAGE) {
                let local = model.ppgtt(self.tables.root(), address + offset);
                assert_eq!(local, base + offset);
                snapshot
                    .source
                    .read_exact_at(&mut expected, span.offset + offset as u64)
                    .unwrap();
                // The model translates each PTE into an owned test page.
                let bytes = unsafe { std::slice::from_raw_parts(local as *const u8, PAGE) };
                assert_eq!(bytes, expected);
                populated += usize::from(bytes.iter().any(|&x| x != 0));
                total += 1;
            }
        }
        assert!(populated != 0);
        eprintln!(
            "NNM LIVE objects={} pages={total} populated={populated}",
            snapshot.ranges.len()
        );
        INSPECTION.set(start.elapsed());
        Retirement::Rejected(RequestError::Unsupported)
    }
}

struct Session {
    ctx: Context<Observer>,
    work: Rc<RefCell<Option<Snapshot>>>,
    buffers: BTreeMap<u32, Span>,
    aliases: BTreeMap<u32, DriverMapping>,
    hardware: Hardware,
    allocation_ns: u128,
    detached: Vec<Mapping>,
}

impl Session {
    fn new() -> Self {
        if std::env::var_os("NANAMI_CACHE_BASELINE").is_none() {
            crate::host_cache::initialize();
        }
        cache::HOST_FLUSH.set(std::env::var_os("NANAMI_MESA_CLFLUSH").is_some());
        let hardware = reset();
        let work = Rc::new(RefCell::new(None));
        let engine = Observer {
            tables: ppgtt::PageTables::new(8).unwrap(),
            hardware: hardware.clone(),
            work: work.clone(),
        };
        Self {
            ctx: Context::new(1, 128 << 20, engine),
            work,
            buffers: BTreeMap::new(),
            aliases: BTreeMap::new(),
            hardware,
            allocation_ns: 0,
            detached: Vec::new(),
        }
    }

    fn allocate(&mut self, fd: i32, handle: u32, span: Span) {
        let start = std::time::Instant::now();
        let bytes = span.size as Word;
        assert!(bytes > 0 && bytes % PAGE == 0 && span.offset % PAGE as u64 == 0);
        if self.buffers.remove(&handle).is_some() {
            // The inert shim can immediately reuse a probe handle. Keep
            // its previous CPU mapping alive through this short test so
            // the pool cannot recycle it for a different file offset.
            self.aliases.remove(&handle);
            self.detached.push(self.ctx.map(handle).unwrap());
            self.ctx.close(handle).unwrap();
        }
        // Same storage as the ICD, with a distinct address. The test
        // allocator owns this alias and never unmaps the producer's view.
        extern "C" {
            fn mmap(
                addr: *mut c_void,
                len: usize,
                prot: i32,
                flags: i32,
                fd: i32,
                offset: i64,
            ) -> *mut c_void;
            fn munmap(addr: *mut c_void, len: usize) -> i32;
        }
        const PROT_READ_WRITE: i32 = 3;
        const MAP_SHARED: i32 = 1;
        let local = unsafe {
            mmap(
                std::ptr::null_mut(),
                bytes,
                PROT_READ_WRITE,
                MAP_SHARED,
                fd,
                span.offset.try_into().unwrap(),
            )
        };
        assert_ne!(local as isize, -1);
        let grant = Memory {
            local: local as Word,
            bytes,
            physical: 0,
            release: |p, len| assert_eq!(unsafe { munmap(p as *mut c_void, len) }, 0),
        };
        assert!(self
            .hardware
            .0
            .borrow_mut()
            .next_grant
            .replace(grant)
            .is_none());
        self.ctx.allocate(handle, bytes).unwrap();
        assert!(self.hardware.0.borrow().next_grant.is_none());
        assert_eq!(self.ctx.map(handle).unwrap().local(), local as Word);
        self.buffers.insert(handle, span);
        self.allocation_ns += start.elapsed().as_nanos();
    }

    fn observe(&mut self, request: &ExecBuffer, spans: &[Span], source: File) {
        let start = std::time::Instant::now();
        let mut ranges = Vec::new();
        let mut mapped = 0;
        for (object, &span) in request.objects.iter().zip(spans) {
            let bound = self
                .buffers
                .get(&object.handle)
                .expect("unregistered GEM handle");
            assert_eq!((bound.offset, bound.size), (span.offset, span.size));
            if self.aliases.contains_key(&object.handle) {
                mapped += span.size;
            }
            ranges.push((
                object.offset,
                span,
                self.ctx.map(object.handle).unwrap().local(),
            ));
        }
        let setup = std::mem::take(&mut self.allocation_ns);
        eprintln!(
            "NNM PREPARE ns={} create-ns={setup} buffers={} mapped={mapped}",
            start.elapsed().as_nanos(),
            self.buffers.len()
        );
        for point in request.points {
            assert_eq!((point.flags, point.value), (SIGNAL, 0));
            if self.ctx.completion(point.handle).is_none() {
                self.ctx
                    .add_sync(point.handle, Completion::Binary(false))
                    .unwrap();
            }
        }
        assert!(self
            .work
            .replace(Some(Snapshot {
                source,
                ranges,
                start: request.batch_start as Word
            }))
            .is_none());
        let submitted = std::time::Instant::now();
        assert_eq!(self.ctx.submit(request), Err(RequestError::Unsupported));
        let elapsed = submitted.elapsed() - INSPECTION.take();
        eprintln!(
            "NNM SUBMIT ns={} flush={}",
            elapsed.as_nanos(),
            cache::HOST_FLUSH.get()
        );
        assert!(self.work.borrow().is_none());
        for point in request.points {
            assert_eq!(
                self.ctx.completion(point.handle),
                Some(Completion::Binary(false))
            );
        }
    }
}

thread_local! {
    static SESSION: RefCell<Session> = RefCell::new(Session::new());
    static INSPECTION: std::cell::Cell<std::time::Duration> = const { std::cell::Cell::new(std::time::Duration::ZERO) };
}
type Mapper = unsafe extern "C" fn(u32);

unsafe extern "C" fn mapped(handle: u32) {
    SESSION.with_borrow_mut(|s| {
        let start = std::time::Instant::now();
        let lease = s
            .aliases
            .entry(handle)
            .or_insert_with(|| s.ctx.map_driver(handle).unwrap());
        assert_eq!(
            s.ctx.driver_address(lease).unwrap() as Word,
            s.ctx.map(handle).unwrap().local()
        );
        s.allocation_ns += start.elapsed().as_nanos();
    });
}

type Allocator = unsafe extern "C" fn(i32, u32, u64, u64);

unsafe extern "C" fn allocate(fd: i32, handle: u32, offset: u64, size: u64) {
    SESSION.with_borrow_mut(|s| s.allocate(fd, handle, Span { offset, size }));
}

type Callback = unsafe extern "C" fn(
    i32,
    u64,
    u64,
    u32,
    u32,
    *const Binding,
    *const Span,
    usize,
    *const Point,
    usize,
) -> i32;

// SAFETY: tests/graphics/mesa-exec.c keeps Mesa's object array and both
// temporary arrays alive, aligned and read-only for this synchronous call.
unsafe extern "C" fn observe(
    fd: i32,
    id: u64,
    flags: u64,
    batch_start: u32,
    batch_length: u32,
    objects: *const Binding,
    spans: *const Span,
    count: usize,
    points: *const Point,
    n: usize,
) -> i32 {
    assert!((1..=256).contains(&count) && n <= 256);
    let submission = ExecBuffer {
        context: id.try_into().unwrap(),
        flags,
        batch_start,
        batch_length,
        objects: std::slice::from_raw_parts(objects, count),
        points: std::slice::from_raw_parts(points, n),
    };
    let file = File::from(BorrowedFd::borrow_raw(fd).try_clone_to_owned().unwrap());
    let spans = std::slice::from_raw_parts(spans, count);
    SESSION.with_borrow_mut(|session| session.observe(&submission, spans, file));
    0
}

#[test]
#[ignore = "requires trusted Linux Mesa, nanami-mesa-exec.so and libvk-check.so"]
fn mesa_execbuffer_live() {
    assert_eq!(std::mem::size_of::<Binding>(), 56);
    assert_eq!(std::mem::size_of::<Point>(), 16);
    if let Some(path) = std::env::var_os("NANAMI_MESA_CHILD") {
        #[link(name = "dl")]
        extern "C" {
            fn dlopen(path: *const c_char, flags: i32) -> *mut c_void;
            fn dlsym(handle: *mut c_void, symbol: *const c_char) -> *mut c_void;
        }
        let file = CString::new(path.as_encoded_bytes()).unwrap();
        // Install before any Vulkan initialization. This subprocess exits
        // inside the real vk-check pixel mismatch diagnostic.
        unsafe {
            let callback = dlsym(std::ptr::null_mut(), c"nanami_observe_mesa".as_ptr());
            assert!(!callback.is_null());
            std::mem::transmute::<_, unsafe extern "C" fn(Callback, Allocator, Mapper)>(callback)(
                observe, allocate, mapped,
            );
            let library = dlopen(file.as_ptr(), 2);
            assert!(!library.is_null());
            let main = dlsym(library, c"nanami_vk_check".as_ptr());
            assert!(!main.is_null());
            let mut args = [c"vk-check".as_ptr(), c"intel".as_ptr(), std::ptr::null()];
            std::mem::transmute::<_, unsafe extern "C" fn(i32, *mut *const c_char) -> i32>(main)(
                2,
                args.as_mut_ptr(),
            );
            panic!("nonexecuting observer unexpectedly returned from vk-check");
        }
    }
    super::super::softpin_tests::mesa_run(
        "nanami-mesa-exec.so",
        "",
        Some("exec_tests::live::mesa_execbuffer_live"),
        |pci, trace| {
            let events: Vec<_> = trace
                .lines()
                .filter(|s| s.starts_with("NNM LIVE "))
                .collect();
            assert_eq!(events.len(), 2, "{trace}");
            for line in trace
                .lines()
                .filter(|s| s.starts_with("NNM PREPARE ") || s.starts_with("NNM SUBMIT "))
            {
                std::println!("PCI {pci} {line}");
            }
            std::println!("PCI {pci} {}", events.join(" "));
        },
    );
}
