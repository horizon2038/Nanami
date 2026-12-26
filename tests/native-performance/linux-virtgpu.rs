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
    let ctx = LinuxSyscallContext {
        number: 16,
        args: [fd, request, arg.as_mut_ptr() as Word, 0, 0, 0],
    };
    virtgpu::ioctl(r, 1, ctx)
}

fn register(r: &mut Runtime, abi: u64) -> (Word, Word) {
    assert_eq!(virtgpu::open(r, 1, 0), Err(ENODEV));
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
            .insert(handle, poll_objects::virtgpu::Resource { id, linear: None });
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
