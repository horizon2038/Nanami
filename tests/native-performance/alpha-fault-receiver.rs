//! Real Alpha handler, process manager and VM membership. Kernel calls are
//! recorded to check capability placement and stop-before-unmap ordering.
use super::*;
use crate::capability_call::address_space::Attribute;
use a9n_abi::CapabilityType;
use std::{cell::RefCell, ptr};
const PAGE_SIZE: Word = 4096;
const PROCESS_ROOT_RADIX: Word = 8;
const PROCESS_SLOT_SERVICE_PORT: Word = 20;
const PROCESS_SLOT_FAULT_RESOLVER: Word = 22;
const IDENTIFIED_IPC_RIGHTS: Word = 3;

#[derive(Clone, Copy)]
struct OsRequestEvent {
    code: Word,
    identifier: Word,
    arg0: Word,
    arg1: Word,
    arg2: Word,
    arg3: Word,
}

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Create(Word),
    Copy(Word, Word, Word),
    PrepareTables(Word, Word),
    Map(Word, Word, Word),
    Fpu(Word, bool),
    Affinity(Word, Word),
    Configure(Word, Word, Word, Word, Word),
    Start(Word),
    Stop(Word),
    Unmap(Word, Word),
}

thread_local! {
    static CALLS: RefCell<Vec<Call>> = const { RefCell::new(Vec::new()) };
    static FAIL: RefCell<Option<Call>> = const { RefCell::new(None) };
    static DEPTH: std::cell::Cell<Word> = const { std::cell::Cell::new(3) };
}

type ResultCode = Result<(), CapabilityError>;
fn call(op: Call) -> ResultCode {
    let fail = FAIL.with(|f| f.borrow().as_ref() == Some(&op));
    CALLS.with(|calls| calls.borrow_mut().push(op));
    if fail {
        Err(CapabilityError::Fatal)
    } else {
        Ok(())
    }
}
fn calls() -> Vec<Call> {
    CALLS.with(|calls| std::mem::take(&mut *calls.borrow_mut()))
}

fn make_child_slot_descriptor(root: Word, radix: Word, index: Word) -> Word {
    (root << radix) | index
}
fn slot(index: Word) -> Word {
    make_child_slot_descriptor(100, 8, index)
}

struct Alpha {
    processes: ProcessManager,
    receivers: Vec<(Word, production::Receiver)>,
    memory: Memory,
    frame: Box<[u8; PAGE_SIZE]>,
    tail: Box<[u8; PAGE_SIZE]>,
    ipc: Box<[u8; PAGE_SIZE]>,
    stack: Box<[u8; PAGE_SIZE]>,
}
struct Memory;
impl Memory {
    fn ensure_page_tables(&mut self, space: Word, va: Word, _: &mut vm_space::VmSpace) -> ResultCode {
        call(Call::PrepareTables(space, va))
    }
}
impl Alpha {
    fn process_arena_for_root(&self, root: Word) -> Result<Word, CapabilityError> {
        Ok(root)
    }
    fn copy_process_memory_into(&self, pid: Word, source: Word, out: &mut [u8]) -> ResultCode {
        assert_eq!(pid, 9);
        out.fill(if source == 0x4000 { 0x66 } else { 0x55 });
        Ok(())
    }
    fn map_process_copy_frame(
        &mut self,
        pid: Word,
        frame: Word,
        _: Option<Word>,
    ) -> Result<Word, CapabilityError> {
        assert_eq!(pid, 1);
        let page = match frame {
            f if f == slot(26) => &mut self.frame,
            f if f == slot(33) => &mut self.tail,
            f if f == slot(25) => &mut self.ipc,
            f if f == slot(29) => &mut self.stack,
            _ => panic!("unexpected frame"),
        };
        Ok(page.as_mut_ptr() as Word)
    }
}

mod arch {
    use super::*;
    pub mod generic {
        use super::*;
        pub fn convert(
            _: Word,
            _: CapabilityType,
            _: Word,
            _: Word,
            root: Word,
            index: Word,
        ) -> ResultCode {
            assert_eq!(root, 100);
            call(Call::Create(index))
        }
    }
    pub mod node {
        use super::*;
        pub fn copy(root: Word, index: Word, source: Word) -> ResultCode {
            call(Call::Copy(root, index, source))
        }
        pub fn remove(root: Word, index: Word) -> ResultCode {
            assert_eq!((root, index), (slot(24), 3));
            Ok(())
        }
        pub fn demote(root: Word, index: Word, rights: Word) -> ResultCode {
            assert_eq!((root, index, rights), (slot(24), 2, 3));
            Ok(())
        }
    }
    pub mod ipc_port {
        use super::*;
        pub fn identify(port: Word, id: Word) -> ResultCode {
            if port == slot(27) {
                assert_eq!(id, 1)
            } else {
                assert_eq!(port, make_child_slot_descriptor(slot(24), 8, 2));
                assert_eq!(id, 1 | nanami_uapi::os::FAULT_RECEIVER_BADGE);
            }
            Ok(())
        }
    }
    pub mod process_control_block {
        use super::*;
        pub fn suspend(pcb: Word) -> ResultCode {
            call(Call::Stop(pcb))
        }
        pub fn resume(pcb: Word) -> ResultCode {
            call(Call::Start(pcb))
        }
        pub fn configure(
            pcb: Word,
            config: capability_call::process_control_block::ConfigurationInfo,
            space: Word,
            root: Word,
            ipc: Word,
            _: Word,
            port: Word,
            _: Word,
            _: Word,
            _: Word,
            _: Word,
            affinity: Word,
            use_fpu: bool,
        ) -> ResultCode {
            assert_eq!(config.is_use_fpu(), config.is_instruction_pointer());
            if config.is_use_fpu() {
                call(Call::Fpu(pcb, use_fpu))?;
            }
            if config.is_affinity() {
                call(Call::Affinity(pcb, affinity))?;
            }
            call(Call::Configure(pcb, space, root, ipc, port))
        }
    }
    pub mod address_space {
        use super::*;
        pub fn get_unset_depth(space: Word, base: Word, bits: Word) -> Result<Word, CapabilityError> {
            assert_eq!(space, slot(28));
            assert_eq!(base, nanami_uapi::os::ISOLATED_RECEIVER_ADDRESS);
            assert_eq!(bits, 12);
            Ok(DEPTH.with(|depth| depth.get()))
        }
        pub fn map(space: Word, frame: Word, base: Word, access: Attribute) -> ResultCode {
            if (slot(30)..=slot(32)).contains(&frame) {
                assert_eq!(space, slot(28));
                assert_eq!(access.bits(), Attribute::ALL.bits());
                DEPTH.with(|depth| {
                    assert_eq!(frame, slot(29 + depth.get()));
                    depth.set(depth.get() - 1);
                });
                return call(Call::Map(space, frame, base));
            }
            let rights = if frame == slot(25) { 1 } else if frame == slot(29) { 3 } else { 5 };
            assert_eq!(access.bits(), rights);
            call(Call::Map(space, frame, base))
        }
        pub fn unmap(space: Word, _: Word, base: Word) -> ResultCode {
            call(Call::Unmap(space, base))
        }
    }
}
#[path = "../../nanami/src/nanami_core/alpha/fault_receiver.rs"]
mod production;

fn setup() -> (Alpha, OsRequestEvent) {
    DEPTH.with(|depth| depth.set(3));
    let mut processes = manager();
    install(&mut processes, 9, 290);
    processes
        .install_process(1, 9, 201, 100, 101, 102, 103, 1, 2, 0, 4096, 8192)
        .unwrap();
    processes.ensure_vm_space_for_pid(1).unwrap();
    processes.seal_capabilities(1).unwrap();
    (
        Alpha {
            processes,
            receivers: Vec::new(),
            memory: Memory,
            ipc: Box::new([0xaa; PAGE_SIZE]),
            stack: Box::new([0xbb; PAGE_SIZE]),
            frame: Box::new([0xff; PAGE_SIZE]),
            tail: Box::new([0xff; PAGE_SIZE]),
        },
        OsRequestEvent {
            code: nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER,
            identifier: 9,
            arg0: 1,
            arg1: 0x8000,
            arg2: 0x3000,
            arg3: 16,
        },
    )
}
fn stop(req: OsRequestEvent) -> OsRequestEvent {
    OsRequestEvent {
        arg1: 0,
        arg2: 0,
        arg3: 0,
        ..req
    }
}

#[test]
fn exact_guest_space_readonly_ipc_and_detach_before_reuse() {
    let (mut a, req) = setup();
    assert_eq!(a.handle_fault_receiver(req), Ok(1));
    assert!(a.ipc.iter().chain(a.stack.iter()).all(|b| *b == 0));
    assert_eq!(&a.frame[..16], &[0x55; 16]);
    assert!(a.frame[16..].iter().all(|b| *b == 0));
    let sequence = calls();
    assert_eq!(
        sequence
            .iter()
            .filter(|c| matches!(c, Call::Copy(..)))
            .count(),
        2
    );
    assert!(sequence.contains(&Call::Copy(slot(24), 1, slot(27))));
    assert!(sequence.ends_with(&[
        Call::Map(102, slot(26), 0x8000),
        Call::Map(102, slot(25), 0x9000),
        Call::Map(102, slot(29), 0xa000),
        Call::Fpu(slot(23), true),
        Call::Affinity(slot(23), 2),
        Call::Configure(slot(23), 102, slot(24), slot(25), 0),
        Call::Configure(101, 0, 0, 0, slot(27)),
        Call::Start(slot(23))
    ]));
    assert_eq!(
        a.handle_fault_receiver(req),
        Err(CapabilityError::IllegalOperation)
    );
    assert_eq!(a.handle_fault_receiver(stop(req)), Ok(0));
    assert_eq!(
        calls(),
        [
            Call::Stop(101),
            Call::Stop(slot(23)),
            Call::Configure(101, 0, 0, 0, slot(22)),
            Call::Configure(slot(23), slot(28), 0, 0, 0),
            Call::Unmap(102, 0xa000),
            Call::Unmap(102, 0x9000),
            Call::Unmap(102, 0x8000)
        ]
    );
    assert_eq!(a.handle_fault_receiver(req), Ok(1));
    assert!(!calls().iter().any(|c| matches!(c, Call::Create(_))));
}

#[test]
fn receiver_fpu_permission_follows_the_image_on_each_arm() {
    use nanami_uapi::os::FAULT_RECEIVER_NO_FPU;
    let (mut a, req) = setup();
    let flagged_stop = OsRequestEvent { arg1: FAULT_RECEIVER_NO_FPU, ..stop(req) };
    assert_eq!(a.handle_fault_receiver(flagged_stop), Err(CapabilityError::InvalidArgument));
    assert!(calls().is_empty());
    for flag in [FAULT_RECEIVER_NO_FPU, 0, FAULT_RECEIVER_NO_FPU] {
        let arm = OsRequestEvent { arg1: req.arg1 | flag, ..req };
        assert_eq!(a.handle_fault_receiver(arm), Ok(1));
        let sequence = calls();
        assert!(sequence.contains(&Call::Fpu(slot(23), flag == 0)));
        assert!(sequence.contains(&Call::Map(102, slot(26), req.arg1)));
        assert_eq!(a.handle_fault_receiver(stop(req)), Ok(0));
        assert!(!calls().iter().any(|c| matches!(c, Call::Fpu(..))));
    }
}

#[test]
fn reused_receiver_follows_the_guests_committed_cpu_including_cpu_zero() {
    let (mut a, req) = setup();
    assert_eq!(a.handle_fault_receiver(req), Ok(1));
    a.processes.remember_fork_home(1, 0);
    for (placement, expected) in [(Err(CapabilityError::Fatal), 2), (Ok(()), 0)] {
        assert_eq!(
            a.require_receiver_detached(1),
            Err(CapabilityError::IllegalOperation)
        );
        assert_eq!(a.require_receiver_detached(9), Ok(()));
        assert_eq!(a.handle_fault_receiver(stop(req)), Ok(0));
        assert_eq!(a.require_receiver_detached(1), Ok(()));
        calls();
        a.processes.finish_fork_placement(1, |pcb, cpu| {
            assert_eq!((pcb, cpu), (101, 0));
            placement
        });
        assert_eq!(a.handle_fault_receiver(req), Ok(1));
        assert!(calls().ends_with(&[
            Call::Affinity(slot(23), expected),
            Call::Configure(slot(23), 102, slot(24), slot(25), 0),
            Call::Configure(101, 0, 0, 0, slot(27)),
            Call::Start(slot(23)),
        ]));
    }
}

#[test]
fn rejected_receiver_affinity_never_routes_or_starts() {
    let (mut a, req) = setup();
    FAIL.with(|f| *f.borrow_mut() = Some(Call::Affinity(slot(23), 2)));
    assert_eq!(a.handle_fault_receiver(req), Err(CapabilityError::Fatal));
    FAIL.with(|f| *f.borrow_mut() = None);
    let sequence = calls();
    assert_eq!(sequence.last(), Some(&Call::Affinity(slot(23), 2)));
    assert!(!sequence
        .iter()
        .any(|c| matches!(c, Call::Configure(..) | Call::Start(_))));
}

#[test]
fn stop_failure_keeps_mapping_and_never_rearms() {
    let (mut a, req) = setup();
    assert_eq!(a.handle_fault_receiver(req), Ok(1));
    calls();
    FAIL.with(|f| *f.borrow_mut() = Some(Call::Stop(slot(23))));
    assert_eq!(
        a.handle_fault_receiver(stop(req)),
        Err(CapabilityError::Fatal)
    );
    assert_eq!(
        a.handle_fault_receiver(req),
        Err(CapabilityError::IllegalOperation)
    );
    assert_eq!(calls(), [Call::Stop(101), Call::Stop(slot(23))]);
    assert_eq!(
        a.require_receiver_detached(1),
        Err(CapabilityError::IllegalOperation)
    );
}

#[test]
fn wrong_supervisor_bad_geometry_or_shared_vm_cannot_arm() {
    let (mut a, req) = setup();
    assert_eq!(
        a.handle_fault_receiver(OsRequestEvent {
            identifier: 2,
            ..req
        }),
        Err(CapabilityError::PermissionDenied)
    );
    assert_eq!(
        a.handle_fault_receiver(OsRequestEvent { arg3: PAGE_SIZE + 1, ..req }),
        Err(CapabilityError::InvalidArgument)
    );
    install(&mut a.processes, 2, 202);
    a.processes.share_address_space(2, 1).unwrap();
    assert_eq!(a.handle_fault_receiver(req), Ok(0));
    assert!(calls().is_empty());
}

#[test]
fn input_needs_a_confirmed_readable_translation_before_publication() {
    for case in 0..5 {
        let (mut a, mut req) = setup();
        req.code = nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE;
        req.arg3 = 0x18000;
        let vm = a.processes.vm_space_mut(1).unwrap();
        if case != 0 { vm.record_frame(req.arg3, 17).unwrap(); }
        vm.set_permissions(req.arg3, if case == 1 { 0 } else { 1 });
        if case == 2 { vm.mark_mapping_deferred(req.arg3); }
        if case == 3 { vm.mark_mapping_uncertain(req.arg3); }
        if case == 4 {
            assert_eq!(a.handle_fault_receiver(req), Ok(1));
            assert!(!calls().is_empty());
        } else {
            assert_eq!(a.handle_fault_receiver(req), Ok(0));
            assert!(calls().is_empty());
            assert!(a.receivers.is_empty());
        }
    }
}

#[test]
fn invalid_receiver_input_cannot_select_the_stop_operation() {
    let (mut a, mut req) = setup();
    req.code = nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE;
    for addr in [0, 1, 4097, 1 << 47, Word::MAX] {
        assert_eq!(a.handle_fault_receiver(OsRequestEvent { arg3: addr, ..req }),
            Err(CapabilityError::InvalidArgument));
    }
    assert_eq!(a.handle_fault_receiver(stop(req)), Err(CapabilityError::InvalidArgument));
    assert!(calls().is_empty());
}

#[test]
fn occupied_or_uncertain_page_is_skipped_without_allocating_or_touching_it() {
    let (mut a, req) = setup();
    let vm = a.processes.vm_space_mut(1).unwrap();
    vm.record_frame(req.arg1, 17).unwrap();
    vm.mark_mapping_uncertain(req.arg1 + PAGE_SIZE);
    for delta in [0, PAGE_SIZE] {
        assert_eq!(
            a.handle_fault_receiver(OsRequestEvent {
                arg1: req.arg1 + delta,
                ..req
            }),
            Ok(nanami_uapi::os::FAULT_RECEIVER_OCCUPIED)
        );
        assert!(calls().is_empty());
    }
    let next = OsRequestEvent {
        arg1: req.arg1 + 2 * PAGE_SIZE,
        ..req
    };
    assert_eq!(a.handle_fault_receiver(next), Ok(1));
    assert!(calls().contains(&Call::Map(102, slot(26), next.arg1)));
    assert_eq!(a.handle_fault_receiver(stop(next)), Ok(0));
    assert_eq!(
        a.processes.vm_space(1).unwrap().find_frame(req.arg1),
        Some(17)
    );
}

#[test]
fn reservation_checks_tail_before_mapping_and_bounds_the_entire_window() {
    let (mut a, req) = setup();
    let vm = a.processes.vm_space_mut(1).unwrap();
    vm.record_frame(req.arg1 + 2 * PAGE_SIZE, 19).unwrap();
    assert_eq!(a.handle_fault_receiver(req), Ok(nanami_uapi::os::FAULT_RECEIVER_OCCUPIED));
    for pages in [1, 2] {
        let top = OsRequestEvent { arg1: (1 << 47) - pages * PAGE_SIZE, ..req };
        assert_eq!(a.handle_fault_receiver(top), Err(CapabilityError::InvalidArgument));
    }
    assert!(calls().is_empty());
}

#[test]
fn failed_stack_install_does_not_start_or_reuse_a_partial_receiver() {
    let (mut a, req) = setup();
    FAIL.with(|f| *f.borrow_mut() = Some(Call::Map(102, slot(29), req.arg1 + 2 * PAGE_SIZE)));
    assert_eq!(a.handle_fault_receiver(req), Err(CapabilityError::Fatal));
    assert!(!calls().iter().any(|c| matches!(c, Call::Start(_) | Call::Configure(..))));
    assert_eq!(a.handle_fault_receiver(req), Err(CapabilityError::IllegalOperation));
    assert!(calls().is_empty());
}

#[test]
fn receiver_output_requires_an_exclusive_writable_translation() {
    use nanami_uapi::os::{FAULT_RECEIVER_WRITABLE, OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE};
    for case in 0..7 {
        let (mut a, mut req) = setup();
        let page = 0x18000;
        req.code = OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE;
        req.arg1 |= nanami_uapi::os::FAULT_RECEIVER_NO_FPU;
        req.arg3 = page | FAULT_RECEIVER_WRITABLE;
        let vm = a.processes.vm_space_mut(1).unwrap();
        if case != 0 { vm.record_frame(page, 17).unwrap(); }
        vm.set_permissions(page, if case == 1 { 1 } else { 3 });
        match case {
            2 => vm.mark_mapping_deferred(page),
            3 => vm.mark_mapping_uncertain(page),
            4 => vm.mark_private_page_shared(page, true),
            5 => vm.mark_private_page_cow_write(page, true),
            _ => {}
        }
        let allowed = case == 6;
        assert_eq!(a.handle_fault_receiver(req), Ok(usize::from(allowed)));
        let operations = calls();
        assert_eq!(operations.is_empty(), !allowed);
        assert_eq!(operations.contains(&Call::Fpu(slot(23), false)), allowed);
    }
}

#[test]
fn isolated_peer_has_no_guest_mapping_and_reuses_only_private_tables() {
    use nanami_uapi::os::*;
    let (mut a, mut req) = setup();
    let base = ISOLATED_RECEIVER_ADDRESS;
    req.code = OS_REQUEST_PROCESS_FAULT_RECEIVER_ISOLATED;
    req.arg1 = base | FAULT_RECEIVER_NO_FPU;
    req.arg3 = PAGE_SIZE;
    // A live guest page at the identical VA must remain untouched.
    let vm = a.processes.vm_space_mut(1).unwrap();
    vm.record_frame(base, 17).unwrap();
    vm.set_permissions(base, 3);
    for first in [true, false] {
        assert_eq!(a.handle_fault_receiver(req), Ok(1));
        let operations = calls();
        assert!(!operations.iter().any(|op| matches!(op, Call::PrepareTables(..) | Call::Map(102, ..))));
        assert_eq!(operations.iter().filter(|op| matches!(op, Call::Map(..))).count(),
            if first { 4 } else { 1 });
        assert!(operations.ends_with(&[
            Call::Map(slot(28), slot(26), base),
            Call::Fpu(slot(23), false),
            Call::Affinity(slot(23), 2),
            Call::Configure(slot(23), slot(28), slot(24), slot(25), 0),
            Call::Configure(101, 0, 0, 0, slot(27)),
            Call::Start(slot(23)),
        ]));
        let detach = OsRequestEvent { code: OS_REQUEST_PROCESS_FAULT_RECEIVER, ..stop(req) };
        assert_eq!(a.handle_fault_receiver(detach), Ok(0));
        assert_eq!(calls(), [
            Call::Stop(101), Call::Stop(slot(23)),
            Call::Configure(101, 0, 0, 0, slot(22)),
            Call::Configure(slot(23), slot(28), 0, 0, 0),
            Call::Unmap(slot(28), base),
        ]);
        assert_eq!(a.processes.vm_space(1).unwrap().hardware_permissions(base), 3);
    }
}

#[test]
fn isolated_peer_requires_the_exact_layout_and_declines_partial_table_setup() {
    use nanami_uapi::os::*;
    let (mut a, mut req) = setup();
    req.code = OS_REQUEST_PROCESS_FAULT_RECEIVER_ISOLATED;
    req.arg1 = ISOLATED_RECEIVER_ADDRESS | FAULT_RECEIVER_NO_FPU;
    req.arg3 = PAGE_SIZE;
    for bad in [
        OsRequestEvent { arg1: req.arg1 + PAGE_SIZE, ..req },
        OsRequestEvent { arg1: ISOLATED_RECEIVER_ADDRESS, ..req },
        OsRequestEvent { arg3: PAGE_SIZE - 1, ..req },
        stop(req),
    ] {
        assert_eq!(a.handle_fault_receiver(bad), Err(CapabilityError::InvalidArgument));
    }
    assert!(calls().is_empty());
    FAIL.with(|f| *f.borrow_mut() = Some(Call::Create(31)));
    assert_eq!(a.handle_fault_receiver(req), Ok(0));
    assert!(!calls().iter().any(|op| matches!(op, Call::Configure(..) | Call::Start(..))));
    assert_eq!(a.handle_fault_receiver(req), Ok(0));
    assert!(calls().is_empty());
}

#[test]
fn shared_vm_exposes_one_rx_page_and_keeps_the_ipc_frame_and_stack_private() {
    let (mut a, mut req) = setup();
    install(&mut a.processes, 2, 202);
    a.processes.share_address_space(2, 1).unwrap();
    req.code = nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_SCALAR;
    req.arg1 |= nanami_uapi::os::FAULT_RECEIVER_NO_FPU;
    assert_eq!(a.handle_fault_receiver(stop(req)), Err(CapabilityError::InvalidArgument));
    assert_eq!(a.handle_fault_receiver(req), Err(CapabilityError::InvalidArgument));
    req.arg3 = PAGE_SIZE;
    assert_eq!(a.handle_fault_receiver(req), Ok(0));
    assert!(calls().is_empty());
    a.processes.seal_capabilities(2).unwrap();
    assert_eq!(a.handle_fault_receiver(req), Ok(1));
    let operations = calls();
    assert_eq!(operations.iter().filter(|c| matches!(c, Call::Map(..))).count(), 1);
    assert!(operations.contains(&Call::Map(102, slot(26), 0x8000)));
    assert!(operations.contains(&Call::Fpu(slot(23), false)));
    assert!(operations.contains(&Call::Affinity(slot(23), 2)));
    assert!(a.require_receiver_detached(1).is_err());
    assert_eq!(a.handle_fault_receiver(req), Ok(nanami_uapi::os::FAULT_RECEIVER_OCCUPIED));
    assert!(calls().is_empty());

    // The ordinary control message stops both PCBs, then removes only code.
    req.code = nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER;
    assert_eq!(a.handle_fault_receiver(stop(req)), Ok(0));
    assert_eq!(calls(), [
        Call::Stop(101), Call::Stop(slot(23)),
        Call::Configure(101, 0, 0, 0, slot(22)),
        Call::Configure(slot(23), slot(28), 0, 0, 0),
        Call::Unmap(102, 0x8000),
    ]);
    assert_eq!(a.handle_fault_receiver(req), Ok(0));
    assert!(calls().is_empty());
}

#[test]
fn first_receiver_in_a_vm_peer_allocates_tables_for_the_surviving_owner() {
    let (mut a, mut req) = setup();
    a.processes.install_process(2, 9, 202, 110, 111, 112, 113, 2, 3, 0, 4096, 8192).unwrap();
    a.processes.ensure_vm_space_for_pid(2).unwrap();
    a.processes.seal_capabilities(2).unwrap();
    a.processes.share_address_space(1, 2).unwrap();
    req.code = nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_SCALAR;
    req.arg3 = PAGE_SIZE;
    assert_eq!(a.handle_fault_receiver(req), Ok(1));
    let ops = calls();
    // Reaping task 1 retires tables keyed by 102. Its RX frame and PCB
    // are temporary, but task 2 must retain the shared page table.
    assert!(ops.contains(&Call::PrepareTables(112, req.arg1)), "{ops:?}");
    assert!(!ops.contains(&Call::PrepareTables(102, req.arg1)));
    assert!(ops.contains(&Call::Map(102, slot(26), req.arg1)));
    req.code = nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER;
    assert_eq!(a.handle_fault_receiver(stop(req)), Ok(0));
    assert!(calls().ends_with(&[Call::Unmap(102, req.arg1)]));
}

#[test]
fn scalar_reservations_are_checked_across_distinct_caps_for_the_same_vm() {
    let (mut a, mut req) = setup();
    a.processes.install_process(2, 9, 202, 110, 111, 112, 113, 2, 3, 0, 4096, 8192).unwrap();
    a.processes.share_address_space(2, 1).unwrap();
    a.processes.seal_capabilities(2).unwrap();
    req.code = nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_SCALAR;
    req.arg3 = PAGE_SIZE;
    assert_eq!(a.handle_fault_receiver(req), Ok(1));
    calls();
    req.arg0 = 2;
    assert_eq!(a.handle_fault_receiver(req), Ok(nanami_uapi::os::FAULT_RECEIVER_OCCUPIED));
    req.code = nanami_uapi::os::OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE;
    assert_eq!(a.handle_fault_receiver(req), Ok(0));
    assert!(calls().is_empty());
}

#[test]
fn cow_receiver_requires_existing_shared_backing_and_an_exclusive_vm() {
    use nanami_uapi::os::{OS_REQUEST_PROCESS_FAULT_RECEIVER_VM, VM_RECEIVER_COW, VM_RECEIVER_SPAN};
    let (mut a, mut req) = setup();
    req.code = OS_REQUEST_PROCESS_FAULT_RECEIVER_VM;
    req.arg3 = (1 << 32) | VM_RECEIVER_COW;
    assert_eq!(a.handle_fault_receiver(req), Ok(0));
    req.arg3 += PAGE_SIZE;
    assert_eq!(a.handle_fault_receiver(req), Err(CapabilityError::InvalidArgument));
    req.arg3 = (req.arg1 & !(VM_RECEIVER_SPAN - 1)) | VM_RECEIVER_COW;
    assert_eq!(a.handle_fault_receiver(req), Err(CapabilityError::InvalidArgument));
    a.processes.install_process(2, 9, 202, 110, 111, 112, 113, 2, 3, 0, 4096, 8192).unwrap();
    a.processes.share_address_space(2, 1).unwrap();
    req.arg3 = (1 << 32) | VM_RECEIVER_COW;
    assert_eq!(a.handle_fault_receiver(req), Ok(0));
    assert!(calls().is_empty());
}

#[test]
fn private_receiver_maps_two_rx_pages_only_when_requested_and_reuses_the_tail() {
    use nanami_uapi::os::*;
    let (mut a, req) = setup();
    let wide = OsRequestEvent {
        arg1: req.arg1 | FAULT_RECEIVER_EXTENDED | FAULT_RECEIVER_NO_FPU,
        arg3: FAULT_RECEIVER_PRIVATE_IMAGE_BYTES,
        ..req
    };
    for (arm, allocate) in [(req, false), (wide, true), (req, false), (wide, false)] {
        assert_eq!(a.handle_fault_receiver(arm), Ok(1));
        let events = calls();
        assert_eq!(events.contains(&Call::Create(33)), allocate);
        assert!(a.ipc.iter().chain(a.stack.iter()).all(|b| *b == 0));
        let extended = arm.arg3 == FAULT_RECEIVER_PRIVATE_IMAGE_BYTES;
        if extended {
            assert_eq!(&a.frame[..], &[0x55; PAGE_SIZE]);
            assert_eq!(&a.tail[..], &[0x66; PAGE_SIZE]);
            assert!(events.contains(&Call::Map(102, slot(33), 0x9000)));
            assert!(events.contains(&Call::Map(102, slot(25), 0xa000)));
            assert!(events.contains(&Call::Map(102, slot(29), 0xb000)));
        } else {
            assert!(!events.contains(&Call::Map(102, slot(33), 0x9000)));
            assert!(events.contains(&Call::Map(102, slot(25), 0x9000)));
        }
        assert_eq!(a.handle_fault_receiver(stop(req)), Ok(0));
        let unmaps: Vec<_> = calls().into_iter().filter_map(|event| match event {
            Call::Unmap(102, addr) => Some(addr),
            _ => None,
        }).collect();
        let start = if extended { 0 } else { 1 };
        assert_eq!(unmaps, [0xb000, 0xa000, 0x9000, 0x8000][start..]);
        a.tail.fill(0xee);
    }
}

#[test]
fn private_receiver_extension_checks_the_entire_reservation_before_creating_slots() {
    use nanami_uapi::os::*;
    let (mut a, req) = setup();
    let wide = OsRequestEvent {
        arg1: req.arg1 | FAULT_RECEIVER_EXTENDED,
        arg3: FAULT_RECEIVER_PRIVATE_IMAGE_BYTES,
        ..req
    };
    for invalid in [
        OsRequestEvent { arg3: PAGE_SIZE, ..wide },
        OsRequestEvent { arg3: wide.arg3 - 1, ..wide },
        OsRequestEvent { arg2: Word::MAX - PAGE_SIZE, ..wide },
        OsRequestEvent { arg1: ((1 << 47) - 3 * PAGE_SIZE) | FAULT_RECEIVER_EXTENDED, ..wide },
        OsRequestEvent { code: OS_REQUEST_PROCESS_FAULT_RECEIVER_SCALAR, ..wide },
        OsRequestEvent { code: OS_REQUEST_PROCESS_FAULT_RECEIVER_SCALAR, arg3: PAGE_SIZE, ..wide },
        OsRequestEvent { code: OS_REQUEST_PROCESS_FAULT_RECEIVER_ISOLATED,
            arg1: ISOLATED_RECEIVER_ADDRESS | FAULT_RECEIVER_EXTENDED | FAULT_RECEIVER_NO_FPU,..wide },
    ] {
        assert_eq!(a.handle_fault_receiver(invalid), Err(CapabilityError::InvalidArgument));
    }
    a.processes.vm_space_mut(1).unwrap().record_frame(req.arg1 + 3 * PAGE_SIZE, 19).unwrap();
    assert_eq!(a.handle_fault_receiver(wide), Ok(FAULT_RECEIVER_OCCUPIED));
    assert!(calls().is_empty());
}

#[test]
fn extension_allocation_or_mapping_failure_never_starts_a_partial_image() {
    use nanami_uapi::os::*;
    for allocation in [true, false] {
        let (mut a, req) = setup();
        let wide = OsRequestEvent {
            arg1: req.arg1 | FAULT_RECEIVER_EXTENDED,
            arg3: FAULT_RECEIVER_PRIVATE_IMAGE_BYTES,
            ..req
        };
        FAIL.with(|f| *f.borrow_mut() = Some(if allocation {
            Call::Create(33)
        } else {
            Call::Map(102, slot(33), 0x9000)
        }));
        if allocation {
            assert_eq!(a.handle_fault_receiver(wide), Ok(0));
            assert_eq!(a.handle_fault_receiver(wide), Ok(0));
        } else {
            assert_eq!(a.handle_fault_receiver(wide), Err(CapabilityError::Fatal));
            assert_eq!(a.handle_fault_receiver(wide), Err(CapabilityError::IllegalOperation));
        }
        assert!(!calls().iter().any(|event| matches!(event, Call::Start(_))));
    }
}

#[test]
fn extended_receiver_keeps_the_checked_page_and_pager_arguments_distinct_from_image_size() {
    use nanami_uapi::os::*;
    for code in [OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE, OS_REQUEST_PROCESS_FAULT_RECEIVER_VM] {
        let (mut a, req) = setup();
        let page = 0x18000;
        let arm = OsRequestEvent {
            code,
            arg1: req.arg1 | FAULT_RECEIVER_EXTENDED | FAULT_RECEIVER_NO_FPU,
            arg3: if code == OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE {
                page | FAULT_RECEIVER_WRITABLE
            } else {
                page
            },
            ..req
        };
        if code == OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE {
            let vm = a.processes.vm_space_mut(1).unwrap();
            vm.record_frame(page, 17).unwrap();
            vm.set_permissions(page, 1);
            assert_eq!(a.handle_fault_receiver(arm), Ok(0));
            assert!(calls().is_empty());
            a.processes.vm_space_mut(1).unwrap().set_permissions(page, 3);
        } else {
            let overlap = OsRequestEvent { arg3: req.arg1 + 3 * PAGE_SIZE, ..arm };
            assert_eq!(a.handle_fault_receiver(overlap), Err(CapabilityError::InvalidArgument));
            assert!(calls().is_empty());
        }
        assert_eq!(a.handle_fault_receiver(arm), Ok(1));
        assert_eq!(&a.tail[..], &[0x66; PAGE_SIZE]);
        assert_eq!(a.handle_fault_receiver(stop(req)), Ok(0));
        assert!(calls().contains(&Call::Unmap(102, req.arg1 + 3 * PAGE_SIZE)));
    }
}

#[test]
fn paired_receiver_output_needs_two_exclusive_writable_translations() {
    use nanami_uapi::os::*;
    let page = 0x18000;
    let flags = FAULT_RECEIVER_OUTPUT_PAIR | FAULT_RECEIVER_WRITABLE;
    for bad in [page, page + PAGE_SIZE] {
        for case in 0..7 {
            let (mut a, mut req) = setup();
            req.code = OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE;
            req.arg3 = page | flags;
            let vm = a.processes.vm_space_mut(1).unwrap();
            for (addr, frame) in [(page, 17), (page + PAGE_SIZE, 18)] {
                if addr != bad || case != 0 { vm.record_frame(addr, frame).unwrap(); }
                vm.set_permissions(addr, if addr == bad && case == 1 { 1 } else { 3 });
            }
            match case {
                2 => vm.mark_mapping_deferred(bad),
                3 => vm.mark_mapping_uncertain(bad),
                4 => vm.mark_private_page_shared(bad, true),
                5 => vm.mark_private_page_cow_write(bad, true),
                _ => {}
            }
            assert_eq!(a.handle_fault_receiver(req), Ok(usize::from(case == 6)));
            assert_eq!(calls().is_empty(), case != 6);
        }
    }
    let (mut a, mut req) = setup();
    req.code = OS_REQUEST_PROCESS_FAULT_RECEIVER_PAGE;
    for arg in [page | FAULT_RECEIVER_OUTPUT_PAIR, flags, ((1 << 47) - PAGE_SIZE) | flags, page | flags | 8] {
        req.arg3 = arg;
        assert_eq!(a.handle_fault_receiver(req), Err(CapabilityError::InvalidArgument));
        assert!(calls().is_empty());
    }
}
