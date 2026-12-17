use core::fmt;

// Applies only to the kernel debug channel, independently of terminal I/O.
#[inline]
fn enabled() -> bool {
    !matches!(option_env!("NANAMI_DEBUG_SERIAL"), Some("0"))
}

pub fn write_char(c: char) {
    if enabled() {
        a9n_abi::arch::debug_call::write_char(c);
    }
}

pub fn write_string(s: &str) {
    if !enabled() {
        return;
    }
    for b in s.as_bytes().iter().copied() {
        let c = if b.is_ascii() { b as char } else { '?' };
        write_char(c);
    }
}

fn write_server_tagged_line_prefix(s: &str) -> bool {
    let Some(rest) = s.strip_prefix('[') else {
        return false;
    };
    let Some(end) = rest.find(']') else {
        return false;
    };

    let name = &rest[..end];
    const SERVER_NAME_MAX: usize = 20usize;
    let mut ascii_name = [0u8; SERVER_NAME_MAX];
    let mut used = 0usize;
    for b in name.as_bytes().iter().copied() {
        if !b.is_ascii() {
            return false;
        }
        if used >= SERVER_NAME_MAX {
            break;
        }
        ascii_name[used] = b;
        used += 1;
    }
    if used == 0 || used > SERVER_NAME_MAX {
        return false;
    }

    write_char('[');
    let pad = SERVER_NAME_MAX.saturating_sub(used);
    for _ in 0..pad {
        write_char(' ');
    }
    let mut i = 0usize;
    while i < used {
        write_char(ascii_name[i] as char);
        i += 1;
    }
    write_char(']');
    write_string(&rest[end + 1..]);
    true
}

struct DebugWriter;

impl fmt::Write for DebugWriter {
    fn write_str(&mut self, s: &str) -> fmt::Result {
        if !write_server_tagged_line_prefix(s) {
            write_string(s);
        }
        Ok(())
    }
}

pub fn print(args: fmt::Arguments<'_>) {
    if !enabled() {
        return;
    }
    let mut writer = DebugWriter;
    let _ = fmt::write(&mut writer, args);
}

pub fn println(args: fmt::Arguments<'_>) {
    print(args);
    write_char('\r');
    write_char('\n');
}

pub fn print_char(c: char) {
    write_char(c);
}
