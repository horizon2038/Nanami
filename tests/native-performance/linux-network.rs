//! Production Linux network ABI handlers; guest memory and native IPC mocked.
#![allow(dead_code)]
extern crate self as nanami_runtime;
extern crate self as nanami_client;
extern crate alloc;
type Word = usize;
#[path = "../../nanami/servers/apps/alter/shared/src/common/state/tcp_receive.rs"]
mod tcp_receive;
mod vfs { pub use nanami_uapi::vfs::*; }
mod state {
    pub(crate) use crate::tcp_receive;
    pub const LINUX_FD_MAX: usize = 64;
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/constants.rs"]
mod constants;
use constants::*;
const OS_RESPONSE_INVALID_ARGUMENT: Word = 1;
const OS_RESPONSE_PERMISSION_DENIED: Word = 2;
const OS_RESPONSE_ILLEGAL_OPERATION: Word = 3;
const OS_RESPONSE_INVALID_DESCRIPTOR: Word = 4;
#[derive(Debug, Clone, Copy)]
enum RequestError {
    InvalidArgument,
    Unsupported,
    Status(Word),
    Transport,
    Protocol,
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/errors.rs"]
mod errors;
use errors::*;

mod readiness_tests {
    use super::*;
    use std::cell::RefCell;
    #[derive(Clone, Copy, PartialEq)]
    enum LinuxFileKind { SocketTcp, SocketUdp, SocketTcpListener, SocketIcmp }
    #[derive(Clone, Copy)]
    struct LinuxFile { kind: LinuxFileKind, posix_fd: Word, peer_ip: u32, peer_port: u16, local_port: u16 }
    struct Runtime { network_port: Word, saved: Option<LinuxFile>, tcp_receive: tcp_receive::TcpReceive }
    impl Runtime {
        fn update_socket_file(&mut self, _: Word, _: Word, file: LinuxFile) -> bool {
            self.saved = Some(file);
            true
        }
    }
    mod net {
        use super::*;
        pub use nanami_uapi::net::*;
        thread_local! {
            pub static CONNECT: RefCell<Result<Word, RequestError>> = const { RefCell::new(Ok(0)) };
            pub static READY: RefCell<Result<Word, RequestError>> = const { RefCell::new(Ok(0)) };
        }
        pub fn net_service_tcp_connect(_: Word, _: u16, _: u32, _: u16) -> Result<Word, RequestError> {
            CONNECT.with(|value| *value.borrow())
        }
        pub fn net_service_readiness(_: Word, _: Word, _: Word) -> Result<Word, RequestError> {
            READY.with(|value| *value.borrow())
        }
    }
    mod production {
        include!(concat!(env!("CARGO_MANIFEST_DIR"), "/../../nanami/servers/apps/alter/shared/src/personality/linux/socket_readiness.rs"));
    }
    #[test]
    fn pending_connect_backpressure_stays_pending_then_becomes_ready() {
        let mut runtime = Runtime { network_port: 1, saved: None, tcp_receive: tcp_receive::TcpReceive::new() };
        let file = LinuxFile { kind: LinuxFileKind::SocketTcp, posix_fd: 0,
            local_port: 49152, peer_ip: 0x0a000202, peer_port: 443 };
        for response in [Ok(0), Err(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION)),
            Err(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK))]
        {
            net::CONNECT.with(|value| *value.borrow_mut() = response);
            assert_eq!(production::socket_readiness(&mut runtime, 1, 3, file), Ok(0));
            assert!(runtime.saved.is_none());
        }
        net::CONNECT.with(|value| *value.borrow_mut() = Ok(77));
        net::READY.with(|value| *value.borrow_mut() = Ok(net::NET_READY_WRITE));
        assert_eq!(production::socket_readiness(&mut runtime, 1, 3, file), Ok(LINUX_POLLOUT | LINUX_POLLWRNORM));
        assert_eq!(runtime.saved.unwrap().posix_fd, 77);
    }
    #[test]
    fn transient_readiness_is_not_a_select_error_but_real_errors_are_preserved() {
        let mut runtime = Runtime { network_port: 1, saved: None, tcp_receive: tcp_receive::TcpReceive::new() };
        let file = LinuxFile { kind: LinuxFileKind::SocketTcp, posix_fd: 77,
            local_port: 49152, peer_ip: 0x0a000202, peer_port: 443 };
        net::READY.with(|value| *value.borrow_mut() = Err(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK)));
        assert_eq!(production::socket_readiness(&mut runtime, 1, 3, file), Ok(0));
        net::READY.with(|value| *value.borrow_mut() = Err(RequestError::Transport));
        assert_eq!(production::socket_readiness(&mut runtime, 1, 3, file), Err(ENETDOWN));
        net::READY.with(|value| *value.borrow_mut() = Err(RequestError::Status(OS_RESPONSE_PERMISSION_DENIED)));
        assert_eq!(production::socket_readiness(&mut runtime, 1, 3, file), Err(EACCES));
    }

    #[test]
    fn buffered_tcp_readiness_retains_native_write_hangup_and_error_flags() {
        let mut runtime = Runtime { network_port: 1, saved: None, tcp_receive: tcp_receive::TcpReceive::new() };
        let file = LinuxFile { kind: LinuxFileKind::SocketTcp, posix_fd: 77,
            local_port: 49152, peer_ip: 0x0a000202, peer_port: 443 };
        assert!(runtime.tcp_receive.prepare(77, 16));
        assert!(runtime.tcp_receive.fill(77, b"buffered"));
        let native = net::NET_READY_WRITE | net::NET_READY_HANGUP | net::NET_READY_ERROR;
        net::READY.with(|value| *value.borrow_mut() = Ok(native));
        let expected = LINUX_POLLIN | LINUX_POLLRDNORM | LINUX_POLLOUT | LINUX_POLLWRNORM
            | LINUX_POLLHUP | LINUX_POLLERR | LINUX_POLLRDHUP;
        assert_eq!(production::socket_readiness(&mut runtime, 1, 3, file), Ok(expected));
        net::READY.with(|value| *value.borrow_mut() = Err(RequestError::Transport));
        assert_eq!(production::socket_readiness(&mut runtime, 1, 3, file), Err(ENETDOWN));

        // After SO_ERROR or receive has delivered ECONNRESET, poll still
        // reports EOF and hangup without reporting a second pending error.
        assert!(runtime.tcp_receive.set_state(77, tcp_receive::StreamState::Closed));
        assert_eq!(production::socket_readiness(&mut runtime, 2, 4, file),
                   Ok(expected & !LINUX_POLLERR));
    }
}

#[test]
fn storage_errors_preserve_directory_and_transport_failures() {
    assert_eq!(map_request_error(RequestError::Transport), EIO);
    assert_eq!(map_request_error(RequestError::Status(OS_RESPONSE_ILLEGAL_OPERATION)), EIO);
    assert_eq!(map_request_error(RequestError::Status(vfs::VFS_RESPONSE_NOT_DIRECTORY)), ENOTDIR);
    assert_eq!(map_request_error(RequestError::Status(vfs::VFS_RESPONSE_IS_DIRECTORY)), EISDIR);
    assert_eq!(map_request_error(RequestError::Status(vfs::VFS_RESPONSE_NOT_EMPTY)), ENOTEMPTY);
}
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/proc_net.rs"]
mod proc_net;
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/socket_ioctl.rs"]
mod socket_ioctl;
struct Runtime {
    network_port: Word,
    network_shm: Word,
    network_shm_size: Word,
    posix_scratch: Word,
    sent: Vec<Vec<u8>>,
    received: Vec<u8>,
    fail_send: Option<usize>,
}

#[derive(Clone, Copy)]
enum LinuxFileKind { SocketUdp, SocketTcp, SocketIcmp }
struct LinuxFile { kind: LinuxFileKind }
impl Runtime {
    fn linux_file(&self, _: Word, fd: Word) -> Option<LinuxFile> {
        match fd {
            3 => Some(LinuxFile { kind: LinuxFileKind::SocketUdp }),
            4 => Some(LinuxFile { kind: LinuxFileKind::SocketTcp }),
            _ => None,
        }
    }
}
mod unix { pub const MSG_PEEK: usize = 2; pub const MSG_CMSG_CLOEXEC: usize = 0x4000_0000; }
#[path = "../../nanami/servers/apps/alter/shared/src/personality/linux/message_io.rs"]
mod message_io;
fn read_shm_u32(runtime: &Runtime, offset: Word) -> u32 {
    unsafe { ((runtime.posix_scratch + offset) as *const u32).read_unaligned() }
}
fn read_shm_u64(runtime: &Runtime, offset: Word) -> Word {
    unsafe { ((runtime.posix_scratch + offset) as *const u64).read_unaligned() as Word }
}
fn copyin_into(_: &Runtime, _: Word, source: Word, destination: Word, bytes: Word) -> Result<(), i32> {
    if bytes != 0 && (source == 0 || destination == 0) { return Err(EFAULT); }
    if bytes != 0 { unsafe { std::ptr::copy(source as *const u8, destination as *mut u8, bytes); } }
    Ok(())
}
fn copyout_from(runtime: &Runtime, pid: Word, destination: Word, source: Word, bytes: Word) -> Result<(), i32> {
    copyin_into(runtime, pid, source, destination, bytes)
}
fn copyout_owned(runtime: &Runtime, pid: Word, destination: Word, bytes: &[u8]) -> Result<(), i32> {
    copyout_from(runtime, pid, destination, bytes.as_ptr() as Word, bytes.len())
}
fn write_u32_to_target(runtime: &Runtime, pid: Word, address: Word, value: u32) -> Result<(), i32> {
    copyout_from(runtime, pid, address, value.to_le_bytes().as_ptr() as Word, 4)
}
fn read_linux_iovecs<const N: usize>(_: &mut Runtime, _: Word, iov: Word, count: Word, bases: &mut [Word; N], lengths: &mut [Word; N]) -> Result<(), i32> {
    if count > N || (iov == 0 && count != 0) { return Err(EFAULT); }
    for index in 0..count {
        unsafe {
            bases[index] = ((iov + index * 16) as *const Word).read_unaligned();
            lengths[index] = ((iov + index * 16 + 8) as *const Word).read_unaligned();
        }
    }
    Ok(())
}
fn sys_sendmsg(runtime: &mut Runtime, pid: Word, fd: Word, address: Word, flags: Word) -> Result<Word, i32> {
    message_io::send(runtime, pid, fd, address, flags)
}
mod socket_io {
    use super::*;
    pub fn socket_send_payload(runtime: &mut Runtime, _: Word, _: Word, bytes: Word, _: Word, _: Word,
        load: impl Fn(&Runtime, Word, Word) -> Result<(), i32>) -> Result<Word, i32> {
        if runtime.fail_send == Some(runtime.sent.len()) { return Err(EAGAIN); }
        load(runtime, 0, bytes)?;
        let packet = unsafe { std::slice::from_raw_parts(runtime.network_shm as *const u8, bytes) }.to_vec();
        runtime.sent.push(packet);
        Ok(bytes)
    }
    pub fn socket_recv_payload(runtime: &mut Runtime, _: Word, _: Word, _: LinuxFile, bytes: Word, flags: Word, _: Word, _: Word,
        store: impl Fn(&Runtime, &[u8]) -> Result<(), i32>) -> Result<Word, i32> {
        let bytes = bytes.min(runtime.received.len());
        store(runtime, &runtime.received[..bytes])?;
        if flags & unix::MSG_PEEK == 0 { runtime.received.drain(..bytes); }
        Ok(bytes)
    }
}
fn ensure_network(_: &mut Runtime) -> Result<(), i32> {
    Ok(())
}
fn read_message_words(r: &Runtime, pid: Word, address: Word) -> Result<[Word; 6], i32> {
    read_target_memory(r, pid, address, 56)?;
    Ok(core::array::from_fn(|i| read_shm_u64(r, i * 8)))
}
fn read_target_memory(runtime: &Runtime, _: Word, address: Word, len: Word) -> Result<(), i32> {
    if address == 0 || address.checked_add(len).is_none() {
        return Err(EFAULT);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(address as *const u8, runtime.posix_scratch as *mut u8, len);
    }
    Ok(())
}
fn write_target_memory(runtime: &Runtime, _: Word, address: Word, len: Word) -> Result<(), i32> {
    if address == 0 {
        return Err(EFAULT);
    }
    unsafe {
        std::ptr::copy_nonoverlapping(runtime.posix_scratch as *const u8, address as *mut u8, len);
    }
    Ok(())
}
mod net {
    use super::*;
    thread_local! { pub static MASK: std::cell::Cell<[u8; 4]> = const { std::cell::Cell::new([255, 255, 255, 0]) }; }
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../nanami/servers/uapi/src/net.rs"
    ));
    pub fn net_service_ipv4_config(_: Word) -> Result<([u8; 4], [u8; 4], [u8; 4]), RequestError> {
        Ok(([192, 168, 1, 26], [192, 168, 1, 1], [192, 168, 1, 1]))
    }
    thread_local! { pub static ONLINE: std::cell::Cell<bool> = const { std::cell::Cell::new(true) }; }
    pub fn net_service_link(port: Word) -> Result<([u8; 6], bool), RequestError> {
        Ok((net_service_mac_address(port)?, ONLINE.get()))
    }
    pub fn net_service_mac_address(_: Word) -> Result<[u8; 6], RequestError> {
        Ok([2, 3, 4, 5, 6, 7])
    }
    pub fn net_service_ipv4_netmask(_: Word) -> Result<[u8; 4], RequestError> {
        Ok(MASK.get())
    }
    pub fn net_service_arp_snapshot(_: Word, _: Word, _: Word) -> Result<Word, RequestError> {
        Ok(0)
    }
}
fn setup() -> (Box<[u8; 4096]>, Runtime) {
    let mut memory = Box::new([0u8; 4096]);
    let runtime = Runtime {
        network_port: 1,
        network_shm: 0,
        network_shm_size: 0,
        posix_scratch: memory.as_mut_ptr() as Word,
        sent: Vec::new(), received: Vec::new(), fail_send: None,
    };
    (memory, runtime)
}

#[test]
fn sendmmsg_writes_each_length_and_preserves_partial_success() {
    let (_memory, mut runtime) = setup();
    let mut network = [0; 64];
    runtime.network_shm = network.as_mut_ptr() as Word;
    runtime.network_shm_size = network.len();
    let first = b"dns-A";
    let second = b"dns-AAAA";
    let iov = [[first.as_ptr() as Word, first.len()], [second.as_ptr() as Word, second.len()]];
    let mut messages = [[0usize; 8]; 2];
    for index in 0..2 { messages[index][2] = iov[index].as_ptr() as Word; messages[index][3] = 1; }
    assert_eq!(message_io::send_many(&mut runtime, 1, 3, messages.as_ptr() as Word, 2, 0), Ok(2));
    assert_eq!(runtime.sent, [first.to_vec(), second.to_vec()]);
    assert_eq!([messages[0][7], messages[1][7]], [first.len(), second.len()]);
    runtime.sent.clear(); runtime.fail_send = Some(1); messages[1][7] = 0;
    assert_eq!(message_io::send_many(&mut runtime, 1, 3, messages.as_ptr() as Word, 2, 0), Ok(1));
    assert_eq!(messages[1][7], 0);
    runtime.sent.clear(); runtime.fail_send = Some(0);
    assert_eq!(message_io::send_many(&mut runtime, 1, 3, messages.as_ptr() as Word, 2, 0), Err(EAGAIN));
}

#[test]
fn ipv4_message_io_gathers_and_scatters_without_retaining_guest_headers() {
    let (_memory, mut runtime) = setup();
    let mut network = [0; 64];
    runtime.network_shm = network.as_mut_ptr() as Word; runtime.network_shm_size = network.len();
    let first = b"one"; let second = b"two";
    let iov = [[first.as_ptr() as Word, first.len()], [second.as_ptr() as Word, second.len()]];
    let mut message = [0usize; 7]; message[2] = iov.as_ptr() as Word; message[3] = 2;
    assert_eq!(message_io::send(&mut runtime, 1, 3, message.as_ptr() as Word, 0), Ok(6));
    assert_eq!(runtime.sent, [b"onetwo".to_vec()]);
    let mut left = [0; 2]; let mut right = [0; 4];
    let iov = [[left.as_mut_ptr() as Word, left.len()], [right.as_mut_ptr() as Word, right.len()]];
    message[2] = iov.as_ptr() as Word;
    message[5] = 128; // receive ancillary capacity, not transmit ancillary data
    runtime.received = b"answer".to_vec();
    assert_eq!(message_io::recv(&mut runtime, 1, 3, message.as_mut_ptr() as Word, 0x40), Ok(6));
    assert_eq!(&left, b"an"); assert_eq!(&right, b"swer"); assert_eq!(message[5], 0);
}

#[test]
fn tcp_recvmsg_peeks_across_vectors_without_consuming_input() {
    let (_memory, mut runtime) = setup();
    let mut left = [0u8; 2];
    let mut right = [0u8; 3];
    let iov = [[left.as_mut_ptr() as Word, left.len()], [right.as_mut_ptr() as Word, right.len()]];
    let mut message = [0usize; 7];
    message[2] = iov.as_ptr() as Word;
    message[3] = iov.len();
    let header = message.as_mut_ptr() as Word;
    runtime.received = b"HTTP/1".to_vec();
    assert_eq!(message_io::recv(&mut runtime, 1, 3, header, unix::MSG_PEEK), Err(EOPNOTSUPP));
    for flags in [unix::MSG_PEEK | 0x40, unix::MSG_PEEK, 0] {
        left.fill(0);
        right.fill(0);
        assert_eq!(message_io::recv(&mut runtime, 1, 4, header, flags), Ok(5));
        assert_eq!(&left, b"HT");
        assert_eq!(&right, b"TP/");
    }
    assert_eq!(runtime.received, b"1");
}

#[test]
fn message_io_rejects_bad_vectors_and_unsupported_flags_before_sending() {
    let (_memory, mut runtime) = setup();
    assert_eq!(message_io::send(&mut runtime, 1, 3, 0, 0), Err(EFAULT));
    let mut message = [0usize; 7]; message[3] = LINUX_IOV_MAX + 1;
    assert_eq!(message_io::send(&mut runtime, 1, 3, message.as_ptr() as Word, 0), Err(EMSGSIZE));
    assert_eq!(message_io::send(&mut runtime, 1, 3, message.as_ptr() as Word, 2), Err(EOPNOTSUPP));
    assert_eq!(message_io::send_many(&mut runtime, 1, 3, usize::MAX, 1, 0), Err(EFAULT));
    assert!(runtime.sent.is_empty());
}
#[test]
fn link_flags_report_carrier_on_the_full_width_route_interface() {
    let (_memory, mut runtime) = setup();
    let loopback = socket_ioctl::link_flags(1, false);
    assert_eq!(loopback, 0x1_0049);
    for (online, expected) in [(true, 0x1_1043), (false, 0x1002), (true, 0x1_1043)] {
        net::ONLINE.set(online);
        assert_eq!(socket_ioctl::link_flags(2, online), expected);
        let mut data = [0u8; 40];
        data[..4].copy_from_slice(b"eth0");
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8913, data.as_mut_ptr() as Word).unwrap();
        assert_eq!(&data[16..18], &(expected as u16).to_le_bytes());
        assert_eq!(&data[18..20], &[0, 0]);
    }
}

#[test]
fn interface_queries_follow_linux_ifreq_layout() {
    let (_memory, mut runtime) = setup();
    for (request, expected) in [
        (0x8933, vec![2, 0, 0, 0]),
        (0x8913, vec![0x43, 0x10]),
        (0x8921, 1500u32.to_le_bytes().to_vec()),
        (0x8927, vec![1, 0, 2, 3, 4, 5, 6, 7]),
        (0x8915, vec![2, 0, 0, 0, 192, 168, 1, 26]),
        (0x8919, vec![2, 0, 0, 0, 192, 168, 1, 255]),
        (0x891b, vec![2, 0, 0, 0, 255, 255, 255, 0]),
    ] {
        let mut data = [0u8; 40];
        data[..4].copy_from_slice(b"eth0");
        assert_eq!(
            socket_ioctl::sys_socket_ioctl(&mut runtime, 1, request, data.as_mut_ptr() as Word),
            Ok(0)
        );
        assert_eq!(&data[16..16 + expected.len()], &expected);
        assert_eq!(&data[..4], b"eth0");
    }
}

#[test]
fn interface_mask_and_broadcast_follow_native_dhcp_configuration() {
    let (_memory, mut runtime) = setup();
    for (mask, broadcast) in [
        ([255, 255, 254, 0], [192, 168, 1, 255]),
        ([255, 255, 255, 128], [192, 168, 1, 127]),
        ([255, 255, 0, 0], [192, 168, 255, 255]),
    ] {
        net::MASK.set(mask);
        for (request, expected) in [(0x891b, mask), (0x8919, broadcast)] {
            let mut data = [0xa5u8; 40];
            data[..5].copy_from_slice(b"eth0\0");
            let before = data;
            assert_eq!(
                socket_ioctl::sys_socket_ioctl(&mut runtime, 1, request, data.as_mut_ptr() as Word),
                Ok(0)
            );
            assert_eq!(&data[20..24], &expected);
            assert_eq!(&data[..16], &before[..16]);
            assert_eq!(&data[32..], &before[32..]);
        }
    }
    net::MASK.set([255, 255, 255, 0]);
}

#[test]
fn tx_queue_length_is_a_linux_int_and_preserves_the_rest_of_ifreq() {
    let (_memory, mut runtime) = setup();
    for name in [b"lo\0".as_slice(), b"eth0\0".as_slice()] {
        let mut data = [0xa5u8; 40];
        data[..name.len()].copy_from_slice(name);
        let before = data;
        assert_eq!(
            socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8942, data.as_mut_ptr() as Word),
            Ok(0)
        );
        assert_eq!(i32::from_le_bytes(data[16..20].try_into().unwrap()), 0);
        assert_eq!(&data[..16], &before[..16]);
        assert_eq!(&data[20..], &before[20..]);
    }
    let mut data = [0u8; 40];
    data[..4].copy_from_slice(b"eth9");
    assert_eq!(
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8942, data.as_mut_ptr() as Word),
        Err(ENODEV)
    );
    assert_eq!(
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8942, 0),
        Err(EFAULT)
    );
    // The getter must not silently enable an unimplemented setter.
    assert_eq!(
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8943, data.as_mut_ptr() as Word),
        Err(ENOTTY)
    );
}
#[test]
fn interface_list_null_query_and_short_buffers() {
    let (_memory, mut runtime) = setup();
    let mut conf = [0u8; 16];
    assert_eq!(
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8912, conf.as_mut_ptr() as Word),
        Ok(0)
    );
    assert_eq!(conf[0], 80);
    for capacity in [0, 39, 40, 79, 80, 100] {
        let mut entries = [0xa5u8; 100];
        conf[..4].copy_from_slice(&(capacity as i32).to_le_bytes());
        conf[8..].copy_from_slice(&(entries.as_mut_ptr() as u64).to_le_bytes());
        assert_eq!(
            socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8912, conf.as_mut_ptr() as Word),
            Ok(0)
        );
        let copied = (capacity / 40).min(2) * 40;
        assert_eq!(conf[0] as usize, copied);
        assert!(entries[copied..].iter().all(|v| *v == 0xa5));
        if copied >= 40 {
            assert_eq!(&entries[..3], b"lo\0");
        }
        if copied == 80 {
            assert_eq!(&entries[40..45], b"eth0\0");
        }
    }
}
#[test]
fn interface_name_errors_and_unsupported_mutations() {
    let (_memory, mut runtime) = setup();
    let mut data = [0u8; 40];
    data[16] = 1;
    let address = data.as_mut_ptr() as Word;
    assert_eq!(
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8910, address),
        Ok(0)
    );
    assert_eq!(&data[..3], b"lo\0");
    data[..5].copy_from_slice(b"eth9\0");
    assert_eq!(
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8933, address),
        Err(ENODEV)
    );
    assert_eq!(
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8914, address),
        Err(ENOTTY)
    );
    assert_eq!(
        socket_ioctl::sys_socket_ioctl(&mut runtime, 1, 0x8915, 0),
        Err(EFAULT)
    );
}
#[test]
fn proc_arp_formats_linux_columns_without_fabricating_neighbors() {
    let mut text = [0u8; 4096];
    let length = proc_net::format_arp(&[], &mut text).unwrap();
    assert_eq!(
        std::str::from_utf8(&text[..length])
            .unwrap()
            .lines()
            .count(),
        1
    );
    let record = [192, 168, 1, 1, 2, 3, 4, 5, 6, 7, 0, 0];
    let length = proc_net::format_arp(&record, &mut text).unwrap();
    assert_eq!(
        std::str::from_utf8(&text[..length])
            .unwrap()
            .lines()
            .nth(1)
            .unwrap()
            .split_whitespace()
            .collect::<Vec<_>>(),
        vec![
            "192.168.1.1",
            "0x1",
            "0x2",
            "02:03:04:05:06:07",
            "*",
            "eth0"
        ]
    );
    assert!(proc_net::format_arp(&record, &mut [0; 1]).is_err());
}
