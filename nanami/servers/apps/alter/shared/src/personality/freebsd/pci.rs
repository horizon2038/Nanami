//! Read-only FreeBSD amd64 PCIOCGETCONF for the per-session VirtGPU.
//! sys/pciio.h in FreeBSD 14.4. The guest bus has one stable slot and
//! no relationship to host PCI configuration space, MMIO or DMA.
pub(super) const GETCONF: usize = 0xc030_7005;
pub(super) const BUS_ID: &[u8] = b"pci:0000:00:00.0\0";
const NAME: &[u8] = b"virtio_gpu";
const VENDOR: u16 = 0x1af4;
const DEVICE: u16 = 0x1050;
const DISPLAY: u8 = 3;
const GENERATION: u32 = 1;
const LAST_DEVICE: u32 = 0;
const LIST_CHANGED: u32 = 1;
const MORE_DEVICES: u32 = 2;
const INVALID: i32 = 22;
const FAULT: i32 = 14;

type Query = [u8; 48];
type Pattern = [u8; 56];
type Device = [u8; 48];

fn word(b: &[u8], index: usize) -> u32 {
    u32::from_le_bytes(b[index..index + 4].try_into().unwrap())
}

fn address(b: &[u8], index: usize) -> usize {
    u64::from_le_bytes(b[index..index + 8].try_into().unwrap()) as usize
}

fn device() -> Device {
    let mut result = [0; 48];
    result[10..12].copy_from_slice(&VENDOR.to_le_bytes());
    result[12..14].copy_from_slice(&DEVICE.to_le_bytes());
    result[14..16].copy_from_slice(&VENDOR.to_le_bytes());
    result[16..18].copy_from_slice(&DEVICE.to_le_bytes());
    result[18] = DISPLAY;
    result[19] = 0x80; // other display controller
    result[21] = 1; // modern virtio-pci
    result[22..22 + NAME.len()].copy_from_slice(NAME);
    result
}

fn matches(pattern: &Pattern, device: &Device) -> bool {
    let flags = word(pattern, 48);
    let name = &pattern[8..25];
    let end = name.iter().position(|&byte| byte == 0).unwrap_or(name.len());
    flags != 0 && flags & !0x1ff == 0
        && (flags & 1 == 0 || pattern[..4] == device[..4])
        && (flags & 2 == 0 || pattern[4] == device[4])
        && (flags & 4 == 0 || pattern[5] == device[5])
        && (flags & 8 == 0 || pattern[6] == device[6])
        && (flags & 16 == 0 || &name[..end] == NAME)
        && (flags & 32 == 0 || pattern[32..40] == device[40..48])
        && (flags & 64 == 0 || pattern[40..42] == device[14..16])
        && (flags & 128 == 0 || pattern[42..44] == device[16..18])
        && (flags & 256 == 0 || pattern[44] == device[18])
}

// Import and validate every requested filter even when an earlier filter
// matched. The result is copied out only after all guest reads succeed.
pub(super) fn enumerate(
    query: &mut Query,
    mut read: impl FnMut(usize, &mut Pattern) -> Result<(), i32>,
) -> Result<Option<(usize, Device)>, i32> {
    let count = word(query, 4) as usize;
    let bytes = word(query, 0) as usize;
    let patterns = address(query, 8);
    let capacity = word(query, 16) as usize;
    let output = address(query, 24);
    let offset = word(query, 32);
    let changed = offset != 0 && word(query, 36) != GENERATION;
    // A single guest syscall cannot force unbounded rounds of usercopy.
    if count > 1024 || bytes != count * 56 { return Err(INVALID); }
    let dev = device();
    let mut found = count == 0;
    if count != 0 && (patterns == 0 || patterns.checked_add(bytes).is_none()) {
        return Err(FAULT);
    }
    if offset == 0 {
        for index in 0..count {
            let mut pattern = [0; 56];
            read(patterns + 56 * index, &mut pattern)?;
            found |= matches(&pattern, &dev);
        }
    }
    let status = if changed {
        LIST_CHANGED
    } else if offset == 0 && found && capacity < dev.len() {
        MORE_DEVICES
    } else {
        LAST_DEVICE
    };
    let matched = offset == 0 && found && status == LAST_DEVICE;
    if matched && (output == 0 || output.checked_add(dev.len()).is_none()) {
        return Err(FAULT);
    }
    query[20..24].copy_from_slice(&u32::from(matched).to_le_bytes());
    query[32..36].copy_from_slice(&u32::from(status == LAST_DEVICE).to_le_bytes());
    query[36..40].copy_from_slice(&GENERATION.to_le_bytes());
    query[40..44].copy_from_slice(&status.to_le_bytes());
    Ok(matched.then_some((output, dev)))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn request(count: u32) -> Query {
        let mut q = [0; 48];
        q[..4].copy_from_slice(&(56 * count).to_le_bytes());
        q[4..8].copy_from_slice(&count.to_le_bytes());
        q[8..16].copy_from_slice(&0x1000u64.to_le_bytes());
        q[16] = 48;
        q[25] = 0x20;
        q
    }

    #[test]
    fn virtual_transport_matches_freebsd_libdrm_pattern_and_ends_enumeration() {
        let mut q = request(1);
        let (address, dev) = enumerate(&mut q, |at, p| {
            assert_eq!(at, 0x1000);
            p[48] = 15;
            Ok(())
        }).unwrap().unwrap();
        assert_eq!(address, 0x2000);
        assert_eq!(&dev[14..18], &[0xf4, 0x1a, 0x50, 0x10]);
        assert_eq!((word(&q, 20), word(&q, 32), word(&q, 40)), (1,1,LAST_DEVICE));
        assert!(enumerate(&mut q, |_, _| unreachable!()).unwrap().is_none());
        assert_eq!(word(&q, 20), 0);
        q[36] = 2;
        assert!(enumerate(&mut q, |_, _| unreachable!()).unwrap().is_none());
        assert_eq!(word(&q, 40), LIST_CHANGED);
    }

    #[test]
    fn unsupported_device_or_partial_filter_never_returns_a_host_function() {
        let mut q = request(1);
        assert!(enumerate(&mut q, |_, p| { p[48] = 4; p[5] = 2; Ok(()) }).unwrap().is_none());
        q = request(2);
        assert_eq!(enumerate(&mut q, |at, p| {
            if at == 0x1000 { p[48] = 1; Ok(()) } else { Err(FAULT) }
        }), Err(FAULT));
        q[0] -= 1;
        assert_eq!(enumerate(&mut q, |_, _| unreachable!()), Err(INVALID));
        q = request(0);
        q[16] = 47;
        assert!(enumerate(&mut q, |_, _| unreachable!()).unwrap().is_none());
        assert_eq!(word(&q, 40), MORE_DEVICES);
        q[16] = 48;
        assert!(enumerate(&mut q, |_, _| unreachable!()).unwrap().is_some());
    }
}
