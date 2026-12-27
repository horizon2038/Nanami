//! Snapshot explicit dependencies before making any client-visible changes.
//! Each output point retains a single renderer completion shared by all
//! outputs of this submission. A wait pins its full timeline prefix.
use super::*;
use crate::state::poll_objects::{dma_resv::Update, drm::SyncObject};

const RESET: u32 = 1;

#[derive(Default)]
pub(super) struct Submission {
    pub import: Option<DmaBuf>,
    pub waits: Vec<Snapshot>,
    pub buffer_fence: Option<Fence>,
    pub pins: Vec<Rc<dyn Lease>>,
    writes: Vec<Update>,
    resets: Vec<SyncObject>,
    outputs: Vec<(SyncObject, u64)>,
}

impl Submission {
    pub(super) fn import(view: DmaBuf) -> Self {
        Self { import: Some(view), ..Self::default() }
    }

    // Each transfer reads one copy of the buffer and writes the other.
    // Pin earlier readers and writers before publishing this completion.
    pub(super) fn transfer(r: &mut Runtime, view: DmaBuf) -> Result<Self, i32> {
        let reservations = &mut r.poll_objects.dma_reservations;
        let mut submission = Self::default();
        if let Some(lease) = r.poll_objects.render_leases.get(&view.memory) {
            submission.pins.push(Rc::clone(lease));
        }
        let prior = reservations.snapshot(view, true);
        if prior.get().is_none() {
            submission.waits.push(prior);
        }
        let fence = Fence::default();
        let update = reservations
            .prepare(view, true, &Snapshot::Single(fence.clone()))
            .ok_or(ENOMEM)?;
        submission.writes.push(update);
        submission.buffer_fence = Some(fence);
        Ok(submission)
    }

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
                Some(Object::DrmFence(fence)) if fd.kind == LinuxFileKind::DrmFence => &fence.snapshot,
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

    // EXECBUFFER has a single BO list and no per-buffer read flags.
    // Attach the same completion to every listed buffer as a writer.
    // Explicit input fences remain independent of BO bookkeeping.
    pub(super) fn prepare_buffers(
        &mut self,
        r: &mut Runtime,
        id: Word,
        handles: &[u8],
    ) -> Result<(), i32> {
        if handles.is_empty() {
            return Ok(());
        }
        let device = card(r, id)?;
        let render = device.render.as_ref().ok_or(ENODEV)?;
        let mut views = Vec::new();
        views
            .try_reserve_exact(handles.len() / 4)
            .map_err(|_| ENOMEM)?;
        for bytes in handles.chunks_exact(4) {
            let handle = word(bytes, 0);
            let buffer = device
                .buffers
                .get(&handle)
                .filter(|b| b.open)
                .ok_or(ENOENT)?;
            let resource = render.resources.get(&handle).ok_or(ENOENT)?;
            // An imported job must pin its own context attachment, even
            // if GEM_CLOSE runs while it waits on an input fence.
            views.push((buffer.view, resource.attachment.clone()));
        }
        let key = |view: &DmaBuf| (view.memory, view.offset, view.bytes);
        views.sort_unstable_by_key(|(view, _)| key(view));
        views.dedup_by_key(|(view, _)| key(view));
        self.writes
            .try_reserve_exact(views.len())
            .map_err(|_| ENOMEM)?;
        let fence = Fence::default();
        let snapshot = Snapshot::Single(fence.clone());
        for (view, attachment) in views {
            if let Some(lease) = attachment.or_else(|| r.poll_objects.render_leases.get(&view.memory).cloned()) {
                self.pins.try_reserve(1).map_err(|_| ENOMEM)?;
                self.pins.push(lease);
            }
            let update = r
                .poll_objects
                .dma_reservations
                .prepare(view, true, &snapshot)
                .ok_or(ENOMEM)?;
            self.writes.push(update);
        }
        self.buffer_fence = Some(fence);
        Ok(())
    }

    // Called after all fallible checks, including any output fd copyout.
    // The worker needs just one callback even for several output handles.
    pub(super) fn publish(
        &mut self,
        r: &mut Runtime,
        header: &mut Header,
        completion: &mut Completion,
    ) {
        if self.buffer_fence.is_some() {
            header.flags |= FENCE_OUT;
            for update in self.writes.drain(..) {
                update.publish();
            }
        }
        for object in &self.resets {
            object.borrow_mut().reset();
        }
        if !self.outputs.is_empty() {
            header.flags |= FENCE_OUT;
            let fence = completion
                .fence
                .get_or_insert_with(Fence::default);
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
