//! Small relocation-free ELF64 DSO. All offsets are checked by parser tests.
pub const PAGE: usize = 4096;
pub const CODE: usize = 640;
const DYNAMIC: usize = 176;
const SYMBOLS: usize = 336;
const HASH: usize = 432;
const VERSIONS: usize = 460;
const DEFINITION: usize = 468;
const STRINGS: usize = 496;
const NAMES: &[u8] = b"\0__vdso_clock_gettime\0LINUX_2.6\0linux-vdso.so.1\0__vdso_gettimeofday\0__vdso_time\0";

#[cfg(target_arch = "x86_64")]
fn instructions() -> (&'static [u8], usize, usize) {
    let timeval: usize;
    let seconds: usize;
    let start: usize;
    let end: usize;
    // Skip the literal body when obtaining its bytes. Internal RIP references
    // are relative to that body and remain valid after copying into the DSO.
    unsafe {
        core::arch::asm!("jmp 29f", ".balign 8", "28:", include_str!("clock-x86_64.S"), "27:",
            "29:", "lea {start}, [rip + 28b]", "lea {end}, [rip + 27b]",
            "lea {timeval}, [rip + 30b]", "lea {seconds}, [rip + 31b]",
            start = out(reg) start, end = out(reg) end,
            timeval = out(reg) timeval, seconds = out(reg) seconds,
            options(nostack, preserves_flags));
        (core::slice::from_raw_parts(start as *const u8, end - start), timeval - start, seconds - start)
    }
}

pub fn build(page: &mut [u8; PAGE], counter: u64, period: u64, anchor: Option<(usize, usize)>) -> bool {
    #[cfg(not(target_arch = "x86_64"))]
    { let _ = (page, counter, period, anchor); false }
    #[cfg(target_arch = "x86_64")]
    {
        let (code, timeval, seconds) = instructions();
        if timeval < 32 || timeval >= seconds || seconds >= code.len() || CODE + code.len() > 2048 || STRINGS + NAMES.len() > CODE
            || period == 0 || period > 100_000_000 {
            return false;
        }
        page.fill(0);
        page[..7].copy_from_slice(b"\x7fELF\x02\x01\x01");
        u16_at(page, 16, 3); u16_at(page, 18, 62); u32_at(page, 20, 1);
        u64_at(page, 24, CODE as u64); u64_at(page, 32, 64);
        u64_at(page, 40, 2048);
        u16_at(page, 52, 64); u16_at(page, 54, 56); u16_at(page, 56, 2);
        u16_at(page, 58, 64); u16_at(page, 60, 9); u16_at(page, 62, 8);
        // PT_LOAD: mapped image is one RX page, no TLS or writable segment.
        u32_at(page, 64, 1); u32_at(page, 68, 5);
        u64_at(page, 96, PAGE as u64); u64_at(page, 104, PAGE as u64);
        u64_at(page, 112, PAGE as u64);
        // PT_DYNAMIC points to immutable, prelinked dynamic metadata.
        u32_at(page, 120, 2); u32_at(page, 124, 4);
        u64_at(page, 128, DYNAMIC as u64); u64_at(page, 136, DYNAMIC as u64);
        u64_at(page, 152, 160); u64_at(page, 160, 160); u64_at(page, 168, 8);
        let version = 22;
        let soname = 32;
        for (i, (tag, value)) in [(4, HASH), (5, STRINGS), (6, SYMBOLS),
            (10, NAMES.len()), (11, 24), (14, soname), (0x6ffffff0, VERSIONS),
            (0x6ffffffc, DEFINITION), (0x6ffffffd, 1), (0, 0)].into_iter().enumerate() {
            u64_at(page, DYNAMIC + i * 16, tag); u64_at(page, DYNAMIC + i * 16 + 8, value as u64);
        }
        // The first symbol ends immediately before the counter descriptor.
        let data = timeval - 32;
        let exports = [(1, 0, data), (48, timeval, seconds), (68, seconds, code.len())];
        for (index, (name, start, end)) in exports.into_iter().enumerate() {
            let symbol = SYMBOLS + (index + 1) * 24;
            u32_at(page, symbol, name);
            page[symbol + 4] = 0x12;
            u16_at(page, symbol + 6, 1);
            u64_at(page, symbol + 8, (CODE + start) as u64);
            u64_at(page, symbol + 16, (end - start) as u64);
            u16_at(page, VERSIONS + 2 * (index + 1), 2);
        }
        // One SysV hash bucket. Chain the three versioned exports in order.
        for (i, value) in [1, 4, 1, 0, 2, 3, 0].into_iter().enumerate() { u32_at(page, HASH + i * 4, value); }
        u16_at(page, DEFINITION, 1); u16_at(page, DEFINITION + 4, 2);
        u16_at(page, DEFINITION + 6, 1);
        u32_at(page, DEFINITION + 8, elf_hash(b"LINUX_2.6"));
        u32_at(page, DEFINITION + 12, 20); u32_at(page, DEFINITION + 20, version);
        page[STRINGS..STRINGS + NAMES.len()].copy_from_slice(NAMES);
        page[CODE..CODE + code.len()].copy_from_slice(code);
        u64_at(page, CODE + data, counter);
        u64_at(page, CODE + data + 8, period);
        let (epoch, monotonic) = anchor.unwrap_or((0, usize::MAX));
        u64_at(page, CODE + data + 16, epoch as u64);
        u64_at(page, CODE + data + 24, monotonic as u64);
        let section_names = b"\0.text\0.dynsym\0.dynstr\0.hash\0.dynamic\0.gnu.version\0.gnu.version_d\0.shstrtab\0";
        let name_base = 2048 + 9 * 64;
        page[name_base..name_base + section_names.len()].copy_from_slice(section_names);
        let mut name = 1;
        for (i, (kind, flags, offset, bytes, link, info, alignment, entry)) in [
            (1, 6, CODE, code.len(), 0, 0, 1, 0),
            (11, 2, SYMBOLS, 96, 3, 1, 8, 24),
            (3, 2, STRINGS, NAMES.len(), 0, 0, 1, 0),
            (5, 2, HASH, 28, 2, 0, 4, 4),
            (6, 2, DYNAMIC, 160, 3, 0, 8, 16),
            (0x6fffffff, 2, VERSIONS, 8, 2, 0, 2, 2),
            (0x6ffffffd, 2, DEFINITION, 28, 3, 1, 4, 0),
            (3, 0, name_base, section_names.len(), 0, 0, 1, 0),
        ].into_iter().enumerate() {
            let at = 2048 + (i + 1) * 64;
            u32_at(page, at, name as u32); u32_at(page, at + 4, kind);
            u64_at(page, at + 8, flags);
            if flags & 2 != 0 { u64_at(page, at + 16, offset as u64); }
            u64_at(page, at + 24, offset as u64); u64_at(page, at + 32, bytes as u64);
            u32_at(page, at + 40, link); u32_at(page, at + 44, info);
            u64_at(page, at + 48, alignment); u64_at(page, at + 56, entry);
            name += section_names[name..].iter().position(|&byte| byte == 0).unwrap() + 1;
        }
        true
    }
}

fn u16_at(page: &mut [u8], offset: usize, value: u16) { page[offset..offset+2].copy_from_slice(&value.to_le_bytes()); }
fn u32_at(page: &mut [u8], offset: usize, value: u32) { page[offset..offset+4].copy_from_slice(&value.to_le_bytes()); }
fn u64_at(page: &mut [u8], offset: usize, value: u64) { page[offset..offset+8].copy_from_slice(&value.to_le_bytes()); }
fn elf_hash(bytes: &[u8]) -> u32 {
    let mut hash = 0u32;
    for &byte in bytes {
        hash = (hash << 4).wrapping_add(u32::from(byte));
        let high = hash & 0xf0000000;
        hash ^= high >> 24;
        hash &= !high;
    }
    hash
}
