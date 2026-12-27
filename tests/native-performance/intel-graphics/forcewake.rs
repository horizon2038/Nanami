//! Masked forcewake requests and independent hardware acknowledgements.
use crate::{gen9::Registers, handoff, Word};
use nanami_uapi::intel_graphics::{Generation::*, Platform};
use std::cell::Cell;

const REQUESTS: [Word; 3] = [0xa188, 0xa278, 0xa270];
const ACKS: [Word; 3] = [0x130044, 0xd84, 0xd88];
const AUX: u32 = 1 << 15;
const OTHER: u32 = 1 << 1;

struct Domains {
    request: [u32; 3],
    ack: [u32; 3],
    lost: Option<(usize, u32)>,
    pulses: [usize; 3],
    deliver_on: usize,
    busy: Cell<usize>,
    writes: Vec<(Word, u32)>,
}

impl Domains {
    fn new() -> Self {
        Self {
            request: [OTHER; 3],
            ack: [OTHER; 3],
            lost: None,
            pulses: [0; 3],
            deliver_on: 1,
            busy: Cell::new(0),
            writes: Vec::new(),
        }
    }
}

impl Registers for Domains {
    fn read(&self, offset: Word) -> u32 {
        if offset == 0x13805c {
            let remaining = self.busy.get();
            self.busy.set(remaining.saturating_sub(1));
            return if remaining == 0 { 0 } else { 4 };
        }
        if let Some(i) = REQUESTS.iter().position(|&r| r == offset) {
            return self.request[i];
        }
        self.ack[ACKS.iter().position(|&r| r == offset).unwrap()]
    }

    fn write(&mut self, offset: Word, value: u32) {
        let i = REQUESTS.iter().position(|&r| r == offset).unwrap();
        let mask = value >> 16;
        assert!(mask == AUX || mask == 1);
        self.writes.push((offset, value));
        self.request[i] = self.request[i] & !mask | (value & mask);
        if mask == AUX && value & AUX != 0 {
            self.pulses[i] += 1;
            if self.pulses[i] == self.deliver_on {
                self.lost = None;
            }
        }
        let previous = self.ack[i];
        self.ack[i] = self.request[i];
        if self.lost == Some((i, self.request[i] & 1)) {
            self.ack[i] = self.ack[i] & !1 | (previous & 1);
        }
    }

    fn pte(&self, _: Word) -> u64 {
        unreachable!()
    }
    fn write_pte(&mut self, _: Word, _: u64) {
        unreachable!()
    }
}

#[test]
fn gen9_acknowledges_both_edges_on_each_domain_without_touching_other_clients() {
    for platform in [Skylake, KabyLake, CoffeeLake].map(Platform::Gen9) {
        for i in 0..3 {
            for edge in [0, 1] {
                let mut hw = Domains::new();
                hw.lost = Some((i, edge));
                hw.ack[i] |= 1 - edge;
                hw.deliver_on = 2;
                let mut sleeps = 0;
                handoff::acquire(&mut hw, platform, || {
                    sleeps += 1;
                    Ok(())
                })
                .unwrap();
                assert_eq!(sleeps, 52);
                assert_eq!(
                    hw.pulses,
                    std::array::from_fn(|j| if i == j { 2 } else { 0 })
                );
                assert_eq!(hw.ack, [OTHER | 1; 3]);
                handoff::release(&mut hw, platform);
                assert_eq!(hw.request, [OTHER; 3]);
            }
        }
    }
}

#[test]
fn auxiliary_ack_is_never_a_substitute_for_the_original_request() {
    let mut hw = Domains::new();
    hw.lost = Some((2, 1));
    hw.deliver_on = usize::MAX;
    assert!(handoff::acquire(&mut hw, Platform::Gen9(CoffeeLake), || Ok(())).is_err());
    assert_eq!(hw.pulses, [0, 0, 10]);
    assert_eq!(hw.request, [OTHER; 3]);
}

#[test]
fn failed_timer_and_foreign_requests_never_leave_a_new_wake_bit_set() {
    let platform = Platform::Gen9(CoffeeLake);
    let mut hw = Domains::new();
    hw.lost = Some((1, 1));
    let mut sleeps = 0;
    assert_eq!(
        handoff::acquire(&mut hw, platform, || {
            sleeps += 1;
            if sleeps == 51 {
                Err("timer")
            } else {
                Ok(())
            }
        }),
        Err("timer")
    );
    assert_eq!(hw.pulses, [0, 1, 0]);
    assert_eq!(hw.request, [OTHER; 3]);

    for bit in [1, AUX] {
        let mut hw = Domains::new();
        hw.request[1] |= bit;
        hw.ack[1] |= bit;
        hw.lost = Some((1, 1));
        let before = hw.request;
        assert!(handoff::acquire(&mut hw, platform, || Ok(())).is_err());
        assert_eq!(hw.request, before);
        assert_eq!(hw.pulses, [0; 3]);
    }
}

#[test]
fn broadwell_waits_for_c0_after_ack_and_never_toggles_auxiliary_requests() {
    for busy in [0, 3, 6] {
        let mut hw = Domains::new();
        hw.busy.set(busy);
        let mut sleeps = 0;
        let wake = handoff::acquire(&mut hw, Platform::Broadwell, || {
            sleeps += 1;
            Ok(())
        });
        assert_eq!(wake.is_ok(), busy <= 5);
        assert_eq!(sleeps, busy.min(5));
        if wake.is_ok() {
            handoff::release(&mut hw, Platform::Broadwell);
        }
        assert_eq!(hw.request, [OTHER; 3]);
        assert!(hw
            .writes
            .iter()
            .all(|&(r, v)| r == REQUESTS[0] && v >> 16 == 1));
    }
    let mut hw = Domains::new();
    hw.lost = Some((0, 1));
    assert!(handoff::acquire(&mut hw, Platform::Broadwell, || Ok(())).is_err());
    assert_eq!(hw.pulses, [0; 3]);
    assert_eq!(hw.request, [OTHER; 3]);
}
