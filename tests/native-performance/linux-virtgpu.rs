//! Exercise Alter's VirtGPU ABI independently of the renderer implementation.
use super::*;
use poll_objects::{drm::Device, virtgpu::MAX_COMMAND, Object};

const REGISTER: Word = 0x40104e70;
const RECEIVE: Word = 0x80304e71;
const NATIVE_RECEIVE: Word = 0x80304e75;
const COMPLETE: Word = 0x40104e72;
const TRANSFER_NEXT: Word = 0xc0304e73;
const CONTEXT: Word = 0xc010644b;
const EXEC: Word = 0xc0406442;
const BLOB: Word = 0xc030644a;

fn call(r: &mut Runtime, fd: Word, request: Word, arg: &mut [u64]) -> Result<Option<Word>, i32> {
    call_for(r, 1, fd, request, arg)
}

fn call_for(r: &mut Runtime, pid: Word, fd: Word, request: Word, arg: &mut [u64]) -> Result<Option<Word>, i32> {
    let ctx = LinuxSyscallContext {
        number: 16,
        args: [fd, request, arg.as_mut_ptr() as Word, 0, 0, 0],
    };
    virtgpu::ioctl(r, pid, ctx)
}

fn register(r: &mut Runtime, abi: u64) -> (Word, Word) {
    assert!(virtgpu::registered(r, 1).is_none());
    let worker = eventfd::allocate(
        r,
        1,
        LinuxFileKind::Drm,
        Object::Drm(Device::new(1, true)),
        0,
    )
    .unwrap();
    let mut caps = [abi, 8 | ((MAX_COMMAND as u64) << 32), 0x8877];
    assert_eq!(call(r, worker, REGISTER, &mut caps), Ok(Some(0)));
    assert_eq!(call(r, worker, REGISTER, &mut caps), Err(EACCES));
    let client = virtgpu::open(r, 1, 0).unwrap();
    assert_eq!(call(r, client, REGISTER, &mut caps), Err(EACCES));
    let mut result = 0u64;
    let mut query = [4, (&raw mut result) as u64, 8];
    assert_eq!(call(r, client, 0xc0186449, &mut query), Ok(Some(0)));
    assert_eq!(result, 0x8877);
    let mut query = [0x4e4e424c, (&raw mut result) as u64];
    assert_eq!(call(r, client, 0xc0106443, &mut query), Err(EINVAL));
    assert_eq!(result, 0x8877);
    (worker, client)
}

fn setup(r: &mut Runtime) -> (Word, Word) {
    setup_abi(r, 1)
}

fn setup_abi(r: &mut Runtime, abi: u64) -> (Word, Word) {
    let (worker, client) = register(r, abi);
    let params = [1u64, 4, 2, 64, 3, 0];
    let mut args = [3, params.as_ptr() as u64];
    assert_eq!(call(r, client, CONTEXT, &mut args), Ok(None));
    assert_eq!(call(r, client, CONTEXT, &mut args), Err(EBUSY));
    let mut request = [0; 6];
    call(r, worker, RECEIVE, &mut request).unwrap();
    assert_eq!(request[3] as u32, 1);
    assert_eq!(call(r, worker, COMPLETE, &mut [request[0], 0]), Ok(Some(0)));
    assert_eq!(call(r, worker, COMPLETE, &mut [request[0], 0]), Err(ENOENT));
    wake_readiness_waiters(r, READY_DRM_SYNC);
    assert!(r.readiness_waiters.gpu.is_empty());
    (worker, client)
}

#[test]
fn control_submission_is_snapshotted_and_fence_requires_the_correct_completion() {
    let mut r = runtime();
    let (worker, client) = setup(&mut r);
    let mut bytes = [0xaabbccdd_u64];
    let mut submit = [6 | (8u64 << 32), bytes.as_ptr() as u64, 0, 0, 64, 0, 0, 0];
    assert_eq!(call(&mut r, client, EXEC, &mut submit), Err(EINVAL));
    submit[4] = 3;
    assert_eq!(call(&mut r, client, EXEC, &mut submit), Ok(Some(0)));
    let fd = (submit[3] >> 32) as Word;
    let file = r.files[fd];
    assert!(file.kind == LinuxFileKind::DrmFence);
    bytes.fill(0);
    let mut request = [0; 7];
    call(&mut r, worker, RECEIVE, &mut request).unwrap();
    assert_eq!(
        (request[3] as u32, request[5] as u32, request[6]),
        (3, 3, 0xaabbccdd)
    );
    assert_eq!(
        call(&mut r, worker, COMPLETE, &mut [request[0] + 1, 0]),
        Err(ENOENT)
    );
    assert_eq!(
        readiness::fd_readiness(&mut r, 1, fd, file, LINUX_POLLIN, &mut false),
        Ok(0)
    );
    call(&mut r, worker, COMPLETE, &mut [request[0], 0]).unwrap();
    let state = readiness::fd_readiness(&mut r, 1, fd, file, LINUX_POLLIN, &mut false).unwrap();
    assert_ne!(state & LINUX_POLLIN, 0);
}

#[test]
fn worker_loss_retires_active_fences_and_queued_blob_waiters() {
    let mut r = runtime();
    let (worker, client) = setup(&mut r);
    let mut submit = [6, 0, 0, 0, 0, 0, 0, 0];
    call(&mut r, client, EXEC, &mut submit).unwrap();
    let fd = (submit[3] >> 32) as Word;
    let fence = r.files[fd];
    call(&mut r, worker, RECEIVE, &mut [0; 6]).unwrap();
    let mut create = [2 | (1 << 32), 0, 4096, 0, 0, 0];
    assert_eq!(call(&mut r, client, BLOB, &mut create), Ok(None));
    r.poll_objects.remove(r.files[worker].resource);
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(EIO as isize)));
    assert_eq!(
        readiness::fd_readiness(&mut r, 1, fd, fence, LINUX_POLLIN, &mut false),
        Ok(LINUX_POLLERR)
    );
    assert_eq!(call(&mut r, client, EXEC, &mut submit), Err(EIO));
}

#[test]
fn blob_import_rejects_unsealed_or_undersized_memory() {
    for sealed in [false, true] {
        let mut r = runtime();
        let (worker, client) = setup(&mut r);
        let fd = memfd::create(&mut r, 1, c"blob".as_ptr() as Word, 2).unwrap();
        let file = r.files[fd];
        memfd::truncate(&mut r, file, 4096).unwrap();
        if sealed {
            memfd::seals(&mut r, file, Some(2)).unwrap();
        }
        let mut create = [2 | (1 << 32), 0, if sealed { 8192 } else { 4096 }, 0, 0, 0];
        assert_eq!(call(&mut r, client, BLOB, &mut create), Ok(None));
        let mut request = [0; 6];
        call(&mut r, worker, RECEIVE, &mut request).unwrap();
        call(
            &mut r,
            worker,
            COMPLETE,
            &mut [request[0], (fd as u64) << 32],
        )
        .unwrap();
        wake_readiness_waiters(&mut r, READY_DRM_SYNC);
        RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(EINVAL as isize)));
        assert_eq!(create[1], 0);
    }
}

#[test]
fn only_v2_retires_unfenced_submissions_on_next_receive() {
    for abi in [1, 2] {
        let mut r = runtime();
        let (worker, client) = setup_abi(&mut r, abi);
        let mut request = [0; 6];
        r.readiness_changes = 0;
        call(&mut r, client, EXEC, &mut [0; 8]).unwrap();
        assert_ne!(r.readiness_changes & READY_OBJECT, 0);
        r.readiness_changes = 0;
        call(&mut r, client, EXEC, &mut [0; 8]).unwrap();
        assert_eq!(r.readiness_changes, 0);
        call(&mut r, worker, RECEIVE, &mut request).unwrap();
        let previous = request[0];
        call(&mut r, worker, RECEIVE, &mut request).unwrap();
        let late = call(&mut r, worker, COMPLETE, &mut [previous, 0]);
        assert_eq!(late, if abi == 1 { Ok(Some(0)) } else { Err(ENOENT) });
        assert_eq!(r.readiness_changes, 0);
        call(&mut r, worker, COMPLETE, &mut [request[0], 1]).unwrap();
        assert_eq!(call(&mut r, client, EXEC, &mut [0; 8]), Err(EIO));
    }
}

#[test]
fn renderer_fence_wakes_queued_display_without_parked_ioctl_callers() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 2);
    let mut submit = [2, 0, 0, 0, 0, 0, 0, 0];
    call(&mut r, client, EXEC, &mut submit).unwrap();
    let mut request = [0; 6];
    call(&mut r, worker, RECEIVE, &mut request).unwrap();
    let card = r.poll_objects.insert(poll_objects::Object::Drm(
        poll_objects::drm::Device::new(1, true)
    )).unwrap();
    r.poll_objects.drm_commits.push_back(card);
    assert!(r.readiness_waiters.drm_sync.is_empty());
    r.readiness_changes = 0;
    call(&mut r, worker, COMPLETE, &mut [request[0], 0]).unwrap();
    assert_ne!(r.readiness_changes & READY_DRM_SYNC, 0);
    assert_ne!(r.readiness_changes & READY_OBJECT, 0);
}

#[test]
fn v2_fence_callback_can_arrive_after_another_request() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 2);
    let mut request = [0; 6];
    let mut submit = [2, 0, 0, 0, 0, 0, 0, 0];
    call(&mut r, client, EXEC, &mut submit).unwrap();
    let fd = (submit[3] >> 32) as Word;
    let file = r.files[fd];
    call(&mut r, worker, RECEIVE, &mut request).unwrap();
    let token = request[0];
    call(&mut r, client, EXEC, &mut [0; 8]).unwrap();
    call(&mut r, worker, RECEIVE, &mut request).unwrap();
    assert_eq!(
        readiness::fd_readiness(&mut r, 1, fd, file, LINUX_POLLIN, &mut false),
        Ok(0)
    );
    call(&mut r, worker, COMPLETE, &mut [token, 0]).unwrap();
    assert_eq!(
        readiness::fd_readiness(&mut r, 1, fd, file, LINUX_POLLIN, &mut false),
        Ok(LINUX_POLLIN | LINUX_POLLRDNORM)
    );
    assert_eq!(call(&mut r, worker, RECEIVE, &mut request), Err(EAGAIN));
    assert_eq!(
        call(&mut r, worker, COMPLETE, &mut [request[0], 0]),
        Err(ENOENT)
    );
}

#[test]
fn native_venus_negotiates_only_complete_explicit_extension_masks() {
    use nanami_uapi::alter::venus as wire;
    use virtgpu::native::control;
    let (mut r, _, _) = native_worker();
    assert_eq!(control(&mut r, 42, 1, wire::ATTACH, 4, 0), Err(EINVAL));
    let bytes = wire::EXTENSION_BYTES;
    let at = wire::CONTROL_OFFSET;
    r.scratch[at..at + bytes].fill(0xff);
    control(&mut r, 42, 1, wire::ATTACH, bytes, 0).unwrap();
    assert_eq!(&r.scratch[at..at + bytes], &[0; wire::EXTENSION_BYTES]);

    for (valid, size) in [(true, bytes), (true, bytes - 1), (false, bytes)] {
        let (mut r, _, _) = graphics_worker_caps(false, valid, size);
        control(&mut r, 42, 1, wire::ATTACH, bytes, 0).unwrap();
        let mut expected = [0u8; wire::EXTENSION_BYTES];
        if valid && size == bytes {
            expected[0] = 1;
            expected[159 / 8] = 0x80;
        }
        assert_eq!(&r.scratch[at..at + bytes], &expected);
    }
}

#[test]
fn native_venus_requires_the_launch_owner_sealed_blob_and_one_live_submission() {
    use nanami_uapi::alter::venus as wire;
    use virtgpu::native::control;

    let (mut r, worker, _) = native_worker();
    const NATIVE_ALIVE: Word = 0x4e74;
    assert_eq!(call(&mut r, worker, NATIVE_ALIVE, &mut []), Err(EACCES));
    let (cmd, reply) = control(&mut r, 42, 1, wire::ATTACH, 0, 0).unwrap();
    assert_eq!(call(&mut r, worker, NATIVE_ALIVE, &mut []), Ok(Some(0)));
    GPU_LAUNCHER.set(0);
    let gone = call(&mut r, worker, NATIVE_ALIVE, &mut []);
    GPU_LAUNCHER.set(42);
    assert_eq!(gone, Err(ESRCH));
    assert!(cmd != 0 && reply != 0 && cmd != reply);
    assert_eq!(control(&mut r, 42, 1, wire::ATTACH, 0, 0), Err(EACCES));
    for (n, seq) in [(0, 1), (1, 1), (4096, 1), (8, 0), (8, 2)] {
        assert_eq!(control(&mut r, 42, 1, wire::SUBMIT, n, seq), Err(EINVAL));
    }
    r.scratch[8..16].copy_from_slice(&1234u64.to_le_bytes());
    control(&mut r, 42, 1, wire::SUBMIT, 8, 1).unwrap();
    r.scratch[8] = 0;
    assert_eq!(control(&mut r, 42, 1, wire::SUBMIT, 8, 2), Err(EACCES));
    assert_eq!(call(&mut r, worker, COMPLETE, &mut [1, 0]), Err(ENOENT));
    let mut message = [0; 7];
    call(&mut r, worker, RECEIVE, &mut message).unwrap();
    assert_eq!((message[0], message[6]), (1, 1234));
    assert_eq!(call(&mut r, worker, COMPLETE, &mut [2, 0]), Err(ENOENT));
    call(&mut r, worker, COMPLETE, &mut [1, 0]).unwrap();
    assert_eq!(r.scratch[..8], 2u64.to_le_bytes());
    assert_eq!(call(&mut r, worker, COMPLETE, &mut [1, 0]), Err(ENOENT));
    assert_eq!(control(&mut r, 42, 1, wire::SUBMIT, 8, 1), Err(EINVAL));
    let allocation = memfd::create(&mut r, 1, c"gpu".as_ptr() as usize, 2).unwrap();
    let allocation_file = r.linux_file(1, allocation).unwrap();
    memfd::truncate(&mut r, allocation_file, 8192).unwrap();
    memfd::seals(&mut r, allocation_file, Some(2)).unwrap();
    for n in [0, 1, 4095, 4097, (wire::MAX_EXPORT_PAGES + 1) * 4096] {
        assert_eq!(control(&mut r, 42, 1, wire::EXPORT, n, 2), Err(EINVAL));
    }
    r.scratch[8..16].fill(0);
    assert_eq!(control(&mut r, 42, 1, wire::EXPORT, 8192, 2), Err(EINVAL));
    r.scratch[8..16].copy_from_slice(&55u64.to_le_bytes());
    control(&mut r, 42, 1, wire::EXPORT, 8192, 2).unwrap();
    call(&mut r, worker, RECEIVE, &mut message).unwrap();
    assert_eq!(&message[..3], &[2, 55, 8192]);
    assert_eq!(message[4] as u32, 2);
    call(
        &mut r,
        worker,
        COMPLETE,
        &mut [2, (allocation as u64) << 32],
    )
    .unwrap();
    assert_eq!(r.scratch[..8], 4u64.to_le_bytes());
    for i in 0..2 {
        let page = memfd::page(&r, allocation_file.resource, i).unwrap();
        assert_eq!(r.scratch[i * 8 + 8..i * 8 + 16], page.to_le_bytes());
    }
    control(&mut r, 42, 1, wire::CLOSE, 0, 0).unwrap();
    assert_eq!(control(&mut r, 42, 1, wire::SUBMIT, 8, 2), Err(EACCES));
}

#[test]
fn native_receive_delivers_one_queued_or_parked_command_before_timeout() {
    use nanami_uapi::alter::venus as wire;
    use virtgpu::native::control;
    let (mut r, worker, _) = native_worker();
    let mut msg = [0u64; 7];
    // The worker can start waiting before its launcher finishes ATTACH.
    assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Ok(None));
    control(&mut r, 42, 1, wire::ATTACH, 0, 0).unwrap();
    let deadline = r.clock_deadline.unwrap();
    r.monotonic_ticks = deadline - 1;
    wake_readiness_waiters(&mut r, READY_TIMER | READY_DRM_SYNC);
    assert_eq!(r.readiness_waiters.drm_sync.len(), 1);
    r.scratch[8..16].copy_from_slice(&0x1234u64.to_le_bytes());
    control(&mut r, 42, 1, wire::SUBMIT, 8, 1).unwrap();
    assert_ne!(r.readiness_changes & READY_DRM_SYNC, 0);
    r.scratch[8] = 0;
    r.monotonic_ticks = deadline;
    wake_readiness_waiters(&mut r, READY_TIMER | READY_DRM_SYNC);
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, 0));
    assert_eq!((msg[0], msg[6]), (1, 0x1234));
    assert!(r.readiness_waiters.drm_sync.is_empty());
    assert_eq!(call(&mut r, worker, RECEIVE, &mut msg), Err(EAGAIN));
    call(&mut r, worker, COMPLETE, &mut [1, 0]).unwrap();
    control(&mut r, 42, 1, wire::SUBMIT, 8, 2).unwrap();
    assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Ok(Some(0)));
    assert_eq!((msg[0], msg[6]), (2, 0x1200));
    call(&mut r, worker, COMPLETE, &mut [2, 0]).unwrap();
    assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Ok(None));
    r.monotonic_ticks = r.clock_deadline.unwrap();
    wake_readiness_waiters(&mut r, READY_TIMER);
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(ETIMEDOUT as isize)));
    assert!(r.readiness_waiters.drm_sync.is_empty());
    control(&mut r, 42, 1, wire::CLOSE, 0, 0).unwrap();
    assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Ok(Some(0)));
    assert_eq!(msg[3] as u32, poll_objects::virtgpu::CLOSE);
    assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Err(EIO));
}

#[test]
fn native_receive_reuses_earlier_live_alarm_across_a_burst() {
    use nanami_uapi::alter::venus as wire;
    use virtgpu::native::control;
    let (mut r, worker, _) = native_worker();
    control(&mut r, 42, 1, wire::ATTACH, 0, 0).unwrap();
    let mut msg = [0u64; 7];
    r.arms.clear();
    for sequence in 1..=128 {
        r.monotonic_ticks += 1;
        assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Ok(None));
        control(&mut r, 42, 1, wire::SUBMIT, 8, sequence).unwrap();
        wake_readiness_waiters(&mut r, READY_DRM_SYNC);
        assert_eq!(msg[0], sequence as u64);
        assert_eq!(call(&mut r, worker, COMPLETE, &mut [msg[0], 0]), Ok(Some(0)));
    }
    assert_eq!(r.arms.len(), 1);
    let first = r.clock_deadline.unwrap();
    r.monotonic_ticks = first;
    assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Ok(None));
    assert_eq!(r.arms.len(), 2);
    assert!(r.clock_deadline.unwrap() > first);
    wake_readiness_waiters(&mut r, READY_TIMER);
    assert_eq!(r.readiness_waiters.drm_sync.len(), 1);
    r.monotonic_ticks = r.clock_deadline.unwrap();
    wake_readiness_waiters(&mut r, READY_TIMER);
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(ETIMEDOUT as isize)));
}

#[test]
fn native_receive_is_private_and_cannot_follow_a_reused_fd() {
    let mut msg = [0u64; 7];
    let mut r = runtime();
    let (worker, client) = register(&mut r, 2);
    for fd in [worker, client] {
        assert_eq!(call(&mut r, fd, NATIVE_RECEIVE, &mut msg), Err(EACCES));
    }
    let (mut r, worker, _) = graphics_worker(true);
    assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Err(EACCES));
    let (mut r, worker, _) = native_worker();
    assert_eq!(call(&mut r, worker, NATIVE_RECEIVE, &mut msg), Ok(None));
    close_linux_fd(&mut r, 1, worker).unwrap();
    let (other, _) = register(&mut r, 2);
    assert_eq!(other, worker);
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(EIO as isize)));
    assert_eq!(msg, [0; 7]);
    assert!(r.readiness_waiters.drm_sync.is_empty());
}

fn native_worker() -> (Runtime, Word, Word) {
    graphics_worker(false)
}

fn graphics_worker(webgpu: bool) -> (Runtime, Word, Word) {
    graphics_worker_caps(webgpu, false, 0)
}

fn graphics_worker_caps(webgpu: bool, valid: bool, bytes: usize) -> (Runtime, Word, Word) {
    use nanami_uapi::alter::venus as wire;
    use virtgpu::native::control;
    let mut r = runtime();
    r.managed[0].owner_pid = 42;
    assert_eq!(control(&mut r, 43, 1, wire::ATTACH, 0, 0), Err(EACCES));
    assert!(!r.graphics[0].native_waiter);
    assert_eq!(control(&mut r, 42, 1, wire::ATTACH, 0, 0), Ok((0, 0)));
    let worker = eventfd::allocate(
        &mut r,
        1,
        LinuxFileKind::Drm,
        Object::Drm(Device::new(1, true)),
        0,
    )
    .unwrap();
    let fd = memfd::create(&mut r, 1, c"ring".as_ptr() as usize, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 4096).unwrap();
    let mut registration = if webgpu {
        vec![4 | (1u64 << 32), (wire::PAGE as u64) << 32, fd as u64, 0]
    } else if bytes == 0 {
        vec![3, 8 | ((MAX_COMMAND as u64) << 32), 0x4455, fd as u64]
    } else {
        let size = 20 + bytes;
        let mut data = vec![0u8; (16 + size + 4).next_multiple_of(8)];
        data[0] = 3;
        data[8..12].copy_from_slice(&(size as u32).to_le_bytes());
        data[12..16].copy_from_slice(&(MAX_COMMAND as u32).to_le_bytes());
        data[36] = u8::from(valid);
        data[36 + 159 / 8] = 0x80;
        data[16 + size..20 + size].copy_from_slice(&(fd as u32).to_le_bytes());
        data.chunks_exact(8)
            .map(|v| u64::from_le_bytes(v.try_into().unwrap()))
            .collect()
    };
    assert_eq!(
        call(&mut r, worker, REGISTER, &mut registration),
        Err(EINVAL)
    );
    memfd::seals(&mut r, file, Some(2)).unwrap();
    assert_eq!(
        call(&mut r, worker, REGISTER, &mut registration),
        Err(EINVAL)
    );
    memfd::truncate(&mut r, file, 8192).unwrap();
    call(&mut r, worker, REGISTER, &mut registration).unwrap();
    assert_eq!(virtgpu::open(&mut r, 1, 0), Err(ENODEV));
    (r, worker, file.resource)
}

#[test]
fn native_venus_failed_second_grant_revokes_the_first_and_closes_the_session() {
    use nanami_uapi::alter::venus as wire;
    use virtgpu::native::control;
    let (mut r, _, memory) = native_worker();
    let first = memfd::page(&r, memory, 0).unwrap();
    REJECT_GPU_PAGE.set(memfd::page(&r, memory, 1).unwrap());
    REVOKED_GPU_PAGE.set(0);
    assert_eq!(control(&mut r, 42, 1, wire::ATTACH, 0, 0), Err(EIO));
    REJECT_GPU_PAGE.set(0);
    assert_eq!(REVOKED_GPU_PAGE.get(), first);
    assert_eq!(control(&mut r, 42, 1, wire::ATTACH, 0, 0), Err(EACCES));
}

#[test]
fn webgpu_worker_and_service_render_nodes_have_distinct_queues() {
    use nanami_uapi::alter::{venus, webgpu};
    use virtgpu::native::control;
    gpu::TRACE.with_borrow_mut(|trace| *trace = Default::default());
    let mut r = runtime();
    r.managed[0].owner_pid = 42;
    let master = eventfd::allocate(&mut r, 1, LinuxFileKind::Drm,
        Object::Drm(Device::new(1, true)), 0).unwrap();
    let op = webgpu::REGISTER_GPU as Word;
    let fd = memfd::create(&mut r, 1, c"wgpu".as_ptr() as usize, 2).unwrap();
    let file = r.linux_file(1, fd).unwrap();
    memfd::truncate(&mut r, file, 2 * venus::PAGE).unwrap();
    let mut record = [3, (venus::PAGE as u64) << 32, fd as u64];
    assert_eq!(call(&mut r, master, op, &mut record), Err(EINVAL));
    record[0] = webgpu::WORKER_ABI as u64 | (webgpu::VERSION as u64) << 32;
    assert_eq!(call(&mut r, master, op, &mut record), Err(EINVAL)); // unsealed
    assert!(virtgpu::registered(&r, 1).is_none());
    memfd::seals(&mut r, file, Some(2)).unwrap();
    assert_eq!(call(&mut r, master, op, &mut record), Ok(Some(0)));
    assert_eq!(call(&mut r, master, op, &mut record), Err(EACCES));
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    assert_eq!(call(&mut r, client, op, &mut record), Err(EACCES));
    assert_eq!(call(&mut r, client, RECEIVE, &mut [0; 6]), Err(EACCES));
    assert_eq!(control(&mut r, 42, 1, venus::ATTACH, 0, 0), Err(EACCES));
    control(&mut r, 42, 1, webgpu::ATTACH, 0, 0).unwrap();
    control(&mut r, 42, 1, webgpu::DISPATCH, 4, 1).unwrap();
    // Adapter discovery and device creation run while the native
    // application is awaiting completion of its first worker command.
    let mut result = 0u64;
    let mut query = [0x4e4e424c, (&raw mut result) as u64];
    assert_eq!(call(&mut r, client, 0xc0106443, &mut query), Ok(Some(0)));
    assert_eq!(result, 1);
    let params = [1u64, 4, 2, 64];
    let mut args = [2, params.as_ptr() as u64];
    assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(Some(0)));
    let mut request = [0; 6];
    call(&mut r, master, RECEIVE, &mut request).unwrap();
    assert_eq!(request[3] as u32, webgpu::WORKER_DISPATCH);
    assert_eq!((request[0], request[2]), (1, 4));
}

#[test]
fn native_webgpu_accepts_one_page_only_from_the_matching_launcher() {
    use nanami_uapi::alter::{venus, webgpu};
    use virtgpu::native::control;
    let (mut r, worker, _) = graphics_worker(true);
    assert_eq!(control(&mut r, 42, 1, venus::ATTACH, 0, 0), Err(EACCES));
    assert_eq!(control(&mut r, 43, 1, webgpu::ATTACH, 0, 0), Err(EACCES));
    control(&mut r, 42, 1, webgpu::ATTACH, 0, 0).unwrap();
    assert_eq!(control(&mut r, 42, 1, venus::SUBMIT, 8, 1), Err(EINVAL));
    for n in [0, venus::PAGE + 1] {
        assert_eq!(control(&mut r, 42, 1, webgpu::DISPATCH, n, 1), Err(EINVAL));
    }
    assert_eq!(control(&mut r, 43, 1, webgpu::DISPATCH, 4, 1), Err(EACCES));
    control(&mut r, 42, 1, webgpu::DISPATCH, venus::PAGE, 1).unwrap();
    assert_eq!(control(&mut r, 42, 1, webgpu::DISPATCH, 4, 2), Err(EACCES));
    let mut request = [u64::MAX; 7];
    call(&mut r, worker, RECEIVE, &mut request).unwrap();
    assert_eq!(
        (request[0], request[2], request[3] as u32, request[6]),
        (1, venus::PAGE as u64, webgpu::WORKER_DISPATCH, u64::MAX)
    );
    call(&mut r, worker, COMPLETE, &mut [1, 0]).unwrap();
    assert_eq!(control(&mut r, 42, 1, webgpu::DISPATCH, 4, 1), Err(EINVAL));
    control(&mut r, 42, 1, venus::CLOSE, 0, 0).unwrap();
}

#[test]
fn native_webgpu_output_checks_row_padding_and_size() {
    use nanami_uapi::alter::webgpu::layout;
    assert_eq!(layout(65, 2), Some((512, 1024)));
    assert_eq!(layout(1, 1), Some((256, 256)));
    assert_eq!(layout(512, 512), Some((2048, 1048576)));
    for (w, h) in [(0, 1), (1, 0), (513, 512), (u32::MAX, u32::MAX)] {
        assert_eq!(layout(w, h), None);
    }
}

#[test]
fn a_blocked_context_keeps_submission_order_without_stalling_another_vm() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 2);
    let mut args = [6u64, 0, 0, 0, 0, 0, 0, 0];
    call(&mut r, client, EXEC, &mut args).unwrap();
    let input = (args[3] >> 32) as usize;
    let mut producer = [0; 6];
    call(&mut r, worker, RECEIVE, &mut producer).unwrap();

    let mut chained = [7u64, 0, 0, args[3], 1, 0, 0, 0];
    r.readiness_changes = 0;
    call(&mut r, client, EXEC, &mut chained).unwrap();
    assert_ne!(chained[3], args[3]);
    close_linux_fd(&mut r, 1, input).unwrap();
    call(&mut r, client, EXEC, &mut [4, 0, 0, 0, 2, 0, 0, 0]).unwrap();
    let mut job = [0; 6];
    assert_eq!(call(&mut r, worker, RECEIVE, &mut job), Err(EAGAIN));

    let other = virtgpu::open(&mut r, 1, 0).unwrap();
    let params = [1u64, 4];
    r.readiness_changes = 0;
    assert_eq!(
        call(&mut r, other, CONTEXT, &mut [1, params.as_ptr() as u64]),
        Ok(None)
    );
    assert_ne!(r.readiness_changes & READY_OBJECT, 0);
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[3] as u32, 1);
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    assert_eq!(call(&mut r, worker, RECEIVE, &mut job), Err(EAGAIN));
    r.readiness_changes = 0;
    call(&mut r, worker, COMPLETE, &mut [producer[0], 0]).unwrap();
    assert_ne!(r.readiness_changes & READY_OBJECT, 0);
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!((job[5] as u32, job[4] >> 32), (1, 6));
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[5] as u32, 2);
}

#[test]
fn syncobj_reset_and_output_are_committed_only_on_successful_submission() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 2);
    let ctx = |code, data: &mut [u64]| LinuxSyscallContext {
        number: 16,
        args: [client, code, data.as_mut_ptr() as Word, 0, 0, 0],
    };
    let mut object = [1u64 << 32];
    drm_sync::ioctl(&mut r, 1, ctx(0xc00864bf, &mut object)).unwrap();
    let mut target = [0];
    drm_sync::ioctl(&mut r, 1, ctx(0xc00864bf, &mut target)).unwrap();
    let mut wait = [object.as_ptr() as u64, 0, 1, 0];
    let output = [target[0], 0, u32::MAX as u64, 0];
    let input = [object[0], 0];
    let mut submit = [
        4,
        0,
        0,
        0,
        16 << 32,
        1 | 2 << 32,
        input.as_ptr() as u64,
        output.as_ptr() as u64,
    ];
    assert_eq!(call(&mut r, client, EXEC, &mut submit), Err(ENOENT));
    assert_eq!(
        drm_sync::ioctl(&mut r, 1, ctx(0xc02064c3, &mut wait)),
        Ok(Some(0))
    );
    submit[5] = 1 | 1 << 32;
    call(&mut r, client, EXEC, &mut submit).unwrap();
    assert_eq!(
        drm_sync::ioctl(&mut r, 1, ctx(0xc02064c3, &mut wait)),
        Err(EINVAL)
    );
    wait[0] = target.as_ptr() as u64;
    wait[1] = i64::MAX as u64;
    assert_eq!(
        drm_sync::ioctl(&mut r, 1, ctx(0xc02064c3, &mut wait)),
        Ok(None)
    );
    let mut job = [0; 6];
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[4] >> 32, 6);
    r.readiness_changes = 0;
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    assert_ne!(r.readiness_changes & READY_DRM_SYNC, 0);
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    assert!(r.managed[0].readiness_wait.is_none());
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, 0));
}

#[test]
fn stalled_creation_expires_only_its_own_context_and_retires_a_late_reply() {
    for dispatched in [false, true] {
        let mut r = runtime();
        let (worker, client) = register(&mut r, 2);
        let params = [1u64, 4];
        let mut args = [1, params.as_ptr() as u64];
        assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(None));
        let mut request = [0; 6];
        if dispatched {
            call(&mut r, worker, RECEIVE, &mut request).unwrap();
        }
        let deadline = r.clock_deadline.unwrap();
        r.monotonic_ticks = deadline - 1;
        wake_readiness_waiters(&mut r, READY_TIMER | READY_DRM_SYNC);
        assert_eq!(r.readiness_waiters.gpu.len(), 1);
        r.monotonic_ticks = deadline;
        wake_readiness_waiters(&mut r, READY_TIMER);
        RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(ETIMEDOUT as isize)));
        assert!(r.readiness_waiters.gpu.is_empty());
        assert_eq!(call(&mut r, client, CONTEXT, &mut args), Err(EIO));
        if dispatched {
            let context = request[3] >> 32;
            call(&mut r, worker, COMPLETE, &mut [request[0], 0]).unwrap();
            call(&mut r, worker, RECEIVE, &mut request).unwrap();
            assert_eq!((request[3] as u32, request[3] >> 32), (5, context));
        }
        assert_eq!(call(&mut r, worker, RECEIVE, &mut request), Err(EAGAIN));
        let other = virtgpu::open(&mut r, 1, 0).unwrap();
        assert_eq!(call(&mut r, other, CONTEXT, &mut args), Ok(None));
        call(&mut r, worker, RECEIVE, &mut request).unwrap();
        call(&mut r, worker, COMPLETE, &mut [request[0], 0]).unwrap();
        r.monotonic_ticks = r.clock_deadline.unwrap();
        wake_readiness_waiters(&mut r, READY_TIMER | READY_DRM_SYNC);
        RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, 0));
    }
}

#[test]
fn expired_blob_cannot_write_output_and_releases_the_exact_renderer_resource() {
    let mut r = runtime();
    let (worker, client) = setup(&mut r);
    let mut create = [2 | (1 << 32), 0, 4096, 0, 0, 0];
    assert_eq!(call(&mut r, client, BLOB, &mut create), Ok(None));
    let mut request = [0; 6];
    call(&mut r, worker, RECEIVE, &mut request).unwrap();
    let resource = request[4] as u32;
    let context = request[3] >> 32;
    r.monotonic_ticks = r.clock_deadline.unwrap();
    wake_readiness_waiters(&mut r, READY_TIMER);
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(ETIMEDOUT as isize)));
    create[1] = u64::MAX;
    call(&mut r, worker, COMPLETE, &mut [request[0], 0]).unwrap();
    assert_eq!(create[1], u64::MAX);
    call(&mut r, worker, RECEIVE, &mut request).unwrap();
    assert_eq!(
        (request[3] as u32, request[3] >> 32, request[4] as u32),
        (4, context, resource)
    );
    assert_eq!(call(&mut r, worker, RECEIVE, &mut request), Err(EAGAIN));
}

#[test]
fn failed_control_alarm_leaves_no_job_or_context_reservation() {
    let mut r = runtime();
    let (worker, client) = register(&mut r, 2);
    let params = [1u64, 4];
    let mut args = [1, params.as_ptr() as u64];
    r.alarm_error = true;
    assert_eq!(call(&mut r, client, CONTEXT, &mut args), Err(EIO));
    assert_eq!(call(&mut r, worker, RECEIVE, &mut [0; 6]), Err(EAGAIN));
    assert!(r.readiness_waiters.gpu.is_empty());
    r.alarm_error = false;
    assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(None));
}

#[test]
fn last_render_close_stops_live_rings_before_releasing_their_blobs() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 2);
    let id = r.files[client].resource;
    let render = r.poll_objects.drm_mut(id).unwrap().render.as_mut().unwrap();
    for (handle, id) in [(1, 13), (2, 14), (3, 15)] {
        render
            .resources
            .insert(handle, poll_objects::virtgpu::Resource { id, linear: None, attachment: None });
    }
    render.release(2);
    r.poll_objects.remove(id);
    let mut request = [0; 6];
    for pair in [(4, 14), (5, 0), (4, 13), (4, 15)] {
        call(&mut r, worker, RECEIVE, &mut request).unwrap();
        assert_eq!((request[3] as u32, request[4] as u32), pair);
        assert_eq!(request[3] >> 32, id as u64);
    }
    assert_eq!(call(&mut r, worker, RECEIVE, &mut request), Err(EAGAIN));
}

#[test]
fn timeline_exec_waits_for_the_prefix_and_keeps_submitted_and_completed_points_distinct() {
    use drm_sync_tests::{create, ioctl};
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 2);
    let handle = create(&mut r, client, false);
    let high = (1u64 << 40) + 9;
    let query = |r: &mut Runtime, flag: u64| {
        let mut value = u64::MAX;
        let mut args = [
            (&raw const handle) as u64,
            (&raw mut value) as u64,
            1 | flag << 32,
        ];
        ioctl(r, client, 0xcb, &mut args).unwrap();
        value
    };
    let mut tokens = [0; 3];
    for (index, point) in [5, high, high + 7].into_iter().enumerate() {
        let output = [handle as u64, point];
        let mut submit = [
            4,
            0,
            0,
            0,
            (16 << 32) | index as u64,
            1 << 32,
            0,
            output.as_ptr() as u64,
        ];
        call(&mut r, client, EXEC, &mut submit).unwrap();
        let mut request = [0; 6];
        call(&mut r, worker, RECEIVE, &mut request).unwrap();
        tokens[index] = request[0];
        assert_eq!(query(&mut r, 0), 0);
        assert_eq!(query(&mut r, 1), point);
        assert_eq!(call(&mut r, client, EXEC, &mut submit), Err(EINVAL));
    }
    let target = high - 1;
    let mut wait = [
        (&raw const handle) as u64,
        (&raw const target) as u64,
        0,
        1,
        0,
    ];
    assert_eq!(ioctl(&mut r, client, 0xca, &mut wait), Err(62));
    wait[3] |= 4 << 32;
    assert_eq!(ioctl(&mut r, client, 0xca, &mut wait), Ok(Some(0)));

    // A later completion must not release a gap in the chain.
    call(&mut r, worker, COMPLETE, &mut [tokens[1], 0]).unwrap();
    assert_eq!(query(&mut r, 0), 0);
    let input = [handle as u64, target];
    let mut chained = [4, 0, 0, 0, 16 << 32, 1, input.as_ptr() as u64, 0];
    call(&mut r, client, EXEC, &mut chained).unwrap();
    let mut job = [0; 6];
    assert_eq!(call(&mut r, worker, RECEIVE, &mut job), Err(EAGAIN));
    call(&mut r, worker, COMPLETE, &mut [tokens[0], 0]).unwrap();
    assert_eq!(query(&mut r, 0), high);
    assert_eq!(query(&mut r, 1), high + 7);
    // The chained submit requested only the prefix. The third point
    // remains outstanding while the worker starts that submission.
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[3] as u32, 3);
    call(&mut r, worker, COMPLETE, &mut [tokens[2], 0]).unwrap();
    assert_eq!(query(&mut r, 0), high + 7);
}

#[test]
fn syncobj_events_pin_the_first_matching_prefix_until_completion_or_loss() {
    use drm_sync_tests::{create, ioctl};
    for lost in [false, true] {
        let mut r = runtime();
        let (worker, client) = setup_abi(&mut r, 2);
        let handle = create(&mut r, client, false);
        let counter = eventfd::create(&mut r, 1, 0, LINUX_O_NONBLOCK).unwrap();
        let point = (1u64 << 40) + 1;
        for flags in [4u64, 0] {
            ioctl(
                &mut r,
                client,
                0xcf,
                &mut [handle as u64 | flags << 32, point, counter as u64],
            )
            .unwrap();
        }
        let mut tokens = [0; 2];
        for (ring, value) in [3, point + 1].into_iter().enumerate() {
            let output = [handle as u64, value];
            let mut submit = [
                4,
                0,
                0,
                0,
                (16 << 32) | ring as u64,
                1 << 32,
                0,
                output.as_ptr() as u64,
            ];
            assert_eq!(counter_read(&mut r, counter), Err(EAGAIN));
            call(&mut r, client, EXEC, &mut submit).unwrap();
            let mut job = [0; 6];
            call(&mut r, worker, RECEIVE, &mut job).unwrap();
            tokens[ring] = job[0];
        }
        assert_eq!(counter_read(&mut r, counter), Ok(1));
        let mut array = [(&raw const handle) as u64, 1];
        ioctl(&mut r, client, 0xc4, &mut array).unwrap();
        ioctl(&mut r, client, 0xc5, &mut array).unwrap();
        ioctl(&mut r, client, 0xc0, &mut [handle as u64]).unwrap();
        call(&mut r, worker, COMPLETE, &mut [tokens[1], 0]).unwrap();
        assert_eq!(counter_read(&mut r, counter), Err(EAGAIN));
        if lost {
            close_linux_fd(&mut r, 1, worker).unwrap();
        } else {
            call(&mut r, worker, COMPLETE, &mut [tokens[0], 0]).unwrap();
        }
        assert_eq!(counter_read(&mut r, counter), Ok(1));
        assert!(r.poll_objects.sync_events.is_empty());
    }
}

#[test]
fn listed_buffers_get_the_actual_renderer_completion_even_without_an_output_fd() {
    use dma_buf_tests::{events, fence_ioctl};
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 2);
    let mem = memfd::create(&mut r, 1, c"blob".as_ptr() as Word, 2).unwrap();
    let file = r.files[mem];
    memfd::truncate(&mut r, file, 4096).unwrap();
    memfd::seals(&mut r, file, Some(2)).unwrap();
    let mut blob = [2 | (1 << 32), 0, 4096, 0, 0, 0];
    assert_eq!(call(&mut r, client, BLOB, &mut blob), Ok(None));
    let mut job = [0; 6];
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    call(&mut r, worker, COMPLETE, &mut [job[0], (mem as u64) << 32]).unwrap();
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    let handle = blob[1] as u32;
    assert_ne!(handle, 0);
    let mut request = [0u8; 24];
    request[..4].copy_from_slice(&(mem as u32).to_le_bytes());
    request[16..].copy_from_slice(&4096u64.to_le_bytes());
    let alias = dma_buf::create(&mut r, 1, &request).unwrap();
    let mut handles = [handle, u32::MAX];
    let mut submit = [4, 0, handles.as_ptr() as u64, 2, 0, 0, 0, 0];
    assert_eq!(call(&mut r, client, EXEC, &mut submit), Err(ENOENT));
    assert_eq!(events(&mut r, alias), LINUX_POLLIN | LINUX_POLLOUT);
    handles[1] = handle;
    submit[2] = handles.as_ptr() as u64;
    call(&mut r, client, EXEC, &mut submit).unwrap();
    assert_eq!(submit[3], 2);
    let snapshot = fence_ioctl(&mut r, alias, true, 1, 0).unwrap();
    assert_eq!(events(&mut r, alias), 0);
    assert_eq!(events(&mut r, snapshot), 0);
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[4] >> 32, 6);
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    assert_eq!(events(&mut r, alias), LINUX_POLLIN | LINUX_POLLOUT);
    assert_eq!(events(&mut r, snapshot), LINUX_POLLIN);
}

const PRIME_IMPORT: Word = 0xc00c642e;

fn import_window(r: &mut Runtime) -> (Word, poll_objects::DmaBuf) {
    let mem = memfd::create(r, 1, c"prime".as_ptr() as Word, 2).unwrap();
    let file = r.files[mem];
    memfd::truncate(r, file, 12288).unwrap();
    memfd::seals(r, file, Some(2)).unwrap();
    let mut window = [0; 24];
    window[..4].copy_from_slice(&(mem as u32).to_le_bytes());
    window[8..16].copy_from_slice(&4096u64.to_le_bytes());
    window[16..].copy_from_slice(&4096u64.to_le_bytes());
    let fd = dma_buf::create(r, 1, &window).unwrap();
    r.files[mem] = LinuxFile::EMPTY;
    r.managed[0].files[mem] = LinuxFile::EMPTY;
    memfd::collect(r, file.resource);
    (fd, dma_buf::view(r, r.files[fd]).unwrap())
}

fn release_window(r: &mut Runtime, fd: Word) {
    let file = r.files[fd];
    r.files[fd] = LinuxFile::EMPTY;
    r.managed[0].files[fd] = LinuxFile::EMPTY;
    dma_buf::release(r, file);
}

#[test]
fn prime_import_keeps_the_original_window_and_installs_one_renderer_handle() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 5);
    let (fd, view) = import_window(&mut r);
    let mut args = [0, fd as u64];
    assert_eq!(call(&mut r, client, PRIME_IMPORT, &mut args), Ok(None));
    release_window(&mut r, fd);
    assert!(r.poll_objects.get(view.memory).is_some());
    let (other, other_view) = import_window(&mut r);
    assert_eq!(fd, other);
    assert_ne!(view, other_view);
    let mut job = [0; 6];
    let count = r.poll_objects.iter().count();
    r.copy_error = true;
    assert_eq!(call(&mut r, worker, RECEIVE, &mut job), Err(EFAULT));
    r.copy_error = false;
    assert_eq!(r.poll_objects.iter().count(), count);
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!((job[3] as u32, job[2]), (7, 4096));
    let worker_fd = job[1] as Word;
    let file = r.files[worker_fd];
    assert_eq!(file.flags & LINUX_FD_CLOEXEC, LINUX_FD_CLOEXEC);
    assert_eq!(dma_buf::view(&r, file), Ok(view));
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    handle_readiness_changes(&mut r);
    assert_ne!(args[0], 0);
    assert_eq!(args[1], fd as u64);
    let mut info = [args[0], 0];
    call(&mut r, client, 0xc0106445, &mut info).unwrap();
    assert_eq!((info[0] >> 32, info[1]), (job[4], 4096 | 2 << 32));
    let mut again = [0, worker_fd as u64];
    assert_eq!(call(&mut r, client, PRIME_IMPORT, &mut again), Ok(Some(0)));
    assert_eq!(again[0], args[0]);
    assert_eq!(call(&mut r, worker, RECEIVE, &mut job), Err(EAGAIN));
    release_window(&mut r, worker_fd);
    assert!(r.poll_objects.get(view.memory).is_some());
}

#[test]
fn prime_import_rejects_unsupported_workers_flags_and_readonly_access() {
    for abi in [1, 2, 5] {
        let mut r = runtime();
        let (worker, client) = setup_abi(&mut r, abi);
        let (fd, mut view) = import_window(&mut r);
        let mut args = [0, fd as u64];
        if abi < 5 {
            assert_eq!(call(&mut r, client, PRIME_IMPORT, &mut args), Err(EACCES));
        } else {
            assert_eq!(
                call(&mut r, client, PRIME_IMPORT, &mut [0, worker as u64]),
                Err(EBADF)
            );
            args[0] = 1 << 32;
            assert_eq!(call(&mut r, client, PRIME_IMPORT, &mut args), Err(EINVAL));
            view.writable = false;
            let ro = eventfd::allocate(&mut r, 1, LinuxFileKind::DmaBuf, Object::DmaBuf(view), 0)
                .unwrap();
            assert_eq!(
                call(&mut r, client, PRIME_IMPORT, &mut [0, ro as u64]),
                Err(EACCES)
            );
        }
        assert_eq!(call(&mut r, worker, RECEIVE, &mut [0; 6]), Err(EAGAIN));
    }
}

#[test]
fn prime_import_timeout_reclaims_views_and_retires_only_dispatched_resources() {
    for dispatched in [false, true] {
        let mut r = runtime();
        let (worker, client) = setup_abi(&mut r, 5);
        let (fd, view) = import_window(&mut r);
        let mut args = [0, fd as u64];
        assert_eq!(call(&mut r, client, PRIME_IMPORT, &mut args), Ok(None));
        release_window(&mut r, fd);
        let mut job = [0; 6];
        if dispatched {
            call(&mut r, worker, RECEIVE, &mut job).unwrap();
        }
        r.monotonic_ticks = r.clock_deadline.unwrap();
        wake_readiness_waiters(&mut r, READY_TIMER);
        handle_readiness_changes(&mut r);
        if dispatched {
            assert!(r.poll_objects.get(view.memory).is_some());
            release_window(&mut r, job[1] as Word);
            call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
            let mut unref = [0; 6];
            call(&mut r, worker, RECEIVE, &mut unref).unwrap();
            assert_eq!((unref[3] as u32, unref[4]), (4, job[4]));
        }
        assert_eq!(args[0], 0);
        assert!(r.poll_objects.get(view.memory).is_none());
        assert_eq!(call(&mut r, worker, RECEIVE, &mut job), Err(EAGAIN));
    }
}

const WAIT_BO: Word = 0xc0086448;

#[test]
fn wait_bo_snapshots_readers_and_writers_without_waiting_for_later_work() {
    use poll_objects::{syncobj::Snapshot, virtgpu::Fence};
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 5);
    let (fd, view) = import_window(&mut r);
    let mut args = [0, fd as u64];
    assert_eq!(call(&mut r, client, PRIME_IMPORT, &mut args), Ok(None));
    let mut job = [0; 6];
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    handle_readiness_changes(&mut r);
    let handle = args[0];
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [0]), Err(ENOENT));
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle]), Ok(Some(0)));
    let reader = Fence::default();
    let later = Fence::default();
    r.poll_objects
        .dma_reservations
        .prepare(view, false, &Snapshot::Single(reader.clone()))
        .unwrap()
        .publish();
    assert_eq!(
        call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]),
        Err(EBUSY)
    );
    assert!(r.readiness_waiters.drm_sync.is_empty());
    let mut exec = [4, 0, &handle as *const u64 as u64, 1, 0, 0, 0, 0];
    assert_eq!(call(&mut r, client, EXEC, &mut exec), Ok(Some(0)));
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle]), Ok(None));
    r.poll_objects
        .dma_reservations
        .prepare(view, true, &Snapshot::Single(later.clone()))
        .unwrap()
        .publish();
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    handle_readiness_changes(&mut r);
    assert_eq!(r.readiness_waiters.drm_sync.len(), 1);
    reader.set(Some(Default::default()));
    wake_readiness_waiters(&mut r, READY_DRM_SYNC);
    assert!(r.readiness_waiters.drm_sync.is_empty());
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, 0));
    assert_eq!(
        call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]),
        Err(EBUSY)
    );
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle]), Ok(None));
    r.monotonic_ticks = r.clock_deadline.unwrap();
    wake_readiness_waiters(&mut r, READY_TIMER);
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(EBUSY as isize)));
    assert!(r.readiness_waiters.drm_sync.is_empty());
    later.set(Some(Default::default()));
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle]), Ok(Some(0)));
}

const CREATE_LINEAR: Word = 0xc0386444;
const FROM_HOST: Word = 0xc02c6446;
const TO_HOST: Word = 0xc02c6447;
const BGRA: [u64; 7] = [
    2 | 1 << 32,
    8 | 30 << 32,
    32 | 1 << 32,
    1,
    0,
    0,
    4096 | 128 << 32,
];

#[test]
fn linear_creation_validates_full_extent_before_queueing_and_requires_a_capable_worker() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 5);
    assert_eq!(
        call(&mut r, client, CREATE_LINEAR, &mut { BGRA }),
        Err(ENOTTY)
    );
    assert_eq!(call(&mut r, worker, RECEIVE, &mut [0; 6]), Err(EAGAIN));
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 6);
    for (index, field) in [
        (0, 3),
        (0, 2 | 255 << 32),
        (1, 0),
        (1, u64::MAX << 32),
        (2, 0),
        (2, 33 | 1 << 32),
        (3, 1 | 1 << 32),
        (4, 4),
        (5, 1),
        (6, 4096 | 116 << 32),
        (6, u32::MAX as u64),
    ] {
        let mut args = BGRA;
        args[index] = field;
        assert_eq!(call(&mut r, client, CREATE_LINEAR, &mut args), Err(EINVAL));
    }
    assert_eq!(call(&mut r, worker, RECEIVE, &mut [0; 6]), Err(EAGAIN));
}

#[test]
fn transfer_offset_and_box_are_independent_and_completion_orders_the_next_copy() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 6);
    let (fd, _) = import_window(&mut r);
    let mut create = BGRA;
    assert_eq!(call(&mut r, client, CREATE_LINEAR, &mut create), Ok(None));
    let mut job = [0; 6];
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!((job[3] as u32, job[1], job[2]), (8, 30 | 32 << 32, 4096));
    call(&mut r, worker, COMPLETE, &mut [job[0], (fd as u64) << 32]).unwrap();
    handle_readiness_changes(&mut r);
    let resource = job[4] as u32;
    let handle = create[5] & 0xffff_ffff;
    assert_ne!(handle, 0);
    assert_eq!(create[5] >> 32, resource as u64);
    let mut info = [handle, u64::MAX];
    call(&mut r, client, 0xc0106445, &mut info).unwrap();
    assert_eq!(info, [create[5], 4096]);
    // 3 rows x 7 BGRA pixels beginning at (4,5), guest offset 8.
    let request = [handle | 4 << 32, 5, 7 | 3 << 32, 1, 8, 0];
    for (index, value) in [
        (0, handle | 24 << 32),
        (1, 30),
        (1, 1 << 32),
        (2, 0),
        (2, u64::MAX),
        (3, 1 << 32),
        (3, 2),
        (4, 4096 - 256 - 28 + 1),
        (4, 1 << 32),
        (5, 1),
    ] {
        let mut bad = request;
        bad[index] = value;
        assert_eq!(call(&mut r, client, TO_HOST, &mut bad), Err(EINVAL));
    }
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle]), Ok(Some(0)));
    assert_eq!(call(&mut r, client, TO_HOST, &mut { request }), Ok(Some(0)));
    assert_eq!(
        call(&mut r, client, FROM_HOST, &mut { request }),
        Ok(Some(0))
    );
    assert_eq!(
        call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]),
        Err(EBUSY)
    );
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[3] as u32, 9);
    assert_eq!(job[4] as u32, resource);
    assert_eq!((job[1], job[2], job[5]), (8 | 656 << 32, 28 | 3 << 32, 128));
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Err(ENOTTY));
    assert_eq!(call(&mut r, worker, RECEIVE, &mut [0; 6]), Err(EAGAIN));
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle]), Ok(None));
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    handle_readiness_changes(&mut r);
    assert_eq!(r.readiness_waiters.drm_sync.len(), 1);
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[3] as u32, 10);
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
    handle_readiness_changes(&mut r);
    assert!(r.readiness_waiters.drm_sync.is_empty());
    assert_eq!(
        call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]),
        Ok(Some(0))
    );
}

#[test]
fn transfer_exchange_retains_next_job_on_fault_and_never_consumes_other_commands() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 7);
    let (fd, _) = import_window(&mut r);
    let mut create = BGRA;
    assert_eq!(call(&mut r, client, CREATE_LINEAR, &mut create), Ok(None));
    let mut job = [0; 6];
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(call(&mut r, client, TRANSFER_NEXT, &mut job), Err(EACCES));
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Err(EINVAL));
    call(&mut r, worker, COMPLETE, &mut [job[0], (fd as u64) << 32]).unwrap();
    handle_readiness_changes(&mut r);
    let handle = create[5] & 0xffff_ffff;
    let request = [handle, 0, 7 | 3 << 32, 1, 8, 0];
    for op in [TO_HOST, FROM_HOST, TO_HOST] {
        assert_eq!(call(&mut r, client, op, &mut { request }), Ok(Some(0)));
    }
    call(&mut r, client, EXEC, &mut [2, 0, 0, 0, 0, 0, 0, 0]).unwrap();
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    let mut first = job;
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle]), Ok(None));
    assert_eq!(job[3] as u32, 9);
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Ok(Some(1)));
    assert_ne!(first[0], job[0]);
    assert_eq!(job[3] as u32, 10);
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut first), Err(ENOENT));
    COPYOUT_FAIL_AT.set(Some(COPYOUT_ATTEMPTS.get()));
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Err(EFAULT));
    COPYOUT_FAIL_AT.set(None);
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Err(ENOENT));
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]), Err(EBUSY));
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[3] as u32, 9);
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Ok(Some(0)));
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]), Ok(Some(0)));
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[3] as u32, 3);
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Err(EINVAL));
    call(&mut r, worker, COMPLETE, &mut [job[0], 0]).unwrap();
}

#[test]
fn transfer_exchange_keeps_a_poll_boundary_for_an_active_producer() {
    let mut r = runtime();
    let (worker, client) = setup_abi(&mut r, 7);
    let (fd, _) = import_window(&mut r);
    let mut create = BGRA;
    assert_eq!(call(&mut r, client, CREATE_LINEAR, &mut create), Ok(None));
    let mut job = [0; 6];
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    call(&mut r, worker, COMPLETE, &mut [job[0], (fd as u64) << 32]).unwrap();
    handle_readiness_changes(&mut r);
    let handle = create[5] & 0xffff_ffff;
    for op in [TO_HOST, FROM_HOST] {
        let mut request = [handle, 0, 7 | 3 << 32, 1, 8, 0];
        assert_eq!(call(&mut r, client, op, &mut request), Ok(Some(0)));
    }
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Ok(Some(0)));
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]), Err(EBUSY));
    call(&mut r, worker, RECEIVE, &mut job).unwrap();
    assert_eq!(job[3] as u32, 10);
    assert_eq!(call(&mut r, worker, TRANSFER_NEXT, &mut job), Ok(Some(0)));
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]), Ok(Some(0)));
}

#[test]
fn render_page_directory_preserves_every_provider_address_without_sparse_nodes() {
    gpu::TRACE.with_borrow_mut(|trace| *trace = Default::default());
    let mut r = runtime();
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    let params = [1u64, 4, 2, 1];
    let mut args = [2, params.as_ptr() as u64];
    assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(Some(0)));
    const PAGES: Word = 469;
    let mut create = [2 | (1 << 32), 0, (PAGES * LINUX_PAGE_SIZE) as u64, 0, 0, 0];
    assert_eq!(call(&mut r, client, BLOB, &mut create), Ok(Some(0)));
    let id = *r.poll_objects.render_leases.keys().next().unwrap();
    for (index, address) in gpu::TRACE.with_borrow(|trace| trace.directory(PAGES))
        .into_iter().enumerate().rev()
    {
        assert_eq!(memfd::page(&r, id, index), Ok(address));
    }
    for index in [PAGES, Word::MAX] {
        assert_eq!(memfd::page(&r, id, index), Err(EFAULT));
    }
    assert!(r.poll_objects.memory_mut(id).unwrap().pages.get_mut().is_empty());
    assert_eq!(close_mapped_blob(&mut r, client, create[1] as u32), id);
    assert!(r.poll_objects.render_leases.is_empty());
    assert_eq!(memfd::page(&r, id, 0), Err(EBADF));
    close_linux_fd(&mut r, 1, client).unwrap();
}

#[test]
fn service_linear_transfer_across_pages_pins_both_stores_until_fence_signal() {
    use nanami_uapi::gpu::venus::render as api;
    use poll_objects::{syncobj::Snapshot, virtgpu::Fence};
    gpu::TRACE.with_borrow_mut(|trace| *trace = Default::default());
    let mut r = runtime();
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    let params = [1u64, 4, 2, 1];
    let mut args = [2, params.as_ptr() as u64];
    assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(Some(0)));
    let mut create = BGRA;
    // A 120-byte row with 12 bytes of padding. Row 31 crosses a
    // renderer page boundary and the guest offset crosses another.
    create[2] = 48 | 1 << 32;
    create[6] = 8192 | 132 << 32;
    assert_eq!(call(&mut r, client, CREATE_LINEAR, &mut create), Ok(Some(0)));
    let handle = create[5] & 0xffff_ffff;
    assert_eq!(create[5] >> 32, 78);
    let memory = *r.poll_objects.render_leases.keys().next().unwrap();
    let address = memfd::page(&r, memory, 0).unwrap();
    let second = memfd::page(&r, memory, 1).unwrap();
    assert_ne!(address, second);
    assert_eq!(memfd::page(&r, memory, 2), Err(EFAULT));
    assert!(r.poll_objects.memory_mut(memory).unwrap().pages.get_mut().is_empty());
    let mut request = [handle, 31, 30 | 3 << 32, 1, 4094, 0];
    let mut bad = request;
    bad[4] = 8192 - 264 - 119;
    assert_eq!(call(&mut r, client, TO_HOST, &mut bad), Err(EINVAL));
    let bytes = std::array::from_fn::<_, 384, _>(|i| (i % 251) as u8);
    unsafe {
        core::ptr::copy_nonoverlapping(bytes.as_ptr(), (address + 4094) as *mut u8, 2);
        core::ptr::copy_nonoverlapping(bytes[2..].as_ptr(), second as *mut u8, bytes.len() - 2);
    }
    assert_eq!(call(&mut r, client, TO_HOST, &mut request), Ok(Some(0)));
    for page in [address, second] {
        unsafe { core::ptr::write_bytes(page as *mut u8, 0xcc, 4096); }
    }
    request[4] = 17;
    assert_eq!(call(&mut r, client, FROM_HOST, &mut request), Ok(Some(0)));
    for i in 0..8192 {
        let actual = unsafe { *(([address, second][i / 4096] + i % 4096) as *const u8) };
        let expected = if (17..401).contains(&i) && (i-17) % 132 < 120 {
            bytes[i-17]
        } else { 0xcc };
        assert_eq!(actual, expected, "byte {i}");
    }
    let dep = Fence::default();
    let view = poll_objects::DmaBuf { memory, offset: 0, bytes: 8192, writable: true };
    r.poll_objects.dma_reservations.prepare(view, true, &Snapshot::Single(dep.clone())).unwrap().publish();
    assert_eq!(call(&mut r, client, FROM_HOST, &mut request), Ok(Some(0)));
    assert_eq!(call(&mut r, client, WAIT_BO, &mut [handle | 1 << 32]), Err(EBUSY));
    let done = r.poll_objects.dma_reservations.snapshot(view, true);
    let device = r.poll_objects.drm_mut(r.files[client].resource).unwrap();
    device.buffers.remove(&(handle as u32));
    device.render.as_mut().unwrap().release(handle as u32);
    memfd::collect(&mut r, memory);
    assert!(r.poll_objects.render_leases.is_empty());
    OWNED.with_borrow(|ram| assert!(ram.contains_key(&address)));
    gpu::TRACE.with_borrow(|t| assert!(!t.calls.iter().any(|c| c[0] == api::UNREF)));
    dep.set(Some(Default::default()));
    r.readiness_changes |= READY_DRM_SYNC;
    handle_readiness_changes(&mut r);
    assert_eq!(done.get(), Some(0));
    OWNED.with_borrow(|ram| assert!(!ram.contains_key(&address)));
    OWNED.with_borrow(|ram| assert!(!ram.contains_key(&second)));
    gpu::TRACE.with_borrow(|t| assert_eq!(t.calls.last(), Some(&[api::UNREF, 93, 78, 0])));
}

#[test]
fn gpu_only_prime_import_does_not_grant_cpu_access() {
    use nanami_uapi::gpu::venus::render as api;
    gpu::TRACE.with_borrow_mut(|trace| {
        *trace = Default::default();
        trace.shared_blobs = true;
    });
    let mut r = runtime();
    let origin = virtgpu::open(&mut r, 1, 0).unwrap();
    let target = virtgpu::open(&mut r, 1, 0).unwrap();
    for fd in [origin, target] {
        let params = [1u64, 4, 2, 1];
        let mut args = [2, params.as_ptr() as u64];
        assert_eq!(call(&mut r, fd, CONTEXT, &mut args), Ok(Some(0)));
    }
    let mut create = [2 | (2 << 32), 0, 4096, 0, 0, 0];
    assert_eq!(call(&mut r, origin, BLOB, &mut create), Err(EINVAL));
    create[5] = 99;
    assert_eq!(call(&mut r, origin, BLOB, &mut create), Ok(Some(0)));
    let handle = create[1] as u32;
    let view = r.poll_objects.drm_mut(r.files[origin].resource).unwrap().buffers[&handle].view;
    assert_eq!(memfd::page(&r, view.memory, 0), Err(EFAULT));
    let fd = eventfd::allocate(&mut r, 1, LinuxFileKind::DmaBuf, Object::DmaBuf(view), 0).unwrap();
    let file = r.files[fd];
    assert_eq!(dma_buf::sync(&r, file, 1), Err(EINVAL));
    assert_eq!(dma_buf::map(&mut r, 1, 0, 4096, 1, 1, file, 0), Err(EINVAL));
    let mut args = [0, fd as u64];
    assert_eq!(call(&mut r, target, PRIME_IMPORT, &mut args), Ok(Some(0)));
    for (drm, gem) in [(origin, handle), (target, args[0] as u32)] {
        let mut map = [0, gem as u64];
        assert_eq!(call(&mut r, drm, 0xc0106441, &mut map), Ok(Some(0)));
        assert_eq!(map[0], gem as u64 * 4096);
        let buffer = r.poll_objects.drm_mut(r.files[drm].resource).unwrap().buffers[&gem];
        assert_eq!(dma_buf::map_view(&mut r, 1, 0, 4096, 1, 1, buffer.view, 0), Err(EINVAL));
        close_linux_fd(&mut r, 1, drm).unwrap();
    }
    release_window(&mut r, fd);
    memfd::collect(&mut r, view.memory);
    assert!(r.poll_objects.render_leases.is_empty());
    gpu::TRACE.with_borrow(|t| {
        let unrefs: Vec<_> = t.calls.iter().copied().filter(|c| c[0] == api::UNREF).collect();
        assert_eq!(unrefs, [[api::UNREF, 94, 78, 0], [api::UNREF, 93, 78, 0]]);
    });
}

#[test]
fn early_prime_rejects_private_blobs_and_releases_closed_handles() {
    use nanami_uapi::gpu::venus::render as api;
    for shared in [false, true] {
        gpu::TRACE.with_borrow_mut(|trace| {
            *trace = Default::default();
            trace.shared_blobs = true;
        });
        let mut r = runtime();
        let origin = virtgpu::open(&mut r, 1, 0).unwrap();
        let gbm = virtgpu::open(&mut r, 1, 0).unwrap();
        let params = [1u64, 4];
        let mut args = [1, params.as_ptr() as u64];
        assert_eq!(call(&mut r, origin, CONTEXT, &mut args), Ok(Some(0)));
        let flags = if shared { 3 } else { 1 };
        let mut create = [2 | (flags << 32), 0, 8192, 0, 0, 32];
        assert_eq!(call(&mut r, origin, BLOB, &mut create), Ok(Some(0)));
        let handle = create[1] as u32;
        let view = r.poll_objects.drm_mut(r.files[origin].resource).unwrap().buffers[&handle].view;
        let fd = eventfd::allocate(&mut r, 1, LinuxFileKind::DmaBuf, Object::DmaBuf(view), 0).unwrap();
        let mut prime = [0, fd as u64];
        let result = call(&mut r, gbm, PRIME_IMPORT, &mut prime);
        release_window(&mut r, fd);
        close_mapped_blob(&mut r, origin, handle);
        if shared {
            assert_eq!(result, Ok(Some(0)));
            assert!(r.poll_objects.render_leases.contains_key(&view.memory));
            assert_eq!(close_mapped_blob(&mut r, gbm, prime[0] as u32), view.memory);
        } else {
            assert_eq!(result, Err(EACCES));
            assert_eq!(prime[0], 0);
        }
        assert!(r.poll_objects.render_leases.is_empty());
        assert_eq!(call(&mut r, gbm, CONTEXT, &mut args), Ok(Some(0)));
        gpu::TRACE.with_borrow(|t| {
            assert!(!t.calls.iter().any(|c| c[0] == api::ATTACH));
            assert_eq!(t.calls.iter().filter(|c| c[0] == api::UNREF).count(), 1);
        });
    }
}

#[test]
fn render_prime_on_a_fresh_file_holds_the_grant_without_opening_an_extra_context() {
    use nanami_uapi::gpu::venus::render as api;
    use poll_objects::DmaBuf;

    for (init, reject_attach) in [(false, false), (true, false), (true, true)] {
        gpu::TRACE.with_borrow_mut(|t| {
            *t = Default::default();
            t.shared_blobs = true;
        });
        let mut r = runtime();
        let origin = virtgpu::open(&mut r, 1, 0).unwrap();
        let gbm = virtgpu::open(&mut r, 1, 0).unwrap();
        let params = [1u64, 4, 2, 1];
        let mut args = [2, params.as_ptr() as u64];
        assert_eq!(call(&mut r, origin, CONTEXT, &mut args), Ok(Some(0)));
        // The resource can be rendered into, but CPU mappings are forbidden.
        let mut create = [2 | (2 << 32), 0, 8192, 0, 0, 99];
        assert_eq!(call(&mut r, origin, BLOB, &mut create), Ok(Some(0)));
        let view = r.poll_objects.drm_mut(r.files[origin].resource).unwrap()
            .buffers[&(create[1] as u32)].view;
        let memory = view.memory;
        let id = r.files[gbm].resource;
        for bad in [DmaBuf { writable: false, ..view }, DmaBuf { bytes: 4096, ..view },
                    DmaBuf { offset: 4096, bytes: 4096, ..view }] {
            let fd = eventfd::allocate(&mut r, 1, LinuxFileKind::DmaBuf, Object::DmaBuf(bad), 0).unwrap();
            assert_eq!(call(&mut r, gbm, PRIME_IMPORT, &mut [0, fd as u64]), Err(EACCES));
            release_window(&mut r, fd);
        }
        let fd = eventfd::allocate(&mut r, 1, LinuxFileKind::DmaBuf, Object::DmaBuf(view), 0).unwrap();
        let mut first = [0, fd as u64];
        COPYOUT_FAIL_AT.set(Some(COPYOUT_ATTEMPTS.get()));
        assert_eq!(call(&mut r, gbm, PRIME_IMPORT, &mut first), Err(EFAULT));
        COPYOUT_FAIL_AT.set(None);
        assert_eq!(first[0], 0);
        assert!(r.poll_objects.drm_mut(id).unwrap().buffers.is_empty());
        assert_eq!(call(&mut r, gbm, PRIME_IMPORT, &mut first), Ok(Some(0)));
        let mut again = [0, fd as u64];
        assert_eq!(call(&mut r, gbm, PRIME_IMPORT, &mut again), Ok(Some(0)));
        assert_eq!(first, again);
        let handle = first[0] as u32;
        assert_eq!(r.poll_objects.drm_mut(id).unwrap().buffers[&handle].view, view);
        assert_eq!(call(&mut r, gbm, 0xc0106445, &mut [handle as u64, 0]), Err(EINVAL));
        close_linux_fd(&mut r, 1, origin).unwrap();
        release_window(&mut r, fd);
        memfd::collect(&mut r, memory);
        assert!(r.poll_objects.render_leases.contains_key(&memory));
        assert_eq!(memfd::page(&r, memory, 0), Err(EFAULT));
        gpu::TRACE.with_borrow(|t| {
            assert_eq!(t.calls.iter().filter(|c| c[0] == api::OPEN).count(), 1);
            assert!(!t.calls.iter().any(|c| matches!(c[0], api::UNREF | api::ATTACH)));
        });
        if init {
            // A failed context creation leaves the file's handles intact.
            gpu::TRACE.with_borrow_mut(|t| t.open_error = Some(RequestError::Transport));
            assert_eq!(call(&mut r, gbm, CONTEXT, &mut args), Err(EIO));
            gpu::TRACE.with_borrow_mut(|t| {
                t.open_error = None;
                t.shared_blobs = !reject_attach;
            });
            let result = call(&mut r, gbm, CONTEXT, &mut args);
            let mut info = [handle as u64, 0];
            if reject_attach {
                assert_eq!(result, Err(EIO));
                assert_eq!(call(&mut r, gbm, 0xc0106445, &mut info), Err(EINVAL));
                assert_eq!(r.poll_objects.drm_mut(id).unwrap().buffers[&handle].view, view);
                gpu::TRACE.with_borrow(|t| {
                    assert!(t.calls.iter().any(|c| c[0] == api::CLOSE && c[1] == 94));
                    assert!(!t.calls.iter().any(|c| c[0] == api::UNREF));
                });
            } else {
                assert_eq!(result, Ok(Some(0)));
                assert_eq!(call(&mut r, gbm, 0xc0106445, &mut info), Ok(Some(0)));
                assert_eq!(info, [(78 << 32) | handle as u64, (2 << 32) | 8192]);
            }
            assert_eq!(memfd::page(&r, memory, 0), Err(EFAULT));
        }
        close_linux_fd(&mut r, 1, gbm).unwrap();
        memfd::collect(&mut r, memory);
        assert!(r.poll_objects.render_leases.is_empty());
        gpu::TRACE.with_borrow(|t| {
            assert_eq!(t.calls.iter().filter(|c| c[0] == api::ATTACH).count(), usize::from(init));
            let retired: Vec<_> = t.calls.iter().filter(|c| c[0] == api::UNREF).map(|c| c[1]).collect();
            assert_eq!(retired, if init && !reject_attach { vec![94, 93] } else { vec![93] });
        });
    }
}

#[test]
fn service_prime_attaches_the_same_memory_and_retires_destination_before_source() {
    use nanami_uapi::gpu::venus::render as api;
    use poll_objects::DmaBuf;
    gpu::TRACE.with_borrow_mut(|trace| {
        *trace = Default::default();
        trace.shared_blobs = true;
    });
    let mut r = runtime();
    let origin = virtgpu::open(&mut r, 1, 0).unwrap();
    let target = virtgpu::open(&mut r, 1, 0).unwrap();
    for fd in [origin, target] {
        let params = [1u64, 4, 2, 1];
        let mut args = [2, params.as_ptr() as u64];
        assert_eq!(call(&mut r, fd, CONTEXT, &mut args), Ok(Some(0)));
    }
    let mut result = 0u64;
    let mut query = [0x4e4e5342, (&raw mut result) as u64];
    assert_eq!(call(&mut r, target, 0xc0106443, &mut query), Ok(Some(0)));
    assert_eq!(result, 1);
    let mut create = [2 | (3 << 32), 0, 8192, 0, 0, 79];
    assert_eq!(call(&mut r, origin, BLOB, &mut create), Ok(Some(0)));
    let memory = *r.poll_objects.render_leases.keys().next().unwrap();
    let view = DmaBuf { memory, offset: 0, bytes: 8192, writable: true };
    let page = memfd::page(&r, memory, 1).unwrap();
    for bad in [DmaBuf { writable: false, ..view }, DmaBuf { bytes: 4096, ..view },
                DmaBuf { offset: 4096, bytes: 4096, ..view }] {
        let fd = eventfd::allocate(&mut r, 1, LinuxFileKind::DmaBuf, Object::DmaBuf(bad), 0).unwrap();
        assert_eq!(call(&mut r, target, PRIME_IMPORT, &mut [0, fd as u64]), Err(EACCES));
        release_window(&mut r, fd);
    }
    let fd = eventfd::allocate(&mut r, 1, LinuxFileKind::DmaBuf, Object::DmaBuf(view), 0).unwrap();
    close_linux_fd(&mut r, 1, origin).unwrap();
    let mut args = [0, fd as u64];
    assert_eq!(call(&mut r, target, PRIME_IMPORT, &mut args), Ok(Some(0)));
    let mut again = [0, fd as u64];
    assert_eq!(call(&mut r, target, PRIME_IMPORT, &mut again), Ok(Some(0)));
    assert_eq!(again, args);
    release_window(&mut r, fd);
    let target_device = r.poll_objects.drm_mut(r.files[target].resource).unwrap();
    let handle = args[0] as u32;
    assert_eq!(target_device.buffers[&handle].view, view);
    assert_eq!(target_device.render.as_ref().unwrap().resources[&handle].id, 78);
    assert_eq!(memfd::page(&r, memory, 1), Ok(page));
    gpu::TRACE.with_borrow(|t| {
        assert_eq!(t.calls.iter().filter(|c| c[0] == api::ATTACH).count(), 1);
        assert!(!t.calls.iter().any(|c| c[0] == api::UNREF));
    });
    close_linux_fd(&mut r, 1, target).unwrap();
    memfd::collect(&mut r, memory);
    assert!(r.poll_objects.render_leases.is_empty());
    gpu::TRACE.with_borrow(|t| {
        let unrefs: Vec<_> = t.calls.iter().copied().filter(|c| c[0] == api::UNREF).collect();
        assert_eq!(unrefs, [[api::UNREF, 94, 78, 0], [api::UNREF, 93, 78, 0]]);
    });
}

#[test]
fn native_gpu_session_uses_its_actual_resource_and_releases_on_last_memory_reference() {
    use nanami_uapi::gpu::venus::render as api;
    gpu::TRACE.with_borrow_mut(|trace| *trace = Default::default());
    let mut r = runtime();
    let master = eventfd::allocate(&mut r, 1, LinuxFileKind::Drm,
        Object::Drm(Device::new(1, true)), 0).unwrap();
    assert_eq!(call(&mut r, master, RECEIVE, &mut [0;6]), Err(EACCES));
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    let mut result = 0u64;
    let mut query = [0x4e4e424c, (&raw mut result) as u64];
    assert_eq!(call(&mut r, client, 0xc0106443, &mut query), Ok(Some(0)));
    assert_eq!(result, 1);
    let params = [1u64,4,2,64];
    let mut args = [2,params.as_ptr() as u64];
    assert_eq!(call(&mut r,client,CONTEXT,&mut args), Ok(Some(0)));
    assert_eq!(call(&mut r,client,CONTEXT,&mut args), Err(EBUSY));
    let mut create = [2 | (1 << 32), 0, 8192, 0, 0, 0];
    assert_eq!(call(&mut r,client,BLOB,&mut create), Ok(Some(0)));
    assert_eq!(create[1] >> 32, 78);
    let memory = *r.poll_objects.render_leases.keys().next().unwrap();
    let first = memfd::page(&r,memory,0).unwrap();
    let second = memfd::page(&r,memory,1).unwrap();
    assert_ne!(first, second);
    assert_eq!(memfd::page(&r,memory,2), Err(EFAULT));
    let bytes = [0x8246_9a7cu32];
    let mut submit = [6|(4u64<<32),bytes.as_ptr() as u64,0,0,2,0,0,0];
    assert_eq!(call(&mut r, client, EXEC, &mut submit),Ok(Some(0)));
    let fd = (submit[3] >> 32) as usize;
    let file = r.files[fd];
    assert_ne!(readiness::fd_readiness(&mut r,1,fd,file,LINUX_POLLIN,&mut false).unwrap() & LINUX_POLLIN, 0);
    assert!(r.readiness_waiters.gpu.is_empty());
    gpu::TRACE.with_borrow(|t| {
        assert_eq!(t.submits[0], bytes[0].to_le_bytes());
        assert_eq!(t.calls.last(),Some(&[api::SUBMIT,93,3,4]));
    });
    let view = poll_objects::DmaBuf { memory, offset:0,bytes:8192,writable:true };
    let export = r.poll_objects.insert(Object::DmaBuf(view)).unwrap();
    close_linux_fd(&mut r,1,client).unwrap();
    memfd::collect(&mut r,memory);
    assert_eq!(memfd::page(&r,memory,0),Ok(first));
    assert_eq!(r.poll_objects.render_leases.len(),1);
    r.poll_objects.remove(export);
    memfd::collect(&mut r,memory);
    assert!(r.poll_objects.render_leases.is_empty());
    gpu::TRACE.with_borrow(|t| {
        assert!(t.calls.ends_with(&[[api::UNREF,93,78,0],[api::CLOSE,93,0,0]]));
    });
}


#[test]
fn repeated_context_errors_have_bounded_diagnostics_per_session() {
    let mut queue = poll_objects::virtgpu::Queue::default();
    let reports: Vec<_> = (0..100)
        .filter_map(|_| queue.record_open_error(RequestError::Status(5)))
        .collect();
    assert_eq!(reports, [1, 16, 32, 64]);
    assert_eq!(queue.record_open_error(RequestError::Transport), Some(1));
    assert_eq!(queue.record_open_error(RequestError::Status(5)), Some(1));
}

#[test]
fn context_error_reporting_does_not_throttle_retries_or_hide_recovery() {
    use nanami_uapi::gpu::venus::render as api;
    gpu::TRACE.with_borrow_mut(|trace| {
        *trace = Default::default();
        trace.open_error = Some(RequestError::Status(5));
    });
    let mut r = runtime();
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    let broker = virtgpu::registered(&r, 1).unwrap();
    let params = [1u64, 4, 2, 64];
    let mut args = [2, params.as_ptr() as u64];
    for count in 1..=33 {
        assert_eq!(call(&mut r, client, CONTEXT, &mut args), Err(EIO));
        assert_eq!(broker.queue.borrow().open_errors, Some((RequestError::Status(5), count)));
    }
    gpu::TRACE.with_borrow_mut(|trace| trace.open_error = Some(RequestError::Transport));
    assert_eq!(call(&mut r, client, CONTEXT, &mut args), Err(EIO));
    assert_eq!(broker.queue.borrow().open_errors, Some((RequestError::Transport, 1)));
    gpu::TRACE.with_borrow_mut(|trace| trace.open_error = None);
    assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(Some(0)));
    assert_eq!(broker.queue.borrow().open_errors, None);
    gpu::TRACE.with_borrow(|trace| {
        assert_eq!(trace.calls.iter().filter(|c| c[0] == api::OPEN).count(), 35);
    });
}

#[test]
fn fdinfo_queries_only_a_supported_live_hardware_context() {
    use nanami_uapi::gpu::{renderer::ClientUsage, venus::render as api};
    let valid = ClientUsage { completed: 17, samples: 16, engine_ns: 6_000_000_001 }.encode();
    for usage in [None, Some(valid)] {
        gpu::TRACE.with_borrow_mut(|trace| {
            *trace = Default::default();
            trace.usage = usage;
        });
        let mut r = runtime();
        let master = eventfd::allocate(&mut r, 1, LinuxFileKind::Drm,
            Object::Drm(Device::new(1, true)), 0).unwrap();
        let client = virtgpu::open(&mut r, 1, 0).unwrap();
        let info = |r: &Runtime, fd| {
            let mut text = String::new();
            let id = r.linux_file(1, fd).unwrap().resource;
            virtgpu::write_fdinfo(r, id, &mut text).map(|()| text)
        };
        let calls = || gpu::TRACE.with_borrow(|t| t.calls.iter().filter(|c| c[0] == api::USAGE).count());
        assert!(info(&r, master).unwrap().starts_with("drm-driver:\tnanami\n"));
        let id = r.linux_file(1, client).unwrap().resource;
        let plain = format!("drm-driver:\tvirtio_gpu\ndrm-client-id:\t{id}\n");
        assert_eq!(info(&r, client), Ok(plain.clone()));
        assert_eq!(calls(), 0);
        let params = [1u64, 4, 2, 64];
        let mut args = [2, params.as_ptr() as u64];
        assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(Some(0)));
        if usage.is_some() {
            assert_eq!(info(&r, client), Ok(format!("{plain}drm-engine-render:\t6000000001 ns\n")));
            assert_eq!(calls(), 1);
            gpu::TRACE.with_borrow_mut(|trace| trace.usage = Some((0, 1)));
            assert_eq!(info(&r, client), Err(EIO));
        } else {
            assert_eq!(info(&r, client), Ok(plain));
            assert_eq!(calls(), 0);
        }
        assert!(gpu::TRACE.with_borrow(|trace| trace.submits.is_empty()));
    }
}

fn mapped_blob(r: &mut Runtime) -> (Word, u32) {
    let fd = virtgpu::open(r, 1, 0).unwrap();
    let params = [1u64, 4, 2, 64];
    assert_eq!(call(r, fd, CONTEXT, &mut [2, params.as_ptr() as u64]), Ok(Some(0)));
    let mut create = [2 | (1 << 32), 0, 8192, 0, 0, 0];
    assert_eq!(call(r, fd, BLOB, &mut create), Ok(Some(0)));
    (fd, create[1] as u32)
}

fn close_mapped_blob(r: &mut Runtime, fd: Word, handle: u32) -> Word {
    let id = r.files[fd].resource;
    let device = r.poll_objects.drm_mut(id).unwrap();
    let memory = device.buffers.remove(&handle).unwrap().view.memory;
    device.render.as_mut().unwrap().release(handle);
    virtgpu::driver::collect_buffer(r, id, memory);
    memory
}

#[test]
fn mapped_unref_queues_the_next_submission_and_recovers_from_a_lost_event() {
    use nanami_uapi::gpu::venus::render as api;
    let badge = api::FIRST_EVENT;
    for (reply, timeout, fail_timer) in [
        (badge, false, false), (badge, true, false), (badge, false, true),
        (0, false, false), (badge | (badge << 1), false, false), (8, false, false),
    ] {
        gpu::TRACE.with_borrow_mut(|t| {
            *t = Default::default();
            t.release = Some(reply);
        });
        let mut r = runtime();
        r.monotonic_tick_hz = 1000;
        let (client, handle) = mapped_blob(&mut r);
        close_mapped_blob(&mut r, client, handle);
        assert!(r.poll_objects.render_leases.is_empty());
        gpu::TRACE.with_borrow(|t| {
            assert_eq!(t.calls.last(), Some(&[api::UNREF, 93, 78, api::NOTIFY_UNREF]));
        });
        // No periodic wakeup for an idle adapter.
        assert_eq!(r.poll_objects.render_release_deadline, None);
        r.alarm_error = fail_timer;
        let mut command = [0x1234u32];
        let mut submit = [6 | (4u64 << 32), command.as_ptr() as u64, 0, 0, 2, 0, 0, 0];
        assert_eq!(call(&mut r, client, EXEC, &mut submit), Ok(Some(0)));
        command[0] = 0xffff;
        let fd = (submit[3] >> 32) as usize;
        let file = r.files[fd];
        let ready = |r: &mut Runtime| {
            readiness::fd_readiness(r, 1, fd, file, LINUX_POLLIN, &mut false).unwrap() & LINUX_POLLIN != 0
        };
        if reply == badge && !fail_timer {
            let deadline = r.poll_objects.render_release_deadline.unwrap();
            assert_eq!(deadline - r.monotonic_ticks, 128);
            assert_eq!(r.clock_deadline, Some(deadline));
            handle_readiness_notification(&mut r, badge << 1);
            r.monotonic_ticks = deadline - 1;
            virtgpu::driver::poll_timelines(&mut r);
            handle_readiness_changes(&mut r);
            assert!(!ready(&mut r));
            assert_eq!(r.poll_objects.render_waiters.len(), 1);
            gpu::TRACE.with_borrow(|t| assert!(t.submits.is_empty()));
            if timeout {
                r.monotonic_ticks = deadline;
                virtgpu::driver::poll_timelines(&mut r);
            } else {
                handle_readiness_notification(&mut r, badge);
            }
            handle_readiness_changes(&mut r);
        }
        assert!(ready(&mut r));
        assert!(r.poll_objects.render_waiters.is_empty());
        assert_eq!(r.poll_objects.render_release_deadline, None);
        handle_readiness_notification(&mut r, badge);
        handle_readiness_changes(&mut r);
        gpu::TRACE.with_borrow(|t| assert_eq!(t.submits, [0x1234u32.to_le_bytes()]));
        assert_eq!(command[0], 0xffff);
    }
}

#[test]
fn closing_a_second_mapped_buffer_keeps_the_supervisor_off_the_busy_port() {
    use nanami_uapi::gpu::venus::render as api;
    let badge = api::FIRST_EVENT;
    for (close_device, expire, fail_timer) in [
        (false, false, false), (true, false, false), (false, true, false), (false, false, true),
    ] {
        gpu::TRACE.with_borrow_mut(|t| {
            *t = Default::default();
            t.release = Some(badge);
        });
        let mut r = runtime();
        r.monotonic_tick_hz = 1000;
        let (client, handle) = mapped_blob(&mut r);
        let id = r.files[client].resource;
        // A previous mapped UNREF has revoked the pages but still needs the port.
        r.poll_objects.render_adapter.get().unwrap().release_badge.as_ref().unwrap().set(badge);
        r.alarm_error = fail_timer;
        let memory = close_mapped_blob(&mut r, client, handle);
        assert!(r.poll_objects.render_leases.is_empty());
        assert!(r.poll_objects.get(memory).is_none());
        let calls = |op| gpu::TRACE.with_borrow(|t| t.calls.iter().filter(|c| c[0] == op).count());
        if !fail_timer {
            assert_eq!(calls(api::UNREF), 0);
            let deadline = r.poll_objects.render_release_deadline.unwrap();
            if close_device {
                r.poll_objects.remove(id);
                assert_eq!(calls(api::CLOSE), 0);
            }
            handle_readiness_notification(&mut r, badge << 1);
            handle_readiness_changes(&mut r);
            assert_eq!(calls(api::UNREF), 0);
            if expire {
                r.monotonic_ticks = deadline;
                virtgpu::driver::poll_timelines(&mut r);
            } else {
                handle_readiness_notification(&mut r, badge);
            }
            handle_readiness_changes(&mut r);
        }
        assert_eq!(calls(api::UNREF), 1);
        assert_eq!(calls(api::CLOSE), usize::from(close_device));
        assert!(r.poll_objects.render_waiters.is_empty());
        assert_eq!(r.poll_objects.render_release_deadline, None);
        handle_readiness_notification(&mut r, badge);
        handle_readiness_changes(&mut r);
        assert_eq!(calls(api::UNREF), 1);
    }
}

#[test]
fn consecutive_buffer_releases_preserve_the_order_of_submissions() {
    use nanami_uapi::gpu::venus::render as api;
    let badge = api::FIRST_EVENT;
    gpu::TRACE.with_borrow_mut(|t| {
        *t = Default::default();
        t.release = Some(badge);
    });
    let mut r = runtime();
    r.monotonic_tick_hz = 1000;
    let handles = [mapped_blob(&mut r), mapped_blob(&mut r)];
    let trace = || gpu::TRACE.with_borrow(|t| {
        t.calls.iter().filter(|c| matches!(c[0], api::SUBMIT | api::UNREF))
            .map(|c| (c[0], c[1])).collect::<Vec<_>>()
    });
    let target = handles[1].0;
    for (client, handle) in handles {
        close_mapped_blob(&mut r, client, handle);
        let command = [0x1234u32];
        let mut args = [4u64 << 32, command.as_ptr() as u64, 0, 0, 0, 0, 0, 0];
        assert_eq!(call(&mut r, target, EXEC, &mut args), Ok(Some(0)));
    }
    let ordered = [(api::UNREF, 93), (api::SUBMIT, 94), (api::UNREF, 94), (api::SUBMIT, 94)];
    assert_eq!(trace(), ordered[..1]);
    for count in [3, 4] {
        handle_readiness_notification(&mut r, badge);
        handle_readiness_changes(&mut r);
        assert_eq!(trace(), ordered[..count]);
    }
    assert!(r.poll_objects.render_waiters.is_empty());
    assert_eq!(r.poll_objects.render_release_deadline, None);
}

#[test]
fn a_full_service_queue_waits_for_the_current_unmap_before_returning_eagain() {
    use nanami_uapi::gpu::venus::render as api;
    use poll_objects::virtgpu::MAX_JOBS;
    for timeout in [false, true] {
        gpu::TRACE.with_borrow_mut(|t| {
            *t = Default::default();
            t.release = Some(api::FIRST_EVENT);
        });
        let mut r = runtime();
        r.monotonic_tick_hz = 1000;
        let fd = virtgpu::open(&mut r, 1, 0).unwrap();
        let params = [1u64, 4];
        assert_eq!(call(&mut r, fd, CONTEXT, &mut [1, params.as_ptr() as u64]), Ok(Some(0)));
        let adapter = r.poll_objects.render_adapter.get().unwrap();
        adapter.release_badge.as_ref().unwrap().set(api::FIRST_EVENT);
        let command = [0x1234u32];
        let mut args = [4u64 << 32, command.as_ptr() as u64, 0, 0, 0, 0, 0, 0];
        for _ in 0..MAX_JOBS {
            assert_eq!(call(&mut r, fd, EXEC, &mut args), Ok(Some(0)));
        }
        let end = r.poll_objects.render_release_deadline.unwrap();
        args[0] |= 2; // FENCE_OUT
        args[3] = u64::from(u32::MAX) << 32;
        r.files[fd].flags |= LINUX_O_NONBLOCK;
        assert_eq!(call(&mut r, fd, EXEC, &mut args), Err(EAGAIN));
        r.files[fd].flags &= !LINUX_O_NONBLOCK;
        assert_eq!(call(&mut r, fd, EXEC, &mut args), Ok(None));
        assert_eq!(drm_sync::retry(&mut r, 1, Some(end)), Ok(None));
        if timeout {
            r.monotonic_ticks = end;
            virtgpu::driver::poll_timelines(&mut r);
        } else {
            handle_readiness_notification(&mut r, api::FIRST_EVENT);
        }
        assert_eq!(drm_sync::retry(&mut r, 1, Some(end)), Err(EAGAIN));
        handle_readiness_changes(&mut r);
        assert!(r.readiness_waiters.drm_sync.is_empty());
        assert_eq!(args[3] >> 32, u64::from(u32::MAX));
        gpu::TRACE.with_borrow(|t| assert_eq!(t.submits.len(), MAX_JOBS));
        assert_eq!(call(&mut r, fd, EXEC, &mut args), Ok(Some(0)));
        assert_ne!(args[3] >> 32, u64::from(u32::MAX));
        gpu::TRACE.with_borrow(|t| assert_eq!(t.submits.len(), MAX_JOBS + 1));
    }
}

#[test]
fn a_rejected_prime_range_does_not_lose_the_renderer_while_an_unmap_is_pending() {
    use nanami_uapi::gpu::venus::render as api;
    for queued in [false, true] {
        gpu::TRACE.with_borrow_mut(|trace| {
            *trace = Default::default();
            trace.shared_blobs = true;
            trace.release = Some(api::FIRST_EVENT);
        });
        let mut r = runtime();
        r.monotonic_tick_hz = 1000;
        let client = virtgpu::open(&mut r, 1, 0).unwrap();
        let params = [1u64, 4];
        assert_eq!(call(&mut r, client, CONTEXT, &mut [1, params.as_ptr() as u64]), Ok(Some(0)));
        // A memfd window is not a complete, shareable service allocation.
        let (fd, _) = import_window(&mut r);
        let mut args = [0, fd as u64];
        if queued {
            r.poll_objects.render_adapter.get().unwrap().release_badge.as_ref().unwrap().set(api::FIRST_EVENT);
            assert_eq!(call(&mut r, client, PRIME_IMPORT, &mut args), Ok(None));
            handle_readiness_notification(&mut r, api::FIRST_EVENT);
            handle_readiness_changes(&mut r);
            RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(EACCES as isize)));
            assert!(r.readiness_waiters.gpu.is_empty());
        } else {
            assert_eq!(call(&mut r, client, PRIME_IMPORT, &mut args), Err(EACCES));
        }
        release_window(&mut r, fd);
        assert_eq!(args[0], 0);
        gpu::TRACE.with_borrow(|t| assert!(!t.calls.iter().any(|c| c[0] == api::ATTACH)));
        let mut create = [2 | (1 << 32), 0, 8192, 0, 0, 0];
        assert_eq!(call(&mut r, client, BLOB, &mut create), Ok(Some(0)));
        assert_eq!(create[1] >> 32, 78);
    }
}

#[test]
fn rejected_queued_blob_copyout_releases_only_the_new_buffer() {
    use nanami_uapi::gpu::venus::render as api;
    gpu::TRACE.with_borrow_mut(|trace| {
        *trace = Default::default();
        trace.release = Some(api::FIRST_EVENT);
    });
    let mut r = runtime();
    r.monotonic_tick_hz = 1000;
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    let params = [1u64, 4];
    assert_eq!(call(&mut r, client, CONTEXT, &mut [1, params.as_ptr() as u64]), Ok(Some(0)));
    r.poll_objects.render_adapter.get().unwrap().release_badge.as_ref().unwrap().set(api::FIRST_EVENT);
    let mut create = [2 | (1 << 32), 0, 8192, 0, 0, 0];
    assert_eq!(call(&mut r, client, BLOB, &mut create), Ok(None));
    // The ioctl argument became inaccessible while waiting for the service.
    COPYOUT_ATTEMPTS.with(|n| n.set(0));
    COPYOUT_FAIL_AT.with(|at| at.set(Some(0)));
    handle_readiness_notification(&mut r, api::FIRST_EVENT);
    handle_readiness_changes(&mut r);
    COPYOUT_FAIL_AT.with(|at| at.set(None));
    RETURNS.with_borrow(|ret| assert_eq!(ret.last().unwrap().1, -(EFAULT as isize)));
    assert_eq!(create[1], 0);
    assert!(r.poll_objects.render_leases.is_empty());
    gpu::TRACE.with_borrow(|t| assert_eq!(t.calls.iter().filter(|c| c[0] == api::UNREF).count(), 1));
    // Unmapping the rejected buffer may itself have left a release pending.
    handle_readiness_notification(&mut r, api::FIRST_EVENT);
    assert_eq!(call(&mut r, client, BLOB, &mut create), Ok(Some(0)));
    assert_eq!(create[1] >> 32, 78);
}

#[test]
fn one_release_gates_memory_requests_and_fence_polls_on_the_same_port() {
    use nanami_uapi::gpu::venus::render as api;
    gpu::TRACE.with_borrow_mut(|t| {
        *t = Default::default();
        t.timelines = true;
        t.notice = Some(api::FIRST_EVENT);
        t.release = Some(api::FIRST_EVENT << 1);
    });
    let mut r = runtime();
    r.monotonic_tick_hz = 1000;
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    let params = [1u64, 4, 2, 64];
    assert_eq!(call(&mut r, client, CONTEXT, &mut [2, params.as_ptr() as u64]), Ok(Some(0)));
    assert_eq!(call(&mut r, client, EXEC, &mut [6, 0, 0, 0, 1, 0, 0, 0]), Ok(Some(0)));
    let calls = |op| gpu::TRACE.with_borrow(|t| t.calls.iter().filter(|c| c[0] == op).count());
    assert_eq!(calls(api::DEFER), 1);
    // A different context is tearing down a mapping on this service.
    let badge = api::FIRST_EVENT << 1;
    r.poll_objects.render_adapter.get().unwrap().release_badge.as_ref().unwrap().set(badge);
    let mut create = [2 | (1 << 32), 0, 8192, 0, 0, 0];
    assert_eq!(call(&mut r, client, BLOB, &mut create), Ok(None));
    assert_eq!(calls(api::BLOB), 0);
    let deadline = r.poll_objects.render_release_deadline.unwrap();
    r.monotonic_ticks = r.poll_objects.render_timelines[0].deadline;
    virtgpu::driver::poll_timelines(&mut r);
    handle_readiness_notification(&mut r, api::FIRST_EVENT);
    handle_readiness_changes(&mut r);
    assert_eq!(calls(api::POLL), 0);
    assert_eq!(calls(api::BLOB), 0);
    assert_eq!(r.poll_objects.render_release_deadline, Some(deadline));
    assert!(r.poll_objects.render_timelines[0].deadline > r.monotonic_ticks);
    assert_eq!(r.poll_objects.render_timelines[0].flights.len(), 1);
    handle_readiness_notification(&mut r, badge);
    handle_readiness_changes(&mut r);
    assert_eq!(calls(api::BLOB), 1);
    assert_eq!(create[1] >> 32, 78);
    assert!(r.readiness_waiters.gpu.is_empty());
    assert_eq!(calls(api::POLL), 0);
    gpu::TRACE.with_borrow_mut(|t| t.retired = (1, 0));
    r.monotonic_ticks = r.poll_objects.render_timelines[0].deadline;
    virtgpu::driver::poll_timelines(&mut r);
    assert_eq!(calls(api::POLL), 1);
    assert!(r.poll_objects.render_timelines.is_empty());
}

#[test]
fn service_fence_notification_selects_one_timeline_and_requires_confirmed_retirement() {
    use nanami_uapi::gpu::venus::render as api;
    for badge in [api::FIRST_EVENT, api::EVENT_MASK, 0, 1 << 32] {
        gpu::TRACE.with_borrow_mut(|trace| {
            *trace = Default::default();
            trace.timelines = true;
            trace.notice = Some(badge);
        });
        let mut r = runtime();
        r.monotonic_tick_hz = 1000;
        let client = virtgpu::open(&mut r, 1, 0).unwrap();
        let params = [1u64, 4, 2, 64];
        let mut args = [2, params.as_ptr() as u64];
        assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(Some(0)));
        let mut result = 0u64;
        let mut query = [0x4e4e5342, (&raw mut result) as u64];
        assert_eq!(call(&mut r, client, 0xc0106443, &mut query), Ok(Some(0)));
        assert_eq!(result, api::CONTEXT_FENCES as u64);
        let calls = |op| gpu::TRACE.with_borrow(|t| t.calls.iter().filter(|c| c[0] == op).count());
        assert_eq!(calls(api::WATCH), 0);
        for ring in [1, 2] {
            let mut submit = [6, 0, 0, 0, ring, 0, 0, 0];
            assert_eq!(call(&mut r, client, EXEC, &mut submit), Ok(Some(0)));
        }
        assert_eq!(calls(api::WATCH), 1);
        let deadline = r.poll_objects.render_timelines[0].deadline;
        let valid = badge == api::FIRST_EVENT;
        assert_eq!(deadline - r.monotonic_ticks, if valid { 16 } else { 1 });
        handle_readiness_notification(&mut r, api::FIRST_EVENT << 1);
        assert_eq!(calls(api::POLL), 0);
        handle_readiness_notification(&mut r, api::FIRST_EVENT);
        assert_eq!(calls(api::POLL), usize::from(valid));
        assert_eq!(r.poll_objects.render_timelines[0].flights.len(), 2);
        assert_eq!(r.poll_objects.render_timelines[0].deadline, deadline);
        if valid {
            gpu::TRACE.with_borrow_mut(|t| t.retired = (1, 0));
            handle_readiness_notification(&mut r, api::EVENT_MASK);
            assert_eq!(r.poll_objects.render_timelines[0].flights.len(), 1);
        }
        // Lose the last edge. The watchdog must still free the pins.
        gpu::TRACE.with_borrow_mut(|t| t.retired = (if valid { 2 } else { 3 }, 0));
        r.monotonic_ticks = deadline;
        virtgpu::driver::poll_timelines(&mut r);
        assert!(r.poll_objects.render_timelines.is_empty());
        let before = calls(api::POLL);
        handle_readiness_notification(&mut r, api::FIRST_EVENT);
        assert_eq!(calls(api::POLL), before);
    }
}

#[test]
fn service_timelines_publish_pending_sync_files_and_reap_only_completed_points() {
    use nanami_uapi::gpu::venus::render as api;
    gpu::TRACE.with_borrow_mut(|trace| {
        *trace = Default::default();
        trace.timelines = true;
    });
    let mut r = runtime();
    r.monotonic_tick_hz = 1000;
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    let params = [1u64, 4, 2, 64];
    let mut args = [2, params.as_ptr() as u64];
    assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(Some(0)));
    let mut fds = vec![];
    for ring in [3, 5, 0] {
        let mut submit = [6, 0, 0, 0, ring, 0, 0, 0];
        assert_eq!(call(&mut r, client, EXEC, &mut submit), Ok(Some(0)));
        fds.push((submit[3] >> 32) as usize);
    }
    let ready = |r: &mut Runtime, n: usize| {
        let fd = fds[n];
        let file = r.files[fd];
        readiness::fd_readiness(r, 1, fd, file, LINUX_POLLIN, &mut false).unwrap() & LINUX_POLLIN != 0
    };
    assert!(ready(&mut r, 2));
    assert!(!ready(&mut r, 0) && !ready(&mut r, 1));
    close_linux_fd(&mut r, 1, client).unwrap();
    assert_eq!(r.poll_objects.render_timelines.len(), 1);
    let tick = |r: &mut Runtime| {
        r.monotonic_ticks = r.poll_objects.render_timelines[0].deadline;
        virtgpu::driver::poll_timelines(r);
    };
    virtgpu::driver::poll_timelines(&mut r);
    gpu::TRACE.with_borrow(|t| assert_eq!(t.calls.last(), Some(&[api::SUBMIT, 93, 1, 0])));
    tick(&mut r);
    assert_eq!(r.poll_objects.render_timelines[0].deadline, r.monotonic_ticks + 2);
    gpu::TRACE.with_borrow_mut(|t| t.retired = (2, 0));
    tick(&mut r);
    assert!(ready(&mut r, 1) && !ready(&mut r, 0));
    gpu::TRACE.with_borrow_mut(|t| t.retired = (1, 0));
    tick(&mut r);
    assert!(ready(&mut r, 0));
    assert!(r.poll_objects.render_timelines.is_empty());
    gpu::TRACE.with_borrow(|t| {
        assert_eq!(t.calls.iter().filter(|c| c[0] == api::POLL).count(), 3);
        assert_eq!(t.calls.last(), Some(&[api::CLOSE, 93, 0, 0]));
    });
}

#[test]
fn render_discovery_retries_missing_venus_and_caches_only_verified_capabilities() {
    use nanami_uapi::gpu::venus::render as api;
    let mut r = runtime();
    gpu::TRACE.with_borrow_mut(|t| {
        *t = Default::default();
        t.unavailable = true;
    });
    assert!(!virtgpu::available(&r, None));
    assert_eq!(virtgpu::open(&mut r, 1, 0), Err(ENODEV));
    assert!(r.poll_objects.render_providers.is_empty());
    assert!(r.poll_objects.is_empty());
    gpu::TRACE.with_borrow_mut(|t| {
        t.unavailable = false;
        t.calls.clear();
    });
    assert!(virtgpu::available(&r, None));
    assert!(virtgpu::available(&r, Some(1)));
    assert!(r.poll_objects.render_providers.is_empty());
    assert!(r.poll_objects.is_empty());
    let client = virtgpu::open(&mut r, 1, 0).unwrap();
    let mut caps = [0u64];
    let mut query = [4, caps.as_mut_ptr() as u64, 8];
    assert_eq!(call(&mut r, client, 0xc0186449, &mut query), Ok(Some(0)));
    assert_eq!(caps, [0x1948]);
    close_linux_fd(&mut r, 1, client).unwrap();
    assert!(r.poll_objects.is_empty());
    let reopened = virtgpu::open(&mut r, 1, 0).unwrap();
    close_linux_fd(&mut r, 1, reopened).unwrap();
    gpu::TRACE.with_borrow(|t| {
        assert_eq!(t.calls.iter().map(|c| c[0]).collect::<Vec<_>>(), [api::CAPS, api::FEATURES]);
    });
}

#[test]
fn render_sessions_share_immutable_caps_only_and_do_not_require_a_master() {
    use std::rc::Rc;
    gpu::TRACE.with_borrow_mut(|t| *t = Default::default());
    let mut r = runtime();
    r.managed[1].pid = 2;
    let first = virtgpu::open(&mut r, 1, 0).unwrap();
    let second = virtgpu::open(&mut r, 2, 0).unwrap();
    let a = virtgpu::registered(&r, 1).unwrap();
    let b = virtgpu::registered(&r, 2).unwrap();
    assert!(Rc::ptr_eq(&a.caps, &b.caps));
    assert!(!Rc::ptr_eq(&a, &b));
    assert!(r.poll_objects.iter().all(|(_, object)| matches!(object,
        Object::Drm(d) if !d.master && d.broker.is_none() && d.render.is_some())));
    let old = LinuxSyscallContext { number: 16, args: [first, 0x4e76, 0, 0, 0, 0] };
    assert!(!virtgpu::is_request(&r, 1, &old));
    let master = eventfd::allocate(&mut r, 1, LinuxFileKind::Drm,
        Object::Drm(Device::new(1, true)), 0).unwrap();
    assert_eq!(call(&mut r, master, REGISTER, &mut [0; 2]), Err(EACCES));
    close_linux_fd(&mut r, 1, master).unwrap();
    assert!(Rc::ptr_eq(&a, &virtgpu::registered(&r, 1).unwrap()));
    drop(a);
    r.poll_objects.render_providers.remove(&1);
    let mut value = 0u64;
    let mut query = [3, (&raw mut value) as u64];
    assert_eq!(call(&mut r, first, 0xc0106443, &mut query), Err(ENODEV));
    assert_eq!(call_for(&mut r, 2, second, 0xc0106443, &mut query), Ok(Some(0)));
    let replacement = virtgpu::open(&mut r, 1, 0).unwrap();
    assert_eq!(call(&mut r, first, 0xc0106443, &mut query), Err(ENODEV));
    assert_eq!(call(&mut r, replacement, 0xc0106443, &mut query), Ok(Some(0)));
}

#[test]
fn worker_exit_never_redirects_its_session_to_another_renderer() {
    let mut r = runtime();
    gpu::TRACE.with_borrow_mut(|t| *t = Default::default());
    let (worker, client) = register(&mut r, 1);
    assert!(virtgpu::available(&r, Some(1)));
    close_linux_fd(&mut r, 1, worker).unwrap();
    assert!(!virtgpu::available(&r, Some(1)));
    assert_eq!(virtgpu::open(&mut r, 1, 0), Err(ENODEV));
    close_linux_fd(&mut r, 1, client).unwrap();
    gpu::TRACE.with_borrow(|t| assert!(t.calls.is_empty()));
}

#[test]
fn posted_ring_kicks_fall_back_on_saturation_and_never_replay_after_a_wake_error() {
    use nanami_uapi::gpu::{ring_notifications::CAPACITY, venus::render as api};
    for (rings, deny, fail) in [(false, false, false), (true, true, false), (true, false, true), (true, false, false)] {
        gpu::TRACE.with_borrow_mut(|trace| {
            *trace = Default::default();
            trace.rings = rings;
            trace.deny_rings = deny;
            trace.fail_wake = fail;
        });
        let mut r = runtime();
        let client = virtgpu::open(&mut r, 1, 0).unwrap();
        let params = [1u64, 4, 2, 64];
        let mut args = [2, params.as_ptr() as u64];
        assert_eq!(call(&mut r, client, CONTEXT, &mut args), Ok(Some(0)));
        let mut expected = Vec::new();
        let mut send = |seq: u32, ring: u64, flags: u64| {
            let bytes = [190, 0, seq + 7, 9, seq, 0];
            expected.push(bytes.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<_>>());
            let mut exec = [flags | (24u64 << 32), bytes.as_ptr() as u64, 0, 0, ring, 0, 0, 0];
            assert_eq!(call(&mut r, client, EXEC, &mut exec), Ok(Some(0)));
        };
        for seq in 0..=CAPACITY {
            send(seq, 0, 4);
        }
        send(20, 2, 4);
        send(21, 0, 6);
        send(22, 0, 4);
        close_linux_fd(&mut r, 1, client).unwrap();
        gpu::TRACE.with_borrow(|trace| {
            assert_eq!(trace.submits, expected);
            let issued = CAPACITY as usize + 2;
            let count = |op| trace.calls.iter().filter(|m| m[0] == op).count();
            let wakes = if !rings || deny { 0 } else if fail { issued } else { issued - 1 };
            assert_eq!(trace.wakes, wakes);
            assert_eq!(count(api::FLUSH_QUEUED), if fail { issued } else { 0 });
            assert_eq!(count(api::SUBMIT), expected.len() - wakes);
        });
    }
}

fn queued_blob_context(badge: Word, deny: bool) -> (Runtime, Word) {
    gpu::TRACE.with_borrow_mut(|t| {
        *t = Default::default();
        t.blob_notice = Some(badge);
        t.rings = true;
        t.deny_rings = deny;
    });
    let mut r = runtime();
    r.monotonic_tick_hz = 1000;
    let fd = virtgpu::open(&mut r, 1, 0).unwrap();
    let params = [1u64, 4];
    assert_eq!(call(&mut r, fd, CONTEXT, &mut [1, params.as_ptr() as u64]), Ok(Some(0)));
    (r, fd)
}

#[test]
fn queued_blob_requires_the_reply_before_notifying_the_guest() {
    use nanami_uapi::gpu::venus::render as api;
    let badge = api::FIRST_EVENT;
    for (timeout, fail_wake) in [(false, false), (true, false), (false, true)] {
        let (mut r, fd) = queued_blob_context(badge, false);
        gpu::TRACE.with_borrow_mut(|t| t.fail_wake = fail_wake);
        let mut create = [2 | (1 << 32), 0, 1024 * 1024, 0, 0, 3];
        assert_eq!(call(&mut r, fd, BLOB, &mut create), Ok(None));
        if !fail_wake {
            let deadline = r.poll_objects.render_release_deadline.unwrap();
            assert_eq!(r.clock_deadline, Some(deadline));
            handle_readiness_notification(&mut r, badge << 1);
            r.monotonic_ticks = deadline - 1;
            virtgpu::driver::poll_timelines(&mut r);
            handle_readiness_changes(&mut r);
            assert_eq!(create[1], 0);
            assert!(r.poll_objects.render_leases.is_empty());
            gpu::TRACE.with_borrow(|t| assert_eq!(t.calls.last().unwrap()[0], api::QUEUE_BLOB));
            if timeout {
                r.monotonic_ticks = deadline;
                virtgpu::driver::poll_timelines(&mut r);
            } else {
                handle_readiness_notification(&mut r, badge);
            }
        }
        handle_readiness_notification(&mut r, badge);
        handle_readiness_changes(&mut r);
        assert_eq!(r.poll_objects.render_release_deadline, None);
        assert_eq!(create[1] >> 32, 78);
        RETURNS.with_borrow(|ret| assert_eq!(ret.as_slice(), [(101, 0)]));
        assert_eq!(r.poll_objects.render_leases.len(), 1);
        close_mapped_blob(&mut r, fd, create[1] as u32);
        gpu::TRACE.with_borrow(|t| {
            assert_eq!(t.wakes, 1);
            let ops: Vec<_> = t.calls.iter().map(|c| c[0]).collect();
            assert!(ops.ends_with(&[api::QUEUE_BLOB, api::TAKE_BLOB, api::UNREF]));
        });
    }
}

#[test]
fn queued_blob_fallback_is_only_before_submission() {
    use nanami_uapi::gpu::venus::render as api;
    for deny in [false, true] {
        let (mut r, fd) = queued_blob_context(0, deny);
        let mut create = [2 | (1 << 32), 0, 1024 * 1024, 0, 0, 0];
        let result = call(&mut r, fd, BLOB, &mut create).unwrap();
        if result.is_none() {
            handle_readiness_changes(&mut r);
            RETURNS.with_borrow(|ret| assert_eq!(ret.as_slice(), [(101, 0)]));
        }
        assert_eq!(create[1] >> 32, 78);
        gpu::TRACE.with_borrow(|t| {
            assert_eq!(t.wakes, 0);
            let count = |op| t.calls.iter().filter(|c| c[0] == op).count();
            assert_eq!((count(api::QUEUE_BLOB), count(api::BLOB)), (usize::from(!deny), 1));
        });
    }
}

#[test]
fn queued_blob_drops_a_late_lease_and_does_not_copy_into_a_cancelled_request() {
    use nanami_uapi::gpu::venus::render as api;
    for cancelled in [true, false] {
        let (mut r, fd) = queued_blob_context(api::FIRST_EVENT, false);
        let mut create = [2 | (1 << 32), 0, 1024 * 1024, 0, 0, 0];
        assert_eq!(call(&mut r, fd, BLOB, &mut create), Ok(None));
        if cancelled {
            r.clear_readiness_wait(1);
        } else {
            COPYOUT_ATTEMPTS.with(|n| n.set(0));
            COPYOUT_FAIL_AT.with(|at| at.set(Some(0)));
        }
        handle_readiness_notification(&mut r, api::FIRST_EVENT);
        handle_readiness_changes(&mut r);
        COPYOUT_FAIL_AT.with(|at| at.set(None));
        assert_eq!(create[1], 0);
        assert!(r.poll_objects.render_leases.is_empty());
        RETURNS.with_borrow(|ret| {
            if cancelled { assert!(ret.is_empty()); }
            else { assert_eq!(ret.as_slice(), [(101, -(EFAULT as isize))]); }
        });
        gpu::TRACE.with_borrow(|t| {
            assert_eq!(t.calls.iter().filter(|c| c[0] == api::TAKE_BLOB).count(), 1);
            assert_eq!(t.calls.iter().filter(|c| c[0] == api::UNREF).count(), 1);
        });
    }
}

#[test]
fn queued_blob_transport_failure_is_not_replayed() {
    use nanami_uapi::gpu::venus::render as api;
    let (mut r, fd) = queued_blob_context(api::FIRST_EVENT, false);
    gpu::TRACE.with_borrow_mut(|t| t.blob_error = Some(RequestError::Transport));
    let mut create = [2 | (1 << 32), 0, 1024 * 1024, 0, 0, 0];
    assert_eq!(call(&mut r, fd, BLOB, &mut create), Ok(None));
    for _ in 0..2 {
        handle_readiness_notification(&mut r, api::FIRST_EVENT);
        handle_readiness_changes(&mut r);
    }
    RETURNS.with_borrow(|ret| assert_eq!(ret.as_slice(), [(101, -(EIO as isize))]));
    assert_eq!(create[1], 0);
    assert!(r.poll_objects.render_leases.is_empty());
    assert!(r.poll_objects.render_blob.is_none());
    assert!(r.poll_objects.render_release_deadline.is_none());
    assert_eq!(call(&mut r, fd, BLOB, &mut create), Err(EIO));
    gpu::TRACE.with_borrow(|t| {
        let ops: Vec<_> = t.calls.iter().map(|c| c[0])
            .filter(|&op| matches!(op, api::QUEUE_BLOB | api::TAKE_BLOB | api::BLOB | api::UNREF))
            .collect();
        assert_eq!(ops, [api::QUEUE_BLOB, api::TAKE_BLOB]);
    });
}

#[test]
fn queued_blob_reserves_capacity_and_orders_following_submissions() {
    use nanami_uapi::gpu::venus::render as api;
    use poll_objects::virtgpu::MAX_JOBS;
    let (mut r, fd) = queued_blob_context(api::FIRST_EVENT, false);
    let mut create = [2 | (1 << 32), 0, 1024 * 1024, 0, 0, 0];
    assert_eq!(call(&mut r, fd, BLOB, &mut create), Ok(None));
    r.files[fd].flags |= LINUX_O_NONBLOCK;
    let command = [0x1234u32];
    let mut args = [4u64 << 32, command.as_ptr() as u64, 0, 0, 0, 0, 0, 0];
    for _ in 1..MAX_JOBS {
        assert_eq!(call(&mut r, fd, EXEC, &mut args), Ok(Some(0)));
    }
    assert_eq!(call(&mut r, fd, EXEC, &mut args), Err(EAGAIN));
    let count = |op| gpu::TRACE.with_borrow(|t| t.calls.iter().filter(|c| c[0] == op).count());
    assert_eq!(count(api::SUBMIT), 0);
    handle_readiness_notification(&mut r, api::FIRST_EVENT);
    handle_readiness_changes(&mut r);
    assert_eq!(count(api::TAKE_BLOB), 1);
    assert_eq!(count(api::SUBMIT), MAX_JOBS - 1);
    assert!(r.poll_objects.render_waiters.is_empty());
    assert_eq!(create[1] >> 32, 78);
}

#[test]
fn queued_blob_abandoned_waiter_has_no_right_to_copyout() {
    use nanami_uapi::gpu::venus::render as api;
    let (mut r, fd) = queued_blob_context(api::FIRST_EVENT, false);
    let mut create = [2 | (1 << 32), 0, 1024 * 1024, 0, 0, 0];
    assert_eq!(call(&mut r, fd, BLOB, &mut create), Ok(None));
    // Cancellation owns a final reference while removing the task's wait.
    let old = r.readiness_waiters.gpu.values().next().unwrap().clone();
    r.clear_readiness_wait(1);
    handle_readiness_notification(&mut r, api::FIRST_EVENT);
    handle_readiness_changes(&mut r);
    assert_eq!(create[1], 0);
    assert_eq!(old.status.get(), None);
    RETURNS.with_borrow(|ret| assert!(ret.is_empty()));
    assert!(r.poll_objects.render_leases.is_empty());
    gpu::TRACE.with_borrow(|t| {
        assert_eq!(t.calls.iter().filter(|c| c[0] == api::TAKE_BLOB).count(), 1);
        assert_eq!(t.calls.iter().filter(|c| c[0] == api::UNREF).count(), 1);
    });
}

#[test]
fn queued_blob_closing_the_context_cannot_redirect_a_late_grant() {
    use nanami_uapi::gpu::venus::render as api;
    let (mut r, fd) = queued_blob_context(api::FIRST_EVENT, false);
    let mut create = [2 | (1 << 32), 0, 1024 * 1024, 0, 0, 0];
    assert_eq!(call(&mut r, fd, BLOB, &mut create), Ok(None));
    close_linux_fd(&mut r, 1, fd).unwrap();
    let next = virtgpu::open(&mut r, 1, 0).unwrap();
    assert_eq!(next, fd);
    handle_readiness_notification(&mut r, api::FIRST_EVENT);
    handle_readiness_changes(&mut r);
    assert_eq!(create[1], 0);
    assert!(r.poll_objects.render_leases.is_empty());
    RETURNS.with_borrow(|ret| assert!(matches!(ret.as_slice(), [(101, v)] if *v < 0)));
    gpu::TRACE.with_borrow(|t| {
        let ops: Vec<_> = t.calls.iter().map(|c| c[0]).collect();
        assert!(ops.ends_with(&[api::TAKE_BLOB, api::UNREF, api::CLOSE]));
    });
}

#[test]
fn queued_blob_cannot_outlive_a_failed_watchdog() {
    use nanami_uapi::gpu::venus::render as api;
    let (mut r, fd) = queued_blob_context(api::FIRST_EVENT, false);
    // Queue behind a previous release, then fail the watchdog re-arm.
    let block = api::FIRST_EVENT << 1;
    let release = std::rc::Rc::new(std::cell::Cell::new(block));
    r.poll_objects.render_adapter.get_mut().unwrap().release_badge = Some(release);
    let mut create = [2 | (1 << 32), 0, 1024 * 1024, 0, 0, 0];
    assert_eq!(call(&mut r, fd, BLOB, &mut create), Ok(None));
    assert!(r.poll_objects.render_blob.is_none());
    r.alarm_error = true;
    handle_readiness_notification(&mut r, block);
    handle_readiness_changes(&mut r);
    assert!(r.poll_objects.render_blob.is_none());
    assert!(r.poll_objects.render_release_deadline.is_none());
    assert_eq!(create[1] >> 32, 78);
    gpu::TRACE.with_borrow(|t| {
        assert_eq!(t.wakes, 0);
        let ops: Vec<_> = t.calls.iter().map(|c| c[0]).collect();
        assert!(ops.ends_with(&[api::QUEUE_BLOB, api::TAKE_BLOB]));
    });
}
