use crate::{mock::*, ports::*, service::*, types::*, *};
use a9n_types::MessageInfo;

fn assert_notification(event: ServiceEvent, expected: Word) {
    assert!(
        matches!(event, ServiceEvent::Notification { identifier, value: 0 } if identifier == expected),
        "{event:?}"
    );
}

#[test]
fn bound_notification_slot_is_exact_and_does_not_consume_pending_badges() {
    let _guard = setup();
    let bound = crate::tls::process_slot_descriptor(18);
    bind_current_thread_notification(bound).unwrap();
    preserve_interrupted_notification(4);
    assert_eq!(bound_notification_slot(), Ok(18));
    assert_eq!(notification_wait(bound), Ok(4));
    bind_current_thread_notification(BOUND).unwrap();
    assert_eq!(
        bound_notification_slot(),
        Err(RequestError::InvalidArgument)
    );
}

#[test]
fn interrupted_call_irq_reaches_service_receive_without_waiting_for_another_irq() {
    let _guard = setup();
    // call_port has received this notification instead of a reply, saved it,
    // and retried the RPC. The IRQ remains masked until the event loop sees it.
    preserve_interrupted_notification(1);
    assert_notification(service_receive_event(SERVICE).unwrap(), 1);
    FAKE.with(|fake| assert!(fake.borrow().operations.is_empty()));
    assert_eq!(notification_poll(BOUND).unwrap(), 0);
}

#[test]
fn deferred_irq_reply_is_sent_before_returning_notification_without_blocking() {
    let _guard = setup();
    preserve_interrupted_notification(1);
    assert_notification(service_reply_receive_event(SERVICE, 0, 42, 99).unwrap(), 1);
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.operations, ["reply"]);
        assert_eq!(fake.replies, [vec![0, 42, 99]]);
    });
    assert_eq!(notification_poll(BOUND).unwrap(), 0);
}

#[test]
fn ordinary_reply_receive_keeps_combined_syscall() {
    let _guard = setup();
    incoming(MessageInfo::normal(true, 0, 0), 73);
    assert!(matches!(
        service_reply_receive_event(SERVICE, 0, 42, 99).unwrap(),
        ServiceEvent::Request(ServiceRequest { identifier: 73, .. })
    ));
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.operations, ["reply_receive", "receive part"]);
        assert_eq!(fake.replies, [vec![0, 42, 99]]);
    });
}

#[test]
fn fault_decoder_reads_each_faults_actual_architecture_code_field() {
    for reason in [1, 2, 3, 4, 5, 7] {
        let _guard = setup();
        FAKE.with(|fake| {
            let mut fake = fake.borrow_mut();
            fake.messages[4] = reason;
            fake.messages[5] = 0x1002debb7;
            fake.messages[6] = 3;
            fake.messages[7] = 0xbad;
        });
        incoming(MessageInfo::new(false, 8, 0, a9n_types::MessageSource::Fault), 1586);
        let ServiceEvent::Fault { reason: decoded, program_counter, architecture_fault_code, .. } =
            service_receive_event(SERVICE).unwrap()
        else {
            panic!("fault was not delivered as a service event");
        };
        assert_eq!(decoded, reason);
        assert_eq!(program_counter, 0x1002debb7);
        let expected = match reason { 1 | 2 => 0xbad, 5 => 0, _ => 3 };
        assert_eq!(architecture_fault_code, expected);
    }
}

#[test]
fn reply_failure_does_not_lose_deferred_notification() {
    let _guard = setup();
    preserve_interrupted_notification(1);
    FAKE.with(|fake| fake.borrow_mut().reply_error = Some(CapabilityError::Other));
    assert!(matches!(
        service_reply_receive_event(SERVICE, 0, 42, 99),
        Err(RequestError::Transport)
    ));
    assert_notification(service_receive_event(SERVICE).unwrap(), 1);
}

#[test]
fn deferred_irq_does_not_change_fault_context_reply() {
    let _guard = setup();
    let registers: Vec<Word> = (0..HARDWARE_CONTEXT_WORDS).map(|i| i + 100).collect();
    preserve_interrupted_notification(4);
    assert_notification(
        service_fault_continue_receive_event(SERVICE, &registers).unwrap(),
        4,
    );
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.operations, ["reply"]);
        assert_eq!(fake.replies, [registers]);
    });
}

#[test]
fn deferred_flags_are_coalesced_and_only_consumed_by_the_bound_port() {
    let _guard = setup();
    preserve_interrupted_notification(1);
    preserve_interrupted_notification(4);
    preserve_interrupted_notification(1);
    FAKE.with(|fake| fake.borrow_mut().notification = 8);
    assert_eq!(notification_wait(26).unwrap(), 8);
    assert_notification(service_receive_event(SERVICE).unwrap(), 5);
    assert_eq!(notification_wait(BOUND).unwrap(), 0);
}

#[test]
fn notification_wait_and_poll_still_consume_deferred_flags_once() {
    let _guard = setup();
    preserve_interrupted_notification(1);
    assert_eq!(notification_wait(BOUND).unwrap(), 1);
    preserve_interrupted_notification(4);
    assert_eq!(notification_poll(BOUND).unwrap(), 4);
    assert_eq!(notification_poll(BOUND).unwrap(), 0);
}

#[test]
fn deferred_notification_does_not_consume_the_next_kernel_message() {
    let _guard = setup();
    preserve_interrupted_notification(2);
    incoming(MessageInfo::normal(true, 0, 0), 73);
    assert_notification(service_receive_event(SERVICE).unwrap(), 2);
    assert!(matches!(
        service_receive_event(SERVICE).unwrap(),
        ServiceEvent::Request(ServiceRequest { identifier: 73, .. })
    ));
    FAKE.with(|fake| assert_eq!(fake.borrow().operations, ["receive"]));
}

#[test]
fn ordinary_fault_reply_receive_keeps_combined_syscall_and_registers() {
    let _guard = setup();
    let registers: Vec<Word> = (0..HARDWARE_CONTEXT_WORDS).map(|i| i + 100).collect();
    incoming(MessageInfo::normal(true, 0, 0), 73);
    assert!(matches!(
        service_fault_continue_receive_event(SERVICE, &registers).unwrap(),
        ServiceEvent::Request(ServiceRequest { identifier: 73, .. })
    ));
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.operations, ["reply_receive", "receive part"]);
        assert_eq!(fake.replies, [registers]);
    });
}

#[test]
fn invalid_context_does_not_consume_a_deferred_notification() {
    let _guard = setup();
    preserve_interrupted_notification(4);
    assert!(matches!(
        service_fault_continue_receive_event(SERVICE, &[0; HARDWARE_CONTEXT_WORDS + 1]),
        Err(RequestError::InvalidArgument)
    ));
    assert_notification(service_receive_event(SERVICE).unwrap(), 4);
    FAKE.with(|fake| assert!(fake.borrow().operations.is_empty()));
}

#[test]
fn standalone_reply_sends_the_same_payload_without_consuming_a_kernel_message() {
    let _guard = setup();
    incoming(MessageInfo::normal(true, 0, 0), 73);
    service_reply(SERVICE, 7, 42, 99).unwrap();
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.operations, ["reply"]);
        assert_eq!(fake.replies, [vec![7, 42, 99]]);
        assert_eq!(fake.incoming.len(), 1);
    });
    assert!(matches!(
        service_receive_event(SERVICE).unwrap(),
        ServiceEvent::Request(ServiceRequest { identifier: 73, .. })
    ));
    FAKE.with(|fake| assert_eq!(fake.borrow().operations, ["reply", "receive"]));
}

#[test]
fn standalone_reply_keeps_deferred_flags_for_the_following_receive() {
    let _guard = setup();
    preserve_interrupted_notification(1);
    incoming(MessageInfo::normal(true, 0, 0), 73);
    service_reply(SERVICE, 0, 42, 99).unwrap();
    preserve_interrupted_notification(4);
    assert_notification(service_receive_event(SERVICE).unwrap(), 5);
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.operations, ["reply"]);
        assert_eq!(fake.incoming.len(), 1);
    });
    assert_eq!(notification_poll(BOUND).unwrap(), 0);
    assert!(matches!(
        service_receive_event(SERVICE).unwrap(),
        ServiceEvent::Request(ServiceRequest { identifier: 73, .. })
    ));
}

#[test]
fn failed_standalone_reply_preserves_deferred_flags_and_queued_request() {
    let _guard = setup();
    preserve_interrupted_notification(4);
    incoming(MessageInfo::normal(true, 0, 0), 73);
    FAKE.with(|fake| fake.borrow_mut().reply_error = Some(CapabilityError::Other));
    assert_eq!(
        service_reply(SERVICE, 0, 42, 99),
        Err(RequestError::Transport)
    );
    assert_notification(service_receive_event(SERVICE).unwrap(), 4);
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.operations, ["reply"]);
        assert!(fake.replies.is_empty());
        assert_eq!(fake.incoming.len(), 1);
    });
}

#[test]
fn standalone_reply_preserves_capability_error_mapping() {
    let _guard = setup();
    FAKE.with(|fake| fake.borrow_mut().reply_error = Some(CapabilityError::InvalidArgument));
    assert_eq!(
        service_reply(SERVICE, 0, 42, 99),
        Err(RequestError::InvalidArgument)
    );
    FAKE.with(|fake| assert_eq!(fake.borrow().operations, ["reply"]));
}

#[test]
fn receive_error_after_standalone_reply_does_not_replay_the_reply() {
    let _guard = setup();
    FAKE.with(|fake| fake.borrow_mut().receive_error = Some(CapabilityError::Other));
    service_reply(SERVICE, 0, 42, 99).unwrap();
    assert!(matches!(
        service_receive_event(SERVICE),
        Err(RequestError::Transport)
    ));
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.operations, ["reply", "receive"]);
        assert_eq!(fake.replies, [vec![0, 42, 99]]);
    });
}

#[test]
fn linux_elapsed_alarm_hint_merges_with_input_after_the_pending_reply() {
    let _guard = setup();
    let mut budget = notifications::Notifications::default();
    for _ in 0..notifications::CLOCK_CHECK {
        budget.before_receive(BOUND, || panic!("sampled before the check interval"));
    }
    FAKE.with(|fake| fake.borrow_mut().notification = 4);
    incoming(MessageInfo::normal(true, 0, 0), 71);
    budget.before_receive(BOUND, || 1);
    assert_notification(service_reply_receive_event(SERVICE, 0, 3, 5).unwrap(), 5);
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.polls, [BOUND]);
        assert_eq!(fake.replies, [vec![0, 3, 5]]);
        assert_eq!(fake.operations.last(), Some(&"reply"));
    });
    budget.delivered();
    budget.before_receive(BOUND, || panic!("budget did not reset"));
    assert!(matches!(service_receive_event(SERVICE).unwrap(),
        ServiceEvent::Request(ServiceRequest { identifier: 71, .. })));
}

#[test]
fn linux_local_deadline_can_wake_without_a_hardware_badge() {
    let _guard = setup();
    for error in [None, Some(CapabilityError::Other)] {
        FAKE.with(|fake| fake.borrow_mut().poll_error = error);
        let mut budget = notifications::Notifications::default();
        for _ in 0..notifications::CLOCK_CHECK {
            budget.before_receive(BOUND, || 0);
        }
        budget.before_receive(BOUND, || 2);
        assert_notification(service_receive_event(SERVICE).unwrap(), 2);
    }
}

#[test]
fn linux_busy_fault_stream_delivers_the_badge_before_the_next_sender() {
    let _guard = setup();
    let mut budget = notifications::Notifications::default();
    let regs = [19; HARDWARE_CONTEXT_WORDS];
    let batch = notifications::BATCH as Word;
    FAKE.with(|fake| fake.borrow_mut().notification = 5);
    for pid in 1..=batch + 1 {
        incoming(MessageInfo::new(false, 8, 0, a9n_types::MessageSource::Fault), pid);
    }
    for pid in 1..=batch {
        budget.before_receive(BOUND, || 0);
        let event = if pid == 1 {
            service_receive_event(SERVICE)
        } else {
            service_fault_continue_receive_event(SERVICE, &regs)
        };
        assert!(matches!(event.unwrap(), ServiceEvent::Fault { identifier, .. } if identifier == pid));
    }
    budget.before_receive(BOUND, || 0);
    assert_notification(service_fault_continue_receive_event(SERVICE, &regs).unwrap(), 5);
    budget.delivered();
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.polls, [BOUND]);
        assert_eq!(fake.replies.len(), batch);
        assert!(fake.replies.iter().all(|reply| reply == &regs));
        assert_eq!(fake.operations.last(), Some(&"reply"));
    });
    budget.before_receive(BOUND, || 0);
    assert!(matches!(service_receive_event(SERVICE).unwrap(),
        ServiceEvent::Fault { identifier, .. } if identifier == batch + 1));
}

#[test]
fn linux_ordinary_badges_restart_the_budget_and_empty_polls_keep_reply_receive() {
    let _guard = setup();
    let mut budget = notifications::Notifications::default();
    for _ in 0..3 {
        for _ in 0..notifications::BATCH {
            budget.before_receive(BOUND, || 0);
        }
        budget.delivered();
    }
    FAKE.with(|fake| assert!(fake.borrow().polls.is_empty()));
    for _ in 0..notifications::BATCH {
        budget.before_receive(BOUND, || 0);
    }
    for error in [Some(CapabilityError::Other), None] {
        FAKE.with(|fake| fake.borrow_mut().poll_error = error);
        budget.before_receive(BOUND, || 0);
        incoming(MessageInfo::normal(true, 0, 0), 17);
        assert!(matches!(service_reply_receive_event(SERVICE, 0, 1, 2).unwrap(),
            ServiceEvent::Request(ServiceRequest { identifier: 17, .. })));
        for _ in 1..notifications::BATCH {
            budget.before_receive(BOUND, || 0);
        }
    }
    FAKE.with(|fake| {
        let fake = fake.borrow();
        assert_eq!(fake.polls, [BOUND; 2]);
        assert_eq!(fake.operations, ["reply_receive", "receive part"].repeat(2));
    });
}
