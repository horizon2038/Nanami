//! IPv4 msghdr scatter/gather and sendmmsg; reuse the ordinary socket transport.
use super::*;

const MMSG_BYTES: Word = 64; // LP64 msghdr (56) + msg_len (4) + padding
const MMSG_MAX: Word = 1024; // Linux UIO_MAXIOV, not an allocated array
const MSG_DONTWAIT: Word = 0x40;
const MSG_NOSIGNAL: Word = 0x4000;

struct Message {
    name: Word,
    name_len: Word,
    bases: [Word; LINUX_IOV_MAX],
    lengths: [Word; LINUX_IOV_MAX],
    count: Word,
    bytes: Word,
    control_len: Word,
}

fn message(runtime: &mut Runtime, pid: Word, address: Word) -> Result<Message, i32> {
    let [name, name_len, iov, count, _, control_len] = read_message_words(runtime, pid, address)?;
    let name_len = name_len as u32 as Word;
    if count > LINUX_IOV_MAX {
        return Err(EMSGSIZE);
    }
    let mut message = Message {
        name,
        name_len,
        bases: [0; LINUX_IOV_MAX],
        lengths: [0; LINUX_IOV_MAX],
        count,
        bytes: 0,
        control_len,
    };
    read_linux_iovecs(
        runtime,
        pid,
        iov,
        count,
        &mut message.bases,
        &mut message.lengths,
    )?;
    for &length in &message.lengths[..count] {
        message.bytes = message
            .bytes
            .checked_add(length)
            .filter(|bytes| *bytes <= isize::MAX as Word)
            .ok_or(EMSGSIZE)?;
    }
    Ok(message)
}

fn ipv4_socket(runtime: &Runtime, pid: Word, fd: Word) -> Result<LinuxFile, i32> {
    let file = runtime.linux_file(pid, fd).ok_or(EBADF)?;
    if !matches!(
        file.kind,
        LinuxFileKind::SocketUdp | LinuxFileKind::SocketTcp | LinuxFileKind::SocketIcmp
    ) {
        return Err(EOPNOTSUPP);
    }
    Ok(file)
}

pub(super) fn send(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    address: Word,
    flags: Word,
) -> Result<Word, i32> {
    ipv4_socket(runtime, pid, fd)?;
    if flags & !(MSG_DONTWAIT | MSG_NOSIGNAL) != 0 {
        return Err(EOPNOTSUPP);
    }
    let message = message(runtime, pid, address)?;
    if message.control_len != 0 {
        return Err(EOPNOTSUPP); // No IPv4 transmit ancillary messages.
    }
    super::socket_io::socket_send_payload(
        runtime,
        pid,
        fd,
        message.bytes,
        message.name,
        message.name_len,
        |runtime, mut offset, bytes| {
            if bytes > runtime.network_shm_size {
                return Err(EMSGSIZE);
            }
            let mut copied = 0;
            for index in 0..message.count {
                let length = message.lengths[index];
                if offset >= length {
                    offset -= length;
                    continue;
                }
                let chunk = (bytes - copied).min(length - offset);
                let source = message.bases[index].checked_add(offset).ok_or(EFAULT)?;
                copyin_into(runtime, pid, source, runtime.network_shm + copied, chunk)?;
                copied += chunk;
                offset = 0;
                if copied == bytes {
                    break;
                }
            }
            Ok(())
        },
    )
}

pub(super) fn recv(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    address: Word,
    flags: Word,
) -> Result<Word, i32> {
    let file = ipv4_socket(runtime, pid, fd)?;
    if flags & !(MSG_DONTWAIT | super::unix::MSG_CMSG_CLOEXEC | super::unix::MSG_PEEK) != 0
        || flags & super::unix::MSG_PEEK != 0 && !matches!(file.kind, LinuxFileKind::SocketTcp)
    {
        return Err(EOPNOTSUPP);
    }
    let message = message(runtime, pid, address)?;
    let name_len_address = if message.name == 0 {
        0
    } else {
        address.checked_add(8).ok_or(EFAULT)?
    };
    let received = super::socket_io::socket_recv_payload(
        runtime,
        pid,
        fd,
        file,
        message.bytes,
        flags,
        message.name,
        name_len_address,
        |runtime, bytes| {
            let mut copied = 0;
            for index in 0..message.count {
                let chunk = message.lengths[index].min(bytes.len() - copied);
                super::copyout_owned(runtime, pid, message.bases[index], &bytes[copied..copied + chunk])?;
                copied += chunk;
                if copied == bytes.len() {
                    break;
                }
            }
            Ok(())
        },
    )?;
    copyout_from(
        runtime,
        pid,
        address.checked_add(40).ok_or(EFAULT)?,
        0u64.to_le_bytes().as_ptr() as Word,
        8,
    )?;
    write_u32_to_target(runtime, pid, address.checked_add(48).ok_or(EFAULT)?, 0)?;
    if message.name == 0 {
        write_u32_to_target(runtime, pid, address.checked_add(8).ok_or(EFAULT)?, 0)?;
    }
    Ok(received)
}

pub(super) fn send_many(
    runtime: &mut Runtime,
    pid: Word,
    fd: Word,
    messages: Word,
    count: Word,
    flags: Word,
) -> Result<Word, i32> {
    let mut sent = 0;
    while sent < count.min(MMSG_MAX) {
        let result = (|| {
            let message = messages.checked_add(sent * MMSG_BYTES).ok_or(EFAULT)?;
            let bytes = sys_sendmsg(runtime, pid, fd, message, flags)?;
            write_u32_to_target(
                runtime,
                pid,
                message.checked_add(LINUX_MSGHDR_LEN).ok_or(EFAULT)?,
                bytes as u32,
            )?;
            Ok(())
        })();
        if let Err(error) = result {
            if sent != 0 {
                return Ok(sent);
            }
            return Err(error);
        }
        sent += 1;
    }
    Ok(sent)
}
