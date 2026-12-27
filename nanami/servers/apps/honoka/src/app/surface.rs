//! Visible window storage, independent of desktop geometry and z-order.
//! A view is borrowed for the current compositor operation. The queue,
//! fbdev mapping or imported slot owns the underlying allocation.
use nanami_client::gfx::honoka::HONOKA_DAMAGE_QUEUE_BYTES;
use nanami_runtime::{RequestError, Word};

#[derive(Clone, Copy)]
pub(super) struct ImageView {
    pub address: Word,
    pub bytes: Word,
    pub width: usize,
    pub height: usize,
    pub stride: usize,
}

impl ImageView {
    pub fn packed(address: Word, width: usize, height: usize) -> Self {
        // Both allocation paths already checked the dense pixel size.
        Self {
            address,
            bytes: width * height * 4,
            width,
            height,
            stride: width * 4,
        }
    }
}

#[derive(Clone, Copy)]
pub(super) enum Surface {
    Detached {
        mode: Option<(usize, usize)>,
    },
    Queue {
        base: Word,
        image: ImageView,
    },
    Fbdev {
        live: ImageView,
        capture: Option<Word>,
        polled: bool,
    },
    // Mapping and timeline ownership reside in the window's slot table.
    Registered(Option<ImageView>),
}

impl Surface {
    pub const EMPTY: Self = Self::Detached { mode: None };

    pub fn queue(base: Word, width: usize, height: usize) -> Self {
        Self::Queue {
            base,
            image: ImageView::packed(base + HONOKA_DAMAGE_QUEUE_BYTES, width, height),
        }
    }

    pub fn image(self) -> Option<ImageView> {
        match self {
            Self::Detached { .. } => None,
            Self::Queue { image, .. } => Some(image),
            Self::Fbdev { live, capture, .. } => Some(ImageView {
                address: capture.unwrap_or(live.address),
                ..live
            }),
            Self::Registered(image) => image,
        }
    }

    pub fn polled(self) -> bool {
        matches!(self, Self::Fbdev { polled: true, .. })
    }

    pub fn detach_fbdev(&mut self) -> Result<(), RequestError> {
        let Self::Fbdev { live, capture, .. } = *self else {
            return Err(RequestError::InvalidArgument);
        };
        // A failed release may have consumed its mapping. Never sample
        // or retry uncertain addresses. Preserve the mode for reattach.
        *self = Self::Detached {
            mode: Some((live.width, live.height)),
        };
        let result = capture.map_or(Ok(()), |base| {
            nanami_runtime::request_mapping_release(base, live.bytes)
        });
        result.and(nanami_runtime::request_mapping_release(
            live.address,
            live.bytes,
        ))
    }

    pub fn close(mut self) {
        match self {
            Self::Queue { base, image } => {
                let _ = nanami_runtime::request_mapping_release(
                    base,
                    HONOKA_DAMAGE_QUEUE_BYTES + image.bytes,
                );
            }
            Self::Fbdev { .. } => {
                let _ = self.detach_fbdev();
            }
            Self::Detached { .. } | Self::Registered(_) => {}
        }
    }
}
