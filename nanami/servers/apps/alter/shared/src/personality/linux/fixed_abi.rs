//! Constant Linux responses shared by the controller and the local receiver.
#[cfg(target_arch = "x86_64")]
const UNAME_MACHINE: &[u8] = b"x86_64";
#[cfg(target_arch = "aarch64")]
const UNAME_MACHINE: &[u8] = b"aarch64";

// Constant fields are shared across calls. Leave one byte for the
// terminating NUL even when the architecture name fills the field.
pub static UTS: [u8; 65 * 6] = {
    let fields: [&[u8]; 6] = [
        b"Nanami Alter/Linux",
        b"nanami",
        b"0.1.0",
        b"#1 Nanami/A9N",
        UNAME_MACHINE,
        b"(none)",
    ];
    let mut output = [0; 65 * 6];
    let mut field = 0;
    while field < fields.len() {
        let mut byte = 0;
        while byte < fields[field].len() && byte < 64 {
            output[field * 65 + byte] = fields[field][byte];
            byte += 1;
        }
        field += 1;
    }
    output
};

/// The emulated scheduler reports the same normal policy and mask to
/// both dispatchers. Physical CPU placement is maintained separately.
pub const NORMAL_PRIORITY: i32 = 0;
pub const AFFINITY: usize = 1;
