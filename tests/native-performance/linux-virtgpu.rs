//! Exercise Alter's VirtGPU ABI independently of the renderer implementation.
use super::*;
use poll_objects::{drm::Device, virtgpu::MAX_COMMAND, Object};

const REGISTER: Word = 0x40104e70;
const RECEIVE: Word = 0x80304e71;
const COMPLETE: Word = 0x40104e72;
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

fn register(r: &mut Runtime) -> (Word, Word) {
    assert_eq!(virtgpu::open(r, 1, 0), Err(ENODEV));
    let worker = eventfd::allocate(
        r,
        1,
        LinuxFileKind::Drm,
        Object::Drm(Device::new(1, true)),
        0,
    )
    .unwrap();
    let mut caps = [1u64, 8 | ((MAX_COMMAND as u64) << 32), 0x8877];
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
    let (worker, client) = register(r);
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
