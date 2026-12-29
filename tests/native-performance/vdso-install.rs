//! Real vDSO installation order; IPC effects modeled, image builder unmodified.
#![allow(dead_code)]
extern crate self as nanami_runtime;
extern crate self as nanami_client;
pub use nanami_uapi::RequestError;
pub type Word = usize;
pub const OS_RESPONSE_INVALID_ARGUMENT: usize = nanami_uapi::os::OS_RESPONSE_INVALID_ARGUMENT;
pub mod abi { pub const SLOT_TIMER_SERVICE: usize = 10; }
pub mod ipc { pub fn process_slot_descriptor(slot: usize) -> usize { slot + 100 } }
pub mod registry {
    pub fn connect_timer_service(_: usize) -> Result<(), super::RequestError> { Ok(()) }
}
#[derive(Clone, Copy)]
struct Source { page: usize, offset: usize, period_fs: u64 }
struct Clock { hz: usize, source: Option<Source> }
impl Clock {
    fn sample(&mut self, _: usize) -> Result<(usize, usize), RequestError> { Ok((0,self.hz)) }
    fn vdso_clock(&mut self, _: usize) -> Option<(Source, Option<[u64; 3]>)> {
        self.source.map(|s| (s, None))
    }
}
mod state {
    #[derive(Clone, Copy, PartialEq)]
    pub enum OsPersonality { Linux, FreeBsd }
    pub struct Runtime {
        pub timer_port: usize, pub clock_reader: super::Clock,
        pub realtime_anchor: Option<(usize, usize)>, pub monotonic_tick_hz: usize,
        pub vdso_supported: Option<bool>, pub mappings: Vec<(usize,usize,usize,usize)>,
    }
    impl Runtime {
        pub fn add_mapping(&mut self, pid: usize, base: usize, size: usize, prot: usize) -> bool {
            self.mappings.push((pid,base,size,prot));true
        }
    }
}
#[derive(Default)]
struct Fake {
    query: Option<RequestError>, failure: Option<&'static str>,
    calls: Vec<&'static str>, pages: Vec<Vec<u8>>,
}
thread_local! { static FAKE: std::cell::RefCell<Fake> = Default::default(); }
pub fn readonly_device_views_supported() -> Result<(), RequestError> {
    FAKE.with_borrow_mut(|f| { f.calls.push("query"); f.query.map_or(Ok(()),Err) })
}
pub fn request_readonly_device_view(pid: usize, source: usize, target: usize) -> Result<usize, RequestError> {
    assert!(matches!(pid,77|78));
    assert_eq!((source,target),(0x500000,production::DEVICE));
    FAKE.with_borrow_mut(|f| { f.calls.push("view");
        if f.failure==Some("view") { Err(RequestError::Transport) } else { Ok(target) }
    })
}
pub fn request_process_map_initialized_protected_at(pid: usize, base: usize, mapped: usize,
    source: usize, bytes: usize, prot: usize) -> Result<(), RequestError> {
    assert!(matches!(pid,77|78));
    assert_eq!((base,mapped,bytes,prot),(production::BASE,4096,4096,5));
    FAKE.with_borrow_mut(|f| { f.calls.push("code");
        f.pages.push(unsafe {core::slice::from_raw_parts(source as *const u8,bytes)}.to_vec());
        if f.failure==Some("code") { Err(RequestError::Transport) } else { Ok(()) }
    })
}
#[path = "../../nanami/servers/apps/alter/shared/src/common/vdso.rs"]
mod production;
fn runtime() -> state::Runtime {
    FAKE.with_borrow_mut(|f| *f=Fake::default());
    state::Runtime { timer_port:0,clock_reader:Clock {hz:1_000_000_000,source:Some(Source {page:0x500000,offset:0x100,period_fs:10_000_000})},
        realtime_anchor:Some((1_700_000_000,500)),monotonic_tick_hz:1_000_000_000,
        vdso_supported:None,mappings:vec![] }
}

#[cfg(target_arch="x86_64")]
#[test]
fn install_maps_typed_device_then_fully_initialized_rx_code_and_negotiates_once() {
    let mut r=runtime();
    assert_eq!(production::install(&mut r,77,state::OsPersonality::Linux),Ok(production::BASE));
    assert_eq!(production::install(&mut r,78,state::OsPersonality::Linux),Ok(production::BASE));
    FAKE.with_borrow(|f| {
        assert_eq!(f.calls,["query","view","code","view","code"]);
        assert_eq!(f.pages[0],f.pages[1]);assert_eq!(&f.pages[0][..4],b"\x7fELF");
    });
    assert!(production::track(&mut r,77,production::BASE));
    assert_eq!(r.mappings,[(77,production::BASE,4096,5),(77,production::DEVICE,4096,1)]);
    assert!(!production::track(&mut r,77,production::BASE+4096));
}

#[cfg(target_arch="x86_64")]
#[test]
fn missing_counter_or_old_protocol_has_no_guest_effect_and_transient_query_is_retryable() {
    let mut r=runtime();r.clock_reader.hz=250;
    assert_eq!(production::install(&mut r,77,state::OsPersonality::Linux),Ok(0));
    FAKE.with_borrow(|f|assert!(f.calls.is_empty()));
    let mut r=runtime();r.clock_reader.source=None;
    assert_eq!(production::install(&mut r,77,state::OsPersonality::Linux),Ok(0));
    FAKE.with_borrow(|f|assert!(f.calls.is_empty()));
    for error in [RequestError::Status(OS_RESPONSE_INVALID_ARGUMENT),RequestError::Transport] {
        let mut r=runtime();FAKE.with_borrow_mut(|f|f.query=Some(error));
        assert_eq!(production::install(&mut r,77,state::OsPersonality::Linux),Ok(0));
        FAKE.with_borrow_mut(|f|f.query=None);
        assert_eq!(production::install(&mut r,77,state::OsPersonality::Linux),
            Ok(if error==RequestError::Transport {production::BASE} else {0}));
        FAKE.with_borrow(|f|assert_eq!(f.calls,if error==RequestError::Transport {
            vec!["query","query","view","code"]
        } else {vec!["query"]}));
    }
}

#[cfg(target_arch="x86_64")]
#[test]
fn construction_failure_is_not_silent_fallback_or_replayed_cleanup() {
    for failure in ["view","code"] {
        let mut r=runtime();FAKE.with_borrow_mut(|f|f.failure=Some(failure));
        assert_eq!(production::install(&mut r,77,state::OsPersonality::Linux),Err(RequestError::Transport));
        FAKE.with_borrow(|f|assert_eq!(f.calls,if failure=="view" {vec!["query","view"]} else {vec!["query","view","code"]}));
        assert!(r.mappings.is_empty());
    }
}

#[test]
fn freebsd_and_uninstalled_tracking_keep_their_old_path_and_release_splits_device_boundary() {
    let mut r=runtime();
    assert_eq!(production::install(&mut r,77,state::OsPersonality::FreeBsd),Ok(0));
    assert!(production::track(&mut r,77,0));assert!(r.mappings.is_empty());
    FAKE.with_borrow(|f|assert!(f.calls.is_empty()));
    let device=production::DEVICE;
    for (start,end,expected) in [(device-4096,device+8192,device),(device,device+8192,device+4096),
        (device+1024,device+2048,device+2048),(device+4096,device+8192,device+8192),
        (0,4096,4096)] {
        assert_eq!(production::release_end(start,end),expected);
    }
}

#[cfg(not(target_arch="x86_64"))]
#[test]
fn linux_on_an_unimplemented_architecture_keeps_the_syscall_path_without_any_effect() {
    let mut r=runtime();
    assert_eq!(production::install(&mut r,77,state::OsPersonality::Linux),Ok(0));
    FAKE.with_borrow(|f|assert!(f.calls.is_empty()));
    assert_eq!(r.vdso_supported,None);
}

#[cfg(target_arch = "x86_64")]
#[test]
fn only_the_established_nanosecond_epoch_is_published() {
    if option_env!("NANAMI_GUEST_VDSO") == Some("0") { return; }
    for (hz, anchor, expected) in [
        (1_000_000_000, Some((123, 456)), (123, 456)),
        (1_000_000_000, None, (u64::MAX, 0)),
        (1_000, Some((123, 456)), (u64::MAX, 0)),
    ] {
        let mut r = runtime();
        r.monotonic_tick_hz = hz;
        r.realtime_anchor = anchor;
        assert_eq!(production::install(&mut r, 77, state::OsPersonality::Linux), Ok(production::BASE));
        FAKE.with_borrow(|f| {
            let code = &f.pages[0];
            let word = |at: usize| u64::from_le_bytes(code[at..at+8].try_into().unwrap());
            let text = word(40) as usize + 64;
            let end = (word(text + 24) + word(text + 32)) as usize;
            assert_eq!((word(end - 32), word(end - 24)), expected);
        });
    }
}
