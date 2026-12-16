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
    assert!(image::build(&mut page, 0x8000, 10_000_000, None));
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
    assert_eq!((u32_at(&page,hash),u32_at(&page,hash+4),u32_at(&page,hash+8)),(1,4,1));
    for (i, name) in [(2,b"__vdso_gettimeofday".as_slice()),(3,b"__vdso_time".as_slice())] {
        let entry = tags[&6] + i*24;
        assert_eq!(string(u32_at(&page,entry) as usize),name);
        assert_eq!(u16_at(&page,tags[&0x6ffffff0]+i*2),2);
        assert_eq!(u32_at(&page,hash+12+(i-1)*4),i as u32);
    }
    assert_eq!(u32_at(&page,hash+24),0);
    assert!(page[image::CODE..].windows(8).any(|b|b==[0xb8,228,0,0,0,0x0f,0x05,0xc3]));
    assert_eq!((image::CODE + u64_at(&page,symbol+16) as usize) % 8, 0);
    let sections = u64_at(&page,40) as usize;
    assert_eq!((u16_at(&page,58),u16_at(&page,60),u16_at(&page,62)),(64,9,8));
    assert!(image::CODE + u64_at(&page,symbol+16) as usize + 32 <= sections);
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
        assert!(image::build(&mut page,registers.as_ptr() as u64,period,Some((1_700_000_000, 123))));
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
            let symbol = |i: usize| u64_at(&page, u64_at(&page, 216) as usize + 24*i + 8) as usize;
            let timeval:unsafe extern "C" fn(*mut u64,usize)->i32=unsafe {core::mem::transmute(memory.add(symbol(2)))};
            let seconds:unsafe extern "C" fn(*mut u64)->u64=unsafe {core::mem::transmute(memory.add(symbol(3)))};
            let ns=(u128::from(raw)*u128::from(period)/1_000_000) as u64;
            // Synthetic samples before the anchor use the guest syscall,
            // which is exercised in vdso-clock.c, never on a non-Linux host.
            assert_eq!(registers,before);
            let Some(ns) = ns.checked_sub(123) else { continue; };
            let epoch=1_700_000_000+ns/1_000_000_000;
            let mut result=[u64::MAX;2];
            for id in [0,5,8] {
                assert_eq!(unsafe {call(id,result.as_mut_ptr())},0);
                assert_eq!(result,[epoch,ns%1_000_000_000]);
            }
            assert_eq!(unsafe {timeval(result.as_mut_ptr(),0)},0);
            assert_eq!(result,[epoch,ns%1_000_000_000/1000]);
            assert_eq!(unsafe {seconds(core::ptr::null_mut())},epoch);
            result[0]=0;
            assert_eq!(unsafe {seconds(result.as_mut_ptr())},epoch);
            assert_eq!(result[0],epoch);
            assert_eq!(registers,before);
        }
        assert_eq!(unsafe {munmap(memory,4096)},0);
    }
}

#[cfg(not(target_arch="x86_64"))]
#[test]
fn unsupported_architecture_does_not_publish_an_x86_image_or_modify_the_buffer() {
    let mut page=[0xa5;image::PAGE];
    assert!(!image::build(&mut page,0x8000,10_000_000,None));
    assert_eq!(page,[0xa5;image::PAGE]);
}
