use super::*;

pub(crate) fn tcp_reset(runtime: &mut NetRuntime, connection_index: usize) {
    if connection_index < runtime.tcp_connections.len() {
        runtime
            .tcp_index
            .remove(connection_index, &runtime.tcp_connections[connection_index]);
        runtime.tcp_rx.reset(connection_index);
        runtime.tcp_ack.reset(connection_index);
        runtime.tcp_tx.borrow_mut().reset(connection_index);
        runtime.tcp_connections[connection_index] = TcpConnection::EMPTY;
    }
}

fn find_tcp_connection(
    runtime: &NetRuntime,
    src_ip: [u8; 4],
    src_port: u16,
    dst_port: u16,
) -> Option<usize> {
    runtime
        .tcp_index
        .find(&runtime.tcp_connections, src_ip, src_port, dst_port)
}

pub(crate) fn allocate_tcp_connection(runtime: &NetRuntime) -> Option<usize> {
    runtime.tcp_index.vacant().or_else(|| {
        // Only reclaim after our data and FIN were acknowledged.
        runtime
            .tcp_connections
            .iter()
            .position(|conn| conn.state == TCP_STATE_FIN_WAIT2)
    })
}

pub(super) fn emit_ack(
    runtime: &NetRuntime,
    stats: &mut NetStats,
    connection_index: usize,
    dst_mac: [u8; 6],
) {
    let conn = runtime.tcp_connections[connection_index];
    let result = emit_tcp_segment(
        runtime,
        dst_mac,
        conn.peer_ip,
        conn.local_port,
        conn.peer_port,
        conn.snd_nxt,
        conn.rcv_nxt,
        TCP_FLAG_ACK,
        runtime.tcp_rx.window(connection_index),
        &[],
    );
    if result.is_ok() {
        runtime.tcp_ack.clear(connection_index);
    }
    stats.tcp_tx = stats.tcp_tx.wrapping_add(1);
}

fn receive_segment(
    runtime: &mut NetRuntime,
    stats: &mut NetStats,
    index: usize,
    src_mac: [u8; 6],
    seq: u32,
    flags: u8,
    payload: &[u8],
) {
    let expected_seq = runtime.tcp_connections[index].rcv_nxt;
    if !payload.is_empty() {
        // Retransmissions can overlap bytes already acknowledged, including
        // when the previous segment only partly fitted the receive window.
        let offset = seq.wrapping_sub(expected_seq) as i32;
        let skip = if offset < 0 {
            expected_seq.wrapping_sub(seq) as usize
        } else {
            0
        };
        if skip < payload.len() {
            let advanced = runtime.tcp_rx.push(index, offset.max(0) as usize, &payload[skip..]);
            runtime.tcp_connections[index].rcv_nxt = expected_seq.wrapping_add(advanced as u32);
        }
        stats.tcp_rx = stats.tcp_rx.wrapping_add(1);
    }
    if flags & TCP_FLAG_FIN != 0 {
        let conn = &mut runtime.tcp_connections[index];
        // Do not report EOF across a hole or when its preceding data did not fit.
        if seq.wrapping_add(payload.len() as u32) == conn.rcv_nxt {
            conn.rcv_nxt = conn.rcv_nxt.wrapping_add(1);
            conn.state = TCP_STATE_CLOSE_WAIT;
            conn.eof_pending = true;
            runtime.tcp_rx.mark_eof(index);
        }
    }
    if !payload.is_empty() || flags & TCP_FLAG_FIN != 0 || seq != expected_seq {
        // Also answer zero-window probes / duplicate data with the current window.
        if seq != expected_seq && !payload.is_empty() {
            runtime.tcp_ack.expect_gap_fill(index);
        }
        if !payload.is_empty()
            && flags & TCP_FLAG_FIN == 0
            && seq == expected_seq
            && runtime.tcp_connections[index].rcv_nxt
                == expected_seq.wrapping_add(payload.len() as u32)
            && runtime.tcp_rx.window(index) != 0
            && runtime.tcp_ack.defer(index)
        {
            return;
        }
        emit_ack(runtime, stats, index, src_mac);
    }
}

pub(crate) fn process_tcp(
    runtime: &mut NetRuntime,
    stats: &mut NetStats,
    frame: &[u8],
    ip_header_len: usize,
    src_ip: [u8; 4],
    ip_end: usize,
) -> bool {
    let tcp_base = ETH_HDR_LEN + ip_header_len;
    if ip_end < tcp_base + TCP_HDR_LEN || frame.len() < ip_end {
        return false;
    }

    let src_mac = [frame[6], frame[7], frame[8], frame[9], frame[10], frame[11]];
    let src_port = read_u16_be(&frame[tcp_base..tcp_base + 2]);
    let dst_port = read_u16_be(&frame[tcp_base + 2..tcp_base + 4]);
    let seq = read_u32_be(&frame[tcp_base + 4..tcp_base + 8]);
    let ack_num = read_u32_be(&frame[tcp_base + 8..tcp_base + 12]);
    let data_offset = ((frame[tcp_base + 12] >> 4) as usize) * 4;
    if data_offset < TCP_HDR_LEN || ip_end < tcp_base + data_offset {
        return false;
    }
    let flags = frame[tcp_base + 13];
    let (peer_mss, peer_sack) = if flags & TCP_FLAG_SYN != 0 {
        let Some(options) =
            parse_syn_options(&frame[tcp_base + TCP_HDR_LEN..tcp_base + data_offset])
        else {
            return false;
        };
        options
    } else {
        (TCP_DEFAULT_MSS, false)
    };
    let payload = &frame[tcp_base + data_offset..ip_end];
    let payload_len = payload.len() as u32;

    if (flags & TCP_FLAG_SYN) != 0 && (flags & TCP_FLAG_ACK) == 0 {
        let Some(session) = session_for_tcp_port(runtime, dst_port) else {
            return false;
        };
        if let Some(index) = find_tcp_connection(runtime, src_ip, src_port, dst_port) {
            let conn = runtime.tcp_connections[index];
            if conn.state == TCP_STATE_SYN_RECEIVED && seq.wrapping_add(1) == conn.rcv_nxt {
                let _ = emit_tcp_segment(
                    runtime,
                    src_mac,
                    src_ip,
                    dst_port,
                    src_port,
                    conn.snd_iss,
                    conn.rcv_nxt,
                    TCP_FLAG_SYN | TCP_FLAG_ACK,
                    runtime.tcp_rx.window(index),
                    &[],
                );
                stats.tcp_tx = stats.tcp_tx.wrapping_add(1);
            } else {
                emit_ack(runtime, stats, index, src_mac);
            }
            // A retransmitted SYN must not replace a live application's ID/state.
            return false;
        }
        let Some(connection_index) = allocate_tcp_connection(runtime) else {
            return false;
        };
        tcp_reset(runtime, connection_index);
        let connection_id = runtime
            .tcp_index
            .insert(connection_index, src_ip, src_port, dst_port);
        let iss = 0x4e41_4e41u32.wrapping_add((connection_index as u32) << 12);
        runtime.tcp_connections[connection_index] = TcpConnection {
            active: true,
            owner_id: session.caller_id,
            connection_id,
            accepted: false,
            eof_pending: false,
            state: TCP_STATE_SYN_RECEIVED,
            peer_ip: src_ip,
            peer_port: src_port,
            local_port: dst_port,
            snd_iss: iss,
            snd_nxt: iss.wrapping_add(1),
            snd_una: iss,
            rcv_nxt: seq.wrapping_add(1),
            peer_mss,
            peer_sack,
        };
        let conn = runtime.tcp_connections[connection_index];
        let result = emit_tcp_segment(
            runtime,
            src_mac,
            src_ip,
            dst_port,
            src_port,
            conn.snd_iss,
            conn.rcv_nxt,
            TCP_FLAG_SYN | TCP_FLAG_ACK,
            runtime.tcp_rx.window(connection_index),
            &[],
        );
        if result.is_err() {
            tcp_reset(runtime, connection_index);
            return false;
        }
        stats.tcp_tx = stats.tcp_tx.wrapping_add(1);
        return false;
    }

    let Some(connection_index) = find_tcp_connection(runtime, src_ip, src_port, dst_port) else {
        return false;
    };

    if (flags & TCP_FLAG_RST) != 0 {
        tcp_reset(runtime, connection_index);
        return true;
    }

    let conn = runtime.tcp_connections[connection_index];
    let tx_progress = flags & TCP_FLAG_ACK != 0
        && ack_num.wrapping_sub(conn.snd_una) <= conn.snd_nxt.wrapping_sub(conn.snd_una)
        && runtime
            .tcp_tx
            .borrow_mut()
            .acknowledge(connection_index, ack_num);
    let previous_state = runtime.tcp_connections[connection_index].state;
    let previous_rcv_nxt = runtime.tcp_connections[connection_index].rcv_nxt;
    match previous_state {
        TCP_STATE_SYN_SENT => {
            let conn = runtime.tcp_connections[connection_index];
            if (flags & (TCP_FLAG_SYN | TCP_FLAG_ACK)) == (TCP_FLAG_SYN | TCP_FLAG_ACK)
                && ack_num == conn.snd_nxt
            {
                let conn = &mut runtime.tcp_connections[connection_index];
                conn.snd_una = ack_num;
                conn.rcv_nxt = seq.wrapping_add(1);
                conn.state = TCP_STATE_ESTABLISHED;
                conn.peer_mss = peer_mss;
                conn.peer_sack = peer_sack;
                emit_ack(runtime, stats, connection_index, src_mac);
            }
        }
        TCP_STATE_SYN_RECEIVED => {
            let conn = &mut runtime.tcp_connections[connection_index];
            if (flags & TCP_FLAG_ACK) != 0 && ack_num == conn.snd_nxt && seq == conn.rcv_nxt {
                conn.state = TCP_STATE_ESTABLISHED;
                conn.snd_una = ack_num;
                receive_segment(
                    runtime,
                    stats,
                    connection_index,
                    src_mac,
                    seq,
                    flags,
                    payload,
                );
            }
        }
        TCP_STATE_ESTABLISHED => {
            let conn = &mut runtime.tcp_connections[connection_index];
            if (flags & TCP_FLAG_ACK) != 0
                && ack_num.wrapping_sub(conn.snd_una) <= conn.snd_nxt.wrapping_sub(conn.snd_una)
            {
                conn.snd_una = ack_num;
            }
            receive_segment(
                runtime,
                stats,
                connection_index,
                src_mac,
                seq,
                flags,
                payload,
            );
        }
        TCP_STATE_CLOSE_WAIT => {
            if (flags & TCP_FLAG_ACK) != 0 {
                let conn = &mut runtime.tcp_connections[connection_index];
                if ack_num.wrapping_sub(conn.snd_una) <= conn.snd_nxt.wrapping_sub(conn.snd_una) {
                    conn.snd_una = ack_num;
                }
            }
            if payload_len != 0 || (flags & TCP_FLAG_FIN) != 0 {
                emit_ack(runtime, stats, connection_index, src_mac);
            }
        }
        TCP_STATE_FIN_WAIT1 | TCP_STATE_FIN_WAIT2 => {
            {
                let conn = &mut runtime.tcp_connections[connection_index];
                if (flags & TCP_FLAG_ACK) != 0 && ack_num == conn.snd_nxt {
                    conn.snd_una = ack_num;
                    conn.state = TCP_STATE_FIN_WAIT2;
                }
            }
            if (flags & TCP_FLAG_FIN) != 0 {
                if seq.wrapping_add(payload_len)
                    == runtime.tcp_connections[connection_index].rcv_nxt
                {
                    let conn = &mut runtime.tcp_connections[connection_index];
                    conn.rcv_nxt = conn.rcv_nxt.wrapping_add(1);
                    emit_ack(runtime, stats, connection_index, src_mac);
                    let conn = &runtime.tcp_connections[connection_index];
                    if conn.snd_una == conn.snd_nxt {
                        tcp_reset(runtime, connection_index);
                    } else {
                        runtime.tcp_connections[connection_index].state = TCP_STATE_LAST_ACK;
                    }
                } else {
                    emit_ack(runtime, stats, connection_index, src_mac);
                }
            }
        }
        TCP_STATE_LAST_ACK => {
            if (flags & TCP_FLAG_ACK) != 0
                && ack_num == runtime.tcp_connections[connection_index].snd_nxt
            {
                tcp_reset(runtime, connection_index);
            }
        }
        _ => {
            tcp_reset(runtime, connection_index);
        }
    }
    let conn = &runtime.tcp_connections[connection_index];
    // ACKs wake writers only when they release exhausted retry storage.
    // Otherwise wake for data, EOF and state changes, not every NIC frame.
    !conn.active || conn.state != previous_state || conn.rcv_nxt != previous_rcv_nxt || tx_progress
}

fn parse_syn_options(mut options: &[u8]) -> Option<(u16, bool)> {
    let mut mss = TCP_DEFAULT_MSS;
    let mut sack = false;
    while let Some(&kind) = options.first() {
        match kind {
            0 => break,
            1 => options = &options[1..],
            _ => {
                let length = *options.get(1)? as usize;
                if length < 2 || length > options.len() {
                    return None;
                }
                if kind == 2 {
                    if length != 4 {
                        return None;
                    }
                    mss = u16::from_be_bytes([options[2], options[3]]);
                    if mss == 0 {
                        return None;
                    }
                    mss = mss.min(TCP_PAYLOAD_MAX as u16);
                }
                if kind == 4 {
                    if length != 2 {
                        return None;
                    }
                    sack = true;
                }
                options = &options[length..];
            }
        }
    }
    Some((mss, sack))
}

#[cfg(test)]
mod option_tests {
    use super::*;

    #[test]
    fn syn_options_validate_mss_and_sack_permission() {
        assert_eq!(parse_syn_options(&[]), Some((TCP_DEFAULT_MSS, false)));
        assert_eq!(parse_syn_options(&[1, 2, 4, 2, 0, 0]), Some((512, false)));
        assert_eq!(parse_syn_options(&[2, 4, 0xff, 0xff]), Some((TCP_PAYLOAD_MAX as u16, false)));
        for bytes in [&[2][..], &[2, 0], &[2, 3, 1], &[2, 4, 0, 0], &[8, 9, 1]] {
            assert_eq!(parse_syn_options(bytes), None);
        }
        assert_eq!(parse_syn_options(&[0, 2]), Some((TCP_DEFAULT_MSS, false)));
        assert_eq!(parse_syn_options(&[2, 4, 5, 180, 4, 2, 0, 0]), Some((1460, true)));
        for bytes in [&[4][..], &[4, 0], &[4, 3, 0], &[4, 4, 0, 0]] {
            assert_eq!(parse_syn_options(bytes), None);
        }
    }
}

pub(super) fn retry_transmissions(runtime: &mut NetRuntime, stats: &mut NetStats, now: u64) {
    runtime.backend_tx.begin();
    let failed = runtime
        .tcp_tx
        .borrow_mut()
        .retry(now, |index, seq, flags, data| {
            let conn = runtime.tcp_connections[index];
            let Some(mac) = arp_lookup(runtime, next_hop_ip(runtime, conn.peer_ip)) else {
                let _ = emit_arp_request(runtime, next_hop_ip(runtime, conn.peer_ip));
                return false;
            };
            let sent = tcp_wire::emit_tcp_segment_untracked(
                runtime,
                mac,
                conn.peer_ip,
                conn.local_port,
                conn.peer_port,
                seq,
                conn.rcv_nxt,
                flags,
                runtime.tcp_rx.window(index),
                data,
            )
            .is_ok();
            if sent {
                stats.tcp_tx = stats.tcp_tx.wrapping_add(1);
            }
            sent
        });
    runtime.backend_tx.finish(&mut backend_tx::Device(
        runtime.net_device_port,
        runtime.backend_async,
        runtime.backend_shm_local,
    ));
    for (word, bits) in failed.into_iter().enumerate() {
        let mut pending = bits;
        while pending != 0 {
            let index = word * 64 + pending.trailing_zeros() as usize;
            pending &= pending - 1;
            tcp_reset(runtime, index);
        }
    }
    if failed.iter().any(|bits| *bits != 0) {
        notify_client_sessions(runtime);
    }
}
