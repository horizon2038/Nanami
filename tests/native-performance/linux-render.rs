//! Supervisor-side transport fixture. Use the production control codec
//! and a page-aligned directory. KVM exercises both real endpoint halves.
use super::{RequestError, Word};
pub use nanami_uapi::gpu::*;
#[path = "../../nanami/servers/libs/nanami-client/src/gpu/render.rs"]
pub mod render;
use std::cell::RefCell;

#[repr(align(4096))]
struct Page([u8; ring_notifications::BYTES]);

#[derive(Default)]
pub struct Trace {
    pub calls: Vec<[Word;4]>,
    pages: Vec<Box<Page>>,
    pub submits: Vec<Vec<u8>>,
    controls: Vec<Word>,
    heads: Vec<u32>,
    pub rings: bool,
    pub deny_rings: bool,
    pub fail_wake: bool,
    pub wakes: usize,
    pub unavailable: bool,
    pub open_error: Option<RequestError>,
    pub shared_blobs: bool,
    pub timelines: bool,
    pub notice: Option<Word>,
    pub release: Option<Word>,
    pub blob_notice: Option<Word>,
    pub blob_error: Option<RequestError>,
    queued_blob: Option<(Word, Word)>,
    pub deferred: Word,
    pub retired: (Word, Word),
    pub usage: Option<(Word, Word)>,
}

impl Trace {
    pub fn directory(&self, count: usize) -> Vec<Word> {
        self.pages[self.pages.len() - count..].iter().map(|p| p.0.as_ptr() as Word).collect()
    }

    fn page(&mut self) -> Word {
        let mut p = Box::new(Page([0;ring_notifications::BYTES]));
        let address = p.0.as_mut_ptr() as Word;
        self.pages.push(p);
        address
    }
}

thread_local! {
    pub static TRACE: RefCell<Trace> = RefCell::new(Trace::default());
}

fn request(port: Word, code: Word, args: [Word;4], words: u8) -> Result<(Word,Word),RequestError> {
    use venus::render as api;
    assert_eq!((port, code, words), (39, venus::REQUEST, 5));
    TRACE.with_borrow_mut(|state| {
        state.calls.push(args);
        let [op, id, value, len] = args;
        if op == api::CAPS {
            if state.unavailable { return Err(RequestError::Transport); }
            let page = state.page();
            unsafe { (page as *mut u64).write(0x1948); }
            return Ok((page,8));
        }
        if op == api::FEATURES {
            assert_eq!([id, value, len], [0; 3]);
            let mut flags = Word::from(state.shared_blobs);
            if state.rings { flags |= api::RING_NOTIFICATIONS; }
            if state.blob_notice.is_some() { flags |= api::BLOB_EVENTS; }
            if state.timelines { flags |= api::CONTEXT_FENCES; }
            if state.notice.is_some() { flags |= api::FENCE_EVENTS; }
            if state.release.is_some() { flags |= api::UNREF_EVENTS; }
            if state.usage.is_some() { flags |= api::CLIENT_USAGE; }
            return Ok((flags, 0));
        }
        if op == api::OPEN || op == api::OPEN_QUEUED {
            assert_eq!(op == api::OPEN_QUEUED, state.rings && !state.deny_rings);
            if let Some(error) = state.open_error { return Err(error); }
            let control = state.page();
            let context = 93 + state.controls.len();
            state.controls.push(control);
            state.heads.push(0);
            return Ok((context, control));
        }
        let control = state.controls[id - 93];
        if state.rings && !state.deny_rings {
            let queue = unsafe { ring_notifications::Queue::at(control) };
            queue.drain(&mut state.heads[id - 93], |words| {
                state.submits.push(words.iter().flat_map(|w| w.to_le_bytes()).collect());
                Ok(())
            })?;
        }
        match op {
            api::FLUSH_QUEUED => Ok((0, 0)),
            api::USAGE => {
                assert_eq!((value, len), (0, 0));
                Ok(state.usage.unwrap())
            }
            api::QUEUE_BLOB => {
                assert!(state.rings && !state.deny_rings);
                let badge = state.blob_notice.unwrap();
                if badge != 0 {
                    assert!(state.queued_blob.replace((id, len)).is_none());
                }
                Ok((badge, 0))
            }
            api::TAKE_BLOB | api::BLOB => {
                let len = if op == api::TAKE_BLOB {
                    assert_eq!([value, len], [0, 0]);
                    let (owner, bytes) = state.queued_blob.take().unwrap();
                    assert_eq!(id, owner);
                    if let Some(error) = state.blob_error { return Err(error); }
                    bytes
                } else {
                    assert!(state.queued_blob.is_none());
                    len
                };
                let n = if len & api::MAPPABLE == 0 { 0 } else { len / api::PAGE };
                assert!(n <= 512);
                for i in 0..n {
                    let addr = state.page();
                    unsafe { (control as *mut Word).add(i).write(addr); }
                }
                Ok((78,n))
            }
            api::WATCH if state.notice.is_some() => Ok((state.notice.unwrap(), 0)),
            api::DEFER if state.timelines && value > 1 => {
                let bit = 1 << state.deferred;
                state.deferred += 1;
                Ok((bit, 0))
            }
            api::POLL if state.timelines => Ok(std::mem::take(&mut state.retired)),
            api::SUBMIT => {
                assert!(len <= 4096);
                let command = unsafe { core::slice::from_raw_parts(control as *const u8, len) };
                state.submits.push(command.to_vec());
                Ok((0,0))
            }
            api::UNREF if value == 78 && len == api::NOTIFY_UNREF => Ok((state.release.unwrap(), 0)),
            api::UNREF if value == 78 && len == 0 => Ok((0,0)),
            api::ATTACH if state.shared_blobs && (id, value, len) == (94, 93, 78) => Ok((0, 0)),
            api::CLOSE => Ok((0,0)),
            _ => Err(RequestError::Protocol)
        }
    })
}
