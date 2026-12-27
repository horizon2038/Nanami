//! FreeBSD amd64 uses 13 length bits and IOC_VOID for no argument.
//! libdrm uses the system ioctl macros, including for driver extensions.
//! Normalize only the DRM and DMA-BUF commands handled by Alter. The
//! shared handlers still validate the exact command, direction and size.
const IOC_VOID: usize = 0x2000_0000;
const IOC_OUT: usize = 0x4000_0000;
const IOC_IN: usize = 0x8000_0000;
const IOC_INOUT: usize = IOC_IN | IOC_OUT;
const IOC_DIRMASK: usize = IOC_VOID | IOC_INOUT;

pub(super) fn request(value: usize) -> Option<usize> {
    // The session leader's _IO('N', 0x76) binds a trusted GPU service.
    // Do not normalize other private control requests.
    if value == IOC_VOID | 0x4e76 {
        return Some(0x4e76);
    }
    let group = (value >> 8) & 255;
    if group != b'd' as usize && value & 0xffff != 0x6200 {
        return Some(value);
    }
    if value > u32::MAX as usize {
        return None;
    }
    let command = value & !IOC_DIRMASK;
    let direction = match value & IOC_DIRMASK {
        IOC_VOID if command >> 16 == 0 => 0,
        IOC_IN => 1,
        IOC_OUT => 2,
        IOC_INOUT => 3,
        _ => return None,
    };
    Some(command | (direction << 30))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_freebsd_drm_and_dma_buf_but_not_other_devices() {
        for (bsd, linux) in [
            (0x2000_4e76, 0x4e76), // BIND_DRIVER
            (0xc040_6400, 0xc040_6400), // VERSION
            (0x8008_6409, 0x4008_6409), // GEM_CLOSE
            (0x4004_6402, 0x8004_6402), // GET_MAGIC
            (0x2000_641e, 0x0000_641e), // SET_MASTER
            (0x8008_6200, 0x4008_6200), // DMA_BUF_IOCTL_SYNC
            (0x8004_6600, 0x8004_6600), // unrelated group
        ] {
            assert_eq!(request(bsd), Some(linux));
        }
        for invalid in [0x641e, 0x2004_641e, 0xa000_641e, 0x1_c040_6400] {
            assert_eq!(request(invalid), None);
        }
    }
}
