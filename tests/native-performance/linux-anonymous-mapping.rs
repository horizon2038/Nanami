//! Real allocation transaction; model Alpha transport and VMA publication.
#![allow(dead_code)]
extern crate self as nanami_runtime;
use std::cell::RefCell;
type Word = usize;
const ENOMEM: i32 = 12;
const LINUX_PAGE_SIZE: Word = 4096;
const LINUX_PROT_READ: Word = 1;
const LINUX_PROT_WRITE: Word = 2;
const LINUX_MAP_ANONYMOUS: Word = 0x20;
mod large_fault { pub const LARGE_PAGE: usize = 2 << 20; }
const BASE: Word = 0x100000;
#[derive(Debug, PartialEq)]
enum Event { Shared, Barrier, Cow(Word, Word, Word, Word), AutoFinal(Word, Word, Word), Final(Word, Word, Word, Word, Word, Word), Dynamic(Word, Word), Fixed(Word, Word, Word), Add(Word, Word, Word), Protect(Word, Word, Word), Release(Word, Word), Unmap(Word, Word) }
#[derive(Default)]
struct Effects { events: Vec<Event>, construct_error: bool, release_error: bool, protect_error: bool, response: Option<(Word, Word)> }
thread_local! { static EFFECTS: RefCell<Effects> = RefCell::new(Effects::default()); }
fn event(e: Event) { EFFECTS.with_borrow_mut(|s| s.events.push(e)); }
fn map_request_error(e: i32) -> i32 { e }
mod private_memory {
    pub(super) fn mark_shared(_: &mut super::Runtime, _: usize) { super::event(super::Event::Shared); }
    pub(super) fn with_anonymous_cow<T>(_: &super::Runtime, _: usize, _: usize, _: usize,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> { super::event(super::Event::Barrier); operation() }
    pub(super) fn with_mapping_mutation<T>(_: &super::Runtime, _: usize, _: usize, _: usize, _: bool,
        operation: impl FnOnce() -> Result<T, i32>) -> Result<T, i32> { operation() }
}
pub fn request_process_map_anonymous_zero_cow(pid: Word, base: Word, bytes: Word, prot: Word) -> Result<(Word, Word), i32> {
    event(Event::Cow(pid, base, bytes, prot));
    EFFECTS.with_borrow(|s| if s.construct_error { Err(5) } else { Ok(s.response.unwrap_or((BASE,(bytes+4095)&!4095))) })
}
pub fn request_process_map_initialized_protected_at(pid: Word, base: Word, bytes: Word, source: Word, copied: Word, prot: Word) -> Result<(), i32> {
    event(Event::Final(pid, base, bytes, source, copied, prot));
    if base == 0 || bytes == 0 || (base | bytes) & 4095 != 0 { return Err(22); }
    EFFECTS.with_borrow(|s| if s.construct_error { Err(5) } else { Ok(()) })
}
pub fn request_process_map_anonymous(pid: Word, bytes: Word) -> Result<(Word, Word), i32> {
    event(Event::Dynamic(pid, bytes)); answer(bytes)
}
pub fn request_process_map_anonymous_protected(pid: Word, bytes: Word, prot: Word) -> Result<(Word, Word), i32> {
    event(Event::AutoFinal(pid, bytes, prot)); answer(bytes)
}
pub fn request_process_map_anonymous_at(pid: Word, base: Word, bytes: Word) -> Result<(Word, Word), i32> {
    event(Event::Fixed(pid, base, bytes)); answer(bytes)
}
fn answer(bytes: Word) -> Result<(Word, Word), i32> { EFFECTS.with_borrow(|s| if s.construct_error { Err(5) } else { Ok(s.response.unwrap_or((BASE, (bytes+4095)&!4095))) }) }
pub fn request_process_mapping_release(_: Word, base: Word, bytes: Word) -> Result<(), i32> {
    event(Event::Release(base, bytes)); EFFECTS.with_borrow(|s| if s.release_error { Err(9) } else { Ok(()) })
}
pub fn request_process_mapping_protect(_: Word, base: Word, bytes: Word, prot: Word) -> Result<(), i32> {
    event(Event::Protect(base, bytes, prot)); EFFECTS.with_borrow(|s| if s.protect_error { Err(13) } else { Ok(()) })
}
struct Runtime { reject: bool }
impl Runtime { fn add_anonymous_mapping(&mut self, _: Word, base: Word, bytes: Word, prot: Word) -> bool { event(Event::Add(base, bytes, prot)); !self.reject } }
fn sys_munmap(_: &mut Runtime, _: Word, base: Word, bytes: Word) -> Result<Word, i32> { event(Event::Unmap(base, bytes)); Ok(0) }
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/anonymous_mapping.rs"]
mod production;

#[test]
fn only_plain_single_page_or_large_private_rw_maps_can_use_automatic_demand() {
    let threshold = large_fault::LARGE_PAGE;
    for flags in [0x21, 0x22, 0x32, 0x2022, 0x8022, 0x20022, 0x40022] {
        for prot in 0..8 {
            for len in [0, 1, 4095, 4096, 4097, 128 * LINUX_PAGE_SIZE, threshold - 1, threshold, threshold + 1, 4 << 20] {
                assert_eq!(production::reserve_on_fault(len, prot, flags),
                    cfg!(target_arch = "x86_64") && flags == 0x22 && prot == 3
                        && ((1..=4096).contains(&len) || len >= threshold));
            }
        }
    }
}

fn reset() -> Runtime { EFFECTS.with_borrow_mut(|s| *s=Effects::default()); Runtime { reject: false } }
fn events() -> Vec<Event> { EFFECTS.with_borrow_mut(|s| std::mem::take(&mut s.events)) }

#[test]
fn fixed_zero_backing_uses_one_request_and_publishes_final_rights() {
    for prot in 1..=7 { for len in [1, 4096, 4097, 64*4096] {
        let mut r=reset();let bytes=(len+4095)&!4095;
        assert_eq!(production::map(&mut r,7,Some(BASE),len,prot,false),Ok((BASE,bytes)));
        assert_eq!(events(),vec![Event::Final(7,BASE,bytes,0,0,prot),Event::Add(BASE,bytes,prot)]);
    }}
}
#[test]
fn none_and_invalid_rights_keep_original_constructor_and_protection() {
    for requested in [None,Some(BASE)] { for prot in 0..=8 {
        if (1..=7).contains(&prot) {continue}
        let mut r=reset();assert_eq!(production::map(&mut r,7,requested,4097,prot,false),Ok((BASE,8192)));
        let first=if requested.is_some() {Event::Fixed(7,BASE,4097)} else {Event::Dynamic(7,4097)};
        assert_eq!(events(),vec![first,Event::Add(BASE,8192,prot),Event::Protect(BASE,8192,prot)]);
    }}
}
#[test]
fn constructor_failure_never_publishes_or_retries() {
    for requested in [None,Some(BASE)] {
        let mut r=reset();EFFECTS.with_borrow_mut(|s|s.construct_error=true);
        assert_eq!(production::map(&mut r,7,requested,4096,3,false),Err(5));assert_eq!(events().len(),1);
    }
}
#[test]
fn rejected_publication_releases_new_backing_and_preserves_release_error() {
    for release_error in [false,true] {
        let mut r=reset();r.reject=true;EFFECTS.with_borrow_mut(|s|s.release_error=release_error);
        assert_eq!(production::map(&mut r,7,Some(BASE),4097,3,false),Err(if release_error {9} else {ENOMEM}));
        assert_eq!(events(),vec![Event::Final(7,BASE,8192,0,0,3),Event::Add(BASE,8192,3),Event::Release(BASE,8192)]);
    }
}
#[test]
fn legacy_bad_response_and_protection_failure_cleanup_are_preserved() {
    let mut r=reset();EFFECTS.with_borrow_mut(|s|s.response=Some((BASE,4096)));
    assert_eq!(production::map(&mut r,7,None,8192,3,false),Err(ENOMEM));
    assert_eq!(events(),vec![Event::AutoFinal(7,8192,3),Event::Release(BASE,4096)]);
    let mut r=reset();EFFECTS.with_borrow_mut(|s|s.protect_error=true);
    assert_eq!(production::map(&mut r,7,None,4096,0,false),Err(13));
    assert_eq!(events(),vec![Event::Dynamic(7,4096),Event::Add(BASE,4096,0),Event::Protect(BASE,4096,0),Event::Unmap(BASE,4096)]);
}
#[test]
fn automatic_placement_publishes_final_rights_without_protect() {
    for prot in 1..=7 { for len in [1,4096,4097,256*4096] {
        let mut r=reset(); let mapped=(len+4095)&!4095;
        assert_eq!(production::map(&mut r,7,None,len,prot,false),Ok((BASE,mapped)));
        let expected = if cfg!(target_arch="x86_64") && len >= 128*4096 && matches!(prot,3|7) {
            vec![Event::Shared,Event::Barrier,Event::Cow(7,0,len,prot),Event::Add(BASE,mapped,prot)]
        } else { vec![Event::AutoFinal(7,len,prot),Event::Add(BASE,mapped,prot)] };
        assert_eq!(events(),expected);
    }}
}
#[test]
fn automatic_publication_failure_releases_without_retry_or_protect() {
    for release_error in [false,true] {
        let mut r=reset();r.reject=true;EFFECTS.with_borrow_mut(|s|s.release_error=release_error);
        assert_eq!(production::map(&mut r,7,None,4097,3,false),Err(if release_error {9} else {ENOMEM}));
        assert_eq!(events(),vec![Event::AutoFinal(7,4097,3),Event::Add(BASE,8192,3),Event::Release(BASE,8192)]);
    }
}
#[test]
fn fixed_rounding_overflow_and_invalid_address_do_not_publish() {
    let mut r=reset();assert_eq!(production::map(&mut r,7,Some(BASE),usize::MAX,3,false),Err(ENOMEM));assert!(events().is_empty());
    for base in [0,BASE+1] {let mut r=reset();assert_eq!(production::map(&mut r,7,Some(base),4096,3,false),Err(22));assert_eq!(events().len(),1);}
}

#[test]
fn large_zero_cow_marks_sharing_and_enters_barrier_before_construction_or_failure() {
    if !cfg!(target_arch="x86_64") { return; }
    for requested in [None,Some(BASE)] { for fail in [false,true] {
        let mut r=reset();EFFECTS.with_borrow_mut(|s|s.construct_error=fail);
        let got=production::map(&mut r,7,requested,128*4096,3,false);
        assert_eq!(got,if fail {Err(5)} else {Ok((BASE,128*4096))});
        let mut expected=vec![Event::Shared,Event::Barrier,Event::Cow(7,requested.unwrap_or(0),128*4096,3)];
        if !fail {expected.push(Event::Add(BASE,128*4096,3));}
        assert_eq!(events(),expected);
    }}
}

#[test]
fn populated_rw_uses_one_final_constructor_even_on_error() {
    let len = 256 * LINUX_PAGE_SIZE;
    for fail in [false, true] {
        let mut runtime = reset();
        EFFECTS.with_borrow_mut(|s| s.construct_error = fail);
        let got = production::map(&mut runtime, 7, Some(BASE), len, 3, true);
        let mut expected = vec![Event::Final(7, BASE, len, 0, 0, 3)];
        if fail {
            assert_eq!(got, Err(5));
        } else {
            assert_eq!(got, Ok((BASE, len)));
            expected.push(Event::Add(BASE, len, 3));
        }
        assert_eq!(events(), expected);
    }
}
