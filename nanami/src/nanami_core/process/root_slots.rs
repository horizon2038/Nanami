//! Provenance for the flat Native root owned by Alpha. Never discover an
//! unknown capability's type by sending it a type-specific operation number.
//! Foreign revocation may empty a tracked slot without changing it to another
//! object type. Thus type provenance is not an exact occupancy oracle.
use nun::CapabilityError;

pub fn install_notification_alias(
    known_notification: bool,
    mut copy: impl FnMut() -> Result<(), CapabilityError>,
    mut remove: impl FnMut() -> Result<(), CapabilityError>,
) -> Result<(), CapabilityError> {
    if copy().is_ok() {
        return Ok(());
    }
    if !known_notification {
        return Err(CapabilityError::PermissionDenied);
    }
    remove()?;
    copy()
}

#[derive(Clone, Copy)]
pub struct RootSlotTypes {
    slots: [u64; 8],
}

impl RootSlotTypes {
    // Native roots start at slot 1. Keep the directory flag in the unused
    // slot-zero bits so each process's type map still fits in 64 bytes.
    const PCB_DIRECTORY: u64 = 1;

    pub const fn empty() -> Self {
        Self { slots: [0; 8] }
    }
    pub fn native() -> Self {
        let mut types = Self::empty();
        for slot in 1..8 {
            types.other(slot);
        }
        types.notification(21);
        types.ipc(20);
        types
    }
    pub fn clear(&mut self, slot: usize) {
        self.set(slot, 0);
    }
    fn set(&mut self, slot: usize, kind: u64) {
        if slot == nanami_uapi::os::TASK_PCB_DIRECTORY_SLOT {
            self.slots[0] &= !Self::PCB_DIRECTORY;
        }
        if (1..256).contains(&slot) {
            let shift = 2 * (slot % 32);
            self.slots[slot / 32] = (self.slots[slot / 32] & !(3 << shift)) | (kind << shift);
        }
    }
    fn kind(&self, slot: usize) -> u64 {
        if !(1..256).contains(&slot) {
            return 0;
        }
        (self.slots[slot / 32] >> (2 * (slot % 32))) & 3
    }
    pub fn notification(&mut self, slot: usize) {
        self.set(slot, 1);
    }
    pub fn ipc(&mut self, slot: usize) {
        self.set(slot, 2);
    }
    pub fn other(&mut self, slot: usize) {
        self.set(slot, 3);
    }
    pub fn is_notification(&self, slot: usize) -> bool {
        self.kind(slot) == 1
    }
    pub fn is_ipc(&self, slot: usize) -> bool {
        self.kind(slot) == 2
    }
    pub fn occupied(&self, slot: usize) -> bool {
        self.kind(slot) != 0
    }

    /// Only after Alpha has created the supervisor's dedicated child node.
    pub fn record_pcb_directory(&mut self) {
        self.other(nanami_uapi::os::TASK_PCB_DIRECTORY_SLOT);
        self.slots[0] |= Self::PCB_DIRECTORY;
    }

    pub fn has_pcb_directory(&self) -> bool {
        self.slots[0] & Self::PCB_DIRECTORY != 0
    }
}
