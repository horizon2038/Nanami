//! Each Linux graphics session owns a mailbox of registered Honoka
//! images. Copy from guest GEM pages directly to the released image. Only
//! display servers without packed-image support need a shared legacy canvas.
use super::*;
use crate::abi::SLOT_DISPLAY_SERVICE;
use alloc::collections::BTreeMap;
use nanami_client::gpu::{self, resource::PACKED_IMAGE};

#[path = "drm_queue.rs"]
mod queue;
#[path = "drm_repair.rs"]
mod repair;

#[derive(Default)]
pub(crate) struct Surfaces {
    display: Option<Word>,
    windows: BTreeMap<Word, Surface>,
}

struct Surface {
    stream: honoka::ImageStream,
    stale: [repair::Damage; honoka::scanout::SLOTS],
    missed_wake: bool,
    wakes: Word,
    repairs: Word,
    render_commits: Word,
}

impl Surfaces {
    pub(super) fn attached(&self, id: Word) -> bool {
        self.windows.contains_key(&id)
    }

    pub(super) fn remove(&mut self, id: Word) {
        if let Some(surface) = self.windows.remove(&id) {
            if option_env!("NANAMI_KMS_PROFILE") == Some("1") {
                nanami_runtime::println!(
                    "[alter.kms] session={} commits={} wakes={} repair-bytes={}",
                    id, surface.stream.commits(), surface.wakes, surface.repairs
                );
            }
        }
    }

    fn display(&mut self) -> Result<Word, i32> {
        if let Some(port) = self.display {
            return Ok(port);
        }
        nanami_client::registry::connect_display_service(SLOT_DISPLAY_SERVICE)
            .map_err(map_request_error)?;
        let port = nanami_runtime::ipc::process_slot_descriptor(SLOT_DISPLAY_SERVICE);
        let features = gpu::session::features(port).map_err(map_request_error)?;
        let port = if features & PACKED_IMAGE != 0 {
            port
        } else {
            0
        };
        self.display = Some(port);
        Ok(port)
    }
}

/// Read this session's successful KMS publications without acquiring
/// a writable image. The optional pipe sample covers the whole display.
pub(super) fn counters(runtime: &Runtime, id: Word) -> Result<[Word; 4], i32> {
    let images = &runtime.drm_images;
    let surface = images.windows.get(&id).ok_or(ENODEV)?;
    let port = images.display.filter(|&port| port != 0).ok_or(ENODEV)?;
    use nanami_client::gfx::{
        display_service_profile, DISPLAY_PROFILE_FLIP_SAMPLE, DISPLAY_SCANOUT_SAMPLE,
    };
    let (frame, latches) = display_service_profile(port, DISPLAY_SCANOUT_SAMPLE)
        .or_else(|error| match error {
            // Older display servers only sample during explicit profiling.
            nanami_runtime::RequestError::Status(_) =>
                display_service_profile(port, DISPLAY_PROFILE_FLIP_SAMPLE),
            _ => Err(error),
        })
        .unwrap_or_default();
    Ok([surface.stream.commits(), frame, latches, surface.render_commits])
}

pub(super) fn ensure(
    runtime: &mut Runtime,
    id: Word,
    overwrite: impl Iterator<Item = [Word; 4]> + Clone,
) -> Result<Word, i32> {
    let session = graphics_session(runtime, id)?;
    if session.guest_framebuffer != 0 {
        return Err(EBUSY);
    }
    let images = &mut runtime.drm_images;
    let display = images.display()?;
    if display == 0 {
        return queue::ensure(runtime, id);
    }
    let surface = match images.windows.entry(id) {
        alloc::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
        alloc::collections::btree_map::Entry::Vacant(entry) => {
            let stream = honoka::ImageStream::open(
                display,
                session.honoka_port,
                session.window_id,
                session.width,
                session.height,
            )
            .map_err(map_request_error)?;
            entry.insert(Surface {
                stream,
                stale: Default::default(),
                missed_wake: false,
                wakes: 0,
                repairs: 0,
                render_commits: 0,
            })
        }
    };
    let index = surface.stream.writable_index().map_err(map_request_error)?;
    let full = overwrite.clone().any(|r| r == [0, 0, session.width, session.height]);
    if !full && surface.stream.needs_repair().map_err(map_request_error)? {
        surface.stale[index].full(session.width, session.height);
    }
    let (back, front) = surface.stream.buffers(full).map_err(map_request_error)?;
    if let Some(front) = front {
        // A failed source read after a partial write must not leak a
        // half-rendered image into a subsequent sparse update.
        let bytes = unsafe {
            surface.stale[index].repair(front, back, session.width, overwrite)
        };
        if option_env!("NANAMI_KMS_PROFILE") == Some("1") {
            surface.repairs = surface.repairs.saturating_add(bytes);
        }
    }
    surface.stale[index].full(session.width, session.height);
    Ok(back)
}

pub(super) fn damage(
    runtime: &mut Runtime,
    id: Word,
    areas: impl Iterator<Item = [Word; 4]> + Clone,
    render_buffer: bool,
) -> Result<(), i32> {
    let Some(surface) = runtime.drm_images.windows.get_mut(&id) else {
        return queue::damage(runtime, id, areas);
    };
    let (width, height) = surface.stream.extent();
    let first = surface.stream.commits() == 0;
    let index = surface.stream.writable_index().map_err(map_request_error)?;
    for (i, stale) in surface.stale.iter_mut().enumerate() {
        if i == index {
            stale.clear();
        } else if first {
            stale.full(width, height);
        } else {
            stale.extend(areas.clone(), width, height);
        }
    }
    let deltas = core::array::from_fn(|i| {
        let stale = &surface.stale[i];
        if stale.is_full(width, height) {
            &[][..]
        } else {
            stale.rects()
        }
    });
    let wake = surface.stream.publish(deltas).map_err(map_request_error)?;
    // Publication already advanced the mailbox even if its wake needs
    // a retry. Count only commits sourced from a renderer-backed primary.
    if render_buffer {
        surface.render_commits = surface.render_commits.saturating_add(1);
    }
    if wake || surface.missed_wake {
        surface.missed_wake = true;
        notify_graphics_session(runtime.graphics[id - 1])?;
        surface.missed_wake = false;
        if option_env!("NANAMI_KMS_PROFILE") == Some("1") {
            surface.wakes = surface.wakes.saturating_add(1);
        }
    }
    if first {
        nanami_runtime::println!(
            "[alter/linux] Honoka image stream session={} extent={}x{}",
            id,
            width,
            height
        );
    }
    Ok(())
}
