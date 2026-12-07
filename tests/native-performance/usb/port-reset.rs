//! Production enumeration reset, with explicit MMIO completion states.
use crate::{registers::*, RequestError};
use std::cell::{Cell, RefCell};

struct Controller {
    op: usize,
    port_major: [u8; 256],
    completed: Cell<u32>,
    wait_error: Cell<bool>,
    waits: RefCell<Vec<(usize, u32, u32, usize)>>,
    delays: RefCell<Vec<usize>>,
    submitted: Cell<u32>,
}

impl Controller {
    fn trace_init(&self, _: core::fmt::Arguments<'_>) {}

    fn wait_register(
        &self,
        offset: usize,
        mask: u32,
        expected: u32,
        limit: usize,
    ) -> Result<(), RequestError> {
        self.waits
            .borrow_mut()
            .push((offset, mask, expected, limit));
        self.submitted.set(unsafe { read(self.op, offset) });
        if self.wait_error.get() {
            return Err(RequestError::Transport);
        }
        // Emulate the hardware finishing the just-requested reset, including
        // PRC/WRC and its final connection, enable and link state.
        unsafe {
            write(self.op, offset, self.completed.get());
        }
        Ok(())
    }

    fn delay(&self, ms: usize) -> Result<(), RequestError> {
        self.delays.borrow_mut().push(ms);
        Ok(())
    }
}

#[path = "../../../nanami/servers/core-services/usb-server/src/xhci/port_reset.rs"]
mod production;

fn fixture(major: u8, initial: u32) -> (Box<[u32; 1024]>, Controller) {
    let mut mmio = Box::new([0; 1024]);
    let op = mmio.as_mut_ptr() as usize;
    unsafe {
        write(op, PORTSC + 19 * 16, initial);
    }
    let mut port_major = [0; 256];
    port_major[20] = major;
    (
        mmio,
        Controller {
            op,
            port_major,
            completed: Cell::new(
                3 | PORT_POWER | (4 << 10) | PORT_RESET_CHANGE | PORT_WARM_RESET_CHANGE,
            ),
            wait_error: Cell::new(false),
            waits: RefCell::new(Vec::new()),
            delays: RefCell::new(Vec::new()),
            submitted: Cell::new(0),
        },
    )
}

#[test]
fn already_enabled_usb3_is_reset_before_firmware_state_can_be_reused() {
    let initial = 3 | PORT_POWER | (4 << 10) | PORT_CHANGE;
    let (_mmio, c) = fixture(3, initial);
    let completed = c.reset_port(20, false).unwrap();
    let issued = c.submitted.get();
    assert_ne!(
        issued & PORT_RESET,
        0,
        "U0 link training must not skip device reset"
    );
    assert_eq!(issued & PORT_WARM_RESET, 0);
    assert_eq!(issued & (2 | (1 << 16) | (15 << 5)), 0);
    assert_eq!(
        issued & PORT_CHANGE,
        PORT_CHANGE,
        "acknowledge the stale change flags"
    );
    assert_eq!(
        *c.waits.borrow(),
        [(
            PORTSC + 19 * 16,
            PORT_RESET | PORT_WARM_RESET | PORT_RESET_CHANGE,
            PORT_RESET_CHANGE,
            1000
        )]
    );
    assert_eq!(*c.delays.borrow(), [10]);
    assert_eq!(
        unsafe { read(c.op, PORTSC + 19 * 16) },
        port_controls(completed) | (completed & PORT_CHANGE)
    );
}

#[test]
fn disabled_links_and_retried_address_failures_require_a_completed_warm_reset() {
    for initial in [
        1 | PORT_POWER | (4 << 10),
        3 | PORT_POWER | (6 << 5),
        3 | PORT_POWER | (4 << 10),
    ] {
        for retry in [false, true] {
            let (_mmio, c) = fixture(3, initial);
            c.reset_port(20, retry).unwrap();
            let warm = retry || initial & 2 == 0 || initial & (15 << 5) != 0;
            let issued = c.submitted.get();
            assert_eq!(issued & PORT_WARM_RESET != 0, warm);
            let (_, mask, expected, _) = c.waits.borrow()[0];
            assert_eq!(
                mask & (PORT_RESET | PORT_WARM_RESET),
                PORT_RESET | PORT_WARM_RESET
            );
            assert_ne!(expected & PORT_RESET_CHANGE, 0);
            assert_eq!(expected & PORT_WARM_RESET_CHANGE != 0, warm);
        }
    }
}

#[test]
fn usb2_keeps_hot_reset_and_never_writes_usb3_warm_reset() {
    for retry in [false, true] {
        let (_mmio, c) = fixture(2, 1 | PORT_POWER | (3 << 10));
        c.reset_port(20, retry).unwrap();
        assert_eq!(
            c.submitted.get() & (PORT_RESET | PORT_WARM_RESET),
            PORT_RESET
        );
        assert_eq!(*c.delays.borrow(), [10]);
    }
}

#[test]
fn no_slot_can_follow_an_uncompleted_disconnected_or_non_u0_reset() {
    for status in [0, 1, 2, 3 | (6 << 5)] {
        let (_mmio, c) = fixture(3, 3 | PORT_POWER);
        c.completed
            .set(status | PORT_RESET_CHANGE | PORT_WARM_RESET_CHANGE);
        assert_eq!(c.reset_port(20, false), Err(RequestError::Transport));
        assert!(c.delays.borrow().is_empty());
    }
    let (_mmio, c) = fixture(3, 3 | PORT_POWER);
    c.wait_error.set(true);
    assert_eq!(c.reset_port(20, false), Err(RequestError::Transport));
    assert!(c.delays.borrow().is_empty());
    for (major, status, error) in [
        (3, 0, RequestError::Transport),
        (0, 3, RequestError::Unsupported),
    ] {
        let (_mmio, c) = fixture(major, status);
        assert_eq!(c.reset_port(20, false), Err(error));
        assert!(c.waits.borrow().is_empty());
    }
}

#[test]
fn reset_generated_events_cannot_cause_an_unbounded_address_device_loop() {
    let mut attempts = production::Attempts::new();
    assert_eq!(attempts.begin(20, 3 | (1 << 17)), Some(1));
    assert_eq!(attempts.begin(20, 3 | PORT_RESET_CHANGE), Some(2));
    assert_eq!(attempts.begin(20, 3 | PORT_WARM_RESET_CHANGE), Some(3));
    for _ in 0..100 {
        assert_eq!(attempts.begin(20, 3 | PORT_RESET_CHANGE), None);
    }
    // Another port has its own budget; a physical reconnect resets only one.
    assert_eq!(attempts.begin(5, 3), Some(1));
    assert_eq!(attempts.begin(20, 3 | (1 << 17)), Some(1));
    assert_eq!(attempts.begin(20, 0), None);
    assert_eq!(attempts.begin(20, 3), Some(1));
    attempts.succeeded(20);
    assert_eq!(attempts.begin(20, 3), Some(1));
}
