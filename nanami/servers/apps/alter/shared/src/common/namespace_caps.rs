//! Per-task Linux rights scoped to a newly created user namespace.
//! These bits never become native capabilities or backing VFS credentials.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NamespaceCaps {
    pub permitted: u32,
    pub effective: u32,
}

impl NamespaceCaps {
    pub const NONE: Self = Self { permitted: 0, effective: 0 };
    const CHROOT: u32 = 1 << 18;
    const ADMIN: u32 = 1 << 21;
    const SUPPORTED: u32 = Self::CHROOT | Self::ADMIN;
    pub const OWNER: Self = Self { permitted: Self::SUPPORTED, effective: Self::SUPPORTED };

    pub fn can_chroot(self) -> bool { self.effective & Self::CHROOT != 0 }
    pub fn can_create_pid_namespace(self) -> bool { self.effective & Self::ADMIN != 0 }

    // No inheritable, ambient or upper-word bits. A dropped permitted
    // bit cannot be acquired back in this namespace.
    pub fn restrict(self, effective: u32, permitted: u32) -> Option<Self> {
        (permitted & !self.permitted == 0 && effective & !permitted == 0)
            .then_some(Self { permitted, effective })
    }
}
