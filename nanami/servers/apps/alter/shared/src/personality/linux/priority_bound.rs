/// Linux static priority limits are independent of the calling task.
pub fn priority_bound(policy: i32, maximum: bool) -> Option<usize> {
    match policy {
        0 | 3 | 5 | 6 => Some(0), // OTHER, BATCH, IDLE, DEADLINE
        1 | 2 => Some(if maximum { 99 } else { 1 }),
        _ => None,
    }
}
