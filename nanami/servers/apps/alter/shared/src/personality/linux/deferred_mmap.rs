//! Yield large, uncached private file population between ordinary FIFO IPC
//! requests. Only the mapper is parked; no VM peer is suspended across dispatch.
use alloc::collections::VecDeque;
use super::*;
include!("mmap_scope_macros.rs");

#[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
#[path = "deferred_mmap/source_actor.rs"]
mod source_actor;

pub const HELLO: Word = 0xb1f0;
pub const WORK: Word = 0xb1f1;
const WAKE_SLOT: Word = 34; // 20..33 are services; managed PCB slots start at 40.
const PIECE: Word = 2 * 1024 * 1024;
// Amortize worker setup across multiple reads. Smaller mappings stay on
// the ordinary mmap path, as do partial mappings below the yield threshold.
const PIPELINE_MIN: Word = 8 * PIECE;
// Retaining more old snapshots must not turn an uncached file population
// back into one long, blocking event-loop dispatch.
const SYNCHRONOUS_LIMIT: Word = crate::common::image_cache::MAX_MAPPING_BYTES;

pub struct Controller {
    jobs: VecDeque<Job>,
    // Stable indices, not pointers into a reallocating vector. One source per
    // in-flight content identity, with references held only by accepted jobs.
    sources: alloc::vec::Vec<Option<SourceFill>>,
    // A failed release may already have recycled the native VA. Remember the
    // exact owners, never retry them, and never reuse them as cache entries.
    uncertain_sources: alloc::vec::Vec<(Word, Word)>,
    worker: Word,
    ready: bool,
    disabled: bool,
    health_skip: u8,
    pub(super) deadline: Option<Word>,
    #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
    source_reader: source_actor::State,
}
impl Controller {
    pub fn new() -> Self {
        Self {
            jobs: VecDeque::new(), sources: alloc::vec::Vec::new(), uncertain_sources: alloc::vec::Vec::new(),
            worker: 0, ready: false, disabled: false, health_skip: 0, deadline: None,
            #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
            source_reader: source_actor::State::new(),
        }
    }

    fn can_pipeline(&self) -> bool {
        #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
        { self.source_reader.available() }
        #[cfg(not(any(test, all(target_os = "none", target_arch = "x86_64"))))]
        { false }
    }

    fn has_work(&self) -> bool {
        #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
        if self.source_reader.has_pending() { return true; }
        !self.jobs.is_empty()
    }
}

#[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
pub fn set_read_actor_owner(runtime: &mut Runtime, pid: Word, service_port: Word) {
    runtime.deferred_mmap.source_reader.set_owner(pid, service_port);
}
struct Job {
    source: Option<usize>,
    views: Option<super::guest_views::BeforeMmap>,
    pid: Word,
    pcb: Word,
    group: Word,
    context: LinuxSyscallContext,
    file: LinuxFile,
    identity: Word,
    size: Word,
    base: Word,
    mapped: Word,
    bytes: Word,
    done: Word,
    offset: Word,
    prot: Word,
}
// A queued request carries only control data, never the source's cold ELF
// tables. Keep this bound relative to the real per-architecture context.
const _: () = assert!(core::mem::size_of::<Job>() <= core::mem::size_of::<LinuxSyscallContext>()
    + core::mem::size_of::<LinuxFile>() + 20 * core::mem::size_of::<Word>());

enum SourceState {
    Filling(crate::loader::SourceBuilder),
    Ready(crate::loader::CompletedSource),
    Failed { owner: Option<(Word, Word)>, errno: i32 },
    Retained,
}
struct SourceFill {
    identity: Word,
    size: Word,
    users: usize,
    state: SourceState,
}
enum SourcePlan {
    Shared(usize),
    New { index: usize, builder: crate::loader::SourceBuilder },
}

impl SourceFill {
    fn advance_with(
        &mut self,
        runtime: &mut Runtime,
        fill: impl FnOnce(&mut crate::loader::SourceBuilder, &mut Runtime) -> Result<bool, i32>,
    ) -> Result<bool, i32> {
        let builder = match &mut self.state {
            SourceState::Filling(builder) => builder,
            SourceState::Ready(_) => return Ok(true),
            SourceState::Failed { errno, .. } => return Err(*errno),
            SourceState::Retained => unreachable!("retained source has no pending users"),
        };
        let result = fill(builder, runtime);
        match result {
            Ok(false) => Ok(false),
            Ok(true) => match mmap_stage!(runtime, SourceFinish, builder.completed()).map_err(super::map_load_error) {
                Ok(source) => { self.state = SourceState::Ready(source); Ok(true) }
                Err(errno) => {
                    self.state = SourceState::Failed { owner: builder.owner(), errno };
                    Err(errno)
                }
            },
            Err(errno) => {
                self.state = SourceState::Failed { owner: builder.owner(), errno };
                Err(errno)
            }
        }
    }

    fn owner(&self) -> Option<(Word, Word)> {
        match &self.state {
            SourceState::Filling(builder) => builder.owner(),
            SourceState::Ready(source) => Some(source.owner()),
            SourceState::Failed { owner, .. } => *owner,
            SourceState::Retained => None,
        }
    }
}

/// Pure selection / fallible metadata reservation. No source RAM or user
/// reference exists until the syscall is accepted below. IPC is synchronous;
/// no other Alter dispatch can change these indices before attach_source.
fn plan_source(runtime: &mut Runtime, identity: Word, size: Word, capacity: Word) -> Option<SourcePlan> {
    if option_env!("NANAMI_COALESCE_FILE_SOURCES") != Some("0") {
        if let Some(index) = runtime.deferred_mmap.sources.iter().position(|entry|
            entry.as_ref().is_some_and(|fill| fill.identity == identity && fill.size == size
                && !matches!(fill.state, SourceState::Failed { .. } | SourceState::Retained))) {
            return Some(SourcePlan::Shared(index));
        }
    }
    let index = runtime.deferred_mmap.sources.iter().position(Option::is_none)
        .unwrap_or(runtime.deferred_mmap.sources.len());
    if index == runtime.deferred_mmap.sources.len()
        && runtime.deferred_mmap.sources.try_reserve(1).is_err() { return None; }
    let builder = crate::loader::SourceBuilder::new(size, capacity, None).ok()?;
    Some(SourcePlan::New { index, builder })
}

fn attach_source(runtime: &mut Runtime, plan: SourcePlan, identity: Word, size: Word) -> usize {
    match plan {
        SourcePlan::Shared(index) => {
            runtime.deferred_mmap.sources[index].as_mut().unwrap().users += 1;
            index
        }
        SourcePlan::New { index, builder } => {
            let fill = Some(SourceFill { identity, size, users: 1, state: SourceState::Filling(builder) });
            if index == runtime.deferred_mmap.sources.len() {
                runtime.deferred_mmap.sources.push(fill);
            } else {
                debug_assert!(runtime.deferred_mmap.sources[index].is_none());
                runtime.deferred_mmap.sources[index] = fill;
            }
            index
        }
    }
}

/// None preserves the ordinary mmap path, including all its validation/errors.
/// Every optional allocation and helper startup precedes VMA mutation.
pub(super) fn start(runtime: &mut Runtime, pid: Word, context: LinuxSyscallContext)
    -> Option<Result<(), i32>>
{
    let [addr, len, prot, flags, fd, offset] = context.args;
    let pipeline_only = len <= SYNCHRONOUS_LIMIT;
    if runtime.deferred_mmap.disabled || addr != 0
        || pipeline_only && (len < PIPELINE_MIN || offset != 0 || !runtime.deferred_mmap.can_pipeline())
        || flags & (LINUX_MAP_ANONYMOUS | LINUX_MAP_FIXED) != 0 || flags & 3 != 2
        || !matches!(prot, LINUX_PROT_READ | 5)
        || offset & (LINUX_PAGE_SIZE - 1) != 0 || offset > isize::MAX as Word
    {
        return None;
    }
    let file = runtime.linux_file(pid, fd)?;
    if file.kind != LinuxFileKind::Posix || file.resource & LINUX_O_ACCMODE == LINUX_O_WRONLY
        || pipeline_only && file.posix_read_grant() == 0
    {
        return None;
    }
    let (identity, size, kind, _, _) = mmap_stage!(runtime, FileStat, runtime.with_file_reader(file, |r|
        r.file_reader.fstat(r.posix_port, file.posix_fd, posix::POSIX_STAT_INCLUDE_VERSION))).ok()?;
    if kind != posix::POSIX_FILE_TYPE_REGULAR
        || size < PIPELINE_MIN || !pipeline_only && size <= SYNCHRONOUS_LIMIT
    {
        return None;
    }
    // Hits use the ordinary immutable alias path without starting a worker or
    // reading the file again. This probe must not promote the LRU twice.
    if runtime.image_cache.contains(identity, size) { return None; }
    let mapped = len.checked_add(LINUX_PAGE_SIZE - 1)? & !(LINUX_PAGE_SIZE - 1);
    let source = if offset == 0 && mapped >= size && identity >> 32 != 0
        && runtime.deferred_mmap.uncertain_sources.is_empty()
        && size <= crate::common::image_cache::MAX_RETAINED_BYTES
        && runtime.posix_image_read_buffer_size() != 0
        && crate::loader::continuation_sources_supported().ok()?
    {
        let capacity = size.checked_add(LINUX_PAGE_SIZE - 1)? & !(LINUX_PAGE_SIZE - 1);
        Some(plan_source(runtime, identity, size, capacity)?)
    } else { None };
    if pipeline_only && source.is_none() { return None; }
    // A private guest-RAM fill reserves a VMA up front, so it remains limited
    // to one parked VM user. A source fill owns NO guest VMA until completion;
    // CLONE_VM peers can run, mmap, fork and exec between its pieces safely.
    if source.is_none()
        && runtime.vm_member_indices(pid).filter(|&i| !runtime.managed[i].exited).count() != 1 { return None; }
    // try_reserve is an optimization failure, not an application memory limit.
    if runtime.deferred_mmap.jobs.try_reserve(1).is_err() {
        return None;
    }
    // Reserve a failure-owner slot for every accepted source before its first
    // RPC. Error cleanup must not allocate when the system is under pressure.
    if source.is_some() && runtime.deferred_mmap.uncertain_sources
        .try_reserve(runtime.deferred_mmap.jobs.len().checked_add(1)?).is_err() { return None; }
    if runtime.deferred_mmap.worker == 0 {
        match crate::common::continuation_worker::spawn("alter-linux", HELLO, WORK) {
            Ok(pid) => runtime.deferred_mmap.worker = pid,
            Err(_) => { runtime.deferred_mmap.disabled = true; return None; }
        }
    }
    if refresh_clock(runtime).is_err() || runtime.monotonic_tick_hz == 0 {
        return None;
    }
    let file = match descriptors::duplicate_linux_file(runtime, file) {
        Ok(file) => file,
        // mmap on an already-open FD must not acquire a new FD-table limit
        // merely because this optional path pins a descriptor across dispatch.
        Err(_) => return None,
    };
    #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
    if source.is_some() {
        let ready = file.posix_read_grant() != 0 && source_actor::start(runtime);
        if pipeline_only && !ready {
            // No descriptor was published and no guest mapping was reserved.
            descriptors::release_file_description(runtime, file);
            return None;
        }
    }
    let result = (|| {
        let (pcb, group) = runtime.managed_process(pid).map(|p| (p.pcb, p.vm_group)).ok_or(ESRCH)?;
        let (views, base) = if source.is_some() { (None, 0) } else {
            let views = super::guest_views::BeforeMmap::capture(runtime, pid);
            let (base, _) = vm::reserve_none_mapping(runtime, pid, mapped, false)?;
            if !runtime.can_protect_mapping(pid, base, mapped) {
                let _ = vm::sys_munmap(runtime, pid, base, mapped);
                return Err(ENOMEM);
            }
            (views, base)
        };
        runtime.managed_process_mut(pid).ok_or(ESRCH)?.mmap_waiting = true;
        let source = source.map(|plan| attach_source(runtime, plan, identity, size));
        #[cfg(target_os = "none")]
        if option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("1")
            || option_env!("NANAMI_MAPPING_CACHE_DIAG") == Some("all") {
            nanami_runtime::println!("[loader.continuation] pid={} identity={:#x} size={} source={} shared={}",
                pid, identity, size, source.is_some(), source.is_some_and(|index|
                    runtime.deferred_mmap.sources[index].as_ref().unwrap().users > 1));
        }
        runtime.deferred_mmap.jobs.push_back(Job {
            source, views, pid, pcb, group, context, file, identity, size, base, mapped,
            bytes: mapped.min(size.saturating_sub(offset)), done: 0, offset, prot,
        });
        if runtime.deferred_mmap.deadline.is_none() {
            runtime.deferred_mmap.deadline = Some(runtime.monotonic_ticks.saturating_add(
                runtime.monotonic_tick_hz.saturating_mul(5)));
            // start already refreshed the clock; do not repeat that RPC at
            // the end of this same dispatch event.
            runtime.deferred_mmap.health_skip = 63;
        }
        if let Err(errno) = arm_clock_timer(runtime) {
            let job = runtime.deferred_mmap.jobs.pop_back().unwrap();
            rollback(runtime, &job);
            release_source(runtime, &job);
            return Err(errno);
        }
        if runtime.deferred_mmap.ready {
            if let Err(error) = nanami_runtime::ipc::notification_notify(
                nanami_runtime::ipc::process_slot_descriptor(WAKE_SLOT))
            {
                let job = runtime.deferred_mmap.jobs.pop_back().unwrap();
                rollback(runtime, &job);
                release_source(runtime, &job);
                return Err(map_request_error(error));
            }
        }
        Ok(())
    })();
    if result.is_err() {
        descriptors::release_file_description(runtime, file);
        if !runtime.deferred_mmap.has_work() {
            runtime.deferred_mmap.deadline = None;
            let _ = arm_clock_timer(runtime);
        }
    }
    Some(result)
}

fn alive(runtime: &Runtime, job: &Job) -> bool {
    runtime.managed_process(job.pid).is_some_and(|p|
        !p.exited && p.pcb == job.pcb && p.vm_group == job.group && p.mmap_waiting)
}

fn rollback(runtime: &mut Runtime, job: &Job) {
    if alive(runtime, job) {
        if job.base != 0 { let _ = vm::sys_munmap(runtime, job.pid, job.base, job.mapped); }
        runtime.managed_process_mut(job.pid).unwrap().mmap_waiting = false;
    }
}

fn release_source(runtime: &mut Runtime, job: &Job) {
    let Some(index) = job.source else { return; };
    let fill = runtime.deferred_mmap.sources[index].as_mut().unwrap();
    debug_assert!(fill.users != 0);
    fill.users -= 1;
    if fill.users != 0 { return; }
    let fill = runtime.deferred_mmap.sources[index].take().unwrap();
    if let Some(owner) = fill.owner() {
        if nanami_runtime::request_mapping_release(owner.0, owner.1).is_err() {
            runtime.deferred_mmap.uncertain_sources.push(owner);
            // Stop admitting more source owners after an uncertain release.
            // Already accepted jobs still drain; ordinary mapping remains live.
            #[cfg(target_os = "none")]
            nanami_runtime::println!("[loader] source retirement uncertain va={:#x} bytes={}; not retried, new source fills disabled", owner.0, owner.1);
        }
    }
}

fn finish(runtime: &mut Runtime, job: Job, result: Result<Word, i32>) {
    finish_with_pin(runtime, job, result, true);
}

fn finish_with_pin(runtime: &mut Runtime, mut job: Job, result: Result<Word, i32>, release_pin: bool) {
    mmap_stage!(runtime, SourceFinish, {
    // Never dereference a reaped task's MappingTable or resume a reused slot.
    if alive(runtime, &job) {
        if result.is_err() {
            rollback(runtime, &job);
        } else {
            // Admission proved one VM user, and its original fault stayed
            // parked throughout this range-confined mutation. Rebase only
            // exact old-generation leases outside the completed mapping.
            if let Some(before) = job.views.take() {
                before.completed(runtime, job.pid, job.base, job.mapped);
            }
            runtime.managed_process_mut(job.pid).unwrap().mmap_waiting = false;
        }
        let value = result_to_linux_return(result);
        record_syscall_result(runtime, job.pid, job.context.number, value);
        trace_syscall_action(runtime, job.pid, job.context, EmulationAction::Return(value));
        if crate::process::write_personality_syscall_return(
            job.pcb, job.context, value, crate::state::OsPersonality::Linux).is_err()
            || a9n_abi::arch::process_control_block::resume(job.pcb).is_err()
        {
            let _ = nanami_runtime::request_process_kill(job.pid, 11);
        }
    }
    release_source(runtime, &job);
    if release_pin {
        descriptors::release_file_description(runtime, job.file);
    }
    });
}

// Both the synchronous and provider-window paths publish through the same
// source state machine, final identity check, and guest mapping transaction.
fn advance_source_job(
    runtime: &mut Runtime,
    job: Job,
    advance: impl FnOnce(&mut crate::loader::SourceBuilder, &mut Runtime) -> Result<bool, i32>,
) {
    let index = job.source.unwrap();
    let mut sources = core::mem::take(&mut runtime.deferred_mmap.sources);
    let fill = sources[index].as_mut().unwrap();
    let result = (|| {
        if !fill.advance_with(runtime, advance)? { return Ok(None); }
        let current = mmap_stage!(runtime, FileStat, runtime.with_file_reader(job.file, |r|
            r.file_reader.fstat(r.posix_port, job.file.posix_fd, posix::POSIX_STAT_INCLUDE_VERSION)))
            .map_err(map_request_error)?;
        if current.0 != job.identity || current.1 != job.size
            || current.2 != posix::POSIX_FILE_TYPE_REGULAR { return Err(EIO); }
        let SourceState::Ready(source) = &fill.state else { unreachable!(); };
        let base = vm::map_completed_source(runtime, job.pid, job.mapped, job.prot, job.identity, source)?;
        if fill.users == 1 && mmap_stage!(runtime, FileBookkeeping,
            crate::loader::retain_completed_source(runtime, job.identity, source)) {
            fill.state = SourceState::Retained;
        }
        Ok(Some(base))
    })();
    runtime.deferred_mmap.sources = sources;
    match result {
        Err(errno) => finish(runtime, job, Err(errno)),
        Ok(None) => runtime.deferred_mmap.jobs.push_back(job),
        Ok(Some(base)) => finish(runtime, job, Ok(base)),
    }
}

pub fn request(runtime: &mut Runtime, request: nanami_runtime::ipc::ServiceRequest)
    -> Option<crate::state::ReplyAction>
{
    use crate::state::ReplyAction;
    #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
    if let Some(reply) = source_actor::request(runtime, request) {
        return Some(reply);
    }
    if !matches!(request.code, HELLO | WORK) {
        return None;
    }
    if request.identifier != runtime.deferred_mmap.worker || request.identifier == 0 {
        return Some(ReplyAction::Reply(nanami_runtime::OS_RESPONSE_PERMISSION_DENIED, 0, 0));
    }
    if request.code == HELLO {
        if runtime.deferred_mmap.ready || request.arg0 != crate::common::continuation_worker::WAKE_SLOT {
            return Some(ReplyAction::Reply(nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT, 0, 0));
        }
        let result = nanami_runtime::request_notification_port_copy(
            request.identifier, request.arg0, WAKE_SLOT, 1).and_then(|()|
            nanami_runtime::ipc::notification_notify(nanami_runtime::ipc::process_slot_descriptor(WAKE_SLOT)));
        if result.is_err() {
            fail_worker(runtime);
            // fail_worker killed/reaped this native Call's sender. Replying to
            // its dead reply capability would terminate Root's receive loop.
            return Some(ReplyAction::DropReply);
        }
        runtime.deferred_mmap.ready = true;
        return Some(ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, 0, 0));
    }
    if !runtime.deferred_mmap.ready || runtime.deferred_mmap.disabled {
        return Some(ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, 0, 1));
    }
    #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
    if runtime.deferred_mmap.source_reader.has_pending() {
        return Some(ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, 0, 0));
    }
    if let Some(mut job) = runtime.deferred_mmap.jobs.pop_front() {
        if !alive(runtime, &job) {
            release_source(runtime, &job);
            descriptors::release_file_description(runtime, job.file);
        } else if job.source.is_some() {
            #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
            {
                job = match source_actor::submit(runtime, job, true) {
                    Ok(()) => return Some(ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK, 0, 0)),
                    Err(job) => job,
                };
            }
            let file = job.file;
            advance_source_job(runtime, job, |builder, runtime| {
                mmap_stage!(runtime, SourceFill,
                    runtime.with_file_reader(file, |r| builder.advance(r, file.posix_fd, PIECE)))
                    .map_err(super::map_load_error)
            });
        } else {
            let piece = (job.mapped - job.done).min(PIECE);
            let result = mmap_stage!(runtime, FileStream, runtime.with_file_reader(job.file, |r|
                file_mapping::initialize_piece(r, job.pid, job.base + job.done, piece,
                    job.file, job.offset + job.done, piece.min(job.bytes.saturating_sub(job.done)), job.prot)));
            match result {
                Err(errno) => finish(runtime, job, Err(errno)),
                Ok(()) => {
                    job.done += piece;
                    if job.done == job.mapped {
                        let result = if runtime.protect_mapping(job.pid, job.base, job.mapped, job.prot) {
                            file_remap::remember_copy(runtime, job.pid, job.identity, job.size,
                                job.base, job.mapped, job.offset, job.prot);
                            Ok(job.base)
                        } else { Err(ENOMEM) };
                        finish(runtime, job, result);
                    } else {
                        // Capacity was reserved before accepting the syscall;
                        // moving this small job never copies file payloads.
                        runtime.deferred_mmap.jobs.push_back(job);
                    }
                }
            }
        }
    }
    if !runtime.deferred_mmap.has_work() {
        runtime.deferred_mmap.deadline = None;
        let _ = arm_clock_timer(runtime);
    }
    Some(ReplyAction::Reply(nanami_runtime::OS_RESPONSE_OK,
        Word::from(!runtime.deferred_mmap.jobs.is_empty()), 0))
}

fn fail_worker(runtime: &mut Runtime) {
    runtime.deferred_mmap.disabled = true;
    runtime.deferred_mmap.deadline = None;
    #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
    source_actor::disable(runtime);
    while let Some(job) = runtime.deferred_mmap.jobs.pop_front() {
        finish(runtime, job, Err(EIO));
    }
    let pid = runtime.deferred_mmap.worker;
    if pid != 0 {
        let _ = nanami_runtime::request_process_kill(pid, 15);
        let _ = nanami_runtime::request_process_reap(pid);
    }
}

/// An active-job one-shot health check, not an idle polling loop. A crashed
/// helper must never leave an accepted guest syscall parked indefinitely.
pub(super) fn watchdog(runtime: &mut Runtime) {
    if runtime.deferred_mmap.deadline.is_none_or(|d| d > runtime.monotonic_ticks) {
        return;
    }
    #[cfg(any(test, all(target_os = "none", target_arch = "x86_64")))]
    source_actor::check_health(runtime);
    if !runtime.deferred_mmap.has_work() {
        runtime.deferred_mmap.deadline = None;
        return;
    }
    match nanami_runtime::request_process_status(runtime.deferred_mmap.worker) {
        Ok((false, _)) => {
            runtime.deferred_mmap.deadline = Some(runtime.monotonic_ticks.saturating_add(
                runtime.monotonic_tick_hz.saturating_mul(5)));
            runtime.deferred_mmap.health_skip = 63;
        }
        _ => fail_worker(runtime),
    }
}

/// A continuously nonempty IPC queue can delay the bound alarm notification.
/// Check the SAME active-job deadline from useful dispatch progress as well;
/// this adds neither an idle polling loop nor a second periodic timer.
pub fn advance_health(runtime: &mut Runtime) {
    let Some(deadline) = runtime.deferred_mmap.deadline else {
        return;
    };
    if runtime.deferred_mmap.health_skip != 0 {
        runtime.deferred_mmap.health_skip -= 1;
        return;
    }
    runtime.deferred_mmap.health_skip = 63;
    if refresh_clock(runtime).is_ok() && deadline <= runtime.monotonic_ticks {
        watchdog(runtime);
        let _ = arm_clock_timer(runtime);
    }
}
