use super::*;
use input::Input;
use storage::Storage;
use xhci::Controller;

fn setup() -> (Storage, [Controller; 1]) {
    MANAGER.with(|manager| *manager.borrow_mut() = Manager::default());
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
