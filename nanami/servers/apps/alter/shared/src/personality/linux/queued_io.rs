// Park regular-file callers while POSIX executes one bounded I/O transfer.
use super::*;
use alloc::{collections::VecDeque, vec::Vec};
use core::sync::atomic::Ordering::{AcqRel, Acquire, Relaxed, Release};
use nanami_client::posix::{
    FileIoMailbox, POSIX_FILE_IO_CAPACITY, POSIX_FILE_IO_CONSUMPTION_WAIT,
    POSIX_NOTIFICATION_FILE_WORK,
};
use nanami_runtime::ipc;

use nanami_client::vfs as cache_vfs;
const SLOT_WORK: Word = 36;
const SLOT_CACHED_READ: Word = 37;

pub struct Controller {
    mailbox: Word,
    data: Word,
    capacity: Word,
    ticket: Word,
    enabled: bool,
    async_cursor: bool,
    provider: Word,
    cache: Word,
    cache_provider: Word,
    pub(super) deadline: Option<Word>,
    idle_acknowledgement: bool,
    notify_uncertain: bool,
    failed: bool,
    quarantined: Option<LinuxFile>,
    jobs: VecDeque<Job>,
    inflight: Option<InFlight>,
}

struct InFlight {
    ticket: Word,
    bytes: Word,
    stop: bool,
    batched: bool,
    cached: bool,
}

enum Completion {
    Transfer(Result<(Word, bool), i32>),
    BatchDeclined,
    CacheMiss,
}

struct Job {
    pid: Word,
    pcb: Word,
    vm: Word,
    layout_generation: Word,
    context: LinuxSyscallContext,
    file: LinuxFile,
    operation: Word,
    length: Word,
    offset: Word,
    progress: Word,
    batched_read: bool,
    try_cache: bool,
    iovecs: Vec<(Word, Word)>,
    close: bool,
}

impl Runtime {
    // Each layout generation is globally unique. Only a complete chain of
    // disjoint edits may move a parked request to a later generation. An
    // overlapping edit, exec, reset or incomplete edit breaks that chain,
    // even if an identical VMA is subsequently recreated at the same VA.
    pub(crate) fn file_io_mapping_changed(&mut self, old: Word, new: Word, base: Word, end: Word) {
        if (!cfg!(test) && posix::FileIoQueue::configured() != posix::FileIoQueue::Transfers)
            || old == 0 || new == 0 || base >= end
        {
            return;
        }
        for job in &mut self.queued_file_io.jobs {
            if job.layout_generation == old && !job.metadata() && !job.overlaps(base, end) {
                job.layout_generation = new;
            }
        }
    }
}

impl Controller {
    pub const fn new() -> Self {
        Self {
            mailbox: 0,
            data: 0,
            capacity: 0,
            ticket: 0,
            enabled: false,
            async_cursor: false,
            provider: 0,
            cache: 0,
            cache_provider: 0,
            deadline: None,
            idle_acknowledgement: false,
            notify_uncertain: false,
            failed: false,
            quarantined: None,
            jobs: VecDeque::new(),
            inflight: None,
        }
    }

    pub fn has_work(&self) -> bool {
        !self.jobs.is_empty()
    }

    pub(super) fn delay_close(&mut self, fd: Word) -> bool {
        let Some(job) = self
            .jobs
            .iter_mut()
            .rev()
            .find(|job| job.file.posix_fd == fd)
        else {
            return self.quarantined.is_some_and(|file| file.posix_fd == fd);
        };
        job.close = true;
        true
    }
}

pub fn enabled() -> bool {
    posix::FileIoQueue::configured() != posix::FileIoQueue::Disabled
}

pub fn connect(runtime: &mut Runtime, provider: Word) {
    if !enabled() || provider == 0 || runtime.posix_direct_shm == 0 {
        return;
    }
    let transfers = posix::FileIoQueue::configured() == posix::FileIoQueue::Transfers;
    let reserved = if transfers { POSIX_FILE_IO_CAPACITY } else { 0 };
    let Some(suffix) = runtime.posix_direct_shm_size.checked_sub(reserved) else {
        return;
    };
    let Some(data) = runtime.posix_direct_shm.checked_add(suffix) else {
        return;
    };
    let initialize = || {
        let slot = nanami_runtime::PROCESS_SLOT_NOTIFICATION;
        let attachment = if transfers {
            posix::posix_attach_file_io(runtime.posix_port, slot, suffix)?
        } else {
            (posix::posix_attach_file_sync(runtime.posix_port, slot)?, 0, false)
        };
        nanami_runtime::request_notification_port_copy(
            provider,
            nanami_runtime::PROCESS_SLOT_NOTIFICATION,
            SLOT_WORK,
            POSIX_NOTIFICATION_FILE_WORK,
        )?;
        Ok::<_, nanami_runtime::RequestError>(attachment)
    };
    if let Ok((mailbox, capacity, async_cursor)) = initialize() {
        runtime.posix_direct_shm_size = suffix;
        // Keep the shared cursor at POSIX for new opens through this queue.
        // The read-only grant still supports explicit offsets and metadata.
        if async_cursor {
            runtime.rooted_grants = runtime.rooted_grants.min(1);
        }
        runtime.queued_file_io.mailbox = mailbox;
        runtime.queued_file_io.data = if transfers { data } else { 0 };
        runtime.queued_file_io.capacity = capacity;
        runtime.queued_file_io.provider = provider;
        runtime.queued_file_io.async_cursor = async_cursor;
        runtime.queued_file_io.enabled = true;
        #[cfg(all(target_os = "none", target_arch = "x86_64"))]
        if async_cursor && option_env!("NANAMI_GRANT_CACHED_PREAD") == Some("1") {
            attach_cache(runtime);
        }
        nanami_runtime::println!(
            "[alter] queued file I/O capacity={} async_cursor={}",
            capacity,
            async_cursor
        );
    }
}

#[cfg(all(target_os = "none", target_arch = "x86_64"))]
fn attach_cache(runtime: &mut Runtime) {
    let Some((port, provider)) = runtime.rooted_channel.endpoint(runtime.posix_port) else {
        return;
    };
    let slot = nanami_runtime::PROCESS_SLOT_NOTIFICATION;
    let Ok(control) = cache_vfs::vfs_attach_cached_read(port, slot) else {
        return;
    };
    if nanami_runtime::request_notification_port_copy(
        provider, slot, SLOT_CACHED_READ, cache_vfs::VFS_CACHED_READ_WORK,
    ).is_ok() {
        runtime.queued_file_io.cache = control;
        runtime.queued_file_io.cache_provider = provider;
        nanami_runtime::println!("[alter] granted cached pread enabled");
    }
}

pub(crate) fn cancel_waiting(runtime: &mut Runtime, pid: Word) {
    let queued = &mut runtime.queued_file_io;
    let submitted = usize::from(queued.inflight.is_some());
    let Some(index) = queued.jobs.iter().enumerate().skip(submitted)
        .find_map(|(index, job)| (job.pid == pid).then_some(index))
    else {
        return;
    };
    // A waiting task owns at most one queued job. Remove it before its task
    // slot can be reused, while retaining the live device transfer at the head.
    let job = queued.jobs.remove(index).unwrap();
    if let Some(task) = runtime.managed_process_mut(pid) {
        task.file_io_waiting = false;
    }
    job.release(runtime);
}

pub(super) fn start(
    runtime: &mut Runtime,
    pid: Word,
    context: LinuxSyscallContext,
) -> Option<EmulationAction> {
    let sync = matches!(context.number, SYS_FSYNC | SYS_FDATASYNC);
    if !runtime.queued_file_io.enabled || (!sync && runtime.queued_file_io.capacity == 0) {
        return None;
    }
    let vectored = matches!(context.number, SYS_READV | SYS_WRITEV);
    if vectored && !cfg!(test) && option_env!("NANAMI_POSIX_QUEUED_VECTORS") != Some("1") {
        return None;
    }
    let operation = match context.number {
        SYS_READ | SYS_READV => posix::POSIX_REQUEST_READ,
        SYS_PREAD64 => posix::POSIX_REQUEST_PREAD,
        SYS_WRITE | SYS_WRITEV => posix::POSIX_REQUEST_WRITE,
        SYS_PWRITE64 => posix::POSIX_REQUEST_PWRITE,
        SYS_LSEEK if !runtime.queued_file_io.jobs.is_empty() => posix::POSIX_REQUEST_SEEK,
        // Always park syncs on a control-only channel. On the transfer
        // channel only queue them when they must follow earlier jobs.
        SYS_FSYNC | SYS_FDATASYNC
            if runtime.queued_file_io.capacity == 0 || !runtime.queued_file_io.jobs.is_empty() =>
        {
            posix::POSIX_REQUEST_FSYNC
        }
        _ => return None,
    };
    let [fd, buffer, requested, offset, ..] = context.args;
    let file = runtime.linux_file(pid, fd)?;
    if file.kind != LinuxFileKind::Posix {
        return None;
    }
    let (iovecs, length) = if vectored {
        match import_iovecs(runtime, pid, buffer, requested) {
            Ok(value) => value,
            Err(errno) => return Some(EmulationAction::Return(-(errno as isize))),
        }
    } else {
        (Vec::new(), requested.min(isize::MAX as Word))
    };
    let write = matches!(context.number, SYS_WRITE | SYS_PWRITE64 | SYS_WRITEV);
    let positioned = matches!(context.number, SYS_PREAD64 | SYS_PWRITE64);
    let access = file.resource & LINUX_O_ACCMODE;
    let metadata = matches!(
        operation,
        posix::POSIX_REQUEST_FSYNC | posix::POSIX_REQUEST_SEEK
    );
    if !metadata
        && (length == 0
            || buffer == 0
            || (!vectored && buffer.checked_add(length).is_none())
            || (write && access == LINUX_O_RDONLY)
            || (!write && access == LINUX_O_WRONLY)
            || (positioned
                && offset
                    .checked_add(length)
                    .is_none_or(|end| end > isize::MAX as Word)))
    {
        return None;
    }
    if runtime.queued_file_io.failed {
        return Some(EmulationAction::Return(-(EIO as isize)));
    }
    let task = runtime.managed_process(pid)?;
    let job = Job {
        pid,
        pcb: task.pcb,
        vm: task.vm_group,
        layout_generation: task.mappings.layout_generation(),
        context,
        file,
        operation,
        length: match operation {
            posix::POSIX_REQUEST_SEEK => requested,
            posix::POSIX_REQUEST_FSYNC => 0,
            _ => length,
        },
        offset: if operation == posix::POSIX_REQUEST_SEEK {
            buffer
        } else if positioned {
            offset
        } else {
            0
        },
        progress: 0,
        try_cache: operation == posix::POSIX_REQUEST_PREAD
            && length <= cache_vfs::VFS_CACHED_READ_PAGE
            && runtime.queued_file_io.cache != 0
            && file.posix_read_grant() != 0,
        batched_read: context.number == SYS_READV && iovecs.len() > 1
            && runtime.queued_file_io.async_cursor && !file.posix_read_cursor(),
        iovecs,
        close: false,
    };
    if runtime.queued_file_io.jobs.try_reserve(1).is_err() {
        return Some(EmulationAction::Return(-(ENOMEM as isize)));
    }
    if runtime.queued_file_io.deadline.is_none() {
        if runtime.timer_port == 0 || refresh_clock(runtime).is_err() {
            return None;
        }
        schedule_check(runtime);
        if let Err(errno) = arm_clock_timer(runtime) {
            runtime.queued_file_io.deadline = None;
            return Some(EmulationAction::Return(-(errno as isize)));
        }
    }
    runtime.managed_process_mut(pid)?.file_io_waiting = true;
    runtime.queued_file_io.jobs.push_back(job);
    Some(EmulationAction::Park)
}

fn import_iovecs(
    runtime: &mut Runtime,
    pid: Word,
    address: Word,
    count: Word,
) -> Result<(Vec<(Word, Word)>, Word), i32> {
    let mut bases = [0; LINUX_IOV_MAX];
    let mut lengths = [0; LINUX_IOV_MAX];
    read_linux_iovecs(runtime, pid, address, count, &mut bases, &mut lengths)?;
    let mut iovecs = Vec::new();
    iovecs.try_reserve_exact(count).map_err(|_| ENOMEM)?;
    let mut total: Word = 0;
    for (&base, &bytes) in bases[..count].iter().zip(&lengths[..count]) {
        if bytes != 0 {
            total = total
                .checked_add(bytes)
                .filter(|&sum| sum <= isize::MAX as Word)
                .ok_or(EINVAL)?;
            iovecs.push((base, bytes));
        }
    }
    Ok((iovecs, total))
}

pub fn drive(runtime: &mut Runtime) {
    let mailbox = runtime.queued_file_io.mailbox;
    if mailbox == 0 || !runtime.queued_file_io.has_work() {
        return;
    }
    let header = unsafe { &*(mailbox as *const FileIoMailbox) };
    let mut data = runtime.queued_file_io.data;
    let io = &mut runtime.queued_file_io;
    let mut completion = if let Some(inflight) = &io.inflight {
        let (completed, status, bytes) = if inflight.cached {
            data = io.cache + cache_vfs::VFS_CACHED_READ_PAGE;
            let page = unsafe { &*(io.cache as *const cache_vfs::CachedRead) };
            (&page.result.ticket, &page.result.status, &page.result.bytes)
        } else {
            (&header.completed, &header.status, &header.bytes)
        };
        let published = completed.load(Acquire);
        if published > inflight.ticket {
            fail_provider(runtime);
            return;
        }
        if published != inflight.ticket {
            return;
        }
        let status = status.load(Relaxed);
        if status == posix::POSIX_RESPONSE_FILE_IO_UNFENCED {
            fail_provider(runtime);
            return;
        }
        let bytes = bytes.load(Relaxed);
        if (io.jobs.front().is_some_and(|job| job.operation == posix::POSIX_REQUEST_FSYNC) && bytes != 0)
            || (status == nanami_runtime::OS_RESPONSE_OK && inflight.bytes != 0 && bytes > inflight.bytes)
        {
            fail_provider(runtime);
            return;
        }
        let inflight = io.inflight.take().unwrap();
        io.notify_uncertain = false;
        let result = match status {
            cache_vfs::VFS_RESPONSE_FILE_READ_DECLINED if inflight.cached && bytes == 0 => {
                Completion::CacheMiss
            }
            posix::POSIX_RESPONSE_FILE_IO_BATCH_DECLINED if inflight.batched && bytes == 0 => {
                Completion::BatchDeclined
            }
            nanami_runtime::OS_RESPONSE_OK => {
                Completion::Transfer(Ok((bytes, inflight.stop || bytes < inflight.bytes)))
            }
            status => Completion::Transfer(Err(map_request_error(nanami_runtime::RequestError::Status(status)))),
        };
        Some((inflight.ticket, result))
    } else {
        None
    };

    let mut acknowledgement = None;
    while let Some(mut job) = runtime.queued_file_io.jobs.pop_front() {
        let result = completion.take();
        if !job.alive(runtime) {
            if let Some((ticket, Completion::Transfer(Ok((1.., _))))) = result {
                acknowledgement = job.record_consumed(header, ticket, 0);
            }
            job.release(runtime);
            continue;
        }
        if matches!(&result, Some((_, Completion::BatchDeclined))) {
            job.batched_read = false;
        } else if matches!(&result, Some((_, Completion::CacheMiss))) {
            job.try_cache = false;
        }
        if let Some((ticket, Completion::Transfer(result))) = result {
            if job.metadata() {
                job.finish(runtime, result.map(|(value, _)| value));
                continue;
            }
            let data_available = result.is_ok_and(|(bytes, _)| bytes != 0);
            let result = result.and_then(|(bytes, short)| {
                let copied = if !job.write() && bytes != 0 {
                    job.check_mapping(runtime)?;
                    // Acquiring this ticket transferred the validated range
                    // back from POSIX. Keep the typed borrow within copyout.
                    let input = unsafe { core::slice::from_raw_parts(data as *const u8, bytes) };
                    job.copyout_read(runtime, input)?
                } else {
                    bytes
                };
                job.progress += copied;
                Ok((copied, short || copied != bytes))
            });
            if data_available {
                acknowledgement = job.record_consumed(header, ticket, result.map_or(0, |(bytes, _)| bytes));
            }
            match result {
                Err(errno) => {
                    let result = job.partial(errno);
                    job.finish(runtime, result);
                    continue;
                }
                Ok((_, short))
                    if short
                        || job.progress == job.length
                        || job.signal_pending(runtime) && job.progress != 0 =>
                {
                    let result = Ok(job.progress);
                    job.finish(runtime, result);
                    continue;
                }
                Ok(_) => {}
            }
        }

        if job.progress == 0 && job.signal_pending(runtime) && job.interrupt(runtime) {
            job.release(runtime);
            continue;
        }
        let (bytes, stop) = match job.prepare(runtime, runtime.queued_file_io.data, runtime.queued_file_io.capacity) {
            Ok(value) => value,
            Err(error) => {
                let result = job.partial(error);
                job.finish(runtime, result);
                continue;
            }
        };
        let io = &mut runtime.queued_file_io;
        let Some(ticket) = io.ticket.checked_add(1).filter(|&ticket| ticket < POSIX_FILE_IO_CONSUMPTION_WAIT) else {
            io.failed = true;
            let result = job.partial(EIO);
            job.finish(runtime, result);
            continue;
        };
        let cached = job.try_cache;
        let slot = if cached {
            // The preceding POSIX cursor read may have left a pinned
            // description. This submission will not visit POSIX to release it.
            if acknowledgement.is_some() || io.idle_acknowledgement {
                io.idle_acknowledgement =
                    ipc::notification_notify(ipc::process_slot_descriptor(SLOT_WORK)).is_err();
            }
            let page = unsafe { &*(io.cache as *const cache_vfs::CachedRead) };
            page.grant.store(job.file.posix_read_grant(), Relaxed);
            page.offset.store(job.offset + job.progress, Relaxed);
            page.length.store(bytes, Relaxed);
            page.submitted.store(ticket, Release);
            SLOT_CACHED_READ
        } else {
            let operation = if job.batched_read { posix::POSIX_FILE_IO_BATCH_READ } else { job.operation };
            header.operation.store(operation, Relaxed);
            header.fd.store(job.file.posix_fd, Relaxed);
            header.offset.store(job.offset + job.progress, Relaxed);
            header.length.store(if job.metadata() { job.length } else { bytes }, Relaxed);
            header.ticket.store(ticket, Release);
            io.idle_acknowledgement = false;
            SLOT_WORK
        };
        io.ticket = ticket;
        io.inflight = Some(InFlight {
            ticket,
            bytes,
            stop,
            batched: job.batched_read,
            cached,
        });
        io.jobs.push_front(job);
        if ipc::notification_notify(ipc::process_slot_descriptor(slot)).is_err() {
            // The peer can already be using the published descriptor. Keep
            // the file and window until completion and disable new admission.
            io.notify_uncertain = true;
        }
        return;
    }
    if let Some(waiting) = acknowledgement {
        // POSIX consumes on its next request. Wake a legacy cursor waiter
        // immediately, or use the existing one-shot to release an idle pin.
        runtime.queued_file_io.idle_acknowledgement = !waiting
            || ipc::notification_notify(ipc::process_slot_descriptor(SLOT_WORK)).is_err();
    }
    // Let the one-shot expire if the queue stays empty. A new request that
    // arrives first can reuse the registered alarm without two timer RPCs.
}

fn schedule_check(runtime: &mut Runtime) {
    runtime.queued_file_io.deadline = Some(
        runtime
            .monotonic_ticks
            .saturating_add(runtime.monotonic_tick_hz.saturating_mul(5)),
    );
}

pub(super) fn watchdog(runtime: &mut Runtime) {
    let io = &runtime.queued_file_io;
    if io
        .deadline
        .is_none_or(|deadline| deadline > runtime.monotonic_ticks)
    {
        return;
    }
    if io.jobs.is_empty() {
        let io = &mut runtime.queued_file_io;
        if core::mem::take(&mut io.idle_acknowledgement) {
            let _ = ipc::notification_notify(ipc::process_slot_descriptor(SLOT_WORK));
        }
        io.deadline = None;
        return;
    }
    // Completion may have been published even if its notification failed.
    // Consume it before attributing a lost wakeup to a stuck provider.
    let mut slot = SLOT_WORK;
    let mut provider = io.provider;
    if let Some(request) = &io.inflight {
        let completed = if request.cached {
            slot = SLOT_CACHED_READ;
            provider = io.cache_provider;
            let page = unsafe { &*(io.cache as *const cache_vfs::CachedRead) };
            page.result.ticket.load(Acquire)
        } else {
            let header = unsafe { &*(io.mailbox as *const FileIoMailbox) };
            header.completed.load(Acquire)
        };
        if completed == request.ticket {
            schedule_check(runtime);
            return;
        }
    }
    if nanami_runtime::request_process_alive(provider) == Ok(true) {
        let delivered = ipc::notification_notify(ipc::process_slot_descriptor(slot)).is_ok();
        if delivered || !io.notify_uncertain {
            schedule_check(runtime);
            return;
        }
    }

    fail_provider(runtime);
}

fn fail_provider(runtime: &mut Runtime) {
    let io = &mut runtime.queued_file_io;
    io.deadline = None;
    io.failed = true;
    if io.inflight.take().is_some() {
        io.quarantined = io.jobs.front().map(|job| job.file);
    }
    while let Some(mut job) = runtime.queued_file_io.jobs.pop_front() {
        // Do not issue cleanup RPCs into a failed provider. In particular its
        // in-flight window and FD stay owned after an uncertain notification.
        job.close = false;
        if job.alive(runtime) {
            let result = job.partial(EIO);
            job.finish(runtime, result);
        }
    }
}

impl Job {
    fn record_consumed(&self, mailbox: &FileIoMailbox, ticket: Word, bytes: Word) -> Option<bool> {
        if self.operation != posix::POSIX_REQUEST_READ {
            return None;
        }
        mailbox.consumed_bytes.store(bytes, Relaxed);
        let previous = mailbox.consumed.swap(ticket, AcqRel);
        Some(previous & POSIX_FILE_IO_CONSUMPTION_WAIT != 0)
    }

    fn metadata(&self) -> bool {
        matches!(
            self.operation,
            posix::POSIX_REQUEST_FSYNC | posix::POSIX_REQUEST_SEEK
        )
    }

    fn write(&self) -> bool {
        matches!(
            self.operation,
            posix::POSIX_REQUEST_WRITE | posix::POSIX_REQUEST_PWRITE
        )
    }

    fn span(&self, staged: Word) -> Result<(Word, Word), i32> {
        let mut relative = self.progress + staged;
        if self.iovecs.is_empty() {
            return Ok((self.context.args[1] + relative, self.length - relative));
        }
        for &(base, bytes) in &self.iovecs {
            if relative < bytes {
                let address = base.checked_add(relative).ok_or(EFAULT)?;
                return Ok((address, bytes - relative));
            }
            relative -= bytes;
        }
        Err(EFAULT)
    }

    fn prepare(&self, runtime: &Runtime, data: Word, capacity: Word) -> Result<(Word, bool), i32> {
        if self.metadata() {
            return Ok((0, false));
        }
        self.check_mapping(runtime)?;
        if self.batched_read {
            return Ok(((self.length - self.progress).min(capacity), false));
        }
        if !self.write() {
            let (address, available) = self.span(0)?;
            let bytes = available.min(capacity);
            // Validate arithmetic now and revalidate the mapping on copyout.
            address.checked_add(bytes).ok_or(EFAULT)?;
            return Ok((bytes, false));
        }

        let limit = (self.length - self.progress).min(capacity);
        let mut staged = 0;
        while staged < limit {
            let copied = self.span(staged).and_then(|(address, available)| {
                let chunk = available.min(limit - staged);
                // The next descriptor has not been published. POSIX cannot
                // read from this writable region while the borrow is live.
                let output = unsafe {
                    core::slice::from_raw_parts_mut(
                        (data + staged) as *mut core::mem::MaybeUninit<u8>,
                        chunk,
                    )
                };
                super::guest_memory::copyin_owned(runtime, self.pid, address, output)?;
                Ok(chunk)
            });
            match copied {
                Ok(chunk) => staged += chunk,
                Err(_) if staged != 0 => return Ok((staged, true)),
                Err(error) => return Err(error),
            }
        }
        Ok((staged, false))
    }

    fn copyout_read(&self, runtime: &Runtime, data: &[u8]) -> Result<Word, i32> {
        if !self.batched_read {
            let (address, _) = self.span(0)?;
            super::guest_memory::copyout_owned(runtime, self.pid, address, data)?;
            return Ok(data.len());
        }

        let mut skip = self.progress;
        let mut copied = 0;
        for &(base, length) in &self.iovecs {
            if skip >= length {
                skip -= length;
                continue;
            }
            let count = (length - skip).min(data.len() - copied);
            let result = base.checked_add(skip).ok_or(EFAULT).and_then(|address|
                super::guest_memory::copyout_owned(runtime, self.pid, address, &data[copied..copied + count]));
            if let Err(error) = result {
                return if copied == 0 { Err(error) } else { Ok(copied) };
            }
            copied += count;
            if copied == data.len() {
                return Ok(copied);
            }
            skip = 0;
        }
        Err(EIO)
    }

    fn alive(&self, runtime: &Runtime) -> bool {
        runtime.managed_process(self.pid).is_some_and(|task| {
            !task.exited && task.pcb == self.pcb && task.vm_group == self.vm && task.file_io_waiting
        })
    }

    fn overlaps(&self, base: Word, end: Word) -> bool {
        let touches = |address: Word, bytes: Word| {
            address.checked_add(bytes).is_none_or(|limit| address < end && base < limit)
        };
        if self.iovecs.is_empty() {
            touches(self.context.args[1], self.length)
        } else {
            self.iovecs.iter().any(|&(address, bytes)| touches(address, bytes))
        }
    }

    fn check_mapping(&self, runtime: &Runtime) -> Result<(), i32> {
        let task = runtime.managed_process(self.pid).ok_or(ESRCH)?;
        if self.layout_generation == 0 || task.mappings.layout_generation() != self.layout_generation {
            return Err(EFAULT);
        }
        Ok(())
    }

    fn partial(&self, error: i32) -> Result<Word, i32> {
        if self.progress != 0 {
            Ok(self.progress)
        } else {
            Err(error)
        }
    }

    fn signal_pending(&self, runtime: &Runtime) -> bool {
        runtime
            .managed_process(self.pid)
            .and_then(|task| task.signals())
            .is_some_and(|state| state.pending_mask() & !state.blocked != 0)
    }

    fn interrupt(&self, runtime: &mut Runtime) -> bool {
        let Ok(mut registers) = crate::process::read_hardware_context(self.pcb) else {
            let _ = nanami_runtime::request_process_kill(self.pid, 11);
            return true;
        };
        use super::signals_runtime::{deliver, Delivery};
        let state = deliver(runtime, self.pid, &mut registers, Some(self.context));
        if matches!(state, Delivery::Unchanged | Delivery::Stopped) {
            return false;
        }
        runtime
            .managed_process_mut(self.pid)
            .unwrap()
            .file_io_waiting = false;
        if matches!(state, Delivery::Handler) {
            self.resume_registers(runtime, &registers);
        } else if let Delivery::Terminate(signal) = state {
            super::signals_runtime::terminate(runtime, self.pid, signal);
        }
        true
    }

    fn resume_registers(&self, runtime: &mut Runtime, registers: &crate::process::HardwareContext) {
        if crate::process::write_hardware_context(self.pcb, registers).is_err()
            || runtime.resume_guest(self.pid, self.pcb).is_err()
        {
            let _ = nanami_runtime::request_process_kill(self.pid, 11);
        }
    }

    fn finish(self, runtime: &mut Runtime, result: Result<Word, i32>) {
        let value = result_to_linux_return(result);
        record_syscall_result(runtime, self.pid, self.context.number, value);
        trace_syscall_action(
            runtime,
            self.pid,
            self.context,
            EmulationAction::Return(value),
        );
        let Ok(mut registers) = crate::process::read_hardware_context(self.pcb) else {
            let _ = nanami_runtime::request_process_kill(self.pid, 11);
            self.release(runtime);
            return;
        };
        crate::process::configure_personality_syscall_reply(
            &mut registers,
            self.context,
            value,
            crate::state::OsPersonality::Linux,
        );
        use super::signals_runtime::{deliver, Delivery};
        // The signal frame itself may need a private write. Keep this task
        // parked across its VM barrier, just like an interrupted submission.
        let delivery = deliver(runtime, self.pid, &mut registers, None);
        runtime.managed_process_mut(self.pid).unwrap().file_io_waiting = false;
        match delivery {
            Delivery::Handler | Delivery::Unchanged => self.resume_registers(runtime, &registers),
            Delivery::Stopped => {
                if let Some(task) = runtime.managed_process_mut(self.pid) {
                    task.signals_mut().stopped_context = Some(registers);
                }
            }
            Delivery::Terminate(signal) => {
                super::signals_runtime::terminate(runtime, self.pid, signal)
            }
        }
        self.release(runtime);
    }

    fn release(self, runtime: &mut Runtime) {
        if self.close {
            if !runtime.queued_file_io.delay_close(self.file.posix_fd) {
                descriptors::release_file_description(runtime, self.file);
            }
        }
    }
}
