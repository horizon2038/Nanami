//! Snapshot explicit dependencies before making any client-visible changes.
//! Each output point retains a single renderer completion shared by all
//! outputs of this submission. A wait pins its full timeline prefix.
use super::*;
use crate::state::poll_objects::drm::SyncObject;

const RESET: u32 = 1;

#[derive(Default)]
pub(super) struct Submission {
    pub waits: Vec<Snapshot>,
    resets: Vec<SyncObject>,
    outputs: Vec<(SyncObject, u64)>,
}

impl Submission {
    pub(super) fn read(r: &Runtime, pid: Word, id: Word, args: &[u8; 64]) -> Result<Self, i32> {
        let mut sync = Self::default();
        let input = word(args, 40) as usize;
        let output = word(args, 44) as usize;
        let stride = word(args, 36) as usize;
        if input + output > MAX_RESOURCES {
            return Err(EINVAL);
        }
        if word(args, 0) & FENCE_IN != 0 {
            let fd = r.linux_file(pid, word(args, 28) as Word).ok_or(EINVAL)?;
            let fence = match r.poll_objects.get(fd.resource) {
                Some(Object::DrmFence(fence)) if fd.kind == LinuxFileKind::DrmFence => fence,
                _ => return Err(EINVAL),
            };
            if fence.get().is_none() {
                sync.waits.try_reserve(1).map_err(|_| ENOMEM)?;
                sync.waits.push(fence.clone());
            }
        }
        for (is_output, count, offset) in [(false, input, 48), (true, output, 56)] {
            if count == 0 {
                continue;
            }
            if stride < 4 || stride % 4 != 0 {
                return Err(EINVAL);
            }
            let size = stride.min(16);
            let bytes = (count - 1) * stride + size;
            if bytes > MAX_COMMAND {
                return Err(EINVAL);
            }
            let mut records = Vec::new();
            records.try_reserve_exact(bytes).map_err(|_| ENOMEM)?;
            records.resize(bytes, 0);
            copyin_bytes(r, pid, wide(args, offset) as Word, &mut records)?;
            if is_output {
                sync.outputs.try_reserve(count).map_err(|_| ENOMEM)?;
            } else {
                sync.waits.try_reserve(count).map_err(|_| ENOMEM)?;
                sync.resets.try_reserve(count).map_err(|_| ENOMEM)?;
            }
            let device = card(r, id)?;
            for entry in records.chunks(stride) {
                let mut descriptor = [0; 16];
                descriptor[..size].copy_from_slice(&entry[..size]);
                let handle = word(&descriptor, 0);
                let flags = word(&descriptor, 4);
                let point = wide(&descriptor, 8);
                let object = device.syncs.get(&handle).ok_or(ENOENT)?;
                if flags & !RESET != 0 || (is_output && flags != 0) {
                    return Err(EINVAL);
                }
                if is_output {
                    if sync.outputs.iter().any(|(other, value)| {
                        (*value != 0 || point != 0) && Rc::ptr_eq(object, other)
                    }) {
                        return Err(EINVAL);
                    }
                    drm_sync::prepare(object, point, 1)?;
                    sync.outputs.push((object.clone(), point));
                } else {
                    let fence = object.borrow_mut().snapshot(point).ok_or(EINVAL)?;
                    if fence.get().is_none() {
                        sync.waits.push(fence);
                    }
                    if flags & RESET != 0 {
                        sync.resets.push(object.clone());
                    }
                }
            }
        }
        Ok(sync)
    }

    // Called after all fallible checks, including any output fd copyout.
    // The worker needs just one callback even for several output handles.
    pub(super) fn publish(
        &self,
        r: &mut Runtime,
        header: &mut Header,
        completion: &mut Completion,
    ) {
        for object in &self.resets {
            object.borrow_mut().reset();
        }
        if !self.outputs.is_empty() {
            header.flags |= FENCE_OUT;
            let fence = completion
                .fence
                .get_or_insert_with(|| Fence::new(Cell::new(None)));
            for (object, point) in &self.outputs {
                object
                    .borrow_mut()
                    .publish(*point, Snapshot::Single(fence.clone()));
            }
            eventfd::refresh_sync_events(r);
            if !r.readiness_waiters.drm_sync.is_empty() {
                r.readiness_changes |= READY_DRM_SYNC;
            }
        }
    }
}
