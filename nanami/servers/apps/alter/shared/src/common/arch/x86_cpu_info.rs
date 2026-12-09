//! Hardware-derived Linux names for features using the existing x87/XMM state.
//! Do not advertise AVX/XSAVE from CPUID alone: extended-state support is separate.
use core::fmt::{self, Write};

struct Info {
    vendor: [u8; 12],
    brand: [u8; 48],
    signature: u32,
    ecx: u32,
    edx: u32,
}

impl Info {
    fn detect(mut cpuid: impl FnMut(u32) -> [u32; 4]) -> Self {
        let root = cpuid(0);
        let mut info = Self { vendor: [0; 12], brand: [0; 48], signature: 0, ecx: 0, edx: 0 };
        for (bytes, word) in info.vendor.chunks_exact_mut(4).zip([root[1], root[3], root[2]]) {
            bytes.copy_from_slice(&word.to_le_bytes());
        }
        if root[0] >= 1 {
            let leaf = cpuid(1);
            info.signature = leaf[0];
            info.ecx = leaf[2];
            info.edx = leaf[3];
        }
        if cpuid(0x8000_0000)[0] >= 0x8000_0004 {
            for (bytes, leaf) in info.brand.chunks_exact_mut(16).zip(0x8000_0002..=0x8000_0004) {
                for (bytes, word) in bytes.chunks_exact_mut(4).zip(cpuid(leaf)) {
                    bytes.copy_from_slice(&word.to_le_bytes());
                }
            }
        }
        info
    }

    fn write(&self, out: &mut impl Write, cores: usize) -> fmt::Result {
        let family = (self.signature >> 8) & 15;
        let model = (self.signature >> 4) & 15;
        let display_family = if family == 15 { family + ((self.signature >> 20) & 255) } else { family };
        let display_model = if family == 6 || family == 15 { model | ((self.signature >> 12) & 240) } else { model };
        let vendor = core::str::from_utf8(&self.vendor).unwrap_or("Unknown").trim_matches('\0');
        let brand = core::str::from_utf8(&self.brand).unwrap_or("").trim_matches('\0').trim();
        for cpu in 0..cores {
            writeln!(out, "processor\t: {cpu}\nvendor_id\t: {vendor}\ncpu family\t: {display_family}\nmodel\t\t: {display_model}")?;
            writeln!(out, "model name\t: {}\nstepping\t: {}", if brand.is_empty() { "Unknown x86_64 processor" } else { brand }, self.signature & 15)?;
            out.write_str("flags\t\t:")?;
            for (word, names) in [(self.edx, &EDX[..]), (self.ecx, &ECX[..])] {
                for &(bit, name) in names {
                    if word & (1 << bit) != 0 {
                        write!(out, " {name}")?;
                    }
                }
            }
            out.write_str("\n\n")?;
        }
        Ok(())
    }
}

const EDX: &[(u32, &str)] = &[
    (0, "fpu"), (4, "tsc"), (8, "cx8"), (15, "cmov"), (19, "clflush"),
    (23, "mmx"), (24, "fxsr"), (25, "sse"), (26, "sse2"),
];
const ECX: &[(u32, &str)] = &[
    (0, "pni"), (1, "pclmulqdq"), (9, "ssse3"), (13, "cx16"),
    (19, "sse4_1"), (20, "sse4_2"), (22, "movbe"), (23, "popcnt"),
    (25, "aes"), (30, "rdrand"),
];

#[cfg(target_arch = "x86_64")]
pub fn write(out: &mut impl Write, cores: usize) -> fmt::Result {
    let info = Info::detect(|leaf| {
        let value = core::arch::x86_64::__cpuid(leaf);
        [value.eax, value.ebx, value.ecx, value.edx]
    });
    info.write(out, cores)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_feature_bit_is_independent_and_uses_the_linux_name() {
        for (is_ecx, names) in [(true, ECX), (false, EDX)] {
            for &(bit, name) in names {
                let mut info = Info::detect(|_| [0; 4]);
                if is_ecx { info.ecx = 1 << bit; } else { info.edx = 1 << bit; }
                let mut text = std::string::String::new();
                info.write(&mut text, 1).unwrap();
                let flags = text.lines().find(|line| line.starts_with("flags")).unwrap();
                assert_eq!(flags.split_once(':').unwrap().1.trim(), name);
            }
        }
    }

    #[test]
    fn unavailable_leaves_are_not_probed_or_invented() {
        let mut calls = std::vec::Vec::new();
        let info = Info::detect(|leaf| { calls.push(leaf); [0; 4] });
        assert_eq!(calls, [0, 0x8000_0000]);
        assert_eq!((info.ecx, info.edx), (0, 0));
        let mut text = std::string::String::new();
        info.write(&mut text, 1).unwrap();
        assert!(text.contains("flags\t\t:\n"));
    }

    #[test]
    fn vendor_brand_signature_and_cpu_count_come_from_their_inputs() {
        let mut calls = std::vec::Vec::new();
        let info = Info::detect(|leaf| {
            calls.push(leaf);
            match leaf {
                0 => [1, u32::from_le_bytes(*b"Genu"), u32::from_le_bytes(*b"ntel"), u32::from_le_bytes(*b"ineI")],
                1 => [0x0009_06ea, 0, 1, 0],
                0x8000_0000 => [0x8000_0004, 0, 0, 0],
                0x8000_0002 => [u32::from_le_bytes(*b"Test"), u32::from_le_bytes(*b" CPU"), 0, 0],
                _ => [0; 4],
            }
        });
        assert_eq!(calls, [0, 1, 0x8000_0000, 0x8000_0002, 0x8000_0003, 0x8000_0004]);
        let mut text = std::string::String::new();
        info.write(&mut text, 4).unwrap();
        assert_eq!(text.matches("flags\t\t: pni\n").count(), 4);
        assert!(text.contains("vendor_id\t: GenuineIntel\n"));
        assert!(text.contains("cpu family\t: 6\nmodel\t\t: 158\nmodel name\t: Test CPU\nstepping\t: 10\n"));
        assert!(text.contains("processor\t: 3\n"));
        assert!(!text.contains("processor\t: 4\n"));
    }

    #[test]
    fn hardware_avx_and_xsave_bits_do_not_claim_os_extended_state_support() {
        let mut info = Info::detect(|_| [0; 4]);
        info.ecx = (1 << 26) | (1 << 27) | (1 << 28) | (1 << 29);
        let mut text = std::string::String::new();
        info.write(&mut text, 1).unwrap();
        assert!(text.contains("flags\t\t:\n"));
    }
}
