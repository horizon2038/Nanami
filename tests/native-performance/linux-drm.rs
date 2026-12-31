//! Real DRM ioctl/ownership/event handlers; native memory/graphics IPC mocked.
#![allow(dead_code, private_interfaces)]
extern crate alloc;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/drm/refresh.rs"]
mod drm_refresh;
extern crate self as nanami_runtime;
#[cfg(target_arch = "x86_64")]
#[path = "../../nanami/servers/libs/nanami-runtime/src/streaming.rs"]
pub mod streaming;
type Word = usize;
const LINUX_FD_MAX: usize = 64;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/constants.rs"]
mod constants;
use constants::*;
#[cfg(feature = "syscall-scope")]
#[path = "linux-scope-host.rs"]
mod common;
#[cfg(feature = "syscall-scope")]
use common::scope_controller;
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum LinuxFileKind {
    SocketTcp,
    SocketTcpListener,
    Empty,
    Terminal,
    MemoryFile,
    Drm,
    DmaBuf,
    DrmFence,
}
#[derive(Clone, Copy)]
struct LinuxFile {
    kind: LinuxFileKind,
    resource: Word,
    posix_fd: Word,
    flags: Word,
}
impl LinuxFile {
    const EMPTY: Self = Self {
        kind: LinuxFileKind::Empty,
        resource: 0,
        posix_fd: 0,
        flags: 0,
    };
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/id_slots.rs"]
mod id_slots;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/poll_objects.rs"]
pub mod poll_objects;
mod state {
    pub use super::poll_objects;
    pub use poll_objects::drm::CursorMode;
    pub const LINUX_FD_MAX: usize = super::LINUX_FD_MAX;
    pub mod readiness {
        pub const READY_OBJECT: usize = 1;
        pub const READY_DRM_SYNC: usize = 32768;
        pub fn object_readable(id: usize) -> usize { 1 << (16 + id % 24) }
    }
}
mod honoka {
    use super::Word;
    pub use nanami_uapi::gfx::honoka::HONOKA_CURSOR_SIDE;
    thread_local! {
        pub static SHAPES: std::cell::RefCell<Vec<Option<[Word; 2]>>> =
            const { std::cell::RefCell::new(Vec::new()) };
    }
    pub fn honoka_set_window_cursor(
        port: Word, window: Word, hotspot: Option<[Word; 2]>,
    ) -> Result<(), ()> {
        assert_eq!((port, window), (77, 42));
        SHAPES.with_borrow_mut(|items| items.push(hotspot));
        Ok(())
    }
}
#[derive(Clone, Copy)]
struct Session {
    active: bool,
    cursor: state::CursorMode,
    honoka_port: Word,
    window_id: Word,
    width: Word,
    height: Word,
    framebuffer_bytes: Word,
}
struct Runtime {
    graphics: [Session; 1],
    #[cfg(feature = "syscall-scope")]
    syscall_scope: scope_controller::Controller,
    #[cfg(feature = "syscall-scope")]
    scope_tick: std::cell::Cell<u64>,
    page_fail_at: Option<usize>,
    damage_error: bool,
    render_commits: Word,
    clock_after_damage: Option<Result<Word, i32>>,
    alarm_error: bool,
    reject_output: bool,
    page_calls: usize,
    damage: std::cell::RefCell<Vec<[usize; 4]>>,
    poll_objects: poll_objects::Objects,
    files: Vec<LinuxFile>,
    backing: std::collections::BTreeMap<Word, Box<[u8]>>,
    framebuffer: Box<[u8]>,
    display_offset: usize,
    monotonic_ticks: Word,
    monotonic_tick_hz: Word,
    readiness_changes: Word,
}
fn runtime() -> Runtime {
    Runtime {
        graphics: [Session {
            active: true, cursor: state::CursorMode::Framebuffer, honoka_port: 77, window_id: 42,
            width: 64, height: 48, framebuffer_bytes: 64 * 48 * 4,
        }],
        #[cfg(feature = "syscall-scope")]
        syscall_scope: scope_controller::Controller::monotonic(),
        #[cfg(feature = "syscall-scope")]
        scope_tick: std::cell::Cell::new(0),
        page_fail_at: None,
        damage_error: false,
        render_commits: 0,
        clock_after_damage: None,
        alarm_error: false,
        reject_output: false,
        page_calls: 0,
        damage: Default::default(),
        poll_objects: poll_objects::Objects::new(),
        files: Vec::new(),
        backing: Default::default(),
        framebuffer: vec![0; 64 * 48 * 4].into_boxed_slice(),
        display_offset: 0,
        monotonic_ticks: 123_456_789,
        monotonic_tick_hz: 1_000_000,
        readiness_changes: 0,
    }
}
fn ensure_graphics_session(_: &mut Runtime, _: Word) -> Result<Word, i32> {
    Ok(1)
}
fn graphics_session(runtime: &Runtime, id: Word) -> Result<Session, i32> {
    if id != 1 {
        return Err(ENODEV);
    }
    let mut session = runtime.graphics[0];
    if runtime.framebuffer.is_empty() {
        session.width = 0;
        session.height = 0;
        session.framebuffer_bytes = 0;
    }
    Ok(session)
}
fn ensure_framebuffer_mapping(
    runtime: &mut Runtime,
    _: Word,
    _: Word,
    _: Word,
) -> Result<Word, i32> {
    Ok(runtime.framebuffer.as_mut_ptr() as Word + runtime.display_offset)
}
fn notify_graphics_session(_: Session) -> Result<(), i32> {
    Ok(())
}
mod drm_surface {
    use super::*;
    pub(super) fn counters(r: &Runtime, id: Word) -> Result<[Word; 4], i32> {
        assert_eq!(id, 1);
        Ok([987, 3 << 32 | 1000, 800 << 32 | 822, r.render_commits])
    }
    pub(super) fn ensure(runtime: &mut Runtime, id: Word, _: impl Iterator<Item=[Word; 4]>) -> Result<Word, i32> {
        ensure_framebuffer_mapping(runtime, 1, id, 3)
    }
    pub(super) fn damage(
        runtime: &mut Runtime, _: Word, areas: impl Iterator<Item = [Word; 4]>, render_buffer: bool,
    ) -> Result<(), i32> {
        if render_buffer && !runtime.damage_error { runtime.render_commits += 1; }
        runtime.damage.borrow_mut().extend(areas.map(|[x, y, r, b]| [x, y, r - x, b - y]));
        if runtime.damage_error { Err(EIO) } else { Ok(()) }
    }
}
fn arm_clock_timer(runtime: &mut Runtime) -> Result<(), i32> {
    if runtime.alarm_error { Err(EIO) } else { Ok(()) }
}
fn refresh_clock(r: &mut Runtime) -> Result<(), i32> {
    if !r.damage.borrow().is_empty() {
        if let Some(sample) = r.clock_after_damage {
            r.monotonic_ticks = sample?;
        }
    }
    Ok(())
}
fn map_request_error(_: ()) -> i32 {
    EIO
}
fn copyin_into(_: &Runtime, _: Word, from: Word, to: Word, bytes: Word) -> Result<(), i32> {
    if bytes != 0 && (from == 0 || to == 0) {
        return Err(EFAULT);
    }
    if bytes != 0 {
        unsafe {
            core::ptr::copy(from as *const u8, to as *mut u8, bytes);
        }
    }
    Ok(())
}
fn copyin_bytes(runtime: &Runtime, pid: Word, from: Word, output: &mut [u8]) -> Result<(), i32> {
    copyin_into(runtime, pid, from, output.as_mut_ptr() as Word, output.len())
}
fn copyout_owned(runtime: &Runtime, pid: Word, to: Word, input: &[u8]) -> Result<(), i32> {
    if runtime.reject_output { return Err(EFAULT); }
    copyin_into(runtime, pid, input.as_ptr() as Word, to, input.len())
}
fn request_process_memory_copy_within(
    _: Word,
    from: Word,
    to: Word,
    bytes: Word,
) -> Result<Word, ()> {
    ALPHA_COPIES.with(|count| count.set(count.get() + 1));
    unsafe {
        core::ptr::copy(from as *const u8, to as *mut u8, bytes);
    }
    Ok(bytes)
}
thread_local! { static ALPHA_COPIES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) }; }
fn request_process_memory_write_checked(
    _: Word,
    from: Word,
    to: Word,
    bytes: Word,
) -> Result<Word, ()> {
    request_process_memory_copy_within(0, from, to, bytes)
}
mod drm_sync {
    pub(super) fn signal_time(r: &mut super::Runtime) -> u64 {
        (r.monotonic_ticks * 1_000_000_000 / r.monotonic_tick_hz) as u64
    }
}
mod eventfd {
    use super::*;
    pub(super) fn refresh_sync_events(_: &mut Runtime) {
        panic!("use the linux-readiness suite for syncobj registrations");
    }
    pub(super) fn allocate(
        runtime: &mut Runtime,
        _: Word,
        kind: LinuxFileKind,
        object: poll_objects::Object,
        flags: Word,
    ) -> Result<Word, i32> {
        let id = runtime.poll_objects.insert(object).ok_or(ENOMEM)?;
        let fd = runtime.files.len();
        runtime.files.push(LinuxFile {
            kind,
            resource: id,
            posix_fd: id,
            flags,
        });
        Ok(fd)
    }
    pub(super) fn release(runtime: &mut Runtime, file: LinuxFile) {
        if !runtime
            .files
            .iter()
            .any(|other| other.kind == file.kind && other.resource == file.resource)
        {
            runtime.poll_objects.remove(file.resource);
        }
    }
}
impl Runtime {
    fn linux_file(&self, _: Word, fd: Word) -> Option<LinuxFile> {
        self.files.get(fd).copied().filter(|file| file.kind != LinuxFileKind::Empty)
    }
}
mod descriptors {
    use super::*;
    pub(super) fn close_linux_fd(r: &mut Runtime, pid: Word, fd: Word) -> Result<(), i32> {
        let file = r.linux_file(pid, fd).ok_or(EBADF)?;
        r.files[fd] = LinuxFile::EMPTY;
        dma_buf::release(r, file);
        Ok(())
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/dma_buf.rs"]
mod dma_buf;

mod memfd {
    use super::*;
    pub(super) fn export_size(_: &Runtime, _: LinuxFile) -> Result<Word, i32> {
        unreachable!()
    }
    pub(super) fn map(
        runtime: &mut Runtime,
        pid: Word,
        _: Word,
        bytes: Word,
        prot: Word,
        _: Word,
        file: LinuxFile,
        offset: Word,
    ) -> Result<Word, i32> {
        let size = match runtime.poll_objects.get(file.resource) {
            Some(poll_objects::Object::Memory(memory)) => memory.size,
            _ => return Err(EBADF),
        };
        let data = runtime
            .backing
            .entry(file.resource)
            .or_insert_with(|| vec![0; size].into_boxed_slice());
        let base = data.as_mut_ptr() as Word;
        if let Some(poll_objects::Object::Memory(memory)) =
            runtime.poll_objects.get_mut(file.resource)
        {
            memory.maps.push(poll_objects::MemoryMapping {
                pid,
                base,
                bytes,
                offset,
                prot,
                shared: true,
                on_demand: false,
                attachment: None,
                readonly_attachment: false,
            });
        }
        Ok(base)
    }
    pub(super) fn page(runtime: &mut Runtime, id: Word, index: Word) -> Result<Word, i32> {
        runtime.page_calls += 1;
        if runtime.page_fail_at == Some(runtime.page_calls) { return Err(EIO); }
        let file = LinuxFile {
            kind: LinuxFileKind::MemoryFile,
            resource: id,
            posix_fd: id,
            flags: 0,
        };
        if !runtime.backing.contains_key(&id) {
            map(runtime, 1, 0, 0, 3, 1, file, 0)?;
        }
        Ok(runtime.backing.get(&id).unwrap().as_ptr() as Word + index * LINUX_PAGE_SIZE)
    }
    pub(super) fn collect(runtime: &mut Runtime, id: Word) {
        if runtime.poll_objects.iter().any(|(_, object)| {
            matches!(object, poll_objects::Object::Drm(device) if device.buffers.values().any(|buffer| buffer.view.memory == id))
                || matches!(object, poll_objects::Object::DmaBuf(view) if view.memory == id)
        }) { return; }
        if matches!(runtime.poll_objects.get(id), Some(poll_objects::Object::Memory(memory)) if !memory.maps.is_empty())
        {
            return;
        }
        runtime.poll_objects.remove(id);
        runtime.backing.remove(&id);
    }
}
// The KMS fixture has no render service. Check the handoff from GEM_CLOSE
// here. The shared service queue runs in linux-virtgpu.rs.
mod virtgpu {
    pub mod driver {
        use super::super::{memfd, poll_objects::Object, Runtime, Word};

        pub(in super::super) fn collect_buffer(runtime: &mut Runtime, id: Word, memory: Word) {
            let Some(Object::Drm(node)) = runtime.poll_objects.get(id) else { panic!() };
            assert!(node.render.is_some());
            assert!(!node.buffers.values().any(|buffer| buffer.view.memory == memory));
            memfd::collect(runtime, memory);
        }
    }
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/drm.rs"]
mod drm;
fn ioctl(
    runtime: &mut Runtime,
    file: LinuxFile,
    number: Word,
    data: &mut [u8],
) -> Result<Word, i32> {
    let direction = match number {
        0x09 | 0x0d => 1,
        0x02 | 0x60 => 2,
        0x1e | 0x1f => 0,
        _ => 3,
    };
    let request = (direction << 30) | (data.len() << 16) | (0x64 << 8) | number;
    if drm::is_display_request(request) {
        return drm::submit_display(runtime, 1, file, request, data.as_ptr() as Word)
            .and_then(|pending| if pending.is_none() { Ok(0) } else { Err(EBUSY) });
    }
    drm::ioctl(
        runtime,
        1,
        file,
        request,
        data.as_mut_ptr() as Word,
        LINUX_O_CLOEXEC,
    )
}
fn put(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}
fn get(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}
fn put64(data: &mut [u8], offset: usize, value: usize) {
    data[offset..offset + 8].copy_from_slice(&(value as u64).to_le_bytes());
}
fn open(runtime: &mut Runtime) -> LinuxFile {
    let fd = drm::open(runtime, 1, 0).unwrap();
    runtime.files[fd]
}
#[test]
fn presentation_sample_is_read_only_and_does_not_take_master() {
    let mut r = runtime();
    let master = open(&mut r);
    let client = open(&mut r);
    let mut data = [0; 24];
    assert_eq!(ioctl(&mut r, client, 0x60, &mut data), Ok(0));
    assert_eq!(get(&data, 0), 987);
    assert_eq!((get(&data, 8), get(&data, 12)), (1000, 3));
    assert_eq!((get(&data, 16), get(&data, 20)), (822, 800));
    let mut extended = [0xff; 32];
    assert_eq!(ioctl(&mut r, client, 0x60, &mut extended), Ok(0));
    assert_eq!(extended[..24], data);
    assert_eq!(get(&extended, 24), 0);
    assert_eq!(get(&extended, 28), 0);
    assert_eq!(ioctl(&mut r, client, 0x60, &mut extended[..28]), Err(ENOTTY));
    assert_eq!(drm::ioctl(&mut r, 1, client, 0xc020_6460, 0, 0), Err(ENOTTY));
    assert_eq!(ioctl(&mut r, client, 0x60, &mut data[..16]), Err(ENOTTY));
    assert_eq!(drm::ioctl(&mut r, 1, client, 0xc018_6460, 0, 0), Err(ENOTTY));
    assert_eq!(drm::ioctl(&mut r, 1, client, 0x8018_6460, 0, 0), Err(EFAULT));
    assert!(r.poll_objects.drm_mut(master.resource).unwrap().master);
    assert!(!r.poll_objects.drm_mut(client.resource).unwrap().master);
}

#[test]
fn headless_render_discovery_does_not_grant_display_access() {
    let mut r = runtime();
    r.framebuffer = Box::default();
    let card = open(&mut r);
    assert_eq!(ioctl(&mut r, card, 0xa0, &mut [0; 64]), Err(ENODEV));
    assert_eq!(ioctl(&mut r, card, 0xa2, &mut [0; 104]), Err(ENODEV));
    let render = open(&mut r);
    let Some(poll_objects::Object::Drm(node)) = r.poll_objects.get_mut(render.resource) else {
        unreachable!()
    };
    node.render = Some(Box::new(poll_objects::virtgpu::Render {
        broker: Default::default(),
        driver: None,
        context: 0,
        rings: 0,
        resources: Default::default(),
        lost: Default::default(),
    }));
    let mut version = [0; 64];
    let mut name = [0u8; 10];
    put64(&mut version, 16, name.len());
    put64(&mut version, 24, name.as_mut_ptr() as usize);
    assert_eq!(ioctl(&mut r, render, 0x00, &mut version), Ok(0));
    assert_eq!(&name, b"virtio_gpu");
    assert_eq!(ioctl(&mut r, card, 0x60, &mut [0; 24]), Err(ENODEV));
    assert_eq!(ioctl(&mut r, render, 0x60, &mut [0; 24]), Err(EACCES));
    assert_eq!(ioctl(&mut r, render, 0x60, &mut [0; 32]), Err(EACCES));
    assert_eq!(ioctl(&mut r, render, 0xa0, &mut [0; 64]), Err(EACCES));
    assert_eq!(ioctl(&mut r, render, 0xa2, &mut [0; 104]), Err(EACCES));
    let mut cap = [0; 16];
    put64(&mut cap, 0, 7);
    put64(&mut cap, 8, Word::MAX);
    assert_eq!(ioctl(&mut r, render, 0x0c, &mut cap), Ok(0));
    assert_eq!(&cap[8..], &[0; 8]);
    let mut flip = [0; 24];
    put(&mut flip, 8, 2);
    assert_eq!(ioctl(&mut r, render, 0xb0, &mut flip), Err(EACCES));
}
#[test]
fn gem_close_removes_the_handle_before_releasing_the_backing() {
    let mut r = runtime();
    let file = open(&mut r);
    let (handle, _, _) = buffer(&mut r, file);
    let node = r.poll_objects.drm_mut(file.resource).unwrap();
    let memory = node.buffers[&handle].view.memory;
    node.render = Some(Box::new(poll_objects::virtgpu::Render {
        broker: Default::default(), driver: None, context: 0, rings: 0,
        resources: Default::default(), lost: Default::default(),
    }));
    let mut close = [0; 8];
    put(&mut close, 0, handle);
    assert_eq!(ioctl(&mut r, file, 0x09, &mut close), Ok(0));
    assert!(r.poll_objects.get(memory).is_none());
    assert_eq!(ioctl(&mut r, file, 0x09, &mut close), Err(ENOENT));
}
fn buffer(runtime: &mut Runtime, file: LinuxFile) -> (u32, u32, usize) {
    let mut data = [0; 32];
    put(&mut data, 0, runtime.graphics[0].height as u32);
    put(&mut data, 4, runtime.graphics[0].width as u32);
    put(&mut data, 8, 32);
    assert_eq!(ioctl(runtime, file, 0xb2, &mut data), Ok(0));
    (
        get(&data, 16),
        get(&data, 20),
        u64::from_le_bytes(data[24..32].try_into().unwrap()) as usize,
    )
}
fn fb(runtime: &mut Runtime, file: LinuxFile, handle: u32, pitch: u32) -> u32 {
    let mut data = [0; 28];
    for (offset, value) in [
        (4, runtime.graphics[0].width as u32),
        (8, runtime.graphics[0].height as u32),
        (12, pitch),
        (16, 32),
        (20, 24),
        (24, handle),
    ] {
        put(&mut data, offset, value);
    }
    assert_eq!(ioctl(runtime, file, 0xae, &mut data), Ok(0));
    get(&data, 0)
}
fn modeset(runtime: &mut Runtime, file: LinuxFile, framebuffer: u32) {
    let mut connector = [0; 80];
    put(&mut connector, 48, 3);
    let mut mode = [0; 68];
    put64(&mut connector, 8, mode.as_mut_ptr() as usize);
    put(&mut connector, 32, 1);
    assert_eq!(ioctl(runtime, file, 0xa7, &mut connector), Ok(0));
    let connector_id = 3u32;
    let mut crtc = [0; 104];
    put64(&mut crtc, 0, &connector_id as *const u32 as usize);
    for (offset, value) in [(8, 1), (12, 1), (16, framebuffer), (32, 1)] {
        put(&mut crtc, offset, value);
    }
    crtc[36..].copy_from_slice(&mode);
    assert_eq!(ioctl(runtime, file, 0xa2, &mut crtc), Ok(0));
}
#[test]
fn enumeration_returns_linux_structures_and_virtual_mode() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    let mut resources = [0; 64];
    assert_eq!(ioctl(&mut runtime, file, 0xa0, &mut resources), Ok(0));
    assert_eq!(
        [
            get(&resources, 32),
            get(&resources, 36),
            get(&resources, 40),
            get(&resources, 44)
        ],
        [0, 1, 1, 1]
    );
    let mut ids = [0u32; 3];
    for (i, pointer) in [8, 16, 24].into_iter().enumerate() {
        put64(&mut resources, pointer, &mut ids[i] as *mut u32 as usize);
    }
    assert_eq!(ioctl(&mut runtime, file, 0xa0, &mut resources), Ok(0));
    assert_eq!(ids, [1, 3, 2]);
    let mut connector = [0; 80];
    put(&mut connector, 48, 3);
    assert_eq!(ioctl(&mut runtime, file, 0xa7, &mut connector), Ok(0));
    assert_eq!(get(&connector, 32), 1);
    assert_eq!(get(&connector, 52), 15);
    assert_eq!(get(&connector, 60), 1);
}
#[test]
fn dirtyfb_copies_only_validated_damage_from_shared_pages_without_alpha_copy_rpcs() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    let (handle, pitch, bytes) = buffer(&mut runtime, file);
    let framebuffer = fb(&mut runtime, file, handle, pitch);
    let source = drm::map(&mut runtime, 1, 0, bytes, 3, 1, file, handle as usize * LINUX_PAGE_SIZE).unwrap();
    modeset(&mut runtime, file, framebuffer);
    unsafe { std::ptr::write_bytes(source as *mut u8, 0x42, bytes); }
    runtime.damage.borrow_mut().clear();
    ALPHA_COPIES.with(|count| count.set(0));
    let mut clips = [[2u16, 3, 7, 5]];
    let mut dirty = [0; 24];
    put(&mut dirty, 0, framebuffer);
    put(&mut dirty, 12, clips.len() as u32);
    put64(&mut dirty, 16, clips.as_mut_ptr() as usize);
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Ok(0));
    assert_eq!(&*runtime.damage.borrow(), &[[2, 3, 5, 2]]);
    for y in 0..48 {
        for x in 0..64 {
            let expected = if (2..7).contains(&x) && (3..5).contains(&y) { 0x42 } else { 0 };
            assert_eq!(&runtime.framebuffer[y * 256 + x * 4..][..4], &[expected; 4]);
        }
    }
    ALPHA_COPIES.with(|count| assert_eq!(count.get(), 0));
    runtime.damage.borrow_mut().clear();
    clips[0] = [2, 3, 65, 5];
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Err(EINVAL));
    clips[0] = [2, 3, 2, 5];
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Ok(0));
    assert!(runtime.damage.borrow().is_empty());
}

#[test]
fn large_scanout_preserves_pitch_bounds_and_recovers_after_a_missing_page() {
    for (width, misalignment) in [(1920usize, 0), (1920, 4), (1919, 0)] {
        let height = 1080;
        let stride = width * 4;
        let size = height * stride;
        let mut r = runtime();
        r.graphics[0].width = width;
        r.graphics[0].height = height;
        r.graphics[0].framebuffer_bytes = size;
        r.framebuffer = vec![0xa5; size + 192].into_boxed_slice();
        let start = 64 + r.framebuffer.as_ptr().align_offset(64) + misalignment;
        r.display_offset = start;
        let file = open(&mut r);
        let (handle, pitch, bytes) = buffer(&mut r, file);
        assert_eq!(pitch, 7680);
        let id = fb(&mut r, file, handle, pitch);
        let source = drm::map(&mut r, 1, 0, bytes, 3, 1, file, handle as usize * LINUX_PAGE_SIZE).unwrap();
        let pixels = unsafe { std::slice::from_raw_parts_mut(source as *mut u8, bytes) };
        for (i, byte) in pixels.iter_mut().enumerate() {
            *byte = (i ^ (i >> 8) ^ (i >> 16)) as u8;
        }
        let expected: Vec<u8> = pixels.chunks_exact(pitch as usize)
            .flat_map(|row| row[..stride].iter().copied()).collect();
        modeset(&mut r, file, id);
        assert_eq!(r.page_calls, bytes / LINUX_PAGE_SIZE);
        assert!(r.framebuffer[start..start + size] == expected);

        r.damage.borrow_mut().clear();
        r.framebuffer.fill(0xa5);
        r.page_calls = 0;
        let mut clips = [[0u16, 16, width as u16, 1040]];
        let mut dirty = [0; 24];
        put(&mut dirty, 0, id);
        put(&mut dirty, 12, 1);
        put64(&mut dirty, 16, clips.as_mut_ptr() as usize);
        assert_eq!(ioctl(&mut r, file, 0xb1, &mut dirty), Ok(0));
        let span = 16 * stride..1040 * stride;
        assert!(r.framebuffer[start + span.start..start + span.end] == expected[span.clone()]);
        assert!(r.framebuffer[..start + span.start].iter().all(|&v| v == 0xa5));
        assert!(r.framebuffer[start + span.end..].iter().all(|&v| v == 0xa5));

        r.damage.borrow_mut().clear();
        r.page_calls = 0;
        r.page_fail_at = Some(513);
        put(&mut dirty, 12, 0);
        assert_eq!(ioctl(&mut r, file, 0xb1, &mut dirty), Err(EIO));
        assert_eq!(r.page_calls, 513);
        assert!(r.damage.borrow().is_empty());
        r.page_fail_at = None;
        assert_eq!(ioctl(&mut r, file, 0xb1, &mut dirty), Ok(0));
        assert!(r.framebuffer[start..start + size] == expected);
        assert!(r.framebuffer[..start].iter().chain(&r.framebuffer[start + size..]).all(|&v| v == 0xa5));
    }
}

#[cfg(target_arch = "x86_64")]
#[test]
fn packed_scanout_uses_the_render_directory_and_rejects_a_short_grant() {
    const PAGE: usize = LINUX_PAGE_SIZE;
    const COUNT: usize = 272; // Above the streaming threshold, in groups of 16.
    let mut r = runtime();
    r.graphics[0].width = PAGE / 4;
    r.graphics[0].height = COUNT;
    r.graphics[0].framebuffer_bytes = COUNT * PAGE;
    r.framebuffer = vec![0xa5; COUNT * PAGE + 128].into_boxed_slice();
    let start = 64 + r.framebuffer.as_ptr().align_offset(64);
    r.display_offset = start;
    let file = open(&mut r);
    let (handle, pitch, bytes) = buffer(&mut r, file);
    assert_eq!(bytes, COUNT * PAGE);
    let id = fb(&mut r, file, handle, pitch);
    let memory = r.poll_objects.drm_mut(file.resource).unwrap().buffers[&handle].view.memory;
    let pixels: Vec<u8> = (0..bytes).map(|i| (i / PAGE) as u8).collect();
    let mut counters = [0; 32];
    let observer = open(&mut r);
    modeset(&mut r, file, id);
    assert_eq!(ioctl(&mut r, observer, 0x60, &mut counters), Ok(0));
    assert_eq!(get(&counters, 24), 0);
    r.page_calls = 0;
    let sources = (0..COUNT).map(|i| pixels.as_ptr() as Word + (i * 13 % COUNT) * PAGE);
    r.poll_objects.memory_mut(memory).unwrap().granted = Some(sources.collect());
    modeset(&mut r, file, id);
    assert_eq!(r.page_calls, 0);
    assert_eq!(ioctl(&mut r, observer, 0x60, &mut counters), Ok(0));
    assert_eq!(get(&counters, 24), 1);
    for (i, page) in r.framebuffer[start..start + bytes].chunks_exact(PAGE).enumerate() {
        assert!(page.iter().all(|&v| v == (i * 13 % COUNT) as u8));
    }
    r.damage.borrow_mut().clear();
    r.poll_objects.memory_mut(memory).unwrap().granted.as_mut().unwrap().pop();
    let mut dirty = [0; 24];
    put(&mut dirty, 0, id);
    assert_eq!(ioctl(&mut r, file, 0xb1, &mut dirty), Err(EFAULT));
    assert_eq!(r.page_calls, 0);
    assert!(r.damage.borrow().is_empty());
    assert_eq!(ioctl(&mut r, observer, 0x60, &mut counters), Ok(0));
    assert_eq!(get(&counters, 24), 1);
}

#[cfg(target_arch = "x86_64")]
#[test]
fn packed_scanout_preserves_scattered_pages_and_retries_only_missing_backing() {
    const PAGES: usize = 275;
    let mut r = runtime();
    r.graphics[0].width = LINUX_PAGE_SIZE / 4;
    r.graphics[0].height = PAGES;
    let size = PAGES * LINUX_PAGE_SIZE;
    r.graphics[0].framebuffer_bytes = size;
    r.framebuffer = vec![0xa5; size + 192].into_boxed_slice();
    let start = 64 + r.framebuffer.as_ptr().align_offset(64);
    r.display_offset = start;
    let file = open(&mut r);
    let (handle, pitch, bytes) = buffer(&mut r, file);
    assert_eq!(bytes, size);
    let id = fb(&mut r, file, handle, pitch);
    let memory = r.poll_objects.drm_mut(file.resource).unwrap().buffers[&handle].view.memory;
    let source = drm::map(&mut r, 1, 0, bytes, 3, 1, file, handle as usize * LINUX_PAGE_SIZE).unwrap();
    let pixels = unsafe { std::slice::from_raw_parts_mut(source as *mut u8, bytes) };
    for (i, pixel) in pixels.iter_mut().enumerate() {
        *pixel = (i ^ (i >> 9) ^ (i >> 18)) as u8;
    }

    let mut expected = Vec::with_capacity(size);
    let holes = [0, 15, 16, 88, 257, 274];
    let pages = r.poll_objects.memory_mut(memory).unwrap().pages.get_mut();
    for i in 0..PAGES {
        // Missing entries use the fixture's ordinary identity mapping.
        // Resident pages include reversed runs and a repeated source.
        let physical = if holes.contains(&i) {
            i
        } else {
            let index = if i == 167 { 3 } else { PAGES - 1 - i };
            pages.insert(i, source + index * LINUX_PAGE_SIZE);
            index
        };
        let offset = physical * LINUX_PAGE_SIZE;
        expected.extend_from_slice(&pixels[offset..offset + LINUX_PAGE_SIZE]);
    }
    modeset(&mut r, file, id);
    assert_eq!(r.page_calls, holes.len());
    assert!(r.framebuffer[start..start + size] == expected);
    assert!(r.framebuffer[..start].iter().chain(&r.framebuffer[start + size..]).all(|&v| v == 0xa5));

    r.damage.borrow_mut().clear();
    r.page_calls = 0;
    r.page_fail_at = Some(holes.len());
    let mut dirty = [0; 24];
    put(&mut dirty, 0, id);
    assert_eq!(ioctl(&mut r, file, 0xb1, &mut dirty), Err(EIO));
    assert_eq!(r.page_calls, holes.len());
    assert!(r.damage.borrow().is_empty());
}

#[test]
fn separated_dirty_rectangles_do_not_copy_the_unchanged_space_between_them() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    let (handle, pitch, bytes) = buffer(&mut runtime, file);
    let framebuffer = fb(&mut runtime, file, handle, pitch);
    let source = drm::map(&mut runtime, 1, 0, bytes, 3, 1, file, handle as usize * LINUX_PAGE_SIZE).unwrap();
    modeset(&mut runtime, file, framebuffer);
    unsafe { std::ptr::write_bytes(source as *mut u8, 0x42, bytes); }
    runtime.framebuffer.fill(0);
    runtime.damage.borrow_mut().clear();
    let mut clips = [[0u16, 0, 1, 1], [63, 47, 64, 48]];
    let mut dirty = [0; 24];
    put(&mut dirty, 0, framebuffer);
    put(&mut dirty, 12, 2);
    put64(&mut dirty, 16, clips.as_mut_ptr() as usize);
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Ok(0));
    assert_eq!(runtime.framebuffer.iter().filter(|byte| **byte == 0x42).count(), 8);
    assert_eq!(&*runtime.damage.borrow(), &[[0, 0, 1, 1], [63, 47, 1, 1]]);
    runtime.framebuffer.fill(0);
    clips[1][2] = 65;
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Err(EINVAL));
    assert!(runtime.framebuffer.iter().all(|byte| *byte == 0), "validate the last clip before copying the first");
    for count in [8, 9, 256] {
        let mut batch = vec![[0u16; 4]; count];
        batch[0] = [0, 0, 1, 1];
        batch[count - 1] = [63, 47, 65, 48];
        put(&mut dirty, 12, count as u32);
        put64(&mut dirty, 16, batch.as_mut_ptr() as usize);
        assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Err(EINVAL));
        assert!(runtime.framebuffer.iter().all(|byte| *byte == 0));
        batch[count - 1][2] = 64;
        assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Ok(0));
        assert_eq!(runtime.framebuffer.iter().filter(|byte| **byte == 0x42).count(), 8);
        runtime.framebuffer.fill(0);
    }
    put(&mut dirty, 12, 0);
    runtime.page_calls = 0;
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Ok(0));
    assert_eq!(runtime.page_calls, bytes.div_ceil(LINUX_PAGE_SIZE));
}

#[cfg(feature = "syscall-scope")]
#[test]
fn drm_profile_counts_actual_copy_progress_on_success_page_fault_and_publish_error() {
    for failure in 0..3 {
        let mut runtime = runtime();
        let file = open(&mut runtime);
        let (handle, pitch, bytes) = buffer(&mut runtime, file);
        let framebuffer = fb(&mut runtime, file, handle, pitch);
        modeset(&mut runtime, file, framebuffer);
        runtime.page_calls = 0;
        runtime.page_fail_at = if failure == 1 { Some(2) } else { None };
        runtime.damage_error = failure == 2;
        runtime.syscall_scope.command(1, b"nscope.time", || Some(0)).unwrap();
        let mut dirty = [0; 24];
        put(&mut dirty, 0, framebuffer);
        let expected = if failure == 0 { Ok(0) } else { Err(EIO) };
        assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), expected);
        let quantities = *runtime.syscall_scope.graphics_totals();
        assert_eq!((quantities.regions, quantities.full_regions, quantities.pixels), (1, 1, 64 * 48));
        assert_eq!(quantities.page_queries, runtime.page_calls as u64);
        if failure == 1 {
            assert_eq!((quantities.copied_bytes, quantities.publishes, quantities.publish_errors), (4096, 0, 0));
        } else {
            assert_eq!((quantities.copied_bytes, quantities.publishes), (bytes as u64, 1));
            assert_eq!(quantities.publish_errors, u64::from(failure == 2));
        }
        assert!(!quantities.overflow);
        let phases = runtime.syscall_scope.io_totals().unwrap();
        assert_eq!(phases[scope_controller::IoPhase::DrmCopy as usize].calls, 1);
        assert_eq!(phases[scope_controller::IoPhase::DrmSurface as usize].calls, 1);
        assert_eq!(phases[scope_controller::IoPhase::DrmPublish as usize].calls,
            u64::from(failure != 1));
    }
}

#[cfg(feature = "syscall-scope")]
#[test]
fn drm_profile_keeps_separate_small_clips_and_rejects_bad_damage_before_counting_copy() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    let (handle, pitch, _) = buffer(&mut runtime, file);
    let framebuffer = fb(&mut runtime, file, handle, pitch);
    modeset(&mut runtime, file, framebuffer);
    runtime.page_calls = 0;
    runtime.syscall_scope.command(1, b"nscope.time", || Some(0)).unwrap();
    let mut clips = [[0u16, 0, 1, 1], [63, 47, 64, 48]];
    let mut dirty = [0; 24];
    put(&mut dirty, 0, framebuffer);
    put(&mut dirty, 12, 2);
    put64(&mut dirty, 16, clips.as_mut_ptr() as usize);
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Ok(0));
    let expected = *runtime.syscall_scope.graphics_totals();
    assert_eq!((expected.regions, expected.full_regions, expected.pixels), (2, 0, 2));
    assert_eq!((expected.copied_bytes, expected.page_queries, expected.publishes), (8, 2, 1));
    clips[1][2] = 65;
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Err(EINVAL));
    assert_eq!(*runtime.syscall_scope.graphics_totals(), expected);
    assert_eq!(runtime.syscall_scope.io_totals().unwrap()[scope_controller::IoPhase::DrmClips as usize].calls, 2);
    runtime.syscall_scope.command(1, b"nscope.stop", || Some(runtime.scope_tick.get() + 1)).unwrap();
    put(&mut dirty, 12, 0);
    assert_eq!(ioctl(&mut runtime, file, 0xb1, &mut dirty), Ok(0));
    assert_eq!(*runtime.syscall_scope.graphics_totals(), expected);
}
#[test]
fn object_properties_return_an_empty_list_only_for_existing_object_types() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    let mut properties = [0; 32];
    for (id, kind) in [(1, 0xcccccccc), (2, 0xe0e0e0e0), (3, 0xc0c0c0c0)] {
        put(&mut properties, 16, 1);
        put(&mut properties, 20, id);
        put(&mut properties, 24, kind);
        assert_eq!(ioctl(&mut runtime, file, 0xb9, &mut properties), Ok(0));
        assert_eq!(get(&properties, 16), 0);
    }
    put(&mut properties, 20, 1);
    assert_eq!(ioctl(&mut runtime, file, 0xb9, &mut properties), Err(ENOENT));
    put(&mut properties, 20, 99);
    assert_eq!(ioctl(&mut runtime, file, 0xb9, &mut properties), Err(ENOENT));
}
#[test]
fn dumb_buffers_map_present_and_emit_complete_events_without_consuming_faulted_reads() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    let (handle, pitch, bytes) = buffer(&mut runtime, file);
    assert_eq!((pitch, bytes), (256, 12288));
    let mut mapping = [0; 16];
    put(&mut mapping, 0, handle);
    assert_eq!(ioctl(&mut runtime, file, 0xb3, &mut mapping), Ok(0));
    let offset = u64::from_le_bytes(mapping[8..].try_into().unwrap()) as usize;
    let source = drm::map(&mut runtime, 1, 0, bytes, 3, 1, file, offset).unwrap();
    unsafe {
        std::ptr::write_bytes(source as *mut u8, 0x42, bytes);
    }
    let framebuffer = fb(&mut runtime, file, handle, pitch);
    modeset(&mut runtime, file, framebuffer);
    assert!(runtime.framebuffer.iter().all(|byte| *byte == 0x42));
    let mut flip = [0; 24];
    put(&mut flip, 0, 1);
    put(&mut flip, 4, framebuffer);
    put(&mut flip, 8, 1);
    put64(&mut flip, 16, 0x12345678);
    assert_eq!(ioctl(&mut runtime, file, 0xb0, &mut flip), Ok(0));
    assert!(drm::ready(&runtime, file.resource));
    assert_eq!(drm::read(&mut runtime, 1, file, 0, 32), Err(EFAULT));
    assert!(drm::ready(&runtime, file.resource));
    let mut event = [0; 32];
    assert_eq!(
        drm::read(&mut runtime, 1, file, event.as_mut_ptr() as usize, 32),
        Ok(32)
    );
    assert_eq!(
        [
            get(&event, 0),
            get(&event, 4),
            get(&event, 8),
            get(&event, 16),
            get(&event, 20),
            get(&event, 28)
        ],
        [2, 32, 0x12345678, 123, 456789, 1]
    );
    assert!(!drm::ready(&runtime, file.resource));
}
#[test]
fn flip_completion_samples_the_clock_after_publication() {
    for sample in [Ok(124_000_005), Err(EIO)] {
        let mut r = runtime();
        let file = open(&mut r);
        let (handle, pitch, _) = buffer(&mut r, file);
        let framebuffer = fb(&mut r, file, handle, pitch);
        modeset(&mut r, file, framebuffer);
        r.damage.borrow_mut().clear();
        r.monotonic_ticks = 123_999_960;
        r.clock_after_damage = Some(sample);

        let mut flip = [0; 24];
        put(&mut flip, 0, 1);
        put(&mut flip, 4, framebuffer);
        put(&mut flip, 8, 1);
        r.readiness_changes = 0;
        assert_eq!(ioctl(&mut r, file, 0xb0, &mut flip), Ok(0));
        assert_eq!(r.damage.borrow().len(), 1);
        assert_eq!(r.readiness_changes, state::readiness::object_readable(file.resource));
        let mut event = [0; 32];
        assert_eq!(drm::read(&mut r, 1, file, event.as_mut_ptr() as Word, 32), Ok(32));
        let stamp = (get(&event, 16), get(&event, 20), get(&event, 24));
        // The copy crosses a refresh boundary. A clock error after
        // publication must still deliver one event with the last sample.
        let expected = if sample.is_ok() { (124, 5, 7440) } else { (123, 999_960, 7439) };
        assert_eq!(stamp, expected);
        assert!(!drm::ready(&r, file.resource));
    }
}

#[test]
fn gem_close_retains_framebuffer_but_forbids_new_mapping_and_releases_after_rmfb() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    let (handle, pitch, _) = buffer(&mut runtime, file);
    let framebuffer = fb(&mut runtime, file, handle, pitch);
    let mut close = [0; 8];
    put(&mut close, 0, handle);
    assert_eq!(ioctl(&mut runtime, file, 0x09, &mut close), Ok(0));
    assert_eq!(
        drm::map(&mut runtime, 1, 0, 4096, 3, 1, file, handle as usize * 4096),
        Err(EINVAL)
    );
    let mut remove = framebuffer.to_le_bytes();
    assert_eq!(ioctl(&mut runtime, file, 0xaf, &mut remove), Ok(0));
    assert_eq!(runtime.poll_objects.iter().count(), 1);
}
#[test]
fn master_is_exclusive_and_dup_keeps_description_alive() {
    let mut runtime = runtime();
    let first = open(&mut runtime);
    let second = open(&mut runtime);
    assert_eq!(ioctl(&mut runtime, second, 0x1e, &mut []), Err(EBUSY));
    assert_eq!(ioctl(&mut runtime, second, 0x1f, &mut []), Err(EACCES));
    drm::release(&mut runtime, first);
    assert!(runtime.poll_objects.get(first.resource).is_some());
    runtime.files[0] = LinuxFile::EMPTY;
    drm::release(&mut runtime, first);
    assert!(runtime.poll_objects.get(first.resource).is_none());
    assert_eq!(ioctl(&mut runtime, second, 0x1e, &mut []), Ok(0));
}

#[test]
fn getfb_creates_fresh_handles_after_the_original_is_closed() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    let (handle, pitch, _) = buffer(&mut runtime, file);
    let framebuffer = fb(&mut runtime, file, handle, pitch);
    let mut close = [0; 8];
    put(&mut close, 0, handle);
    assert_eq!(ioctl(&mut runtime, file, 0x09, &mut close), Ok(0));
    let mut info = [0; 28];
    put(&mut info, 0, framebuffer);
    assert_eq!(ioctl(&mut runtime, file, 0xad, &mut info), Ok(0));
    let first = get(&info, 24);
    assert_ne!(first, handle);
    assert_eq!(ioctl(&mut runtime, file, 0xad, &mut info), Ok(0));
    let second = get(&info, 24);
    assert_ne!(second, first);
    let data = match runtime.poll_objects.get(file.resource).unwrap() {
        poll_objects::Object::Drm(device) => device,
        _ => panic!("not a DRM description"),
    };
    assert_eq!(data.buffers[&first].view, data.buffers[&second].view);
    assert!(drm::map(&mut runtime, 1, 0, 4096, 3, 1, file, first as usize * 4096).is_ok());
}
#[test]
fn unsupported_capabilities_invalid_encodings_and_limits_are_explicit() {
    let mut runtime = runtime();
    let file = open(&mut runtime);
    // DUMB_PREFER_SHADOW is a supported query. The mapped buffer is regular RAM.
    for (cap, expected) in [(1, 1), (3, 24), (4, 0), (5, 3), (6, 1), (7, 1), (0x10, 0), (0x15, 0)] {
        let mut data = [0; 16];
        put64(&mut data, 0, cap);
        put64(&mut data, 8, usize::MAX);
        assert_eq!(ioctl(&mut runtime, file, 0x0c, &mut data), Ok(0));
        let value = u64::from_le_bytes(data[8..].try_into().unwrap());
        assert_eq!(value, expected, "DRM capability {cap:#x}");
    }
    for cursor in [8, 9] {
        let mut data = [0; 16];
        put64(&mut data, 0, cursor);
        assert_eq!(ioctl(&mut runtime, file, 0x0c, &mut data), Ok(0));
        assert_eq!(get(&data, 8), 64);
    }
    let mut cap = [0; 16];
    put64(&mut cap, 0, 4);
    put64(&mut cap, 8, 1);
    assert_eq!(ioctl(&mut runtime, file, 0x0d, &mut cap), Err(EOPNOTSUPP));
    assert_eq!(drm::ioctl(&mut runtime, 1, file, 0x64b2, 0, LINUX_O_CLOEXEC), Err(ENOTTY));
    let mut data = [0; 32];
    put(&mut data, 0, u32::MAX);
    put(&mut data, 4, u32::MAX);
    put(&mut data, 8, 32);
    assert_eq!(ioctl(&mut runtime, file, 0xb2, &mut data), Err(EINVAL));
    assert_eq!(runtime.poll_objects.iter().count(), 1);
    for _ in 0..poll_objects::drm::BUFFER_LIMIT {
        buffer(&mut runtime, file);
    }
    put(&mut data, 0, 48);
    put(&mut data, 4, 64);
    assert_eq!(ioctl(&mut runtime, file, 0xb2, &mut data), Err(ENOMEM));
}

#[test]
fn prime_reimport_keeps_a_range_alive_and_returns_a_local_handle() {
    let mut r = runtime();
    let receiver = open(&mut r);
    let donor = open(&mut r);
    let (handle, pitch, bytes) = buffer(&mut r, donor);
    let (occupied, _, _) = buffer(&mut r, receiver);
    let mut request = [0; 12];
    put(&mut request, 0, handle);
    put(&mut request, 4, (LINUX_O_RDWR | LINUX_O_CLOEXEC) as u32);
    ioctl(&mut r, donor, 0x2d, &mut request).unwrap();
    let fd = get(&request, 8) as Word;
    let view = dma_buf::view(&r, r.files[fd]).unwrap();
    assert_eq!((view.offset, view.bytes, view.writable), (0, bytes, true));
    r.files[1] = LinuxFile::EMPTY;
    drm::release(&mut r, donor);
    assert!(r.poll_objects.get(view.memory).is_some());
    put(&mut request, 4, 0);
    ioctl(&mut r, receiver, 0x2e, &mut request).unwrap();
    let imported = get(&request, 0);
    assert_ne!(imported, occupied);
    put(&mut request, 0, 0);
    ioctl(&mut r, receiver, 0x2e, &mut request).unwrap();
    assert_eq!(get(&request, 0), imported);
    descriptors::close_linux_fd(&mut r, 1, fd).unwrap();
    let framebuffer = fb(&mut r, receiver, imported, pitch);
    ioctl(&mut r, receiver, 0xb4, &mut imported.to_le_bytes()).unwrap();
    assert!(r.poll_objects.get(view.memory).is_some());
    ioctl(&mut r, receiver, 0xaf, &mut framebuffer.to_le_bytes()).unwrap();
    assert!(r.poll_objects.get(view.memory).is_none());
}

#[test]
fn prime_readonly_reimport_cannot_recover_write_access() {
    let mut r = runtime();
    let file = open(&mut r);
    let (handle, _, bytes) = buffer(&mut r, file);
    let mut request = [0; 12];
    put(&mut request, 0, handle);
    put(&mut request, 4, 1);
    assert_eq!(ioctl(&mut r, file, 0x2d, &mut request), Err(EINVAL));
    put(&mut request, 4, 0);
    ioctl(&mut r, file, 0x2d, &mut request).unwrap();
    ioctl(&mut r, file, 0x2e, &mut request).unwrap();
    let alias = get(&request, 0);
    assert_ne!(alias, handle);
    let token = alias as usize * LINUX_PAGE_SIZE;
    assert_eq!(drm::map(&mut r, 1, 0, bytes, 3, 1, file, token), Err(EACCES));
    assert!(drm::map(&mut r, 1, 0, bytes, 1, 1, file, token).is_ok());
    put(&mut request, 4, LINUX_O_RDWR as u32);
    assert_eq!(ioctl(&mut r, file, 0x2d, &mut request), Err(EACCES));
    assert_eq!(ioctl(&mut r, file, 0x2e, &mut request), Err(EINVAL));
    put(&mut request, 4, 0);
    put(&mut request, 8, 0);
    assert_eq!(ioctl(&mut r, file, 0x2e, &mut request), Err(EBADF));
}

#[test]
fn addfb2_rejects_out_of_view_pixels_and_wrapped_geometry() {
    let mut r = runtime();
    let file = open(&mut r);
    let (handle, pitch, _) = buffer(&mut r, file);
    let mut data = [0; 104];
    for (offset, value) in [(4, 64), (8, 48), (12, u32::from_le_bytes(*b"XR24")),
                            (20, handle), (36, pitch)] {
        put(&mut data, offset, value);
    }
    for (offset, value) in [(4, 0), (8, 0), (4, u32::MAX), (8, u32::MAX),
                            (36, 252), (36, 257), (52, 4), (52, u32::MAX), (56, 1)] {
        let mut invalid = data;
        put(&mut invalid, offset, value);
        assert_eq!(ioctl(&mut r, file, 0xb8, &mut invalid), Err(EINVAL));
    }
    put(&mut data, 8, 47);
    put(&mut data, 52, pitch);
    assert_eq!(ioctl(&mut r, file, 0xb8, &mut data), Ok(0));
}

#[path = "linux-drm-cursor.rs"]
mod cursor;
#[path = "linux-drm-legacy.rs"]
mod legacy;
#[path = "linux-drm-atomic.rs"]
mod atomic;

#[path = "linux-drm-sequence.rs"]
mod sequence;

#[path = "../../nanami/servers/apps/alter/shared/src/personality/freebsd/drm.rs"]
mod freebsd_drm;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/freebsd/pci.rs"]
mod freebsd_pci;
