use super::*;
use nanami_client::net::{
    net_device_recv, net_device_recv_batch, NET_DEVICE_RX_BATCH_MAX, NET_DEVICE_RX_FRAME_MAX,
    NET_DEVICE_RX_SLOT_STRIDE,
};

// Keep batch records separate from the TX area: processing an RX frame may
// synchronously construct and transmit its ACK in BACKEND_TX_OFFSET.
const RX_BATCH_OFFSET: Word = 0x2000;
const _: () = assert!(BACKEND_TX_OFFSET + NET_DEVICE_RX_FRAME_MAX <= RX_BATCH_OFFSET);
const _: () = assert!(
    RX_BATCH_OFFSET + NET_DEVICE_RX_BATCH_MAX * NET_DEVICE_RX_SLOT_STRIDE <= BACKEND_SHM_BYTES
);
const _: () = assert!(
    RX_BATCH_OFFSET + NET_DEVICE_RX_BATCH_MAX * NET_DEVICE_RX_SLOT_STRIDE
        <= super::backend_tx::OFFSET
);
const _: () = assert!(super::backend_tx::END <= BACKEND_SHM_BYTES);

pub(super) fn pump_backend(runtime: &mut NetRuntime, stats: &mut NetStats) -> Word {
    pump_backend_with_budget(runtime, stats, BACKEND_PUMP_DEFAULT_BURST)
}

pub(super) fn pump_backend_with_budget(
    runtime: &mut NetRuntime,
    stats: &mut NetStats,
    max_frames: usize,
) -> Word {
    runtime.backend_tx.begin();
    let result = pump_inner(runtime, stats, max_frames);
    runtime.backend_tx.finish(&mut super::backend_tx::Device(
        runtime.net_device_port,
        runtime.backend_async,
        runtime.backend_shm_local,
    ));
    result
}

fn pump_inner(runtime: &mut NetRuntime, stats: &mut NetStats, max_frames: usize) -> Word {
    let mut processed = 0;
    let mut notify = false;
    while processed < max_frames {
        let credits = runtime
            .backend_tx
            .receive_credits(&mut super::backend_tx::Device(
                runtime.net_device_port,
                runtime.backend_async,
                runtime.backend_shm_local,
            ));
        if credits == 0 {
            break;
        }
        if let Some(backend) = runtime.backend_async {
            let result = unsafe { backend.rx.readable() };
            let span = match result {
                Ok(span) if span.count() != 0 => span,
                Ok(_) => break,
                Err(_) => {
                    runtime.backend_tx.poison();
                    break;
                }
            };
            let count = span.count().min(max_frames - processed).min(credits);
            for index in 0..count {
                let len =
                    match unsafe { nanami_client::net::packet_ring::Ring::length(span, index) } {
                        Ok(len) => len,
                        Err(_) => {
                            runtime.backend_tx.poison();
                            return processed as Word;
                        }
                    };
                let offset = span.address() + index * nanami_client::net::packet_ring::STRIDE + 4
                    - runtime.backend_shm_local;
                notify |= process_frame(runtime, stats, offset, len);
            }
            // No frame references survive reclamation. Producer may refill
            // these slots immediately, even while the next batch is parsed.
            if unsafe { backend.rx.consume(span, count) }.is_err() {
                runtime.backend_tx.poison();
                break;
            }
            processed += count;
        } else if runtime.backend_rx_batch {
            let slots = min(max_frames - processed, NET_DEVICE_RX_BATCH_MAX).min(credits);
            let count = match nanami_runtime::net_profile::measure(
                nanami_runtime::net_profile::Stage::BackendRx,
                || net_device_recv_batch(runtime.net_device_port, RX_BATCH_OFFSET, slots),
            ) {
                Ok(count) if count > 0 && count <= slots => count,
                _ => break,
            };
            for index in 0..count {
                let offset = RX_BATCH_OFFSET + index * NET_DEVICE_RX_SLOT_STRIDE;
                let len = unsafe {
                    u32::from_le(ptr::read_unaligned(
                        get_backend_shm_ptr(runtime, offset).cast(),
                    )) as usize
                };
                if len > 0 && len <= NET_DEVICE_RX_FRAME_MAX {
                    notify |= process_frame(runtime, stats, offset + 4, len);
                }
            }
            processed += count;
            if count < slots {
                // RECV_BATCH already tried the next descriptor and found the
                // queue empty. Do not pay another IPC round trip to ask again.
                // Later arrivals retain the backend RX notification; polling
                // backends still have the service's maintenance timer.
                break;
            }
        } else {
            // Drivers that do not advertise batching keep the original API.
            let len = match net_device_recv(
                runtime.net_device_port,
                BACKEND_RX_OFFSET,
                NET_DEVICE_RX_FRAME_MAX,
            ) {
                Ok(len) if len > 0 && len <= NET_DEVICE_RX_FRAME_MAX => len,
                _ => break,
            };
            notify |= process_frame(runtime, stats, BACKEND_RX_OFFSET, len);
            processed += 1;
        }
    }
    if processed != 0 {
        if let Some(backend) = runtime.backend_async {
            // Always signal freed RX credit, not only if our initial snapshot
            // was full: producer could have filled it concurrently afterwards.
            if backend.wake().is_err() {
                runtime.backend_tx.poison();
            }
        }
    }
    if notify {
        notify_client_sessions(runtime);
    }
    processed as Word
}

pub(super) fn discard(runtime: &NetRuntime) {
    runtime.backend_tx.clear();
    if let Some(backend) = runtime.backend_async {
        let result = nanami_client::net::net_device_control(
            runtime.net_device_port,
            nanami_client::net::NET_DEVICE_CONTROL_PURGE_PACKET_RINGS,
            0,
            0,
        );
        if result.is_err() || unsafe { backend.rx.discard() }.is_err() {
            runtime.backend_tx.poison();
        }
    }
}

fn process_frame(runtime: &mut NetRuntime, stats: &mut NetStats, offset: Word, len: usize) -> bool {
    nanami_runtime::net_profile::measure(nanami_runtime::net_profile::Stage::RxFrame, || {
        process_frame_inner(runtime, stats, offset, len)
    })
}

fn process_frame_inner(
    runtime: &mut NetRuntime,
    stats: &mut NetStats,
    offset: Word,
    len: usize,
) -> bool {
    let mut notify = false;
    unsafe {
        let frame =
            core::slice::from_raw_parts(get_backend_shm_ptr(runtime, offset) as *const u8, len);
        let sessions = runtime.sessions;
        for session in sessions {
            if session.active && session.raw_rx_enabled {
                runtime.raw_rx.push(session.caller_id, frame);
                notify = true;
            }
        }
        notify |= process_ethernet_frame(runtime, stats, frame);
    }
    stats.rx_packets = stats.rx_packets.wrapping_add(1);
    stats.rx_bytes = stats.rx_bytes.wrapping_add(len as Word);
    notify
}
