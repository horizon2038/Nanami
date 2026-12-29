use core::ptr::{read_volatile, write_volatile};

use nanami_runtime::{RequestError, Word};

#[path = "hpet_clock.rs"]
mod hpet_clock;
use hpet_clock::Clock;

pub const TICK_HZ: u64 = 1_000_000_000;
pub const MODE: &str = "hpet-one-shot";

const SLOT_DEVICE_MANAGER: Word = 17;
const HPET_MMIO_BYTES: Word = 0x1000;

const REG_CAPABILITIES: usize = 0x000;
const REG_CONFIGURATION: usize = 0x010;
const REG_INTERRUPT_STATUS: usize = 0x020;
const REG_MAIN_COUNTER: usize = 0x0f0;
const REG_TIMER0_CONFIGURATION: usize = 0x100;
const REG_TIMER0_COMPARATOR: usize = 0x108;

const GENERAL_ENABLE: u64 = 1 << 0;
const GENERAL_LEGACY_REPLACEMENT: u64 = 1 << 1;
const CAP_LEGACY_REPLACEMENT: u64 = 1 << 15;
const CAP_COUNTER_64: u64 = 1 << 13;
const TIMER_LEVEL: u64 = 1 << 1;
const TIMER_INTERRUPT_ENABLE: u64 = 1 << 2;
const TIMER_PERIODIC: u64 = 1 << 3;
const TIMER_COUNTER_64: u64 = 1 << 5;
const TIMER_SET_VALUE: u64 = 1 << 6;
const TIMER_32BIT: u64 = 1 << 8;
const TIMER_FSB_ENABLE: u64 = 1 << 14;
const TIMER_FSB_CAPABLE: u64 = 1 << 15;
const REG_TIMER0_FSB_ROUTE: usize = 0x110;
static LIVE_TIMER: core::sync::atomic::AtomicUsize = core::sync::atomic::AtomicUsize::new(0);
const TIMER_ROUTE_SHIFT: u64 = 9;
const TIMER_ROUTE_MASK: u64 = 0x1f << TIMER_ROUTE_SHIFT;

pub struct PreparedTimer {
    pub resource: Word,
    pub irq_number: Word,
    pub irq_route: nanami_client::device::IrqRoute,
    physical_base: Word,
    clock: Clock,
    legacy: bool,
    comparator_wide: bool,
    configuration: u64,
    armed: bool,
    deadline: Option<u64>,
    comparator: u64,
    message: bool,
}

unsafe fn read64(base: Word, offset: usize) -> u64 {
    unsafe { read_volatile((base as usize + offset) as *const u64) }
}

unsafe fn write64(base: Word, offset: usize, value: u64) {
    unsafe { write_volatile((base as usize + offset) as *mut u64, value) };
}

fn select_interrupt(base: Word) -> Result<(Word, bool), RequestError> {
    if unsafe { read64(base, REG_TIMER0_CONFIGURATION) } & TIMER_FSB_CAPABLE != 0 {
        return Ok((nanami_runtime::IRQ_MESSAGE, false));
    }
    let capabilities = unsafe { read64(base, REG_CAPABILITIES) };
    if (capabilities & CAP_LEGACY_REPLACEMENT) != 0 {
        return Ok((0, true));
    }

    let timer_capabilities = unsafe { read64(base, REG_TIMER0_CONFIGURATION) };
    let routes = (timer_capabilities >> 32) as u32;
    let mut irq = 16u32;
    while irq < 32 {
        if (routes & (1u32 << irq)) != 0 {
            return Ok((irq as Word, false));
        }
        irq += 1;
    }
    let mut irq = 2u32;
    while irq < 16 {
        if irq != 8 && irq != 12 && irq != 13 && (routes & (1u32 << irq)) != 0 {
            return Ok((irq as Word, false));
        }
        irq += 1;
    }
    Err(RequestError::Unsupported)
}

pub fn prepare(_timer_resource_slot: Word) -> Result<PreparedTimer, RequestError> {
    nanami_runtime::connect_service_by_name(
        nanami_client::device::DEVICE_MANAGER_SERVICE,
        SLOT_DEVICE_MANAGER,
    )?;
    let manager = nanami_runtime::ipc::process_slot_descriptor(SLOT_DEVICE_MANAGER);
    let physical_base = nanami_client::device::hpet_mmio_base(manager)?;
    let page_base = physical_base & !0xfff;
    let page_offset = physical_base - page_base;
    let (_, mapped_base) = nanami_runtime::request_mmio(page_base, HPET_MMIO_BYTES + page_offset)?;
    let virtual_base = mapped_base + page_offset;

    let capabilities = unsafe { read64(virtual_base, REG_CAPABILITIES) };
    let period_fs = capabilities >> 32;
    let timer_count = ((capabilities >> 8) & 0x1f) + 1;
    if period_fs == 0 || period_fs > 100_000_000 || timer_count == 0 {
        return Err(RequestError::Protocol);
    }
    let timer_capabilities = unsafe { read64(virtual_base, REG_TIMER0_CONFIGURATION) };
    let (irq_number, legacy) = select_interrupt(virtual_base)?;
    let irq_route = if legacy {
        nanami_client::device::isa_irq_route(manager, 0)?
    } else {
        nanami_client::device::IrqRoute { number: irq_number, level: false, low: false }
    };
    LIVE_TIMER.store(virtual_base, core::sync::atomic::Ordering::Release);
    nanami_runtime::println!(
        "[hpet-server] mmio={:#x} period-fs={} irq={} legacy={}",
        physical_base,
        period_fs,
        irq_number,
        legacy as usize
    );
    Ok(PreparedTimer {
        resource: virtual_base,
        irq_number,
        irq_route,
        physical_base,
        clock: Clock::new(period_fs, capabilities & CAP_COUNTER_64 != 0),
        legacy,
        comparator_wide: capabilities & CAP_COUNTER_64 != 0
            && timer_capabilities & TIMER_COUNTER_64 != 0,
        configuration: 0,
        armed: false,
        deadline: None,
        comparator: 0,
        message: irq_number == nanami_runtime::IRQ_MESSAGE,
    })
}

impl PreparedTimer {
    pub fn configure_receiver(&mut self, receiver: &nanami_runtime::InterruptReceiver) -> Result<(), RequestError> {
        if self.message {
            if receiver.target_id >= 255 || !(16..=255).contains(&receiver.receive_id) {
                return Err(RequestError::Protocol);
            }
            // xAPIC fixed/physical, edge-triggered MSI. Message construction and
            // HPET's FSB register format belong to this user-level Driver.
            let address = 0xfee00000u64 | ((receiver.target_id as u64) << 12);
            let data = receiver.receive_id as u64;
            unsafe { write64(self.resource, REG_TIMER0_FSB_ROUTE, (address << 32) | data); }
        }
        Ok(())
    }
    pub fn counter_source(&self) -> Option<(Word, Word)> {
        if !self.clock.wide
            || unsafe { read64(self.resource, REG_CONFIGURATION) } & GENERAL_ENABLE == 0
        {
            return None;
        }
        Some((self.physical_base, self.clock.period_fs as Word))
    }

    pub fn start(&mut self) -> Result<(), RequestError> {
        let base = self.resource;
        unsafe {
            // Wide readers (including sealed guest aliases) share the raw
            // hardware epoch. Reconfiguring interrupt ownership must neither
            // stop a running wide counter nor reset it back to zero.
            let running = read64(base, REG_CONFIGURATION) & GENERAL_ENABLE;
            write64(base, REG_CONFIGURATION, if self.clock.wide { running } else { 0 });
            let count = ((read64(base, REG_CAPABILITIES) >> 8) & 0x1f) + 1;
            for index in 0..count as usize {
                let offset = REG_TIMER0_CONFIGURATION + index * 0x20;
                let config = read64(base, offset) & !(TIMER_INTERRUPT_ENABLE | TIMER_FSB_ENABLE);
                write64(base, offset, config);
            }
            write64(base, REG_INTERRUPT_STATUS, (1u64 << count) - 1);
            if !self.clock.wide {
                write64(base, REG_MAIN_COUNTER, 0);
            }
            self.configuration = read64(base, REG_TIMER0_CONFIGURATION)
                & !(TIMER_LEVEL
                    | TIMER_INTERRUPT_ENABLE
                    | TIMER_PERIODIC
                    | TIMER_SET_VALUE
                    | TIMER_32BIT
                    | TIMER_FSB_ENABLE
                    | TIMER_ROUTE_MASK);
            if !self.comparator_wide {
                self.configuration |= TIMER_32BIT;
            }
            if self.message {
                self.configuration |= TIMER_FSB_ENABLE;
            } else if !self.legacy {
                self.configuration |= (self.irq_number as u64) << TIMER_ROUTE_SHIFT;
            }
            write64(base, REG_TIMER0_CONFIGURATION, self.configuration);
            self.armed = false;
            write64(
                base,
                REG_CONFIGURATION,
                GENERAL_ENABLE
                    | if self.legacy {
                        GENERAL_LEGACY_REPLACEMENT
                    } else {
                        0
                    },
            );
        }
        Ok(())
    }

    fn counter(&mut self) -> u64 {
        let counter = self.resource as usize + REG_MAIN_COUNTER;
        self.clock.sample(|offset| unsafe {
            read_volatile((counter + offset) as *const u32)
        })
    }

    pub fn now(&mut self) -> u64 {
        let cycles = self.counter();
        self.clock.nanoseconds(cycles)
    }

    pub fn on_interrupt(&mut self) {
        // This driver selects edge mode: there is no HPET status to acknowledge.
        // A pending/stale IRQ must not invalidate a still-future comparator and
        // cause another disable/write/enable cycle. complete_event() samples
        // the clock before arm(), so an actually expired comparator already
        // fails the unchanged-alarm check. arm(None) still disables the timer.
    }

    pub fn arm(&mut self, deadline: Option<u64>) -> Result<(), RequestError> {
        self.program(deadline, false).map(|_| ())
    }

    /// A check after programming can reveal that the requested instant
    /// has passed. Let the service expire that timer before a second arm.
    pub fn arm_or_expired(&mut self, deadline: Option<u64>) -> Result<Option<u64>, RequestError> {
        self.program(deadline, true)
    }

    fn program(&mut self, deadline: Option<u64>, report_due: bool) -> Result<Option<u64>, RequestError> {
        if deadline.is_none() && self.clock.wide {
            if self.armed {
                unsafe {
                    write64(self.resource, REG_TIMER0_CONFIGURATION, self.configuration);
                }
                self.armed = false;
            }
            return Ok(None);
        }
        // The service samples now() for every event before arming. Reuse that
        // observation when the existing comparator is still in the future.
        // New comparator values are always checked against a fresh sample.
        if self.armed && self.deadline == deadline && self.clock.last_cycles() < self.comparator {
            return Ok(None);
        }
        // A 32-bit counter needs wrap maintenance even when clients are idle;
        // a 32-bit comparator also needs bounded steps for distant deadlines.
        // Start with the event sample for wide timers. Narrow timers
        // take a fresh sample before computing their wrap bound.
        let mut now = if self.clock.wide && self.comparator_wide {
            self.clock.last_cycles()
        } else {
            self.counter()
        };
        let limit = if self.comparator_wide {
            u64::MAX
        } else {
            now.saturating_add(1 << 30)
        };
        let target = deadline.map_or(limit, |ns| self.clock.cycles_ceil(ns).min(limit));
        let mut lead = self.clock.cycles_ceil(10_000).max(2); // 10 us programming guard
        let max_lead = if self.comparator_wide {
            u64::MAX
        } else {
            1 << 29
        };
        lead = lead.min(max_lead);
        for _ in 0..16 {
            let comparator = target.max(now.saturating_add(lead));
            unsafe {
                // In non-periodic mode the comparator is writable while
                // enabled (HPET 1.0a §2.4.3.1). A stale edge can only trigger
                // a fresh clock check, never an early client notification.
                write64(
                    self.resource,
                    REG_TIMER0_COMPARATOR,
                    if self.comparator_wide {
                        comparator
                    } else {
                        comparator as u32 as u64
                    },
                );
                if !self.armed {
                    write64(
                        self.resource,
                        REG_TIMER0_CONFIGURATION,
                        self.configuration | TIMER_INTERRUPT_ENABLE,
                    );
                    self.armed = true;
                }
            }
            // HPET compares for equality. Check for a missed write even
            // when the requested deadline was far ahead at event entry.
            now = self.counter();
            if let Some(end) = deadline.filter(|_| report_due && now >= target) {
                // A narrow comparator can target a maintenance step
                // well before the client's actual deadline.
                let observed = self.clock.nanoseconds(now);
                if observed >= end {
                    // The write replaced any previous comparator. Invalidate
                    // its cached target even if the next deadline matches it.
                    self.comparator = 0;
                    return Ok(Some(observed));
                }
            }
            if comparator.saturating_sub(now) >= lead / 2 {
                self.deadline = deadline;
                self.comparator = comparator;
                return Ok(None);
            }
            // Account for preemption/SMI between reading and programming HPET.
            lead = lead.saturating_mul(2).min(max_lead);
        }
        unsafe { write64(self.resource, REG_TIMER0_CONFIGURATION, self.configuration) };
        self.armed = false;
        Err(RequestError::Transport)
    }
}

pub fn stop_on_failure() {
    let base = LIVE_TIMER.swap(0, core::sync::atomic::Ordering::AcqRel);
    if base != 0 {
        unsafe { write64(base, REG_TIMER0_CONFIGURATION,
            read64(base, REG_TIMER0_CONFIGURATION) & !(TIMER_INTERRUPT_ENABLE | TIMER_FSB_ENABLE)); }
    }
}
impl Drop for PreparedTimer {
    fn drop(&mut self) {
        // Stop this owner, not whichever timer a parallel test prepared last.
        unsafe {
            write64(self.resource, REG_TIMER0_CONFIGURATION,
                read64(self.resource, REG_TIMER0_CONFIGURATION)
                    & !(TIMER_INTERRUPT_ENABLE | TIMER_FSB_ENABLE));
        }
        let _ = LIVE_TIMER.compare_exchange(self.resource, 0,
            core::sync::atomic::Ordering::AcqRel, core::sync::atomic::Ordering::Acquire);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn early_irq_keeps_future_comparator_and_does_not_write_mmio() {
        let mut registers = [0u64; HPET_MMIO_BYTES / core::mem::size_of::<u64>()];
        registers[REG_TIMER0_CONFIGURATION / 8] = TIMER_COUNTER_64 | TIMER_INTERRUPT_ENABLE;
        registers[REG_TIMER0_COMPARATOR / 8] = 100_000;
        registers[REG_MAIN_COUNTER / 8] = 50_000;
        let mut timer = PreparedTimer {
            resource: registers.as_mut_ptr() as Word,
            irq_number: 0,
            irq_route: nanami_client::device::IrqRoute { number: 0, level: false, low: false },
            physical_base: 0x1000,
            clock: Clock::new(10_000_000, true),
            legacy: true,
            comparator_wide: true,
            configuration: TIMER_COUNTER_64,
            armed: true,
            deadline: Some(1_000_000),
            comparator: 100_000,
            message: false,
        };
        let before = registers;
        // Each event takes a fresh clock sample, including an early/stale IRQ.
        // Repeated notifications must not turn into repeated reprogramming.
        for _ in 0..100 {
            timer.on_interrupt();
            assert_eq!(timer.now(), 500_000);
            timer.arm(Some(1_000_000)).unwrap();
            assert_eq!(timer.comparator, 100_000);
            assert!(timer.armed);
            assert_eq!(registers, before);
        }
        // A real expiry must still rearm the following deadline.
        registers[REG_MAIN_COUNTER / 8] = 100_001;
        timer.on_interrupt();
        assert_eq!(timer.now(), 1_000_010);
        timer.arm(Some(2_000_000)).unwrap();
        assert_eq!(registers[REG_TIMER0_COMPARATOR / 8], 200_000);
    }
}
