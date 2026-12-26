//! Retain window images across compositor repaints. A window is identified
//! by its generation-bearing id, independently of stacking order.
use super::{Compositor, ImageView, Rect, Surface};
use alloc::collections::BTreeMap;
use core::sync::atomic::{fence, AtomicUsize, Ordering};
use nanami_client::{
    gfx::honoka::{
        HONOKA_IMAGE_DAMAGE_BYTES, HONOKA_IMAGE_DAMAGE_LIMIT, HONOKA_IMAGE_SLOTS,
        HONOKA_REQUEST_ABORT_IMAGES, HONOKA_REQUEST_ATTACH_IMAGE, HONOKA_REQUEST_COMMIT_IMAGE,
        HONOKA_REQUEST_COMMIT_IMAGE_LIST, HONOKA_REQUEST_IMAGE_DAMAGE_PAGE,
        HONOKA_REQUEST_IMAGE_SESSION,
    },
    gpu::{
        self,
        resource::{CPU_MAPPING, TIMELINE, WAIT, XRGB8888},
        session::{Mapping, Session, Transfer},
    },
};
use nanami_runtime::{RequestError, Word};

type Reply = Result<(Word, Word), RequestError>;
const INVALID: RequestError = RequestError::InvalidArgument;

#[derive(Default)]
pub(super) struct Surfaces {
    session: Option<Session>,
    windows: BTreeMap<Word, Swapchain>,
}

struct Slot {
    mapping: Mapping,
    layout: gpu::Layout,
}

struct Swapchain {
    extent: (Word, Word),
    slots: [Option<Slot>; HONOKA_IMAGE_SLOTS],
    timeline: Option<Word>,
    damage_page: Option<Word>,
    acquired: Word,
    current: Word,
    sequence: Word,
}

impl Surfaces {
    pub(super) fn remove(&mut self, id: Word) {
        let Some(surface) = self.windows.remove(&id) else {
            return;
        };
        if let Some(base) = surface.damage_page {
            let _ = nanami_runtime::request_mapping_release(base, HONOKA_IMAGE_DAMAGE_BYTES);
        }
        let Some(session) = &self.session else { return };
        for mut slot in surface.slots.into_iter().flatten() {
            if let Err(error) = session.unmap(&mut slot.mapping) {
                nanami_runtime::println!("[honoka] image unmap failed: {}", error);
            }
        }
        if let Some(sync) = surface.timeline {
            let _ = session.release(sync);
        }
    }

    fn attach(
        &mut self,
        owner: Word,
        id: Word,
        extent: (Word, Word),
        image: Transfer,
        wait: Word,
    ) -> Reply {
        let session = self.session.as_ref().ok_or(INVALID)?;
        let existing = self.windows.get(&id);
        if existing.is_some() && wait != 0 {
            return Err(INVALID);
        }
        let index = match existing {
            Some(s) => s.slots.iter().position(Option::is_none).ok_or(INVALID)?,
            None => 0,
        };
        let extent = existing.map_or(extent, |s| s.extent);
        let (handle, rights) = session.import_from(image, owner)?;
        let result = (|| {
            if rights != CPU_MAPPING {
                return Err(INVALID);
            }
            let desc = session.layout(handle)?;
            let bytes = desc.mapped_bytes().ok_or(INVALID)?;
            let layout = gpu::Layout {
                width: desc.width as Word,
                height: desc.height as Word,
                stride: desc.stride as Word,
                bytes,
            };
            if desc.format != XRGB8888 || (layout.width, layout.height) != extent {
                return Err(INVALID);
            }
            let timeline = if wait != 0 {
                let (sync, grant) = session.import_from(
                    Transfer {
                        source: image.source,
                        token: wait,
                    },
                    owner,
                )?;
                if grant != WAIT || !matches!(session.query(sync), Ok((TIMELINE, WAIT))) {
                    let _ = session.release(sync);
                    return Err(INVALID);
                }
                Some(sync)
            } else {
                None
            };
            let mapping = match session.map(handle, bytes) {
                Ok(mapping) => mapping,
                Err(e) => {
                    if let Some(sync) = timeline {
                        let _ = session.release(sync);
                    }
                    return Err(e);
                }
            };
            let surface = self.windows.entry(id).or_insert_with(|| Swapchain {
                extent,
                slots: Default::default(),
                timeline,
                damage_page: None,
                acquired: 0,
                current: 0,
                sequence: 0,
            });
            surface.slots[index] = Some(Slot { mapping, layout });
            Ok((index + 1, 0))
        })();
        // The mapping pins the backing independently of the imported name.
        let _ = session.release(handle);
        result
    }
}

impl Compositor {
    pub fn image_request(&mut self, owner: Word, code: Word, args: [Word; 4]) -> Reply {
        let [id, a, b, c] = args;
        let index = self.find_owned_window(owner, id)?;
        let window = self.windows[index];
        if !matches!(
            window.surface,
            Surface::Detached { .. } | Surface::Registered(_)
        ) {
            return Err(INVALID);
        }
        let content = window.content_rect();
        match code {
            HONOKA_REQUEST_IMAGE_SESSION if [a, b, c] == [0; 3] => {
                if self.images.session.is_none() {
                    self.images.session = Some(Session::open(self.framebuffer.display_port())?);
                }
                Ok((
                    self.images.session.as_ref().ok_or(INVALID)?.id(),
                    HONOKA_IMAGE_SLOTS,
                ))
            }
            HONOKA_REQUEST_ATTACH_IMAGE => {
                let reply = self.images.attach(
                    owner,
                    id,
                    (content.width as Word, content.height as Word),
                    Transfer {
                        source: a,
                        token: b,
                    },
                    c,
                )?;
                if matches!(window.surface, Surface::Detached { .. }) {
                    self.windows[index].surface = Surface::Registered(None);
                }
                Ok(reply)
            }
            HONOKA_REQUEST_ABORT_IMAGES if [a, b, c] == [0; 3] => {
                let surface = self.images.windows.get(&id).ok_or(INVALID)?;
                if surface.current != 0 {
                    return Err(INVALID);
                }
                self.images.remove(id);
                self.windows[index].surface = Surface::EMPTY;
                Ok((0, 0))
            }
            HONOKA_REQUEST_IMAGE_DAMAGE_PAGE if [a, b, c] == [0; 3] => {
                let surface = self.images.windows.get_mut(&id).ok_or(INVALID)?;
                if surface.damage_page.is_some() {
                    return Err(INVALID);
                }
                let (local, remote) =
                    nanami_runtime::request_shared_memory(owner, HONOKA_IMAGE_DAMAGE_BYTES)?;
                surface.damage_page = Some(local);
                Ok((remote, HONOKA_IMAGE_DAMAGE_BYTES))
            }
            HONOKA_REQUEST_COMMIT_IMAGE | HONOKA_REQUEST_COMMIT_IMAGE_LIST => {
                let surface = self.images.windows.get_mut(&id).ok_or(INVALID)?;
                if surface.current == a {
                    return Err(INVALID);
                }
                let slot = surface
                    .slots
                    .get(a.checked_sub(1).ok_or(INVALID)?)
                    .and_then(Option::as_ref)
                    .ok_or(INVALID)?;
                let layout = slot.layout;
                let mut rects = [gpu::Rect::default(); HONOKA_IMAGE_DAMAGE_LIMIT];
                let count = if code == HONOKA_REQUEST_COMMIT_IMAGE_LIST {
                    if surface.current == 0 || !(1..=rects.len()).contains(&c) {
                        return Err(INVALID);
                    }
                    let base = surface.damage_page.ok_or(INVALID)? as *const AtomicUsize;
                    // Ignore later producer edits. A malformed suffix must
                    // not publish a prefix, advance the timeline or flip.
                    for (i, rect) in rects[..c].iter_mut().enumerate() {
                        let word = unsafe { (*base.add(i)).load(Ordering::Acquire) };
                        *rect = gpu::Rect::decode_packed(layout, word).ok_or(INVALID)?;
                    }
                    c
                } else {
                    rects[0] = if c == 0 {
                        gpu::Rect {
                            x: 0,
                            y: 0,
                            width: layout.width,
                            height: layout.height,
                        }
                    } else {
                        if surface.current == 0 {
                            return Err(INVALID);
                        }
                        gpu::Rect::decode_packed(layout, c).ok_or(INVALID)?
                    };
                    1
                };
                let sequence = surface.sequence.checked_add(1).ok_or(INVALID)?;
                if let Some(sync) = surface.timeline {
                    if b <= surface.acquired {
                        return Err(INVALID);
                    }
                    // Do not park the desktop behind one client's render.
                    if self.images.session.as_ref().ok_or(INVALID)?.value(sync)? < b {
                        return Ok((0, 0));
                    }
                } else if b != 0 {
                    return Err(INVALID);
                }
                fence(Ordering::Acquire);
                let previous = surface.current;
                surface.current = a;
                surface.acquired = b;
                surface.sequence = sequence;
                let window = &mut self.windows[index];
                window.surface = Surface::Registered(Some(ImageView {
                    address: slot.mapping.address(),
                    width: layout.width,
                    height: layout.height,
                    stride: layout.stride,
                    bytes: layout.stride * layout.height,
                }));
                for damage in &rects[..count] {
                    self.mark_dirty(Rect::new(
                        content.x + damage.x as i32,
                        content.y + damage.y as i32,
                        damage.width as i32,
                        damage.height as i32,
                    ));
                }
                // Painting and request dispatch share the compositor event
                // loop. No subsequent repaint can read the previous slot.
                fence(Ordering::Release);
                Ok((sequence, previous))
            }
            _ => Err(INVALID),
        }
    }
}
