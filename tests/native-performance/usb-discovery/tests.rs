use super::*;
use input::Input;
use storage::Storage;
use xhci::Controller;

fn setup() -> (Storage, [Controller; 1]) {
    MANAGER.with(|manager| *manager.borrow_mut() = Manager::default());
    SHM.with_borrow_mut(Vec::clear);
    STAGED.with_borrow_mut(Vec::clear);
    (Storage::new(25, false), [Controller::default()])
}
fn assert_manager(reports: &[usize], registrations: usize) {
    MANAGER.with(|manager| {
        let manager = manager.borrow();
        assert_eq!(manager.reports, reports);
        assert_eq!(manager.registrations, registrations);
    });
}
fn info(storage: &mut Storage, controllers: &mut [Controller]) -> Word {
    storage
        .request(
            ipc::ServiceRequest {
                identifier: 3,
                code: block::BLOCK_DEVICE_REQUEST_CONTROL,
                arg0: block::BLOCK_DEVICE_CONTROL_GET_INFO,
                arg1: 0,
                arg2: 0,
                arg3: 0,
            },
            controllers,
            &mut Input,
        )
        .0
}

#[test]
fn late_storage_is_probed_and_published_once() {
    let (mut storage, mut controllers) = setup();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[0], 0);
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[0, 1], 1);
    assert_eq!(info(&mut storage, &mut controllers), OS_RESPONSE_OK);
    let commands = controllers[0].commands;
    for _ in 0..1000 {
        storage.poll(&mut controllers, &mut Input, 24).unwrap();
    }
    assert_manager(&[0, 1], 1);
    assert_eq!(controllers[0].commands, commands);
}

#[test]
fn waiting_without_topology_changes_does_not_rescan_or_send_ipc() {
    let (mut storage, mut controllers) = setup();
    for _ in 0..1000 {
        storage.poll(&mut controllers, &mut Input, 24).unwrap();
    }
    assert_eq!(controllers[0].scans, 1);
    assert_eq!(controllers[0].commands, 0);
    assert_manager(&[0], 0);
}

#[test]
fn initial_root_is_published_without_waiting_for_another_change() {
    let (mut storage, mut controllers) = setup();
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[1], 1);
}

#[test]
fn changes_during_probe_are_enumerated_before_selection() {
    let (mut storage, mut controllers) = setup();
    controllers[0].attach();
    controllers[0].add_during_probe = true;
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[], 0); // First probe saw one root, but a second just arrived.
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[2], 0);
    controllers[0].detach();
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[2], 0); // Ambiguity remains final even after unplugging one.
}

#[test]
fn detach_during_probe_discards_the_stale_candidate() {
    let (mut storage, mut controllers) = setup();
    controllers[0].attach();
    controllers[0].remove_during_probe = true;
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[], 0);
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[0], 0);
}

#[test]
fn mounted_root_is_not_reselected_after_detach() {
    let (mut storage, mut controllers) = setup();
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    controllers[0].detach();
    assert_eq!(info(&mut storage, &mut controllers), OS_RESPONSE_FATAL);
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_eq!(info(&mut storage, &mut controllers), OS_RESPONSE_FATAL);
    assert_manager(&[1], 1);
}

#[test]
fn controller_failure_is_not_mistaken_for_an_empty_inventory() {
    let (mut storage, mut controllers) = setup();
    controllers[0].failed = true;
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[2], 0);
}

#[test]
fn partial_controller_initialization_cannot_publish_a_root() {
    let (_, mut controllers) = setup();
    let mut storage = Storage::new(25, true);
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_eq!(controllers[0].commands, 0);
    assert_manager(&[2], 0);
}

#[test]
fn roots_across_controllers_are_ambiguous() {
    let (mut storage, _) = setup();
    let mut controllers = [Controller::default(), Controller::default()];
    for controller in &mut controllers {
        controller.attach();
    }
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[2], 0);
}

fn mounted(controller: Controller) -> (Storage, [Controller; 1]) {
    let (mut storage, _) = setup();
    let mut controllers = [controller];
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    assert_manager(&[1], 1);
    assert_eq!(
        storage
            .request(
                ipc::ServiceRequest {
                    identifier: 3,
                    code: block::BLOCK_DEVICE_REQUEST_CONTROL,
                    arg0: block::BLOCK_DEVICE_CONTROL_ATTACH_SHARED_MEMORY,
                    arg1: 0,
                    arg2: 0,
                    arg3: 0,
                },
                &mut controllers,
                &mut Input
            )
            .0,
        OS_RESPONSE_OK
    );
    controllers[0].opcodes.clear();
    (storage, controllers)
}

fn flush(storage: &mut Storage, controllers: &mut [Controller]) -> Word {
    storage
        .request(
            ipc::ServiceRequest {
                identifier: 3,
                code: block::BLOCK_DEVICE_REQUEST_FLUSH,
                arg0: 0,
                arg1: 0,
                arg2: 0,
                arg3: 0,
            },
            controllers,
            &mut Input,
        )
        .0
}

#[test]
fn write_through_media_does_not_need_an_unsupported_flush_command() {
    let controller = Controller {
        write_cache: Some(false),
        flush_sense: Some(xhci::fixed_sense(5, 0x20, 0)),
        ..Controller::default()
    };
    let (mut storage, mut controllers) = mounted(controller);
    assert_eq!(flush(&mut storage, &mut controllers), OS_RESPONSE_OK);
    assert!(controllers[0].opcodes.is_empty());
}

#[test]
fn mode_sense_ten_can_confirm_write_through_after_six_is_rejected() {
    let controller = Controller {
        write_cache: Some(false),
        mode_ten_only: true,
        ..Controller::default()
    };
    let (mut storage, mut controllers) = mounted(controller);
    assert_eq!(flush(&mut storage, &mut controllers), OS_RESPONSE_OK);
    assert!(controllers[0].opcodes.is_empty());
}

#[test]
fn enabled_and_unknown_caches_require_flush_without_replaying_it() {
    for write_cache in [Some(true), None] {
        for sense in [xhci::fixed_sense(5, 0x20, 0), xhci::fixed_sense(3, 0x0c, 0)] {
            let controller = Controller {
                write_cache,
                flush_sense: Some(sense),
                ..Controller::default()
            };
            let (mut storage, mut controllers) = mounted(controller);
            assert_eq!(flush(&mut storage, &mut controllers), OS_RESPONSE_FATAL);
            assert_eq!(
                controllers[0].opcodes,
                [
                    mass_storage::SYNCHRONIZE_CACHE_10,
                    mass_storage::REQUEST_SENSE
                ]
            );
        }
    }
}

#[test]
fn valid_flush_for_enabled_or_unknown_cache_still_reaches_the_device() {
    for write_cache in [Some(true), None] {
        let (mut storage, mut controllers) = mounted(Controller {
            write_cache,
            ..Controller::default()
        });
        assert_eq!(flush(&mut storage, &mut controllers), OS_RESPONSE_OK);
        assert_eq!(controllers[0].opcodes, [mass_storage::SYNCHRONIZE_CACHE_10]);
    }
}

#[test]
fn malformed_modes_do_not_enable_unsafe_flush_bypass() {
    let (mut storage, mut controllers) = mounted(Controller {
        write_cache: Some(false),
        malformed_mode: true,
        flush_sense: Some(xhci::fixed_sense(5, 0x20, 0)),
        ..Controller::default()
    });
    assert_eq!(flush(&mut storage, &mut controllers), OS_RESPONSE_FATAL);
    assert_eq!(
        controllers[0].opcodes,
        [
            mass_storage::SYNCHRONIZE_CACHE_10,
            mass_storage::REQUEST_SENSE
        ]
    );
}

#[test]
fn failed_or_deferred_sense_never_turns_a_flush_into_success() {
    let mut deferred = xhci::fixed_sense(5, 0x20, 0);
    deferred[0] = 0x71;
    for (sense_error, sense) in [(true, xhci::fixed_sense(5, 0x20, 0)), (false, deferred)] {
        let (mut storage, mut controllers) = mounted(Controller {
            write_cache: Some(true),
            flush_sense: Some(sense),
            sense_error,
            ..Controller::default()
        });
        assert_eq!(flush(&mut storage, &mut controllers), OS_RESPONSE_FATAL);
        assert_eq!(
            controllers[0].opcodes,
            [
                mass_storage::SYNCHRONIZE_CACHE_10,
                mass_storage::REQUEST_SENSE
            ]
        );
    }
}

#[test]
fn transport_failure_does_not_issue_sense_or_retry() {
    let (mut storage, mut controllers) = mounted(Controller {
        write_cache: Some(true),
        flush_error: Some(RequestError::Transport),
        ..Controller::default()
    });
    assert_eq!(flush(&mut storage, &mut controllers), OS_RESPONSE_FATAL);
    assert_eq!(controllers[0].opcodes, [mass_storage::SYNCHRONIZE_CACHE_10]);
}

#[test]
fn cache_query_transport_errors_cannot_publish_a_writable_root() {
    for error in [RequestError::Transport, RequestError::Unsupported] {
        let (mut storage, _) = setup();
        let mut controllers = [Controller {
            mode_error: Some(error),
            ..Controller::default()
        }];
        controllers[0].attach();
        storage.poll(&mut controllers, &mut Input, 24).unwrap();
        assert_manager(&[2], 0);
        assert_eq!(
            controllers[0].opcodes.last(),
            Some(&mass_storage::MODE_SENSE_6)
        );
    }
}

#[test]
fn unavailable_optional_sense_keeps_cache_unknown_and_flush_required() {
    let (mut storage, mut controllers) = mounted(Controller {
        sense_error: true,
        ..Controller::default()
    });
    assert_eq!(flush(&mut storage, &mut controllers), OS_RESPONSE_OK);
    assert_eq!(controllers[0].opcodes, [mass_storage::SYNCHRONIZE_CACHE_10]);
}

fn attach_window(
    storage: &mut Storage,
    controllers: &mut [Controller],
    bytes: usize,
) -> (Word, Word, Word) {
    storage.request(
        ipc::ServiceRequest {
            identifier: 3,
            code: block::BLOCK_DEVICE_REQUEST_CONTROL,
            arg0: block::BLOCK_DEVICE_CONTROL_ATTACH_SHARED_MEMORY,
            arg1: bytes,
            arg2: 0,
            arg3: 0,
        },
        controllers,
        &mut Input,
    )
}

fn root_io(
    storage: &mut Storage,
    controllers: &mut [Controller],
    write: bool,
    blocks: usize,
    offset: usize,
) -> (Word, Word, Word) {
    storage.request(
        ipc::ServiceRequest {
            identifier: 3,
            code: if write {
                block::BLOCK_DEVICE_REQUEST_WRITE
            } else {
                block::BLOCK_DEVICE_REQUEST_READ
            },
            arg0: 0,
            arg1: blocks,
            arg2: offset,
            arg3: 0,
        },
        controllers,
        &mut Input,
    )
}

#[test]
fn superspeed_checks_one_read_before_large_io_and_retains_window_bounds() {
    let (mut storage, mut controllers) = mounted(Controller {
        large: true,
        ..Default::default()
    });
    let bytes = mass_storage::MAX_DATA_BYTES;
    let blocks = bytes / 1024;
    assert_eq!(controllers[0].read_probes, [bytes]);
    assert_eq!(
        attach_window(&mut storage, &mut controllers, 0),
        (OS_RESPONSE_OK, 0x20000000, bytes)
    );
    SHM.with_borrow(|mem| assert!(mem.iter().all(|&byte| byte == 0)));
    for offset in [1, usize::MAX] {
        assert_eq!(
            root_io(&mut storage, &mut controllers, false, blocks, offset).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    assert_eq!(
        root_io(&mut storage, &mut controllers, true, blocks + 1, 0).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    assert!(controllers[0].opcodes.is_empty());
    for write in [false, true] {
        assert_eq!(
            root_io(&mut storage, &mut controllers, write, blocks, 0),
            (OS_RESPONSE_OK, bytes, 0)
        );
    }
    assert_eq!(controllers[0].opcodes, [0x28, 0x2a]);
    controllers[0].fail_write = true;
    assert_ne!(
        root_io(&mut storage, &mut controllers, true, blocks, 0).0,
        OS_RESPONSE_OK
    );
    assert_eq!(
        controllers[0].opcodes,
        [0x28, 0x2a, 0x2a, mass_storage::REQUEST_SENSE]
    );
}

#[test]
fn short_or_rejected_read_and_allocation_failure_limit_future_writes() {
    for failure in 0..3 {
        FAIL_LARGE.set(failure == 2);
        let (mut storage, mut controllers) = mounted(Controller {
            large: true,
            short_read: failure == 0,
            reject_read: failure == 1,
            ..Default::default()
        });
        FAIL_LARGE.set(false);
        let old = block::BLOCK_DEVICE_DEFAULT_SHM_BYTES;
        assert_eq!(
            attach_window(&mut storage, &mut controllers, 0),
            (OS_RESPONSE_OK, 0x20000000, old)
        );
        assert_eq!(
            root_io(&mut storage, &mut controllers, true, old / 1024 + 1, 0).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
        assert!(controllers[0].opcodes.is_empty());
    }
}

fn open_view(bytes: usize) -> ipc::ServiceRequest {
    ipc::ServiceRequest {
        arg0: block::BLOCK_DEVICE_CONTROL_OPEN_READ_VIEW,
        arg1: bytes,
        ..register(21)
    }
}

#[test]
fn read_view_belongs_to_the_attached_owner_and_respects_both_bounds() {
    let cap = 2 << 20;
    let (mut s, mut c) = mounted(Controller {
        large: true,
        ..Default::default()
    });
    let read = ipc::ServiceRequest {
        identifier: 3,
        code: block::BLOCK_DEVICE_REQUEST_READ_VIEW,
        arg0: 0,
        arg1: cap / 1024,
        ..Default::default()
    };
    for bad in [
        read,
        open_view(0),
        open_view(65536),
        open_view(cap - 1),
        open_view(8 << 20),
        ipc::ServiceRequest {
            identifier: 11,
            ..open_view(cap)
        },
        ipc::ServiceRequest {
            arg2: 1,
            ..open_view(cap)
        },
        ipc::ServiceRequest {
            arg3: 1,
            ..open_view(cap)
        },
    ] {
        assert_eq!(
            s.request(bad, &mut c, &mut Input).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    for _ in 0..2 {
        assert_eq!(
            s.request(open_view(cap), &mut c, &mut Input),
            (OS_RESPONSE_OK, 0x4000_0000, cap)
        );
    }
    for bad in [
        open_view(cap / 2),
        ipc::ServiceRequest {
            identifier: 11,
            ..read
        },
        ipc::ServiceRequest { arg0: 7982, ..read },
        ipc::ServiceRequest {
            arg1: cap / 1024 + 1,
            ..read
        },
        ipc::ServiceRequest { arg2: 1, ..read },
        ipc::ServiceRequest { arg3: 1, ..read },
    ] {
        assert_eq!(
            s.request(bad, &mut c, &mut Input).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    assert!(c[0].opcodes.is_empty());
    assert_eq!(
        s.request(read, &mut c, &mut Input),
        (OS_RESPONSE_OK, cap, 0)
    );
    assert!(c[0].view.iter().all(|&b| b == 0xab));
    SHM.with_borrow(|mem| assert!(mem.iter().all(|&b| b == 0)));
    c[0].view.fill(0x47);
    assert_eq!(root_io(&mut s, &mut c, false, 1, 0).1, 1024);
    assert_eq!(root_io(&mut s, &mut c, true, 1, 0).1, 1024);
    assert!(c[0].view.iter().all(|&b| b == 0x47));
    c[0].short_read = true;
    assert_eq!(
        s.request(read, &mut c, &mut Input),
        (OS_RESPONSE_FATAL, 0, 0)
    );
    c[0].fail_read = true;
    assert_eq!(
        s.request(read, &mut c, &mut Input),
        (OS_RESPONSE_FATAL, 0, 0)
    );
    assert_eq!(
        s.request(read, &mut c, &mut Input),
        (OS_RESPONSE_FATAL, 0, 0)
    );
    assert_eq!(c[0].opcodes, [0x28, 0x28, 0x2a, 0x28, 0x28]);
}

#[test]
fn a_hint_serves_only_successful_contained_reads_until_its_tail_is_consumed() {
    let cap = 1 << 20;
    let (mut s, mut c) = mounted(Controller {
        large: true,
        ..Default::default()
    });
    let read = ipc::ServiceRequest {
        identifier: 3,
        code: block::BLOCK_DEVICE_REQUEST_READ_VIEW,
        arg0: 100,
        arg1: cap / 1024,
        ..Default::default()
    };
    let hint = ipc::ServiceRequest {
        code: block::BLOCK_DEVICE_REQUEST_PREFETCH_VIEW,
        ..read
    };
    assert_eq!(
        s.request(hint, &mut c, &mut Input).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    assert_eq!(
        s.request(open_view(cap), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    for bad in [
        ipc::ServiceRequest {
            identifier: 7,
            ..hint
        },
        ipc::ServiceRequest { arg0: 7982, ..hint },
        ipc::ServiceRequest {
            arg1: cap / 1024 + 1,
            ..hint
        },
        ipc::ServiceRequest { arg2: 1, ..hint },
    ] {
        assert_eq!(
            s.request(bad, &mut c, &mut Input).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    assert_eq!(s.complete_prefetch(&mut c, &mut Input), 0);
    assert_eq!(s.request(hint, &mut c, &mut Input), (OS_RESPONSE_OK, 0, 0));
    assert!(c[0].opcodes.is_empty());
    assert_eq!(s.complete_prefetch(&mut c, &mut Input), cap);
    assert_eq!(s.complete_prefetch(&mut c, &mut Input), 0);
    assert_eq!(
        s.request(read, &mut c, &mut Input),
        (OS_RESPONSE_OK, cap, 1)
    );
    assert_eq!(c[0].opcodes, [0x28]);
    assert_eq!(
        s.request(read, &mut c, &mut Input),
        (OS_RESPONSE_OK, cap, 0)
    );
    assert_eq!(s.request(hint, &mut c, &mut Input).0, OS_RESPONSE_OK);
    assert_eq!(s.complete_prefetch(&mut c, &mut Input), cap);
    c[0].opcodes.clear();
    for i in 0..4 {
        let part = ipc::ServiceRequest {
            arg0: 100 + i * 256,
            arg1: 256,
            ..read
        };
        // Advancing a smaller read-ahead window inside a large hit
        // cannot replace it or issue another disk command.
        let smaller = ipc::ServiceRequest {
            code: hint.code,
            ..part
        };
        assert_eq!(s.request(smaller, &mut c, &mut Input).0, OS_RESPONSE_OK);
        assert_eq!(s.complete_prefetch(&mut c, &mut Input), 0);
        assert_eq!(
            s.request(part, &mut c, &mut Input),
            (OS_RESPONSE_OK, cap / 4, i * (cap / 4) + 1)
        );
    }
    assert!(c[0].opcodes.is_empty());
    assert_eq!(
        s.request(read, &mut c, &mut Input),
        (OS_RESPONSE_OK, cap, 0)
    );
    for miss in [
        ipc::ServiceRequest { arg0: 99, ..read },
        ipc::ServiceRequest { arg0: 101, ..read },
        ipc::ServiceRequest {
            arg0: 612,
            arg1: 513,
            ..read
        },
    ] {
        assert_eq!(s.request(hint, &mut c, &mut Input).0, OS_RESPONSE_OK);
        assert_eq!(s.complete_prefetch(&mut c, &mut Input), cap);
        c[0].opcodes.clear();
        assert_eq!(
            s.request(miss, &mut c, &mut Input),
            (OS_RESPONSE_OK, miss.arg1 * 1024, 0)
        );
        assert_eq!(c[0].opcodes, [0x28]);
    }
    c[0].short_read = true;
    assert_eq!(s.request(hint, &mut c, &mut Input).0, OS_RESPONSE_OK);
    assert_eq!(s.complete_prefetch(&mut c, &mut Input), 0);
    c[0].short_read = false;
    assert_eq!(
        s.request(read, &mut c, &mut Input),
        (OS_RESPONSE_OK, cap, 0)
    );
}

#[test]
fn ordinary_and_periodic_writes_invalidate_only_overlapping_hints() {
    let cap = 1 << 20;
    let (mut s, mut c) = mounted(Controller {
        large: true,
        ..Default::default()
    });
    assert_eq!(
        s.request(open_view(cap), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    assert_eq!(
        s.request(register(21), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    assert_eq!(
        s.request(open_writes(), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    let read = ipc::ServiceRequest {
        identifier: 3,
        code: block::BLOCK_DEVICE_REQUEST_READ_VIEW,
        arg0: 100,
        arg1: cap / 1024,
        ..Default::default()
    };
    let hint = ipc::ServiceRequest {
        code: block::BLOCK_DEVICE_REQUEST_PREFETCH_VIEW,
        ..read
    };
    for periodic in [false, true] {
        for (first, hit) in [(96, 1), (97, 0), (100, 0), (1123, 0), (1124, 1)] {
            assert_eq!(s.request(hint, &mut c, &mut Input).0, OS_RESPONSE_OK);
            assert_eq!(s.complete_prefetch(&mut c, &mut Input), cap);
            c[0].opcodes.clear();
            let write = ipc::ServiceRequest {
                arg0: first,
                ..write_at(0)
            };
            if periodic {
                STAGED.with_borrow_mut(|mem| mem[..4096].fill(0xab));
                let (ok, ticket, _) = s.request(write, &mut c, &mut Input);
                assert_eq!(ok, OS_RESPONSE_OK);
                assert_eq!(s.complete_writeback(&mut c, &mut Input), 4096);
                assert_eq!(
                    s.request(collect(ticket), &mut c, &mut Input).0,
                    OS_RESPONSE_OK
                );
            } else {
                SHM.with_borrow_mut(|mem| mem[..4096].fill(0xab));
                let write = ipc::ServiceRequest {
                    code: block::BLOCK_DEVICE_REQUEST_WRITE,
                    ..write
                };
                assert_eq!(s.request(write, &mut c, &mut Input).0, OS_RESPONSE_OK);
            }
            assert_eq!(
                s.request(read, &mut c, &mut Input),
                (OS_RESPONSE_OK, cap, hit)
            );
            assert_eq!(c[0].opcodes, [0x2a, 0x28][..2 - hit]);
        }
    }
}

#[test]
fn unavailable_dma_result_does_not_break_normal_io() {
    let (mut s, mut c) = mounted(Controller {
        large: true,
        fail_view: true,
        ..Default::default()
    });
    assert_ne!(
        s.request(open_view(4 << 20), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    assert!(c[0].opcodes.is_empty());
    assert_eq!(
        root_io(&mut s, &mut c, false, 4096, 0),
        (OS_RESPONSE_OK, 4 << 20, 0)
    );
    assert_eq!(
        root_io(&mut s, &mut c, true, 4096, 0),
        (OS_RESPONSE_OK, 4 << 20, 0)
    );
}

#[test]
fn a_smaller_proven_window_survives_a_larger_refusal_or_mapping_limit() {
    const MIB: usize = 1 << 20;
    for limit in [MIB, 2 * MIB] {
        for mapping_limited in [true, false] {
            if mapping_limited {
                SHM_LIMIT.set(limit);
            }
            let (mut s, mut c) = mounted(Controller {
                large: true,
                maximum_read: Some(limit),
                ..Default::default()
            });
            SHM_LIMIT.set(usize::MAX);
            assert_eq!(
                attach_window(&mut s, &mut c, 0),
                (OS_RESPONSE_OK, 0x20000000, limit)
            );
            let expected: Vec<_> = mass_storage::root_windows(u64::MAX)
                .filter(|&n| n >= limit && (!mapping_limited || n == limit))
                .collect();
            assert_eq!(c[0].read_probes, expected);
            SHM.with_borrow(|mem| assert!(mem.iter().all(|&b| b == 0)));
            assert_eq!(
                root_io(&mut s, &mut c, true, limit / 1024 + 1, 0).0,
                OS_RESPONSE_INVALID_ARGUMENT
            );
            assert!(c[0].opcodes.is_empty());
            assert_eq!(root_io(&mut s, &mut c, false, limit / 1024, 0).1, limit);
            assert_eq!(root_io(&mut s, &mut c, true, limit / 1024, 0).1, limit);
            assert_eq!(c[0].opcodes, [0x28, 0x2a]);
        }
    }
}

#[test]
fn failed_transport_during_read_probe_never_enables_writes() {
    let (mut storage, mut controllers) = setup();
    controllers[0].large = true;
    controllers[0].fail_read = true;
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    controllers[0].opcodes.clear();
    assert_ne!(
        attach_window(&mut storage, &mut controllers, 0).0,
        OS_RESPONSE_OK
    );
    assert_ne!(
        root_io(&mut storage, &mut controllers, true, 1, 0).0,
        OS_RESPONSE_OK
    );
    assert_eq!(controllers[0].opcodes, [0x28]);
}

#[test]
fn explicit_small_window_needs_no_extra_scsi_commands() {
    let (mut storage, mut controllers) = setup();
    controllers[0].large = true;
    controllers[0].attach();
    storage.poll(&mut controllers, &mut Input, 24).unwrap();
    controllers[0].opcodes.clear();
    assert_eq!(
        attach_window(&mut storage, &mut controllers, 4096),
        (OS_RESPONSE_OK, 0x20000000, 4096)
    );
    assert_eq!(
        root_io(&mut storage, &mut controllers, false, 5, 0).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    assert!(controllers[0].opcodes.is_empty());
}

fn register(slot: Word) -> ipc::ServiceRequest {
    ipc::ServiceRequest {
        identifier: 3,
        code: block::BLOCK_DEVICE_REQUEST_CONTROL,
        arg0: block::BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH,
        arg1: slot,
        ..Default::default()
    }
}
fn submit() -> ipc::ServiceRequest {
    ipc::ServiceRequest {
        identifier: 3,
        code: block::BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH,
        ..Default::default()
    }
}
fn collect(ticket: Word) -> ipc::ServiceRequest {
    ipc::ServiceRequest {
        identifier: 3,
        code: block::BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK,
        arg0: ticket,
        ..Default::default()
    }
}

#[test]
fn periodic_flush_is_bound_to_the_session_and_collected_exactly_once() {
    let (mut s, mut c) = mounted(Controller::default());
    assert_eq!(
        s.request(submit(), &mut c, &mut Input).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    for request in [
        ipc::ServiceRequest {
            identifier: 4,
            ..register(21)
        },
        ipc::ServiceRequest {
            arg2: 1,
            ..register(21)
        },
        register(0),
    ] {
        assert_ne!(s.request(request, &mut c, &mut Input).0, OS_RESPONSE_OK);
    }
    for _ in 0..2 {
        assert_eq!(
            s.request(register(21), &mut c, &mut Input),
            (OS_RESPONSE_OK, 0, 0)
        );
    }
    assert_eq!(COPIES.get(), 1);
    assert_ne!(
        s.request(register(22), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    for request in [
        ipc::ServiceRequest {
            identifier: 4,
            ..submit()
        },
        ipc::ServiceRequest {
            arg3: 1,
            ..submit()
        },
    ] {
        assert_ne!(s.request(request, &mut c, &mut Input).0, OS_RESPONSE_OK);
    }
    let (ok, ticket, ready) = s.request(submit(), &mut c, &mut Input);
    assert_eq!((ok, ready), (OS_RESPONSE_OK, 0));
    assert_ne!(ticket, 0);
    assert_eq!(
        s.request(collect(ticket), &mut c, &mut Input).0,
        block::BLOCK_DEVICE_RESPONSE_PENDING
    );
    assert!(c[0].opcodes.is_empty());
    s.complete_writeback(&mut c, &mut Input);
    s.complete_writeback(&mut c, &mut Input);
    assert_eq!(NOTIFIED.get(), 1);
    assert_eq!(c[0].opcodes, [mass_storage::SYNCHRONIZE_CACHE_10]);
    for request in [
        submit(),
        collect(ticket + 1),
        ipc::ServiceRequest {
            identifier: 4,
            ..collect(ticket)
        },
        ipc::ServiceRequest {
            arg1: 2,
            ..collect(ticket)
        },
    ] {
        assert_ne!(s.request(request, &mut c, &mut Input).0, OS_RESPONSE_OK);
    }
    let wait = ipc::ServiceRequest {
        arg1: 1,
        ..collect(ticket)
    };
    assert_eq!(s.request(wait, &mut c, &mut Input), (OS_RESPONSE_OK, 0, 0));
    assert_ne!(s.request(wait, &mut c, &mut Input).0, OS_RESPONSE_OK);
    assert_ne!(s.request(submit(), &mut c, &mut Input).1, ticket);
}

#[test]
fn periodic_failures_survive_a_lost_wakeup_without_replay() {
    LOSE_WAKE.set(true);
    let (mut s, mut c) = mounted(Controller {
        write_cache: Some(true),
        flush_error: Some(RequestError::Status(47)),
        ..Default::default()
    });
    assert_eq!(
        s.request(register(21), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    let (ok, ticket, _) = s.request(submit(), &mut c, &mut Input);
    assert_eq!(ok, OS_RESPONSE_OK);
    s.complete_writeback(&mut c, &mut Input);
    LOSE_WAKE.set(false);
    assert_eq!(s.request(collect(ticket), &mut c, &mut Input), (47, 0, 0));
    assert_eq!(
        s.request(collect(ticket), &mut c, &mut Input).0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    assert_eq!(NOTIFIED.get(), 1);
    assert_eq!(c[0].opcodes, [mass_storage::SYNCHRONIZE_CACHE_10]);
}

#[test]
fn failed_notification_copy_preserves_the_synchronous_path() {
    let (mut s, mut c) = mounted(Controller::default());
    for slot in [22, 21] {
        assert_ne!(
            s.request(register(slot), &mut c, &mut Input).0,
            OS_RESPONSE_OK
        );
    }
    assert_eq!(COPIES.get(), 1);
    assert_ne!(s.request(submit(), &mut c, &mut Input).0, OS_RESPONSE_OK);
    assert_eq!(flush(&mut s, &mut c), OS_RESPONSE_OK);
    assert_eq!(c[0].opcodes, [mass_storage::SYNCHRONIZE_CACHE_10]);
}

#[test]
fn write_through_root_needs_no_periodic_device_work() {
    let (mut s, mut c) = mounted(Controller {
        write_cache: Some(false),
        ..Default::default()
    });
    assert_eq!(
        s.request(register(21), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    let (status, ticket, ready) = s.request(submit(), &mut c, &mut Input);
    assert_eq!((status, ready), (OS_RESPONSE_OK, 1));
    assert_eq!(
        s.request(collect(ticket), &mut c, &mut Input),
        (OS_RESPONSE_OK, 0, 0)
    );
    assert!(c[0].opcodes.is_empty());
    assert_eq!(NOTIFIED.get(), 0);
}

fn open_writes() -> ipc::ServiceRequest {
    ipc::ServiceRequest {
        arg0: block::BLOCK_DEVICE_CONTROL_OPEN_PERIODIC_WRITES,
        ..register(0)
    }
}

fn write_at(offset: Word) -> ipc::ServiceRequest {
    ipc::ServiceRequest {
        code: block::BLOCK_DEVICE_REQUEST_SUBMIT_WRITE,
        arg0: 100,
        arg1: 4,
        arg2: offset,
        ..submit()
    }
}

#[test]
fn direct_writeback_sends_only_the_owned_snapshot_range_once() {
    const CAP: usize = 4 << 20;
    for (offset, bytes, fail_write) in [
        (0, CAP, false),
        (CAP - 4096, 4096, false),
        (4096, 4096, true),
    ] {
        let (mut s, mut c) = mounted(Controller {
            large: true,
            direct_writeback: true,
            fail_write,
            ..Default::default()
        });
        assert_eq!(
            s.request(register(21), &mut c, &mut Input).0,
            OS_RESPONSE_OK
        );
        let foreign = ipc::ServiceRequest {
            identifier: 4,
            ..open_writes()
        };
        assert_ne!(s.request(foreign, &mut c, &mut Input).0, OS_RESPONSE_OK);
        assert!(c[0].write_view.is_empty());
        for _ in 0..2 {
            assert_eq!(
                s.request(open_writes(), &mut c, &mut Input),
                (OS_RESPONSE_OK, 0x5000_0000, CAP)
            );
        }
        assert_eq!(
            s.request(open_view(CAP), &mut c, &mut Input).0,
            OS_RESPONSE_OK
        );
        c[0].write_view[offset..offset + bytes].fill(0xab);
        c[0].view.fill(0x41);
        let write = ipc::ServiceRequest {
            arg1: bytes / 1024,
            ..write_at(offset)
        };
        for bad in [
            ipc::ServiceRequest {
                arg2: CAP - bytes + 1,
                ..write
            },
            ipc::ServiceRequest {
                arg2: usize::MAX,
                ..write
            },
            ipc::ServiceRequest {
                identifier: 4,
                ..write
            },
        ] {
            assert_ne!(s.request(bad, &mut c, &mut Input).0, OS_RESPONSE_OK);
        }
        let (ok, ticket, ready) = s.request(write, &mut c, &mut Input);
        assert_eq!((ok, ready), (OS_RESPONSE_OK, 0));
        assert_ne!(s.request(write, &mut c, &mut Input).0, OS_RESPONSE_OK);
        assert_ne!(
            s.request(open_writes(), &mut c, &mut Input).0,
            OS_RESPONSE_OK
        );
        assert!(c[0].dma_writes.is_empty());
        SHM.with_borrow_mut(|mem| mem.fill(0x55));
        let sent = if fail_write { 0 } else { bytes };
        assert_eq!(s.complete_writeback(&mut c, &mut Input), sent);
        assert_eq!(s.complete_writeback(&mut c, &mut Input), 0);
        let status = if fail_write {
            OS_RESPONSE_FATAL
        } else {
            OS_RESPONSE_OK
        };
        assert_eq!(
            s.request(collect(ticket), &mut c, &mut Input),
            (status, sent, 0)
        );
        assert_eq!(c[0].dma_writes, [(offset, bytes)]);
        assert!(c[0].view.iter().all(|&b| b == 0x41));
        SHM.with_borrow(|mem| assert!(mem.iter().all(|&b| b == 0x55)));
    }
}

#[test]
fn large_writeback_maps_independently_and_uses_the_smaller_negotiated_size() {
    for capacity in [2 << 20, 4 << 20] {
        let (mut s, mut c) = mounted(Controller {
            large: true,
            ..Default::default()
        });
        assert_eq!(
            s.request(register(21), &mut c, &mut Input).0,
            OS_RESPONSE_OK
        );
        SHM_LIMIT.set(capacity);
        assert_eq!(
            s.request(open_writes(), &mut c, &mut Input),
            (OS_RESPONSE_OK, 0x30000000, capacity)
        );
        SHM_LIMIT.set(usize::MAX);
        STAGED.with_borrow_mut(|staged| staged.fill(0xab));
        let full = ipc::ServiceRequest {
            arg1: capacity / 1024,
            ..write_at(0)
        };
        let overflow = ipc::ServiceRequest { arg2: 1, ..full };
        assert_eq!(
            s.request(overflow, &mut c, &mut Input).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
        let (ok, ticket, ready) = s.request(full, &mut c, &mut Input);
        assert_eq!((ok, ready), (OS_RESPONSE_OK, 0));
        assert_eq!(s.complete_writeback(&mut c, &mut Input), capacity);
        assert_eq!(
            s.request(collect(ticket), &mut c, &mut Input),
            (OS_RESPONSE_OK, capacity, 0)
        );
        assert_eq!(c[0].opcodes, [0x2a]);
        SHM.with_borrow(|mem| assert!(mem.iter().all(|&b| b == 0)));
    }
}

#[test]
fn periodic_writes_validate_both_windows_and_share_one_ticket_with_flush() {
    let (mut s, mut c) = mounted(Controller::default());
    assert_ne!(
        s.request(open_writes(), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    assert_eq!(
        s.request(register(21), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    for request in [
        ipc::ServiceRequest {
            identifier: 4,
            ..open_writes()
        },
        ipc::ServiceRequest {
            arg1: 1,
            ..open_writes()
        },
        write_at(0),
    ] {
        assert_ne!(s.request(request, &mut c, &mut Input).0, OS_RESPONSE_OK);
    }
    let (ok, peer, bytes) = s.request(open_writes(), &mut c, &mut Input);
    assert_eq!((ok, peer), (OS_RESPONSE_OK, 0x30000000));
    assert_eq!(
        s.request(open_writes(), &mut c, &mut Input),
        (ok, peer, bytes)
    );
    for request in [
        ipc::ServiceRequest {
            identifier: 4,
            ..write_at(0)
        },
        ipc::ServiceRequest {
            arg0: 7982,
            ..write_at(0)
        },
        ipc::ServiceRequest {
            arg1: 0,
            ..write_at(0)
        },
        ipc::ServiceRequest {
            arg1: 65,
            ..write_at(0)
        },
        ipc::ServiceRequest {
            arg3: 1,
            ..write_at(0)
        },
        write_at(bytes - 4095),
        write_at(usize::MAX),
    ] {
        assert_eq!(
            s.request(request, &mut c, &mut Input).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    STAGED.with_borrow_mut(|mem| mem[bytes - 4096..].fill(0xab));
    let (ok, ticket, ready) = s.request(write_at(bytes - 4096), &mut c, &mut Input);
    assert_eq!((ok, ready), (OS_RESPONSE_OK, 0));
    assert!(c[0].opcodes.is_empty());
    for request in [submit(), write_at(0), open_writes()] {
        assert_ne!(s.request(request, &mut c, &mut Input).0, OS_RESPONSE_OK);
    }
    assert_eq!(s.complete_writeback(&mut c, &mut Input), 4096);
    assert_eq!(s.complete_writeback(&mut c, &mut Input), 0);
    assert_eq!(c[0].opcodes, [0x2a]);
    assert_eq!(NOTIFIED.get(), 1);
    SHM.with_borrow(|mem| assert!(mem.iter().all(|&x| x == 0)));
    assert_ne!(s.request(submit(), &mut c, &mut Input).0, OS_RESPONSE_OK);
    assert_eq!(
        s.request(collect(ticket), &mut c, &mut Input),
        (OS_RESPONSE_OK, 4096, 0)
    );
    assert_ne!(
        s.request(collect(ticket), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    assert_eq!(s.request(submit(), &mut c, &mut Input).0, OS_RESPONSE_OK);
}

#[test]
fn unavailable_write_window_keeps_flush_registration_and_sync_io() {
    let (mut s, mut c) = mounted(Controller::default());
    assert_eq!(
        s.request(register(21), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    FAIL_LARGE.set(true);
    assert_ne!(
        s.request(open_writes(), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    FAIL_LARGE.set(false);
    assert_ne!(s.request(write_at(0), &mut c, &mut Input).0, OS_RESPONSE_OK);
    assert_eq!(root_io(&mut s, &mut c, false, 4, 0).0, OS_RESPONSE_OK);
    assert_eq!(root_io(&mut s, &mut c, true, 4, 0).0, OS_RESPONSE_OK);
    assert_eq!(s.request(submit(), &mut c, &mut Input).0, OS_RESPONSE_OK);
}

#[test]
fn failed_periodic_write_is_reported_once_even_if_the_notification_is_lost() {
    let (mut s, mut c) = mounted(Controller {
        fail_write: true,
        ..Default::default()
    });
    assert_eq!(
        s.request(register(21), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    assert_eq!(
        s.request(open_writes(), &mut c, &mut Input).0,
        OS_RESPONSE_OK
    );
    let (ok, ticket, _) = s.request(write_at(0), &mut c, &mut Input);
    assert_eq!(ok, OS_RESPONSE_OK);
    LOSE_WAKE.set(true);
    assert_eq!(s.complete_writeback(&mut c, &mut Input), 0);
    LOSE_WAKE.set(false);
    assert_eq!(
        s.request(collect(ticket), &mut c, &mut Input).0,
        OS_RESPONSE_FATAL
    );
    assert_eq!(c[0].opcodes, [0x2a, mass_storage::REQUEST_SENSE]);
}
