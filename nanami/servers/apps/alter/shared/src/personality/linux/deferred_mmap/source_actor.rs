//! The mapper and source builder stay in Alter. The native actor can only
//! issue positioned reads through the provider's delegated channel.
use super::*;
use crate::common::read_worker::{self, Mailbox, Queue, ReadJob};
use crate::state::ReplyAction;
use nanami_client::vfs::{vfs_read_channel_accept, ReadChannel};
use nanami_runtime::{
    ipc, RequestError, OS_RESPONSE_FATAL, OS_RESPONSE_INVALID_ARGUMENT, OS_RESPONSE_OK,
    OS_RESPONSE_PERMISSION_DENIED,
};

const WAKE_SLOT: Word = 35;
const CONTROL_BYTES: Word = LINUX_PAGE_SIZE;
const MAILBOX_VERSION: Word = 2;
const _: () = assert!(read_worker::WINDOW_BYTES == 2 * PIECE);

pub(super) struct State {
    owner: Word,
    service_port: Word,
    pid: Word,
    port: Word,
    mailbox: Word,
    view: Word,
    failed: bool,
    queue: Queue,
    active: Option<Job>,
    // A controller has at most one actor and therefore at most one pin
    // retained after a failure without a provider fence.
    uncertain_pin: Option<LinuxFile>,
}

impl State {
    pub(super) fn new() -> Self {
        Self {
            owner: 0,
            service_port: 0,
            pid: 0,
            port: 0,
            mailbox: 0,
            view: 0,
            failed: false,
            queue: Queue::new(),
            active: None,
            uncertain_pin: None,
        }
    }

    pub(super) fn set_owner(&mut self, pid: Word, service_port: Word) {
        self.owner = pid;
        self.service_port = service_port;
    }

    pub(super) fn available(&self) -> bool {
        (cfg!(test) || option_env!("NANAMI_MMAP_READ_ACTOR") == Some("1"))
            && self.owner != 0 && self.service_port != 0 && !self.failed
    }

    pub(super) fn has_pending(&self) -> bool {
        debug_assert!(self.failed || self.active.is_some() == self.queue.pending().is_some());
        self.active.is_some()
    }
}

pub(super) fn start(runtime: &mut Runtime) -> bool {
    let state = &mut runtime.deferred_mmap.source_reader;
    if !state.available() {
        return false;
    }
    if state.pid != 0 {
        return true;
    }
    let result = (|| {
        let (port, provider) = runtime
            .rooted_channel
            .endpoint(runtime.posix_port)
            .ok_or(RequestError::Unsupported)?;
        let pid = read_worker::spawn(state.owner, provider)?;
        if pid == 0 {
            return Err(RequestError::Protocol);
        }
        Ok((pid, port))
    })();
    match result {
        Ok((pid, port)) => {
            state.pid = pid;
            state.port = port;
        }
        Err::<_, RequestError>(_) => state.failed = true,
    }
    state.pid != 0
}

pub(super) fn submit(runtime: &mut Runtime, job: Job, notify: bool) -> Result<(), Job> {
    let state = &mut runtime.deferred_mmap.source_reader;
    let grant = job.file.posix_read_grant();
    if state.pid == 0 || state.failed || grant == 0 {
        return Err(job);
    }
    let source = runtime.deferred_mmap.sources[job.source.unwrap()]
        .as_ref()
        .unwrap();
    let SourceState::Filling(builder) = &source.state else {
        return Err(job);
    };
    let Ok(Some(piece)) = builder.plan(PIECE) else {
        return Err(job);
    };
    if state.mailbox == 0 {
        // HELLO (or the active-work watchdog) will wake the FIFO worker.
        runtime.deferred_mmap.jobs.push_front(job);
        return Ok(());
    }
    let read = ReadJob {
        grant,
        offset: piece.offset(),
        bytes: piece.bytes(),
        identity: job.identity,
        window_offset: 0,
    };
    let Ok(sequence) = state.queue.begin(read, read_worker::WINDOW_BYTES) else {
        return Err(job);
    };
    state.active = Some(job);
    let mut result = unsafe { (&mut *(state.mailbox as *mut Mailbox)).publish(sequence, read) };
    if result.is_ok() && notify {
        result = ipc::notification_notify(ipc::process_slot_descriptor(WAKE_SLOT));
    }
    if result.is_err() {
        disable(runtime);
        wake_fifo(runtime);
    }
    #[cfg(not(test))]
    if option_env!("NANAMI_MMAP_READ_ACTOR_TRACE") == Some("1") {
        nanami_runtime::println!(
            "[loader.read-actor] submit sequence={} offset={} bytes={} success={}",
            sequence,
            read.offset,
            read.bytes,
            result.is_ok()
        );
    }
    Ok(())
}

pub(super) fn request(runtime: &mut Runtime, request: ipc::ServiceRequest) -> Option<ReplyAction> {
    if !matches!(request.code, read_worker::HELLO | read_worker::DONE) {
        return None;
    }
    let state = &mut runtime.deferred_mmap.source_reader;
    if request.identifier == 0 || request.identifier != state.pid {
        return Some(ReplyAction::Reply(OS_RESPONSE_PERMISSION_DENIED, 0, 0));
    }
    if state.failed {
        return Some(ReplyAction::Reply(OS_RESPONSE_FATAL, 0, 0));
    }
    if request.code == read_worker::HELLO {
        let result = accept(state, request);
        if result.is_err() {
            disable(runtime);
        }
        wake_fifo(runtime);
        return Some(match result {
            Ok(peer) => ReplyAction::Reply(OS_RESPONSE_OK, peer, MAILBOX_VERSION),
            Err(_) => ReplyAction::Reply(OS_RESPONSE_INVALID_ARGUMENT, 0, 0),
        });
    }

    let completion = state
        .queue
        .complete(request.arg0, request.arg1, request.arg2, request.arg3);
    if completion.is_err() || state.active.is_none() {
        disable(runtime);
        wake_fifo(runtime);
        return Some(ReplyAction::Reply(OS_RESPONSE_FATAL, 0, 0));
    }
    let job = state.active.take().unwrap();
    let view = state.view;
    let completion = completion.unwrap();
    #[cfg(not(test))]
    if option_env!("NANAMI_MMAP_READ_ACTOR_TRACE") == Some("1") {
        nanami_runtime::println!(
            "[loader.read-actor] complete sequence={} bytes={} status={}",
            request.arg0,
            request.arg2,
            request.arg1
        );
    }
    if !alive(runtime, &job) {
        // A provider reply arrived even though the submitting task exited.
        // Only now can the extent and its file pin be retired.
        finish(runtime, job, Err(EIO));
    } else {
        let job = match completion {
            Ok(read) => match pipeline_next(runtime, job, read) {
                Ok(reply) => return Some(reply),
                Err(job) => job,
            },
            Err(_) => job,
        };
        advance_source_job(runtime, job, |builder, runtime| {
            let read = completion.map_err(|_| EIO)?;
            publish_piece(runtime, builder, read, view)
        });
    }
    // The actor is still in DONE, so its reply can deliver the next
    // descriptor without an additional FIFO call or notification. A legacy
    // continuation at the queue head still runs through its ordinary path.
    if runtime
        .deferred_mmap
        .jobs
        .front()
        .is_some_and(|job| job.source.is_some() && alive(runtime, job))
    {
        let next = runtime.deferred_mmap.jobs.pop_front().unwrap();
        match submit(runtime, next, false) {
            Ok(()) if runtime.deferred_mmap.source_reader.has_pending() => {
                return Some(ReplyAction::Reply(OS_RESPONSE_OK, 1, 0));
            }
            Ok(()) => return Some(ReplyAction::Reply(OS_RESPONSE_FATAL, 0, 0)),
            Err(job) => runtime.deferred_mmap.jobs.push_front(job),
        }
    }
    wake_fifo(runtime);
    Some(ReplyAction::Reply(OS_RESPONSE_OK, 0, 0))
}

fn publish_piece(
    runtime: &mut Runtime,
    builder: &mut crate::loader::SourceBuilder,
    read: ReadJob,
    view: Word,
) -> Result<bool, i32> {
    let piece = builder
        .plan(read.bytes)
        .map_err(super::super::map_load_error)?
        .filter(|piece| piece.offset() == read.offset && piece.bytes() == read.bytes)
        .ok_or(EIO)?;
    let source = view.checked_add(read.window_offset).ok_or(EIO)?;
    mmap_stage!(runtime, SourceFill, unsafe {
        builder.accept_window(runtime, piece, source, read.bytes)
    })
    .map_err(super::super::map_load_error)
}

fn pipeline_next(runtime: &mut Runtime, job: Job, completed: ReadJob) -> Result<ReplyAction, Job> {
    let index = job.source.unwrap();
    let offset = completed.offset + completed.bytes;
    if offset >= job.size || !runtime.deferred_mmap.jobs.is_empty()
        || !matches!(runtime.deferred_mmap.sources[index].as_ref().unwrap().state, SourceState::Filling(_))
    {
        return Err(job);
    }
    let next = ReadJob {
        offset,
        bytes: (job.size - offset).min(PIECE),
        window_offset: PIECE - completed.window_offset,
        ..completed
    };
    let state = &mut runtime.deferred_mmap.source_reader;
    let Ok(sequence) = state.queue.begin(next, read_worker::WINDOW_BYTES) else {
        return Err(job);
    };
    state.active = Some(job);
    let published = unsafe { (&mut *(state.mailbox as *mut Mailbox)).publish(sequence, next) };
    if published.is_err() {
        disable(runtime);
        wake_fifo(runtime);
        return Ok(ReplyAction::Reply(OS_RESPONSE_FATAL, 0, 0));
    }
    let view = state.view;
    // The actor is blocked on DONE until this reply. Its next read can only
    // write the other half of the window, while this controller copies out
    // the matching completion. Keep the file pin until the next fence even
    // if the current source publication fails.
    if ipc::service_reply(state.service_port, OS_RESPONSE_OK, 1, 0).is_err() {
        disable(runtime);
        wake_fifo(runtime);
        return Ok(ReplyAction::DropReply);
    }
    #[cfg(not(test))]
    if option_env!("NANAMI_MMAP_READ_ACTOR_TRACE") == Some("1") {
        nanami_runtime::println!(
            "[loader.read-actor] submit sequence={} offset={} bytes={} window_offset={} success=true",
            sequence, next.offset, next.bytes, next.window_offset,
        );
    }
    let mut sources = core::mem::take(&mut runtime.deferred_mmap.sources);
    let fill = sources[index].as_mut().unwrap();
    let _ = fill.advance_with(runtime, |builder, runtime| publish_piece(runtime, builder, completed, view));
    runtime.deferred_mmap.sources = sources;
    Ok(ReplyAction::DropReply)
}

fn accept(state: &mut State, request: ipc::ServiceRequest) -> Result<Word, RequestError> {
    if state.mailbox != 0
        || request.arg1 != read_worker::WINDOW_BYTES
        || request.arg2 != read_worker::WAKE_SLOT
        || request.arg3 != 0
    {
        return Err(RequestError::InvalidArgument);
    }
    let channel =
        ReadChannel::from_wire(request.arg0, request.arg1).ok_or(RequestError::Protocol)?;
    state.view = vfs_read_channel_accept(state.port, channel)?;
    let (local, peer) = nanami_runtime::request_shared_memory(state.pid, CONTROL_BYTES)?;
    if [local, peer].into_iter().any(|address| {
        address == 0
            || address & (CONTROL_BYTES - 1) != 0
            || address.checked_add(CONTROL_BYTES).is_none()
    }) {
        return Err(RequestError::Protocol);
    }
    unsafe {
        (local as *mut Mailbox).write(Mailbox::new());
    }
    state.mailbox = local;
    nanami_runtime::request_notification_port_copy(
        state.pid,
        read_worker::WAKE_SLOT,
        WAKE_SLOT,
        1,
    )?;
    Ok(peer)
}

pub(super) fn check_health(runtime: &mut Runtime) {
    let state = &runtime.deferred_mmap.source_reader;
    if state.pid != 0
        && !state.failed
        && !matches!(
            nanami_runtime::request_process_status(state.pid),
            Ok((false, _))
        )
    {
        disable(runtime);
        wake_fifo(runtime);
    }
}

pub(super) fn disable(runtime: &mut Runtime) {
    let state = &mut runtime.deferred_mmap.source_reader;
    state.failed = true;
    state.queue.quarantine();
    if let Some(job) = state.active.take() {
        // The provider may still write to its window. Leave the view, token
        // and file pin intact; actor death and a failed notify are not fences.
        state.uncertain_pin = Some(job.file);
        let fill = runtime.deferred_mmap.sources[job.source.unwrap()]
            .as_mut()
            .unwrap();
        fill.state = SourceState::Failed {
            owner: fill.owner(),
            errno: EIO,
        };
        finish_with_pin(runtime, job, Err(EIO), false);
    }
}

fn wake_fifo(runtime: &mut Runtime) {
    if !runtime.deferred_mmap.has_work() {
        runtime.deferred_mmap.deadline = None;
        let _ = arm_clock_timer(runtime);
    } else if !runtime.deferred_mmap.disabled
        && runtime.deferred_mmap.ready
        && ipc::notification_notify(ipc::process_slot_descriptor(super::WAKE_SLOT)).is_err()
    {
        fail_worker(runtime);
    }
}
