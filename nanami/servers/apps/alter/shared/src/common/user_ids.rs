//! A prepared tree keeps its original backing credentials. A child user
//! namespace can map just those credentials, independently for UID and GID.
//! The controller copies this value on fork and publishes a map change to
//! all live members before returning to dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserIds {
    pub serial: usize,
    pub uid: u32,
    pub gid: u32,
    pub deny_groups: bool,
}

impl Default for UserIds {
    fn default() -> Self { Self::INITIAL }
}

impl UserIds {
    pub const INITIAL: Self = Self { serial: 0, uid: u32::MAX, gid: u32::MAX, deny_groups: false };

    pub fn child(serial: usize) -> Self {
        debug_assert_ne!(serial, 0);
        Self { serial, ..Self::INITIAL }
    }

    pub fn user(self, owner: u32, id: u32) -> u32 {
        self.translate(owner, id, self.uid)
    }

    pub fn group(self, owner: u32, id: u32) -> u32 {
        self.translate(owner, id, self.gid)
    }

    fn translate(self, owner: u32, id: u32, inside: u32) -> u32 {
        if self.serial == 0 { id }
        else if owner == id && inside != u32::MAX { inside }
        else { 65534 }
    }
}
