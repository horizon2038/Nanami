use core::sync::atomic::{AtomicBool, Ordering};

static INFO_LOG_ENABLED: AtomicBool = AtomicBool::new(false);

pub fn set_info_enabled(enabled: bool) {
    INFO_LOG_ENABLED.store(enabled, Ordering::Relaxed);
}

pub fn info_enabled() -> bool {
    INFO_LOG_ENABLED.load(Ordering::Relaxed)
}

#[inline]
pub fn serial_enabled() -> bool {
    !matches!(option_env!("NANAMI_DEBUG_SERIAL"), Some("0"))
}

// Keep framebuffer output independent of the per-character kernel debug call.
#[macro_export]
macro_rules! serial_println {
    ($($arg:tt)*) => {{
        if $crate::nanami_utils::log::serial_enabled() {
            nun::println!($($arg)*);
        }
    }};
}

#[macro_export]
macro_rules! force_info {
    ($($arg:tt)*) => {{
        if $crate::boot_display::enabled() {
            $crate::boot_display::write(format_args!($($arg)*));
        }
        $crate::serial_println!(
            "[Nanami][{:>6}] {}",
            "INFO",
            format_args!($($arg)*)
        );
    }};
}

#[macro_export]
macro_rules! info {
    ($($arg:tt)*) => {{
        if $crate::boot_display::enabled() {
            $crate::boot_display::write(format_args!($($arg)*));
        }
        if $crate::nanami_utils::log::info_enabled() {
            $crate::serial_println!(
                "[Nanami][{:>6}] {}",
                "INFO",
                format_args!($($arg)*)
            );
        }
    }};
}

#[macro_export]
macro_rules! error {
    ($($arg:tt)*) => {{
        if $crate::boot_display::enabled() {
            $crate::boot_display::write(format_args!("ERROR: {}", format_args!($($arg)*)));
        }
        $crate::serial_println!(
            "[Nanami][{}{:>6}\x1b[0m] {}",
            "\x1b[31m",
            "ERROR",
            format_args!($($arg)*)
        );
    }};
}

#[macro_export]
macro_rules! warn {
    ($($arg:tt)*) => {{
        if $crate::boot_display::enabled() {
            $crate::boot_display::write(format_args!("WARN: {}", format_args!($($arg)*)));
        }
        $crate::serial_println!(
            "[Nanami][{}{:>6}\x1b[0m] {}",
            "\x1b[38;5;208m",
            "WARN",
            format_args!($($arg)*)
        );
    }};
}

// only debug build
#[cfg(debug_assertions)]
#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => {{
        $crate::serial_println!(
            "[Nanami][{}{:>6}\x1b[0m] {}",
            "\x1b[34m",
            "DEBUG",
            format_args!($($arg)*)
        );
    }};
}

#[cfg(not(debug_assertions))]
#[macro_export]
macro_rules! debug {
    ($($arg:tt)*) => {};
}
