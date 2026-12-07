//! Linux memory-pressure readers need MemAvailable, not just MemFree. Until
//! reclaimable cache has independent accounting, use the live free-byte count
//! as a conservative available estimate; never count virtual reservations or
//! invent Linux slab/LRU/zone statistics.
use core::fmt::{self, Write};

pub(super) fn format(total: usize, free: usize) -> ([u8; 128], usize) {
    struct Text {
        bytes: [u8; 128],
        used: usize,
    }
    impl Write for Text {
        fn write_str(&mut self, value: &str) -> fmt::Result {
            let end = self.used.checked_add(value.len()).ok_or(fmt::Error)?;
            let output = self.bytes.get_mut(self.used..end).ok_or(fmt::Error)?;
            output.copy_from_slice(value.as_bytes());
            self.used = end;
            Ok(())
        }
    }
    let mut text = Text {
        bytes: [0; 128],
        used: 0,
    };
    let free = free.min(total) / 1024;
    // Three usize values and these literal labels always fit in 128 bytes.
    let result = write!(
        text,
        "MemTotal:       {} kB\nMemFree:        {} kB\nMemAvailable:   {} kB\n",
        total / 1024,
        free,
        free
    );
    debug_assert!(result.is_ok());
    (text.bytes, text.used)
}
