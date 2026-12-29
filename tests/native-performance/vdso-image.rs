//! Real prelinked ELF metadata and executable x86 fast path, no mock builder.
#![allow(dead_code)]
#[path = "../../nanami/servers/apps/alter/shared/src/common/vdso/image.rs"]
mod image;
fn u16_at(bytes: &[u8], at: usize) -> u16 { u16::from_le_bytes(bytes[at..at+2].try_into().unwrap()) }
fn u32_at(bytes: &[u8], at: usize) -> u32 { u32::from_le_bytes(bytes[at..at+4].try_into().unwrap()) }
fn u64_at(bytes: &[u8], at: usize) -> u64 { u64::from_le_bytes(bytes[at..at+8].try_into().unwrap()) }

#[cfg(target_arch = "x86_64")]
#[test]
fn elf_has_a_prelinked_rx_load_dynamic_versioned_symbol_and_no_tls_or_relocations() {
    let mut page = [0xa5; image::PAGE];
    assert!(image::build(&mut page, 0x8000, 10_000_000, None, None));
    assert_eq!(&page[..7], b"\x7fELF\x02\x01\x01");
    assert_eq!((u16_at(&page,16),u16_at(&page,18)),(3,62));
    assert_eq!((u16_at(&page,52),u16_at(&page,54),u16_at(&page,56)),(64,56,2));
    let mut dynamic = None;
    for offset in [64,120] {
        let kind = u32_at(&page,offset);
        assert!(matches!(kind,1|2));
        if kind == 1 {
            assert_eq!(u32_at(&page,offset+4),5);
            assert_eq!((u64_at(&page,offset+8),u64_at(&page,offset+16)),(0,0));
            assert_eq!((u64_at(&page,offset+32),u64_at(&page,offset+40)),(4096,4096));
        } else {
            assert_eq!(u32_at(&page,offset+4),4);
            dynamic = Some(u64_at(&page,offset+16) as usize);
        }
    }
    let mut tags = std::collections::BTreeMap::new();
    let mut position = dynamic.unwrap();
    loop {
        let tag=u64_at(&page,position);let value=u64_at(&page,position+8) as usize;
        if tag == 0 { break; }
        assert!(tags.insert(tag,value).is_none());position+=16;
    }
    assert_eq!(tags.len(),9);
    assert_eq!(tags[&11],24);
    let names=tags[&5];
    let string=|index:usize| {
        let tail=&page[names+index..];let n=tail.iter().position(|&b|b==0).unwrap();&tail[..n]
    };
    assert_eq!(string(tags[&14]),b"linux-vdso.so.1");
    let symbol=tags[&6]+24;
    assert_eq!(string(u32_at(&page,symbol) as usize),b"__vdso_clock_gettime");
    assert_eq!(page[symbol+4],0x12);assert_eq!(u16_at(&page,symbol+6),1);
    assert_eq!(u64_at(&page,symbol+8),image::CODE as u64);
    let version=tags[&0x6ffffffc];
    assert_eq!(u16_at(&page,tags[&0x6ffffff0]+2),2);
    assert_eq!((u16_at(&page,version),u16_at(&page,version+4),u16_at(&page,version+6)),(1,2,1));
    assert_eq!(string(u32_at(&page,version+u32_at(&page,version+12) as usize) as usize),b"LINUX_2.6");
    let hash=tags[&4];
    assert_eq!((u32_at(&page,hash),u32_at(&page,hash+4),u32_at(&page,hash+8)),(1,5,1));
    assert_eq!((u32_at(&page,hash+16),u32_at(&page,hash+20),u32_at(&page,hash+24),u32_at(&page,hash+28)),(2,3,4,0));
    for (index,name) in [(2, b"__vdso_time".as_slice()), (3, b"__vdso_gettimeofday".as_slice()),
                         (4, b"__vdso_clock_getres".as_slice())] {
        let at=tags[&6]+index*24;
        assert_eq!(string(u32_at(&page,at) as usize),name);
        assert_eq!(page[at+4],0x12);
        assert_eq!(u16_at(&page,tags[&0x6ffffff0]+2*index),2);
        let pc=u64_at(&page,at+8) as usize;
        assert_eq!(&page[pc..pc+4], &[0xf3,0x0f,0x1e,0xfa]);
    }
    assert!(page[image::CODE..].windows(8).any(|b|b==[0xb8,228,0,0,0,0x0f,0x05,0xc3]));
    let sections = u64_at(&page,40) as usize;
    assert_eq!((u16_at(&page,58),u16_at(&page,60),u16_at(&page,62)),(64,9,8));
    assert!(image::CODE + u64_at(&page,symbol+16) as usize + 16 <= sections);
    for section in 1..9 {
        let at=sections+section*64;
        let offset=u64_at(&page,at+24) as usize;
        let size=u64_at(&page,at+32) as usize;
        assert!(offset.checked_add(size).unwrap() <= page.len());
        let alignment=u64_at(&page,at+48) as usize;
        assert!(alignment.is_power_of_two());
        assert_eq!(offset%alignment,0);
    }
}

#[cfg(all(target_arch = "x86_64", any(target_os = "macos", target_os = "linux")))]
#[test]
fn executable_fast_path_matches_wide_femtosecond_oracle_and_never_writes_mmio() {
    unsafe extern "C" {
        fn mmap(address: *mut u8, size: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
        fn mprotect(address: *mut u8, size: usize, prot: i32) -> i32;
        fn munmap(address: *mut u8, size: usize) -> i32;
    }
    let mut registers=[0u64;512];
    let mut page=[0u8;4096];
    for period in [1, 9_999_999, 10_000_000, 100_000_000] {
        registers[0]=(period<<32)|0x2000;registers[2]=1;
        assert!(image::build(&mut page,registers.as_ptr() as u64,period,None,None));
        let flags=if cfg!(target_os="macos") {0x1002} else {0x22};
        let memory=unsafe {mmap(core::ptr::null_mut(),4096,3,flags,-1,0)};
        assert_ne!(memory as usize,usize::MAX);
        unsafe {core::ptr::copy_nonoverlapping(page.as_ptr(),memory,4096);}
        assert_eq!(unsafe {mprotect(memory,4096,5)},0);
        let call:unsafe extern "C" fn(i32,*mut u64)->i32=unsafe {core::mem::transmute(memory.add(image::CODE))};
        for raw in [0,1,999,u32::MAX as u64,(1u64<<32)+7,u64::MAX/100] {
            registers[0xf0/8]=raw;
            let before=registers;
            for clock in [1,4,6,7,9] {
                let mut result=[u64::MAX;2];
                assert_eq!(unsafe {call(clock,result.as_mut_ptr())},0);
                let nanos=u128::from(raw)*u128::from(period)/1_000_000;
                assert_eq!(result,[(nanos/1_000_000_000) as u64,(nanos%1_000_000_000) as u64]);
            }
            assert_eq!(registers,before);
        }
        #[cfg(target_os = "linux")]
        if period == 10_000_000 {
            // Feed the second MOV a distinct register so rollover is deterministic.
            // Run the emitted comparison, retry, scaling and syscall fallback intact.
            let second = [0x49, 0x8b, 0x88, 0xf0, 0, 0, 0]; // mov rcx, [r8+0xf0]
            let at = page.windows(second.len()).position(|w| w == second).unwrap();
            assert_eq!(unsafe { mprotect(memory, 4096, 3) }, 0);
            unsafe { memory.add(at + 3).write(0xf8); }
            assert_eq!(unsafe { mprotect(memory, 4096, 5) }, 0);
            check_split_counter(&mut registers, call);
        }
        assert_eq!(unsafe {munmap(memory,4096)},0);
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
fn check_split_counter(registers: &mut [u64; 512], call: unsafe extern "C" fn(i32, *mut u64) -> i32) {
    unsafe extern "C" {
        fn clock_gettime(clock: i32, result: *mut u64) -> i32;
    }
    let host_time = || {
        let mut ts = [0; 2];
        assert_eq!(unsafe { clock_gettime(1, ts.as_mut_ptr()) }, 0);
        ts
    };
    let wrap = 1u64 << 32;
    let wide = (10_000_000 << 32) | 0x2000;
    for (first, second, capabilities, enabled, coherent) in [
        (wrap - 3, wrap - 1, wide, 1, true),
        (wrap + 1, wrap + 2, wide, 1, true),
        // An advancing pair alone suffices. Poison both other registers
        // to catch a dependency on their values when the counter moved.
        (wrap + 1, wrap + 2, 0, 0, true),
        (wrap + 1, wrap + 1, wide, 1, true),
        (wrap + 1, wrap + 1, wide, 0, false),
        (wrap + 1, wrap + 1, wide ^ 0x2000, 1, false),
        (wrap + 1, wrap + 1, wide + wrap, 1, false),
        (wrap - 1, wrap, wide, 1, false),
        (1, wrap + 1, wide, 1, false), // only the low halves agree
        (1, wrap + 2, wide, 1, false), // new low, old high
        (2 * wrap - 1, wrap + 1, wide, 1, false), // old low, new high
        (wrap + 2, wrap + 1, wide, 1, false), // low went backwards
    ] {
        registers[0] = capabilities;
        registers[2] = enabled;
        registers[0xf0 / 8] = first;
        registers[0xf8 / 8] = second;
        let before = host_time();
        let mut ts = [u64::MAX; 2];
        assert_eq!(unsafe { call(1, ts.as_mut_ptr()) }, 0);
        if coherent {
            assert_eq!(ts[0] * 1_000_000_000 + ts[1], first * 10);
        } else {
            assert!(before <= ts && ts <= host_time());
        }
    }
}

#[cfg(not(target_arch="x86_64"))]
#[test]
fn unsupported_architecture_does_not_publish_an_x86_image_or_modify_the_buffer() {
    let mut page=[0xa5;image::PAGE];
    assert!(!image::build(&mut page,0x8000,10_000_000,None,None));
    assert_eq!(page,[0xa5;image::PAGE]);
}

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[test]
fn wall_clock_exports_share_the_origin_and_fall_back_on_unavailable_samples() {
    unsafe extern "C" {
        fn mmap(address: *mut u8, size: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
        fn mprotect(address: *mut u8, size: usize, prot: i32) -> i32;
        fn munmap(address: *mut u8, size: usize) -> i32;
        fn time(result: *mut u64) -> u64;
    }
    let mut regs = [0u64; 512];
    let period = 10_000_000;
    regs[0] = (period << 32) | 0x2000;
    let origin = 100_000_007;
    for anchor in [Some((1_545_000_000, origin)), None] {
        let mut page = [0; 4096];
        assert!(image::build(&mut page, regs.as_ptr() as u64, period, anchor, None));
        let section = u64_at(&page, 40) as usize + 2 * 64;
        let symbols = u64_at(&page, section + 24) as usize;
        let entry = |index: usize| u64_at(&page, symbols + 24 * index + 8) as usize;
        unsafe {
            let p = mmap(core::ptr::null_mut(), 4096, 3, 0x22, -1, 0);
            assert_ne!(p as usize, usize::MAX);
            core::ptr::copy_nonoverlapping(page.as_ptr(), p, 4096);
            assert_eq!(mprotect(p, 4096, 5), 0);
            let clock: extern "C" fn(i32, &mut [u64; 2]) -> i32 = core::mem::transmute(p.add(entry(1)));
            let seconds: extern "C" fn(*mut u64) -> u64 = core::mem::transmute(p.add(entry(2)));
            let timeval: extern "C" fn(&mut [u64; 2], usize) -> i32 = core::mem::transmute(p.add(entry(3)));
            let resolution: extern "C" fn(i32, *mut u64) -> i32 = core::mem::transmute(p.add(entry(4)));
            for id in 0..=9 {
                let mut out = [u64::MAX; 2];
                assert_eq!(resolution(id, out.as_mut_ptr()), 0);
                assert_eq!(out, [0, 1]);
                assert_eq!(resolution(id, core::ptr::null_mut()), 0);
            }
            for id in [-1, 32, 12345] {
                let mut out = [u64::MAX; 2];
                assert_eq!(resolution(id, out.as_mut_ptr()), -22);
                assert_eq!(out, [u64::MAX; 2]);
            }
            for (raw, enabled) in [(11, 1), (110_000_000, 1), (110_000_001, 1), (123_456_789, 1), (123_456_789, 0)] {
                regs[0xf0 / 8] = raw;
                regs[2] = enabled;
                let snapshot = regs;
                let before = time(core::ptr::null_mut());
                let mut out = 0;
                let now = seconds(&mut out);
                assert_eq!(out, now);
                let optional = seconds(core::ptr::null_mut());
                let mut tv = [u64::MAX; 2];
                assert_eq!(timeval(&mut tv, 0), 0);
                for id in [0, 5, 8] {
                    let mut ts = [u64::MAX; 2];
                    assert_eq!(clock(id, &mut ts), 0);
                    if anchor.is_some() && raw * 10 >= origin as u64 && enabled == 1 {
                        let ns = raw * 10 - origin as u64;
                        let sec = 1_545_000_000 + ns / 1_000_000_000;
                        assert_eq!((now, optional), (sec, sec));
                        assert_eq!(tv, [sec, ns % 1_000_000_000 / 1000]);
                        assert_eq!(ts, [sec, ns % 1_000_000_000]);
                    } else {
                        let after = time(core::ptr::null_mut());
                        for t in [now, optional, tv[0], ts[0]] {
                            assert!((before - 1..=after + 1).contains(&t));
                        }
                    }
                }
                assert_eq!(snapshot, regs);
            }
            assert_eq!(munmap(p, 4096), 0);
        }
    }
}

#[cfg(all(target_arch = "x86_64", target_os = "linux"))]
#[test]
fn executable_tsc_path_uses_the_shared_epoch_and_checked_wide_division() {
    unsafe extern "C" {
        fn mmap(address: *mut u8, size: usize, prot: i32, flags: i32, fd: i32, off: i64) -> *mut u8;
        fn mprotect(address: *mut u8, size: usize, prot: i32) -> i32;
        fn munmap(address: *mut u8, size: usize) -> i32;
        fn clock_gettime(clock: i32, result: *mut u64) -> i32;
    }
    fn stamp() -> u64 {
        unsafe {
            core::arch::x86_64::_mm_lfence();
            let t = core::arch::x86_64::_rdtsc();
            core::arch::x86_64::_mm_lfence();
            t
        }
    }
    let mut page = [0; image::PAGE];
    assert!(!image::build(&mut page, 0, 10_000_000, None, Some([0; 3])));
    let (epoch, origin) = (1_700_000_000, 12_345_678_900);
    let base = 3_000_000_000_123u64;
    let reference = stamp();
    let hz = 2_113_333_333u64;
    // A null device guarantees that accidentally entering the HPET path
    // will take the syscall path rather than reading the expected values.
    assert!(image::build(&mut page, 0, 10_000_000, Some((epoch, origin)),
        Some([reference, base, hz])));
    let scale = |delta: u64| base as u128 + delta as u128 * 1_000_000_000 / hz as u128;
    let read = |ts: [u64; 2]| ts[0] as u128 * 1_000_000_000 + ts[1] as u128;
    unsafe {
        let p = mmap(core::ptr::null_mut(), 4096, 3, 0x22, -1, 0);
        assert_ne!(p as usize, usize::MAX);
        core::ptr::copy_nonoverlapping(page.as_ptr(), p, 4096);
        assert_eq!(mprotect(p, 4096, 5), 0);
        let clock: extern "C" fn(i32, &mut [u64; 2], u64) -> i32 =
            core::mem::transmute(p.add(image::CODE));
        let mut ts = [0; 2];
        let before = stamp();
        assert_eq!(clock(1, &mut ts, 0), 0);
        let after = stamp();
        assert!((scale(before - reference)..=scale(after - reference)).contains(&read(ts)));
        // Replace only LFENCE/RDTSC/LFENCE with the supplied third
        // argument split into EDX:EAX. Keep the entire conversion intact.
        assert_eq!(mprotect(p, 4096, 3), 0);
        let load = [0x0f,0xae,0xe8,0x0f,0x31,0x0f,0xae,0xe8];
        let at = page.windows(load.len()).position(|w| w == load).unwrap();
        let supplied = [0x89u8,0xd0,0x48,0xc1,0xea,0x20,0x90,0x90];
        core::ptr::copy_nonoverlapping(supplied.as_ptr(), p.add(at), load.len());
        assert_eq!(mprotect(p, 4096, 5), 0);
        for delta in [0, 1, hz - 1, hz, 8 * 3600 * hz, 28_000_000_000_001] {
            for id in [0,1,4,5,6,7,8,9] {
                assert_eq!(clock(id, &mut ts, reference + delta), 0);
                let expected = if matches!(id, 0 | 5 | 8) {
                    epoch as u128 * 1_000_000_000 + scale(delta) - origin as u128
                } else { scale(delta) };
                assert_eq!(read(ts), expected);
                assert!(ts[1] < 1_000_000_000);
            }
        }
        let (mut low, mut high) = ([0;2], [0;2]);
        assert_eq!(clock_gettime(1, low.as_mut_ptr()), 0);
        assert_eq!(clock(1, &mut ts, reference - 1), 0);
        assert_eq!(clock_gettime(1, high.as_mut_ptr()), 0);
        assert!((low..=high).contains(&ts));
        assert_eq!(munmap(p, 4096), 0);
    }
}
