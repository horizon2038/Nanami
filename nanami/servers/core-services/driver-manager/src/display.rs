//! Boot-time display selection. Declining a probe must leave firmware scanout
//! intact; an already-active display is never replaced by a second writer.
use nanami_client::device::{DisplayFailure, DisplayStage};
use nanami_runtime::{RequestError, Word};

#[derive(Default, PartialEq, Eq)]
enum Backend {
    #[default]
    Unavailable,
    Probing,
    Native,
    Framebuffer,
}

#[derive(Default)]
pub struct Selection {
    probe_pid: Word,
    backend: Backend,
    failure: Option<DisplayFailure>,
}

impl Selection {
    pub fn start(candidate: Option<&str>) -> Self {
        let mut selection = Self::default();
        if let Some(image) = candidate {
            match crate::spawn(image) {
                Ok(pid) => {
                    selection.probe_pid = pid;
                    selection.backend = Backend::Probing;
                    return selection;
                }
                Err(error) => {
                    selection.failure = Some(DisplayFailure {
                        stage: DisplayStage::Spawn,
                        vendor: 0,
                        device: 0,
                    });
                    nanami_runtime::println!(
                        "[driver-manager] display driver {} spawn failed: {}; selecting framebuffer",
                        image,
                        error
                    );
                }
            }
        }
        if let Err(error) = selection.fallback() {
            nanami_runtime::println!("[driver-manager] framebuffer unavailable: {}", error);
        }
        selection
    }

    fn fallback(&mut self) -> Result<(), RequestError> {
        crate::start_framebuffer()?;
        self.backend = Backend::Framebuffer;
        Ok(())
    }

    pub fn failure(&self) -> Word {
        self.failure.map_or(0, DisplayFailure::encode)
    }

    pub fn report(&mut self, caller: Word, ready: Word, detail: Word) -> Result<(), RequestError> {
        if self.probe_pid == 0 || caller != self.probe_pid {
            return Err(RequestError::Status(
                nanami_runtime::OS_RESPONSE_PERMISSION_DENIED,
            ));
        }
        if ready > 1 || self.backend != Backend::Probing || (ready != 0 && detail != 0) {
            return Err(RequestError::InvalidArgument);
        }
        if ready == 0 {
            // Old reports and the render-only driver use a plain decline.
            // Do not commit a diagnostic until framebuffer startup succeeds.
            let failure = if detail == 0 {
                None
            } else {
                Some(DisplayFailure::decode(detail)
                    .filter(|f| f.stage != DisplayStage::Spawn)
                    .ok_or(RequestError::InvalidArgument)?)
            };
            self.fallback()?;
            self.failure = failure;
        } else {
            self.backend = Backend::Native;
            nanami_runtime::println!("[driver-manager] native display ready pid={}", caller);
        }
        Ok(())
    }
}
