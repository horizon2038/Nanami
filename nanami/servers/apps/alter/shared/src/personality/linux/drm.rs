//! Software-only DRM/KMS device for an Alter graphics session, not a GPU driver.
//! Linux LP64 UAPI; native scanout remains owned by Honoka and its driver.
include!("io_scope_macros.rs");
use super::*;
use crate::state::poll_objects::{
    drm::{Buffer, Device, Framebuffer, BUFFER_LIMIT, EVENT_BYTES, EVENT_LIMIT},
    DmaBuf, MemoryFile, Object,
};
use alloc::vec::Vec;

#[path = "drm/atomic.rs"]
mod atomic;
pub(super) use atomic::{drain_commits, resume_commit, submit_commit};
pub(super) const MODE_ATOMIC: Word = 0xc038_64bc;
#[path = "drm/prime.rs"]
mod prime;
#[path = "drm/sequence.rs"]
mod sequence;
pub(super) use sequence::wait_vblank;

const CRTC: u32 = 1;
const ENCODER: u32 = 2;
const CONNECTOR: u32 = 3;
const MODE_BYTES: usize = 68;
const CONTROL_BYTES: usize = 104;
const PITCH_ALIGNMENT: u32 = 64;
const MAX_BUFFER_BYTES: Word = 64 * 1024 * 1024;
const XRGB8888: u32 = u32::from_le_bytes(*b"XR24");
const CLIP_LIMIT: usize = 256;
const PAGE_FLIP_EVENT: u32 = 1;

fn device(runtime: &Runtime, id: Word) -> Result<&Device, i32> {
    match runtime.poll_objects.get(id) {
        Some(Object::Drm(device)) => Ok(device),
        _ => Err(EBADF),
    }
}

fn device_mut(runtime: &mut Runtime, id: Word) -> Result<&mut Device, i32> {
    runtime.poll_objects.drm_mut(id).ok_or(EBADF)
}

fn has_other_master(runtime: &Runtime, id: Word, session: Word) -> bool {
    runtime.poll_objects.iter().any(|(other, object)| {
        other != id
            && matches!(object, Object::Drm(device) if device.session == session && device.master)
    })
}

pub(super) fn open(runtime: &mut Runtime, pid: Word, flags: Word) -> Result<Word, i32> {
    let session = ensure_graphics_session(runtime, pid)?;
    let master = !has_other_master(runtime, 0, session);
    super::eventfd::allocate(
        runtime,
        pid,
        LinuxFileKind::Drm,
        Object::Drm(Device::new(session, master)),
        flags,
    )
}

fn get32(data: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(data[offset..offset + 4].try_into().unwrap())
}

fn get64(data: &[u8], offset: usize) -> Word {
    u64::from_le_bytes(data[offset..offset + 8].try_into().unwrap()) as Word
}

fn put32(data: &mut [u8], offset: usize, value: u32) {
    data[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn put64(data: &mut [u8], offset: usize, value: Word) {
    data[offset..offset + 8].copy_from_slice(&(value as u64).to_le_bytes());
}

fn output(runtime: &Runtime, pid: Word, address: Word, data: &[u8]) -> Result<(), i32> {
    super::copyout_owned(runtime, pid, address, data)
}

fn array(
    runtime: &Runtime,
    pid: Word,
    address: Word,
    capacity: u32,
    values: &[u32],
) -> Result<(), i32> {
    for (index, value) in values.iter().take(capacity as usize).enumerate() {
        output(
            runtime,
            pid,
            address.checked_add(index * 4).ok_or(EFAULT)?,
            &value.to_le_bytes(),
        )?;
    }
    Ok(())
}

fn mode(runtime: &Runtime, id: Word) -> Result<[u8; MODE_BYTES], i32> {
    let session = graphics_session(runtime, device(runtime, id)?.session)?;
    let width = u16::try_from(session.width).map_err(|_| EINVAL)?;
    let height = u16::try_from(session.height).map_err(|_| EINVAL)?;
    let horizontal = width.checked_add(160).ok_or(EINVAL)?;
    let vertical = height.checked_add(45).ok_or(EINVAL)?;
    let mut data = [0; MODE_BYTES];
    let clock =
        u32::try_from(horizontal as u64 * vertical as u64 * ALTER_FB_PRESENT_HZ as u64 / 1000).map_err(|_| EINVAL)?;
    put32(&mut data, 0, clock);
    for (offset, value) in [
        (4, width),
        (6, width + 16),
        (8, width + 96),
        (10, horizontal),
        (14, height),
        (16, height + 10),
        (18, height + 12),
        (20, vertical),
    ] {
        data[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
    }
    put32(&mut data, 24, ALTER_FB_PRESENT_HZ as u32);
    put32(&mut data, 32, (1 << 3) | (1 << 6)); // preferred, driver-supplied
    let name = alloc::format!("{}x{}", width, height);
    data[36..36 + name.len()].copy_from_slice(name.as_bytes());
    Ok(data)
}

// Verify the complete ioctl encoding, including size and direction. An unknown
// ioctl must never reach a handler with an undersized control structure.
fn layout(request: Word) -> Result<(Word, Word, Word), i32> {
    let number = request & 0xff;
    let (bytes, direction) = match number {
        0x00 => (64, 3),
        0x01 => (16, 3),
        0x02 => (4, 2),
        0x07 => (16, 3),
        0x09 => (8, 1),
        0x0c => (16, 3),
        0x0d => (16, 1),
        0x1e | 0x1f => (0, 0),
        0x2d | 0x2e => (12, 3),
        0x3b | 0x3c => (24, 3),
        0xa0 => (64, 3),
        0xa1 | 0xa2 => (104, 3),
        0xa6 => (20, 3),
        0xa7 => (80, 3),
        0xaa => (64, 3),
        0xac | 0xbd => (16, 3),
        0xbe => (4, 3),
        0xb6 => (32, 3),
        0xad | 0xae => (28, 3),
        0xaf => (4, 3),
        0xb0 | 0xb1 => (24, 3),
        0xb2 => (32, 3),
        0xb3 => (16, 3),
        0xb4 => (4, 3),
        0xb5 => (16, 3),
        0xb8 => (104, 3),
        0xb9 => (32, 3),
        _ => return Err(ENOTTY),
    };
    let expected = (direction << 30) | (bytes << 16) | ((b'd' as Word) << 8) | number;
    if request != expected {
        return Err(ENOTTY);
    }
    Ok((number, bytes, direction))
}

pub(super) fn ioctl(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    request: Word,
    argument: Word,
    cloexec: Word,
) -> Result<Word, i32> {
    let (number, bytes, direction) = layout(request)?;
    let id = file.resource;
    let render = device(runtime, id)?.render.is_some();
    if render && !matches!(number, 0x00 | 0x01 | 0x09 | 0x0c | 0x2d) {
        return Err(EACCES);
    }
    let mut data = [0; CONTROL_BYTES];
    if direction & 1 != 0 {
        super::copyin_bytes(runtime, pid, argument, &mut data[..bytes])?;
    }
    // A queued update pins the current and incoming framebuffer and
    // exclusive modeset state until the worker publishes or fails it.
    if matches!(number, 0x1f | 0xa2 | 0xb0 | 0xb1) && device(runtime, id)?.commit.is_some() {
        return Err(EBUSY);
    }
    match number {
        0x00 => {
            let (name, description) = if render {
                (b"virtio_gpu".as_slice(), b"Nanami Venus transport".as_slice())
            } else {
                (b"nanami".as_slice(), b"Alter software KMS".as_slice())
            };
            for (length, pointer, text) in [
                (16, 24, name),
                (32, 40, b"".as_slice()),
                (48, 56, description),
            ] {
                let count = get64(&data, length).min(text.len());
                output(runtime, pid, get64(&data, pointer), &text[..count])?;
                put64(&mut data, length, text.len());
            }
            put32(&mut data, 0, u32::from(!render));
            put32(&mut data, 4, 0);
            put32(&mut data, 8, 0);
        }
        0x01 => put64(&mut data, 0, 0), // no PCI bus identity for a virtual display
        0x02 => return Err(EOPNOTSUPP), // no authenticated rendering clients
        0x07 => {
            let major = get32(&data, 0) as i32;
            let minor = get32(&data, 4) as i32;
            if major != -1 && (major != 1 || minor > 4) {
                return Err(EINVAL);
            }
            for (offset, value) in [(0, 1), (4, 4), (8, 1), (12, 0)] {
                put32(&mut data, offset, value);
            }
        }
        0x09 | 0xb4 => {
            if number == 0x09 && get32(&data, 4) != 0 {
                return Err(EINVAL);
            }
            let handle = get32(&data, 0);
            let buffer = device_mut(runtime, id)?
                .buffers
                .get_mut(&handle)
                .filter(|buffer| buffer.open)
                .ok_or(ENOENT)?;
            buffer.open = false;
            collect_buffer(runtime, id, handle);
        }
        0x0c => {
            let value = match get64(&data, 0) {
                1 | 3 | 4 if render => 0,
                5 if render => {
                    let importer = device(runtime, id)?.render.as_ref()
                        .and_then(|render| render.broker.upgrade())
                        .is_some_and(|broker| broker.abi >= crate::state::poll_objects::virtgpu::IMPORT_ABI);
                    2 | Word::from(importer)
                }
                1 | 4 | 6 => 1,        // dumb buffers, shadow preference, monotonic timestamps
                3 => 24,               // preferred dumb-buffer depth
                5 => 3,                // PRIME import and export of coherent RAM
                0x13 | 0x14 => 1,      // binary and timeline syncobj
                // Cursor dimensions must form a usable pair. There is no
                // cursor plane here, so leave both queries unsupported.
                0x12 => 1, // CRTC id in vblank events
                2 | 7 | 0xa..=0x11 | 0x15 => 0, // no async flip or modifiers
                _ => return Err(EINVAL),
            };
            put64(&mut data, 8, value);
        }
        0x0d => atomic::set_cap(device_mut(runtime, id)?, get64(&data, 0), get64(&data, 8))?,
        0x1e => {
            let session = device(runtime, id)?.session;
            if has_other_master(runtime, id, session) {
                return Err(EBUSY);
            }
            device_mut(runtime, id)?.master = true;
        }
        0x1f => {
            if !device(runtime, id)?.master {
                return Err(EACCES);
            }
            let device = device_mut(runtime, id)?;
            device.master = false;
            device.scanout_epoch = device.scanout_epoch.wrapping_add(1);
            device.full_update = true;
        }
        0x3b | 0x3c => return sequence::ioctl(runtime, pid, id, number, argument, &mut data[..bytes]),
        0x2d => return prime::export(runtime, pid, id, argument, &mut data[..bytes], cloexec),
        0x2e => return prime::import(runtime, pid, id, argument, &mut data[..bytes]),
        0xa0 => {
            let framebuffers: Vec<_> = device(runtime, id)?.framebuffers.keys().copied().collect();
            array(
                runtime,
                pid,
                get64(&data, 0),
                get32(&data, 32),
                &framebuffers,
            )?;
            array(runtime, pid, get64(&data, 8), get32(&data, 36), &[CRTC])?;
            array(
                runtime,
                pid,
                get64(&data, 16),
                get32(&data, 40),
                &[CONNECTOR],
            )?;
            array(runtime, pid, get64(&data, 24), get32(&data, 44), &[ENCODER])?;
            for (offset, count) in [(32, framebuffers.len() as u32), (36, 1), (40, 1), (44, 1)] {
                put32(&mut data, offset, count);
            }
            let session = graphics_session(runtime, device(runtime, id)?.session)?;
            for (offset, dimension) in [
                (48, session.width),
                (52, session.width),
                (56, session.height),
                (60, session.height),
            ] {
                put32(&mut data, offset, dimension as u32);
            }
        }
        0xa1 => {
            if get32(&data, 12) != CRTC {
                return Err(ENOENT);
            }
            let current = device(runtime, id)?.current;
            data[16..36].fill(0);
            put32(&mut data, 16, current);
            put32(&mut data, 32, u32::from(current != 0));
            data[36..104].copy_from_slice(&mode(runtime, id)?);
        }
        0xa2 => {
            require_master(runtime, id)?;
            if get32(&data, 12) != CRTC || get32(&data, 20) != 0 || get32(&data, 24) != 0 {
                return Err(EINVAL);
            }
            if get32(&data, 32) == 0 {
                device_mut(runtime, id)?.current = 0;
            } else {
                if get32(&data, 8) != 1 || data[36..60] != mode(runtime, id)?[..24] {
                    return Err(EINVAL);
                }
                let mut connector = [0; 4];
                super::copyin_bytes(runtime, pid, get64(&data, 0), &mut connector)?;
                if u32::from_le_bytes(connector) != CONNECTOR {
                    return Err(EINVAL);
                }
                present(runtime, id, get32(&data, 16))?;
            }
            atomic::reset_mode(device_mut(runtime, id)?);
        }
        0xa6 => {
            if get32(&data, 0) != ENCODER {
                return Err(ENOENT);
            }
            for (offset, value) in [(4, 0), (8, CRTC), (12, 1), (16, 0)] {
                put32(&mut data, offset, value);
            }
        }
        0xa7 => {
            if get32(&data, 48) != CONNECTOR || get32(&data, 76) != 0 {
                return Err(EINVAL);
            }
            array(runtime, pid, get64(&data, 0), get32(&data, 40), &[ENCODER])?;
            if get32(&data, 32) != 0 {
                output(runtime, pid, get64(&data, 8), &mode(runtime, id)?)?;
            }
            for (offset, value) in [
                (32, 1),
                (40, 1),
                (44, ENCODER),
                (52, 15),
                (56, 1),
                (60, 1),
                (64, 0),
                (68, 0),
                (72, 1),
            ] {
                put32(&mut data, offset, value);
            }
            atomic::connector(runtime, pid, id, &mut data)?;
        }
        0xaa | 0xac | 0xb5 | 0xb6 | 0xb9 | 0xbd | 0xbe => {
            return atomic::ioctl(runtime, pid, id, number, argument, &mut data[..bytes]);
        }
        0xad => {
            let fb = *device(runtime, id)?
                .framebuffers
                .get(&get32(&data, 0))
                .ok_or(ENOENT)?;
            let buffer = *device(runtime, id)?.buffers.get(&fb.handle).ok_or(ENOENT)?;
            // GETFB creates a fresh GEM handle, even when the framebuffer's
            // original handle has already been closed.
            let device = device_mut(runtime, id)?;
            if device.buffers.len() == BUFFER_LIMIT {
                return Err(ENOMEM);
            }
            let handle = device.next_handle;
            device.next_handle = handle.checked_add(1).ok_or(ENOMEM)?;
            device.buffers.insert(
                handle,
                Buffer {
                    open: true,
                    ..buffer
                },
            );
            for (offset, value) in [
                (4, fb.width),
                (8, fb.height),
                (12, fb.pitch),
                (16, 32),
                (20, 24),
                (24, handle),
            ] {
                put32(&mut data, offset, value);
            }
        }
        0xae | 0xb8 => add_framebuffer(runtime, id, &mut data, number == 0xb8)?,
        0xaf => {
            let framebuffer = get32(&data, 0);
            let device = device_mut(runtime, id)?;
            if device.commit.as_ref().is_some_and(|pending| {
                device.current == framebuffer || pending.plan.fb == framebuffer
            }) {
                return Err(EBUSY);
            }
            let handle = device.framebuffers.remove(&framebuffer).ok_or(ENOENT)?.handle;
            if device.current == framebuffer {
                device.current = 0;
                atomic::reset_mode(device);
            }
            collect_buffer(runtime, id, handle);
        }
        0xb0 => {
            require_master(runtime, id)?;
            let flags = get32(&data, 8);
            if get32(&data, 0) != CRTC || flags & !PAGE_FLIP_EVENT != 0 || get32(&data, 12) != 0 {
                return Err(EINVAL);
            }
            if device(runtime, id)?.current == 0 {
                return Err(EINVAL);
            }
            let cookie = (flags & PAGE_FLIP_EVENT != 0).then(|| get64(&data, 16));
            flip(runtime, id, get32(&data, 4), cookie, None)?;
            if let Some(blobs) = device_mut(runtime, id)?.blobs.as_mut() {
                blobs.damage = None;
            }
        }
        0xb1 => {
            require_master(runtime, id)?;
            let framebuffer = get32(&data, 0);
            if get32(&data, 4) != 0 {
                return Err(EINVAL);
            }
            let session = graphics_session(runtime, device(runtime, id)?.session)?;
            let count = get32(&data, 12) as usize;
            if count > CLIP_LIMIT {
                return Err(EINVAL);
            }
            // Validate the complete snapshot before presenting any damage.
            // The common small batch needs no heap allocation.
            let mut inline = [0u8; 8 * 8];
            let mut large;
            let bytes = count * 8;
            let clips = if bytes <= inline.len() {
                &mut inline[..bytes]
            } else {
                large = alloc::vec![0u8; bytes];
                large.as_mut_slice()
            };
            let rectangle = |clip: &[u8]| -> [Word; 4] {
                core::array::from_fn(|index| u16::from_le_bytes([clip[index * 2], clip[index * 2 + 1]]) as Word)
            };
            if count != 0 {
                io_stage!(runtime, @body crate::common::scope_io::IoPhase::DrmClips, {
                    super::copyin_bytes(runtime, pid, get64(&data, 16), clips)?;
                    for clip in clips.chunks_exact(8) {
                        let [x1, y1, x2, y2] = rectangle(clip);
                        if x1 > x2 || y1 > y2 || x2 > session.width || y2 > session.height {
                            return Err(EINVAL);
                        }
                    }
                    Ok::<(), i32>(())
                })?;
            }
            if device(runtime, id)?.current == framebuffer {
                if count == 0 {
                    present(runtime, id, framebuffer)?;
                } else {
                    // Distant cursor/widget damage must not copy the entire
                    // bounding rectangle between them. Validate all clips first.
                    let areas = clips.chunks_exact(8).map(rectangle)
                        .filter(|[x1, y1, x2, y2]| x1 < x2 && y1 < y2);
                    if areas.clone().next().is_some() {
                        present_regions(runtime, id, framebuffer, areas)?;
                    }
                }
            } else if !device(runtime, id)?.framebuffers.contains_key(&framebuffer) {
                return Err(ENOENT);
            }
        }
        0xb2 => create_buffer(runtime, id, &mut data)?,
        0xb3 => {
            let handle = get32(&data, 0);
            if get32(&data, 4) != 0
                || !device(runtime, id)?
                    .buffers
                    .get(&handle)
                    .is_some_and(|buffer| buffer.open)
            {
                return Err(EINVAL);
            }
            put64(&mut data, 8, handle as Word * LINUX_PAGE_SIZE);
        }
        _ => return Err(ENOTTY),
    }
    if direction & 2 != 0 {
        if let Err(error) = output(runtime, pid, argument, &data[..bytes]) {
            if matches!(number, 0xb2 | 0xad) {
                let handle = get32(&data, if number == 0xb2 { 16 } else { 24 });
                if let Some(buffer) = device_mut(runtime, id)?.buffers.get_mut(&handle) {
                    buffer.open = false;
                }
                collect_buffer(runtime, id, handle);
            } else if matches!(number, 0xae | 0xb8) {
                device_mut(runtime, id)?
                    .framebuffers
                    .remove(&get32(&data, 0));
            }
            return Err(error);
        }
    }
    Ok(0)
}

fn require_master(runtime: &Runtime, id: Word) -> Result<(), i32> {
    if !device(runtime, id)?.master {
        return Err(EACCES);
    }
    Ok(())
}

fn create_buffer(runtime: &mut Runtime, id: Word, data: &mut [u8]) -> Result<(), i32> {
    let width = get32(data, 4);
    let height = get32(data, 0);
    if width == 0 || height == 0 || get32(data, 8) != 32 || get32(data, 12) != 0 {
        return Err(EINVAL);
    }
    let pitch = width
        .checked_mul(4)
        .and_then(|bytes| bytes.checked_add(PITCH_ALIGNMENT - 1))
        .ok_or(EINVAL)?
        & !(PITCH_ALIGNMENT - 1);
    let bytes = (pitch as Word)
        .checked_mul(height as Word)
        .and_then(|bytes| bytes.checked_add(LINUX_PAGE_SIZE - 1))
        .map(|bytes| bytes & !(LINUX_PAGE_SIZE - 1))
        .filter(|bytes| *bytes <= MAX_BUFFER_BYTES)
        .ok_or(EINVAL)?;
    let device = device(runtime, id)?;
    if device.buffers.len() == BUFFER_LIMIT {
        return Err(ENOMEM);
    }
    let handle = device.next_handle;
    let next = handle.checked_add(1).ok_or(ENOMEM)?;
    let memory = runtime
        .poll_objects
        .insert(Object::Memory(MemoryFile {
            sysv: None,
            anonymous: false,
            retirement_uncertain: false,
            backing: None,
            pages: Default::default(),
            resident: Default::default(),
            size: bytes,
            offset: 0,
            status_flags: 0,
            seals: 0,
            maps: Vec::new(),
        }))
        .ok_or(ENOMEM)?;
    let device = device_mut(runtime, id)?;
    device.next_handle = next;
    device.buffers.insert(
        handle,
        Buffer {
            view: DmaBuf { memory, offset: 0, bytes, writable: true },
            open: true,
        },
    );
    put32(data, 16, handle);
    put32(data, 20, pitch);
    put64(data, 24, bytes);
    Ok(())
}

fn add_framebuffer(
    runtime: &mut Runtime,
    id: Word,
    data: &mut [u8],
    modern: bool,
) -> Result<(), i32> {
    let (handle, pitch, offset) = if modern {
        if get32(data, 12) != XRGB8888
            || get32(data, 16) != 0
            || data[24..36].iter().any(|byte| *byte != 0)
            || data[40..52].iter().any(|byte| *byte != 0)
            || data[56..104].iter().any(|byte| *byte != 0)
        {
            return Err(EINVAL);
        }
        (get32(data, 20), get32(data, 36), get32(data, 52) as Word)
    } else {
        if get32(data, 16) != 32 || get32(data, 20) != 24 {
            return Err(EINVAL);
        }
        (get32(data, 24), get32(data, 12), 0)
    };
    let device = device_mut(runtime, id)?;
    let buffer = device
        .buffers
        .get(&handle)
        .filter(|buffer| buffer.open)
        .ok_or(ENOENT)?;
    let width = get32(data, 4);
    let height = get32(data, 8);
    // PRIME buffers carry no pixel layout. Bound the last visible pixel
    // against the exported range before installing this framebuffer view.
    let row = width.checked_mul(4).ok_or(EINVAL)?;
    if width == 0
        || height == 0
        || pitch < row
        || pitch % 4 != 0
        || offset % 4 != 0
        || (pitch as Word).checked_mul(height as Word - 1)
            .and_then(|start| start.checked_add(offset))
            .and_then(|start| start.checked_add(row as Word))
            .is_none_or(|end| end > buffer.view.bytes)
        || device.framebuffers.len() == BUFFER_LIMIT
    {
        return Err(EINVAL);
    }
    let framebuffer = device
        .next_framebuffer
        .checked_add(atomic::PLANE)
        .filter(|&id| id < atomic::PROPERTY_BASE)
        .ok_or(ENOMEM)?;
    device.next_framebuffer = device.next_framebuffer.checked_add(1).ok_or(ENOMEM)?;
    device.framebuffers.insert(framebuffer, Framebuffer { handle, width, height, pitch, offset });
    put32(data, 0, framebuffer);
    Ok(())
}

// Legacy and atomic flips share the same synchronous publication and
// software completion queue. Reserve the event before making a visible change.
fn flip(
    runtime: &mut Runtime,
    id: Word,
    framebuffer: u32,
    cookie: Option<Word>,
    clips: Option<&[u8]>,
) -> Result<(), i32> {
    if cookie.is_some() {
        sequence::reserve(device_mut(runtime, id)?)?;
        refresh_clock(runtime)?;
    }
    if let Some(bytes) = clips {
        present_regions(runtime, id, framebuffer, atomic::rectangles(bytes))?;
    } else {
        present(runtime, id, framebuffer)?;
    }
    if let Some(cookie) = cookie {
        let now = (runtime.monotonic_ticks as u128 * 1_000_000
            / runtime.monotonic_tick_hz.max(1) as u128) as u64;
        let sequence = drm_refresh::current(runtime) as u32;
        let device = device_mut(runtime, id)?;
        let mut event = [0; EVENT_BYTES];
        put32(&mut event, 0, 2); // DRM_EVENT_FLIP_COMPLETE
        put32(&mut event, 4, EVENT_BYTES as u32);
        put64(&mut event, 8, cookie);
        put32(&mut event, 16, (now / 1_000_000) as u32);
        put32(&mut event, 20, (now % 1_000_000) as u32);
        put32(&mut event, 24, sequence);
        put32(&mut event, 28, CRTC);
        device.events.push_back(event);
        runtime.readiness_changes |= crate::state::readiness::READY_OBJECT;
    }
    Ok(())
}

fn present(runtime: &mut Runtime, id: Word, framebuffer: u32) -> Result<(), i32> {
    let session = graphics_session(runtime, device(runtime, id)?.session)?;
    let frame = [0, 0, session.width, session.height];
    present_regions(runtime, id, framebuffer, core::iter::once(frame))?;
    device_mut(runtime, id)?.full_update = false;
    Ok(())
}

// The iterator is over an immutable, fully validated snapshot. Publish
// only after all source pages have been copied successfully.
fn present_regions(
    runtime: &mut Runtime,
    id: Word,
    framebuffer: u32,
    areas: impl Iterator<Item = [Word; 4]> + Clone,
) -> Result<(), i32> {
    let device = device(runtime, id)?;
    let fb = *device.framebuffers.get(&framebuffer).ok_or(ENOENT)?;
    let view = device.buffers.get(&fb.handle).ok_or(ENOENT)?.view;
    let session_id = device.session;
    let session = graphics_session(runtime, session_id)?;
    if fb.width as Word != session.width || fb.height as Word != session.height {
        return Err(EINVAL);
    }
    let full_update = device.full_update;
    let device = device_mut(runtime, id)?;
    device.full_update = true;
    device.scanout_epoch = device.scanout_epoch.wrapping_add(1);
    let destination = io_stage!(runtime, DrmSurface, super::drm_surface::ensure(runtime, session_id))?;
    let stride = session.width * 4;
    let mut cached_page = None;
    #[cfg(feature = "syscall-scope")]
    let (mut copied_bytes, mut page_queries) = (0u64, 0u64);
    let copied: Result<(), i32> = io_stage!(runtime, @body crate::common::scope_io::IoPhase::DrmCopy, {
        for [left, top, right, bottom] in areas.clone() {
            #[cfg(feature = "syscall-scope")]
            runtime.syscall_scope.graphics_region(right - left, bottom - top,
                [left, top, right, bottom] == [0, 0, session.width, session.height]);
            for row in top..bottom {
                let mut copied = left * 4;
                while copied < right * 4 {
                    let offset = view.offset + fb.offset + row * fb.pitch as Word + copied;
                    let index = offset / LINUX_PAGE_SIZE;
                    let page = match cached_page {
                        Some((previous, address)) if previous == index => address,
                        _ => {
                            #[cfg(feature = "syscall-scope")]
                            { page_queries += 1; }
                            let address = super::memfd::page(runtime, view.memory, index)?;
                            cached_page = Some((index, address));
                            address
                        }
                    };
                    let within = offset % LINUX_PAGE_SIZE;
                    let bytes = (right * 4 - copied).min(LINUX_PAGE_SIZE - within);
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            (page + within) as *const u8,
                            (destination + row * stride + copied) as *mut u8,
                            bytes,
                        );
                    }
                    #[cfg(feature = "syscall-scope")]
                    { copied_bytes += bytes as u64; }
                    copied += bytes;
                }
            }
        }
        Ok(())
    });
    #[cfg(feature = "syscall-scope")]
    runtime.syscall_scope.graphics_copy(copied_bytes, page_queries);
    copied?;
    let published = io_stage!(runtime, DrmPublish,
        super::drm_surface::damage(runtime, session_id, areas));
    #[cfg(feature = "syscall-scope")]
    runtime.syscall_scope.graphics_publish(published.is_ok());
    published?;
    let device = device_mut(runtime, id)?;
    device.current = framebuffer;
    device.full_update = full_update;
    Ok(())
}

pub(super) fn map(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    bytes: Word,
    prot: Word,
    flags: Word,
    file: LinuxFile,
    offset: Word,
) -> Result<Word, i32> {
    if offset == 0 || offset % LINUX_PAGE_SIZE != 0 || flags & 3 != 1 || prot & LINUX_PROT_EXEC != 0
    {
        return Err(EINVAL);
    }
    let handle = u32::try_from(offset / LINUX_PAGE_SIZE).map_err(|_| EINVAL)?;
    let buffer = *device(runtime, file.resource)?
        .buffers
        .get(&handle)
        .filter(|buffer| buffer.open)
        .ok_or(EINVAL)?;
    super::dma_buf::map_view(runtime, pid, address, bytes, prot, flags, buffer.view, 0)
}

pub(super) fn read(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    address: Word,
    bytes: Word,
) -> Result<Word, i32> {
    if bytes == 0 {
        return Ok(0);
    }
    if bytes < EVENT_BYTES {
        return Err(EINVAL);
    }
    let mut copied = 0;
    while copied + EVENT_BYTES <= bytes {
        let Some(event) = device(runtime, file.resource)?.events.front().copied() else {
            break;
        };
        if let Err(error) = output(
            runtime,
            pid,
            address.checked_add(copied).ok_or(EFAULT)?,
            &event,
        ) {
            if copied == 0 {
                return Err(error);
            }
            break;
        }
        device_mut(runtime, file.resource)?.events.pop_front();
        copied += EVENT_BYTES;
    }
    if copied == 0 {
        return Err(EAGAIN);
    }
    Ok(copied)
}

pub(super) fn ready(runtime: &Runtime, id: Word) -> bool {
    device(runtime, id).is_ok_and(|device| !device.events.is_empty()
        || device.broker.as_ref().is_some_and(|b| b.queue.borrow().ready_index().is_some()))
}

fn collect_buffer(runtime: &mut Runtime, id: Word, handle: u32) {
    let Ok(device) = device_mut(runtime, id) else {
        return;
    };
    if device
        .buffers
        .get(&handle)
        .is_some_and(|buffer| !buffer.open)
        && !device.framebuffers.values().any(|fb| fb.handle == handle)
    {
        if let Some(buffer) = device.buffers.remove(&handle) {
            if let Some(render) = &mut device.render {
                render.release(handle);
                runtime.readiness_changes |= crate::state::readiness::READY_OBJECT;
            }
            super::memfd::collect(runtime, buffer.view.memory);
        }
    }
}

pub(super) fn release(runtime: &mut Runtime, file: LinuxFile) {
    let buffers: Vec<_> = match device(runtime, file.resource) {
        Ok(device) => device
            .buffers
            .values()
            .map(|buffer| buffer.view.memory)
            .collect(),
        Err(_) => return,
    };
    let worker = device(runtime, file.resource).is_ok_and(|d| d.broker.is_some());
    let pending = device(runtime, file.resource).ok()
        .and_then(|d| d.commit.as_ref().map(|c| c.fence.clone()));
    super::eventfd::release(runtime, file);
    if runtime.poll_objects.get(file.resource).is_none() {
        if let Some(fence) = pending {
            atomic::signal_output(runtime, fence, EIO);
        }
        if worker {
            runtime.readiness_changes |= crate::state::readiness::READY_DRM_SYNC;
        }
        for memory in buffers {
            super::memfd::collect(runtime, memory);
        }
    }
}
