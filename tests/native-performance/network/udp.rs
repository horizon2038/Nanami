//! Real UDP receive queues. Exercise the same interleaving as concurrent
//! bulk traffic and short DNS transactions on the desktop.
use super::udp_rx::{Datagram, Queue, CAPACITY};
use super::{CLIENT_SESSION_MAX, UDP_PAYLOAD_MAX};

pub(super) fn buffers() -> Box<[Datagram; CAPACITY]> {
    (0..CAPACITY)
        .map(|_| Datagram::EMPTY)
        .collect::<Vec<_>>()
        .into_boxed_slice()
        .try_into()
        .ok()
        .unwrap()
}

fn push(q: &mut Queue, port: u16, n: u8) -> bool {
    q.push([192, 0, 2, n], [192, 0, 2, 9], 100 + n as u16, port, &[n])
}

#[test]
fn receive_on_a_second_port_does_not_reorder_the_first() {
    let mut storage = buffers();
    let mut q = Queue::new(&mut storage);
    assert!(q.bind(9, 53));
    assert!(q.bind(9, 443));
    assert!(push(&mut q, 53, 1));
    assert!(push(&mut q, 443, 2));
    assert!(push(&mut q, 53, 3));
    assert!(!q.readable(8, 53));
    assert!(!q.readable(9, 65536 + 53));
    assert!(q.pop_for(8, 53).is_none());
    assert_eq!(q.pop_for(9, 443).unwrap().bytes(), &[2]);
    assert!(!q.readable(9, 443));
    for expected in [1, 3] {
        assert!(q.readable(9, 53));
        let packet = q.pop_for(9, 53).unwrap();
        assert_eq!(packet.bytes(), &[expected]);
        assert_eq!(packet.src_ip, [192, 0, 2, expected]);
        assert_eq!(packet.dst_ip, [192, 0, 2, 9]);
        assert_eq!(packet.src_port, 100 + expected as u16);
        assert_eq!(packet.dst_port, 53);
    }
    assert_eq!(q.count, 0);
}

#[test]
fn bulk_traffic_leaves_space_for_every_other_binding() {
    let mut storage = buffers();
    let mut q = Queue::new(&mut storage);
    for owner in 1..=CLIENT_SESSION_MAX {
        for offset in 0..64 {
            assert!(q.bind(owner, (100 * owner + offset) as u16));
        }
        assert!(!q.bind(owner, (100 * owner + 64) as u16));
        assert!(q.bind(owner, (100 * owner) as u16));
    }
    for round in 0..4 {
        assert!(push(&mut q, 101, 9));
        for n in 0..=128 {
            assert!(push(&mut q, 100, n));
        }
        assert!(!push(&mut q, 100, 255));
        assert!(!push(&mut q, 101, 255));
        for owner in 1..=CLIENT_SESSION_MAX {
            for offset in 0..64 {
                let port = (100 * owner + offset) as u16;
                if port > 101 {
                    assert!(push(&mut q, port, round));
                }
            }
        }
        assert_eq!(q.count, CAPACITY);
        assert_eq!(q.pop_for(1, 101).unwrap().bytes(), &[9]);
        for n in 0..=128 {
            assert_eq!(q.pop_for(1, 100).unwrap().bytes(), &[n]);
        }
        for owner in 1..=CLIENT_SESSION_MAX {
            for offset in 0..64 {
                let port = (100 * owner + offset) as u16;
                if port > 101 {
                    assert_eq!(q.pop_for(owner, port).unwrap().bytes(), &[round]);
                }
            }
        }
        assert_eq!(q.count, 0);
    }
}

#[test]
fn unbind_and_session_teardown_cannot_deliver_old_packets_to_reused_ports() {
    let mut storage = buffers();
    let mut q = Queue::new(&mut storage);
    assert!(!q.bind(0, 53));
    assert!(!q.bind(1, 0));
    assert!(!push(&mut q, 0, 1));
    assert!(!push(&mut q, 53, 1));
    assert!(q.bind(1, 53));
    assert!(q.bind(2, 54));
    assert!(!q.bind(2, 53));
    assert!(push(&mut q, 53, 1));
    assert!(push(&mut q, 54, 2));
    assert!(push(&mut q, 53, 3));
    assert!(!q.unbind(2, 53));
    assert!(!q.unbind(1, 0));
    assert!(q.unbind(1, 53));
    assert!(!push(&mut q, 53, 4));
    assert_eq!(q.count, 1);
    assert!(q.bind(1, 53));
    assert!(!q.readable(1, 53));
    assert!(q.pop_for(1, 53).is_none());
    assert!(push(&mut q, 53, 5));
    assert!(q.bind(1, 55));
    assert!(push(&mut q, 55, 6));
    q.remove_owner(1);
    assert_eq!(q.count, 1);
    assert!(!push(&mut q, 53, 7));
    assert!(!push(&mut q, 55, 8));
    assert_eq!(q.pop_for(2, 54).unwrap().bytes(), &[2]);
    assert!(q.bind(2, 53));
    assert!(q.pop_for(2, 53).is_none());
    q.remove_owner(2);
    assert!(q.bind(1, 53));
    assert!(push(&mut q, 53, 9));
    assert_eq!(q.pop_for(1, 0).unwrap().bytes(), &[9]);
}

#[test]
fn reconfiguration_discards_data_preserves_bindings_and_limits_payloads() {
    let mut storage = buffers();
    let mut q = Queue::new(&mut storage);
    assert!(q.bind(1, 77));
    assert!(q.bind(1, 78));
    for _ in 0..32 {
        assert!(push(&mut q, 77, 1));
        assert!(push(&mut q, 78, 2));
    }
    q.clear_pending();
    assert_eq!(q.count, 0);
    assert!(!q.readable(1, 77));
    assert!(!q.readable(1, 78));
    assert!(!q.push([0; 4], [0; 4], 1, 78, &[5; UDP_PAYLOAD_MAX + 1]));
    assert!(q.push([0; 4], [0; 4], 1, 78, &[5; UDP_PAYLOAD_MAX]));
    assert!(q.pop_for(1, 0).is_none());
    assert_eq!(q.pop_for(1, 78).unwrap().bytes(), &[5; UDP_PAYLOAD_MAX]);
    assert!(push(&mut q, 77, 4));
    assert_eq!(q.pop_for(1, 0).unwrap().bytes(), &[4]);
}
