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
    ranges: Vec<(Word, Span)>,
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

    fn post(&mut self, batch: Word) -> Retirement {
        let snapshot = self.work.take().unwrap();
        let model = self.hardware.0.borrow();
        let mut expected = [0; PAGE];
        let mut total = 0;
        let mut populated = 0;
        assert_eq!(batch, snapshot.ranges.last().unwrap().0 + snapshot.start);
        for (address, span) in &snapshot.ranges {
            for offset in (0..span.size as Word).step_by(PAGE) {
                let local = model.ppgtt(self.tables.root(), address + offset);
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
        Retirement::Rejected(RequestError::Unsupported)
    }
}

struct Session {
    ctx: Context<Observer>,
    work: Rc<RefCell<Option<Snapshot>>>,
    buffers: BTreeMap<u32, (u64, u64)>,
}

impl Session {
    fn new() -> Self {
        let hardware = reset();
        let work = Rc::new(RefCell::new(None));
        let engine = Observer {
            tables: ppgtt::PageTables::new(8).unwrap(),
            hardware,
            work: work.clone(),
        };
        Self {
            ctx: Context::new(1, 128 << 20, engine),
            work,
            buffers: BTreeMap::new(),
        }
    }

    fn observe(&mut self, request: &ExecBuffer, spans: &[Span], source: File) {
        let mut ranges = Vec::new();
        for (object, &span) in request.objects.iter().zip(spans) {
            let bytes = usize::try_from(span.size).unwrap();
            let handle = object.handle;
            let backing = (span.offset, span.size);
            match self.buffers.insert(handle, backing) {
                Some(old) if old == backing => (),
                previous => {
                    if previous.is_some() {
                        self.ctx.close(handle).unwrap();
                    }
                    self.ctx.allocate(handle, bytes).unwrap();
                }
            }
            let view = self.ctx.map(handle).unwrap();
            self.ctx
                .write(&view, 0, bytes, |data| {
                    source.read_exact_at(data, span.offset)
                })
                .unwrap()
                .unwrap();
            ranges.push((object.offset, span));
        }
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
        assert_eq!(self.ctx.submit(request), Err(RequestError::Unsupported));
        assert!(self.work.borrow().is_none());
        for point in request.points {
            assert_eq!(
                self.ctx.completion(point.handle),
                Some(Completion::Binary(false))
            );
        }
    }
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
    thread_local! { static SESSION: RefCell<Session> = RefCell::new(Session::new()); }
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
            std::mem::transmute::<_, unsafe extern "C" fn(Callback)>(callback)(observe);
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
            std::println!("PCI {pci} {}", events.join(" "));
        },
    );
}
