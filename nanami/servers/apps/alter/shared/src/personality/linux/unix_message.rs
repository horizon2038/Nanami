//! LP64 msghdr/cmsghdr marshaling and transactional local-socket I/O.
use super::unix::*;
use super::*;
use crate::state::readiness::{READY_UNIX_READ, READY_UNIX_WRITE};
use crate::state::unix_sockets::{
    Address, Credentials, Kind, Packet, Socket, QUEUE_BYTES, QUEUE_MESSAGES, RIGHTS_LIMIT,
};
use alloc::vec::Vec;

const MSG_WAITALL: Word = 0x100;

// Gather eligible multi-packet payloads once, keeping ordered checked-copy and
// queue commit semantics. =0 restores the original path for comparison.
const BATCH_COALESCED_RECVMSG: bool = match option_env!("NANAMI_UNIX_COALESCED_RECVMSG") {
    Some(value) => value.len() == 1 && value.as_bytes()[0] == b'1',
    None => true,
};

#[cfg(target_os = "none")]
fn diagnostic_files_receiver(runtime: &Runtime, pid: Word) -> bool {
    runtime.managed_process(pid).is_some_and(|process| {
        process.image_name.get(..process.image_name_len).is_some_and(|name| {
            name.rsplit(|byte| *byte == b'/').next() == Some(&b"xfe"[..])
        })
    })
}

enum Vectors<'a> {
    One { base: Word, length: Word },
    Many {
        bases: &'a [Word],
        lengths: &'a [Word],
    },
}
impl Vectors<'_> {
    fn parts(&self) -> (&[Word], &[Word]) {
        match self {
            Self::One { base, length } => (core::slice::from_ref(base), core::slice::from_ref(length)),
            Self::Many { bases, lengths } => (bases, lengths),
        }
    }
}

// Native-width iovecs and aligned SCM_RIGHTS payloads are common to
// both ABIs. The header widths, positions and socket level differ.
#[derive(Clone, Copy)]
struct Header {
    address: Word,
    freebsd: bool,
}

struct Message<'a> {
    vectors: Vectors<'a>,
    control: Word,
    control_len: Word,
    name: Word,
    name_len: Word,
    header: Option<Header>,
}

fn length(message: &Message) -> Result<usize, i32> {
    message.vectors.parts().1
        .iter()
        .try_fold(0usize, |sum, length| {
            sum.checked_add(*length)
                .filter(|length| *length <= isize::MAX as usize)
                .ok_or(EINVAL)
        })
}

fn copy_in(
    runtime: &mut Runtime,
    pid: Word,
    message: &Message,
    len: usize,
) -> Result<Vec<u8>, i32> {
    let mut data: Vec<u8> = Vec::new();
    copy_in_append(runtime, pid, message, len, &mut data)?;
    Ok(data)
}

fn copy_in_append(
    runtime: &mut Runtime,
    pid: Word,
    message: &Message,
    len: usize,
    data: &mut Vec<u8>,
) -> Result<(), i32> {
    let original = data.len();
    let (bases, lengths) = message.vectors.parts();
    data.try_reserve_exact(len).map_err(|_| ENOMEM)?;
    if bases.len() > 1 {
        if let Some(result) = guest_memory::copyin_owned_gather(
            runtime, pid, bases, lengths, &mut data.spare_capacity_mut()[..len],
        ) {
            result?;
            // Even a partially completed failed vector remains outside Vec::len.
            unsafe { data.set_len(original + len); }
            return Ok(());
        }
    }
    let result = (|| {
        let mut copied = 0;
        for index in 0..bases.len() {
            let count = lengths[index].min(len - copied);
            let mut done = 0;
            while done < count {
                let chunk = (count - done).min(runtime.posix_scratch_size);
                let initialized = data.len();
                guest_memory::copyin_owned(
                    runtime,
                    pid,
                    bases[index].checked_add(done).ok_or(EFAULT)?,
                    &mut data.spare_capacity_mut()[..chunk],
                )
                .map_err(|_| EFAULT)?;
                // Expose bytes only after copyin succeeded; failures restore
                // the old length before queued storage becomes visible again.
                unsafe {
                    data.set_len(initialized + chunk);
                }
                done += chunk;
                copied += chunk;
            }
            if copied == len {
                break;
            }
        }
        Ok(())
    })();
    if result.is_err() {
        data.truncate(original);
    }
    result
}

// A stream has no record boundaries without ancillary data. Reuse the last
// packet's owned storage, restoring it on every failure before returning.
fn append_stream(
    runtime: &mut Runtime, pid: Word, destination: Word, source: Address, sender: Credentials,
    message: &Message, count: usize,
) -> Option<Result<Word, i32>> {
    let (mut data, offset) = {
        let target = runtime.unix_sockets.get_mut(destination)?;
        let tail = target.packets.back_mut()?;
        if !tail.rights.is_empty() || tail.source != source || tail.sender != sender {
            return None;
        }
        (core::mem::take(&mut tail.data), tail.offset)
    };
    let mut next_offset = offset;
    let result = (|| {
        let required = data.len().checked_add(count).ok_or(ENOMEM)?;
        if required > 2 * QUEUE_BYTES {
            // A large read may have left a long consumed prefix. Prepare new
            // storage transactionally rather than changing old bytes on fault.
            let mut compact = Vec::new();
            compact.try_reserve_exact(data.len() - offset + count).map_err(|_| ENOMEM)?;
            compact.extend_from_slice(&data[offset..]);
            copy_in_append(runtime, pid, message, count, &mut compact)?;
            data = compact;
            next_offset = 0;
            return Ok(());
        }
        if required > data.capacity() {
            let capacity = data.capacity().saturating_mul(2).max(required).min(2 * QUEUE_BYTES);
            data.try_reserve_exact(capacity - data.len()).map_err(|_| ENOMEM)?;
        }
        // No reentrant service dispatch occurs while the owned tail is taken.
        copy_in_append(runtime, pid, message, count, &mut data)?;
        // Amortize compaction: tiny interleaved reads/writes must not move the
        // entire live queue on each send. Never compact before a fallible copy.
        if offset != 0 && offset >= data.len().div_ceil(2) {
            data.copy_within(offset.., 0);
            data.truncate(data.len() - offset);
            next_offset = 0;
        }
        Ok(())
    })();
    let target = runtime.unix_sockets.get_mut(destination).unwrap();
    let tail = target.packets.back_mut().unwrap();
    tail.data = data;
    if result.is_ok() {
        tail.offset = next_offset;
        target.queued_bytes += count;
    }
    Some(result.map(|()| count))
}

fn copy_out(runtime: &Runtime, pid: Word, message: &Message, data: &[u8]) -> Result<(), i32> {
    let mut copied = 0;
    let (bases, lengths) = message.vectors.parts();
    if bases.len() > 1 && !data.is_empty() {
        let mut fields: [(Word, &[u8]); 4] = [(0, &[]); 4];
        let mut count = 0;
        for (&base, &length) in bases.iter().zip(lengths) {
            let bytes = length.min(data.len() - copied);
            if bytes == 0 { continue; }
            // Preserve each original checked-copy chunk. In particular a
            // larger iovec must keep its successful prefix before a fault.
            if bytes > runtime.posix_scratch_size || count == fields.len() { break; }
            fields[count] = (base, &data[copied..copied + bytes]);
            count += 1;
            copied += bytes;
            if copied == data.len() { break; }
        }
        if copied == data.len() {
            // Preparation and checked-vector fallback preserve field order,
            // overlapping outputs, and the successful prefix on EFAULT.
            return match count {
                1 => guest_memory::copyout_owned(runtime, pid, fields[0].0, fields[0].1),
                2 => guest_memory::copyout_owned_many(runtime, pid, &[fields[0], fields[1]]),
                3 => guest_memory::copyout_owned_many(runtime, pid, &[fields[0], fields[1], fields[2]]),
                _ => guest_memory::copyout_owned_many(runtime, pid, &fields),
            }.map_err(|_| EFAULT);
        }
        copied = 0;
    }
    for index in 0..bases.len() {
        let count = lengths[index].min(data.len() - copied);
        let mut done = 0;
        while done < count {
            let chunk = (count - done).min(runtime.posix_scratch_size);
            guest_memory::copyout_owned(
                runtime,
                pid,
                bases[index].checked_add(done).ok_or(EFAULT)?,
                &data[copied..copied + chunk],
            )
            .map_err(|_| EFAULT)?;
            copied += chunk;
            done += chunk;
        }
        if copied == data.len() {
            break;
        }
    }
    Ok(())
}

fn copy_queued_payload(
    runtime: &Runtime,
    pid: Word,
    socket_id: Word,
    message: &Message,
    bytes: usize,
) -> Result<(), i32> {
    let this = socket(runtime, socket_id)?;
    let first = this.packets.front().ok_or(EAGAIN)?;
    if bytes <= first.data.len() - first.offset {
        // The queue owns these bytes throughout checked copyout. Alter does
        // not dispatch another request while blocked in the memory service.
        return copy_out(
            runtime,
            pid,
            message,
            &first.data[first.offset..first.offset + bytes],
        );
    }
    if let Some(data) = coalesced_scratch(runtime, this, bytes)? {
        return copy_out(runtime, pid, message, data);
    }
    let data = coalesced_payload(this, bytes)?;
    copy_out(runtime, pid, message, &data)
}

fn coalesced_scratch<'a>(runtime: &'a Runtime, this: &Socket, bytes: usize) -> Result<Option<&'a [u8]>, i32> {
    if runtime.posix_scratch == 0 || bytes > runtime.posix_scratch_size || bytes > isize::MAX as usize {
        return Ok(None);
    }
    // Message/iovec/control planning has finished. This is owned native scratch,
    // not a guest view. Payload copyout and write_receive_result use independent
    // stack descriptors and Alpha transfers; neither overwrites this source.
    // No service dispatch occurs until these bytes have been consumed.
    let output = unsafe { core::slice::from_raw_parts_mut(runtime.posix_scratch as *mut u8, bytes) };
    gather_payload(this, output)?;
    Ok(Some(output))
}

fn coalesced_payload(this: &Socket, bytes: usize) -> Result<Vec<u8>, i32> {
    // Coalesce plain stream writes as before: borrowing each packet separately
    // would add copyout requests when one guest iovec spans several packets.
    let mut data = Vec::new();
    data.try_reserve_exact(bytes).map_err(|_| ENOMEM)?;
    for packet in &this.packets {
        let count = (packet.data.len() - packet.offset).min(bytes - data.len());
        data.extend_from_slice(&packet.data[packet.offset..packet.offset + count]);
        if data.len() == bytes {
            break;
        }
    }
    Ok(data)
}

fn gather_payload(this: &Socket, output: &mut [u8]) -> Result<(), i32> {
    let mut copied = 0;
    for packet in &this.packets {
        let count = (packet.data.len() - packet.offset).min(output.len() - copied);
        output[copied..copied + count]
            .copy_from_slice(&packet.data[packet.offset..packet.offset + count]);
        copied += count;
        if copied == output.len() {
            return Ok(());
        }
    }
    // A receive plan cannot outlive or mutate its queue. If that invariant is
    // ever broken, fail before publishing a short/zero-filled payload.
    Err(EAGAIN)
}

fn transferable_virtual_file(runtime: &Runtime, pid: Word, resource: Word) -> bool {
    match super::procfs::node(resource) {
        Some(VirtualNode::DevNull | VirtualNode::DevZero) => resource >> 32 == 0,
        // These read-only files bind the target at open. Keep the full
        // resource so procfs rechecks visibility for the reader on each read.
        Some(VirtualNode::ProcStatm | VirtualNode::ProcStatus) => {
            resource >> 32 != 0 && super::procfs::validate(runtime, pid, resource).is_ok()
        }
        _ => false,
    }
}

fn rights(runtime: &mut Runtime, pid: Word, message: &Message) -> Result<Vec<LinuxFile>, i32> {
    let mut files = Vec::new();
    if message.control_len == 0 {
        return Ok(files);
    }
    if message.control == 0 {
        return Err(EFAULT);
    }
    if message.control_len > 4096 {
        return Err(EINVAL);
    }
    // Snapshot ancillary bytes with one memory-copy RPC, not one RPC per FD.
    read_target_memory(runtime, pid, message.control, message.control_len).map_err(|_| EFAULT)?;
    let mut offset = 0;
    let freebsd = message.header.is_some_and(|h| h.freebsd);
    while message.control_len - offset >= 16 {
        let (len, level, kind) = if freebsd {
            (read_shm_u32(runtime, offset) as Word, read_shm_u32(runtime, offset + 4),
             read_shm_u32(runtime, offset + 8))
        } else {
            (read_shm_u64(runtime, offset), read_shm_u32(runtime, offset + 8),
             read_shm_u32(runtime, offset + 12))
        };
        if len < 16 || len > message.control_len - offset {
            return Err(EINVAL);
        }
        if level != (if freebsd { 0xffff } else { LINUX_SOL_SOCKET as u32 }) {
            return Err(EOPNOTSUPP);
        }
        if !freebsd && kind == 2 {
            // SCM_CREDENTIALS must match the current sender, even if the peer ignores it.
            if len != 28 {
                return Err(EINVAL);
            }
            let identity = visible_credentials(runtime, pid, credentials(runtime, pid)?)?;
            if read_shm_u32(runtime, offset + 16) != identity.pid
                || read_shm_u32(runtime, offset + 20) != identity.uid
                || read_shm_u32(runtime, offset + 24) != identity.gid
            {
                return Err(EPERM);
            }
        } else if kind == 1 {
            if (len - 16) % 4 != 0 || (len - 16) / 4 + files.len() > RIGHTS_LIMIT {
                return Err(EINVAL);
            }
            files.try_reserve((len - 16) / 4).map_err(|_| ENOMEM)?;
            for index in 0..(len - 16) / 4 {
                let fd = read_shm_u32(runtime, offset + 16 + index * 4) as Word;
                let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
                // Transfer only stable open descriptions. Other devices derive
                // identity from the calling process; legacy Internet sockets keep
                // mutable bind/status metadata in the descriptor itself.
                if !file.has_posix_backend()
                    // DRI3 opens a fresh render node for its client. A card
                    // can become DRM master or own the session's renderer,
                    // even when it is not the master at send time.
                    && !(file.kind == LinuxFileKind::Drm
                        && matches!(runtime.poll_objects.get(file.resource),
                            Some(crate::state::poll_objects::Object::Drm(device))
                                if device.render.is_some() && !device.master && device.broker.is_none()))
                    && !(file.kind == LinuxFileKind::VirtualFile
                        && transferable_virtual_file(runtime, pid, file.resource))
                    && !matches!(
                        file.kind,
                        LinuxFileKind::PipeRead
                            | LinuxFileKind::PtyMaster
                            | LinuxFileKind::PtySlave
                            | LinuxFileKind::PipeWrite
                            | LinuxFileKind::SocketUnix
                            | LinuxFileKind::EventFd
                            | LinuxFileKind::Inotify
                            | LinuxFileKind::PidFd
                            | LinuxFileKind::TimerFd
                            | LinuxFileKind::SignalFd
                            | LinuxFileKind::DmaBuf
                            | LinuxFileKind::DrmSync
                            | LinuxFileKind::DrmFence
                            | LinuxFileKind::MemoryFile
                            | LinuxFileKind::Epoll
                            | LinuxFileKind::IoUring
                    )
                {
                    return Err(EOPNOTSUPP);
                }
                files.push(file);
            }
        } else {
            return Err(EOPNOTSUPP);
        }
        let aligned = len.checked_add(7).ok_or(EINVAL)? & !7;
        if aligned > message.control_len - offset {
            break;
        }
        offset += aligned;
    }
    Ok(files)
}

fn send(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    message: &Message,
    flags: Word,
    context: &LinuxSyscallContext,
) -> Result<Word, i32> {
    if flags & !(MSG_DONTWAIT | MSG_NOSIGNAL) != 0 {
        return Err(EOPNOTSUPP);
    }
    let this = socket(runtime, file.resource)?;
    let kind = this.kind;
    let source = this.address;
    if this.listening {
        return Err(ENOTCONN);
    }
    if this.reset_pending && kind == Kind::SeqPacket {
        runtime.unix_sockets.get_mut(file.resource).ok_or(EBADF)?.reset_pending = false;
        return disconnected(runtime, pid, file.resource, context, ECONNRESET);
    }
    if this.write_closed {
        return disconnected(runtime, pid, file.resource, context, EPIPE);
    }
    let peer = this.peer;
    let send_limit = this.send_limit;
    let destination = if message.name != 0 && kind == Kind::Datagram {
        destination(runtime, pid, message.name, message.name_len)?
    } else {
        peer.ok_or(if kind == Kind::Datagram {
            EDESTADDRREQ
        } else {
            ENOTCONN
        })?
    };
    let Some(target) = runtime.unix_sockets.get(destination) else {
        if kind == Kind::Datagram {
            return Err(ECONNREFUSED);
        }
        return disconnected(runtime, pid, file.resource, context, EPIPE);
    };
    if target.kind != kind {
        return Err(EPROTOTYPE);
    }
    if target.read_closed {
        return disconnected(runtime, pid, file.resource, context, EPIPE);
    }
    if kind == Kind::Datagram && target.peer.is_some_and(|id| id != file.resource) {
        return Err(EPERM);
    }
    let total = length(message)?;
    let limit = target.receive_limit.min(send_limit);
    if kind != Kind::Stream && total > limit {
        return Err(EMSGSIZE);
    }
    if kind == Kind::Stream && total == 0 {
        return Ok(0);
    }
    let mut files = rights(runtime, pid, message)?;
    let target = socket(runtime, destination)?;
    let waiting = target.wait_for_more;
    let available = limit.saturating_sub(target.queued_bytes);
    if (kind == Kind::Stream && available == 0)
        || (kind != Kind::Stream && total > available)
        || target.packets.len() >= QUEUE_MESSAGES
        || target.queued_rights + files.len() > RIGHTS_LIMIT
    {
        return Err(EAGAIN);
    }
    let count = total.min(available);
    let sender = credentials(runtime, pid)?;
    if option_env!("NANAMI_UNIX_STREAM_APPEND") != Some("0")
        && kind == Kind::Stream && files.is_empty()
    {
        if let Some(result) = append_stream(runtime, pid, destination, source, sender, message, count) {
            if result.is_ok() && (notify_edge(runtime, destination, LINUX_POLLIN) || waiting) {
                if waiting {
                    runtime.unix_sockets.get_mut(destination).unwrap().wait_for_more = false;
                }
                runtime.unix_wake_targets.note_read(destination);
                runtime.readiness_changes |= READY_UNIX_READ;
            }
            #[cfg(target_os = "none")]
            if result.is_ok() && option_env!("NANAMI_UNIX_STREAM_APPEND_DIAG") == Some("1")
                && diagnostic_files_receiver(runtime, pid)
            {
                use core::sync::atomic::{AtomicBool, Ordering};
                static FILES: AtomicBool = AtomicBool::new(false);
                if !FILES.swap(true, Ordering::Relaxed) {
                    nanami_runtime::println!("[linux.unix] stream-append-files pid={} bytes={}", pid, count);
                }
            }
            return result;
        }
    }
    let data = if kind == Kind::Stream && files.is_empty() {
        let mut data = runtime.unix_sockets.get_mut(destination).unwrap().take_stream_buffer();
        let result = (|| {
            // A drained spare is empty. Amortize increasing small roundtrips
            // without growing beyond the endpoint's existing retention bound.
            // Fresh and large messages keep exact-sized allocation.
            if count > data.capacity() && data.capacity() != 0
                && count <= crate::state::unix_sockets::STREAM_SPARE_BYTES
            {
                let capacity = data.capacity().saturating_mul(2).max(count)
                    .min(crate::state::unix_sockets::STREAM_SPARE_BYTES);
                data.try_reserve_exact(capacity).map_err(|_| ENOMEM)?;
            }
            copy_in_append(runtime, pid, message, count, &mut data)
        })();
        if let Err(error) = result {
            // A late iovec fault exposes no packet and restores ownership of
            // the empty spare. No dispatch can change this destination here.
            runtime.unix_sockets.get_mut(destination).unwrap().recycle_stream_buffer(data);
            return Err(error);
        }
        data
    } else {
        copy_in(runtime, pid, message, count)?
    };
    runtime
        .unix_sockets
        .get_mut(destination)
        .unwrap()
        .packets
        .try_reserve(1)
        .map_err(|_| ENOMEM)?;
    // Only the successfully duplicated prefix belongs to the queue.
    for index in 0..files.len() {
        match duplicate_linux_file(runtime, files[index]) {
            Ok(file) => files[index] = file,
            Err(error) => {
                for file in files.into_iter().take(index) {
                    release_held(runtime, file);
                }
                return Err(error);
            }
        }
    }
    let target = runtime.unix_sockets.get_mut(destination).unwrap();
    let became_readable = target.packets.is_empty();
    target.wait_for_more = false;
    target.queued_bytes += count;
    target.queued_rights += files.len();
    target.packets.push_back(Packet {
        sender,
        data,
        offset: 0,
        rights: files,
        source,
    });
    // A blocking MSG_WAITALL call can park on a partially filled stream.
    let edge = notify_edge(runtime, destination, LINUX_POLLIN);
    if became_readable || edge || waiting {
        runtime.unix_wake_targets.note_read(destination);
        runtime.readiness_changes |= READY_UNIX_READ;
    }
    Ok(count)
}

fn writer_notification_needed(runtime: &Runtime, id: Word) -> bool {
    let Some(this) = runtime.unix_sockets.get(id) else { return true; };
    // Record sends may need more space even while POLLOUT is set. Ancillary
    // sends may need any number of rights slots. Keep those wakeups unchanged.
    if this.kind != Kind::Stream || this.queued_rights != 0
        || this.packets.len() >= QUEUE_MESSAGES
    {
        return true;
    }
    let Some(peer) = this.peer.and_then(|peer| runtime.unix_sockets.get(peer)) else { return true; };
    if peer.kind != Kind::Stream || peer.peer != Some(id) { return true; }
    // A plain stream send accepts a partial payload whenever any byte fits.
    // With packet/rights room too, it could not have parked for this queue.
    this.queued_bytes >= this.receive_limit.min(peer.send_limit)
}

fn receive(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    message: &Message,
    flags: Word,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    if flags & !(MSG_DONTWAIT | MSG_PEEK | MSG_TRUNC | MSG_CMSG_CLOEXEC | MSG_NOSIGNAL | MSG_WAITALL) != 0 {
        return Err(EOPNOTSUPP);
    }
    let capacity = length(message)?.min(QUEUE_BYTES);
    let this = socket(runtime, file.resource)?;
    if this.listening {
        return Err(EINVAL);
    }
    let datagram = this.kind != Kind::Stream;
    if capacity == 0 && !datagram {
        return empty_receive(runtime, pid, message);
    }
    if this.reset_pending && this.packets.is_empty() {
        runtime.unix_sockets.get_mut(file.resource).ok_or(EBADF)?.reset_pending = false;
        return disconnected(runtime, pid, file.resource, &context, ECONNRESET);
    }
    if this.read_closed {
        return empty_receive(runtime, pid, message);
    }
    if this.packets.is_empty() {
        if this.kind != Kind::Datagram {
            let peer = this.peer.and_then(|id| runtime.unix_sockets.get(id));
            if this.peer.is_none() {
                return Err(ENOTCONN);
            }
            if peer.is_none_or(|peer| peer.write_closed) {
                let result = empty_receive(runtime, pid, message)?;
                report_disconnect(runtime, pid, file.resource, context.args[0], context.number, 0);
                return Ok(result);
            }
        }
        return Err(EAGAIN);
    }
    // Plan the receive without copying payloads. Keep ancillary stream barriers
    // and leave every packet intact until payload and metadata copyout succeed.
    let mut queued = 0;
    let mut files = Vec::new();
    let mut source = Address::UNNAMED;
    let mut packet_length = 0;
    let sender = this.passcred.then(|| this.packets.front().unwrap().sender);
    for packet in &this.packets {
        // A single control record cannot describe two stream writers.
        if sender.is_some_and(|id| id != packet.sender) { break; }
        let count = (packet.data.len() - packet.offset).min(capacity - queued);
        if queued == 0 {
            source = packet.source;
            packet_length = packet.data.len() - packet.offset;
        }
        queued += count;
        if count != 0 || datagram {
            files.try_reserve(packet.rights.len()).map_err(|_| ENOMEM)?;
            files.extend_from_slice(&packet.rights);
        }
        // Ancillary data is a stream barrier, not a message framing protocol.
        if datagram || queued == capacity || !packet.rights.is_empty() {
            break;
        }
    }
    // Leave the prefix queued until a complete read is possible. Stop at
    // EOF, a control boundary or the bounded queue's backpressure limit.
    if !datagram && flags & (MSG_WAITALL | MSG_DONTWAIT) == MSG_WAITALL
        && !nonblocking(runtime, file) && queued < capacity && queued == this.queued_bytes
        && files.is_empty() && !this.reset_pending && this.packets.len() < QUEUE_MESSAGES
        && this.peer.and_then(|id| runtime.unix_sockets.get(id)).is_some_and(|peer| {
            !peer.write_closed && queued < this.receive_limit.min(peer.send_limit)
        })
    {
        runtime.unix_sockets.get_mut(file.resource).ok_or(EBADF)?.wait_for_more = true;
        return Err(EAGAIN);
    }
    let mut output_flags = if datagram && packet_length > capacity {
        MSG_TRUNC
    } else {
        0
    };
    // Linux delivers SCM_CREDENTIALS before SCM_RIGHTS. Budget for the
    // aligned header and payload before installing any new descriptors.
    let space = if message.header.is_some() && message.control != 0 {
        message.control_len
    } else { 0 };
    let cred_space = if sender.is_some() {
        if space < 28 { output_flags |= MSG_CTRUNC; }
        if space >= 16 { space.min(32) } else { 0 }
    } else { 0 };
    let available = ((space - cred_space).saturating_sub(16) / 4).min(RIGHTS_LIMIT);
    let mut descriptors = Vec::new();
    descriptors
        .try_reserve(files.len().min(available))
        .map_err(|_| ENOMEM)?;
    for file in files.iter().take(available) {
        let mut copy = match duplicate_linux_file(runtime, *file) {
            Ok(file) => file,
            Err(error) => {
                for fd in descriptors {
                    let _ = close_linux_fd(runtime, pid, fd);
                }
                return Err(error);
            }
        };
        copy.flags &= !LINUX_FD_CLOEXEC;
        if flags & MSG_CMSG_CLOEXEC != 0 {
            copy.flags |= LINUX_FD_CLOEXEC;
        }
        match runtime.allocate_linux_file(pid, copy, 0) {
            Some(fd) => descriptors.push(fd),
            None => {
                release_held(runtime, copy);
                break;
            }
        }
    }
    if descriptors.len() < files.len() {
        output_flags |= MSG_CTRUNC;
    }
    let output = (|| {
        #[cfg(target_os = "none")]
        if option_env!("NANAMI_UNIX_RECVMSG_DIAG") == Some("1")
            && diagnostic_files_receiver(runtime, pid)
        {
            use core::sync::atomic::{AtomicUsize, Ordering};
            // At most four lines, keyed by receive operation rather than PID
            // modulus. This diagnoses shape, never frequency or CPU cost.
            static REPORTED: AtomicUsize = AtomicUsize::new(0);
            let bit = match context.number {
                SYS_READ => 1,
                SYS_READV => 2,
                SYS_RECVFROM => 4,
                SYS_RECVMSG => 8,
                _ => 0,
            };
            if bit != 0 && REPORTED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
                let this = socket(runtime, file.resource)?;
                let first = this.packets.front().ok_or(EAGAIN)?;
                nanami_runtime::println!(
                    "[unix.files] recv-shape pid={} call={} iov={} queued={} first={} rights={} name={} header={}",
                    pid, context.number, message.vectors.parts().0.len(), queued,
                    first.data.len() - first.offset, files.len(), message.name != 0,
                    message.header.is_some(),
                );
            }
        }
        // The usual X11 receive has one bounded iovec, one queued packet and
        // no address/rights output. Keep borrowing that payload, and append
        // the result fields to the same ordered checked-copy request. Bound
        // it to one original chunk so a later EFAULT keeps scalar prefix
        // behavior; larger/scattered/ancillary messages retain the old path.
        if let Some(header) = message.header {
            if message.name == 0
                && cred_space == 0
                && files.is_empty()
                && message.vectors.parts().0.len() == 1
                && queued != 0
                && queued <= runtime.posix_scratch_size
            {
                let this = socket(runtime, file.resource)?;
                let packet = this.packets
                    .front()
                    .ok_or(EAGAIN)?;
                if queued <= packet.data.len() - packet.offset {
                    return write_receive_result(
                        runtime,
                        pid,
                        header,
                        0,
                        0,
                        output_flags as u32,
                        Some((
                            message.vectors.parts().0[0],
                            &packet.data[packet.offset..packet.offset + queued],
                        )),
                    );
                }
                if BATCH_COALESCED_RECVMSG {
                    // The legacy payload copy already gathers these bytes into
                    // one owned buffer and preflights one bounded chunk. Keep
                    // that exact chunk, then append metadata in the same order.
                    // Actual Files traffic includes64-byte coalesced receives.
                    // Keep small gathered bytes in bounded owned stack storage;
                    // larger chunks reuse owned transfer scratch, with the
                    // original fallible allocation if scratch is unavailable.
                    let mut small = [0u8; 256];
                    let large;
                    let data: &[u8] = if queued <= small.len() {
                        gather_payload(this, &mut small[..queued])?;
                        &small[..queued]
                    } else {
                        if let Some(scratch) = coalesced_scratch(runtime, this, queued)? {
                            scratch
                        } else {
                            large = coalesced_payload(this, queued)?;
                            &large
                        }
                    };
                    #[cfg(target_os = "none")]
                    if option_env!("NANAMI_UNIX_RECVMSG_DIAG") == Some("1") {
                        use core::sync::atomic::{AtomicBool, Ordering};
                        static REPORTED: AtomicBool = AtomicBool::new(false);
                        if !REPORTED.swap(true, Ordering::Relaxed) {
                            nanami_runtime::println!("[unix.recvmsg] coalesced-result-batch");
                        }
                        static FILES_REPORTED: AtomicBool = AtomicBool::new(false);
                        if diagnostic_files_receiver(runtime, pid)
                            && !FILES_REPORTED.swap(true, Ordering::Relaxed)
                        {
                            nanami_runtime::println!(
                                "[unix.files] coalesced-result-batch pid={} bytes={}", pid, queued,
                            );
                        }
                    }
                    return write_receive_result(
                        runtime, pid, header, 0, 0, output_flags as u32,
                        Some((message.vectors.parts().0[0], data)),
                    );
                }
            }
        }
        copy_queued_payload(runtime, pid, file.resource, message, queued)?;
        if context.number == SYS_RECVFROM {
            write_address(runtime, pid, source, message.name, message.name_len)?;
        }
        if let Some(header) = message.header {
            let address_len = if message.name == 0 { 0 } else { source.len };
            if address_len != 0 {
                unsafe {
                    core::ptr::copy_nonoverlapping(
                        source.bytes.as_ptr(),
                        runtime.posix_scratch as *mut u8,
                        source.len,
                    );
                }
                write_target_memory(runtime, pid, message.name, source.len.min(message.name_len))
                    .map_err(|_| EFAULT)?;
            }
            let mut control_len = cred_space;
            if cred_space != 0 || !descriptors.is_empty() {
                let len = 16 + descriptors.len() * 4;
                if !descriptors.is_empty() {
                    control_len = (cred_space + len.next_multiple_of(8)).min(space);
                }
                // At most 32 + CMSG_SPACE(SCM_MAX_FD * 4) bytes in the shared
                // transfer page. Format full credentials even for short copyout.
                let control = unsafe {
                    core::slice::from_raw_parts_mut(runtime.posix_scratch as *mut u8, control_len.max(28))
                };
                control.fill(0);
                if let Some(id) = sender {
                    let id = visible_credentials(runtime, pid, id)?;
                    control[..8].copy_from_slice(&(cred_space.min(28) as u64).to_ne_bytes());
                    control[8..12].copy_from_slice(&(LINUX_SOL_SOCKET as u32).to_ne_bytes());
                    control[12..16].copy_from_slice(&2u32.to_ne_bytes());
                    control[16..20].copy_from_slice(&id.pid.to_ne_bytes());
                    control[20..24].copy_from_slice(&id.uid.to_ne_bytes());
                    control[24..28].copy_from_slice(&id.gid.to_ne_bytes());
                }
                if !descriptors.is_empty() {
                    let rights = &mut control[cred_space..];
                    if header.freebsd {
                        rights[..4].copy_from_slice(&(len as u32).to_ne_bytes());
                        rights[4..8].copy_from_slice(&0xffffu32.to_ne_bytes());
                        rights[8..12].copy_from_slice(&1u32.to_ne_bytes());
                        rights[12..16].fill(0);
                    } else {
                        rights[..8].copy_from_slice(&(len as u64).to_ne_bytes());
                        rights[8..12].copy_from_slice(&(LINUX_SOL_SOCKET as u32).to_ne_bytes());
                        rights[12..16].copy_from_slice(&1u32.to_ne_bytes());
                    }
                    for (index, fd) in descriptors.iter().enumerate() {
                        rights[16 + index * 4..20 + index * 4]
                            .copy_from_slice(&(*fd as u32).to_ne_bytes());
                    }
                }
                write_target_memory(runtime, pid, message.control, control_len)
                    .map_err(|_| EFAULT)?;
            }
            write_receive_result(
                runtime,
                pid,
                header,
                address_len as u32,
                control_len,
                output_flags as u32,
                None,
            )?;
        }
        Ok(())
    })();
    if let Err(error) = output {
        for fd in descriptors {
            let _ = close_linux_fd(runtime, pid, fd);
        }
        return Err(error);
    }
    if flags & MSG_PEEK == 0 {
        let notify_writers = writer_notification_needed(runtime, file.resource);
        let mut remaining = queued;
        let mut collect_sockets = false;
        loop {
            let this = runtime.unix_sockets.get_mut(file.resource).unwrap();
            let packet = this.packets.front_mut().unwrap();
            let consumed = if datagram {
                packet.data.len() - packet.offset
            } else {
                remaining.min(packet.data.len() - packet.offset)
            };
            let rights = core::mem::take(&mut packet.rights);
            packet.offset += consumed;
            this.queued_bytes -= consumed;
            this.queued_rights -= rights.len();
            if packet.offset == packet.data.len() {
                let packet = this.packets.pop_front().unwrap();
                if !datagram && rights.is_empty() {
                    this.recycle_stream_buffer(packet.data);
                }
            }
            for file in rights {
                collect_sockets |= file.kind == LinuxFileKind::SocketUnix;
                release_held(runtime, file);
            }
            if datagram || consumed == remaining {
                break;
            }
            remaining -= consumed;
        }
        if collect_sockets {
            super::unix::collect(runtime);
        }
        let peer = socket(runtime, file.resource)?.peer;
        let edge = peer.is_some_and(|peer| notify_edge(runtime, peer, LINUX_POLLOUT));
        if notify_writers || edge {
            // A connected stream has exactly one possible sender. Datagram
            // and record capacity changes retain the broadcast fallback.
            let target = runtime.unix_sockets.get(file.resource).and_then(|this| {
                if this.kind != Kind::Stream { return None; }
                this.peer.filter(|id| runtime.unix_sockets.get(*id)
                    .is_some_and(|peer| peer.kind == Kind::Stream
                        && peer.peer == Some(file.resource)))
            });
            runtime.unix_wake_targets.note_write(target);
            runtime.readiness_changes |= READY_UNIX_WRITE;
        }
    }
    if flags & MSG_TRUNC != 0 && datagram {
        Ok(packet_length)
    } else {
        Ok(queued)
    }
}

fn disconnected(
    runtime: &mut Runtime,
    pid: Word,
    id: Word,
    context: &LinuxSyscallContext,
    errno: i32,
) -> Result<Word, i32> {
    report_disconnect(runtime, pid, id, context.args[0], context.number, errno);
    Err(errno)
}

fn write_receive_result(
    runtime: &Runtime,
    pid: Word,
    header: Header,
    address_len: u32,
    control_len: Word,
    flags: u32,
    payload: Option<(Word, &[u8])>,
) -> Result<(), i32> {
    let address_len = address_len.to_ne_bytes();
    let control_len = (control_len as u64).to_ne_bytes();
    let (width, result) = if header.freebsd {
        let mut bsd = 0u32;
        if flags & MSG_TRUNC as u32 != 0 { bsd |= 0x10; }
        if flags & MSG_CTRUNC as u32 != 0 { bsd |= 0x20; }
        (4, bsd)
    } else { (8, flags) };
    let flags = result.to_ne_bytes();
    let fields = [
        (header.address + 8, &address_len[..]),
        (header.address + 40, &control_len[..width]),
        (header.address + 40 + width, &flags[..]),
    ];
    if let Some(payload) = payload {
        super::guest_memory::copyout_owned_many(
            runtime,
            pid,
            &[payload, fields[0], fields[1], fields[2]],
        )
    } else {
        super::guest_memory::copyout_owned_many(runtime, pid, &fields)
    }
}

fn empty_receive(runtime: &mut Runtime, pid: Word, message: &Message) -> Result<Word, i32> {
    if let Some(header) = message.header {
        write_receive_result(runtime, pid, header, 0, 0, 0, None)?;
    }
    Ok(0)
}

pub(super) fn io(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    context: LinuxSyscallContext,
) -> Result<Word, i32> {
    let mut message = Message {
        vectors: Vectors::One { base: 0, length: 0 },
        control: 0,
        control_len: 0,
        name: 0,
        name_len: 0,
        header: None,
    };
    let a = context.args;
    let vector = match context.number {
        SYS_SENDMSG | SYS_RECVMSG => {
            let freebsd = runtime.managed_process(pid)
                .is_some_and(|p| p.personality == crate::state::OsPersonality::FreeBsd);
            let [name, len, iov, count, control, control_len] = if freebsd {
                // FreeBSD's int iovlen and socklen_t controllen occupy
                // only four bytes each. Never consume padding or flags.
                read_target_memory(runtime, pid, a[1], 48).map_err(|_| EFAULT)?;
                [read_shm_u64(runtime, 0), read_shm_u32(runtime, 8) as Word,
                 read_shm_u64(runtime, 16), read_shm_u32(runtime, 24) as Word,
                 read_shm_u64(runtime, 32), read_shm_u32(runtime, 40) as Word]
            } else {
                read_message_words(runtime, pid, a[1]).map_err(|_| EFAULT)?
            };
            message.name = name;
            message.name_len = len as u32 as Word;
            message.control = control;
            message.control_len = control_len;
            message.header = Some(Header { address: a[1], freebsd });
            Some((iov, count))
        }
        SYS_READV | SYS_WRITEV => Some((a[1], a[2])),
        _ => None,
    };
    if let Some((iov, count)) = vector {
        if count == 1 {
            let mut bases = [0; 1];
            let mut lengths = [0; 1];
            read_linux_iovecs(runtime, pid, iov, count, &mut bases, &mut lengths)?;
            message.vectors = Vectors::One { base: bases[0], length: lengths[0] };
        } else if count == 0 {
            let mut bases = [];
            let mut lengths = [];
            read_linux_iovecs(runtime, pid, iov, count, &mut bases, &mut lengths)?;
            message.vectors = Vectors::Many { bases: &[], lengths: &[] };
        } else {
            return io_many(runtime, pid, file, context, message, iov, count);
        }
    } else {
        message.vectors = Vectors::One { base: a[1], length: a[2] };
        if a[1] == 0 && a[2] != 0 {
            return Err(EFAULT);
        }
        if context.number == SYS_SENDTO || context.number == SYS_RECVFROM {
            message.name = a[4];
            message.name_len = a[5];
        }
    }
    transfer(runtime, pid, file, context, &message)
}

// Keep the maximum-sized arrays out of scalar and single-iovec stack frames.
#[inline(never)]
fn io_many(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    context: LinuxSyscallContext,
    metadata: Message<'_>,
    iov: Word,
    count: Word,
) -> Result<Word, i32> {
    let mut bases = [0; LINUX_IOV_MAX as usize];
    let mut lengths = [0; LINUX_IOV_MAX as usize];
    read_linux_iovecs(runtime, pid, iov, count, &mut bases, &mut lengths)?;
    let message = Message {
        vectors: Vectors::Many { bases: &bases[..count], lengths: &lengths[..count] },
        control: metadata.control,
        control_len: metadata.control_len,
        name: metadata.name,
        name_len: metadata.name_len,
        header: metadata.header,
    };
    transfer(runtime, pid, file, context, &message)
}

fn transfer(
    runtime: &mut Runtime,
    pid: Word,
    file: LinuxFile,
    context: LinuxSyscallContext,
    message: &Message<'_>,
) -> Result<Word, i32> {
    let flags = match context.number {
        SYS_SENDMSG | SYS_RECVMSG => context.args[2],
        SYS_SENDTO | SYS_RECVFROM => context.args[3],
        _ => 0,
    };
    match context.number {
        SYS_WRITE | SYS_WRITEV | SYS_SENDTO | SYS_SENDMSG => {
            send(runtime, pid, file, message, flags, &context)
        }
        _ => receive(runtime, pid, file, message, flags, context),
    }
}

pub(super) fn discard(runtime: &mut Runtime, id: Word) {
    if let Some(socket) = runtime.unix_sockets.get_mut(id) {
        drop(socket.take_stream_buffer());
        let packets = core::mem::take(&mut socket.packets);
        socket.queued_bytes = 0;
        socket.queued_rights = 0;
        for packet in packets {
            for file in packet.rights {
                release_held(runtime, file);
            }
        }
    }
    super::unix::collect(runtime);
}
