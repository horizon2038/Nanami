//! Actual exec pointer decoder versus the former per-word checked-copy model.
#![allow(dead_code)]
extern crate self as nanami_runtime;
extern crate alloc;
type Word = usize;
#[path = "../../nanami/servers/apps/alter/shared/src/common/nul_scan.rs"]
pub mod nul_scan;
mod common { pub use crate::nul_scan; }
mod state { pub const LINUX_FD_MAX: usize = 256; }
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/constants.rs"]
mod constants;
use constants::*;
const ALTER_LAUNCH_MAX_ARGS: usize = 64;
const ALTER_LAUNCH_MAX_ENVS: usize = 64;
struct Runtime { exec_snapshot_buffer: Word, exec_snapshot_buffer_size: Word }
fn map_request_error(e: i32) -> i32 { e }
pub fn request_heap(_: Word) -> Result<(Word, Word), i32> { panic!("preallocated fixture") }
#[derive(Clone,Default)]
struct Memory {
    pages: std::collections::BTreeMap<Word, Vec<u8>>, fail: Option<Word>,
    calls: Vec<(Word,Word)>,
}
impl Memory {
    fn fetch(&mut self, pid: Word, page: Word, buffer: &mut [u8]) -> Result<(), i32> {
        self.calls.push((pid,page));
        let Some(bytes) = self.pages.get(&page) else { return Err(EFAULT); };
        if self.fail == Some(page) {
            buffer[..19].copy_from_slice(&bytes[..19]);
            return Err(EFAULT);
        }
        buffer.copy_from_slice(bytes);Ok(())
    }
}
thread_local! { static MEMORY: std::cell::RefCell<Memory> = Default::default(); }
fn copyin_owned(_: &Runtime, pid: Word, page: Word, output: &mut [core::mem::MaybeUninit<u8>]) -> Result<(), i32> {
    let bytes = output.len();
    let destination = output.as_mut_ptr();
    assert_eq!(bytes,LINUX_PAGE_SIZE);
    MEMORY.with(|m| m.borrow_mut().fetch(pid,page,unsafe {core::slice::from_raw_parts_mut(destination as *mut u8,bytes)}))
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/exec_strings.rs"]
mod production;
use production::{ExecStringSnapshot, ExecWords};
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/exec_script.rs"]
mod exec_script;

#[test]
fn shebang_parser_preserves_a_single_optional_argument_and_rejects_truncated_names() {
    let script = exec_script::parse(b"#! \t/usr/bin/perl -w \t\nbody").unwrap();
    assert_eq!(script.interpreter, b"/usr/bin/perl");
    assert_eq!(script.argument, Some(b"-w".as_slice()));
    let script = exec_script::parse(b"#!/usr/bin/env -S sh -e\n").unwrap();
    assert_eq!(script.argument, Some(b"-S sh -e".as_slice()));
    assert_eq!(exec_script::parse(b"#!/bin/sh").unwrap().argument, None);
    assert!(exec_script::parse(&[b'x'; 256]).is_err());
    let mut long = [b'x'; 256];
    long[..2].copy_from_slice(b"#!");
    assert!(exec_script::parse(&long).is_err());
    for header in [b"#! \t\n".as_slice(), b"ELF", b"#!\0"] {
        assert!(exec_script::parse(header).is_err());
    }
}

#[test]
fn shebang_argv_replaces_arg0_keeps_environment_and_supports_nested_scripts() {
    let mut buffer = vec![0; LINUX_EXEC_SNAPSHOT_BYTES];
    buffer[..13].copy_from_slice(b"oldARGK=VALUE");
    let mut snapshot = ExecStringSnapshot {
        buffer: buffer.as_mut_ptr() as usize, used: 13, argc: 2, envc: 1,
        argv_offsets: ExecWords::new(), argv_lens: ExecWords::new(),
        env_offsets: ExecWords::new(), env_lens: ExecWords::new(),
    };
    snapshot.argv_offsets[1] = 3; snapshot.argv_lens[..2].copy_from_slice(&[3, 3]);
    snapshot.env_offsets[0] = 6; snapshot.env_lens[0] = 7;
    exec_script::prepend(&mut snapshot, &exec_script::parse(b"#!/wrapper -w\n").unwrap(), b"./script").unwrap();
    exec_script::prepend(&mut snapshot, &exec_script::parse(b"#!/bin/sh\n").unwrap(), b"/wrapper").unwrap();
    let args: Vec<_> = (0..snapshot.argc).map(|i| &buffer[snapshot.argv_offsets[i]..][..snapshot.argv_lens[i]]).collect();
    assert_eq!(args, vec![b"/bin/sh".as_slice(), b"/wrapper", b"-w", b"./script", b"ARG"]);
    assert_eq!(&buffer[snapshot.env_offsets[0]..][..snapshot.env_lens[0]], b"K=VALUE");
    let before = snapshot.used;
    snapshot.argc = ALTER_LAUNCH_MAX_ARGS;
    exec_script::prepend(&mut snapshot, &exec_script::parse(b"#!/bin/sh\n").unwrap(), b"script").unwrap();
    assert_eq!(snapshot.argc, 65);
    assert!(snapshot.used > before);
    let before = snapshot.used;
    snapshot.argc = LINUX_EXEC_STACK_BYTES / 16;
    assert_eq!(exec_script::prepend(&mut snapshot, &exec_script::parse(b"#!/bin/sh\n").unwrap(), b"script"), Err(E2BIG));
    assert_eq!(snapshot.used, before);
}

struct Original { page: Word, valid: bool, pid: Word, buffer: Vec<u8>, memory: Memory }
impl Original {
    fn decode(&mut self, pid: Word, array: Word, out: &mut [Word]) -> Result<usize,i32> {
        if array == 0 { return Ok(0); }
        let mut count=0;
        while count<out.len() {
            let source=array.checked_add(count.checked_mul(8).ok_or(EFAULT)?).ok_or(EFAULT)?;
            let mut bytes=[0;8];let mut copied=0;
            while copied<8 {
                let address=source.checked_add(copied).ok_or(EFAULT)?;
                let page=address&!(LINUX_PAGE_SIZE-1);
                if !self.valid || self.page!=page || self.pid!=pid {
                    // The transfer may change a prefix even on failure.
                    // Only a complete read can validate the cache again.
                    self.valid = false;
                    self.memory.fetch(pid,page,&mut self.buffer)?;
                    self.valid=true;self.page=page;self.pid=pid;
                }
                let offset=address-page;let n=(8-copied).min(LINUX_PAGE_SIZE-offset);
                bytes[copied..copied+n].copy_from_slice(&self.buffer[offset..offset+n]);copied+=n;
            }
            let value=Word::from_ne_bytes(bytes);
            if value==0 { return Ok(count); }
            out[count]=value;count+=1;
        }
        Ok(count)
    }
}

fn compare(array: Word, slots: usize, memory: Memory) {
    let mut original=Original {page:0,valid:false,pid:0,buffer:vec![0xa5;LINUX_PAGE_SIZE],memory:memory.clone()};
    let mut scratch=vec![0xa5;LINUX_PAGE_SIZE+32];
    let mut page=production::ExecGuestPage {runtime:&Runtime { exec_snapshot_buffer: 0, exec_snapshot_buffer_size: 0 },buffer:scratch[16..].as_mut_ptr() as Word,pid:0,page:0,valid:false};
    let mut expected=vec![0xdead;slots];let mut actual=expected.clone();
    MEMORY.with(|m| *m.borrow_mut()=memory);
    let old=original.decode(7,array,&mut expected);
    let new=production::read_guest_pointer_array(&mut page,7,array,&mut actual);
    assert_eq!(new,old,"array={array:x} slots={slots}");assert_eq!(actual,expected);
    assert_eq!((page.pid,page.page,page.valid),(original.pid,original.page,original.valid));
    assert_eq!(&scratch[16..16+LINUX_PAGE_SIZE],original.buffer.as_slice());
    MEMORY.with(|m| assert_eq!(m.borrow().calls,original.memory.calls));
    assert!(scratch[..16].iter().chain(&scratch[16+LINUX_PAGE_SIZE..]).all(|b| *b==0xa5));
}

#[test]
fn page_batches_match_old_output_fault_prefix_cache_state_and_exact_rpc_order() {
    let base=0x10000;
    for offset in [0,1,7,8,4080,4087,4088,4089,4095] {
        for slots in [0,1,2,7,63,64,65,513] {
            for terminator in [Some(0),Some(1),Some(slots/2),Some(slots),None] {
                let mut memory=Memory::default();
                let mut data=vec![0x5a;4*LINUX_PAGE_SIZE];
                for i in 0..slots+1 {
                    let value=if terminator==Some(i) {0} else {0x12340000+i};
                    data[offset+i*8..offset+(i+1)*8].copy_from_slice(&value.to_ne_bytes());
                }
                for (i,bytes) in data.chunks(LINUX_PAGE_SIZE).enumerate() {memory.pages.insert(base+i*LINUX_PAGE_SIZE,bytes.to_vec());}
                for fail in [None,Some(base),Some(base+LINUX_PAGE_SIZE),Some(base+2*LINUX_PAGE_SIZE)] {
                    memory.fail=fail;compare(base+offset,slots,memory.clone());
                }
            }
        }
    }
}

#[test]
fn null_empty_missing_page_and_top_address_overflow_preserve_old_behavior() {
    compare(0,64,Memory::default());compare(0x10000,0,Memory::default());compare(0x10000,64,Memory::default());
    let top=usize::MAX&!(LINUX_PAGE_SIZE-1);
    let mut memory=Memory::default();memory.pages.insert(top,vec![0x5a;LINUX_PAGE_SIZE]);
    for offset in [4080,4087,4088,4089,4095] {compare(top+offset,64,memory.clone());}
}

#[test]
fn exec_string_search_keeps_nul_length_page_reads_and_initialized_output_prefix() {
    let base=0x10000;
    for offset in [0,1,7,4089,4095] {
        for len in [0,1,7,8,31,127,128,4095,4096] {
            let mut data=vec![0x81;3*LINUX_PAGE_SIZE];data[offset+len]=0;
            let mut memory=Memory::default();
            for (i,p) in data.chunks(LINUX_PAGE_SIZE).enumerate() {memory.pages.insert(base+i*LINUX_PAGE_SIZE,p.to_vec());}
            MEMORY.with(|m|*m.borrow_mut()=memory);
            let mut page_bytes=vec![0xa5u8;LINUX_PAGE_SIZE];
            let mut page=production::ExecGuestPage {runtime:&Runtime { exec_snapshot_buffer: 0, exec_snapshot_buffer_size: 0 },buffer:page_bytes.as_mut_ptr() as Word,pid:0,page:0,valid:false};
            let mut output=vec![0xa5u8;LINUX_EXEC_SNAPSHOT_BYTES];
            let result=production::snapshot_guest_string(&mut page,7,output.as_mut_ptr() as Word,13,base+offset);
            assert_eq!(result,if len==4096 {Err(E2BIG)} else {Ok((13,len))});
            assert!(output[..13].iter().chain(&output[13+len..]).all(|b|*b==0xa5));
            assert!(output[13..13+len].iter().all(|b|*b==0x81));
            let last=(offset+len.min(4095))/LINUX_PAGE_SIZE;
            MEMORY.with(|m|assert_eq!(m.borrow().calls,(0..=last).map(|i|(7,base+i*LINUX_PAGE_SIZE)).collect::<Vec<_>>()));
        }
    }
}

#[test]
fn failed_page_change_must_reload_the_previous_pointer_array() {
    let base = 0x1_0000;
    let second = base + LINUX_PAGE_SIZE;
    let runtime = Runtime { exec_snapshot_buffer: 0, exec_snapshot_buffer_size: 0 };
    let mut scratch = vec![0u8; LINUX_PAGE_SIZE];
    let mut page = production::ExecGuestPage {
        runtime: &runtime, buffer: scratch.as_mut_ptr() as Word, pid: 0, page: 0, valid: false,
    };
    let mut memory = Memory::default();
    memory.pages.insert(base, vec![0; LINUX_PAGE_SIZE]);
    memory.pages.insert(second, vec![0x55; LINUX_PAGE_SIZE]);
    memory.fail = Some(second);
    MEMORY.with(|m| *m.borrow_mut() = memory);
    let mut output = [0];
    assert_eq!(production::read_guest_pointer_array(&mut page, 7, base, &mut output), Ok(0));
    assert_eq!(production::read_guest_pointer_array(&mut page, 7, second, &mut output), Err(EFAULT));
    assert!(!page.valid);
    assert_eq!(production::read_guest_pointer_array(&mut page, 7, base, &mut output), Ok(0));
    MEMORY.with(|m| assert_eq!(m.borrow().calls, [(7, base), (7, second), (7, base)]));
}

#[test]
fn long_exec_vectors_preserve_every_argument_and_environment_entry() {
    let base = 0x10000;
    let mut bytes = vec![0; LINUX_EXEC_SNAPSHOT_ALLOCATION_BYTES];
    let mut runtime = Runtime { exec_snapshot_buffer: bytes.as_mut_ptr() as Word,
                                exec_snapshot_buffer_size: bytes.len() };
    for count in [0, 1, 63, 64, 65, 128, 257, 513] {
        let mut memory = Memory::default();
        let mut data = vec![0; LINUX_PAGE_SIZE * 8];
        let argv = 4093;
        let envp = 3 * LINUX_PAGE_SIZE + 511;
        for i in 0..count {
            let start = 5 * LINUX_PAGE_SIZE + 8 * i;
            let value = format!("a{i}");
            data[start..start+value.len()].copy_from_slice(value.as_bytes());
            data[argv+i*8..argv+i*8+8].copy_from_slice(&(base+start).to_ne_bytes());
            data[envp+i*8..envp+i*8+8].copy_from_slice(&(base+start+1).to_ne_bytes());
        }
        for (i, page) in data.chunks(LINUX_PAGE_SIZE).enumerate() {
            memory.pages.insert(base + i * LINUX_PAGE_SIZE, page.to_vec());
        }
        MEMORY.with(|m| *m.borrow_mut() = memory);
        let result = production::snapshot_exec_strings(&mut runtime, 7, base+argv, base+envp);
        if count == 513 {
            assert!(matches!(result, Err(E2BIG)));
            continue;
        }
        let saved = result.unwrap();
        assert_eq!((saved.argc, saved.envc), (count, count));
        for i in 0..count {
            let at = saved.argv_offsets[i];
            assert_eq!(&bytes[at..at+saved.argv_lens[i]],format!("a{i}").as_bytes());
            let at = saved.env_offsets[i];
            assert_eq!(&bytes[at..at+saved.env_lens[i]],i.to_string().as_bytes());
        }
    }
}

#[test]
fn full_pointer_batch_requires_a_readable_terminator() {
    let base = 0x10000;
    let mut memory = Memory::default();
    memory.pages.insert(base, vec![1; LINUX_PAGE_SIZE]);
    MEMORY.with(|m| *m.borrow_mut() = memory);
    let mut bytes = vec![0; LINUX_EXEC_SNAPSHOT_ALLOCATION_BYTES];
    let mut runtime = Runtime { exec_snapshot_buffer: bytes.as_mut_ptr() as Word,
                                exec_snapshot_buffer_size: bytes.len() };
    let address = base + LINUX_PAGE_SIZE - 64 * size_of::<Word>();
    let result = production::snapshot_exec_strings(&mut runtime, 7, address, 0);
    assert!(matches!(result, Err(EFAULT)));
    MEMORY.with(|m| assert_eq!(m.borrow().calls, [(7,base), (7,base+LINUX_PAGE_SIZE)]));
}
