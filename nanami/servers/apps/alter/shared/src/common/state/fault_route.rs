//! Per-task routing for a sealed fault receiver. Never inherited through fork.
#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum FaultRoute {
    #[default]
    Central,
    Counting(u8),
    Local,
    Disabled,
}

impl FaultRoute {
    // Routing changes cost more than a single call. Do not install a receiver
    // on an isolated query or alternate between resolvers for mixed traffic.
    pub fn observe(&mut self, local: bool) -> bool {
        *self = match (*self, local) {
            (Self::Disabled | Self::Local, _) => return false,
            (_, false) => Self::Central,
            (Self::Central, true) => Self::Counting(1),
            (Self::Counting(7), true) => return true,
            (Self::Counting(count), true) => Self::Counting(count + 1),
        };
        false
    }
}
