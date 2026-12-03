use super::*;
use alloc::vec::Vec;
use nanami_client::net::{NET_TCP_BATCH_HEADER, NET_TCP_BATCH_MAX, NET_TCP_BATCH_STRIDE};
#[path = "reactor/channel.rs"]
mod channel;

const TX_RETRY_MS: Word = 1;

#[derive(Clone)]
struct HttpConnection {
    active: bool,
    connection_id: Word,
    kind: ResponseKind,
    body: &'static [u8],
    header_sent: usize,
    body_sent: usize,
    keep_alive: bool,
    close_only: bool,
    responding: bool,
    head: bool,
    peer_closed: bool,
    request: Vec<u8>,
}

impl HttpConnection {
    const EMPTY: Self = Self {
        active: false,
        connection_id: 0,
        kind: ResponseKind::NotFound,
        body: b"",
        header_sent: 0,
        body_sent: 0,
        keep_alive: false,
        close_only: false,
        responding: false,
        head: false,
        peer_closed: false,
        request: Vec::new(),
    };
}

pub(super) fn run_http_reactor(
    net_desc: Word,
    network_pid: Word,
    timer_desc: Option<Word>,
    rx_notification: Option<Word>,
    shm_vaddr: Word,
    shm_size: Word,
    response_cache: ResponseCache,
) -> nanami_runtime::NanamiResult {
    let mut connections: Vec<_> = (0..HTTP_CONNECTIONS)
        .map(|_| HttpConnection::EMPTY)
        .collect();
    let tx_capacity = tx_capacity(shm_size);
    if tx_capacity == 0 {
        nanami_runtime::print!("[http-server] invalid tx shm capacity=0\n");
        return Err(nanami_runtime::NanamiError(
            nanami_runtime::OS_RESPONSE_INVALID_ARGUMENT,
        ));
    }

    let mut idle_streak = 0usize;
    let mut rx_notification = rx_notification;
    let features = network_features(net_desc);
    if features & nanami_client::net::NET_SERVICE_FEATURE_TCP_CHANNEL != 0
        && shm_size >= nanami_client::net::tcp_channel::SHM_BYTES
        && timer_desc.is_some()
        && rx_notification.is_some()
    {
        return channel::run(
            net_desc,
            network_pid,
            timer_desc.unwrap(),
            rx_notification.unwrap(),
            shm_vaddr,
            shm_size,
            response_cache,
        );
    }
    let exchange = features & nanami_client::net::NET_SERVICE_FEATURE_TCP_EXCHANGE != 0;
    let batch = features & nanami_client::net::NET_SERVICE_FEATURE_TCP_BATCH != 0
        && shm_size >= BATCH_TX + NET_TCP_BATCH_MAX * NET_TCP_BATCH_STRIDE;
    nanami_runtime::print!(
        "[http-server] transport={}\n",
        if batch {
            "tcp-batch"
        } else if exchange {
            "tcp-exchange"
        } else {
            "legacy"
        }
    );
    let mut cursor = 0;
    loop {
        let (did_work, pending_tx) = nanami_runtime::net_profile::measure(
            nanami_runtime::net_profile::Stage::HttpCycle,
            || -> Result<_, nanami_runtime::RequestError> {
                if batch {
                    batch_cycle(
                        net_desc,
                        shm_vaddr,
                        &response_cache,
                        &mut connections,
                        &mut cursor,
                    )
                } else if exchange {
                    exchange_cycle(
                        net_desc,
                        shm_vaddr,
                        tx_capacity,
                        &response_cache,
                        &mut connections,
                        &mut cursor,
                    )
                } else {
                    let received_any =
                        drain_tcp_rx(net_desc, shm_vaddr, &response_cache, &mut connections);
                    let (sent_any, pending_tx) = flush_http_tx(
                        net_desc,
                        shm_vaddr,
                        tx_capacity,
                        &response_cache,
                        &mut connections,
                    );
                    Ok((received_any || sent_any, pending_tx))
                }
            },
        )?;
        if !did_work {
            nanami_runtime::net_profile::measure(
                nanami_runtime::net_profile::Stage::HttpWait,
                || {
                    idle_recv_backoff(
                        net_desc,
                        timer_desc,
                        &mut rx_notification,
                        &mut idle_streak,
                        pending_tx,
                    )
                },
            );
        } else {
            idle_streak = 0;
        }
    }
}

fn network_features(port: Word) -> Word {
    match nanami_client::net::net_service_control_ex(
        port,
        nanami_client::net::NET_SERVICE_CONTROL_GET_FEATURES,
        0,
        0,
    ) {
        Ok((nanami_runtime::OS_RESPONSE_OK, features, _)) => features,
        _ => 0,
    }
}
#[cfg(test)]
fn exchange_supported(port: Word) -> bool {
    network_features(port) & nanami_client::net::NET_SERVICE_FEATURE_TCP_EXCHANGE != 0
}

const BATCH_TX: Word = 0x10000;
const BATCH_RX: Word = 0;
const _: () = assert!(BATCH_RX + NET_TCP_BATCH_MAX * NET_TCP_BATCH_STRIDE <= BATCH_TX);

fn batch_read(shm: Word, record: Word, field: usize) -> Word {
    unsafe {
        u32::from_le(ptr::read_unaligned(
            ((shm + record) as *const u32).add(field),
        )) as Word
    }
}
fn batch_write(shm: Word, record: Word, fields: [Word; 4]) {
    for (i, value) in fields.iter().enumerate() {
        unsafe {
            ptr::write_unaligned(((shm + record) as *mut u32).add(i), (*value as u32).to_le());
        }
    }
}

fn batch_cycle(
    port: Word,
    shm: Word,
    cache: &ResponseCache,
    connections: &mut [HttpConnection],
    cursor: &mut usize,
) -> Result<(bool, bool), nanami_runtime::RequestError> {
    let mut work = false;
    let mut blocked = [false; HTTP_CONNECTIONS];
    let mut empty = false;
    let mut partial_probed = false;
    for _ in 0..RX_BUDGET.div_ceil(NET_TCP_BATCH_MAX) {
        let mut free = connections.iter().filter(|c| !c.active).count();
        if free == 0 && !partial_probed && connections.iter().any(|c| c.active && !c.responding) {
            work |= drain_tcp_rx(port, shm, cache, connections);
            partial_probed = true;
            free = connections.iter().filter(|c| !c.active).count();
        }
        let mut plans = [None; NET_TCP_BATCH_MAX];
        let mut count = 0;
        let start = *cursor;
        for step in 0..connections.len() {
            let i = (start + step) % connections.len();
            if !connections[i].active || !connections[i].responding || blocked[i] {
                continue;
            }
            let record = BATCH_TX + count * NET_TCP_BATCH_STRIDE;
            if let Some(plan) = stage_tx(
                shm,
                record + NET_TCP_BATCH_HEADER,
                nanami_client::net::NET_TCP_EXCHANGE_RX_MAX,
                cache,
                &mut connections[i],
            ) {
                batch_write(
                    shm,
                    record,
                    [connections[i].connection_id, plan.len, plan.flags, 0],
                );
                plans[count] = Some((i, plan));
                count += 1;
                *cursor = (i + 1) % connections.len();
                if count == NET_TCP_BATCH_MAX {
                    break;
                }
            }
        }
        let receive = free.min(NET_TCP_BATCH_MAX);
        if count == 0 && (receive == 0 || empty) {
            break;
        }
        let received = nanami_runtime::net_profile::measure(
            nanami_runtime::net_profile::Stage::HttpExchange,
            || nanami_client::net::net_service_tcp_batch(port, BATCH_TX, count, BATCH_RX, receive),
        )?;
        for (n, slot) in plans.iter().take(count).enumerate() {
            let (i, plan) = slot.unwrap();
            let record = BATCH_TX + n * NET_TCP_BATCH_STRIDE;
            if batch_read(shm, record, 0) != connections[i].connection_id
                || batch_read(shm, record, 1) != plan.len
            {
                return Err(nanami_runtime::RequestError::Protocol);
            }
            let status = batch_read(shm, record, 2);
            let sent = batch_read(shm, record, 3);
            if status == 0 {
                match commit_tx(cache, &mut connections[i], plan, sent) {
                    Ok(progress) => work |= progress,
                    Err(nanami_runtime::RequestError::Status(
                        nanami_client::net::NET_SERVICE_RESPONSE_WOULD_BLOCK,
                    )) => blocked[i] = true,
                    Err(error) => return Err(error),
                }
            } else {
                if sent != 0 {
                    return Err(nanami_runtime::RequestError::Protocol);
                }
                if status == nanami_client::net::NET_SERVICE_RESPONSE_WOULD_BLOCK {
                    blocked[i] = true;
                } else {
                    connections[i] = HttpConnection::EMPTY;
                    work = true;
                }
            }
        }
        for n in 0..received {
            let record = BATCH_RX + n * NET_TCP_BATCH_STRIDE;
            let id = batch_read(shm, record, 0);
            let len = batch_read(shm, record, 1);
            let local_fin = batch_read(shm, record, 2);
            if id == 0
                || len > nanami_client::net::NET_TCP_EXCHANGE_RX_MAX
                || local_fin > 1
                || (local_fin != 0 && len != 0)
                || batch_read(shm, record, 3) != 0
            {
                return Err(nanami_runtime::RequestError::Protocol);
            }
            if local_fin == 0 {
                let bytes = unsafe {
                    core::slice::from_raw_parts(
                        (shm + record + NET_TCP_BATCH_HEADER) as *const u8,
                        len,
                    )
                };
                ingest_tcp_rx(connections, id, bytes, cache);
            }
            work = true;
        }
        if receive != 0 {
            empty = received == 0;
        }
    }
    Ok((work, connections.iter().any(|c| c.active && c.responding)))
}

fn tcp_exchange(
    port: Word,
    id: Word,
    offset: Word,
    len: Word,
    flags: Word,
    receive: bool,
) -> Result<nanami_client::net::TcpExchange, nanami_runtime::RequestError> {
    nanami_runtime::net_profile::measure(nanami_runtime::net_profile::Stage::HttpExchange, || {
        nanami_client::net::net_service_tcp_exchange(port, id, offset, len, flags, receive)
    })
}

fn exchange_cycle(
    net_desc: Word,
    shm: Word,
    capacity: usize,
    cache: &ResponseCache,
    connections: &mut [HttpConnection],
    cursor: &mut usize,
) -> Result<(bool, bool), nanami_runtime::RequestError> {
    let mut work = false;
    let mut blocked = [false; HTTP_CONNECTIONS];
    let mut rx_empty = false;
    let mut partial_probed = false;
    // Each exchange carries at most one response chunk and one received chunk.
    // Round-robin sends and a fixed budget preserve fairness under large files.
    for _ in 0..RX_BUDGET {
        let mut free = connections.iter().any(|c| !c.active);
        if !free && !partial_probed && connections.iter().any(|c| c.active && !c.responding) {
            // With a full table, only already-owned partial streams may be
            // read. The legacy filtered API is retained for this rare case.
            work |= drain_tcp_rx(net_desc, shm, cache, connections);
            partial_probed = true;
            free = connections.iter().any(|c| !c.active);
        }
        let index = (0..connections.len())
            .map(|n| (*cursor + n) % connections.len())
            .find(|i| connections[*i].active && connections[*i].responding && !blocked[*i]);
        if index.is_none() && (!free || rx_empty) {
            break;
        }
        let mut received = None;
        let mut rpc_error = None;
        if let Some(index) = index {
            *cursor = (index + 1) % connections.len();
            let result = flush_via(
                shm,
                capacity,
                cache,
                &mut connections[index],
                |id, offset, len, flags| match tcp_exchange(net_desc, id, offset, len, flags, free)
                {
                    Ok(result) => {
                        let sent = result.send_result();
                        received = Some((result.received, result.connection_id, result.local_fin));
                        sent
                    }
                    Err(error) => {
                        rpc_error = Some(error);
                        Err(error)
                    }
                },
            );
            if let Some(error) = rpc_error {
                // An interrupted RPC has unknown TX progress: never replay it.
                return Err(error);
            }
            match result {
                Ok(progress) => work |= progress,
                Err(nanami_runtime::RequestError::Status(
                    nanami_client::net::NET_SERVICE_RESPONSE_WOULD_BLOCK,
                )) => blocked[index] = true,
                Err(error) => {
                    if !is_client_abort(error) {
                        log_request_error("[http-server] tcp send failed: ", error);
                    }
                    connections[index] = HttpConnection::EMPTY;
                    work = true;
                }
            }
        }
        if received.is_none() && free {
            let result = tcp_exchange(net_desc, 0, 0, 0, 0, true)?;
            received = Some((result.received, result.connection_id, result.local_fin));
        }
        if let Some((len, id, local_fin)) = received {
            if free {
                rx_empty = id == 0;
            }
            if id != 0 {
                if !local_fin {
                    let bytes = unsafe {
                        core::slice::from_raw_parts(
                            (shm + nanami_client::net::NET_TCP_EXCHANGE_RX_OFFSET) as *const u8,
                            len,
                        )
                    };
                    ingest_tcp_rx(connections, id, bytes, cache);
                }
                work = true;
            }
        }
    }
    let pending = connections.iter().any(|c| c.active && c.responding);
    Ok((work, pending))
}

fn drain_tcp_rx(
    net_desc: Word,
    shm_vaddr: Word,
    response_cache: &ResponseCache,
    connections: &mut [HttpConnection],
) -> bool {
    let mut did_work = false;
    let mut budget = 0usize;
    // A deferred response owns its slot until it is sent. Do not dequeue a
    // request that we cannot retain while all response slots are occupied.
    let mut free_slots = connections.iter().filter(|conn| !conn.active).count();
    let mut partial = 0;
    while budget < RX_BUDGET {
        let filter = if free_slots == 0 {
            // All response slots can be occupied by fragmented headers. Read
            // only their already-owned streams, not a new unretainable stream.
            let Some(index) = (partial..connections.len())
                .find(|i| connections[*i].active && !connections[*i].responding)
            else {
                break;
            };
            partial = index + 1;
            connections[index].connection_id
        } else {
            0
        };
        let result = if filter == 0 {
            nanami_client::net::net_service_tcp_recv_ex(
                net_desc,
                META_OFFSET,
                RX_OFFSET,
                TCP_RECV_MAX,
            )
        } else {
            nanami_client::net::net_service_tcp_recv_on_connection(
                net_desc,
                filter,
                META_OFFSET,
                RX_OFFSET,
                TCP_RECV_MAX,
            )
        };
        let (received, connection_id) = match result {
            Ok(v) => v,
            Err(e) => {
                log_request_error("[http-server] tcp recv failed: ", e);
                break;
            }
        };
        if connection_id == 0 {
            if received == 0 {
                if filter == 0 {
                    break;
                } else {
                    continue;
                }
            }
            budget += 1;
            continue;
        }
        let req = unsafe {
            let src = (shm_vaddr + RX_OFFSET) as *const u8;
            core::slice::from_raw_parts(src, received as usize)
        };
        match ingest_tcp_rx(connections, connection_id, req, response_cache) {
            Some((newly_acquired, _)) => {
                if newly_acquired {
                    free_slots -= 1;
                }
            }
            None => {}
        }
        did_work = true;
        budget += 1;
    }
    did_work
}

fn ingest_tcp_rx(
    connections: &mut [HttpConnection],
    connection_id: Word,
    req: &[u8],
    response_cache: &ResponseCache,
) -> Option<(bool, bool)> {
    let Some(index) = acquire_connection(connections, connection_id) else {
        nanami_runtime::print!("[http-server] no free http connection slot\n");
        return None;
    };
    Some(ingest_at(
        &mut connections[index],
        connection_id,
        req,
        response_cache,
    ))
}

fn ingest_at(
    conn: &mut HttpConnection,
    connection_id: Word,
    req: &[u8],
    response_cache: &ResponseCache,
) -> (bool, bool) {
    let newly_acquired = !conn.active;
    if req.is_empty() {
        finish_peer_close(conn, connection_id);
    } else {
        if !conn.active {
            conn.request.clear();
            conn.connection_id = connection_id;
            conn.active = true;
            conn.responding = false;
            conn.peer_closed = false;
        }
        if conn.request.len().saturating_add(req.len()) > framing::MAX_PENDING {
            // Do not overwrite an in-flight response. Finish it
            // and close; otherwise reply with a bounded error.
            conn.peer_closed = true;
            if !conn.responding {
                bad_request(conn);
            }
        } else {
            if !conn.responding && conn.request.is_empty() {
                // The ordinary complete GET/HEAD stays in RX SHM:
                // validate once, without copying it into a Vec.
                match framing::request(req) {
                    Ok(Some(request)) => {
                        prepare_parsed_response(
                            conn,
                            connection_id,
                            &req[..request.bytes],
                            &request,
                            response_cache,
                        );
                        conn.request.extend_from_slice(&req[request.bytes..]);
                    }
                    Ok(None) => conn.request.extend_from_slice(req),
                    Err(()) => bad_request(conn),
                }
            } else {
                conn.request.extend_from_slice(req);
                if !conn.responding {
                    prepare_buffered(conn, response_cache);
                }
            }
        }
    }
    (newly_acquired, conn.responding)
}

fn finish_peer_close(conn: &mut HttpConnection, connection_id: Word) {
    if !conn.active {
        *conn = HttpConnection {
            active: true,
            connection_id,
            close_only: true,
            responding: true,
            ..HttpConnection::EMPTY
        };
    }
    conn.peer_closed = true;
    if !conn.responding {
        conn.close_only = true;
        conn.responding = true;
    }
}

fn flush_http_tx(
    net_desc: Word,
    shm_vaddr: Word,
    tx_capacity: usize,
    response_cache: &ResponseCache,
    connections: &mut [HttpConnection],
) -> (bool, bool) {
    let mut did_work = false;
    let mut pending_tx = false;
    let mut sent = 0usize;
    let mut index = 0usize;
    while index < connections.len() && sent < TX_BUDGET {
        if connections[index].active {
            match flush_one_connection(
                net_desc,
                shm_vaddr,
                tx_capacity,
                response_cache,
                &mut connections[index],
            ) {
                Ok(true) => {
                    did_work = true;
                    sent += 1;
                }
                Ok(false) => {}
                Err(nanami_runtime::RequestError::Status(
                    nanami_client::net::NET_SERVICE_RESPONSE_WOULD_BLOCK,
                )) => {}
                Err(e) => {
                    if !is_client_abort(e) {
                        log_request_error("[http-server] tcp send failed: ", e);
                    }
                    connections[index] = HttpConnection::EMPTY;
                    did_work = true;
                    sent += 1;
                }
            }
            pending_tx |= connections[index].active && connections[index].responding;
        }
        index += 1;
    }
    (did_work, pending_tx || index < connections.len())
}

fn is_client_abort(err: nanami_runtime::RequestError) -> bool {
    matches!(
        err,
        nanami_runtime::RequestError::Status(code) if code == nanami_runtime::OS_RESPONSE_ILLEGAL_OPERATION
    )
}

fn flush_one_connection(
    net_desc: Word,
    shm_vaddr: Word,
    tx_capacity: usize,
    response_cache: &ResponseCache,
    conn: &mut HttpConnection,
) -> Result<bool, nanami_runtime::RequestError> {
    flush_via(
        shm_vaddr,
        tx_capacity,
        response_cache,
        conn,
        |id, offset, len, flags| {
            nanami_client::net::net_service_tcp_send_on_connection(net_desc, id, offset, len, flags)
        },
    )
}

fn flush_via(
    shm_vaddr: Word,
    tx_capacity: usize,
    response_cache: &ResponseCache,
    conn: &mut HttpConnection,
    send: impl FnOnce(Word, Word, Word, Word) -> Result<Word, nanami_runtime::RequestError>,
) -> Result<bool, nanami_runtime::RequestError> {
    let Some(plan) = stage_tx(shm_vaddr, TX_OFFSET, tx_capacity, response_cache, conn) else {
        return Ok(false);
    };
    let accepted = send(conn.connection_id, TX_OFFSET, plan.len, plan.flags)?;
    commit_tx(response_cache, conn, plan, accepted)
}

#[derive(Clone, Copy)]
struct TxPlan {
    len: usize,
    flags: Word,
    finish: bool,
    pipelined: bool,
}

fn stage_tx(
    shm_vaddr: Word,
    offset: Word,
    tx_capacity: usize,
    response_cache: &ResponseCache,
    conn: &mut HttpConnection,
) -> Option<TxPlan> {
    if !conn.active || !conn.responding {
        return None;
    }
    if conn.close_only {
        return Some(TxPlan {
            len: 0,
            flags: TCP_FLAG_ACK | TCP_FLAG_FIN,
            finish: true,
            pipelined: false,
        });
    }

    let mut written = 0usize;
    let mut header_advance = 0usize;
    let mut body_advance = 0usize;
    let (header, header_len) = response_header(response_cache, conn.kind, conn.keep_alive);
    unsafe {
        let dst = (shm_vaddr + offset) as *mut u8;
        if conn.header_sent < header_len {
            let remain = header_len - conn.header_sent;
            let n = min(remain, tx_capacity);
            ptr::copy_nonoverlapping(header.as_ptr().add(conn.header_sent), dst, n);
            written += n;
            header_advance = n;
        }
        if written < tx_capacity && conn.header_sent + header_advance == header_len {
            let body_len = if conn.head { 0 } else { conn.body.len() };
            let remain = body_len - conn.body_sent;
            let n = min(remain, tx_capacity - written);
            if n > 0 {
                ptr::copy_nonoverlapping(
                    conn.body.as_ptr().add(conn.body_sent),
                    dst.add(written),
                    n,
                );
                written += n;
                body_advance = n;
            }
        }
    }

    if written == 0 {
        conn.active = false;
        return None;
    }

    let will_finish = conn.header_sent + header_advance == header_len
        && conn.body_sent + body_advance == if conn.head { 0 } else { conn.body.len() };
    let pipelined = conn.keep_alive && matches!(framing::request(&conn.request), Ok(Some(_)));
    let flags = if will_finish {
        if conn.keep_alive && (!conn.peer_closed || pipelined) {
            TCP_FLAG_ACK | TCP_FLAG_PSH
        } else {
            TCP_FLAG_ACK | TCP_FLAG_PSH | TCP_FLAG_FIN
        }
    } else {
        TCP_FLAG_ACK | TCP_FLAG_PSH
    };

    Some(TxPlan {
        len: written,
        flags,
        finish: will_finish,
        pipelined,
    })
}

fn commit_tx(
    response_cache: &ResponseCache,
    conn: &mut HttpConnection,
    plan: TxPlan,
    accepted: usize,
) -> Result<bool, nanami_runtime::RequestError> {
    if accepted > plan.len {
        return Err(nanami_runtime::RequestError::Protocol);
    }
    if conn.close_only {
        conn.active = false;
        return Ok(true);
    }
    if accepted == 0 {
        return Err(nanami_runtime::RequestError::Status(
            nanami_client::net::NET_SERVICE_RESPONSE_WOULD_BLOCK,
        ));
    }

    // The transport may accept only a prefix under NIC backpressure. Advance
    // by that prefix, never resend bytes whose sequence space was consumed.
    let (_, header_len) = response_header(response_cache, conn.kind, conn.keep_alive);
    let header_remaining = header_len - conn.header_sent;
    let header_advance = accepted.min(header_remaining);
    let body_advance = accepted - header_advance;

    conn.header_sent += header_advance;
    conn.body_sent += body_advance;
    if plan.finish && accepted == plan.len {
        conn.responding = false;
        if conn.keep_alive && !conn.request.is_empty() && (!conn.peer_closed || plan.pipelined) {
            prepare_buffered(conn, response_cache);
        } else {
            conn.request.clear();
            if conn.peer_closed && plan.flags & TCP_FLAG_FIN == 0 {
                // EOF may arrive after an asynchronous WRITE was staged.
                // Its already-owned bytes cannot be changed to include FIN.
                conn.close_only = true;
                conn.responding = true;
            } else {
                conn.active = false;
            }
        }
    }
    Ok(true)
}

fn acquire_connection(connections: &mut [HttpConnection], connection_id: Word) -> Option<usize> {
    let mut i = 0usize;
    while i < connections.len() {
        if connections[i].active && connections[i].connection_id == connection_id {
            return Some(i);
        }
        i += 1;
    }
    i = 0;
    while i < connections.len() {
        if !connections[i].active {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn prepare_parsed_response(
    conn: &mut HttpConnection,
    connection_id: Word,
    req: &[u8],
    request: &framing::Request,
    response_cache: &ResponseCache,
) {
    let kind = select_response_kind(req);
    let body = response_body(response_cache, kind);
    let keep_alive = request.keep_alive;
    conn.header_sent = 0;
    conn.body_sent = 0;
    conn.close_only = false;
    conn.head = request.head;
    conn.responding = true;
    conn.active = true;
    conn.connection_id = connection_id;
    conn.kind = kind;
    conn.body = body;
    conn.keep_alive = keep_alive;
    let (_, header_len) = response_header(response_cache, kind, keep_alive);
    if header_len == 0 || header_len > HTTP_HEADER_CAP {
        conn.active = false;
        nanami_runtime::print!("[http-server] cached header invalid\n");
        return;
    }
}

#[cfg(test)]
fn prepare_response(conn: &mut HttpConnection, id: Word, req: &[u8], cache: &ResponseCache) {
    let parsed = framing::request(req)
        .ok()
        .flatten()
        .unwrap_or(framing::Request {
            bytes: req.len(),
            head: false,
            keep_alive: false,
        });
    prepare_parsed_response(conn, id, req, &parsed, cache);
}

fn bad_request(conn: &mut HttpConnection) {
    conn.kind = ResponseKind::BadRequest;
    conn.body = b"400 Bad Request\n";
    conn.header_sent = 0;
    conn.body_sent = 0;
    conn.head = false;
    conn.keep_alive = false;
    conn.responding = true;
    conn.close_only = false;
    conn.request.clear();
}
fn prepare_buffered(conn: &mut HttpConnection, cache: &ResponseCache) {
    match framing::request(&conn.request) {
        Ok(Some(request)) => {
            // Own the completed header while preparing so the connection's
            // queued pipeline remains intact and the response is immutable.
            let mut bytes = core::mem::take(&mut conn.request);
            prepare_parsed_response(
                conn,
                conn.connection_id,
                &bytes[..request.bytes],
                &request,
                cache,
            );
            bytes.drain(..request.bytes);
            conn.request = bytes;
        }
        Ok(None) => {}
        Err(()) => bad_request(conn),
    }
}

fn idle_backoff_spin() {
    let mut i = 0usize;
    while i < IDLE_RECV_SPIN_LOOPS {
        core::hint::spin_loop();
        i += 1;
    }
}

fn idle_recv_backoff(
    net_desc: Word,
    timer_desc: Option<Word>,
    rx_notification: &mut Option<Word>,
    idle_streak: &mut usize,
    pending_tx: bool,
) {
    if pending_tx {
        // ARP replies/notifications can be lost. Only the deferred-send path
        // needs a bounded wait and a backend poll, including when RX is paused.
        if timer_desc.is_some() {
            sleep_ms(timer_desc, TX_RETRY_MS);
        } else {
            idle_backoff_spin();
        }
        let _ = nanami_client::net::net_service_control(
            net_desc,
            nanami_client::net::NET_SERVICE_CONTROL_POLL,
            0,
            0,
        );
        *idle_streak = 0;
        return;
    }
    if let Some(notification) = *rx_notification {
        match nanami_runtime::ipc::notification_wait(notification) {
            Ok(_) => {
                *idle_streak = 0;
                return;
            }
            Err(e) => {
                log_request_error("[http-server] rx notification wait failed: ", e);
                *rx_notification = None;
            }
        }
    }

    *idle_streak = idle_streak.saturating_add(1);
    if timer_desc.is_some() && *idle_streak > IDLE_SPIN_BEFORE_SLEEP {
        sleep_ms(timer_desc, IDLE_RECV_SLEEP_MS);
    } else {
        idle_backoff_spin();
    }
}
