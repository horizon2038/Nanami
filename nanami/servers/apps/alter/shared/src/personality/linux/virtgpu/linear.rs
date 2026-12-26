//! The Venus worker can attach linear host storage to a resource ID.
//! Non-blob GEM maps the separate guest backing. Transfer boxes move
//! bytes between these two stores without a supervisor-side staging copy.
use super::*;

const PIPE_BUFFER: u32 = 0;
const PIPE_TEXTURE_2D: u32 = 2;
const R8_UNORM: u32 = 64;
const Y_0_TOP: u32 = 1;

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
