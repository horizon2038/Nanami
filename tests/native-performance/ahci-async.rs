//! Drive the actual async AHCI state machine with a manually clocked command slot.
//! Session ownership, DMA windows and allocation use the same fixture as the legacy requests.
use super::*;
use block::{
    BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ, BLOCK_DEVICE_READ_NOTIFICATION,
    BLOCK_DEVICE_REQUEST_COLLECT_READ, BLOCK_DEVICE_REQUEST_CONTROL,
    BLOCK_DEVICE_REQUEST_SUBMIT_READ, BLOCK_DEVICE_RESPONSE_PENDING,
    block_device_attach_dma_read_memory,
};
impl std::fmt::Display for RequestError {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        std::fmt::Debug::fmt(self, out)
    }
}

use session::ClientSession;

#[path = "../../nanami/servers/core-services/ahci-server/src/app/async_read.rs"]
mod async_read;
#[path = "../../nanami/servers/core-services/ahci-server/src/app/command_state.rs"]
mod command_state;
#[path = "../../nanami/servers/core-services/ahci-server/src/app/completion.rs"]
mod completion;

const PORT_IS_TFES: u32 = 1 << 30;
const PORT_IS: usize = 16;
const HBA_GHC: usize = 4;
const HBA_IS: usize = 8;
const SLOT_PCI_CONFIG: Word = 16;
pub const PROCESS_SLOT_NOTIFICATION: Word = 17;

#[derive(Default)]
struct Slot {
    active: bool,
    msi: bool,
    ack_count: usize,
    irq_enabled: bool,
    message: Option<(u32, u16)>,
    error: bool,
    issued: Vec<(Word, Word, Word)>,
    expect_write: bool,
    alarms: usize,
    delays: Vec<Word>,
    notifications: usize,
    waits: Vec<usize>,
    fail_alarm: bool,
    drop_notification: bool,
    notification_copies: usize,
    fail_notification_copy: bool,
}

thread_local! { static SLOT: RefCell<Slot> = RefCell::new(Slot::default()); }

struct AhciRuntime {
    base: super::AhciRuntime,
    commands: command_state::State,
    port: usize,
    abar: Word,
}
impl core::ops::Deref for AhciRuntime {
    type Target = super::AhciRuntime;
    fn deref(&self) -> &Self::Target {
        &self.base
    }
}
fn prepare_transfer(
    _: &AhciRuntime,
    first: Word,
    bytes: usize,
    write: bool,
    physical: Word,
    capacity: usize,
) -> Result<(), RequestError> {
    assert!(bytes <= capacity);
    SLOT.with_borrow_mut(|s| {
        assert!(!s.active);
        assert_eq!(write, std::mem::take(&mut s.expect_write));
        s.issued.push((first, bytes, physical));
    });
    Ok(())
}
fn issue(_: &AhciRuntime) {
    SLOT.with_borrow_mut(|s| {
        assert!(!s.active);
        s.active = true;
    });
}
fn command_register(_: &AhciRuntime, register: completion::Register) -> u32 {
    SLOT.with_borrow(|s| match register {
        completion::Register::Issued => u32::from(s.active),
        completion::Register::Status => {
            if s.error {
                PORT_IS_TFES
            } else {
                0
            }
        }
    })
}
fn wait_ready(_: &AhciRuntime) -> Result<(), RequestError> {
    Ok(())
}
fn wait_command(_: &AhciRuntime, bytes: usize) -> Result<(), RequestError> {
    SLOT.with_borrow_mut(|s| {
        assert!(s.active);
        s.waits.push(bytes);
        s.active = false;
    });
    Ok(())
}
fn port_offset(_: usize, reg: usize) -> usize {
    0x100 + reg
}
unsafe fn mmio_write32(_: Word, offset: usize, value: u32) {
    if offset == 0x114 {
        SLOT.with_borrow_mut(|s| s.irq_enabled = value != 0);
    }
}
unsafe fn mmio_read32(_: Word, offset: usize) -> u32 {
    assert_eq!(offset, HBA_GHC);
    0
}
pub fn request_notification_port_copy(
    pid: Word,
    _: Word,
    _: Word,
    badge: Word,
) -> Result<(), RequestError> {
    assert_eq!((pid, badge), (42, BLOCK_DEVICE_READ_NOTIFICATION));
    SLOT.with_borrow_mut(|s| {
        s.notification_copies += 1;
        if s.fail_notification_copy { Err(RequestError::Transport) } else { Ok(()) }
    })
}
pub mod ipc {
    use super::*;
    pub fn process_slot_descriptor(slot: Word) -> Word {
        slot
    }
    pub fn notification_notify(_: Word) -> Result<(), RequestError> {
        SLOT.with_borrow_mut(|s| {
            s.notifications += 1;
            if s.drop_notification {
                Err(RequestError::Transport)
            } else {
                Ok(())
            }
        })
    }
    pub fn interrupt_ack(slot: Word) -> Result<(), RequestError> {
        assert_eq!(slot, 24);
        SLOT.with_borrow_mut(|s| s.ack_count += 1);
        Ok(())
    }
}
pub mod timer {
    use super::*;
    pub const TIMER_NOTIFICATION_IDENTIFIER_BIT: Word = 1 << 30;
    pub fn timer_service_sleep_async_on_notification_milliseconds(
        _: Word,
        delay: Word,
        _: Word,
    ) -> Result<(), RequestError> {
        SLOT.with_borrow_mut(|s| {
            s.alarms += 1;
            s.delays.push(delay);
            if s.fail_alarm {
                Err(RequestError::Transport)
            } else {
                Ok(())
            }
        })
    }
}
pub mod registry {
    use super::*;
    pub fn connect_timer_service(_: Word) -> Result<(), RequestError> {
        Ok(())
    }
}

// No physical interrupt controller is present in this fixture.
#[derive(Clone, Copy)]
struct PciAddress {
    bus: u8,
    device: u8,
    function: u8,
}
pub mod pci {
    use super::*;
    #[derive(Clone, Copy)]
    pub struct Address;
    impl Address {
        pub fn new(_: u8, _: u8, _: u8) -> Self {
            Self
        }
    }
    pub fn read(_: Word, _: Address, _: u16, _: u8) -> Result<u32, RequestError> {
        Err(RequestError::Unsupported)
    }
    pub fn write(_: Word, _: Address, _: u16, _: u8, _: u32) -> Result<(), RequestError> {
        unreachable!()
    }
    pub struct DisabledMsi;
    impl DisabledMsi {
        pub fn enable_single(self, destination: u32, data: u16) -> Result<(), RequestError> {
            SLOT.with_borrow_mut(|s| {
                assert_eq!(s.ack_count, 1);
                assert!(!s.irq_enabled);
                s.message = Some((destination, data));
            });
            Ok(())
        }
    }
    pub fn prepare_message_interrupts(_: Word, _: Address) -> Result<Option<DisabledMsi>, RequestError> {
        Ok(SLOT.with_borrow(|s| s.msi.then_some(DisabledMsi)))
    }
}
pub use nanami_uapi::device;
pub const IRQ_MESSAGE: Word = device::IRQ_MESSAGE_REQUEST;
pub struct Grant {
    pub badge: Word,
    pub receiver: device::IrqReceiver,
}
const BADGE: Word = 1 << 32;
pub fn request_irq_receiver(
    route: device::IrqRoute, cpu: Option<Word>, notify: Word, slot: Word,
) -> Result<Grant, RequestError> {
    assert_eq!(route, device::IrqRoute { number: IRQ_MESSAGE, level: false, low: false });
    assert_eq!((cpu, notify, slot), (None, PROCESS_SLOT_NOTIFICATION, 24));
    Ok(Grant {
        badge: BADGE,
        receiver: device::IrqReceiver { target_id: 3, receive_id: 0x46 },
    })
}

type Reply = (Word, Word, Word);
struct Fixture {
    runtime: AhciRuntime,
    legacy: ClientSession,
    reads: async_read::Reads,
}
impl Fixture {
    fn legacy_only() -> Self {
        reset();
        SLOT.with_borrow_mut(|s| *s = Slot::default());
        block_device_attach_dma_read_memory(20, 0).unwrap();
        let (base, legacy) = STATE.with_borrow(|s| s.unwrap());
        Self {
            runtime: AhciRuntime {
                base,
                commands: command_state::State::new(),
                port: 0,
                abar: 0,
            },
            legacy,
            reads: async_read::Reads::new(PciAddress {
                bus: 0,
                device: 0,
                function: 0,
            }),
        }
    }
    fn new() -> Self {
        Self::with_msi(false)
    }
    fn with_msi(msi: bool) -> Self {
        let mut fixture = Self::legacy_only();
        SLOT.with_borrow_mut(|s| s.msi = msi);
        let reply = fixture.request(
            BLOCK_DEVICE_REQUEST_CONTROL,
            [BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ, 8192, 30, 0],
        );
        assert_eq!((reply.0, reply.2), (OS_RESPONSE_OK, 8192));
        assert_ne!(reply.1, fixture.legacy.dma_window().0);
        fixture
    }
    fn flush_only_msi() -> Self {
        let mut fixture = Self::legacy_only();
        SLOT.with_borrow_mut(|s| s.msi = true);
        let open = [block::BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH, 30, 0, 0];
        assert_eq!(fixture.request(BLOCK_DEVICE_REQUEST_CONTROL, open), (OS_RESPONSE_OK, 0, 0));
        fixture
    }
    fn request(&mut self, code: Word, args: [Word; 4]) -> Reply {
        self.request_from(42, code, args)
    }
    fn request_from(&mut self, identifier: Word, code: Word, args: [Word; 4]) -> Reply {
        let [arg0, arg1, arg2, arg3] = args;
        self.reads
            .request(
                ServiceRequest {
                    identifier,
                    code,
                    arg0,
                    arg1,
                    arg2,
                    arg3,
                },
                &self.legacy,
                &self.runtime,
            )
            .unwrap()
            .unwrap()
    }
    fn submit(&mut self) -> Reply {
        self.request(BLOCK_DEVICE_REQUEST_SUBMIT_READ, [4, 2, 0, 0])
    }
    fn write(&mut self) -> Reply {
        SLOT.with_borrow_mut(|s| s.expect_write = true);
        self.request(block::BLOCK_DEVICE_REQUEST_SUBMIT_WRITE, [4, 2, 0, 0])
    }
    fn collect_write(&mut self, ticket: Word, wait: bool) -> Reply {
        self.request(
            block::BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK,
            [ticket, Word::from(wait), 0, 0],
        )
    }
    fn collect(&mut self, ticket: Word) -> Reply {
        self.request(BLOCK_DEVICE_REQUEST_COLLECT_READ, [ticket, 0, 0, 0])
    }
    fn alarm(&mut self) -> Result<(), RequestError> {
        self.reads
            .woke(&self.runtime, timer::TIMER_NOTIFICATION_IDENTIFIER_BIT)
    }
}

#[test]
fn early_and_duplicate_wakeups_cannot_release_or_complete_a_new_ticket() {
    let mut f = Fixture::new();
    assert_eq!(f.submit(), (OS_RESPONSE_OK, 1, 0));
    f.alarm().unwrap();
    assert_eq!(f.collect(1).0, BLOCK_DEVICE_RESPONSE_PENDING);
    assert_eq!(f.submit().0, BLOCK_DEVICE_RESPONSE_PENDING);
    SLOT.with_borrow_mut(|s| {
        assert_eq!(s.notifications, 0);
        s.active = false;
    });
    f.alarm().unwrap();
    f.alarm().unwrap();
    assert_eq!(f.submit().0, BLOCK_DEVICE_RESPONSE_PENDING);
    assert_eq!(f.collect(1), (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0));
    assert_eq!(f.submit(), (OS_RESPONSE_OK, 2, 0));
    assert_eq!(f.collect(1).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.collect(2).0, BLOCK_DEVICE_RESPONSE_PENDING);
    f.reads.settle(&f.runtime).unwrap();
    f.alarm().unwrap();
    assert_eq!(f.collect(2), (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0));
    SLOT.with_borrow(|s| {
        assert_eq!(s.waits, [2 * BLOCK_BYTES]);
        assert_eq!(s.notifications, 2);
        assert_eq!(s.issued.len(), 2);
    });
}

#[test]
fn error_recovery_precedes_publication_and_failed_recovery_keeps_the_window() {
    for fatal in [false, true] {
        let mut f = Fixture::new();
        assert_eq!(f.submit(), (OS_RESPONSE_OK, 1, 0));
        MACHINE.with_borrow_mut(|m| m.fail_recovery = fatal);
        SLOT.with_borrow_mut(|s| s.error = true);
        if fatal {
            assert_eq!(f.alarm(), Err(RequestError::Transport));
            assert_eq!(f.submit().0, BLOCK_DEVICE_RESPONSE_PENDING);
        } else {
            f.alarm().unwrap();
            assert_eq!(f.collect(1), (OS_RESPONSE_FATAL, 0, 0));
        }
        MACHINE.with_borrow(|m| assert_eq!(m.recoveries, 1));
        SLOT.with_borrow(|s| {
            assert_eq!(s.notifications, usize::from(!fatal));
            assert_eq!(s.issued.len(), 1);
        });
    }
}

#[test]
fn unavailable_watchdog_requires_recovery_before_any_retry() {
    let mut f = Fixture::new();
    SLOT.with_borrow_mut(|s| s.fail_alarm = true);
    assert_eq!(f.submit(), (OS_RESPONSE_OK, 1, 1));
    assert_eq!(f.submit().0, BLOCK_DEVICE_RESPONSE_PENDING);
    assert_eq!(f.collect(1), (OS_RESPONSE_FATAL, 0, 0));
    MACHINE.with_borrow(|m| assert_eq!(m.recoveries, 1));
    SLOT.with_borrow(|s| assert_eq!((s.issued.len(), s.alarms, s.notifications), (1, 1, 0)));
}

#[test]
fn session_owner_alone_can_submit_or_collect_the_async_dma_window() {
    let mut f = Fixture::new();
    for (code, args) in [
        (
            BLOCK_DEVICE_REQUEST_CONTROL,
            [BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ, 8192, 30, 0],
        ),
        (BLOCK_DEVICE_REQUEST_SUBMIT_READ, [4, 2, 0, 0]),
    ] {
        assert_eq!(
            f.request_from(99, code, args).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    for args in [
        [4, 9, 0, 0],
        [4, 2, 1, 0],
        [4, 2, usize::MAX, 0],
        [4, 2, 0, 1],
    ] {
        assert_eq!(
            f.request(BLOCK_DEVICE_REQUEST_SUBMIT_READ, args).0,
            OS_RESPONSE_INVALID_ARGUMENT
        );
    }
    assert_eq!(f.submit(), (OS_RESPONSE_OK, 1, 0));
    SLOT.with_borrow_mut(|s| s.active = false);
    f.alarm().unwrap();
    assert_eq!(
        f.request_from(99, BLOCK_DEVICE_REQUEST_COLLECT_READ, [1, 0, 0, 0])
            .0,
        OS_RESPONSE_INVALID_ARGUMENT
    );
    assert_eq!(f.collect(1), (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0));
    SLOT.with_borrow(|s| assert_eq!(s.issued.len(), 1));
}

#[test]
fn lost_notification_does_not_discard_a_fenced_result_or_repeat_the_read() {
    let mut f = Fixture::new();
    assert_eq!(f.submit(), (OS_RESPONSE_OK, 1, 0));
    SLOT.with_borrow_mut(|s| {
        s.active = false;
        s.drop_notification = true;
    });
    f.alarm().unwrap();
    assert_eq!(f.submit().0, BLOCK_DEVICE_RESPONSE_PENDING);
    assert_eq!(f.collect(1), (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0));
    assert_eq!(f.collect(1).0, OS_RESPONSE_INVALID_ARGUMENT);
    SLOT.with_borrow(|s| assert_eq!((s.issued.len(), s.notifications), (1, 1)));
}

#[test]
fn a_slow_write_spaces_out_probes_without_reissuing_or_waking_the_client_early() {
    let mut f = Fixture::new();
    assert_eq!(f.write(), (OS_RESPONSE_OK, 1, 0));
    for _ in 0..5 {
        f.alarm().unwrap();
        assert_eq!(f.collect_write(1, false).0, BLOCK_DEVICE_RESPONSE_PENDING);
    }
    SLOT.with_borrow_mut(|s| {
        assert_eq!(s.delays, [1, 1, 2, 4, 8, 8]);
        assert_eq!((s.notifications, s.issued.len()), (0, 1));
        s.active = false;
    });
    f.alarm().unwrap();
    assert_eq!(
        f.collect_write(1, false),
        (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0)
    );
    SLOT.with_borrow(|s| assert_eq!((s.notifications, s.alarms), (1, 6)));
}

#[test]
fn uncertain_notification_registration_cannot_be_replayed_or_upgraded() {
    let mut f = Fixture::legacy_only();
    let open = [block::BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH, 30, 0, 0];
    SLOT.with_borrow_mut(|s| s.fail_notification_copy = true);
    assert_ne!(f.request(BLOCK_DEVICE_REQUEST_CONTROL, open).0, OS_RESPONSE_OK);
    SLOT.with_borrow_mut(|s| s.fail_notification_copy = false);
    assert_eq!(f.request(BLOCK_DEVICE_REQUEST_CONTROL, open).0, OS_RESPONSE_FATAL);
    let read = [BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ, 4096, 30, 0];
    assert_eq!(f.request(BLOCK_DEVICE_REQUEST_CONTROL, read).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.request(block::BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH, [0; 4]).0,
               OS_RESPONSE_INVALID_ARGUMENT);
    SLOT.with_borrow(|s| assert_eq!((s.notification_copies, s.issued.len()), (1, 0)));
}

#[test]
fn flush_notifications_have_no_dma_window_or_transfer_authority() {
    let mut f = Fixture::legacy_only();
    let allocations = MACHINE.with_borrow(|m| m.allocations);
    let control = BLOCK_DEVICE_REQUEST_CONTROL;
    let open = [block::BLOCK_DEVICE_CONTROL_OPEN_ASYNC_FLUSH, 30, 0, 0];
    assert_eq!(f.request_from(77, control, open).0, OS_RESPONSE_INVALID_ARGUMENT);
    for slot in [0, 30, 30, 31] {
        let args = [open[0], slot, 0, 0];
        let status = if slot == 30 { OS_RESPONSE_OK } else { OS_RESPONSE_INVALID_ARGUMENT };
        assert_eq!(f.request(control, args), (status, 0, 0));
    }
    let read = [BLOCK_DEVICE_CONTROL_OPEN_ASYNC_READ, 4096, 30, 0];
    assert_eq!(f.request(control, read).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.submit().0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.request(block::BLOCK_DEVICE_REQUEST_SUBMIT_WRITE, [1, 1, 0, 0]).0,
               OS_RESPONSE_INVALID_ARGUMENT);
    let flush = block::BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH;
    assert_eq!(f.request_from(77, flush, [0; 4]).0, OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.request(flush, [0; 4]), (OS_RESPONSE_OK, 1, 0));
    assert_eq!(f.collect_write(1, false).0, BLOCK_DEVICE_RESPONSE_PENDING);
    SLOT.with_borrow_mut(|s| s.active = false);
    f.alarm().unwrap();
    assert_eq!(f.request_from(77, block::BLOCK_DEVICE_REQUEST_COLLECT_WRITEBACK, [1, 0, 0, 0]).0,
               OS_RESPONSE_INVALID_ARGUMENT);
    assert_eq!(f.collect_write(1, false), (OS_RESPONSE_OK, 0, 0));
    assert_eq!(f.collect_write(1, false).0, OS_RESPONSE_INVALID_ARGUMENT);
    MACHINE.with_borrow(|m| assert_eq!(m.allocations, allocations));
    SLOT.with_borrow(|s| assert_eq!((s.notification_copies, s.notifications), (1, 1)));
}

#[test]
fn a_slow_flush_retains_the_slot_and_reports_its_own_fenced_result() {
    for error in [false, true] {
        let mut f = Fixture::new();
        let flush = block::BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH;
        assert_eq!(f.request(flush, [0; 4]), (OS_RESPONSE_OK, 1, 0));
        for _ in 0..4 {
            f.alarm().unwrap();
            assert_eq!(f.submit().0, BLOCK_DEVICE_RESPONSE_PENDING);
            assert_eq!(f.collect_write(1, false).0, BLOCK_DEVICE_RESPONSE_PENDING);
        }
        SLOT.with_borrow_mut(|s| {
            assert_eq!(s.delays, [1, 1, 2, 4, 8]);
            assert_eq!(s.notifications, 0);
            s.active = false;
            s.error = error;
        });
        f.alarm().unwrap();
        assert_eq!(f.collect(1).0, OS_RESPONSE_INVALID_ARGUMENT);
        let status = if error {
            OS_RESPONSE_FATAL
        } else {
            OS_RESPONSE_OK
        };
        assert_eq!(f.collect_write(1, false), (status, 0, 0));
        assert_eq!(f.collect_write(1, false).0, OS_RESPONSE_INVALID_ARGUMENT);
        MACHINE.with_borrow(|m| assert_eq!(m.recoveries, usize::from(error)));
        SLOT.with_borrow(|s| assert_eq!(s.notifications, 1));
    }
}

#[test]
fn a_read_keeps_short_probes_after_inheriting_a_write_alarm() {
    let mut f = Fixture::new();
    assert_eq!(f.write(), (OS_RESPONSE_OK, 1, 0));
    for _ in 0..4 {
        f.alarm().unwrap();
    }
    assert_eq!(
        f.collect_write(1, true),
        (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0)
    );
    assert_eq!(f.submit(), (OS_RESPONSE_OK, 2, 0));
    f.alarm().unwrap();
    for _ in 0..4 {
        f.alarm().unwrap();
    }
    SLOT.with_borrow_mut(|s| {
        assert_eq!(s.delays, [1, 1, 2, 4, 8, 1, 1, 1, 1, 1]);
        assert_eq!(s.notifications, 1);
        s.active = false;
    });
    f.alarm().unwrap();
    assert_eq!(f.collect(2), (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0));
}

#[test]
fn write_timeout_uses_the_requested_milliseconds_and_recovers_before_publication() {
    let mut f = Fixture::new();
    assert_eq!(f.write(), (OS_RESPONSE_OK, 1, 0));
    let mut elapsed = 0;
    while elapsed < 5000 {
        elapsed += SLOT.with_borrow(|s| *s.delays.last().unwrap());
        assert!(elapsed <= 5000);
        f.alarm().unwrap();
        if elapsed < 5000 {
            SLOT.with_borrow(|s| assert_eq!(s.notifications, 0));
        }
    }
    MACHINE.with_borrow(|m| assert_eq!(m.recoveries, 1));
    SLOT.with_borrow(|s| assert_eq!((s.notifications, s.alarms), (1, 628)));
    assert_eq!(f.collect_write(1, false), (OS_RESPONSE_FATAL, 0, 0));
}

#[test]
fn the_next_write_starts_with_a_fresh_budget_after_a_synchronous_fence() {
    let mut f = Fixture::new();
    assert_eq!(f.write(), (OS_RESPONSE_OK, 1, 0));
    for _ in 0..4 {
        f.alarm().unwrap();
    }
    assert_eq!(
        f.collect_write(1, true),
        (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0)
    );
    assert_eq!(f.write(), (OS_RESPONSE_OK, 2, 0));
    // Consume the old 8 ms alarm. The new job must not inherit its backoff.
    f.alarm().unwrap();
    f.alarm().unwrap();
    f.alarm().unwrap();
    SLOT.with_borrow_mut(|s| {
        assert_eq!(s.delays, [1, 1, 2, 4, 8, 1, 1, 2]);
        assert_eq!(s.issued.len(), 2);
        s.active = false;
    });
    f.alarm().unwrap();
    assert_eq!(
        f.collect_write(2, false),
        (OS_RESPONSE_OK, 2 * BLOCK_BYTES, 0)
    );
}

#[test]
fn losing_a_backed_off_alarm_does_not_release_the_write_before_recovery() {
    for fatal in [false, true] {
        let mut f = Fixture::new();
        assert_eq!(f.write(), (OS_RESPONSE_OK, 1, 0));
        for _ in 0..3 {
            f.alarm().unwrap();
        }
        MACHINE.with_borrow_mut(|m| m.fail_recovery = fatal);
        SLOT.with_borrow_mut(|s| s.fail_alarm = true);
        if fatal {
            assert_eq!(f.alarm(), Err(RequestError::Transport));
            assert_eq!(f.submit().0, BLOCK_DEVICE_RESPONSE_PENDING);
        } else {
            f.alarm().unwrap();
            assert_eq!(f.collect_write(1, false), (OS_RESPONSE_FATAL, 0, 0));
        }
        MACHINE.with_borrow(|m| assert_eq!(m.recoveries, 1));
        SLOT.with_borrow(|s| {
            assert_eq!(s.delays, [1, 1, 2, 4, 8]);
            assert_eq!(s.notifications, usize::from(!fatal));
            assert_eq!(s.issued.len(), 1);
        });
    }
}

#[test]
fn msi_flush_uses_granted_receiver_and_notifies_once_with_a_coalesced_watchdog() {
    let mut f = Fixture::with_msi(true);
    let flush = block::BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH;
    assert_eq!(f.request(flush, [0; 4]), (OS_RESPONSE_OK, 1, 0));
    SLOT.with_borrow_mut(|s| {
        assert_eq!(s.message, Some((0xfee0_3000, 0x46)));
        assert!(s.irq_enabled);
        assert_eq!(s.delays, [8]);
        s.active = false;
    });
    f.reads.woke(&f.runtime, BADGE | timer::TIMER_NOTIFICATION_IDENTIFIER_BIT).unwrap();
    f.reads.woke(&f.runtime, BADGE).unwrap();
    assert_eq!(f.collect_write(1, false), (OS_RESPONSE_OK, 0, 0));
    assert_eq!(f.collect_write(1, false).0, OS_RESPONSE_INVALID_ARGUMENT);
    SLOT.with_borrow(|s| {
        assert_eq!(s.notifications, 1);
        assert_eq!(s.ack_count, 3);
        assert!(!s.irq_enabled);
    });
    assert_eq!(f.request(flush, [0; 4]), (OS_RESPONSE_OK, 2, 0));
    SLOT.with_borrow(|s| assert_eq!(s.delays, [8, 8]));
}

#[test]
fn flush_only_missed_msi_falls_back_to_short_polls_and_ignores_late_irq() {
    let mut f = Fixture::flush_only_msi();
    let flush = block::BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH;
    assert_eq!(f.request(flush, [0; 4]), (OS_RESPONSE_OK, 1, 0));
    SLOT.with_borrow_mut(|s| {
        assert!(s.irq_enabled);
        assert_eq!(s.delays, [8]);
        s.active = false;
    });
    f.alarm().unwrap();
    assert_eq!(f.collect_write(1, false), (OS_RESPONSE_OK, 0, 0));
    assert_eq!(f.request(flush, [0; 4]), (OS_RESPONSE_OK, 2, 0));
    f.reads.woke(&f.runtime, BADGE).unwrap();
    assert_eq!(f.collect_write(2, false).0, BLOCK_DEVICE_RESPONSE_PENDING);
    SLOT.with_borrow_mut(|s| {
        assert!(!s.irq_enabled);
        assert_eq!(s.delays, [8, 1]);
        assert_eq!(s.notifications, 1);
        s.active = false;
    });
    f.alarm().unwrap();
    assert_eq!(f.collect_write(2, false), (OS_RESPONSE_OK, 0, 0));
    SLOT.with_borrow(|s| assert_eq!(s.notifications, 2));
}

#[test]
fn flush_only_msi_checks_the_error_bit_even_after_command_issue_clears() {
    let mut f = Fixture::flush_only_msi();
    assert_eq!(f.request(block::BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH, [0; 4]), (OS_RESPONSE_OK, 1, 0));
    SLOT.with_borrow_mut(|s| {
        s.active = false;
        s.error = true;
    });
    f.reads.woke(&f.runtime, BADGE).unwrap();
    f.alarm().unwrap();
    assert_eq!(f.collect_write(1, false), (OS_RESPONSE_FATAL, 0, 0));
    assert_eq!(f.collect_write(1, false).0, OS_RESPONSE_INVALID_ARGUMENT);
    SLOT.with_borrow(|s| {
        assert!(!s.irq_enabled);
        assert_eq!(s.notifications, 1);
    });
    MACHINE.with_borrow(|m| assert_eq!(m.recoveries, 1));
}

#[test]
fn late_msi_does_not_complete_the_next_command_or_duplicate_a_fence() {
    let mut f = Fixture::with_msi(true);
    let flush = block::BLOCK_DEVICE_REQUEST_SUBMIT_FLUSH;
    assert_eq!(f.request(flush, [0; 4]), (OS_RESPONSE_OK, 1, 0));
    assert_eq!(f.collect_write(1, true), (OS_RESPONSE_OK, 0, 0));
    assert_eq!(f.request(flush, [0; 4]), (OS_RESPONSE_OK, 2, 0));
    f.reads.woke(&f.runtime, BADGE).unwrap();
    assert_eq!(f.collect_write(2, false).0, BLOCK_DEVICE_RESPONSE_PENDING);
    SLOT.with_borrow_mut(|s| {
        assert!(s.irq_enabled);
        assert_eq!(s.notifications, 1);
        s.active = false;
    });
    f.reads.woke(&f.runtime, BADGE).unwrap();
    assert_eq!(f.collect_write(2, false), (OS_RESPONSE_OK, 0, 0));
    SLOT.with_borrow(|s| assert_eq!(s.notifications, 2));
}
