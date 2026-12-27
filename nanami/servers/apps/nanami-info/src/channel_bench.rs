//! Native cross-process transport test. The payload is a data pattern,
//! not a Vulkan workload. No draw or GPU acceleration is inferred.
use crate::{FixedText, SLOT_DISPLAY_SERVICE, SLOT_TIMER_SERVICE};
use core::fmt::Write;
use nanami_client::{
    exec,
    gpu::{
        channel::{Descriptor, VERSION},
        session::Session,
        transport::{Channel, Submission},
    },
    ipc::{self, process_slot_descriptor as port},
    registry,
    timer::{self, MonotonicReader},
};
use nanami_runtime::{self as rt, RequestError, Word};

const EXEC: Word = 26;
const LOCAL: Word = 28;
const REMOTE: Word = 29;
const PATH: &[u8] = b"/bin/nanami-info";
const DESC: Descriptor = Descriptor {
    version: VERSION,
    command_bytes: 4096,
    reply_bytes: 256,
    reserved: 0,
};
const SAMPLES: u32 = 64;
const BATCH: usize = 64;

fn check(value: bool) -> Result<(), RequestError> {
    value.then_some(()).ok_or(RequestError::Protocol)
}

fn spawn(exec: Word, shared: (Word, Word), identity: &str) -> Result<Word, RequestError> {
    let (base, size) = shared;
    let mut args = FixedText::new();
    write!(args, "nanami-info\0--gpu-peer\0{}\0", identity)
        .map_err(|_| RequestError::InvalidArgument)?;
    let args = args.as_bytes();
    let offset = PATH.len().next_multiple_of(8);
    let launch = 24 + args.len();
    check(base != 0 && size >= offset + launch)?;
    // The exec service consumes this fixed launch block on SPAWN.
    let bytes = unsafe { core::slice::from_raw_parts_mut(base as *mut u8, offset + launch) };
    bytes[..PATH.len()].copy_from_slice(PATH);
    for (field, value) in bytes[offset..].chunks_exact_mut(8).zip([16u64, 3, 0]) {
        field.copy_from_slice(&value.to_le_bytes());
    }
    bytes[offset + 24..].copy_from_slice(args);
    exec::exec_spawn_path_arguments(exec, 0, PATH.len(), offset, launch)
}

fn alarm(timer: Word, slot: Word) -> Result<(), RequestError> {
    let (now, hz) = timer::timer_service_monotonic_ticks(timer)?;
    check(hz != 0)?;
    let deadline = now
        .checked_add(hz.saturating_mul(5))
        .ok_or(RequestError::Protocol)?;
    timer::timer_service_set_alarm_ticks(timer, slot, Some(deadline))
}

fn notify_peer(channel: &mut Channel<'_>, data: &[u32]) -> Result<(), RequestError> {
    match channel.send.submit(data)? {
        Submission::Full => Err(RequestError::Protocol),
        Submission::Published { notify: true } => ipc::notification_notify(port(REMOTE)),
        Submission::Published { notify: false } => Ok(()),
    }
}

fn receive(channel: &mut Channel<'_>, output: &mut [u32]) -> Result<(), RequestError> {
    loop {
        let count = channel.receive.read(output)?;
        if count != 0 {
            return check(count == output.len());
        }
        if channel.receive.arm()? {
            let badge = ipc::notification_wait(port(LOCAL))?;
            check(badge & timer::TIMER_NOTIFICATION_IDENTIFIER_BIT == 0)?;
        }
    }
}

fn wait_connected() -> Result<(), RequestError> {
    let badge = ipc::notification_wait(port(LOCAL))?;
    check(badge & 1 != 0 && badge & timer::TIMER_NOTIFICATION_IDENTIFIER_BIT == 0)
}

fn exchange(session: &Session, child: Word, timer: Word) -> Result<[u128; 2], RequestError> {
    alarm(timer, LOCAL)?;
    wait_connected()?;
    rt::request_notification_port_copy(child, LOCAL, REMOTE, 1)?;
    let (buffer, bytes) = session.create_channel(child, DESC)?;
    let mut mapping = session.map(buffer, bytes)?;
    let mut channel = unsafe { Channel::from_mapping(&mapping, buffer as u64, DESC, false)? };
    ipc::notification_notify(port(REMOTE))?;
    let mut means = [0; 2];
    let mut clock = MonotonicReader::new();
    for (mean, count) in means.iter_mut().zip([1, BATCH]) {
        let (mut start, hz) = clock.sample(timer)?;
        check(hz != 0)?;
        for i in 0..=SAMPLES {
            let mut commands = [0; BATCH];
            let seed = (count as u32) << 16 | i;
            for (j, item) in commands[..count].iter_mut().enumerate() {
                *item = seed + j as u32;
            }
            notify_peer(&mut channel, &commands[..count])?;
            let mut reply = [0; 2];
            receive(&mut channel, &mut reply)?;
            check(reply == [seed, commands[..count].iter().sum()])?;
            if i == 0 {
                start = clock.sample(timer)?.0;
            }
        }
        let (end, freq) = clock.sample(timer)?;
        check(freq == hz && end > start)?;
        *mean = (end - start) as u128 * 1_000_000_000 / hz as u128 / SAMPLES as u128;
    }
    timer::timer_service_set_alarm_ticks(timer, LOCAL, None)?;
    session.unmap(&mut mapping)?;
    Ok(means)
}

pub fn run(display: Word, timer: Word, text: &mut impl Write) -> Result<(), RequestError> {
    let peers = match rt::process_arg(3) {
        None => 1,
        Some(bytes) => core::str::from_utf8(bytes)
            .ok()
            .and_then(|s| s.parse::<usize>().ok())
            .filter(|n| (1..=64).contains(n))
            .ok_or(RequestError::InvalidArgument)?,
    };
    let pid = rt::get_self_pid()?;
    registry::connect_exec_service(EXEC)?;
    rt::request_notification_port_create(LOCAL, 1)?;
    let shared = exec::exec_attach_shared_memory(port(EXEC), 4096)?;
    let mut sums = [0u128; 2];
    for i in 0..peers {
        if i != 0 {
            // The old child has exited and been reaped. A queued reply
            // badge must not be mistaken for the next peer's handshake.
            ipc::notification_poll(port(LOCAL))?;
        }
        let means = measure_peer(display, timer, pid, shared)?;
        for (sum, mean) in sums.iter_mut().zip(means) {
            *sum += mean;
        }
    }
    let averages = sums.map(|sum| sum / peers as u128);
    let _ = writeln!(
        text,
        "  IPC round trip ns (1/{} words, {} peers) {:?}",
        BATCH, peers, averages
    );
    Ok(())
}

fn measure_peer(
    display: Word,
    timer: Word,
    pid: Word,
    shared: (Word, Word),
) -> Result<[u128; 2], RequestError> {
    let mut session = Session::open(display)?;
    let mut name = FixedText::new();
    write!(name, "{}.{}", pid, session.id()).map_err(|_| RequestError::InvalidArgument)?;
    let name = core::str::from_utf8(name.as_bytes()).map_err(|_| RequestError::Protocol)?;
    let exec = port(EXEC);
    let child = spawn(exec, shared, name)?;
    let result = exchange(&session, child, timer);
    if result.is_err() {
        let _ = timer::timer_service_set_alarm_ticks(timer, LOCAL, None);
        let _ = exec::exec_process_kill(exec, child, 1);
    }
    let mut exited = false;
    let mut status = 0;
    for _ in 0..100 {
        (exited, status) = exec::exec_process_status(exec, child)?;
        if exited {
            break;
        }
        timer::timer_service_sleep_milliseconds(timer, 1)?;
    }
    if !exited {
        let _ = exec::exec_process_kill(exec, child, 1);
    }
    exec::exec_process_reap(exec, child)?;
    session.close()?;
    let means = result?;
    check(exited && status == 0)?;
    rt::println!(
        "[gpu.channel] PASS pid={} peer={} samples={} batch={} roundtrip-ns={:?}",
        pid,
        child,
        SAMPLES,
        BATCH,
        means
    );
    Ok(means)
}

pub fn peer() -> Result<(), RequestError> {
    let name = core::str::from_utf8(rt::process_arg(2).ok_or(RequestError::InvalidArgument)?)
        .map_err(|_| RequestError::InvalidArgument)?;
    let (pid, source) = name.split_once('.').ok_or(RequestError::InvalidArgument)?;
    let owner = pid
        .parse::<Word>()
        .map_err(|_| RequestError::InvalidArgument)?;
    let source = source
        .parse::<Word>()
        .map_err(|_| RequestError::InvalidArgument)?;
    registry::connect_display_service(SLOT_DISPLAY_SERVICE)?;
    registry::connect_timer_service(SLOT_TIMER_SERVICE)?;
    let timer = port(SLOT_TIMER_SERVICE);
    rt::request_notification_port_create(LOCAL, 1)?;
    rt::request_notification_port_copy(owner, LOCAL, REMOTE, 1)?;
    let mut session = Session::open(port(SLOT_DISPLAY_SERVICE))?;
    alarm(timer, LOCAL)?;
    ipc::notification_notify(port(REMOTE))?;
    wait_connected()?;
    let (alias, bytes) = session.accept_channel(source, owner, DESC)?;
    check(session.accept_channel(source, owner, DESC).is_err())?;
    let mut mapping = session.map(alias, bytes)?;
    session.release(alias)?;
    let mut channel = unsafe { Channel::from_mapping(&mapping, alias as u64, DESC, true)? };
    for count in [1, BATCH] {
        for i in 0..=SAMPLES {
            let mut commands = [0; BATCH];
            receive(&mut channel, &mut commands[..count])?;
            let seed = (count as u32) << 16 | i;
            for (j, item) in commands[..count].iter().enumerate() {
                check(*item == seed + j as u32)?;
            }
            notify_peer(&mut channel, &[seed, commands[..count].iter().sum()])?;
        }
    }
    timer::timer_service_set_alarm_ticks(timer, LOCAL, None)?;
    session.unmap(&mut mapping)?;
    session.close()
}
