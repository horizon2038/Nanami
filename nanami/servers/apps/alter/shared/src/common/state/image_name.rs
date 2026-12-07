//! Bounded display metadata must not limit Linux executable pathnames.
use super::ManagedProcess;

impl ManagedProcess {
    pub(super) fn set_image_name(&mut self, name: &[u8]) -> bool {
        if name.is_empty() { return false; }
        let stored = name.len().min(self.image_name.len());
        self.image_name.fill(0);
        self.image_name[..stored].copy_from_slice(&name[..stored]);
        self.image_name_len = stored;
        self.comm.fill(0);
        let comm = name.len().min(self.comm.len() - 1);
        self.comm[..comm].copy_from_slice(&name[..comm]);
        true
    }
}
