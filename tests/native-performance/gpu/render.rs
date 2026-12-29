//! Exercise supervisor isolation and teardown without claiming device execution.
use super::mock::{
    self,
    provider::{endpoint::Pages, render::*},
};
use crate::{RequestError, Word};
use nanami_uapi::gpu::venus::render::*;

#[derive(Default)]
struct Context {
    id: u32,
    sequence: u32,
}
#[derive(Default)]
struct Device {
    malformed: bool,
    duplicate: bool,
    fail_submit: bool,
    fail_unref: bool,
    unref_events: bool,
    blob_events: bool,
    no_listener: bool,
    blobs: usize,
    blob_wakes: usize,
    notified: Vec<(Word, u32)>,
    fail_close: bool,
    fail_attachment: Option<bool>,
    attachments: Vec<(u32, u32, bool)>,
    global_ids: bool,
    timelines: bool,
    events: bool,
    cancel_on_close: u32,
    polls: Vec<(u32, bool)>,
    retired: (u32, u32),
    submissions: Vec<(u32, Vec<u32>, Option<u32>)>,
    released: Vec<u32>,
    closed: Vec<u32>,
}
impl Driver for Device {
    type Context = Context;
    const SHARED_BLOBS: bool = true;
    const DRAIN_UNPOSTED: bool = true;
    const CLIENT_USAGE: bool = true;
    fn usage(&self, c: &Context) -> Option<nanami_uapi::gpu::renderer::ClientUsage> {
        Some(nanami_uapi::gpu::renderer::ClientUsage { completed: c.id, ..Default::default() })
    }
    fn context_fences(&self) -> bool { self.timelines }
    fn fence_events(&self) -> bool { self.events }
    fn watch(&mut self, c: &mut Context, peer: Word) -> Result<Word, RequestError> {
        assert_eq!(peer, 11);
        assert_ne!(c.id, 0);
        Ok(FIRST_EVENT)
    }
    fn defer(&mut self, _: &mut Context, _: &[u32], ring: u32) -> Result<u32, RequestError> {
        Ok(1 << ring)
    }
    fn poll(&mut self, c: &mut Context, closing: bool) -> Result<(u32, u32), RequestError> {
        self.polls.push((c.id, closing));
        let (done, mut failed) = std::mem::take(&mut self.retired);
        if closing {
            failed |= std::mem::take(&mut self.cancel_on_close);
        }
        Ok((done, failed))
    }
    fn attachment(&mut self, c: &mut Context, resource: u32, attach: bool) -> Result<(), RequestError> {
        self.attachments.push((c.id, resource, attach));
        if self.fail_attachment == Some(attach) {
            return Err(RequestError::Transport);
        }
        Ok(())
    }
    fn create(&mut self, c: &mut Context, id: u32) -> Result<(), RequestError> {
        assert_eq!(c.id, 0);
        c.id = id;
        Ok(())
    }
    fn blob<'a>(
        &mut self,
        c: &'a mut Context,
        _: Word,
        _: u64,
        _: Word,
        flags: Word,
    ) -> Result<(u32, Pages<'a>), RequestError> {
        self.blobs += 1;
        if !self.duplicate {
            c.sequence += 1;
        }
        let va = if self.malformed {
            1
        } else {
            c.sequence as Word * 16 * PAGE
        };
        let base = if self.global_ids { (c.id - FIRST_CONTEXT) * MAX_RESOURCES as u32 } else { 0 };
        let pages = if flags == SHAREABLE && !self.malformed {
            Pages::DeviceOnly
        } else {
            Pages::Linear(va)
        };
        Ok((base + c.sequence, pages))
    }
    fn submit(
        &mut self,
        c: &mut Context,
        words: &[u32],
        ring: Option<u32>,
    ) -> Result<(), RequestError> {
        self.submissions.push((c.id, words.to_vec(), ring));
        if self.fail_submit {
            Err(RequestError::Transport)
        } else {
            Ok(())
        }
    }
    fn unref_events(&self) -> bool { self.unref_events }
    fn blob_events(&self) -> bool { self.blob_events }
    fn watch_blob(&mut self, _: &mut Context, peer: Word) -> Option<Word> {
        assert_eq!(peer, 11);
        (!self.no_listener).then_some(FIRST_EVENT)
    }
    fn notify_blob(&mut self, _: &mut Context) { self.blob_wakes += 1; }
    fn unref_notify(&mut self, c: &mut Context, id: u32, owner: Word) -> Result<(), RequestError> {
        self.notified.push((owner, id));
        self.unref(c, id)
    }
    fn unref(&mut self, _: &mut Context, id: u32) -> Result<(), RequestError> {
        if self.fail_unref {
            return Err(RequestError::Transport);
        }
        self.released.push(id);
        Ok(())
    }
    fn close(&mut self, c: &mut Context) -> Result<(), RequestError> {
        if self.fail_close {
            return Err(RequestError::Transport);
        }
        self.closed.push(c.id);
        Ok(())
    }
}

fn setup() -> (Server<Context>, Device, Word, Word) {
    mock::reset();
    let mut server = Server::new(&super::endpoint::caps());
    let mut d = Device::default();
    let (id, control) = server.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
    assert_eq!(id, FIRST_CONTEXT as Word);
    (server, d, id, control)
}

#[test]
fn unref_events_require_ownership_and_a_final_lease_and_keep_late_errors_terminal() {
    let (mut s, mut d, src, src_control) = setup();
    let (dst, dst_control) = s.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
    let (resource, _) = s.request(&mut d, 11, [BLOB, src, 9, PAGE | MAPPABLE | SHAREABLE]).unwrap();
    let release = [UNREF, src, resource, NOTIFY_UNREF];
    assert_eq!(s.request(&mut d, 11, release), Err(RequestError::InvalidArgument));
    d.unref_events = true;
    let caps = s.request(&mut d, 11, [FEATURES, 0, 0, 0]).unwrap().0;
    assert_eq!(caps, SHARED_BLOBS | CLIENT_USAGE | UNREF_EVENTS);
    assert!(s.request(&mut d, 12, release).is_err());
    assert!(s.request(&mut d, 11, [UNREF, src, resource, 2]).is_err());
    assert!(s.request(&mut d, 11, [UNREF, src, resource + 1, NOTIFY_UNREF]).is_err());
    s.request(&mut d, 11, [ATTACH, dst, src, resource]).unwrap();
    assert!(s.request(&mut d, 11, release).is_err());
    s.request(&mut d, 11, [UNREF, dst, resource, NOTIFY_UNREF]).unwrap();
    assert!(d.notified.is_empty() && d.released.is_empty());
    d.fail_unref = true;
    assert_eq!(s.request(&mut d, 11, release), Err(RequestError::Transport));
    assert_eq!(d.notified, [(11, resource as u32)]);
    assert!(s.request(&mut d, 11, [BLOB, src, 10, PAGE | MAPPABLE]).is_err());
    assert!(s.request(&mut d, 11, [SUBMIT, src, 1, 0]).is_err());
    d.fail_unref = false;
    s.request(&mut d, 11, [UNREF, src, resource, 0]).unwrap();
    assert_eq!(d.released, [resource as u32]);
    assert_eq!(d.notified.len(), 1);
    assert!(s.request(&mut d, 11, release).is_err());
    for handle in [src, dst] {
        s.request(&mut d, 11, [CLOSE, handle, 0, 0]).unwrap();
    }
    release_controls(&[src_control, dst_control]);
}

fn release_controls(controls: &[Word]) {
    for &va in controls {
        assert!(mock::release_if_owned(va, CONTROL_BYTES));
    }
}

#[test]
fn usage_only_reads_the_requested_live_supervisor_context() {
    let (mut s, mut d, src, first) = setup();
    let (dst, second) = s.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
    for id in [src, dst] {
        assert!(s.request(&mut d, 12, [USAGE, id, 0, 0]).is_err());
        assert!(s.request(&mut d, 11, [USAGE, id, 1, 0]).is_err());
        assert!(s.request(&mut d, 11, [USAGE, id, 0, 1]).is_err());
        assert_eq!(s.request(&mut d, 11, [USAGE, id, 0, 0]), Ok((id, 0)));
        s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
        assert!(s.request(&mut d, 11, [USAGE, id, 0, 0]).is_err());
    }
    assert!(d.submissions.is_empty() && d.polls.is_empty());
    release_controls(&[first, second]);
}

#[test]
fn device_only_sharing_retains_budget_and_pins_without_a_page_directory() {
    let (mut s, mut d, src, first) = setup();
    let (dst, second) = s.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
    assert!(s.request(&mut d, 11, [BLOB, src, 0, PAGE | SHAREABLE]).is_err());
    // A stale command or prior loan must never become a new page directory.
    unsafe { (first as *mut Word).write(0x1234); }
    for id in 1..=2 {
        assert_eq!(s.request(&mut d, 11, [BLOB, src, id, MAX_BLOB | SHAREABLE]), Ok((id, 0)));
    }
    assert_eq!(unsafe { (first as *const Word).read() }, 0x1234);
    assert!(s.request(&mut d, 11, [BLOB, src, 3, PAGE | SHAREABLE]).is_err());
    s.request(&mut d, 11, [ATTACH, dst, src, 1]).unwrap();
    assert!(s.request(&mut d, 11, [UNREF, src, 1, 0]).is_err());
    s.request(&mut d, 11, [UNREF, dst, 1, 0]).unwrap();
    s.request(&mut d, 11, [UNREF, src, 1, 0]).unwrap();
    assert_eq!(s.request(&mut d, 11, [BLOB, src, 3, PAGE | MAPPABLE]), Ok((3, 1)));
    assert_eq!(d.attachments, [(dst as u32, 1, true), (dst as u32, 1, false)]);
    d.malformed = true;
    assert_eq!(s.request(&mut d, 11, [BLOB, src, 4, PAGE | SHAREABLE]), Err(RequestError::Protocol));
    for id in [src, dst] {
        s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
    }
    release_controls(&[first, second]);
    assert!(s.idle());
}

#[test]
fn sharing_requires_an_exportable_grant_owned_by_the_same_supervisor() {
    let (mut s, mut d, src, first) = setup();
    assert_eq!(s.request(&mut d, 11, [FEATURES, 0, 0, 0]), Ok((SHARED_BLOBS | CLIENT_USAGE, 0)));
    let (dst, second) = s.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
    let (foreign, third) = s.request(&mut d, 12, [OPEN, 0, 0, 0]).unwrap();
    for (i, (blob, flags)) in [(1, MAPPABLE), (0, MAPPABLE | SHAREABLE), (2, MAPPABLE | SHAREABLE)]
        .into_iter().enumerate()
    {
        assert_eq!(s.request(&mut d, 11, [BLOB, src, blob, PAGE | flags]), Ok((i + 1, 1)));
    }
    for (owner, target, source, resource) in [
        (11, dst, src, 1), (11, dst, src, 2), (11, src, src, 3),
        (12, foreign, src, 3), (11, foreign, src, 3),
        (11, dst, src, 0), (11, dst, src, Word::MAX), (11, dst, Word::MAX, 3),
    ] {
        assert!(s.request(&mut d, owner, [ATTACH, target, source, resource]).is_err());
    }
    assert!(d.attachments.is_empty());
    s.request(&mut d, 11, [ATTACH, dst, src, 3]).unwrap();
    assert!(s.request(&mut d, 11, [ATTACH, dst, src, 3]).is_err());
    assert!(s.request(&mut d, 11, [UNREF, src, 3, 0]).is_err());
    assert!(d.released.is_empty());
    s.request(&mut d, 11, [UNREF, dst, 3, 0]).unwrap();
    assert_eq!(d.attachments, [(dst as u32, 3, true), (dst as u32, 3, false)]);
    s.request(&mut d, 11, [UNREF, src, 3, 0]).unwrap();
    assert_eq!(d.released, [3]);
    for (owner, id) in [(11, src), (11, dst), (12, foreign)] {
        s.request(&mut d, owner, [CLOSE, id, 0, 0]).unwrap();
    }
    release_controls(&[first, second, third]);
    assert!(s.idle());
}

#[test]
fn an_ambiguous_attachment_pins_the_origin_until_acknowledged_detach() {
    for fail in [true, false] {
        let (mut s, mut d, src, first) = setup();
        let (dst, second) = s.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
        s.request(&mut d, 11, [BLOB, src, 1, PAGE | 3]).unwrap();
        d.fail_attachment = Some(fail);
        assert_eq!(s.request(&mut d, 11, [ATTACH, dst, src, 1]).is_err(), fail);
        d.fail_attachment = Some(false);
        assert!(s.request(&mut d, 11, [UNREF, dst, 1, 0]).is_err());
        assert!(s.request(&mut d, 11, [SUBMIT, dst, 1, 0]).is_err());
        assert!(s.request(&mut d, 11, [CLOSE, src, 0, 0]).is_err());
        assert!(s.request(&mut d, 11, [CLOSE, dst, 0, 0]).is_err());
        assert!(d.closed.is_empty());
        d.fail_attachment = None;
        s.request(&mut d, 11, [CLOSE, dst, 0, 0]).unwrap();
        s.request(&mut d, 11, [CLOSE, src, 0, 0]).unwrap();
        assert_eq!(d.closed, [dst as u32, src as u32]);
        release_controls(&[first, second]);
    }
}

#[test]
fn reciprocal_imports_respect_resident_limits_and_drain_when_the_peer_exits() {
    let (mut s, mut d, a, first) = setup();
    let (b, second) = s.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
    d.global_ids = true;
    let (one, _) = s.request(&mut d, 11, [BLOB, a, 1, MAX_BLOB | 3]).unwrap();
    let (two, _) = s.request(&mut d, 11, [BLOB, b, 1, MAX_BLOB | 3]).unwrap();
    s.request(&mut d, 11, [ATTACH, a, b, two]).unwrap();
    s.request(&mut d, 11, [ATTACH, b, a, one]).unwrap();
    assert!(s.request(&mut d, 11, [BLOB, b, 2, PAGE | 3]).is_err());
    release_controls(&[first, second]);
    mock::FAKE.with_borrow_mut(|f| { f.dead_owners.insert(11); });
    // The first sweep drains both outbound references. The next retries
    // any origin that was still pinned when its turn came.
    for _ in 0..2 {
        let (id, control) = s.request(&mut d, 12, [OPEN, 0, 0, 0]).unwrap();
        s.request(&mut d, 12, [CLOSE, id, 0, 0]).unwrap();
        release_controls(&[control]);
    }
    assert!(s.idle());
    assert_eq!(d.attachments.iter().filter(|v| !v.2).count(), 2);
}

#[test]
fn directories_and_submissions_are_private_to_each_owner() {
    let (mut s, mut d, id, control) = setup();
    let (caps, size) = s.request(&mut d, 11, [CAPS, 0, 0, 0]).unwrap();
    assert_eq!(
        unsafe { std::slice::from_raw_parts(caps as *const u8, size) },
        &super::endpoint::caps()
    );
    assert!(mock::release_if_owned(caps, PAGE));
    let (other, second) = s.request(&mut d, 12, [OPEN, 0, 0, 0]).unwrap();
    assert_ne!((id, control), (other, second));
    for op in [
        [BLOB, id, 7, PAGE | 1],
        [SUBMIT, id, 1, 0],
        [UNREF, id, 1, 0],
        [CLOSE, id, 0, 0],
    ] {
        assert_eq!(
            s.request(&mut d, 12, op),
            Err(RequestError::Status(crate::OS_RESPONSE_PERMISSION_DENIED))
        );
    }
    for (i, blob) in [0, 55, 79].into_iter().enumerate() {
        let result = s
            .request(&mut d, 11, [BLOB, id, blob, 2 * PAGE | MAPPABLE])
            .unwrap();
        assert_eq!(result, (i + 1, 2));
        let pages = unsafe { std::slice::from_raw_parts(control as *const Word, 2) };
        assert_eq!(pages, &[(i + 1) * 16 * PAGE, ((i + 1) * 16 + 1) * PAGE]);
    }
    unsafe {
        *(control as *mut u32) = 71;
    }
    s.request(&mut d, 11, [SUBMIT, id, 0, 4]).unwrap();
    unsafe {
        *(control as *mut u32) = 83;
    }
    s.request(&mut d, 11, [SUBMIT, id, MAX_RINGS, 4]).unwrap();
    s.request(&mut d, 12, [SUBMIT, other, 1, 0]).unwrap();
    assert_eq!(
        d.submissions,
        vec![
            (id as u32, vec![71], None),
            (id as u32, vec![83], Some((MAX_RINGS - 1) as u32)),
            (other as u32, vec![], Some(0))
        ]
    );
    for resource in [2, 1, 3] {
        s.request(&mut d, 11, [UNREF, id, resource, 0]).unwrap();
        assert!(s.request(&mut d, 11, [UNREF, id, resource, 0]).is_err());
    }
    assert_eq!(d.released, [2, 1, 3]);
    for (peer, handle, va) in [(11, id, control), (12, other, second)] {
        s.request(&mut d, peer, [CLOSE, handle, 0, 0]).unwrap();
        assert!(mock::release_if_owned(va, CONTROL_BYTES));
    }
    assert!(s.idle());
}

#[test]
fn malformed_requests_do_not_enter_the_backend_or_consume_budget() {
    let (mut s, mut d, id, control) = setup();
    for op in [
        [OPEN, 0, 1, 0],
        [CAPS, 0, 0, 1],
        [BLOB, id, 1, MAPPABLE],
        [BLOB, id, 1, PAGE],
        [BLOB, id, 1, MAX_BLOB + PAGE + 1],
        [BLOB, id, 1, PAGE + 5],
        [UNREF, id, 1, 0],
        [SUBMIT, id, 0, 0],
        [SUBMIT, id, 1, 2],
        [SUBMIT, id, MAX_RINGS + 1, 4],
        [SUBMIT, id, 0, MAX_COMMAND + 4],
        [CLOSE, id, 0, 1],
    ] {
        assert!(s.request(&mut d, 11, op).is_err());
    }
    assert!(d.submissions.is_empty() && d.released.is_empty());
    for resource in 1..=2 {
        assert_eq!(
            s.request(&mut d, 11, [BLOB, id, 1, MAX_BLOB | 1])
                .unwrap()
                .0,
            resource
        );
    }
    assert!(s.request(&mut d, 11, [BLOB, id, 1, PAGE | 1]).is_err());
    s.request(&mut d, 11, [UNREF, id, 1, 0]).unwrap();
    s.request(&mut d, 11, [BLOB, id, 1, PAGE | 1]).unwrap();
    s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
    assert!(mock::release_if_owned(control, CONTROL_BYTES));
}

#[test]
fn failed_blob_publication_never_creates_or_replaces_an_unref_target() {
    for duplicate in [false, true] {
        let (mut s, mut d, id, control) = setup();
        if duplicate {
            s.request(&mut d, 11, [BLOB, id, 1, PAGE | 1]).unwrap();
            d.duplicate = true;
        } else {
            d.malformed = true;
        }
        assert_eq!(
            s.request(&mut d, 11, [BLOB, id, 2, 2 * PAGE | 1]),
            Err(RequestError::Protocol)
        );
        assert!(s.request(&mut d, 11, [SUBMIT, id, 1, 0]).is_err());
        assert_eq!(s.request(&mut d, 11, [UNREF, id, 1, 0]).is_ok(), duplicate);
        s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
        assert!(mock::release_if_owned(control, CONTROL_BYTES));
        assert!(s.idle());
    }
}

#[test]
fn lost_context_cannot_resume_after_an_unref_retry() {
    for failed_submit in [false, true] {
        let (mut s, mut d, id, control) = setup();
        s.request(&mut d, 11, [BLOB, id, 1, PAGE | 1]).unwrap();
        d.fail_submit = failed_submit;
        d.fail_unref = !failed_submit;
        let op = if failed_submit { SUBMIT } else { UNREF };
        assert_eq!(
            s.request(&mut d, 11, [op, id, 1, 0]),
            Err(RequestError::Transport)
        );
        d.fail_submit = false;
        d.fail_unref = false;
        s.request(&mut d, 11, [UNREF, id, 1, 0]).unwrap();
        assert!(s.request(&mut d, 11, [SUBMIT, id, 1, 0]).is_err());
        assert!(s.request(&mut d, 11, [BLOB, id, 2, PAGE | 1]).is_err());
        assert!(mock::release_if_owned(control, CONTROL_BYTES));
        mock::FAKE.with_borrow_mut(|f| {
            f.dead_owners.insert(11);
        });
        d.fail_close = true;
        let (other, second) = s.request(&mut d, 12, [OPEN, 0, 0, 0]).unwrap();
        assert!(d.closed.is_empty());
        d.fail_close = false;
        let (last, third) = s.request(&mut d, 12, [OPEN, 0, 0, 0]).unwrap();
        assert_eq!(d.closed, [id as u32]);
        for (handle, va) in [(other, second), (last, third)] {
            s.request(&mut d, 12, [CLOSE, handle, 0, 0]).unwrap();
            assert!(mock::release_if_owned(va, CONTROL_BYTES));
        }
        assert!(s.idle());
    }
}


#[test]
fn deferred_fences_are_private_and_block_teardown_until_retirement() {
    let (mut s, mut d, id, control) = setup();
    assert!(s.request(&mut d, 11, [DEFER, id, 3, 0]).is_err());
    d.timelines = true;
    let features = SHARED_BLOBS | CONTEXT_FENCES | DRAIN_UNPOSTED | CLIENT_USAGE;
    assert_eq!(s.request(&mut d, 11, [FEATURES, 0, 0, 0]), Ok((features, 0)));
    assert!(s.request(&mut d, 11, [WATCH, id, 0, 0]).is_err());
    d.events = true;
    assert_eq!(s.request(&mut d, 11, [FEATURES, 0, 0, 0]),
               Ok((features | FENCE_EVENTS, 0)));
    assert!(s.request(&mut d, 12, [WATCH, id, 0, 0]).is_err());
    assert!(s.request(&mut d, 11, [WATCH, id, 1, 0]).is_err());
    assert_eq!(s.request(&mut d, 11, [WATCH, id, 0, 0]), Ok((FIRST_EVENT, 0)));
    assert!(s.request(&mut d, 11, [DEFER, id, 1, 0]).is_err());
    assert_eq!(s.request(&mut d, 11, [DEFER, id, 3, 0]), Ok((4, 0)));
    assert!(s.request(&mut d, 11, [WATCH, id, 0, 0]).is_err());
    assert_eq!(s.request(&mut d, 11, [DEFER, id, 5, 0]), Ok((16, 0)));
    d.retired = (16, 0);
    assert!(s.request(&mut d, 12, [POLL, id, 0, 0]).is_err());
    assert_eq!(s.request(&mut d, 11, [POLL, id, 0, 0]), Ok((16, 0)));
    assert_eq!(s.request(&mut d, 11, [CLOSE, id, 0, 0]), Err(RequestError::Transport));
    assert!(d.closed.is_empty());
    assert_eq!(s.request(&mut d, 11, [SUBMIT, id, 1, 0]), Err(RequestError::Transport));
    d.retired = (4, 0);
    assert_eq!(s.request(&mut d, 11, [CLOSE, id, 0, 0]), Ok((0, 0)));
    assert_eq!(d.polls, [(id as u32, false), (id as u32, true), (id as u32, true)]);
    assert!(s.idle());
    release_controls(&[control]);
}

#[test]
fn only_the_dead_owners_unposted_work_can_be_cancelled_during_a_sweep() {
    let (mut s, mut d, id, control) = setup();
    d.timelines = true;
    let (live, second) = s.request(&mut d, 12, [OPEN, 0, 0, 0]).unwrap();
    for (peer, slot) in [(11, id), (12, live)] {
        assert_eq!(s.request(&mut d, peer, [DEFER, slot, 3, 0]), Ok((4, 0)));
    }
    d.cancel_on_close = 4;
    assert_eq!(s.request(&mut d, 11, [POLL, id, 0, 0]), Ok((0, 0)));
    assert!(s.request(&mut d, 12, [CLOSE, id, 0, 0]).is_err());
    assert_eq!(d.cancel_on_close, 4);
    release_controls(&[control]);
    mock::FAKE.with_borrow_mut(|f| { f.dead_owners.insert(11); });
    let (other, third) = s.request(&mut d, 12, [OPEN, 0, 0, 0]).unwrap();
    assert_eq!(d.closed, [id as u32]);
    assert_eq!(d.polls, [(id as u32, false), (id as u32, true)]);
    assert_eq!(s.request(&mut d, 12, [POLL, live, 0, 0]), Ok((0, 0)));
    d.retired = (4, 0);
    assert_eq!(s.request(&mut d, 12, [POLL, live, 0, 0]), Ok((4, 0)));
    for slot in [live, other] {
        s.request(&mut d, 12, [CLOSE, slot, 0, 0]).unwrap();
    }
    assert!(s.idle());
    release_controls(&[second, third]);
}

#[test]
fn last_submitter_can_drain_without_reaping_mappings_or_retiring_posted_dma() {
    let (mut s, mut d, id, control) = setup();
    assert_eq!(s.request(&mut d, 11, [DRAIN, id, 0, 0]), Err(RequestError::Unsupported));
    d.timelines = true;
    let (resource, _) = s.request(&mut d, 11, [BLOB, id, 1, PAGE | MAPPABLE]).unwrap();
    for ring in [3, 5] {
        s.request(&mut d, 11, [DEFER, id, ring, 0]).unwrap();
    }
    d.cancel_on_close = 4;
    assert!(s.request(&mut d, 12, [DRAIN, id, 0, 0]).is_err());
    assert!(s.request(&mut d, 11, [DRAIN, id, 1, 0]).is_err());
    assert_eq!(s.request(&mut d, 11, [POLL, id, 0, 0]), Ok((0, 0)));
    assert_eq!(s.request(&mut d, 11, [DRAIN, id, 0, 0]), Ok((0, 4)));
    assert_eq!(s.request(&mut d, 11, [DRAIN, id, 0, 0]), Ok((0, 0)));
    assert_eq!(s.request(&mut d, 11, [DEFER, id, 3, 0]), Err(RequestError::Transport));
    d.retired = (16, 0);
    assert_eq!(s.request(&mut d, 11, [POLL, id, 0, 0]), Ok((16, 0)));
    assert_eq!(d.polls.last(), Some(&(id as u32, true)));
    // A new context may sweep failed closes. DRAIN is not CLOSE.
    let (other, second) = s.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
    assert!(d.closed.is_empty() && d.released.is_empty());
    s.request(&mut d, 11, [UNREF, id, resource, 0]).unwrap();
    assert_eq!(d.released, [resource as u32]);
    for slot in [id, other] {
        s.request(&mut d, 11, [CLOSE, slot, 0, 0]).unwrap();
    }
    assert!(s.idle());
    release_controls(&[control, second]);
}

#[test]
fn clean_drain_seals_submission_but_exported_pages_survive_the_producer() {
    let (mut s, mut d, id, control) = setup();
    d.timelines = true;
    let (resource, _) = s.request(&mut d, 11, [BLOB, id, 1, PAGE | MAPPABLE | SHAREABLE]).unwrap();
    s.request(&mut d, 11, [DEFER, id, 3, 0]).unwrap();
    d.retired = (4, 0);
    assert_eq!(s.request(&mut d, 11, [DRAIN, id, 0, 0]), Ok((4, 0)));
    assert_eq!(s.request(&mut d, 11, [SUBMIT, id, 1, 0]), Err(RequestError::Transport));
    let (other, second) = s.request(&mut d, 11, [OPEN, 0, 0, 0]).unwrap();
    s.request(&mut d, 11, [ATTACH, other, id, resource]).unwrap();
    assert!(s.request(&mut d, 11, [UNREF, id, resource, 0]).is_err());
    s.request(&mut d, 11, [CLOSE, other, 0, 0]).unwrap();
    s.request(&mut d, 11, [UNREF, id, resource, 0]).unwrap();
    s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
    assert!(s.idle());
    release_controls(&[control, second]);
}

#[test]
fn malformed_or_failed_completion_stops_submission_and_preserves_unretired_work() {
    for report in [(4, 4), (8, 0), (0, 8), (0, 4)] {
        let (mut s, mut d, id, control) = setup();
        d.timelines = true;
        for ring in [3, 5] {
            s.request(&mut d, 11, [DEFER, id, ring, 0]).unwrap();
        }
        d.retired = report;
        let valid_failure = report == (0, 4);
        let expected = if valid_failure { Ok((0, 4)) } else { Err(RequestError::Protocol) };
        assert_eq!(s.request(&mut d, 11, [POLL, id, 0, 0]), expected);
        assert_eq!(s.request(&mut d, 11, [SUBMIT, id, 1, 0]), Err(RequestError::Transport));
        assert_eq!(s.request(&mut d, 11, [CLOSE, id, 0, 0]), Err(RequestError::Transport));
        assert!(d.closed.is_empty());
        d.retired = (if valid_failure { 16 } else { 20 }, 0);
        s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
        assert!(s.idle());
        release_controls(&[control]);
    }
}

#[test]
fn queue_loss_wakes_each_pending_supervisor_once_without_retiring_tickets() {
    let (mut server, mut device, a, control_a) = setup();
    device.timelines = true;
    let (b, control_b) = server.request(&mut device, 12, [OPEN, 0, 0, 0]).unwrap();
    let (idle, control_idle) = server.request(&mut device, 13, [OPEN, 0, 0, 0]).unwrap();
    server.wake_pending(|_| panic!("empty timeline"));
    for (peer, id, point) in [(11, a, 3), (12, b, 3), (11, a, 5)] {
        server.request(&mut device, peer, [DEFER, id, point, 0]).unwrap();
    }
    assert_eq!(server.request(&mut device, 11, [CLOSE, a, 0, 0]), Err(RequestError::Transport));
    let mut notified = Vec::new();
    server.wake_pending(|context| notified.push(context.id as Word));
    assert_eq!(notified, [a, b]);
    assert_eq!(device.polls, [(a as u32, true)]);
    assert!(device.closed.is_empty());

    // A wake cannot substitute for an authenticated retirement. Partial
    // retirement and a failed fence must both leave unrelated work intact.
    device.retired = (4, 0);
    assert_eq!(server.request(&mut device, 11, [POLL, a, 0, 0]), Ok((4, 0)));
    device.retired = (0, 4);
    assert_eq!(server.request(&mut device, 12, [POLL, b, 0, 0]), Ok((0, 4)));
    notified.clear();
    server.wake_pending(|context| notified.push(context.id as Word));
    assert_eq!(notified, [a]);
    device.retired = (16, 0);
    for (peer, id) in [(11, a), (12, b), (13, idle)] {
        server.request(&mut device, peer, [CLOSE, id, 0, 0]).unwrap();
    }
    assert!(server.idle());
    release_controls(&[control_a, control_b, control_idle]);
}

use nanami_uapi::gpu::ring_notifications as rings;
use rings::Post;

fn kick(seq: u32) -> Vec<u8> {
    kick_on(1, seq)
}

fn kick_on(id: u32, seq: u32) -> Vec<u8> {
    [190, 0, id, 9, seq, 0].into_iter().flat_map(u32::to_le_bytes).collect()
}

#[test]
fn ring_fifo_handles_wrap_full_reentrant_posts_and_non_notification_commands() {
    let (_, va) = mock::shared(11, rings::BYTES).unwrap();
    let q = unsafe { rings::Queue::at(va) };
    // Start near wrap by seeding both cursors in the private test allocation.
    let counters = (va + CONTROL_BYTES) as *const std::sync::atomic::AtomicU32;
    let mut head = u32::MAX - 1;
    let mut tail = head;
    unsafe {
        (*counters).store(tail, std::sync::atomic::Ordering::Relaxed);
        (*counters.add(1)).store(head, std::sync::atomic::Ordering::Relaxed);
    }
    assert_eq!(q.post(&mut tail, &[]), Ok(Post::Inline));
    for i in [0, 4, 20] {
        let mut other = kick(5);
        other[i] ^= 1;
        assert_eq!(q.post(&mut tail, &other), Ok(Post::Inline));
    }
    assert_eq!(tail, head);
    for seq in 0..rings::CAPACITY {
        assert_eq!(q.post(&mut tail, &kick_on(seq + 2, seq)), Ok(Post::Wake));
    }
    assert_eq!(q.post(&mut tail, &kick(99)), Ok(Post::Inline));
    let mut seen = Vec::new();
    q.drain(&mut head, |words| {
        let seq = seen.len() as u32;
        assert_eq!(words, [190, 0, seq + 2, 9, seq, 0]);
        if seq == 1 {
            assert_eq!(q.post(&mut tail, &kick(99)), Ok(Post::Wake));
        }
        seen.push(seq);
        Ok(())
    }).unwrap();
    assert_eq!(seen.len(), rings::CAPACITY as usize);
    assert_eq!(head.wrapping_add(1), tail);
    q.drain(&mut head, |words| { assert_eq!(words[4], 99); Ok(()) }).unwrap();
    assert_eq!(head, tail);
    unsafe { (*counters).store(tail.wrapping_sub(1), std::sync::atomic::Ordering::Release); }
    assert_eq!(q.drain(&mut head, |_| panic!()), Err(RequestError::Protocol));
    assert_eq!(q.post(&mut tail, &kick(100)), Err(RequestError::Transport));
    for _ in 0..2 {
        assert!(mock::release_if_owned(va, rings::BYTES));
    }
}

#[test]
fn ring_notifications_drain_before_commands_and_close_even_if_wakes_coalesce() {
    let (mut s, mut d, old, ctrl) = setup();
    assert!(s.request(&mut d, 11, [OPEN_QUEUED, 0, 0, 0]).is_err());
    s.enable_ring_notifications();
    let caps = s.request(&mut d, 11, [FEATURES, 0, 0, 0]).unwrap().0;
    assert_ne!(caps & RING_NOTIFICATIONS, 0);
    assert!(s.request(&mut d, 11, [FLUSH_QUEUED, old, 0, 0]).is_err());
    let (id, va) = s.request(&mut d, 11, [OPEN_QUEUED, 0, 0, 0]).unwrap();
    let q = unsafe { rings::Queue::at(va) };
    let mut tail = 0;
    assert_eq!(q.post(&mut tail, &kick(1)), Ok(Post::Wake));
    assert_eq!(q.post(&mut tail, &kick(2)), Ok(Post::Pending));
    assert!(s.request(&mut d, 12, [FLUSH_QUEUED, id, 0, 0]).is_err());
    assert!(d.submissions.is_empty());
    s.request(&mut d, 11, [SUBMIT, id, 1, 0]).unwrap();
    s.dispatch_notifications(&mut d);
    assert_eq!(q.post(&mut tail, &kick(3)), Ok(Post::Wake));
    s.dispatch_notifications(&mut d);
    assert_eq!(q.post(&mut tail, &kick(4)), Ok(Post::Wake));
    s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
    let post = |seq| (id as u32, vec![190, 0, 1, 9, seq, 0], None);
    assert_eq!(d.submissions, [post(2), (id as u32, vec![], Some(0)), post(3), post(4)]);
    assert!(mock::release_if_owned(va, rings::BYTES));
    s.request(&mut d, 11, [CLOSE, old, 0, 0]).unwrap();
    release_controls(&[ctrl]);
}

#[test]
fn rejected_ring_notification_is_terminal_for_just_its_context() {
    let (mut s, mut d, old, ctrl) = setup();
    s.enable_ring_notifications();
    let (id, va) = s.request(&mut d, 11, [OPEN_QUEUED, 0, 0, 0]).unwrap();
    let q = unsafe { rings::Queue::at(va) };
    let mut tail = 0;
    assert_eq!(q.post(&mut tail, &kick(1)), Ok(Post::Wake));
    assert_eq!(q.post(&mut tail, &kick_on(2, 2)), Ok(Post::Wake));
    d.fail_submit = true;
    s.dispatch_notifications(&mut d);
    d.fail_submit = false;
    s.dispatch_notifications(&mut d);
    assert!(q.post(&mut tail, &kick(3)).is_err());
    assert!(s.request(&mut d, 11, [FLUSH_QUEUED, id, 0, 0]).is_err());
    assert!(s.request(&mut d, 11, [SUBMIT, id, 1, 0]).is_err());
    assert_eq!(d.submissions.len(), 1);
    s.request(&mut d, 11, [SUBMIT, old, 1, 0]).unwrap();
    s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
    assert!(mock::release_if_owned(va, rings::BYTES));
    s.request(&mut d, 11, [CLOSE, old, 0, 0]).unwrap();
    release_controls(&[ctrl]);
}

#[test]
fn ring_coalescing_stops_at_another_ring_or_a_claimed_entry() {
    let (_, va) = mock::shared(11, rings::BYTES).unwrap();
    let q = unsafe { rings::Queue::at(va) };
    let (mut head, mut tail) = (0, 0);
    q.initialize();
    assert_eq!(q.post(&mut tail, &kick(u32::MAX)), Ok(Post::Wake));
    assert_eq!(q.post(&mut tail, &kick(0)), Ok(Post::Pending));
    let mut other = kick(1);
    other[12] ^= 1;
    assert_eq!(q.post(&mut tail, &other), Ok(Post::Wake));
    assert_eq!(q.post(&mut tail, &kick(2)), Ok(Post::Wake));
    assert_eq!(q.post(&mut tail, &kick(3)), Ok(Post::Pending));
    let mut seen = Vec::new();
    q.drain(&mut head, |words| {
        seen.push((words[3], words[4]));
        if words[4] == 3 {
            // Publication after the consumer's acquire needs a new wake,
            // even while it is still reading the original command.
            assert_eq!(q.post(&mut tail, &kick(4)), Ok(Post::Wake));
            assert_eq!(q.post(&mut tail, &kick(5)), Ok(Post::Pending));
        }
        Ok(())
    }).unwrap();
    assert_eq!(seen, [(9, 0), (8, 1), (9, 3)]);
    q.drain(&mut head, |words| { assert_eq!(words[4], 5); Ok(()) }).unwrap();
    assert_eq!(head, tail);
    for _ in 0..2 {
        assert!(mock::release_if_owned(va, rings::BYTES));
    }
}

#[test]
fn racing_ring_publications_cover_every_tail_before_switching_rings() {
    use std::sync::atomic::{AtomicBool, Ordering};
    let (_, va) = mock::shared(11, rings::BYTES).unwrap();
    let q = unsafe { rings::Queue::at(va) };
    q.initialize();
    let done = AtomicBool::new(false);
    const BURST: u32 = 8;
    const COUNT: u32 = 2048;
    let (tail, seen) = std::thread::scope(|threads| {
        let consumer = threads.spawn(|| {
            let mut head = 0;
            let mut seen = Vec::new();
            loop {
                let last = done.load(Ordering::Acquire);
                q.drain(&mut head, |words| {
                    seen.push((words[2], words[4]));
                    Ok(())
                }).unwrap();
                if last { break; }
                std::thread::yield_now();
            }
            (head, seen)
        });
        let mut tail = 0;
        for seq in 0..COUNT {
            let cmd = kick_on(1 + seq / BURST, seq);
            while q.post(&mut tail, &cmd).unwrap() == Post::Inline {
                assert!(!consumer.is_finished());
                std::thread::yield_now();
            }
        }
        done.store(true, Ordering::Release);
        let (head, seen) = consumer.join().unwrap();
        assert_eq!(head, tail);
        (tail, seen)
    });
    assert_eq!(seen.len(), tail as usize);
    let mut next = 0;
    for (id, seq) in seen {
        assert!(seq >= next);
        assert_eq!(id, 1 + next / BURST);
        assert_eq!(id, 1 + seq / BURST);
        next = seq + 1;
    }
    assert_eq!(next, COUNT);
    for _ in 0..2 {
        assert!(mock::release_if_owned(va, rings::BYTES));
    }
}

// QUEUE_BLOB acknowledges acceptance. Only TAKE_BLOB publishes an ID.
#[test]
fn queued_blob_orders_prior_kicks_and_keeps_the_directory_until_taken() {
    let (mut s, mut d, old, _) = setup();
    d.blob_events = true;
    assert_eq!(s.request(&mut d, 11, [FEATURES, 0, 0, 0]).unwrap().0 & BLOB_EVENTS, 0);
    s.enable_ring_notifications();
    assert_ne!(s.request(&mut d, 11, [FEATURES, 0, 0, 0]).unwrap().0 & BLOB_EVENTS, 0);
    let (id, va) = s.request(&mut d, 11, [OPEN_QUEUED, 0, 0, 0]).unwrap();
    let start = [QUEUE_BLOB, id, 8, PAGE * 2 | MAPPABLE | SHAREABLE];
    let take = [TAKE_BLOB, id, 0, 0];
    let q = unsafe { rings::Queue::at(va) };
    assert_eq!(q.post(&mut 0, &kick(1)), Ok(Post::Wake));
    assert!(s.request(&mut d, 12, start).is_err());
    assert!(d.submissions.is_empty());
    assert_eq!(s.request(&mut d, 11, start), Ok((FIRST_EVENT, 0)));
    assert_eq!(d.submissions.len(), 1);
    assert_eq!(d.blobs, 0);
    assert!(s.request(&mut d, 12, take).is_err());
    assert_eq!(d.blobs, 0);
    s.dispatch_notifications(&mut d);
    s.dispatch_notifications(&mut d);
    assert_eq!((d.blobs, d.blob_wakes), (1, 1));
    for other in [start, [BLOB, id, 0, PAGE | MAPPABLE], [SUBMIT, id, 0, 4],
                  [ATTACH, old, id, 1], [UNREF, id, 1, 0], [TAKE_BLOB, id, 0, 1]] {
        assert!(s.request(&mut d, 11, other).is_err());
    }
    assert_eq!(s.request(&mut d, 11, take), Ok((1, 2)));
    assert!(s.request(&mut d, 11, take).is_err());
    let page = unsafe { &*(va as *const core::sync::atomic::AtomicU64).add(1) };
    assert_eq!(page.load(core::sync::atomic::Ordering::Acquire), 17 * PAGE as u64);
    s.request(&mut d, 11, [ATTACH, old, id, 1]).unwrap();
    assert!(s.request(&mut d, 11, [UNREF, id, 1, 0]).is_err());
    s.request(&mut d, 11, [CLOSE, old, 0, 0]).unwrap();
    s.request(&mut d, 11, [UNREF, id, 1, 0]).unwrap();
    s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
    assert!(s.idle());
}

#[test]
fn queued_blob_recovers_missed_kicks_and_refuses_unnegotiated_calls() {
    let (mut s, mut d, old, _) = setup();
    s.enable_ring_notifications();
    let (id, _) = s.request(&mut d, 11, [OPEN_QUEUED, 0, 0, 0]).unwrap();
    let start = [QUEUE_BLOB, id, 0, PAGE | MAPPABLE];
    let take = [TAKE_BLOB, id, 0, 0];
    assert!(s.request(&mut d, 11, start).is_err());
    d.blob_events = true;
    assert!(s.request(&mut d, 11, [QUEUE_BLOB, old, 0, PAGE | MAPPABLE]).is_err());
    assert!(s.request(&mut d, 11, [QUEUE_BLOB, id, 1, PAGE | SHAREABLE]).is_err());
    assert!(s.request(&mut d, 11, [QUEUE_BLOB, id, 1, 123]).is_err());
    d.no_listener = true;
    assert_eq!(s.request(&mut d, 11, start), Ok((0, 0)));
    assert!(s.request(&mut d, 11, take).is_err());
    d.no_listener = false;
    assert_eq!(s.request(&mut d, 11, start), Ok((FIRST_EVENT, 0)));
    assert_eq!(s.request(&mut d, 11, take), Ok((1, 1)));
    s.dispatch_notifications(&mut d);
    assert_eq!((d.blobs, d.blob_wakes), (1, 1));
    // A late notification can race a later request or a disappearing owner.
    assert_eq!(s.request(&mut d, 11, start), Ok((FIRST_EVENT, 0)));
    s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
    assert_eq!(d.closed, [id as u32]);
}

#[test]
fn queued_blob_reports_bad_loans_once_and_preserves_teardown() {
    let (mut s, mut d, _, _) = setup();
    s.enable_ring_notifications();
    d.blob_events = true;
    d.malformed = true;
    let (id, _) = s.request(&mut d, 11, [OPEN_QUEUED, 0, 0, 0]).unwrap();
    let start = [QUEUE_BLOB, id, 0, PAGE | MAPPABLE];
    assert_eq!(s.request(&mut d, 11, start), Ok((FIRST_EVENT, 0)));
    s.dispatch_notifications(&mut d);
    assert_eq!(d.blob_wakes, 1);
    assert!(s.request(&mut d, 11, [TAKE_BLOB, id, 0, 0]).is_err());
    assert!(s.request(&mut d, 11, start).is_err());
    assert!(s.request(&mut d, 11, [UNREF, id, 1, 0]).is_err());
    assert_eq!(d.blobs, 1);
    s.request(&mut d, 11, [CLOSE, id, 0, 0]).unwrap();
    assert_eq!(d.closed, [id as u32]);
}
