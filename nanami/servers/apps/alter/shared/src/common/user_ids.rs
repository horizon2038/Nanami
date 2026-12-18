//! A prepared tree keeps its original backing credentials. A child user
//! namespace can map just those credentials, independently for UID and GID.
//! The controller copies this value on fork and publishes a map change to
//! all live members before returning to dispatch.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UserIds {
    pub serial: usize,
    pub parent: usize,
    pub parent_uid: u32,
    pub parent_gid: u32,
    pub uid: u32,
    pub gid: u32,
    pub deny_groups: bool,
    pub depth: u8,
}

impl Default for UserIds {
    fn default() -> Self { Self::INITIAL }
}

impl UserIds {
    pub const INITIAL: Self = Self {
        serial: 0, parent: 0, parent_uid: u32::MAX, parent_gid: u32::MAX,
        uid: u32::MAX, gid: u32::MAX, deny_groups: false, depth: 0,
    };

    // Both parent mappings must be immutable before a nested namespace
    // can be created. Keep their values even after the last parent exits.
    pub fn child(self, serial: usize, uid: u32, gid: u32) -> Self {
        debug_assert_ne!(serial, 0);
        Self {
            serial,
            parent: self.serial,
            parent_uid: self.user(uid, uid),
            parent_gid: self.group(gid, gid),
            deny_groups: self.deny_groups,
            depth: self.depth + 1,
            ..Self::INITIAL
        }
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
