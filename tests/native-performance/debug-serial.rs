//! Exercise both Nanami debug writers with a recording kernel-call stub.
#![allow(dead_code)]

extern crate self as a9n_abi;
extern crate self as nun;
use std::cell::RefCell;

thread_local! {
    static UART: RefCell<String> = const { RefCell::new(String::new()) };
    static DISPLAY: RefCell<String> = const { RefCell::new(String::new()) };
}

pub mod arch {
    pub mod debug_call {
        pub fn write_char(c: char) {
            crate::UART.with_borrow_mut(|s| s.push(c));
        }
    }
}

#[macro_export]
macro_rules! println {
    ($($arg:tt)*) => {{
        $crate::UART.with_borrow_mut(|s| s.push_str(&format!($($arg)*)));
    }};
}

mod boot_display {
    pub fn enabled() -> bool {
        true
    }

    pub fn write(args: core::fmt::Arguments<'_>) {
        crate::DISPLAY.with_borrow_mut(|s| s.push_str(&args.to_string()));
    }
}

#[path = "../../nanami/servers/libs/nanami-runtime/src/debug.rs"]
mod debug;
#[path = "../../nanami/src/nanami_utils/log.rs"]
pub mod log;
mod nanami_utils {
    pub use crate::log;
}

#[test]
fn alpha_preserves_the_boot_display() {
    force_info!("boot {}", 7);
    DISPLAY.with_borrow(|s| assert_eq!(s, "boot 7"));
    UART.with_borrow(|s| {
        if option_env!("NANAMI_DEBUG_SERIAL") == Some("0") {
            assert!(s.is_empty());
        } else {
            assert_eq!(s, "[Nanami][  INFO] boot 7");
        }
    });
}

#[test]
fn runtime_covers_raw_and_formatted_output() {
    debug::write_char('a');
    debug::write_string("b");
    debug::print_char('c');
    debug::print(format_args!("d"));
    debug::println(format_args!("[app] {}", 42));
    UART.with_borrow(|s| {
        if option_env!("NANAMI_DEBUG_SERIAL") == Some("0") {
            assert!(s.is_empty());
        } else {
            assert_eq!(s, "abcd[                 app] 42\r\n");
        }
    });
}
