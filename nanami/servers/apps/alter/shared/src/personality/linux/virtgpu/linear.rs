//! Legacy VirtGPU linear resources. GEM maps independent guest backing.
//! Transfer boxes move bytes directly between it and the attached Venus
//! storage. Both stores can be non-contiguous.
use super::*;
use core::sync::atomic::{fence, Ordering};

const PIPE_BUFFER: u32 = 0;
const PIPE_TEXTURE_2D: u32 = 2;
const R8_UNORM: u32 = 64;
const Y_0_TOP: u32 = 1;

struct Storage {
    resource: Box<dyn Lease>,
    host: Vec<Word>,
    guest: Vec<Word>,
    bytes: Word,
}

/// A zero blob ID requests fresh, mappable storage attached to this
/// renderer context. Only the guest store is eligible for GEM mmap.
pub(super) fn allocate(
    r: &Runtime, driver: &dyn Renderer, bytes: Word,
) -> Result<(Box<dyn Lease>, Vec<Word>), i32> {
    if bytes == 0 || bytes > MAX_BYTES || bytes % LINUX_PAGE_SIZE != 0 {
        return Err(EINVAL);
    }
    let count = bytes / LINUX_PAGE_SIZE;
    let mut pages = Vec::new();
    pages.try_reserve_exact(count).map_err(|_| ENOMEM)?;
    let mut guest = Vec::new();
    guest.try_reserve_exact(count).map_err(|_| ENOMEM)?;
    let flags = nanami_uapi::gpu::venus::render::MAPPABLE as u32;
    let (resource, host) = driver.blob(0, bytes, flags)?;
    if host.len() != count || resource.resource() == 0 {
        return Err(EIO);
    }
    let mut storage = Box::new(Storage { resource, host, guest, bytes });
    // SHARE and partial munmap refer to exact Alpha allocations. Create
    // independent page owners through the same batch factory as memfd.
    let mut batch = [0; nanami_uapi::os::OS_MEMORY_PAGES_MAX];
    while storage.guest.len() < count {
        let n = (count - storage.guest.len()).min(batch.len());
        if n > 1 && r.create_memfd_pages(&mut batch[..n]).map_err(map_request_error)? {
            storage.guest.extend_from_slice(&batch[..n]);
        } else {
            for _ in 0..n {
                let page = nanami_runtime::request_memory_create(LINUX_PAGE_SIZE)
                    .map_err(map_request_error)?;
                if page == 0 || page.checked_add(LINUX_PAGE_SIZE).is_none() {
                    return Err(EIO);
                }
                storage.guest.push(page);
            }
        }
    }
    pages.extend_from_slice(&storage.guest);
    Ok((storage, pages))
}

impl Drop for Storage {
    fn drop(&mut self) {
        // Poll objects and pending jobs retain the same lease. Only the
        // driver owns the host pages. Never free them as memfd RAM.
        for &page in &self.guest {
            let _ = nanami_runtime::request_mapping_release(page, LINUX_PAGE_SIZE);
        }
    }
}

impl Lease for Storage {
    fn resource(&self) -> u32 {
        self.resource.resource()
    }

    fn transfer(&self, header: Header) -> Result<(), i32> {
        let guest = header.blob as u32 as Word;
        let host = (header.blob >> 32) as Word;
        let pitch = header.ring as Word;
        let line = header.bytes as u32 as Word;
        let rows = (header.bytes >> 32) as Word;
        let limit = self.bytes.checked_sub(guest.max(host)).ok_or(EINVAL)?;
        if !matches!(header.op, TO_HOST | FROM_HOST) || header.resource != self.resource()
            || line == 0 || line > pitch || rows == 0 || line > limit
            || rows - 1 > (limit - line) / pitch
        {
            return Err(EINVAL);
        }
        fence(Ordering::Acquire);
        let (rows, line) = if pitch == line { (1, rows * line) } else { (rows, line) };
        for row in 0..rows {
            let mut copied = 0;
            while copied < line {
                let offset = row * pitch + copied;
                let local = (guest + offset) % LINUX_PAGE_SIZE;
                let a = self.guest[(guest + offset) / LINUX_PAGE_SIZE] + local;
                let index = (host + offset) / LINUX_PAGE_SIZE;
                let within = (host + offset) % LINUX_PAGE_SIZE;
                let b = self.host[index] + within;
                let chunk = (line - copied).min(LINUX_PAGE_SIZE - within.max(local));
                let (src, dst) = if header.op == TO_HOST { (a, b) } else { (b, a) };
                // SAFETY: the service validates the returned page list.
                // The independent guest allocation is retained in this
                // lease and the checked row ranges bound both addresses.
                unsafe { core::ptr::copy_nonoverlapping(src as *const u8, dst as *mut u8, chunk) };
                copied += chunk;
            }
        }
        // Publish even writes to a write-combined aperture before the
        // completion is made visible to other clients.
        fence(Ordering::SeqCst);
        Ok(())
    }
}

pub(super) fn create(broker: &Broker, render: &Render, data: &[u8]) -> Result<Header, i32> {
    let target = word(data, 0);
    let format = word(data, 4);
    let width = word(data, 12);
    let height = word(data, 16);
    let cpp = match (target, format) {
        (PIPE_BUFFER, R8_UNORM) if height == 1 => 1,
        (PIPE_TEXTURE_2D, R8_UNORM) => 1,
        // VIRGL_FORMAT_B8G8R8A8, B8G8R8X8, R8G8B8A8 and R8G8B8X8 UNORM.
        (PIPE_TEXTURE_2D, 1 | 2 | 67 | 134) => 4,
        _ => return Err(EINVAL),
    };
    // Bind bits are usage hints. No depth/stencil, separate layers,
    // mipmaps, multisampling, or reattachment to an existing GEM object.
    if width == 0
        || height == 0
        || word(data, 8) & 1 != 0
        || word(data, 20) != 1
        || word(data, 24) != 1
        || word(data, 28) != 0
        || word(data, 32) > 1
        || word(data, 36) & !Y_0_TOP != 0
        || word(data, 40) != 0
    {
        return Err(EINVAL);
    }
    let row = width.checked_mul(cpp).ok_or(EINVAL)?;
    let pitch = match word(data, 52) {
        0 => row,
        n if n >= row && n % cpp == 0 => n,
        _ => return Err(EINVAL),
    };
    let requested = word(data, 48) as Word;
    let bytes = requested.max(1).div_ceil(LINUX_PAGE_SIZE) * LINUX_PAGE_SIZE;
    if bytes > MAX_BYTES || u64::from(pitch) * u64::from(height) > bytes as u64 {
        return Err(EINVAL);
    }
    Ok(Header {
        op: LINEAR,
        context: render.context,
        resource: reserve_resource(broker, render)?,
        bytes: bytes as u64,
        blob: u64::from(width) | (u64::from(height) << 32),
        flags: cpp,
        ring: pitch,
        ..Header::default()
    })
}

pub(super) fn transfer(
    device: &Device,
    render: &Render,
    op: u32,
    data: &[u8],
) -> Result<(Header, DmaBuf), i32> {
    let handle = word(data, 0);
    let resource = render.resources.get(&handle).ok_or(ENOENT)?;
    let layout = resource.linear.ok_or(EINVAL)?;
    let view = device
        .buffers
        .get(&handle)
        .filter(|b| b.open)
        .ok_or(ENOENT)?
        .view;
    let x = word(data, 4);
    let y = word(data, 8);
    let width = word(data, 16);
    let rows = word(data, 20);
    // Explicit transfer strides are only legal on host3d blobs.
    if word(data, 12) != 0
        || word(data, 24) != 1
        || word(data, 28) != 0
        || word(data, 36) != 0
        || word(data, 40) != 0
        || width == 0
        || rows == 0
        || width > layout.width
        || x > layout.width - width
        || rows > layout.height
        || y > layout.height - rows
    {
        return Err(EINVAL);
    }
    // Layout validation bounds every host offset by MAX_BYTES. The
    // independent guest offset already points to the first transferred byte.
    let guest = word(data, 32);
    let host = y * layout.pitch + x * layout.cpp;
    let line = width * layout.cpp;
    let span = (rows - 1) * layout.pitch + line;
    if guest as Word + span as Word > view.bytes {
        return Err(EINVAL);
    }
    Ok((
        Header {
            op,
            context: render.context,
            resource: resource.id,
            blob: u64::from(guest) | (u64::from(host) << 32),
            bytes: u64::from(line) | (u64::from(rows) << 32),
            ring: layout.pitch,
            ..Header::default()
        },
        view,
    ))
}
