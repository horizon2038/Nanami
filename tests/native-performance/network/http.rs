use super::*;
use std::{cmp::min, ptr};
#[path = "../../../nanami/servers/apps/http-server/src/framing.rs"]
mod framing;

const META_OFFSET: Word = 0;
const RX_OFFSET: Word = 4096;
const TX_OFFSET: Word = 8192;
const TCP_FLAG_FIN: Word = 1;
const TCP_FLAG_PSH: Word = 8;
const TCP_FLAG_ACK: Word = 16;
const HTTP_CONNECTIONS: usize = 128;
const RX_BUDGET: usize = 128;
const TX_BUDGET: usize = 128;
const TCP_RECV_MAX: Word = 1400;
const HTTP_HEADER_CAP: usize = 256;
const IDLE_RECV_SPIN_LOOPS: usize = 1;
const IDLE_RECV_SLEEP_MS: Word = 1;
const IDLE_SPIN_BEFORE_SLEEP: usize = 8;
#[derive(Clone, Copy)]
enum ResponseKind {
    NotFound,
    BadRequest,
}
struct ResponseCache;
fn response_header(_: &ResponseCache, _: ResponseKind, _: bool) -> (&'static [u8], usize) {
    (b"header", 6)
}
fn build_response_cache() -> ResponseCache {
    ResponseCache
}
fn select_response_kind(_: &[u8]) -> ResponseKind {
    ResponseKind::NotFound
}
fn response_body(_: &ResponseCache, _: ResponseKind) -> &'static [u8] {
    b"body"
}
fn should_keep_alive(req: &[u8]) -> bool {
    framing::request(req)
        .ok()
        .flatten()
        .is_some_and(|r| r.keep_alive)
}
fn tx_capacity(_: Word) -> usize {
    4096
}
fn sleep_ms(_: Option<Word>, ms: Word) {
    FAKE.with(|fake| fake.borrow_mut().sleeps.push(ms));
}
fn log_request_error(_: &str, _: RequestError) {
    FAKE.with(|fake| fake.borrow_mut().logs += 1);
}

mod reactor {
    include!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../nanami/servers/apps/http-server/src/reactor.rs"
    ));

    fn setup() -> (Vec<u8>, [HttpConnection; HTTP_CONNECTIONS]) {
        let mut shm = vec![0u8; 16384];
        FAKE.with(|fake| {
            *fake.borrow_mut() = Fake {
                shm: shm.as_mut_ptr() as Word,
                ..Fake::default()
            }
        });
        (shm, [const { HttpConnection::EMPTY }; HTTP_CONNECTIONS])
    }

    #[test]
    fn batches_serve_100_independent_requests_with_five_ipcs() {
        let (mut shm, mut conns) = setup();
        shm.resize(0x20000, 0);
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.shm = shm.as_mut_ptr() as usize;
            for id in 1..=100 {
                f.incoming
                    .push_back((id, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
            }
        });
        let mut cursor = 0;
        batch_cycle(
            1,
            shm.as_mut_ptr() as Word,
            &ResponseCache,
            &mut conns,
            &mut cursor,
        )
        .unwrap();
        batch_cycle(
            1,
            shm.as_mut_ptr() as Word,
            &ResponseCache,
            &mut conns,
            &mut cursor,
        )
        .unwrap();
        FAKE.with(|f| {
            let f = f.borrow();
            assert_eq!(f.sent.len(), 100);
            assert_eq!(f.batches, 5);
            assert!(f
                .sent
                .iter()
                .all(|(_, bytes, flags)| bytes == b"headerbody" && flags & TCP_FLAG_FIN != 0));
        });
        assert!(conns.iter().all(|c| !c.active));
    }

    #[test]
    fn batches_preserve_fragmentation_pipeline_half_close_and_partial_writes() {
        let (mut shm, mut conns) = setup();
        shm.resize(0x20000, 0);
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.shm = shm.as_mut_ptr() as usize;
            f.send_limit = Some(3);
            f.incoming.push_back((1, b"GET / HTTP/1.1\r\nHo".to_vec()));
            f.incoming.push_back((
                1,
                b"st: t\r\n\r\nHEAD / HTTP/1.1\r\nHost: t\r\n\r\n".to_vec(),
            ));
            f.incoming.push_back((1, Vec::new()));
        });
        for _ in 0..10 {
            batch_cycle(
                1,
                shm.as_mut_ptr() as Word,
                &ResponseCache,
                &mut conns,
                &mut 0,
            )
            .unwrap();
            if conns.iter().all(|c| !c.active) {
                break;
            }
        }
        FAKE.with(|f| {
            let f = f.borrow();
            assert_eq!(
                f.sent
                    .iter()
                    .flat_map(|(_, b, _)| b.iter().copied())
                    .collect::<Vec<_>>(),
                b"headerbodyheader"
            );
            assert_eq!(
                f.sent
                    .iter()
                    .filter(|(_, _, flags)| flags & TCP_FLAG_FIN != 0)
                    .count(),
                1
            );
        });
        assert!(conns.iter().all(|c| !c.active));
    }

    #[test]
    fn batch_backpressure_does_not_block_other_peers_or_consume_unknown_streams() {
        let (mut shm, mut conns) = setup();
        shm.resize(0x20000, 0);
        for (i, c) in conns.iter_mut().enumerate() {
            prepare_response(c, i + 1, b"GET /", &ResponseCache);
        }
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.shm = shm.as_mut_ptr() as usize;
            f.send_error = Some(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK));
            f.incoming
                .push_back((1000, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
        });
        assert_eq!(
            batch_cycle(
                1,
                shm.as_mut_ptr() as Word,
                &ResponseCache,
                &mut conns,
                &mut 0
            )
            .unwrap(),
            (false, true)
        );
        FAKE.with(|f| {
            let f = f.borrow();
            assert_eq!(f.batches, 4);
            assert_eq!(f.recv_calls, 0);
            assert_eq!(f.incoming.len(), 1);
        });
        FAKE.with(|f| f.borrow_mut().send_error = None);
        for _ in 0..3 {
            batch_cycle(
                1,
                shm.as_mut_ptr() as Word,
                &ResponseCache,
                &mut conns,
                &mut 0,
            )
            .unwrap();
        }
        FAKE.with(|f| assert_eq!(f.borrow().sent.len(), HTTP_CONNECTIONS + 1));
        assert!(conns.iter().all(|c| !c.active));
    }

    #[test]
    fn batch_old_eof_does_not_duplicate_fin_after_http_slot_reuse() {
        let (mut shm, mut conns) = setup();
        shm.resize(0x20000, 0);
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.shm = shm.as_mut_ptr() as usize;
            for id in 1..=64 {
                f.incoming
                    .push_back((id, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
            }
            for id in 1..=64 {
                f.incoming.push_back((id, Vec::new()));
            }
        });
        for _ in 0..5 {
            batch_cycle(
                1,
                shm.as_mut_ptr() as Word,
                &ResponseCache,
                &mut conns,
                &mut 0,
            )
            .unwrap();
        }
        FAKE.with(|f| assert_eq!(f.borrow().sent.len(), 64));
        assert!(conns.iter().all(|c| !c.active));
    }

    #[test]
    fn exchange_negotiation_preserves_legacy_server_compatibility() {
        let _ = setup();
        assert!(!exchange_supported(1));
        FAKE.with(|f| f.borrow_mut().exchange_feature = true);
        assert!(exchange_supported(1));
    }

    #[test]
    fn exchange_stream_uses_one_ipc_per_response_after_the_first_receive() {
        let (mut shm, mut conns) = setup();
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            for id in 1..=100 {
                f.incoming
                    .push_back((id, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
            }
        });
        assert_eq!(
            exchange_cycle(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns,
                &mut 0
            )
            .unwrap(),
            (true, false)
        );
        FAKE.with(|f| {
            let f = f.borrow();
            assert_eq!(f.sent.len(), 100);
            assert_eq!(f.exchanges, 101);
            assert!(f
                .sent
                .iter()
                .all(|(_, bytes, flags)| bytes == b"headerbody" && flags & TCP_FLAG_FIN != 0));
        });
        assert!(conns.iter().all(|c| !c.active && c.request.capacity() == 0));
    }

    #[test]
    fn exchange_keeps_reading_when_one_peer_is_blocked() {
        let (mut shm, mut conns) = setup();
        prepare_response(&mut conns[0], 1, b"GET /", &ResponseCache);
        prepare_response(&mut conns[1], 2, b"GET /", &ResponseCache);
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.blocked_ids = vec![1];
            f.incoming
                .push_back((3, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
        });
        let mut cursor = 0;
        assert_eq!(
            exchange_cycle(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns,
                &mut cursor
            )
            .unwrap(),
            (true, true)
        );
        assert!(conns[0].active);
        assert_eq!(conns[0].header_sent, 0);
        FAKE.with(|f| {
            let f = f.borrow();
            assert_eq!(f.sent.iter().map(|s| s.0).collect::<Vec<_>>(), [2, 3]);
            assert_eq!(f.exchanges, 3);
        });
        FAKE.with(|f| f.borrow_mut().blocked_ids.clear());
        assert_eq!(
            exchange_cycle(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns,
                &mut cursor
            )
            .unwrap(),
            (true, false)
        );
    }

    #[test]
    fn exchange_full_table_does_not_consume_a_new_unretainable_stream() {
        let (mut shm, mut conns) = setup();
        for (i, conn) in conns.iter_mut().enumerate() {
            prepare_response(conn, i + 1, b"GET /", &ResponseCache);
        }
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.send_error = Some(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK));
            f.incoming
                .push_back((1000, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
        });
        assert_eq!(
            exchange_cycle(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns,
                &mut 0
            )
            .unwrap(),
            (false, true)
        );
        FAKE.with(|f| {
            let f = f.borrow();
            assert_eq!(f.incoming.len(), 1);
            assert_eq!(f.recv_calls, 0);
            assert_eq!(f.exchanges, HTTP_CONNECTIONS);
        });
    }

    #[test]
    fn exchange_does_not_repeat_fin_for_eof_after_response_completion() {
        let (mut shm, mut conns) = setup();
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.incoming
                .push_back((1, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
            f.incoming
                .push_back((2, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
            f.incoming.push_back((1, Vec::new()));
            f.incoming.push_back((2, Vec::new()));
        });
        exchange_cycle(
            1,
            shm.as_mut_ptr() as Word,
            4096,
            &ResponseCache,
            &mut conns,
            &mut 0,
        )
        .unwrap();
        FAKE.with(|f| assert_eq!(f.borrow().sent.len(), 2));
        assert!(conns.iter().all(|c| !c.active));
    }

    #[test]
    fn exchange_preserves_partial_writes_and_pipelined_head_after_half_close() {
        let (mut shm, mut conns) = setup();
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.send_limit = Some(3);
            f.incoming.push_back((
                1,
                b"GET / HTTP/1.1\r\nHost: t\r\n\r\nHEAD / HTTP/1.1\r\nHost: t\r\n\r\n".to_vec(),
            ));
            f.incoming.push_back((1, Vec::new()));
        });
        let result = exchange_cycle(
            1,
            shm.as_mut_ptr() as Word,
            4096,
            &ResponseCache,
            &mut conns,
            &mut 0,
        )
        .unwrap();
        assert_eq!(result, (true, false));
        FAKE.with(|f| {
            let f = f.borrow();
            let bytes: Vec<_> = f
                .sent
                .iter()
                .flat_map(|(_, b, _)| b.iter().copied())
                .collect();
            assert_eq!(bytes, b"headerbodyheader");
            assert_eq!(
                f.sent
                    .iter()
                    .filter(|(_, _, flags)| flags & TCP_FLAG_FIN != 0)
                    .count(),
                1
            );
        });
        assert!(conns.iter().all(|c| !c.active));
    }

    #[test]
    fn exchange_full_partial_header_table_drains_only_its_owned_streams() {
        let (mut shm, mut conns) = setup();
        for (i, conn) in conns.iter_mut().enumerate() {
            conn.active = true;
            conn.connection_id = i + 1;
            conn.request.extend_from_slice(b"GET / HTTP/1.0\r\n");
        }
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            // This unknown stream cannot be removed while every slot is owned.
            f.incoming
                .push_back((1000, b"GET / HTTP/1.0\r\n\r\n".to_vec()));
            f.incoming.push_back((1, b"\r\n".to_vec()));
        });
        let result = exchange_cycle(
            1,
            shm.as_mut_ptr() as Word,
            4096,
            &ResponseCache,
            &mut conns,
            &mut 0,
        )
        .unwrap();
        assert_eq!(result, (true, false));
        FAKE.with(|f| {
            let f = f.borrow();
            assert!(f.incoming.is_empty());
            assert_eq!(f.sent.iter().map(|s| s.0).collect::<Vec<_>>(), [1, 1000]);
        });
        assert_eq!(
            conns.iter().filter(|c| c.active).count(),
            HTTP_CONNECTIONS - 1
        );
    }

    #[test]
    fn exchange_unknown_rpc_progress_is_not_replayed() {
        let (mut shm, mut conns) = setup();
        prepare_response(&mut conns[0], 1, b"GET /", &ResponseCache);
        FAKE.with(|f| f.borrow_mut().send_error = Some(RequestError::Transport));
        assert_eq!(
            exchange_cycle(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns,
                &mut 0
            ),
            Err(RequestError::Transport)
        );
        FAKE.with(|f| assert_eq!(f.borrow().exchanges, 1));
    }

    #[test]
    fn complete_requests_do_not_allocate_or_retain_a_request_copy() {
        let (mut shm, mut conns) = setup();
        for id in 1..=100 {
            FAKE.with(|f| {
                f.borrow_mut()
                    .incoming
                    .push_back((id, b"GET / HTTP/1.0\r\n\r\n".to_vec()))
            });
            assert!(drain_tcp_rx(
                1,
                shm.as_mut_ptr() as Word,
                &ResponseCache,
                &mut conns
            ));
            assert!(conns[0].responding);
            assert_eq!(conns[0].request.capacity(), 0);
            FAKE.with(|f| assert_eq!(f.borrow().recv_calls, id * 2));
            flush_http_tx(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns,
            );
            assert!(!conns[0].active);
        }
        FAKE.with(|f| assert_eq!(f.borrow().sent.len(), 100));
    }

    #[test]
    fn complete_request_keeps_only_the_partial_pipeline_tail() {
        let (mut shm, mut conns) = setup();
        FAKE.with(|f| {
            f.borrow_mut()
                .incoming
                .push_back((7, b"GET / HTTP/1.1\r\nHost: t\r\n\r\nHE".to_vec()))
        });
        drain_tcp_rx(1, shm.as_mut_ptr() as Word, &ResponseCache, &mut conns);
        assert_eq!(conns[0].request, b"HE");
        flush_http_tx(
            1,
            shm.as_mut_ptr() as Word,
            4096,
            &ResponseCache,
            &mut conns,
        );
        assert!(conns[0].active && !conns[0].responding);
        FAKE.with(|f| {
            f.borrow_mut().incoming.push_back((
                7,
                b"AD / HTTP/1.1\r\nHost: t\r\nConnection: close\r\n\r\n".to_vec(),
            ))
        });
        drain_tcp_rx(1, shm.as_mut_ptr() as Word, &ResponseCache, &mut conns);
        flush_http_tx(
            1,
            shm.as_mut_ptr() as Word,
            4096,
            &ResponseCache,
            &mut conns,
        );
        FAKE.with(|f| {
            let f = f.borrow();
            let bytes: Vec<_> = f.sent.iter().flat_map(|s| s.1.iter().copied()).collect();
            assert_eq!(bytes, b"headerbodyheader");
        });
    }

    #[test]
    fn partial_transport_acceptance_never_repeats_a_prefix_or_fin() {
        let (mut shm, mut conns) = setup();
        prepare_response(&mut conns[0], 7, b"GET /", &ResponseCache);
        FAKE.with(|f| f.borrow_mut().send_limit = Some(3));
        for _ in 0..4 {
            flush_http_tx(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns,
            );
        }
        assert!(!conns[0].active);
        FAKE.with(|f| {
            let f = f.borrow();
            let bytes: Vec<_> = f.sent.iter().flat_map(|s| s.1.iter().copied()).collect();
            assert_eq!(bytes, b"headerbody");
            assert_eq!(f.sent.iter().filter(|s| s.2 & TCP_FLAG_FIN != 0).count(), 1);
        });
    }

    #[test]
    fn fragmented_headers_wait_and_pipelined_head_survives_peer_half_close() {
        let (mut shm, mut conns) = setup();
        FAKE.with(|f| {
            f.borrow_mut()
                .incoming
                .push_back((7, b"GET / HTTP/1.1\r\nHo".to_vec()))
        });
        drain_tcp_rx(1, shm.as_mut_ptr() as Word, &ResponseCache, &mut conns);
        assert!(conns[0].active);
        assert!(!conns[0].responding);
        assert_eq!(
            flush_http_tx(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns
            ),
            (false, false)
        );
        FAKE.with(|f| {
            let mut f = f.borrow_mut();
            f.incoming.push_back((
                7,
                b"st: test\r\n\r\nHEAD / HTTP/1.1\r\nHost: test\r\n\r\n".to_vec(),
            ));
            f.incoming.push_back((7, Vec::new()));
        });
        drain_tcp_rx(1, shm.as_mut_ptr() as Word, &ResponseCache, &mut conns);
        for _ in 0..3 {
            drain_tcp_rx(1, shm.as_mut_ptr() as Word, &ResponseCache, &mut conns);
            flush_http_tx(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns,
            );
        }
        assert!(!conns[0].active);
        FAKE.with(|f| {
            let f = f.borrow();
            let bytes: Vec<_> = f.sent.iter().flat_map(|s| s.1.iter().copied()).collect();
            assert_eq!(bytes, b"headerbodyheader");
            assert_eq!(f.sent[0].2 & TCP_FLAG_FIN, 0);
            assert_ne!(f.sent[1].2 & TCP_FLAG_FIN, 0);
        });
    }

    #[test]
    fn arp_wait_retains_response_and_retries_without_new_requests() {
        let (mut shm, mut conns) = setup();
        prepare_response(&mut conns[0], 7, b"GET /", &ResponseCache);
        FAKE.with(|fake| {
            fake.borrow_mut().send_error =
                Some(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK))
        });
        for _ in 0..3 {
            assert_eq!(
                flush_http_tx(
                    1,
                    shm.as_mut_ptr() as Word,
                    4096,
                    &ResponseCache,
                    &mut conns
                ),
                (false, true)
            );
            assert!(conns[0].active);
            assert_eq!((conns[0].header_sent, conns[0].body_sent), (0, 0));
            idle_recv_backoff(1, Some(2), &mut Some(3), &mut 0, true);
        }
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            assert_eq!(fake.waits, 0);
            assert_eq!(fake.sleeps, [TX_RETRY_MS; 3]);
            assert_eq!(fake.polls, 3);
            assert_eq!(fake.logs, 0);
            fake.send_error = None;
        });
        assert_eq!(
            flush_http_tx(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns
            ),
            (true, false)
        );
        assert!(!conns[0].active);
        FAKE.with(|fake| {
            assert_eq!(
                fake.borrow().sent,
                [(
                    7,
                    b"headerbody".to_vec(),
                    TCP_FLAG_ACK | TCP_FLAG_PSH | TCP_FLAG_FIN
                )]
            )
        });
    }

    #[test]
    fn arp_wait_after_first_chunk_does_not_repeat_sent_bytes() {
        let (mut shm, mut conns) = setup();
        prepare_response(&mut conns[0], 7, b"GET /", &ResponseCache);
        let ptr = shm.as_mut_ptr() as Word;
        assert_eq!(
            flush_http_tx(1, ptr, 4, &ResponseCache, &mut conns),
            (true, true)
        );
        FAKE.with(|fake| {
            fake.borrow_mut().send_error =
                Some(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK))
        });
        assert_eq!(
            flush_http_tx(1, ptr, 4, &ResponseCache, &mut conns),
            (false, true)
        );
        assert_eq!((conns[0].header_sent, conns[0].body_sent), (4, 0));
        FAKE.with(|fake| fake.borrow_mut().send_error = None);
        while conns[0].active {
            flush_http_tx(1, ptr, 4, &ResponseCache, &mut conns);
        }
        FAKE.with(|fake| {
            let fake = fake.borrow();
            let bytes: Vec<u8> = fake
                .sent
                .iter()
                .flat_map(|entry| entry.1.iter().copied())
                .collect();
            assert_eq!(bytes, b"headerbody");
            assert_eq!(
                fake.sent
                    .iter()
                    .filter(|entry| entry.2 & TCP_FLAG_FIN != 0)
                    .count(),
                1
            );
        });
    }

    #[test]
    fn full_response_slots_leave_requests_queued_until_a_slot_is_available() {
        let (mut shm, mut conns) = setup();
        for (i, conn) in conns.iter_mut().enumerate() {
            prepare_response(conn, i + 1, b"GET /", &ResponseCache);
        }
        FAKE.with(|fake| {
            fake.borrow_mut()
                .incoming
                .push_back((1000, b"GET / HTTP/1.0\r\n\r\n".to_vec()))
        });
        assert!(!drain_tcp_rx(
            1,
            shm.as_mut_ptr() as Word,
            &ResponseCache,
            &mut conns
        ));
        FAKE.with(|fake| assert_eq!(fake.borrow().recv_calls, 0));
        conns[0] = HttpConnection::EMPTY;
        assert!(drain_tcp_rx(
            1,
            shm.as_mut_ptr() as Word,
            &ResponseCache,
            &mut conns
        ));
        assert_eq!(conns[0].connection_id, 1000);
        FAKE.with(|fake| assert_eq!(fake.borrow().recv_calls, 1));
    }

    #[test]
    fn fin_only_is_also_retained_during_arp_resolution() {
        let (mut shm, mut conns) = setup();
        finish_peer_close(&mut conns[0], 77);
        FAKE.with(|fake| {
            fake.borrow_mut().send_error =
                Some(RequestError::Status(net::NET_SERVICE_RESPONSE_WOULD_BLOCK))
        });
        assert_eq!(
            flush_http_tx(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns
            ),
            (false, true)
        );
        FAKE.with(|fake| fake.borrow_mut().send_error = None);
        assert_eq!(
            flush_http_tx(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns
            ),
            (true, false)
        );
        FAKE.with(|fake| {
            assert_eq!(
                fake.borrow().sent,
                [(77, vec![], TCP_FLAG_ACK | TCP_FLAG_FIN)]
            )
        });
    }

    #[test]
    fn peer_fin_keeps_the_pending_response() {
        let (_, mut conns) = setup();
        prepare_response(&mut conns[0], 7, b"GET /", &ResponseCache);
        conns[0].keep_alive = true;
        conns[0].header_sent = 3;
        finish_peer_close(&mut conns[0], 7);
        assert!(!conns[0].close_only);
        assert!(conns[0].keep_alive); // already-selected header must remain immutable
        assert!(conns[0].peer_closed);
        assert_eq!(conns[0].header_sent, 3);
    }

    #[test]
    fn ordinary_idle_uses_notifications_without_timer_or_poll() {
        let _ = setup();
        idle_recv_backoff(1, Some(2), &mut Some(3), &mut 0, false);
        FAKE.with(|fake| {
            let fake = fake.borrow();
            assert_eq!(fake.waits, 1);
            assert!(fake.sleeps.is_empty());
            assert_eq!(fake.polls, 0);
        });
    }

    #[test]
    fn missing_timer_still_retries_and_polls_without_blocking_on_rx() {
        let _ = setup();
        idle_recv_backoff(1, None, &mut Some(3), &mut 0, true);
        FAKE.with(|fake| {
            let fake = fake.borrow();
            assert_eq!(fake.waits, 0);
            assert!(fake.sleeps.is_empty());
            assert_eq!(fake.polls, 1);
        });
    }

    #[test]
    fn fatal_errors_are_not_misclassified_as_arp_wait() {
        let (mut shm, mut conns) = setup();
        prepare_response(&mut conns[0], 7, b"GET /", &ResponseCache);
        FAKE.with(|fake| fake.borrow_mut().send_error = Some(RequestError::Protocol));
        assert_eq!(
            flush_http_tx(
                1,
                shm.as_mut_ptr() as Word,
                4096,
                &ResponseCache,
                &mut conns
            ),
            (true, false)
        );
        assert!(!conns[0].active);
        FAKE.with(|fake| assert_eq!(fake.borrow().logs, 1));
    }
}
