//! Production x86-64/AArch64 stat writers and architecture-independent statx.
#![allow(dead_code)]
#[allow(dead_code)]
#[path = "../../nanami/servers/libs/nanami-posix/src/constants.rs"]
mod posix_constants;
extern crate self as nanami_runtime;
pub type Word = usize;
const LINUX_STATX_SIZE: usize = 256;
#[path = "../../nanami/servers/apps/alter/shared/src/common/arch/aarch64.rs"]
mod arm;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/stat.rs"]
mod production;
#[path = "../../nanami/servers/apps/alter/shared/src/common/arch/x86_64.rs"]
mod x86;

fn u64_at(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
fn u32_at(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}

#[test]
fn every_stat_layout_preserves_live_link_counts_including_unlinked_open_files() {
    for inode in [1, 26185, u32::MAX as Word] {
        for mode in [0o100640, 0o040755, 0o120777, 0o140600] {
            for links in [0, 1, 2, 3, u16::MAX as Word] {
                let packed = inode | (mode << 32) | (links << 48);
                let (number, permissions, count) = production::unpack_inode_metadata(packed, 0);
                assert_eq!((number, permissions, count), (inode, mode, links));
                let mut x86_bytes = [0xcc; x86::STAT_SIZE + 16];
                let mut arm_bytes = [0xcc; arm::STAT_SIZE + 16];
                let mut statx = [0xcc; LINUX_STATX_SIZE + 16];
                unsafe {
                    x86::write_stat_buffer(
                        x86_bytes.as_mut_ptr() as Word,
                        number,
                        513,
                        permissions,
                        0,
                        count,
                    );
                    arm::write_stat_buffer(
                        arm_bytes.as_mut_ptr() as Word,
                        number,
                        513,
                        permissions,
                        0,
                        count,
                    );
                    production::write_statx_buffer(
                        statx.as_mut_ptr() as Word,
                        number,
                        513,
                        permissions,
                        count,
                        (0, 0),
                        None,
                    );
                }
                assert_eq!(u64_at(&x86_bytes, 8), inode as u64);
                assert_eq!(u64_at(&arm_bytes, 8), inode as u64);
                assert_eq!(u64_at(&statx, 32), inode as u64);
                assert_eq!(u64_at(&x86_bytes, 16), links as u64);
                assert_eq!(u32_at(&arm_bytes, 20), links as u32);
                assert_eq!(u32_at(&statx, 16), links as u32);
                assert_eq!(u32_at(&x86_bytes, 24), mode as u32);
                assert_eq!(u32_at(&arm_bytes, 16), mode as u32);
                assert_eq!(
                    u16::from_le_bytes(statx[28..30].try_into().unwrap()),
                    mode as u16
                );
                assert_eq!(u64_at(&x86_bytes, 48), 513);
                assert_eq!(u64_at(&arm_bytes, 48), 513);
                assert_eq!(u64_at(&statx, 40), 513);
                assert_eq!(u32_at(&statx, 0), 0x307);
                assert_eq!(
                    u64_at(&statx, 56),
                    0,
                    "do not advertise unsupported statx attributes"
                );
                assert_eq!(&x86_bytes[x86::STAT_SIZE..], &[0xcc; 16]);
                assert_eq!(&arm_bytes[arm::STAT_SIZE..], &[0xcc; 16]);
                assert_eq!(&statx[LINUX_STATX_SIZE..], &[0xcc; 16]);
            }
        }
    }
}

#[test]
fn synthetic_nodes_keep_their_default_without_fabricating_disk_link_counts() {
    assert_eq!(
        production::unpack_inode_metadata(42, 0o020666),
        (42, 0o020666, 1)
    );
    assert_eq!(
        crate::posix_constants::POSIX_STAT_INCLUDE_LINKS,
        nanami_uapi::vfs::VFS_STAT_INCLUDE_LINKS
    );
}

#[test]
fn statx_exposes_the_device_number_in_rdev_only() {
    let mut sx = [0xcc; LINUX_STATX_SIZE];
    for device in [(116, 16), (226, 128), (8, 259)] {
        unsafe {
            production::write_statx_buffer(
                sx.as_mut_ptr() as Word, 42, 0, 0o020666, 1, device, None,
            );
        }
        assert_eq!(u32_at(&sx, 128), device.0 as u32);
        assert_eq!(u32_at(&sx, 132), device.1 as u32);
        assert_eq!(u64_at(&sx, 136), 0);
    }
}

#[test]
fn disk_attributes_match_stat_and_statx_without_claiming_a_birth_time() {
    let a = nanami_uapi::vfs::StatAttributes {
        inode: 42, block_size: 1024, uid: 0x12345678, gid: 0x98765432,
        atime: -9, mtime: 1234, ctime: 5678, blocks: 2,
    };
    let mut sx = [0xcc; LINUX_STATX_SIZE + 1];
    let mut amd = [0xcc; x86::STAT_SIZE + 1];
    let mut arm = [0xcc; arm::STAT_SIZE + 1];
    let mode = 0o100644;
    unsafe {
        production::write_statx_buffer(sx.as_mut_ptr() as Word, 42, 8193, mode, 1, (0, 0), Some(a));
        x86::write_stat_buffer(amd.as_mut_ptr() as Word, 42, 8193, mode, 0, 1);
        arm::write_stat_buffer(arm.as_mut_ptr() as Word, 42, 8193, mode, 0, 1);
        production::write_stat_attributes(amd.as_mut_ptr() as Word, x86::STAT_UID_OFFSET, a);
        production::write_stat_attributes(arm.as_mut_ptr() as Word, arm::STAT_UID_OFFSET, a);
    }
    assert_eq!(u32_at(&sx, 0), 0x7ff);
    assert_eq!(u32_at(&sx, 4), 1024);
    assert_eq!(u32_at(&sx, 20), a.uid);
    assert_eq!(u32_at(&sx, 24), a.gid);
    assert_eq!(u64_at(&sx, 48), 2);
    assert_eq!(&sx[80..96], &[0; 16]);
    assert_eq!(sx[LINUX_STATX_SIZE], 0xcc);
    for (buf, owner) in [(&amd[..], 28), (&arm[..], 24)] {
        assert_eq!(u32_at(buf, owner), a.uid);
        assert_eq!(u32_at(buf, owner + 4), a.gid);
        assert_eq!(u64_at(buf, 56), 1024);
        assert_eq!(u64_at(buf, 64), 2);
        for (st, statx, seconds) in [(72,64,-9i64),(88,112,1234),(104,96,5678)] {
            assert_eq!(u64_at(&sx, statx) as i64, seconds);
            assert_eq!(u64_at(&sx, statx + 8), 0);
            assert_eq!(&buf[st..st+16], &sx[statx..statx+16]);
        }
        assert_eq!(buf[buf.len()-1], 0xcc);
    }
}

#[test]
fn query_selects_one_permission_class_and_honors_the_regular_execute_bit() {
    use production::allows_access as allows;
    for bits in 0..=0o777 {
        for mode in 0..=7 {
            let file = 0o100000 | bits;
            assert_eq!(allows(file, mode, 0, 8, false), mode & 1 == 0 || bits & 0o111 != 0);
            assert!(allows(0o040000 | bits, mode, 0, 8, false));
            for (user, member, shift) in [(8, true, 6), (8, false, 6), (9, true, 3), (9, false, 0)] {
                let mask = mode << shift;
                assert_eq!(allows(file, mode, user, 8, member), bits & mask == mask);
            }
        }
    }
}
