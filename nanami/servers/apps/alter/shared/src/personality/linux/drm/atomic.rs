//! One fixed virtual connector, CRTC and primary plane. Linux property
//! numbers are opaque IDs. Legacy opens keep the original property view.
use super::*;
use crate::state::poll_objects::{
    drm::{AtomicCommit, PropertyBlob, QueuedCommit},
    syncobj::Snapshot,
    virtgpu::{Fence, Signal},
};
use alloc::rc::Rc;

const RECT_BYTES: usize = 16; // drm_mode_rect has four signed i32 coordinates.

pub(super) const PLANE: u32 = CONNECTOR + 1;
pub(super) const PROPERTY_BASE: u32 = 1 << 30;
const FIXED_MODE: u32 = 1 << 31;
const OBJ_CRTC: u32 = 0xcccccccc;
const OBJ_CONNECTOR: u32 = 0xc0c0c0c0;
const OBJ_ENCODER: u32 = 0xe0e0e0e0;
const OBJ_PLANE: u32 = 0xeeeeeeee;
const OBJ_FB: u32 = 0xfbfbfbfb;

const TYPE: u32 = PROPERTY_BASE;
const ACTIVE: u32 = TYPE + 1;
const MODE_ID: u32 = TYPE + 2;
const CRTC_ID: u32 = TYPE + 3;
const FB_ID: u32 = TYPE + 4;
const SRC_X: u32 = TYPE + 5;
const SRC_Y: u32 = TYPE + 6;
const SRC_W: u32 = TYPE + 7;
const SRC_H: u32 = TYPE + 8;
const CRTC_X: u32 = TYPE + 9;
const CRTC_Y: u32 = TYPE + 10;
const CRTC_W: u32 = TYPE + 11;
const CRTC_H: u32 = TYPE + 12;
const FB_DAMAGE_CLIPS: u32 = TYPE + 13;
const IN_FENCE_FD: u32 = TYPE + 14;
const OUT_FENCE_PTR: u32 = TYPE + 15;
const CRTC_PROPS: &[u32] = &[ACTIVE, MODE_ID, OUT_FENCE_PTR];
const CONNECTOR_PROPS: &[u32] = &[CRTC_ID];
const PLANE_PROPS: &[u32] = &[
    TYPE,
    CRTC_ID,
    FB_ID,
    SRC_X,
    SRC_Y,
    SRC_W,
    SRC_H,
    CRTC_X,
    CRTC_Y,
    CRTC_W,
    CRTC_H,
    FB_DAMAGE_CLIPS,
    IN_FENCE_FD,
];
const MAX_PROPERTIES: usize = CRTC_PROPS.len() + CONNECTOR_PROPS.len() + PLANE_PROPS.len();

const TEST_ONLY: u32 = 0x100;
const NONBLOCK: u32 = 0x200;
const ALLOW_MODESET: u32 = 0x400;

pub(super) fn set_cap(device: &mut Device, cap: Word, value: Word) -> Result<(), i32> {
    if device.commit.is_some() && cap == 3 && value == 0 {
        return Err(EBUSY);
    }
    if value > 1 {
        return Err(EINVAL);
    }
    match cap {
        2 => device.universal_planes = value != 0,
        3 => {
            device.atomic = value != 0;
            device.universal_planes = device.atomic;
        }
        1 | 4..=6 if value == 0 => {}
        _ => return Err(EOPNOTSUPP),
    }
    Ok(())
}

pub(super) fn reset_mode(device: &mut Device) {
    device.scanout_epoch = device.scanout_epoch.wrapping_add(1);
    if let Some(blobs) = device.blobs.as_mut() {
        blobs.active = 0;
        blobs.damage = None;
    }
}

fn active_mode(device: &Device) -> u32 {
    if device.current == 0 {
        return 0;
    }
    device
        .blobs
        .as_ref()
        .map_or(0, |m| m.active)
        .max(FIXED_MODE)
}

fn has_mode(device: &Device, blob: u32) -> bool {
    blob != 0
        && (blob == active_mode(device)
            || device
                .blobs
                .as_ref()
                .is_some_and(|m| matches!(m.owned.get(&blob), Some(PropertyBlob::Mode))))
}

fn damage(d: &Device, id: u32) -> Result<&Rc<[u8]>, i32> {
    let blobs = d.blobs.as_ref().ok_or(ENOENT)?;
    if let Some((_, bytes)) = blobs.damage.as_ref().filter(|(current, _)| *current == id) {
        return Ok(bytes);
    }
    match blobs.owned.get(&id) {
        Some(PropertyBlob::Damage(bytes)) => Ok(bytes),
        Some(PropertyBlob::Mode) => Err(EINVAL),
        None => Err(ENOENT),
    }
}

pub(super) fn rectangles(bytes: &[u8]) -> impl ExactSizeIterator<Item = [Word; 4]> + Clone + '_ {
    bytes
        .chunks_exact(RECT_BYTES)
        .map(|rect| core::array::from_fn(|i| get32(rect, i * 4) as Word))
}

fn create_blob(
    r: &mut Runtime,
    pid: Word,
    id: Word,
    address: Word,
    data: &mut [u8],
) -> Result<Word, i32> {
    let len = get32(data, 8) as usize;
    let input = get64(data, 0);
    let value = if len == MODE_BYTES {
        let mut bytes = [0; MODE_BYTES];
        super::super::copyin_bytes(r, pid, input, &mut bytes)?;
        if bytes != mode(r, id)? {
            return Err(EINVAL);
        }
        PropertyBlob::Mode
    } else if len != 0 && len <= CLIP_LIMIT * RECT_BYTES && len % RECT_BYTES == 0 {
        let mut bytes: Rc<[u8]> = core::iter::repeat_n(0, len).collect();
        super::super::copyin_bytes(r, pid, input, Rc::get_mut(&mut bytes).ok_or(ENOMEM)?)?;
        PropertyBlob::Damage(bytes)
    } else {
        return Err(EINVAL);
    };
    let blobs = device_mut(r, id)?
        .blobs
        .get_or_insert_with(Default::default);
    if blobs.owned.len() >= BUFFER_LIMIT {
        return Err(ENOMEM);
    }
    let blob = blobs.next.max(FIXED_MODE).checked_add(1).ok_or(ENOMEM)?;
    put32(data, 12, blob);
    output(r, pid, address, data)?;
    let blobs = device_mut(r, id)?.blobs.as_mut().ok_or(EBADF)?;
    blobs.next = blob;
    blobs.owned.insert(blob, value);
    Ok(0)
}

fn property(r: &Runtime, pid: Word, data: &mut [u8]) -> Result<(), i32> {
    const ATOMIC: u32 = 1 << 31;
    const RANGE: u32 = ATOMIC | 2;
    const OBJECT: u32 = ATOMIC | 64;
    const SIGNED: u32 = ATOMIC | 128;
    const BLOB: u32 = ATOMIC | 16;
    const IMMUTABLE_ENUM: u32 = 4 | 8;
    const UNITS: &[Word] = &[0, u32::MAX as Word];
    const COORDS: &[Word] = &[i32::MIN as Word, i32::MAX as Word];
    let (name, flags, values): (&str, u32, &[Word]) = match get32(data, 16) {
        TYPE => ("type", IMMUTABLE_ENUM, &[1]),
        ACTIVE => ("ACTIVE", RANGE, &[0, 1]),
        MODE_ID => ("MODE_ID", BLOB, &[]),
        CRTC_ID => ("CRTC_ID", OBJECT, &[OBJ_CRTC as Word]),
        FB_ID => ("FB_ID", OBJECT, &[OBJ_FB as Word]),
        FB_DAMAGE_CLIPS => ("FB_DAMAGE_CLIPS", BLOB, &[]),
        IN_FENCE_FD => ("IN_FENCE_FD", SIGNED, &[Word::MAX, i32::MAX as Word]),
        OUT_FENCE_PTR => ("OUT_FENCE_PTR", RANGE, &[0, Word::MAX]),
        SRC_X => ("SRC_X", RANGE, UNITS),
        SRC_Y => ("SRC_Y", RANGE, UNITS),
        SRC_W => ("SRC_W", RANGE, UNITS),
        SRC_H => ("SRC_H", RANGE, UNITS),
        CRTC_X => ("CRTC_X", SIGNED, COORDS),
        CRTC_Y => ("CRTC_Y", SIGNED, COORDS),
        CRTC_W => ("CRTC_W", RANGE, UNITS),
        CRTC_H => ("CRTC_H", RANGE, UNITS),
        _ => return Err(ENOENT),
    };
    if !values.is_empty() && get32(data, 56) as usize >= values.len() {
        let mut bytes = [0; 16];
        for (index, value) in values.iter().enumerate() {
            put64(&mut bytes, index * 8, *value);
        }
        output(r, pid, get64(data, 0), &bytes[..values.len() * 8])?;
    }
    if flags == IMMUTABLE_ENUM && get32(data, 60) != 0 {
        let mut entry = [0; 40];
        put64(&mut entry, 0, 1);
        entry[8..15].copy_from_slice(b"Primary");
        output(r, pid, get64(data, 8), &entry)?;
    }
    put32(data, 20, flags);
    data[24..56].fill(0);
    data[24..24 + name.len()].copy_from_slice(name.as_bytes());
    put32(data, 56, values.len() as u32);
    put32(data, 60, u32::from(flags == IMMUTABLE_ENUM));
    Ok(())
}

fn visible(d: &Device, object: u32, kind: u32) -> Result<&'static [u32], i32> {
    match (object, kind) {
        (CRTC, OBJ_CRTC | 0) => Ok(if d.atomic { CRTC_PROPS } else { &[] }),
        (CONNECTOR, OBJ_CONNECTOR | 0) => Ok(if d.atomic { CONNECTOR_PROPS } else { &[] }),
        (ENCODER, OBJ_ENCODER | 0) => Ok(&[]),
        (PLANE, OBJ_PLANE | 0) if d.universal_planes || d.atomic => Ok(if d.atomic {
            PLANE_PROPS
        } else {
            &PLANE_PROPS[..1]
        }),
        _ => Err(ENOENT),
    }
}

#[derive(Clone, Copy)]
struct Scanout {
    fb: u32,
    mode: u32,
    damage: u32,
    width: Word,
    height: Word,
}

impl Scanout {
    fn current(r: &Runtime, d: &Device) -> Result<Self, i32> {
        let session = graphics_session(r, d.session)?;
        Ok(Self {
            fb: d.current,
            mode: active_mode(d),
            damage: d
                .blobs
                .as_ref()
                .and_then(|b| b.damage.as_ref())
                .map_or(0, |(id, _)| *id),
            width: session.width,
            height: session.height,
        })
    }

    fn value(self, key: u32) -> Word {
        match key {
            TYPE => 1, // Primary
            IN_FENCE_FD => Word::MAX,
            _ if self.fb == 0 => 0,
            ACTIVE => 1,
            MODE_ID => self.mode as Word,
            FB_DAMAGE_CLIPS => self.damage as Word,
            CRTC_ID => CRTC as Word,
            FB_ID => self.fb as Word,
            SRC_W => self.width << 16,
            SRC_H => self.height << 16,
            CRTC_W => self.width,
            CRTC_H => self.height,
            _ => 0,
        }
    }
}

fn write_props(
    r: &Runtime,
    pid: Word,
    d: &Device,
    keys: &[u32],
    data: &mut [u8],
    pointers: usize,
    count: usize,
) -> Result<(), i32> {
    if !keys.is_empty() && get32(data, count) as usize >= keys.len() {
        let mut names = [0; PLANE_PROPS.len() * 4];
        let mut values = [0; PLANE_PROPS.len() * 8];
        let scanout = Scanout::current(r, d)?;
        for (i, key) in keys.iter().copied().enumerate() {
            put32(&mut names, i * 4, key);
            put64(&mut values, i * 8, scanout.value(key));
        }
        output(r, pid, get64(data, pointers), &names[..keys.len() * 4])?;
        output(r, pid, get64(data, pointers + 8), &values[..keys.len() * 8])?;
    }
    put32(data, count, keys.len() as u32);
    Ok(())
}

pub(super) fn connector(r: &Runtime, pid: Word, id: Word, data: &mut [u8]) -> Result<(), i32> {
    let d = device(r, id)?;
    write_props(
        r,
        pid,
        d,
        visible(d, CONNECTOR, OBJ_CONNECTOR)?,
        data,
        16,
        36,
    )
}

// Keep the connector and plane's CRTC_ID slots distinct. Each object and
// writable property may occur once. Copy the four arrays once, then validate
// using only the snapshot, including for TEST_ONLY.
pub(in super::super) fn submit_commit(
    r: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    address: Word,
) -> Result<Option<AtomicCommit>, i32> {
    if file.kind != LinuxFileKind::Drm {
        return Err(ENOTTY);
    }
    let id = file.resource;
    if device(r, id)?.render.is_some() {
        return Err(EACCES);
    }
    let mut packet = [0; 56];
    super::super::copyin_bytes(r, pid, address, &mut packet)?;
    let data = &packet[..];
    require_master(r, id)?;
    let d = device(r, id)?;
    let flags = get32(data, 0);
    let count = get32(data, 4) as usize;
    let test = flags & TEST_ONLY != 0;
    let event = flags & PAGE_FLIP_EVENT != 0;
    if !d.atomic
        || count == 0
        || count > 3
        || get64(data, 40) != 0
        || flags & !(TEST_ONLY | NONBLOCK | ALLOW_MODESET | PAGE_FLIP_EVENT) != 0
        || (test && (event || flags & NONBLOCK != 0))
    {
        return Err(EINVAL);
    }
    let mut objects = [0; 12];
    let mut counts = [0; 12];
    let mut keys = [0; MAX_PROPERTIES * 4];
    let mut values = [0; MAX_PROPERTIES * 8];
    for (ptr, bytes) in [(8, &mut objects), (16, &mut counts)] {
        super::super::copyin_bytes(r, pid, get64(data, ptr), &mut bytes[..count * 4])?;
    }
    let mut total = 0;
    for i in 0..count {
        let obj = get32(&objects, i * 4);
        let len = get32(&counts, i * 4) as usize;
        if !(obj == CRTC || obj == CONNECTOR || obj == PLANE)
            || (0..i).any(|j| get32(&objects, j * 4) == obj)
            || len == 0
            || len > visible(d, obj, 0)?.len()
        {
            return Err(EINVAL);
        }
        total += len;
    }
    super::super::copyin_bytes(r, pid, get64(data, 24), &mut keys[..total * 4])?;
    super::super::copyin_bytes(r, pid, get64(data, 32), &mut values[..total * 8])?;

    let current = Scanout::current(r, d)?;
    // Damage describes only this update. Never replay a previous hint.
    let mut next = Scanout {
        damage: 0,
        ..current
    };
    let mut updates = [None; MAX_PROPERTIES];
    let mut acquire = Word::MAX;
    let mut release = 0;
    let mut index = 0;
    for i in 0..count {
        let obj = get32(&objects, i * 4);
        let group = visible(d, obj, 0)?;
        let start = match obj {
            CRTC => 0,
            CONNECTOR => CRTC_PROPS.len(),
            _ => CRTC_PROPS.len() + CONNECTOR_PROPS.len(),
        };
        for _ in 0..get32(&counts, i * 4) {
            let key = get32(&keys, index * 4);
            let value = get64(&values, index * 8);
            let slot = start + group.iter().position(|k| *k == key).ok_or(EINVAL)?;
            if key == TYPE || updates[slot].replace(value).is_some() {
                return Err(EINVAL);
            }
            match key {
                IN_FENCE_FD => acquire = value,
                OUT_FENCE_PTR => {
                    release = value;
                    if release != 0 {
                        // A test or subsequent failure leaves no descriptor.
                        output(r, pid, release, &(-1i32).to_le_bytes())?;
                    }
                }
                FB_ID => next.fb = u32::try_from(value).map_err(|_| EINVAL)?,
                FB_DAMAGE_CLIPS => next.damage = u32::try_from(value).map_err(|_| EINVAL)?,
                MODE_ID => next.mode = u32::try_from(value).map_err(|_| EINVAL)?,
                _ => {}
            }
            index += 1;
        }
    }

    if (next.mode != 0 && !has_mode(d, next.mode))
        || (next.fb != 0) != (next.mode != 0)
        || (next.mode != current.mode && flags & ALLOW_MODESET == 0)
        || (event && next.fb == 0)
    {
        return Err(EINVAL);
    }
    // Reject scaling, cropping, disconnected planes and mismatched modes
    // before touching the framebuffer or queuing a completion.
    for (i, &key) in CRTC_PROPS
        .iter()
        .chain(CONNECTOR_PROPS)
        .chain(PLANE_PROPS)
        .enumerate()
    {
        if matches!(key, FB_DAMAGE_CLIPS | IN_FENCE_FD | OUT_FENCE_PTR) {
            continue;
        }
        if next.fb == 0 && key >= SRC_X && updates[i].is_none() {
            continue;
        }
        if updates[i].unwrap_or_else(|| current.value(key)) != next.value(key) {
            return Err(EINVAL);
        }
    }
    if next.fb != 0 {
        let fb = d.framebuffers.get(&next.fb).ok_or(ENOENT)?;
        if fb.width as Word != next.width || fb.height as Word != next.height {
            return Err(EINVAL);
        }
    }
    let mut copied_pixels = 0u64;
    let clips = if next.damage != 0 {
        if next.fb == 0 || has_mode(d, next.damage) {
            return Err(EINVAL);
        }
        let bytes = damage(d, next.damage)?;
        // Negative signed coordinates also exceed the positive mode extent.
        for [x1, y1, x2, y2] in rectangles(bytes) {
            if x1 >= x2 || y1 >= y2 || x2 > next.width || y2 > next.height {
                return Err(EINVAL);
            }
            copied_pixels += (x2 - x1) as u64 * (y2 - y1) as u64;
        }
        Some(bytes.clone())
    } else {
        None
    };
    // Explicit sync takes precedence. Otherwise wait on the current
    // writers to the selected PRIME view, never on concurrent readers.
    let input = if acquire != Word::MAX {
        if acquire > i32::MAX as Word || next.fb == 0 {
            return Err(EINVAL);
        }
        let file = r.linux_file(pid, acquire).ok_or(EINVAL)?;
        match r.poll_objects.get(file.resource) {
            Some(Object::DrmFence(sync)) if file.kind == LinuxFileKind::DrmFence => {
                sync.snapshot.clone()
            }
            _ => return Err(EINVAL),
        }
    } else if next.fb != 0 {
        let fb = d.framebuffers.get(&next.fb).ok_or(ENOENT)?;
        let view = d.buffers.get(&fb.handle).ok_or(ENOENT)?.view;
        r.poll_objects.dma_reservations.snapshot(view, false)
    } else {
        Snapshot::Ready(Signal::default())
    };
    if test {
        return Ok(None);
    }
    // Damage is a hint. Overlapping rectangles must never multiply
    // the copy cost beyond one framebuffer.
    let partial = current.fb != 0
        && next.mode == current.mode
        && !d.full_update
        && copied_pixels < next.width as u64 * next.height as u64;
    let plan = AtomicCommit {
        device: id,
        epoch: d.scanout_epoch,
        input,
        output: release,
        fb: next.fb,
        mode: next.mode,
        damage: clips.map(|bytes| (next.damage, bytes)),
        partial,
        cookie: event.then(|| get64(data, 48)),
    };
    if d.commit.is_some() {
        return Err(EBUSY);
    }
    if flags & NONBLOCK != 0 {
        enqueue(r, pid, plan)?;
        return Ok(None);
    }
    if plan.input.get().is_none() {
        return Ok(Some(plan));
    }
    resume_commit(r, pid, plan)?;
    Ok(None)
}

fn check_publish(r: &Runtime, plan: &AtomicCommit) -> Result<(), i32> {
    let d = device(r, plan.device)?;
    require_master(r, plan.device)?;
    if !d.atomic || d.commit.is_some() || d.scanout_epoch != plan.epoch {
        return Err(EBUSY);
    }
    if plan.fb != 0 && !d.framebuffers.contains_key(&plan.fb) {
        return Err(ENOENT);
    }
    match plan.input.get() {
        None => Err(EBUSY),
        Some(0) => Ok(()),
        Some(error) => Err(error),
    }
}

fn export_output(r: &mut Runtime, pid: Word, address: Word, fence: &Fence) -> Result<Word, i32> {
    let file = Snapshot::Single(fence.clone());
    let fd = eventfd::allocate(
        r,
        pid,
        LinuxFileKind::DrmFence,
        Object::DrmFence(file.into()),
        LINUX_O_CLOEXEC,
    )?;
    if let Err(error) = output(r, pid, address, &(fd as i32).to_le_bytes()) {
        descriptors::close_linux_fd(r, pid, fd)?;
        return Err(error);
    }
    Ok(fd)
}

pub(super) fn signal_output(r: &mut Runtime, fence: Fence, status: i32) {
    let time_ns = drm_sync::signal_time(r);
    fence.set(Some(Signal { status, time_ns }));
    // The output may already have been imported into a syncobj, or
    // polled through an alias without any page flip event requested.
    if !r.poll_objects.sync_events.is_empty() {
        eventfd::refresh_sync_events(r);
    }
    r.readiness_changes |=
        crate::state::readiness::READY_DRM_SYNC | crate::state::readiness::READY_OBJECT;
}

fn publish(r: &mut Runtime, plan: AtomicCommit) -> Result<(), i32> {
    let id = plan.device;
    if plan.fb != 0 {
        let hint = plan
            .damage
            .as_ref()
            .filter(|_| plan.partial)
            .map(|(_, b)| b.as_ref());
        flip(r, id, plan.fb, plan.cookie, hint)?;
    } else {
        let device = device_mut(r, id)?;
        device.current = 0;
        reset_mode(device);
    }
    if let Some(blobs) = device_mut(r, id)?.blobs.as_mut() {
        blobs.active = plan.mode;
        blobs.damage = plan.damage;
    }
    Ok(())
}

pub(in super::super) fn resume_commit(
    r: &mut Runtime,
    pid: Word,
    plan: AtomicCommit,
) -> Result<(), i32> {
    check_publish(r, &plan)?;
    // Blocking calls allocate no descriptor until the input has signalled.
    let address = plan.output;
    let out = if address != 0 {
        let fence = Fence::new(core::cell::Cell::new(None));
        Some((export_output(r, pid, address, &fence)?, fence))
    } else {
        None
    };
    let result = publish(r, plan);
    if let Some((fd, fence)) = out {
        if result.is_ok() {
            signal_output(r, fence, 0);
        } else {
            descriptors::close_linux_fd(r, pid, fd)?;
            output(r, pid, address, &(-1i32).to_le_bytes())?;
        }
    }
    result
}

fn enqueue(r: &mut Runtime, pid: Word, mut plan: AtomicCommit) -> Result<(), i32> {
    let id = plan.device;
    if let Some(error) = plan.input.get().filter(|&e| e != 0) {
        return Err(error);
    }
    if plan.cookie.is_some() {
        sequence::reserve(device_mut(r, id)?)?;
    }
    r.poll_objects
        .drm_commits
        .try_reserve(1)
        .map_err(|_| ENOMEM)?;
    // Register the virtual display as a reader, including commits with
    // no OUT_FENCE_PTR. Future writers must wait until the copy finishes.
    // Independent reads only depend on preceding writers.
    let fence = Fence::new(core::cell::Cell::new(None));
    let read = if plan.fb != 0 {
        let d = device(r, id)?;
        let fb = d.framebuffers.get(&plan.fb).ok_or(ENOENT)?;
        let view = d.buffers.get(&fb.handle).ok_or(ENOENT)?.view;
        let update = r
            .poll_objects
            .dma_reservations
            .prepare(view, false, &Snapshot::Single(fence.clone()))
            .ok_or(ENOMEM)?;
        Some(update)
    } else {
        None
    };
    // The supervisor owns the open description through admission. All
    // fallible reservations precede returning the sync_file to the caller.
    let address = core::mem::take(&mut plan.output);
    if address != 0 {
        export_output(r, pid, address, &fence)?;
    }
    if let Some(read) = read {
        read.publish();
    }
    let queued = alloc::boxed::Box::new(QueuedCommit { plan, fence });
    device_mut(r, id)?.commit = Some(queued);
    r.poll_objects.drm_commits.push_back(id);
    r.readiness_changes |= crate::state::readiness::READY_DRM_SYNC;
    Ok(())
}

// Only descriptions with outstanding work are visited. A later commit
// may depend on an earlier out-fence. Preserve submission order while
// skipping unsignalled inputs, so an independent CRTC can make progress.
pub(in super::super) fn drain_commits(r: &mut Runtime) {
    for _ in 0..r.poll_objects.drm_commits.len() {
        let Some(id) = r.poll_objects.drm_commits.pop_front() else {
            break;
        };
        let Some(slot) = r.poll_objects.drm_mut(id).map(|d| &mut d.commit) else {
            continue;
        };
        if slot.as_ref().is_some_and(|c| c.plan.input.get().is_none()) {
            r.poll_objects.drm_commits.push_back(id);
            continue;
        }
        let queued = slot.take();
        if let Some(queued) = queued {
            let QueuedCommit { plan, fence } = *queued;
            let result = check_publish(r, &plan).and_then(|()| publish(r, plan));
            signal_output(r, fence, result.err().unwrap_or(0));
        }
    }
}

pub(super) fn ioctl(
    r: &mut Runtime,
    pid: Word,
    id: Word,
    number: Word,
    address: Word,
    data: &mut [u8],
) -> Result<Word, i32> {
    let d = device(r, id)?;
    match number {
        0xaa => property(r, pid, data)?,
        0xac => {
            let blob = get32(data, 0);
            let fixed;
            let bytes = if has_mode(d, blob) {
                fixed = mode(r, id)?;
                &fixed[..]
            } else {
                &damage(d, blob)?[..]
            };
            if get32(data, 4) as usize == bytes.len() {
                output(r, pid, get64(data, 8), bytes)?;
            }
            put32(data, 4, bytes.len() as u32);
        }
        0xb5 => {
            let present = d.universal_planes || d.atomic;
            if present && get32(data, 8) != 0 {
                output(r, pid, get64(data, 0), &PLANE.to_le_bytes())?;
            }
            put32(data, 8, u32::from(present));
        }
        0xb6 => {
            visible(d, get32(data, 0), OBJ_PLANE)?;
            put32(data, 4, if d.current != 0 { CRTC } else { 0 });
            put32(data, 8, d.current);
            put32(data, 12, 1);
            put32(data, 16, 0);
            if get32(data, 20) != 0 {
                output(r, pid, get64(data, 24), &XRGB8888.to_le_bytes())?;
            }
            put32(data, 20, 1);
        }
        0xb9 => {
            let keys = visible(d, get32(data, 20), get32(data, 24))?;
            write_props(r, pid, d, keys, data, 0, 16)?;
        }
        0xbd => return create_blob(r, pid, id, address, data),
        0xbe => {
            let blob = get32(data, 0);
            if !device_mut(r, id)?
                .blobs
                .as_mut()
                .is_some_and(|m| m.owned.remove(&blob).is_some())
            {
                return Err(ENOENT);
            }
            return Ok(0);
        }
        _ => return Err(ENOTTY),
    }
    output(r, pid, address, data)?;
    Ok(0)
}
