//! Pure ELF serialization and positioned-I/O control state. Native instruction
//! execution and provider IPC are verified separately on the owned test image.
#![allow(dead_code, unused_imports)]
extern crate self as nanami_runtime;
pub type Word = usize;
pub const OS_RESPONSE_OK: Word = 0;
#[derive(Debug)]
pub enum RequestError {
    InvalidArgument,
    Protocol,
    Unsupported,
}

#[path = "../../nanami/servers/apps/alter/shared/src/common/native_actor.rs"]
mod native_actor;
#[path = "../../nanami/servers/apps/alter/shared/src/common/read_worker.rs"]
mod read_worker;

fn word(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}

#[test]
fn tiny_elf_keeps_rx_code_rw_ipc_and_required_symbol_in_distinct_pages() {
    for code_bytes in [40, 128, 769, 2048, 3584] {
        let code = vec![0x93; code_bytes];
        let config = code_bytes - 40;
        let parameters = [0x5a; 40];
        let image = native_actor::Image::new(&code, config, &parameters).unwrap();
        let bytes = image.bytes();
        assert!(bytes.len() <= 4096);
        assert_eq!(&bytes[..7], b"\x7fELF\x02\x01\x01");
        let machine = if cfg!(target_arch = "x86_64") {
            62u16
        } else {
            183u16
        };
        assert_eq!(
            u16::from_le_bytes(bytes[18..20].try_into().unwrap()),
            machine
        );
        let base = if cfg!(target_arch = "x86_64") {
            0x1000000
        } else {
            0x1000
        };
        assert_eq!(word(bytes, 24), base + 192);
        assert_eq!(word(bytes, 32), 64);
        assert_eq!(&bytes[54..62], &[56, 0, 2, 0, 64, 0, 3, 0]);
        assert_eq!(&bytes[64..72], &[1, 0, 0, 0, 5, 0, 0, 0]);
        assert_eq!(word(bytes, 72), 0);
        assert_eq!(word(bytes, 80), base);
        assert_eq!(word(bytes, 96), (192 + code_bytes) as u64);
        assert_eq!(word(bytes, 104), 4096);
        assert_eq!(word(bytes, 112), 4096);
        assert_eq!(&bytes[120..128], &[1, 0, 0, 0, 6, 0, 0, 0]);
        assert_eq!(word(bytes, 128), 0);
        assert_eq!(word(bytes, 136), base + 4096);
        assert_eq!(word(bytes, 152), 0);
        assert_eq!(word(bytes, 160), 4096);
        assert_eq!(word(bytes, 168), 4096);
        assert!(bytes[192..192 + config].iter().all(|&byte| byte == 0x93));
        assert_eq!(&bytes[192 + config..192 + code_bytes], &parameters);
        let sections = word(bytes, 40) as usize;
        assert_eq!(sections, (192 + code_bytes + 7) & !7);
        let symbols = word(bytes, sections + 64 + 24) as usize;
        let strings = word(bytes, sections + 128 + 24) as usize;
        assert_eq!(&bytes[strings..strings + 20], b"\0__ipc_buffer_start\0");
        assert_eq!(
            &bytes[symbols + 24..symbols + 32],
            &[1, 0, 0, 0, 0x11, 0, 0xf1, 0xff]
        );
        assert_eq!(word(bytes, symbols + 32), base + 4096);
        assert_eq!(word(bytes, symbols + 40), 4096);
        assert_eq!(symbols + 48, bytes.len());
        assert!(code.iter().all(|&byte| byte == 0x93));
    }
}

#[test]
fn malformed_elf_code_or_configuration_is_rejected_before_spawn() {
    assert!(native_actor::Image::new(&[], 0, &[]).is_err());
    assert!(native_actor::Image::new(&[0; 4096], 0, &[]).is_err());
    assert!(native_actor::Image::new(&[0; 40], 1, &[0; 40]).is_err());
    assert!(native_actor::Image::new(&[0; 40], usize::MAX, &[0; 40]).is_err());
    assert!(native_actor::Image::new(&[0; 40], 41, &[]).is_err());
    assert!(native_actor::Image::new(&[0; 40], 40, &[]).is_ok());
}
