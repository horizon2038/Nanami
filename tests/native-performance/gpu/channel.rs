use super::gpu::{
    channel::*,
    transport::{Channel, Submission},
};
use std::sync::atomic::{AtomicU32, Ordering};

const DESC: Descriptor = Descriptor {
    version: VERSION,
    command_bytes: 64,
    reply_bytes: 128,
    reserved: 0,
};

fn storage() -> Vec<AtomicU32> {
    (0..DESC.layout(1).unwrap().bytes / 4)
        .map(|_| AtomicU32::new(0))
        .collect()
}

#[test]
fn layout_is_bounded_and_streams_are_cacheline_aligned() {
    let layout = DESC.layout(1).unwrap();
    assert_eq!(layout.bytes, 4096);
    assert_eq!(layout.reply.offset, 256);
    assert_eq!(layout.reply.length, 320);
    assert!(layout.command.range(2, layout.bytes).is_none());
    assert!(SharedRegion {
        resource: 1,
        offset: u64::MAX,
        length: 1
    }
    .range(1, 4096)
    .is_none());
    assert!(DESC.layout(0).is_none());
    for invalid in [
        Descriptor { version: 0, ..DESC },
        Descriptor {
            reserved: 1,
            ..DESC
        },
        Descriptor {
            command_bytes: 32,
            ..DESC
        },
        Descriptor {
            reply_bytes: 97,
            ..DESC
        },
        Descriptor {
            reply_bytes: 1 << 31,
            ..DESC
        },
    ] {
        assert!(invalid.layout(1).is_none());
    }
    assert!(Channel::attach(&storage()[..64], 1, DESC, false).is_err());
}

#[test]
fn wrap_full_idle_and_opposite_directions() {
    let words = storage();
    let mut a = Channel::attach(&words, 1, DESC, false).unwrap();
    let mut b = Channel::attach(&words, 9, DESC, true).unwrap();
    assert!(b.receive.arm().unwrap());
    assert_eq!(
        a.send.submit(&[8; 12]).unwrap(),
        Submission::Published { notify: true }
    );
    assert_eq!(a.send.submit(&[9; 5]).unwrap(), Submission::Full);
    assert!(!b.receive.arm().unwrap());
    assert_eq!(b.receive.read(&mut [0; 8]).unwrap(), 8);
    assert_eq!(
        a.send.submit(&[10; 12]).unwrap(),
        Submission::Published { notify: false }
    );
    b.send.submit(&[42; 32]).unwrap();
    let mut out = [0; 32];
    assert_eq!(b.receive.read(&mut out).unwrap(), 16);
    assert_eq!(&out[..4], &[8; 4]);
    assert_eq!(&out[4..16], &[10; 12]);
    assert_eq!(b.receive.read(&mut out).unwrap(), 0);
    assert_eq!(a.receive.read(&mut out).unwrap(), 32);
    assert_eq!(out, [42; 32]);
    a.abort();
    assert!(b.receive.arm().is_err());
    assert!(b.send.submit(&[0]).is_err());
}

#[test]
fn corrupted_positions_never_index_outside_the_ring() {
    for bad in [1, 68, u32::MAX - 3] {
        let words = storage();
        let mut a = Channel::attach(&words, 1, DESC, false).unwrap();
        let mut b = Channel::attach(&words, 2, DESC, true).unwrap();
        words[TAIL / 4].store(bad, Ordering::Release);
        assert!(b.receive.read(&mut [0; 16]).is_err());
        words[HEAD / 4].store(bad.wrapping_neg(), Ordering::Release);
        assert!(a.send.submit(&[0]).is_err());
    }
}

#[test]
fn concurrent_stream_publication_never_loses_the_idle_wakeup() {
    let words = storage();
    let mut producer = Channel::attach(&words, 1, DESC, false).unwrap();
    let mut consumer = Channel::attach(&words, 2, DESC, true).unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::scope(|s| {
        s.spawn(move || {
            for n in 0..16384 {
                loop {
                    match producer.send.submit(&[n; 4]).unwrap() {
                        Submission::Full => std::thread::yield_now(),
                        Submission::Published { notify } => {
                            if notify {
                                let _ = tx.send(());
                            }
                            break;
                        }
                    }
                }
            }
        });
        for n in 0..16384 {
            while consumer.receive.arm().unwrap() {
                rx.recv_timeout(std::time::Duration::from_secs(2)).unwrap();
            }
            let mut out = [0; 4];
            assert_eq!(consumer.receive.read(&mut out).unwrap(), 4);
            assert_eq!(out, [n; 4]);
        }
    });
}

#[test]
fn channel_grant_checks_both_owners_layout_and_single_use() {
    use super::{
        gpu::{resource::READ, session::Session},
        mock,
    };
    mock::reset();
    let mut a = Session::open(20).unwrap();
    assert!(a.create_channel(0, DESC).is_err());
    assert!(a.create_channel(42, DESC).is_err());
    let (buffer, bytes) = a.create_channel(43, DESC).unwrap();
    assert_eq!(bytes, 4096);
    assert!(a.create_channel(43, DESC).is_err());
    mock::caller(44);
    let mut third = Session::open(20).unwrap();
    assert!(third.accept_channel(a.id(), 42, DESC).is_err());
    mock::caller(43);
    let mut b = Session::open(20).unwrap();
    assert!(b.accept_channel(a.id(), 44, DESC).is_err());
    assert!(b
        .accept_channel(
            a.id(),
            42,
            Descriptor {
                reply_bytes: 64,
                ..DESC
            }
        )
        .is_err());
    let (alias, size) = b.accept_channel(a.id(), 42, DESC).unwrap();
    assert_eq!(size, bytes);
    assert!(b.accept_channel(a.id(), 42, DESC).is_err());
    assert!(b.export(alias, third.id(), READ).is_err());
    mock::caller(42);
    a.release(buffer).unwrap();
    let (cancel, _) = a.create_channel(43, DESC).unwrap();
    a.release(cancel).unwrap();
    mock::caller(43);
    assert!(b.accept_channel(a.id(), 42, DESC).is_err());
    mock::caller(42);
    a.close().unwrap();
    mock::caller(43);
    assert_eq!(b.size(alias).unwrap(), size);
    b.close().unwrap();
    mock::caller(44);
    third.close().unwrap();
    assert_eq!(mock::live(), 0);
}

#[test]
fn channel_wire_format_rejects_reserved_and_unrepresentable_bits() {
    let word = DESC.encode().unwrap();
    assert_eq!(Descriptor::decode(word), Some(DESC));
    assert!(Descriptor::decode(word | 1 << 16).is_none());
    assert!(Descriptor::decode(word | 1 << 5).is_none());
    assert!(Descriptor::decode(word | 1 << 13).is_none());
    assert!(Descriptor::decode(word | 1 << 33).is_none());
}

#[test]
fn venus_sender_only_retires_at_a_valid_renderer_head() {
    use super::gpu::transport::Sender;
    let words = storage();
    let ring = &words[..(DATA + 2048) / 4];
    assert!(Sender::attach(&[]).is_err());
    assert!(Sender::attach(&ring[..DATA / 4]).is_err());
    assert!(Sender::attach(&ring[1..]).is_err());
    assert!(Sender::attach(&words).is_err());
    let mut producer = Sender::attach(ring).unwrap();
    assert!(producer.retired().unwrap());
    assert!(matches!(
        producer.submit(&[1, 2, 3]),
        Ok(Submission::Published { .. })
    ));
    assert_eq!(producer.sequence(), 12);
    assert!(Sender::attach(ring).is_err());
    for (head, expected) in [
        (0, Some(false)),
        (8, Some(false)),
        (11, None),
        (16, None),
        (12, Some(true)),
    ] {
        ring[HEAD / 4].store(head, Ordering::Release);
        assert_eq!(producer.retired().ok(), expected);
    }
    ring[STATUS / 4].store(FATAL, Ordering::Release);
    assert!(producer.retired().is_err());
    ring[HEAD / 4].store(0, Ordering::Release);
    ring[TAIL / 4].store(0, Ordering::Release);
    assert!(Sender::attach(ring).is_err());
}

#[test]
fn indirect_commands_do_not_overlap_the_reply_or_escape_the_shared_page() {
    use nanami_uapi::alter::venus::{indirect_offset, PAGE};
    assert_eq!(indirect_offset(0, PAGE), Some(0));
    assert_eq!(indirect_offset(12, PAGE - 16), Some(16));
    assert_eq!(indirect_offset(12, PAGE - 12), None);
    for (reply, input) in [(0,0), (1,8), (4,7), (PAGE,4), (usize::MAX-3,4), (8,usize::MAX-3)] {
        assert_eq!(indirect_offset(reply,input),None);
    }
}
